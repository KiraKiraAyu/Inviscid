"""Materialize pinned GPUI crates and apply their ordered patches without changing Cargo caches."""
import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import shutil
import subprocess
import tarfile
import tempfile
import time
import tomllib
from urllib.request import urlopen


ROOT = Path(__file__).resolve().parents[2]
VERSION = '0.3.0'
STAMP = '.inviscid-patch.json'

# Each diff is relative to the root of the crate it patches.
PACKAGES = {
    'gpui': (
        '92c8921628e3982138048a3f759d156040a440ca299c99977a8472e4c311035c',
        ('stable-drop-guard.patch', 'image-cache-prepaint.patch',
         'inline-atomic-objects.patch', 'text-align-and-row-heights.patch',
         'inline-hard-breaks.patch'),
    ),
    'gpui-macros': (
        '162fc413a9240af4af03d54e03eb4d0f27854334243891dbcb53bf4a50662dfe',
        ('gpui-macros-stable.patch',),
    ),
    'gpui_platform_windows': (
        '95287a8a84146797f782a341fabb59650cb433cb24c5b02711406c3a5b30b700',
        ('windows-ime-input.patch', 'windows-text-baseline.patch', 'windows-clipboard-image.patch'),
    ),
    'gpui_platform_linux': (
        '661f1ddbc3dd778f083f4bdffc931dfc13ad02c6d4c1b6b434c4b85dbcf12f51',
        ('linux-xim.patch',),
    ),
    'gpui_renderer_wgpu': (
        '4e18c61ed6fc8c58788a14d847138a601f80e35298c7a51c03e5063624ab1a60',
        ('linux-text-baseline.patch',),
    ),
}


class PreparationError(RuntimeError):
    """A source or patch failed validation; existing output is preserved."""


def digest(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def tree_hashes(root):
    hashes = {}
    for parent, directories, files in os.walk(root):
        directories[:] = sorted(name for name in directories if name not in ('target', '.git'))
        for name in sorted(files):
            path = Path(parent) / name
            relative = path.relative_to(root).as_posix()
            if relative not in (STAMP, 'Cargo.lock'):
                hashes[relative] = digest(path)
    return hashes


def extract_archive(archive, destination, package='gpui'):
    """Extract regular crate files only, stripping the expected package prefix."""
    with tarfile.open(archive, 'r:gz') as source:
        members = source.getmembers()
        for member in members:
            path = PurePosixPath(member.name)
            if (not path.parts or path.parts[0] != f'{package}-{VERSION}'
                    or path.is_absolute() or '..' in path.parts
                    or '\\' in member.name or ':' in member.name
                    or not (member.isfile() or member.isdir())):
                raise PreparationError(f'Unsafe crate member: {member.name}')
        for member in members:
            relative = PurePosixPath(member.name).parts[1:]
            if not relative:
                continue
            target = destination.joinpath(*relative)
            if member.isdir():
                target.mkdir(parents=True, exist_ok=True)
            else:
                target.parent.mkdir(parents=True, exist_ok=True)
                with source.extractfile(member) as content, target.open('wb') as output:
                    shutil.copyfileobj(content, output)
                target.chmod(member.mode & 0o777)


def apply_patch(source, patch, ceiling):
    # Keep Git outside repository discovery even when staging inside this project.
    environment = dict(os.environ, GIT_CEILING_DIRECTORIES=str(ceiling.resolve()))
    for check in (True, False):
        command = ['git', '-c', 'core.autocrlf=false', 'apply', '--no-index', '--whitespace=nowarn']
        if check:
            command.append('--check')
        result = subprocess.run(command + [str(patch)], cwd=source, env=environment,
                                capture_output=True, text=True)
        if result.returncode:
            raise PreparationError(f'GPUI patch {patch.name} failed:\n{result.stderr.strip()}')


def validate_package(archive, patches, package):
    """Check a pinned archive and its full patch series without changing vendor output."""
    checksum, _ = PACKAGES[package]
    if digest(archive) != checksum:
        raise PreparationError(f'GPUI archive SHA-256 mismatch: {archive}')
    patch_texts = [patch.read_text(encoding='utf-8') for patch in patches]
    with tempfile.TemporaryDirectory(prefix='.gpui-validate-') as temporary:
        staging = Path(temporary).resolve()
        source = staging / 'source'
        source.mkdir()
        extract_archive(archive, source, package)
        manifest = tomllib.loads((source / 'Cargo.toml').read_text(encoding='utf-8'))
        if (manifest['package']['name'], manifest['package']['version']) != (package, VERSION):
            raise PreparationError(f'Crate manifest does not match {package} {VERSION}')
        for index, (patch, patch_text) in enumerate(zip(patches, patch_texts)):
            staged_patch = staging / f'{index}-{patch.name}'
            staged_patch.write_text(patch_text, encoding='utf-8', newline='\n')
            apply_patch(source, staged_patch, staging)


def validate_destination(destination):
    """Reject unmanaged or locally edited vendor trees before any package is replaced."""
    destination = Path(destination).absolute()
    if destination.is_symlink():
        raise PreparationError(f'Refusing a symlink destination: {destination}')
    if not destination.exists():
        return
    try:
        stamp = json.loads((destination / STAMP).read_text(encoding='utf-8'))
        expected = stamp['files']
    except (OSError, ValueError, KeyError) as error:
        raise PreparationError(f'Unmanaged GPUI directory: {destination}') from error
    if tree_hashes(destination) != expected:
        raise PreparationError(f'Generated GPUI has local changes; preserve them before preparing: {destination}')


def rename_directory(source, destination):
    """Allow brief Windows indexer/antivirus handles to release the directory."""
    for attempt in range(6):
        try:
            source.rename(destination)
            return
        except PermissionError:
            if os.name != 'nt' or attempt == 5:
                raise
            time.sleep(0.1)


def stage_package(destination, patches, archive, package='gpui'):
    """Build one verified crate under its destination parent without replacing output."""
    checksum, _ = PACKAGES[package]
    destination = Path(destination).absolute()
    if destination.is_symlink():
        raise PreparationError(f'Refusing a symlink destination: {destination}')
    if digest(archive) != checksum:
        raise PreparationError(f'GPUI archive SHA-256 mismatch: {archive}')
    # Normalize checkout line endings; git apply always receives the canonical diff.
    patch_texts = [patch.read_text(encoding='utf-8') for patch in patches]
    patch_hash = hashlib.sha256(json.dumps(patch_texts).encode('utf-8')).hexdigest()
    if destination.exists():
        try:
            stamp = json.loads((destination / STAMP).read_text(encoding='utf-8'))
            expected = stamp['files']
        except (OSError, ValueError, KeyError) as error:
            raise PreparationError(f'Unmanaged GPUI directory: {destination}') from error
        if tree_hashes(destination) != expected:
            raise PreparationError(f'Generated GPUI has local changes; preserve them before preparing: {destination}')
        if stamp.get('archive_sha256') == checksum and stamp.get('patch_sha256') == patch_hash:
            return None

    destination.parent.mkdir(parents=True, exist_ok=True)
    staging = Path(tempfile.mkdtemp(prefix='.gpui-', dir=destination.parent)).resolve()
    try:
        if not staging.is_relative_to(destination.parent.resolve()):
            raise PreparationError('Staging directory is outside the dependency directory')
        source = staging / 'source'
        source.mkdir()
        extract_archive(archive, source, package)
        manifest = tomllib.loads((source / 'Cargo.toml').read_text(encoding='utf-8'))
        if (manifest['package']['name'], manifest['package']['version']) != (package, VERSION):
            raise PreparationError(f'Crate manifest does not match {package} {VERSION}')
        for index, (patch, patch_text) in enumerate(zip(patches, patch_texts)):
            staged_patch = staging / f'{index}-{patch.name}'
            staged_patch.write_text(patch_text, encoding='utf-8', newline='\n')
            apply_patch(source, staged_patch, staging)
        stamp = {'archive_sha256': checksum, 'patch_sha256': patch_hash,
                 'files': tree_hashes(source)}
        (source / STAMP).write_text(json.dumps(stamp, indent=2) + '\n', encoding='utf-8')
        return destination, source, staging
    except Exception:
        shutil.rmtree(staging, ignore_errors=True)
        raise


def discard_staged(staged):
    for _, _, staging in staged:
        shutil.rmtree(staging, ignore_errors=True)


def stage_packages(packages):
    """Build every changed crate before any existing vendor tree is replaced."""
    staged = []
    try:
        for package, destination, patches, archive in packages:
            result = stage_package(destination, patches, archive, package)
            if result is not None:
                staged.append(result)
    except Exception:
        discard_staged(staged)
        raise
    return staged


def commit_packages(staged):
    """Replace staged vendor trees as a rollback-capable group operation."""
    committed = []
    try:
        for destination, source, staging in staged:
            record = {
                'destination': destination,
                'staging': staging,
                'previous': staging / 'previous',
                'previous_moved': False,
                'installed': False,
            }
            committed.append(record)
            if destination.exists():
                rename_directory(destination, record['previous'])
                record['previous_moved'] = True
            try:
                rename_directory(source, destination)
                record['installed'] = True
            except OSError:
                if record['previous_moved'] and not destination.exists():
                    rename_directory(record['previous'], destination)
                    record['previous_moved'] = False
                raise
    except OSError as error:
        rollback_errors = []
        for record in reversed(committed):
            destination = record['destination']
            if record['installed'] and destination.exists():
                failed_output = record['staging'] / 'failed-output'
                try:
                    rename_directory(destination, failed_output)
                    record['installed'] = False
                except OSError as rollback_error:
                    rollback_errors.append(rollback_error)
                    continue
            if record['previous_moved'] and record['previous'].exists():
                try:
                    if not destination.exists():
                        rename_directory(record['previous'], destination)
                        record['previous_moved'] = False
                except OSError as rollback_error:
                    rollback_errors.append(rollback_error)
        if rollback_errors:
            preserved = ', '.join(str(item[2]) for item in staged)
            details = '; '.join(str(error) for error in rollback_errors)
            raise PreparationError(
                f'GPUI replacement failed and rollback was incomplete: {details}. '
                f'Staged trees and backups were preserved at: {preserved}') from error
        discard_staged(staged)
        raise
    discard_staged(staged)


def prepare(destination, patches, archive, package='gpui'):
    """Prepare one crate and return whether its vendor tree changed."""
    staged = stage_package(destination, patches, archive, package)
    if staged is None:
        return False
    commit_packages([staged])
    return True


def find_archive(explicit, offline, package='gpui'):
    checksum, _ = PACKAGES[package]
    if explicit is not None:
        return explicit.resolve()
    filename = f'{package}-{VERSION}.crate'
    cargo_root = Path(os.environ.get('CARGO_HOME', Path.home() / '.cargo')).expanduser()
    local_cache = ROOT / 'target/dependency-archives'
    candidates = list((cargo_root / 'registry/cache').glob(f'*/{filename}'))
    if (local_cache / filename).is_file():
        candidates.append(local_cache / filename)
    for candidate in candidates:
        if digest(candidate) == checksum:
            return candidate
    if offline:
        raise PreparationError(f'No verified copy of {filename} in cache. Prepare once online.')
    local_cache.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='gpui-', dir=local_cache) as temporary:
        downloaded = Path(temporary) / filename
        url = f'https://static.crates.io/crates/{package}/{filename}'
        with urlopen(url, timeout=30) as response, downloaded.open('wb') as output:
            total = 0
            while chunk := response.read(1024 * 1024):
                total += len(chunk)
                if total > 32 * 1024 * 1024:
                    raise PreparationError('GPUI archive exceeds the expected download size limit')
                output.write(chunk)
        if digest(downloaded) != checksum:
            raise PreparationError('Downloaded GPUI archive SHA-256 mismatch')
        downloaded.replace(local_cache / filename)
    return local_cache / filename


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--archive', type=Path, help='Use this archive for the gpui crate only')
    parser.add_argument('--offline', action='store_true', help='Require all archives to be cached')
    arguments = parser.parse_args()
    try:
        packages = []
        for package, (_, names) in PACKAGES.items():
            archive = find_archive(arguments.archive if package == 'gpui' else None,
                                   arguments.offline, package)
            patches = [Path(__file__).with_name(name) for name in names]
            destination = ROOT / 'vendor' / package
            validate_destination(destination)
            validate_package(archive, patches, package)
            packages.append((package, destination, patches, archive))

        staged = stage_packages(packages)
        changed = bool(staged)
        commit_packages(staged)
    except (PreparationError, OSError, tarfile.TarError, ValueError, KeyError) as error:
        parser.exit(1, f'GPUI preparation failed: {error}\n')
    print('GPUI prepared.' if changed else 'GPUI already prepared. Source hashes verified.')


if __name__ == '__main__':
    main()
