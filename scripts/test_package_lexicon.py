import hashlib
from pathlib import Path
import tempfile
import unittest

from scripts import package_lexicon as pack


class LexiconPackageTests(unittest.TestCase):
    def test_version_is_three_canonical_u32_parts(self):
        self.assertTrue(pack.plain_version("0.6.4294967295"))
        for bad in ("0.6.01", "v1.0.1", "1１.0.1", "0.0.4294967296", "1.0"):
            self.assertFalse(pack.plain_version(bad), bad)

    def test_readings_match_the_engine(self):
        for good in ("nv'er", "san'd'da'yin", "x" * 256):
            self.assertTrue(pack.valid_reading(good))
        for bad in ("", "ni2", "ni-", "ni hao", "'ni", "ni''hao", "ni'", "x" * 257):
            self.assertFalse(pack.valid_reading(bad), bad)

    def test_bad_rows_fail_before_publication_and_emoji_sequences_survive(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            out = root / "out"
            table = root / "terms.tsv"
            for row in ("ni\t你\x80好\t1", "ni\t你\x85好\t1", "ni\t你\t" + "9" * 5000):
                table.write_text(row, encoding="utf8")
                with self.assertRaises(pack.PackagingError):
                    pack.build_package("1.2.3", root, out)
                self.assertFalse(out.exists())
            payload = "jia\t👩‍👩‍👧\t42\n".encode()
            table.write_bytes(payload)
            path, sidecar, count = pack.build_package("1.2.3", root, out)
            self.assertEqual(count, 1)
            self.assertEqual(path.read_bytes(), payload)
            self.assertEqual(sidecar.read_text().split(), [hashlib.sha256(payload).hexdigest(), path.name])
