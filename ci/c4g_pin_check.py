"""The vendored C4G must be qb's `docs/openapi-gateway.json` at the pin byte for byte.

`python3 ci/c4g_pin_check.py UPSTREAM VENDORED` exits 0 on equal bytes, else 1 with the first
differing line as a GitHub error annotation. Stdlib only.
"""

from __future__ import annotations

import sys
from pathlib import Path

from annotations import annotate


def difference(upstream: bytes, vendored: bytes) -> str | None:
    """None for equal bytes, else the first differing line (1-based) of both sides."""
    if upstream == vendored:
        return None
    ups, vens = upstream.split(b"\n"), vendored.split(b"\n")
    line = next((i for i, (u, v) in enumerate(zip(ups, vens)) if u != v), min(len(ups), len(vens)))

    def side(lines: list[bytes]) -> str:
        return repr(lines[line].decode("utf-8", "replace")[:200]) if line < len(lines) else "end of file"

    return f"line {line + 1}: qb at the pin has {side(ups)}, the vendored copy has {side(vens)}"


def main(argv: list[str]) -> int:
    if len(argv) != 2:
        print("usage: c4g_pin_check.py UPSTREAM VENDORED", file=sys.stderr)
        return 2
    upstream, vendored = (Path(p) for p in argv)
    found = difference(upstream.read_bytes(), vendored.read_bytes())
    if found is None:
        print(f"{vendored} is qb's docs/openapi-gateway.json at the pin byte for byte")
        return 0
    annotate("error", "C4G differs from the qb pin",
             f"{vendored} {found}; re-vendor it with a pin bump or revert it")
    return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
