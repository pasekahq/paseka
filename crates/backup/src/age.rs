//! The age key of the replicas (ADR-0118 section 16): an X25519 identity as age writes it,
//! `AGE-SECRET-KEY-1...` in Bech32, and its recipient `age1...`, computed here so that a host
//! needs no age package.

use std::fs::{DirBuilder, File};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;

use crate::shown;

/// The Bech32 prefix of an identity, written in upper case.
const IDENTITY_HRP: &str = "age-secret-key-";
/// The Bech32 prefix of a recipient.
const RECIPIENT_HRP: &str = "age";
const CHARSET: &[u8; 32] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";
const GENERATOR: [u32; 5] = [
    0x3b6a_57b2,
    0x2650_8e6d,
    0x1ea1_19fa,
    0x3d42_33dd,
    0x2a14_62b3,
];

/// An identity and the recipient it decrypts for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    /// `AGE-SECRET-KEY-1...`.
    pub identity: String,
    /// `age1...`.
    pub recipient: String,
}

/// Writes a new identity into `file`, mode 0600, its directory made 0700; the file must not exist.
///
/// # Errors
/// The one line of a directory or file that cannot be made or written.
pub fn write_key(file: &Path) -> Result<(), String> {
    let fail = |e: std::io::Error| {
        format!(
            "paseka-backup: age key: {} cannot be written: {e}",
            shown(file)
        )
    };
    if let Some(dir) = file.parent() {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(fail)?;
    }
    let mut secret = [0u8; 32];
    File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut secret))
        .map_err(fail)?;
    let mut text = bech32(IDENTITY_HRP, &secret).to_ascii_uppercase();
    text.push('\n');
    File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(file)
        .and_then(|mut f| {
            f.write_all(text.as_bytes())?;
            f.sync_all()
        })
        .map_err(fail)
}

/// The identity of `file`, its one line not starting with `#`, and its recipient.
///
/// # Errors
/// The one line of a missing file, naming `init`, or of one that cannot be read or holds no
/// identity; the line never holds the file's contents.
pub fn read_key(file: &Path) -> Result<Key, String> {
    let fail = |reason: &str| format!("paseka-backup: age key: {} {reason}", shown(file));
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Err(fail(
                "does not exist; paseka-backup init writes it, run it first",
            ));
        }
        Err(e) => return Err(fail(&format!("cannot be read: {e}"))),
    };
    let mut lines = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'));
    let (Some(identity), None) = (lines.next(), lines.next()) else {
        return Err(fail("must hold one age identity line"));
    };
    let secret = identity_secret(identity).ok_or_else(|| fail("holds no valid age identity"))?;
    Ok(Key {
        identity: identity.to_owned(),
        recipient: bech32(RECIPIENT_HRP, &x25519_base(&secret)),
    })
}

/// The 32 bytes of an `AGE-SECRET-KEY-1...` identity.
fn identity_secret(text: &str) -> Option<[u8; 32]> {
    if text != text.to_ascii_uppercase() {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    let data = lower.strip_prefix(IDENTITY_HRP)?.strip_prefix('1')?;
    let values: Vec<u8> = data
        .bytes()
        .map(|c| {
            CHARSET
                .iter()
                .position(|&x| x == c)
                .and_then(|v| u8::try_from(v).ok())
        })
        .collect::<Option<_>>()?;
    if values.len() < 6 || polymod(&[expand(IDENTITY_HRP), values.clone()].concat()) != 1 {
        return None;
    }
    let bytes = regroup(&values[..values.len() - 6], 5, 8, false)?;
    bytes.try_into().ok()
}

/// `data` in Bech32 (BIP 173) with prefix `hrp`, lower case.
fn bech32(hrp: &str, data: &[u8]) -> String {
    let values = regroup(data, 8, 5, true).unwrap_or_default();
    let checked = polymod(&[expand(hrp), values.clone(), vec![0; 6]].concat()) ^ 1;
    let mut out = String::from(hrp);
    out.push('1');
    let checksum = (0..6u32).map(|i| (checked >> (5 * (5 - i))) & 31);
    for v in values.iter().map(|&v| u32::from(v)).chain(checksum) {
        out.push(char::from(CHARSET[usize::try_from(v).unwrap_or(0)]));
    }
    out
}

/// The prefix's characters as Bech32's checksum takes them.
fn expand(hrp: &str) -> Vec<u8> {
    let mut out: Vec<u8> = hrp.bytes().map(|c| c >> 5).collect();
    out.push(0);
    out.extend(hrp.bytes().map(|c| c & 31));
    out
}

fn polymod(values: &[u8]) -> u32 {
    let mut chk: u32 = 1;
    for &v in values {
        let top = chk >> 25;
        chk = ((chk & 0x01ff_ffff) << 5) ^ u32::from(v);
        for (i, g) in GENERATOR.iter().enumerate() {
            if (top >> i) & 1 == 1 {
                chk ^= g;
            }
        }
    }
    chk
}

/// `data` from groups of `from` bits into groups of `to` bits; without `pad`, leftover bits must
/// be fewer than `from` and zero.
fn regroup(data: &[u8], from: u32, to: u32, pad: bool) -> Option<Vec<u8>> {
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    let mask = (1u32 << to) - 1;
    let mut out = Vec::new();
    for &v in data {
        let v = u32::from(v);
        if v >> from != 0 {
            return None;
        }
        acc = (acc << from) | v;
        bits += from;
        while bits >= to {
            bits -= to;
            out.push(u8::try_from((acc >> bits) & mask).ok()?);
        }
    }
    if pad {
        if bits > 0 {
            out.push(u8::try_from((acc << (to - bits)) & mask).ok()?);
        }
    } else if bits >= from || (acc << (to - bits)) & mask != 0 {
        return None;
    }
    Some(out)
}

/// An element of GF(2^255 - 19) in 16 limbs of 16 bits, carried lazily.
type Fe = [i64; 16];

/// `(A - 2) / 4` of Curve25519.
const A24: Fe = [0xdb41, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

/// X25519 of `scalar` and the base point 9 (RFC 7748 section 5), a constant-time ladder.
pub fn x25519_base(scalar: &[u8; 32]) -> [u8; 32] {
    let mut base = [0u8; 32];
    base[0] = 9;
    x25519(scalar, &base)
}

/// X25519 of `scalar` and the u-coordinate `point` (RFC 7748 section 5).
// The ladder keeps the short names of its published form, so that it reads against it.
#[allow(clippy::many_single_char_names)]
pub fn x25519(scalar: &[u8; 32], point: &[u8; 32]) -> [u8; 32] {
    let mut z = *scalar;
    z[31] = (z[31] & 0x7f) | 0x40;
    z[0] &= 0xf8;
    let x = unpack(point);
    let (mut a, mut b, mut c, mut d) = ([0i64; 16], x, [0i64; 16], [0i64; 16]);
    a[0] = 1;
    d[0] = 1;
    for i in (0..255).rev() {
        let bit = i64::from((z[i >> 3] >> (i & 7)) & 1);
        swap(&mut a, &mut b, bit);
        swap(&mut c, &mut d, bit);
        let mut e = add(&a, &c);
        a = sub(&a, &c);
        c = add(&b, &d);
        b = sub(&b, &d);
        d = mul(&e, &e);
        let f = mul(&a, &a);
        a = mul(&c, &a);
        c = mul(&b, &e);
        e = add(&a, &c);
        a = sub(&a, &c);
        b = mul(&a, &a);
        c = sub(&d, &f);
        a = mul(&c, &A24);
        a = add(&a, &d);
        c = mul(&c, &a);
        a = mul(&d, &f);
        d = mul(&b, &x);
        b = mul(&e, &e);
        swap(&mut a, &mut b, bit);
        swap(&mut c, &mut d, bit);
    }
    pack(&mul(&a, &invert(&c)))
}

fn carry(o: &mut Fe) {
    for i in 0..16 {
        o[i] += 1 << 16;
        let c = o[i] >> 16;
        if i < 15 {
            o[i + 1] += c - 1;
        } else {
            o[0] += 38 * (c - 1);
        }
        o[i] -= c << 16;
    }
}

/// Swaps `p` and `q` when `bit` is 1, without a branch on it.
fn swap(p: &mut Fe, q: &mut Fe, bit: i64) {
    let mask = !(bit - 1);
    for i in 0..16 {
        let t = mask & (p[i] ^ q[i]);
        p[i] ^= t;
        q[i] ^= t;
    }
}

fn add(a: &Fe, b: &Fe) -> Fe {
    std::array::from_fn(|i| a[i] + b[i])
}

fn sub(a: &Fe, b: &Fe) -> Fe {
    std::array::from_fn(|i| a[i] - b[i])
}

fn mul(a: &Fe, b: &Fe) -> Fe {
    let mut t = [0i64; 31];
    for i in 0..16 {
        for j in 0..16 {
            t[i + j] += a[i] * b[j];
        }
    }
    for i in 0..15 {
        t[i] += 38 * t[i + 16];
    }
    let mut o: Fe = std::array::from_fn(|i| t[i]);
    carry(&mut o);
    carry(&mut o);
    o
}

/// `i^(p - 2)`, the inverse of a non-zero `i`.
fn invert(i: &Fe) -> Fe {
    let mut c = *i;
    for a in (0..=253).rev() {
        c = mul(&c, &c);
        if a != 2 && a != 4 {
            c = mul(&c, i);
        }
    }
    c
}

fn unpack(n: &[u8; 32]) -> Fe {
    let mut o: Fe = std::array::from_fn(|i| i64::from(n[2 * i]) | (i64::from(n[2 * i + 1]) << 8));
    o[15] &= 0x7fff;
    o
}

/// The canonical little-endian bytes of `n`, reduced below 2^255 - 19.
fn pack(n: &Fe) -> [u8; 32] {
    let mut t = *n;
    carry(&mut t);
    carry(&mut t);
    carry(&mut t);
    let mut m = [0i64; 16];
    for _ in 0..2 {
        m[0] = t[0] - 0xffed;
        for i in 1..15 {
            m[i] = t[i] - 0xffff - ((m[i - 1] >> 16) & 1);
            m[i - 1] &= 0xffff;
        }
        m[15] = t[15] - 0x7fff - ((m[14] >> 16) & 1);
        let borrow = (m[15] >> 16) & 1;
        m[14] &= 0xffff;
        swap(&mut t, &mut m, 1 - borrow);
    }
    let mut out = [0u8; 32];
    for i in 0..16 {
        let [low, high, ..] = t[i].to_le_bytes();
        out[2 * i] = low;
        out[2 * i + 1] = high;
    }
    out
}
