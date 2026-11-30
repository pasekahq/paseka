// Stash level 1, form protocol v1 (ADR-0128): seals a secret to the one-time key of the form
// link, so only the paseka server that made the link can open it. Telegram and GitHub Pages
// carry the result but never see the value.
//
// It uses only globalThis.crypto (WebCrypto) and TextEncoder, so it runs unchanged in a browser
// and in Node; crates/stash/tests/node.rs checks it against the server side.
//
//   shared = ECDH P-256 x-coordinate (32 bytes) of a fresh key and the link's key `k`
//   key    = HKDF-SHA256(ikm = shared, salt = the 16 raw bytes of the token `t`,
//                        info = "paseka-stash-form v1", length 32)
//   c      = AES-256-GCM(key, nonce n of 12 random bytes,
//                        plaintext = JSON {"name", "comment", "value"}, aad = the token text)
//   payload = JSON {"v":1,"t":token,"k":the fresh public key (65 bytes),"n":nonce,"c":c}
// Every binary field is base64url without padding.

export const VERSION = 1;
export const INFO = 'paseka-stash-form v1';
export const MAX_PAYLOAD_BYTES = 4096;
export const MAX_NAME_CHARS = 64;
export const MAX_COMMENT_CHARS = 200;
export const MAX_VALUE_BYTES = 2048;

const NAME = /^[\p{Alphabetic}\p{N}_.-]{1,64}$/u;

/** Whether `name` is 1 to 64 letters, digits, `_`, `.` or `-`, as the server checks it. */
export function validName(name) {
  return NAME.test(name);
}

/** The first problem of a secret, as the server checks it: 'name', 'comment', 'value' or null. */
export function invalidField({ name, comment, value }) {
  if (!validName(name)) return 'name';
  if ([...comment].length > MAX_COMMENT_CHARS) return 'comment';
  const bytes = new TextEncoder().encode(value).length;
  if (bytes < 1 || bytes > MAX_VALUE_BYTES) return 'value';
  return null;
}

/** `bytes` in base64url without padding. */
export function b64urlEncode(bytes) {
  let binary = '';
  for (const b of bytes) binary += String.fromCharCode(b);
  return btoa(binary).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

/** The bytes of base64url `text` without padding. */
export function b64urlDecode(text) {
  if (typeof text !== 'string' || !/^[A-Za-z0-9_-]*$/.test(text) || text.length % 4 === 1) {
    throw new Error('not base64url');
  }
  const padded = text.replace(/-/g, '+').replace(/_/g, '/') + '==='.slice((text.length + 3) % 4);
  return Uint8Array.from(atob(padded), (c) => c.charCodeAt(0));
}

/**
 * Seals `{name, comment, value}` to the form link `params` (a URLSearchParams of the page URL or
 * an object with `v`, `t` and `k`) and returns the payload string for Telegram.WebApp.sendData.
 */
export async function seal(params, { name, comment, value }) {
  const get = (key) => (typeof params.get === 'function' ? params.get(key) : params[key]);
  if (String(get('v')) !== String(VERSION)) throw new Error('unsupported form version');
  const token = get('t');
  const salt = b64urlDecode(token);
  if (salt.length !== 16) throw new Error('bad token');
  const serverKey = b64urlDecode(get('k'));
  if (serverKey.length !== 65) throw new Error('bad server key');

  const { subtle } = globalThis.crypto;
  const encoder = new TextEncoder();
  const curve = { name: 'ECDH', namedCurve: 'P-256' };
  const server = await subtle.importKey('raw', serverKey, curve, false, []);
  const mine = await subtle.generateKey(curve, false, ['deriveBits']);
  const shared = await subtle.deriveBits({ name: 'ECDH', public: server }, mine.privateKey, 256);
  const ikm = await subtle.importKey('raw', shared, 'HKDF', false, ['deriveKey']);
  const key = await subtle.deriveKey(
    { name: 'HKDF', hash: 'SHA-256', salt, info: encoder.encode(INFO) },
    ikm,
    { name: 'AES-GCM', length: 256 },
    false,
    ['encrypt'],
  );
  const nonce = globalThis.crypto.getRandomValues(new Uint8Array(12));
  const plaintext = encoder.encode(JSON.stringify({ name, comment, value }));
  const sealed = await subtle.encrypt(
    { name: 'AES-GCM', iv: nonce, additionalData: encoder.encode(token), tagLength: 128 },
    key,
    plaintext,
  );
  const mineRaw = await subtle.exportKey('raw', mine.publicKey);
  return JSON.stringify({
    v: VERSION,
    t: token,
    k: b64urlEncode(new Uint8Array(mineRaw)),
    n: b64urlEncode(nonce),
    c: b64urlEncode(new Uint8Array(sealed)),
  });
}
