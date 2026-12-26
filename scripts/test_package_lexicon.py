import hashlib
from pathlib import Path
import tempfile
import unittest
from unittest import mock

from scripts import package_lexicon as pack


class LexiconPackageTests(unittest.TestCase):
    def test_version_is_three_canonical_u32_parts(self):
        self.assertTrue(pack.plain_version("0.6.4294967295"))
        for bad in ("0.6.01", "v1.0.1", "1１.0.1", "0.0.4294967296", "1.0"):
            self.assertFalse(pack.plain_version(bad), bad)

    def test_failed_sidecar_write_does_not_publish_a_partial_pair(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            out = root / "out"
            (root / "terms.tsv").write_bytes(b"ni\tone\t1\n")
            write = Path.write_bytes

            def fail_checksum(path, data):
                if path.name.endswith(".sha256"):
                    raise OSError("sidecar write failed")
                return write(path, data)

            with mock.patch.object(Path, "write_bytes", fail_checksum):
                with self.assertRaises((pack.PackagingError, OSError)):
                    pack.build_package("1.2.3", root, out)
            self.assertEqual(list(out.iterdir()), [])

    def test_force_checks_both_destinations_before_replacing_either(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            out = root / "out"
            out.mkdir()
            (root / "terms.tsv").write_bytes(b"ni\tnew\t1\n")
            package = out / "flower-lexicon-1.2.3.bin"
            package.write_bytes(b"old")
            sidecar = out / (package.name + ".sha256")
            sidecar.mkdir()
            with self.assertRaises((pack.PackagingError, OSError)):
                pack.build_package("1.2.3", root, out, force=True)
            self.assertEqual(package.read_bytes(), b"old")
            self.assertTrue(sidecar.is_dir())
            self.assertEqual(set(out.iterdir()), {package, sidecar})

    def test_pair_publication_rolls_back_and_force_retries_cleanly(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            out = root / "out"
            terms = root / "terms.tsv"
            terms.write_bytes(b"ni\told\t1\n")
            package, checksum, _ = pack.build_package("1.2.3", root, out)
            original = (package.read_bytes(), checksum.read_bytes())
            terms.write_bytes(b"ni\tnew\t2\n")
            publish = pack.artifacts._publish_no_overwrite

            def fail_checksum(source, target):
                if source.name == checksum.name:
                    raise pack.PackagingError("sidecar publish failed")
                return publish(source, target)

            with self.assertRaisesRegex(pack.PackagingError, "--force"):
                pack.build_package("1.2.3", root, out)
            with mock.patch.object(pack.artifacts, "_publish_no_overwrite", side_effect=fail_checksum):
                with self.assertRaisesRegex(pack.PackagingError, "sidecar publish failed"):
                    pack.build_package("1.2.3", root, out, force=True)
            self.assertEqual((package.read_bytes(), checksum.read_bytes()), original)
            self.assertEqual(set(out.iterdir()), {package, checksum})
            pack.build_package("1.2.3", root, out, force=True)
            self.assertEqual(package.read_bytes(), terms.read_bytes())
            digest = hashlib.sha256(terms.read_bytes()).hexdigest()
            self.assertEqual(checksum.read_bytes(), f"{digest}  {package.name}\n".encode())
            self.assertEqual(set(out.iterdir()), {package, checksum})

    def test_external_replacement_during_rollback_preserves_backup_and_new_owner(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            out = root / "out"
            terms = root / "terms.tsv"
            terms.write_bytes(b"ni\told\t1\n")
            package, checksum, _ = pack.build_package("1.2.3", root, out)
            old_checksum = checksum.read_bytes()
            terms.write_bytes(b"ni\tnew\t2\n")
            publish = pack.artifacts._publish_no_overwrite

            def replace_then_fail(source, target):
                if source.name == checksum.name:
                    external = root / "unrelated.bin"
                    external.write_bytes(b"other")
                    external.replace(package)
                    raise pack.PackagingError("external writer")
                return publish(source, target)

            with mock.patch.object(pack.artifacts, "_publish_no_overwrite", side_effect=replace_then_fail):
                with self.assertRaisesRegex(pack.PackagingError, "备份保留"):
                    pack.build_package("1.2.3", root, out, force=True)
            self.assertEqual(package.read_bytes(), b"other")
            self.assertEqual(checksum.read_bytes(), old_checksum)
            backup = next(out.rglob(package.name + ".previous"))
            self.assertEqual(backup.read_bytes(), b"ni\told\t1\n")
            with self.assertRaisesRegex(pack.PackagingError, "待恢复"):
                pack.build_package("1.2.3", root, out, force=True)
            self.assertEqual(backup.read_bytes(), b"ni\told\t1\n")

    def test_competing_publishers_cannot_overwrite_one_another(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            out = root / "out"
            (root / "terms.tsv").write_bytes(b"ni\tone\t1\n")
            publish = pack.artifacts._publish_no_overwrite

            def concurrent(source, target):
                if target.suffix == ".bin":
                    with self.assertRaisesRegex(pack.PackagingError, "同版本"):
                        pack.build_package("1.2.3", root, out, force=True)
                else:
                    target.write_bytes(b"other")
                return publish(source, target)

            with mock.patch.object(pack.artifacts, "_publish_no_overwrite", side_effect=concurrent):
                with self.assertRaisesRegex(pack.PackagingError, "拒绝覆盖"):
                    pack.build_package("1.2.3", root, out)
            other = out / "flower-lexicon-1.2.3.bin.sha256"
            self.assertEqual(list(out.iterdir()), [other])
            self.assertEqual(other.read_bytes(), b"other")

    def test_force_replaces_only_named_outputs_not_an_existing_hard_link(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            out = root / "out"
            out.mkdir()
            source = root / "original.bin"
            source.write_bytes(b"original")
            target = out / "flower-lexicon-1.2.3.bin"
            target.hardlink_to(source)
            terms = root / "terms.tsv"
            terms.write_bytes(b"ni\tnew\t2\n")
            package, _, _ = pack.build_package("1.2.3", root, out, force=True)
            self.assertEqual(package.read_bytes(), terms.read_bytes())
            self.assertEqual(source.read_bytes(), b"original")
            self.assertFalse(package.samefile(source))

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
