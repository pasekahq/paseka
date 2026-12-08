"""The section of a release description that names the products the release pins.

``python3 ci/release_pins.py ECOSYSTEM_LOCK`` prints, in Markdown, one line per product of
``ecosystem.lock`` (ADR-0002, ADR-0003) in the order of the file: its name, its pinned version,
the release of that version in its repository and the pinned commit. Workflow ``release.yml``
(job ``notes``) puts it into the release description, so the owner sees which qb (and, once they
are pinned, which gate and ummanu) a release runs with. Exit 1 with one line on a lock it cannot
read.
"""

from __future__ import annotations

import sys
import tomllib
from pathlib import Path


class LockError(Exception):
    pass


def pins(lock: dict) -> list[dict[str, str]]:
    """The products of a parsed ``ecosystem.lock``, each with name, version, repo and commit."""
    products = lock.get("products")
    if not isinstance(products, dict) or not products:
        raise LockError("ecosystem.lock names no [products.*] table")
    found = []
    for name, product in products.items():
        if not isinstance(product, dict):
            raise LockError(f"[products.{name}] is not a table")
        entry = {"name": name}
        for key in ("version", "repo", "commit"):
            value = product.get(key)
            if not isinstance(value, str) or not value:
                raise LockError(f"[products.{name}] has no {key}")
            entry[key] = value
        found.append(entry)
    return found


def section(lock: dict) -> str:
    """The Markdown section of the pins, ending with a newline."""
    lines = ["## Pinned products", "", "The separate products this release runs with, as "
             "`ecosystem.lock` pins them at this tag:", ""]
    for pin in pins(lock):
        repo = pin["repo"].removesuffix("/").removesuffix(".git")
        shown = repo.removeprefix("https://github.com/")
        tag = f"v{pin['version']}"
        lines.append(f"- **{pin['name']}** {pin['version']}: [{shown} {tag}]({repo}/releases/tag/{tag}), "
                     f"commit `{pin['commit'][:12]}`")
    return "\n".join(lines) + "\n"


def main(argv: list[str]) -> int:
    if len(argv) != 2:
        print("usage: python3 ci/release_pins.py ECOSYSTEM_LOCK", file=sys.stderr)
        return 2
    try:
        lock = tomllib.loads(Path(argv[1]).read_text(encoding="utf-8"))
        sys.stdout.write(section(lock))
    except (OSError, UnicodeDecodeError, tomllib.TOMLDecodeError, LockError) as e:
        print(f"release_pins.py: {argv[1]}: {e}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
