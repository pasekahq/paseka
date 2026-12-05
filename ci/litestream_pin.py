"""The Litestream release of ``deploy/litestream.toml`` (ADR-0118 section 16), which
``deploy/bootstrap.sh`` installs and the CI checks run."""

from __future__ import annotations

import hashlib
import tarfile
import tomllib
import urllib.request
from pathlib import Path
from urllib.parse import urlparse

from inbox_load import Failure

PIN_FILE = Path(__file__).resolve().parent.parent / "deploy/litestream.toml"
with PIN_FILE.open("rb") as pin_file:
    PIN = tomllib.load(pin_file)["litestream"]
VERSION = PIN["version"]
URL = f"{PIN['releases']}/v{VERSION}/{PIN['asset']}"
# The path of the asset under GitHub's base URL, where a fake GitHub serves it.
GITHUB_PATH = urlparse(URL).path


def tarball() -> bytes:
    """The pinned release asset, downloaded; a Failure unless its sha256 is the pinned one."""
    with urllib.request.urlopen(URL, timeout=120) as response:
        data = response.read()
    got = hashlib.sha256(data).hexdigest()
    if got != PIN["sha256"]:
        raise Failure(f"{URL} has sha256 {got}, not the pinned {PIN['sha256']}")
    return data


def unpack(work: Path, bindir: Path) -> Path:
    """The pinned release's ``litestream``, its sha256 checked, unpacked into ``bindir`` with mode
    0755; ``work`` holds the asset."""
    archive = work / PIN["asset"]
    archive.write_bytes(tarball())
    bindir.mkdir(parents=True, exist_ok=True)
    binary = bindir / "litestream"
    try:
        with tarfile.open(archive) as tar:
            member = tar.extractfile("litestream")
            if member is None:
                raise Failure(f"{URL} holds no file litestream")
            binary.write_bytes(member.read())
    except (tarfile.TarError, KeyError) as e:
        raise Failure(f"{URL} cannot be unpacked: {e}") from e
    binary.chmod(0o755)
    return binary
