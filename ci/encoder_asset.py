"""The garden's e5-small model as a release asset (ADR-0171), from the model of
``ci/encoder_model.py``.

``python3 ci/encoder_asset.py OUT ASSETS_DIR [HELPER]`` takes the weight file
``OUT/model/model.paseka-infer``; when it is missing and HELPER is given, it first downloads the
pinned checkpoint and converts it with ``HELPER convert`` exactly as ``encoder_model.py weights e5``
does. It requires the file's content digest to be the pinned ``E5`` digest: the SHA-256 of the
whole file with its bytes 32..64 read as zeros, and those bytes the digest itself
(``crates/infer/src/weights/file.rs``), so a file that passes is the pinned conversion byte for
byte. It writes into ASSETS_DIR (made if missing, the two files must not exist):

    paseka-garden-e5-small.paseka-infer          the weight file
    paseka-garden-e5-small.paseka-infer.sha256   its sha256sum line

then copies both into a fresh directory as a download puts them and checks them there: the line
names the asset and matches its bytes, the content digest is the pinned one and, with HELPER,
``HELPER verify`` passes it. ``release.yml`` attaches the two files to a tag's release, which
``deploy/bootstrap.sh`` installs for profile full; ``encoder.yml`` builds and checks them from its
cached model on the pull requests and pushes that touch the encoder. One notice with the size and
the line, or one error annotation and exit 1. Stdlib only.
"""

from __future__ import annotations

import hashlib
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

from encoder_model import E5, Failure, sha256, weights

ASSET = "paseka-garden-e5-small.paseka-infer"
# Where the content digest lies in the weight file; read as zeros when hashing.
DIGEST = slice(32, 64)


def content_digest(path: Path) -> str:
    """The content digest of the weight file ``path``; a Failure unless its preamble holds it."""
    h = hashlib.sha256()
    with open(path, "rb") as f:
        head = f.read(DIGEST.stop)
        if len(head) < DIGEST.stop:
            raise Failure(f"{path}: {len(head)} bytes, shorter than the weight file's preamble")
        sealed = head[DIGEST].hex()
        h.update(head[:DIGEST.start] + bytes(DIGEST.stop - DIGEST.start))
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    if h.hexdigest() != sealed:
        raise Failure(f"{path}: content SHA-256 {h.hexdigest()}, the preamble says {sealed}")
    return sealed


def pinned(path: Path) -> str:
    """The pinned content digest of the weight file ``path``; a Failure for any other file."""
    got = content_digest(path)
    if got != E5["digest"]:
        raise Failure(f"{path}: content digest {got}, not the pinned {E5['digest']} of {E5['repo']}")
    return got


def check(directory: Path, helper: str | None) -> str:
    """Checks the two assets in ``directory`` as a download does; returns the verify line."""
    line = (directory / f"{ASSET}.sha256").read_text(encoding="utf-8")
    want, _, named = line.rstrip("\n").partition("  ")
    if len(want) != 64 or named != ASSET or "\n" in line.rstrip("\n"):
        raise Failure(f"{ASSET}.sha256 is not one sha256sum line naming {ASSET}: {line!r}")
    if sha256(directory / ASSET) != want:
        raise Failure(f"{ASSET} does not match its .sha256 line")
    pinned(directory / ASSET)
    if helper is None:
        return "no helper given"
    ver = subprocess.run([helper, "verify", str(directory / ASSET)], capture_output=True,
                         text=True, check=False)
    if ver.returncode != 0 or f"content sha256 {E5['digest']}" not in ver.stdout:
        raise Failure(f"{helper} verify: exit {ver.returncode}: {ver.stdout.strip()} {ver.stderr.strip()}")
    return ver.stdout.strip()


def asset(out: Path, assets: Path, helper: str | None) -> str:
    model = out / "model" / "model.paseka-infer"
    if not model.exists():
        if helper is None:
            raise Failure(f"no {model}, and no HELPER to convert the checkpoint with")
        weights(E5, out, helper, None)
    digest = pinned(model)
    assets.mkdir(parents=True, exist_ok=True)
    target, line = assets / ASSET, assets / f"{ASSET}.sha256"
    for path in (target, line):
        if path.exists():
            raise Failure(f"{path} exists; it must not")
    shutil.copyfile(model, target)
    line.write_text(f"{sha256(target)}  {ASSET}\n", encoding="utf-8")
    with tempfile.TemporaryDirectory() as download:
        for path in (target, line):
            shutil.copyfile(path, Path(download) / path.name)
        verified = check(Path(download), helper)
    return (f"{ASSET} {target.stat().st_size} bytes, {E5['repo']} at {E5['revision'][:12]}, "
            f"content digest {digest}; {line.read_text(encoding='utf-8').strip()}; checked as "
            f"downloaded: the line matches, the content digest is the pinned one; {verified}")


def main(argv: list[str]) -> int:
    if len(argv) not in (2, 3):
        print("usage: encoder_asset.py OUT ASSETS_DIR [HELPER]", file=sys.stderr)
        return 2
    try:
        summary = asset(Path(argv[0]), Path(argv[1]), argv[2] if len(argv) == 3 else None)
    except (Failure, OSError, subprocess.CalledProcessError) as e:
        print(f"::error title=garden model asset::{e}")
        return 1
    print(f"::notice title=garden model asset::{summary}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
