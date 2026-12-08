"""Unit tests of ci/release_pins.py: `python3 -m unittest ci.test_release_pins`."""

import tomllib
import unittest
from pathlib import Path

from ci.release_pins import LockError, section

ROOT = Path(__file__).resolve().parent.parent

LOCK = """
version = 1

[products.qb]
repo = "https://github.com/pasekahq/quota-balancer"
class = 1
version = "0.3.0"
commit = "b6c63342efa5265dbd214d45cca221a2ba3e8152"

[products.gate]
repo = "https://github.com/pasekahq/paseka-gate.git"
class = 1
version = "1.2.3"
commit = "0123456789abcdef0123456789abcdef01234567"
"""


class Pins(unittest.TestCase):
    def test_one_line_per_product_in_file_order(self):
        text = section(tomllib.loads(LOCK))
        self.assertEqual(text.splitlines()[-2:], [
            "- **qb** 0.3.0: [pasekahq/quota-balancer v0.3.0]"
            "(https://github.com/pasekahq/quota-balancer/releases/tag/v0.3.0), commit `b6c63342efa5`",
            "- **gate** 1.2.3: [pasekahq/paseka-gate v1.2.3]"
            "(https://github.com/pasekahq/paseka-gate/releases/tag/v1.2.3), commit `0123456789ab`",
        ])
        self.assertTrue(text.startswith("## Pinned products\n"))

    def test_the_checkout_lock_names_qb(self):
        lock = tomllib.loads((ROOT / "ecosystem.lock").read_text(encoding="utf-8"))
        self.assertIn(f"- **qb** {lock['products']['qb']['version']}: ", section(lock))

    def test_a_product_without_version_fails(self):
        with self.assertRaisesRegex(LockError, r"\[products.qb\] has no version"):
            section(tomllib.loads('[products.qb]\nrepo = "x"\ncommit = "y"\n'))

    def test_no_products_fails(self):
        with self.assertRaises(LockError):
            section({"version": 1})


if __name__ == "__main__":
    unittest.main()
