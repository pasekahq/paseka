"""Unit tests of ci/c4g_pin_check.py: `python3 ci/test_c4g_pin_check.py`."""

import contextlib
import io
import tempfile
import unittest
from pathlib import Path

from c4g_pin_check import difference, main

VENDORED = Path(__file__).resolve().parent.parent / "contracts" / "c4g-qb-gateway.openapi.json"


def run(upstream: bytes) -> tuple[int, str]:
    """The check of the vendored C4G against `upstream` as the pinned qb's file, with its output."""
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "openapi-gateway.json"
        path.write_bytes(upstream)
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            status = main([str(path), str(VENDORED)])
    return status, out.getvalue()


class PinCheck(unittest.TestCase):
    def test_an_identical_copy_passes(self):
        self.assertEqual(run(VENDORED.read_bytes())[0], 0)

    def test_an_altered_value_fails_naming_its_line(self):
        text = VENDORED.read_bytes()
        altered = text.replace(b'"no_route"', b'"no_route", "no_login_for_tag"', 1)
        self.assertNotEqual(altered, text)
        line = text[: text.index(b'"no_route"')].count(b"\n") + 1
        status, out = run(altered)
        self.assertEqual(status, 1)
        self.assertIn("::error title=C4G differs from the qb pin::", out)
        self.assertIn(f"{VENDORED} line {line}: ", out)

    def test_a_whitespace_only_change_fails(self):
        self.assertEqual(run(VENDORED.read_bytes() + b"\n")[0], 1)

    def test_a_shorter_upstream_names_the_end_of_file(self):
        self.assertEqual(difference(b"a", b"a\nb"),
                         "line 2: qb at the pin has end of file, the vendored copy has 'b'")


if __name__ == "__main__":
    unittest.main()
