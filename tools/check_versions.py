#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Validate Walkie desktop and Android version consistency."""

import argparse
from pathlib import Path
import plistlib
import re
import subprocess
import sys
import tomllib

SEMVER_RE = re.compile(r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)")
ANDROID_VERSION_RE = re.compile(
    r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-preview)?"
)
POSITIVE_INT_RE = re.compile(r"[1-9][0-9]*")
EXPECTED_ANDROID_APP_ID = "app.walkie.android"


def parse_semver(value: str) -> tuple[int, int, int]:
    match = SEMVER_RE.fullmatch(value)
    if not match:
        raise ValueError(f"Expected MAJOR.MINOR.PATCH version, got {value!r}")
    return tuple(int(part) for part in match.groups())


def latest_desktop_tag_build(root: Path) -> tuple[tuple[int, int, int], str, int] | None:
    if not (root / ".git").exists():
        return None
    proc = subprocess.run(
        ["git", "-C", str(root), "tag", "-l", "v*.*.*"],
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        return None
    candidates: list[tuple[tuple[int, int, int], str]] = []
    for line in proc.stdout.splitlines():
        tag = line.strip()
        if tag.startswith("v") and SEMVER_RE.fullmatch(tag[1:]):
            candidates.append((parse_semver(tag[1:]), tag))
    for semver, tag in sorted(candidates, reverse=True):
        show = subprocess.run(
            ["git", "-C", str(root), "show", f"{tag}:macos/Info.plist"],
            capture_output=True,
            check=False,
        )
        if show.returncode != 0:
            continue
        info = plistlib.loads(show.stdout)
        build_raw = info.get("CFBundleVersion")
        if isinstance(build_raw, str) and POSITIVE_INT_RE.fullmatch(build_raw):
            return semver, tag, int(build_raw)
    return None


def check_desktop(
    root: Path,
    *,
    require_notes: bool = True,
    check_monotonic_build: bool = True,
) -> dict[str, object]:
    cargo_path = root / "Cargo.toml"
    cargo_data = tomllib.loads(cargo_path.read_text(encoding="utf-8"))
    version = cargo_data.get("package", {}).get("version")
    if not isinstance(version, str):
        raise ValueError("Cargo.toml missing [package].version")
    major, minor, patch = parse_semver(version)

    lock_path = root / "Cargo.lock"
    lock_packages = tomllib.loads(lock_path.read_text(encoding="utf-8")).get("package", [])
    walkie_entries = [p for p in lock_packages if p.get("name") == "walkie"]
    if len(walkie_entries) != 1 or walkie_entries[0].get("version") != version:
        found = [p.get("version") for p in walkie_entries]
        raise ValueError(f"Cargo.lock walkie version mismatch: expected {version!r}, found {found!r}")

    plist_path = root / "macos" / "Info.plist"
    with plist_path.open("rb") as fh:
        plist_data = plistlib.load(fh)
    short_version = plist_data.get("CFBundleShortVersionString")
    if short_version != version:
        raise ValueError(
            f"macos/Info.plist CFBundleShortVersionString mismatch: expected {version!r}, got {short_version!r}"
        )
    bundle_raw = plist_data.get("CFBundleVersion")
    if not isinstance(bundle_raw, str) or not POSITIVE_INT_RE.fullmatch(bundle_raw):
        raise ValueError(
            f"macos/Info.plist CFBundleVersion must be a positive integer string, got {bundle_raw!r}"
        )
    bundle_version = int(bundle_raw)

    if check_monotonic_build:
        latest = latest_desktop_tag_build(root)
        if latest is not None:
            tag_semver, tag_name, tag_build = latest
            if (major, minor, patch) > tag_semver and bundle_version <= tag_build:
                raise ValueError(
                    f"macos/Info.plist CFBundleVersion ({bundle_version}) must be greater than "
                    f"{tag_name} ({tag_build}) for newer desktop version {version}"
                )
            if (major, minor, patch) == tag_semver and bundle_version < tag_build:
                raise ValueError(
                    f"macos/Info.plist CFBundleVersion ({bundle_version}) is lower than "
                    f"{tag_name} ({tag_build})"
                )

    rc_path = root / "res" / "walkie.rc"
    rc_text = rc_path.read_text(encoding="utf-8")
    quad = f"{major},{minor},{patch},0"
    for key in ("FILEVERSION", "PRODUCTVERSION"):
        if not re.search(rf"(?m)^\s*{key}\s+{re.escape(quad)}\s*$", rc_text):
            raise ValueError(f"res/walkie.rc {key} mismatch: expected {quad}")
    for key in ("FileVersion", "ProductVersion"):
        expected_entry = f'"{key}", "{version}\\0"'
        if expected_entry not in rc_text:
            raise ValueError(f"res/walkie.rc {key} string mismatch: expected {expected_entry}")

    notes_ok = False
    if require_notes:
        notes_path = root / "release-notes" / f"v{version}.md"
        if not notes_path.is_file() or not notes_path.read_text(encoding="utf-8").strip():
            raise ValueError(f"Missing or empty release notes: {notes_path.relative_to(root)}")
        notes_ok = True

    return {
        "version": version,
        "bundle_version": bundle_version,
        "notes_checked": notes_ok,
    }


def parse_android_version(value: str) -> tuple[int, int, int, int]:
    match = ANDROID_VERSION_RE.fullmatch(value)
    if not match:
        raise ValueError(
            f"android/app/build.gradle versionName must match MAJOR.MINOR.PATCH[-preview], got {value!r}"
        )
    major, minor, patch = (int(part) for part in match.groups())
    return major, minor, patch, 0 if value.endswith("-preview") else 1


def _parse_android_gradle_version(text: str) -> tuple[tuple[int, int, int, int], str, int]:
    code_match = re.search(r"(?m)^\s*versionCode\s*(?:=\s*)?([^\s/]+)\s*(?://.*)?$", text)
    if not code_match or not POSITIVE_INT_RE.fullmatch(code_match.group(1)):
        found = code_match.group(1) if code_match else None
        raise ValueError(
            f"android/app/build.gradle versionCode must be a positive integer, got {found!r}"
        )
    version_code = int(code_match.group(1))

    name_match = re.search(r"""(?m)^\s*versionName\s*(?:=\s*)?['"]([^'"]+)['"]\s*$""", text)
    if not name_match:
        raise ValueError("android/app/build.gradle missing versionName")
    version_name = name_match.group(1)
    version_key = parse_android_version(version_name)
    return version_key, version_name, version_code


def head_android_version(root: Path) -> tuple[tuple[int, int, int, int], str, int] | None:
    if not (root / ".git").exists():
        return None
    proc = subprocess.run(
        ["git", "-C", str(root), "show", "HEAD:android/app/build.gradle"],
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        return None
    try:
        return _parse_android_gradle_version(proc.stdout)
    except ValueError:
        return None


def check_android(
    root: Path,
    *,
    check_monotonic_build: bool = True,
) -> dict[str, object]:
    gradle_path = root / "android" / "app" / "build.gradle"
    text = gradle_path.read_text(encoding="utf-8")

    app_id_match = re.search(r"""(?m)^\s*applicationId\s*(?:=\s*)?['"]([^'"]+)['"]\s*$""", text)
    if not app_id_match:
        raise ValueError("android/app/build.gradle missing applicationId")
    app_id = app_id_match.group(1)
    if app_id != EXPECTED_ANDROID_APP_ID:
        raise ValueError(
            f"android/app/build.gradle applicationId mismatch: expected {EXPECTED_ANDROID_APP_ID!r}, got {app_id!r}"
        )

    version_key, version_name, version_code = _parse_android_gradle_version(text)

    if check_monotonic_build:
        head = head_android_version(root)
        if head is not None:
            head_key, head_name, head_code = head
            if version_key < head_key:
                raise ValueError(
                    f"android/app/build.gradle versionName ({version_name}) is lower than "
                    f"HEAD ({head_name})"
                )
            if version_code < head_code:
                raise ValueError(
                    f"android/app/build.gradle versionCode ({version_code}) is lower than "
                    f"HEAD ({head_code})"
                )
            if version_key > head_key and version_code <= head_code:
                raise ValueError(
                    f"android/app/build.gradle versionCode ({version_code}) must be greater than "
                    f"HEAD ({head_code}) for newer Android version {version_name} (HEAD: {head_name})"
                )

    suffixes = re.findall(r"""(?m)^\s*versionNameSuffix\s*(?:=\s*)?['"]([^'"]+)['"]\s*$""", text)
    if version_name.endswith("-preview"):
        for suffix in suffixes:
            combined = f"{version_name}{suffix}"
            if not re.fullmatch(rf"[0-9]+\.[0-9]+\.[0-9]+-preview{re.escape(suffix)}", combined):
                raise ValueError(f"Invalid Android preview version with suffix {suffix!r}: {combined!r}")

    return {
        "application_id": app_id,
        "version_name": version_name,
        "version_code": version_code,
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Validate Walkie desktop and Android versions.")
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parent.parent)
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--desktop-only", action="store_true")
    group.add_argument("--android-only", action="store_true")
    parser.add_argument("--skip-notes", action="store_true", help="Do not require release-notes/vX.Y.Z.md")
    parser.add_argument("--no-git", action="store_true", help="Skip git monotonic version/build checks")
    args = parser.parse_args(argv)

    root = args.root.resolve()
    try:
        if not args.android_only:
            desktop = check_desktop(
                root,
                require_notes=not args.skip_notes,
                check_monotonic_build=not args.no_git,
            )
            notes_label = ", notes OK" if desktop["notes_checked"] else ""
            print(f"Desktop: {desktop['version']} (CFBundleVersion {desktop['bundle_version']}{notes_label})")
        if not args.desktop_only:
            android = check_android(root, check_monotonic_build=not args.no_git)
            print(f"Android: {android['version_name']} (versionCode {android['version_code']})")
    except (OSError, ValueError, tomllib.TOMLDecodeError) as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
