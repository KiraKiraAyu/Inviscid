"""Behavioral checks for reproducible, non-destructive Wasmtime preparation."""
import hashlib
import io
from pathlib import Path
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import prepare as subject


class PreparationTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix='wasmtime-prepare-test-')
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.destination = self.root / 'vendor' / 'wasmtime-internal-cranelift'
        self.archive = self.make_archive()
        self.patch = self.make_patch(2)
        checksum = hashlib.sha256(self.archive.read_bytes()).hexdigest()
        self.checksum_patch = patch.dict(
            subject.PACKAGES,
            {'wasmtime-internal-cranelift': (checksum, ('fix.patch',))},
        )
        self.checksum_patch.start()
        self.addCleanup(self.checksum_patch.stop)

    def make_archive(self, extra=(), filename='wasmtime-internal-cranelift.crate'):
        archive = self.root / filename
        prefix = f'wasmtime-internal-cranelift-{subject.VERSION}'
        members = [
            (
                f'{prefix}/Cargo.toml',
                f'[package]\nname = "wasmtime-internal-cranelift"\nversion = "{subject.VERSION}"\n'.encode(),
            ),
            (f'{prefix}/src/lib.rs', b'pub const VALUE: u8 = 1;\n'),
        ]
        with tarfile.open(archive, 'w:gz') as stream:
            for name, content in members:
                member = tarfile.TarInfo(name)
                member.size = len(content)
                stream.addfile(member, io.BytesIO(content))
            for member in extra:
                stream.addfile(member)
        return archive

    def make_patch(self, value, filename='fix.patch'):
        path = self.root / filename
        path.write_bytes((
            'diff --git a/src/lib.rs b/src/lib.rs\n'
            '--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n'
            '-pub const VALUE: u8 = 1;\n'
            f'+pub const VALUE: u8 = {value};\n'
        ).encode())
        return path

    def contents(self):
        return {
            path.relative_to(self.destination): path.read_bytes()
            for path in self.destination.rglob('*')
            if path.is_file()
        }

    def prepare(self, patch_path=None):
        return subject.prepare(self.destination, [patch_path or self.patch], self.archive)

    def test_prepares_verified_archive_with_real_git_patch(self):
        self.assertTrue(self.prepare())
        self.assertEqual(
            (self.destination / 'src/lib.rs').read_bytes(),
            b'pub const VALUE: u8 = 2;\n',
        )
        self.assertTrue((self.destination / 'Cargo.toml').is_file())
        self.assertTrue((self.destination / subject.STAMP).is_file())

    def test_repeated_prepare_is_idempotent_and_preserves_timestamps(self):
        self.assertTrue(self.prepare())
        target = self.destination / 'src/lib.rs'
        mtime_ns = target.stat().st_mtime_ns
        self.assertFalse(self.prepare())
        self.assertEqual(target.stat().st_mtime_ns, mtime_ns)

    def test_checksum_mismatch_is_rejected(self):
        tampered = self.root / 'tampered.crate'
        tampered.write_bytes(self.archive.read_bytes() + b'x')
        with self.assertRaises(subject.PreparationError):
            subject.prepare(self.destination, [self.patch], tampered)
        self.assertFalse(self.destination.exists())

    def test_unsafe_tar_member_is_rejected(self):
        prefix = f'wasmtime-internal-cranelift-{subject.VERSION}'
        traversal = tarfile.TarInfo(f'{prefix}/../escape.txt')
        traversal.size = 0
        unsafe_archive = self.make_archive(extra=[traversal], filename='unsafe.crate')
        checksum = hashlib.sha256(unsafe_archive.read_bytes()).hexdigest()
        with patch.dict(
            subject.PACKAGES,
            {'wasmtime-internal-cranelift': (checksum, ('fix.patch',))},
        ):
            with self.assertRaises(subject.PreparationError):
                subject.prepare(self.destination, [self.patch], unsafe_archive)
        self.assertFalse(self.destination.exists())

        symlink = tarfile.TarInfo(f'{prefix}/link')
        symlink.type = tarfile.SYMTYPE
        symlink.linkname = '/etc/passwd'
        symlink_archive = self.make_archive(extra=[symlink], filename='symlink.crate')
        checksum = hashlib.sha256(symlink_archive.read_bytes()).hexdigest()
        with patch.dict(
            subject.PACKAGES,
            {'wasmtime-internal-cranelift': (checksum, ('fix.patch',))},
        ):
            with self.assertRaises(subject.PreparationError):
                subject.prepare(self.destination, [self.patch], symlink_archive)
        self.assertFalse(self.destination.exists())

    def test_unmanaged_or_edited_destination_is_refused(self):
        self.destination.mkdir(parents=True)
        (self.destination / 'stray.txt').write_text('keep me', encoding='utf-8')
        with self.assertRaises(subject.PreparationError):
            subject.validate_destination(self.destination)
        self.assertTrue((self.destination / 'stray.txt').is_file())

        (self.destination / 'stray.txt').unlink()
        self.destination.rmdir()
        self.assertTrue(self.prepare())
        (self.destination / 'src/lib.rs').write_bytes(b'pub const VALUE: u8 = 99;\n')
        with self.assertRaises(subject.PreparationError):
            self.prepare()
        self.assertEqual(
            (self.destination / 'src/lib.rs').read_bytes(),
            b'pub const VALUE: u8 = 99;\n',
        )

    def test_failed_patch_preserves_existing_output(self):
        self.assertTrue(self.prepare())
        before = self.contents()
        conflicting = self.make_patch(3, 'conflicting.patch')
        with self.assertRaises(subject.PreparationError):
            subject.prepare(self.destination, [self.patch, conflicting], self.archive)
        self.assertEqual(self.contents(), before)


if __name__ == '__main__':
    unittest.main()
