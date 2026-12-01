#!/usr/bin/env python3
"""Generate and validate an Inviscid auto-update manifest (schema v1)."""

from __future__ import annotations

import argparse
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import re
import sys
import tomllib

SCHEMA_VERSION = 1
DEFAULT_REPO = "KiraKiraAyu/Inviscid"

# Strict SemVer 2.0.0 pattern (major.minor.patch[-prerelease][+build])
SEMVER_RE = re.compile(
    r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)"
    r"(?:-((?:0|[1-9]\d*|\d*[a-zA-Z-][0-9a-zA-Z-]*)"
    r"(?:\.(?:0|[1-9]\d*|\d*[a-zA-Z-][0-9a-zA-Z-]*))*))?"
    r"(?:\+([0-9a-zA-Z-]+(?:\.[0-9a-zA-Z-]+)*))?$"
)

TARGET_SPECS: tuple[tuple[str, str, str, str], ...] = (
    ("windows-x86_64-portable.zip", "x86_64-pc-windows-msvc", "zip", "inviscid.exe"),
    ("windows-aarch64-portable.zip", "aarch64-pc-windows-msvc", "zip", "inviscid.exe"),
    ("macos-aarch64.tar.gz", "aarch64-apple-darwin", "tar.gz", "Inviscid.app"),
    ("macos-x86_64.tar.gz", "x86_64-apple-darwin", "tar.gz", "Inviscid.app"),
    ("linux-x86_64.tar.gz", "x86_64-unknown-linux-gnu", "tar.gz", "inviscid"),
    ("linux-aarch64.tar.gz", "aarch64-unknown-linux-gnu", "tar.gz", "inviscid"),
)

# Manual installer artifacts included in SHA256SUMS.txt (not used by in-app self-updater).
EXTRA_CHECKSUM_SUFFIXES: tuple[str, ...] = (
    "windows-x86_64-setup.exe",
    "windows-aarch64-setup.exe",
    "macos-aarch64.dmg",
    "macos-x86_64.dmg",
)


class ManifestError(ValueError):
    """Raised when release inputs, artifacts, or version metadata are invalid."""


def validate_semver(value: str, label: str) -> str:
    if value.startswith("v"):
        raise ManifestError(f"{label} must not have a leading 'v': {value!r}")
    if not SEMVER_RE.match(value):
        raise ManifestError(f"{label} is not valid SemVer 2.0.0: {value!r}")
    return value


def verify_cargo_version(cargo_toml: Path, version: str) -> None:
    if not cargo_toml.is_file():
        raise ManifestError(f"Cargo.toml not found: {cargo_toml}")
    data = tomllib.loads(cargo_toml.read_text(encoding="utf-8"))
    package_version = data.get("package", {}).get("version")
    if package_version != version:
        raise ManifestError(
            f"Cargo.toml version ({package_version!r}) does not match release version ({version!r})"
        )


def load_notes(notes_file: Path | None) -> dict[str, str]:
    if notes_file is None:
        return {}
    if not notes_file.is_file():
        raise ManifestError(f"Notes file not found: {notes_file}")
    raw = json.loads(notes_file.read_text(encoding="utf-8"))
    if not isinstance(raw, dict) or not all(
        isinstance(k, str) and isinstance(v, str) for k, v in raw.items()
    ):
        raise ManifestError("Notes file must be a JSON object mapping locale strings to text")
    return dict(raw)


CHANGELOG_HEADING_RE = re.compile(r"^##\s+(.+?)\s*$")


def _normalize_changelog_version(heading_text: str) -> str:
    """Extract the version token from a `## ...` changelog heading."""
    text = heading_text.strip()
    if text.startswith("["):
        end = text.find("]")
        if end != -1:
            text = text[1:end].strip()
    else:
        text = re.split(r"\s+", text, maxsplit=1)[0]
    return text.lstrip("v")


def extract_changelog_section(changelog_path: Path, version: str) -> str | None:
    """Return the markdown body for `version` from a Keep-a-Changelog file, or None."""
    if not changelog_path.is_file():
        raise ManifestError(f"Changelog file not found: {changelog_path}")

    target = version.lstrip("v")
    lines = changelog_path.read_text(encoding="utf-8").splitlines()
    collecting = False
    collected: list[str] = []

    for line in lines:
        match = CHANGELOG_HEADING_RE.match(line)
        if match:
            if collecting:
                break
            if _normalize_changelog_version(match.group(1)) == target:
                collecting = True
            continue
        if collecting:
            collected.append(line)

    if not collecting:
        return None

    body = "\n".join(collected).strip()
    return body or None


def sha256_file(path: Path) -> tuple[int, str]:
    size = path.stat().st_size
    if size <= 0:
        raise ManifestError(f"Artifact must not be empty (0 bytes): {path}")
    with path.open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest().lower()
    if len(digest) != 64:
        raise ManifestError(f"Unexpected SHA-256 digest length for {path}")
    return size, digest


def build_manifest(
    *,
    version: str,
    tag: str,
    artifacts_dir: Path,
    cargo_toml: Path | None,
    repo: str,
    min_updater_version: str | None,
    pub_date: str | None,
    notes_file: Path | None,
    changelog: Path | None = None,
) -> tuple[dict[str, object], list[tuple[str, str]], str | None]:
    validate_semver(version, "--version")
    if min_updater_version is not None:
        validate_semver(min_updater_version, "--min-updater-version")

    if cargo_toml is not None:
        verify_cargo_version(cargo_toml, version)

    if not artifacts_dir.is_dir():
        raise ManifestError(f"Artifacts directory does not exist: {artifacts_dir}")

    targets: dict[str, dict[str, object]] = {}
    checksums: list[tuple[str, str]] = []

    for suffix, triple, fmt, entry in TARGET_SPECS:
        asset_name = f"inviscid-{tag}-{suffix}"
        candidate = artifacts_dir / asset_name
        if not candidate.exists():
            continue
        if not candidate.is_file() or candidate.is_symlink():
            raise ManifestError(f"Artifact must be a regular non-symlink file: {candidate}")
        size, digest = sha256_file(candidate)
        targets[triple] = {
            "asset_name": asset_name,
            "size": size,
            "sha256": digest,
            "format": fmt,
            "entry": entry,
        }
        checksums.append((digest, asset_name))

    if not targets:
        raise ManifestError(
            f"No matching release archives found in {artifacts_dir} for tag {tag!r}"
        )

    for suffix in EXTRA_CHECKSUM_SUFFIXES:
        asset_name = f"inviscid-{tag}-{suffix}"
        candidate = artifacts_dir / asset_name
        if not candidate.exists():
            continue
        if not candidate.is_file() or candidate.is_symlink():
            raise ManifestError(f"Artifact must be a regular non-symlink file: {candidate}")
        _, digest = sha256_file(candidate)
        checksums.append((digest, asset_name))

    effective_pub_date = pub_date or datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    manifest: dict[str, object] = {
        "schema_version": SCHEMA_VERSION,
        "version": version,
        "tag": tag,
        "pub_date": effective_pub_date,
    }
    if min_updater_version is not None:
        manifest["min_updater_version"] = min_updater_version
    manifest["release_notes_url"] = f"https://github.com/{repo}/releases/tag/{tag}"
    changelog_section = extract_changelog_section(changelog, version) if changelog is not None else None
    notes = load_notes(notes_file)
    if not notes and changelog_section is not None:
        notes = {"en": changelog_section}
    manifest["notes"] = notes
    manifest["targets"] = targets

    checksums.sort(key=lambda item: item[1])
    return manifest, checksums, changelog_section


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--version", required=True, help="SemVer version without leading 'v'")
    parser.add_argument("--tag", help="Git release tag (defaults to v<version>)")
    parser.add_argument("--artifacts-dir", type=Path, required=True, help="Directory with release archives")
    parser.add_argument("--output", type=Path, required=True, help="Output manifest JSON path")
    parser.add_argument(
        "--cargo-toml",
        type=Path,
        default=Path("Cargo.toml"),
        help="Cargo.toml path to cross-check package version (default: Cargo.toml)",
    )
    parser.add_argument("--repo", default=DEFAULT_REPO, help="GitHub owner/repo slug")
    parser.add_argument("--min-updater-version", help="Minimum updater SemVer before forcing manual upgrade")
    parser.add_argument("--pub-date", help="ISO-8601 UTC publish timestamp")
    parser.add_argument("--notes-file", type=Path, help="Optional JSON file with localized release notes")
    parser.add_argument("--changelog", type=Path, help="Optional CHANGELOG.md file to extract version notes from")
    parser.add_argument("--release-notes-out", type=Path, help="Optional path to write extracted markdown release notes")
    parser.add_argument("--sha256sums-out", type=Path, help="Optional path to write SHA256SUMS.txt")
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    tag = args.tag or f"v{args.version}"
    try:
        manifest, checksums, changelog_section = build_manifest(
            version=args.version,
            tag=tag,
            artifacts_dir=args.artifacts_dir,
            cargo_toml=args.cargo_toml,
            repo=args.repo,
            min_updater_version=args.min_updater_version,
            pub_date=args.pub_date,
            notes_file=args.notes_file,
            changelog=args.changelog,
        )
    except (ManifestError, OSError, ValueError, tomllib.TOMLDecodeError) as err:
        print(f"error: {err}", file=sys.stderr)
        return 1

    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(
        json.dumps(manifest, indent=2, ensure_ascii=False) + "\n",
        encoding="utf-8",
        newline="\n",
    )

    if args.sha256sums_out is not None:
        args.sha256sums_out.parent.mkdir(parents=True, exist_ok=True)
        lines = [f"{digest}  {name}\n" for digest, name in checksums]
        args.sha256sums_out.write_text("".join(lines), encoding="utf-8", newline="\n")

    if args.release_notes_out is not None:
        if changelog_section is not None:
            args.release_notes_out.parent.mkdir(parents=True, exist_ok=True)
            args.release_notes_out.write_text(changelog_section + "\n", encoding="utf-8", newline="\n")
        elif args.release_notes_out.exists():
            args.release_notes_out.unlink()

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
