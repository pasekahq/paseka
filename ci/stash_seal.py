"""Stdlib writer of a version 1 stash (crates/stash/src/store.rs) for the CI drivers: a fresh key
file and `secrets.json` with each value sealed by AES-256-GCM under it, its additional data
`paseka-stash v1\\0` and the name. Slow pure-Python AES; for a few synthetic secrets only."""

from __future__ import annotations

import base64
import json
import os
from pathlib import Path

AAD_PREFIX = b"paseka-stash v1\0"


def _sbox() -> list[int]:
    box = [0] * 256
    p = q = 1
    while True:
        p ^= ((p << 1) ^ (0x1B if p & 0x80 else 0)) & 0xFF
        for shift in (1, 2, 4):
            q ^= q << shift
        q &= 0xFF
        if q & 0x80:
            q ^= 0x09
        rot = q ^ ((q << 1) | (q >> 7)) ^ ((q << 2) | (q >> 6)) ^ ((q << 3) | (q >> 5)) ^ ((q << 4) | (q >> 4))
        box[p] = (rot ^ 0x63) & 0xFF
        if p == 1:
            break
    box[0] = 0x63
    return box


SBOX = _sbox()


def _xtime(b: int) -> int:
    return ((b << 1) ^ (0x1B if b & 0x80 else 0)) & 0xFF


def _round_keys(key: bytes) -> list[list[int]]:
    words = [list(key[i : i + 4]) for i in range(0, 32, 4)]
    rcon = 1
    for i in range(8, 60):
        word = list(words[i - 1])
        if i % 8 == 0:
            word = [SBOX[b] for b in word[1:] + word[:1]]
            word[0] ^= rcon
            rcon = _xtime(rcon)
        elif i % 8 == 4:
            word = [SBOX[b] for b in word]
        words.append([a ^ b for a, b in zip(words[i - 8], word)])
    return [sum(words[r * 4 : r * 4 + 4], []) for r in range(15)]


def _encrypt_block(keys: list[list[int]], block: bytes) -> bytes:
    state = [b ^ k for b, k in zip(block, keys[0])]
    for r in range(1, 15):
        state = [SBOX[b] for b in state]
        state = [state[(i + 4 * (i % 4)) % 16] for i in range(16)]
        if r < 14:
            mixed = []
            for c in range(4):
                a = state[4 * c : 4 * c + 4]
                total = a[0] ^ a[1] ^ a[2] ^ a[3]
                mixed += [a[i] ^ total ^ _xtime(a[i] ^ a[(i + 1) % 4]) for i in range(4)]
            state = mixed
        state = [b ^ k for b, k in zip(state, keys[r])]
    return bytes(state)


def _gmul(x: int, y: int) -> int:
    r = 0xE1 << 120
    z = 0
    for i in range(127, -1, -1):
        if (y >> i) & 1:
            z ^= x
        x = (x >> 1) ^ r if x & 1 else x >> 1
    return z


def _ghash(h: int, data: bytes) -> int:
    y = 0
    for i in range(0, len(data), 16):
        y = _gmul(y ^ int.from_bytes(data[i : i + 16].ljust(16, b"\0"), "big"), h)
    return y


def seal(key: bytes, nonce: bytes, aad: bytes, plain: bytes) -> bytes:
    """AES-256-GCM of `plain` under `key` and a 12-byte `nonce`: the ciphertext and its tag."""
    keys = _round_keys(key)
    h = int.from_bytes(_encrypt_block(keys, bytes(16)), "big")
    counter = int.from_bytes(nonce + b"\0\0\0\1", "big")
    out = bytearray()
    for i in range(0, len(plain), 16):
        stream = _encrypt_block(keys, (counter + 1 + i // 16).to_bytes(16, "big"))
        out += bytes(a ^ b for a, b in zip(plain[i : i + 16], stream))
    pad = lambda b: b + bytes(-len(b) % 16)  # noqa: E731
    lengths = (len(aad) * 8).to_bytes(8, "big") + (len(out) * 8).to_bytes(8, "big")
    s = _ghash(h, pad(aad) + pad(bytes(out)) + lengths)
    tag = int.from_bytes(_encrypt_block(keys, counter.to_bytes(16, "big")), "big") ^ s
    return bytes(out) + tag.to_bytes(16, "big")


def _b64(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


def write_stash(directory: Path, secrets: dict[str, str]) -> None:
    """A stash under `directory` holding `secrets` by name, with a fresh key."""
    directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    key = os.urandom(32)
    (directory / "key").write_bytes(key)
    (directory / "key").chmod(0o600)
    records = []
    for name, value in secrets.items():
        nonce = os.urandom(12)
        ct = seal(key, nonce, AAD_PREFIX + name.encode(), value.encode())
        records.append({"name": name, "comment": "", "updated": 1, "nonce": _b64(nonce), "ct": _b64(ct)})
    path = directory / "secrets.json"
    path.write_text(json.dumps({"v": 1, "secrets": records}) + "\n", encoding="utf-8")
    path.chmod(0o600)
