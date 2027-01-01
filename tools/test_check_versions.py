# SPDX-License-Identifier: GPL-3.0-or-later
"""Unit tests for tools/check_versions.py."""

from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest import mock

import check_versions as cv

REPO_ROOT = Path(__file__).resolve().parent.parent


def write_fixture(
    root: Path,
    *,
    cargo="0.4.0",
    lock="0.4.0",
    plist_short="0.4.0",
    plist_build="17",
    rc_fv="0,4,0,0",
    rc_pv="0,4,0,0",
    rc_fvs="0.4.0",
    rc_pvs="0.4.0",
    notes="## Walkie v0.4.0\n",
    android_app_id="app.walkie.android",
    android_code="9",
    android_name="0.2.0-preview",
):
    (root / "Cargo.toml").write_text(
        f'[package]\nname = "walkie"\nversion = "{cargo}"\n',
        encoding="utf-8",
    )
    (root / "Cargo.lock").write_text(
        f'[[package]]\nname = "walkie"\nversion = "{lock}"\n',
        encoding="utf-8",
    )
    (root / "macos").mkdir(parents=True, exist_ok=True)
    (root / "macos" / "Info.plist").write_text(
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<plist version="1.0"><dict>\n'
        f"    <key>CFBundleShortVersionString</key>\n    <string>{plist_short}</string>\n"
        f"    <key>CFBundleVersion</key>\n    <string>{plist_build}</string>\n"
        "</dict></plist>\n",
        encoding="utf-8",
    )
    (root / "res").mkdir(parents=True, exist_ok=True)
    (root / "res" / "walkie.rc").write_text(
        f"1 VERSIONINFO\nFILEVERSION {rc_fv}\nPRODUCTVERSION {rc_pv}\n"
        f'VALUE "FileVersion", "{rc_fvs}\\0"\n'
        f'VALUE "ProductVersion", "{rc_pvs}\\0"\n',
        encoding="utf-8",
    )
    if notes is not None:
        (root / "release-notes").mkdir(parents=True, exist_ok=True)
        (root / "release-notes" / f"v{cargo}.md").write_text(notes, encoding="utf-8")
    (root / "android" / "app").mkdir(parents=True, exist_ok=True)
    (root / "android" / "app" / "build.gradle").write_text(
        "android {\n"
        "    defaultConfig {\n"
        f"        applicationId = '{android_app_id}'\n"
        f"        versionCode = {android_code}\n"
        f"        versionName = '{android_name}'\n"
        "    }\n"
        "    productFlavors {\n"
        '        connected { versionNameSuffix = "-connected" }\n'
        '        clipboard { versionNameSuffix = "-clipboard" }\n'
        "    }\n"
        "}\n",
        encoding="utf-8",
    )


class CheckVersionsTests(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(self.enterContext(tempfile.TemporaryDirectory()))

    def test_workspace_versions_are_consistent(self):
        desktop = cv.check_desktop(REPO_ROOT)
        android = cv.check_android(REPO_ROOT)
        self.assertTrue(desktop["notes_checked"])
        self.assertGreater(desktop["bundle_version"], 0)
        self.assertEqual(android["application_id"], "app.walkie.android")
        self.assertGreater(android["version_code"], 0)

    def test_valid_fixture_passes(self):
        write_fixture(self.tmp)
        desktop = cv.check_desktop(self.tmp, check_monotonic_build=False)
        android = cv.check_android(self.tmp)
        self.assertEqual(desktop, {"version": "0.4.0", "bundle_version": 17, "notes_checked": True})
        self.assertEqual(
            android,
            {"application_id": "app.walkie.android", "version_name": "0.2.0-preview", "version_code": 9},
        )

    def test_desktop_mismatch_cases_fail(self):
        cases = [
            ({"cargo": "v0.4.0"}, "MAJOR.MINOR.PATCH"),
            ({"lock": "0.3.8"}, "Cargo.lock"),
            ({"plist_short": "0.3.8"}, "CFBundleShortVersionString"),
            ({"plist_build": "0"}, "CFBundleVersion"),
            ({"plist_build": "17b"}, "CFBundleVersion"),
            ({"rc_fv": "0,3,8,0"}, "FILEVERSION"),
            ({"rc_pv": "0,3,8,0"}, "PRODUCTVERSION"),
            ({"rc_fvs": "0.3.8"}, "FileVersion"),
            ({"rc_pvs": "0.3.8"}, "ProductVersion"),
            ({"notes": None}, "release notes"),
            ({"notes": "   \n"}, "release notes"),
        ]
        for overrides, pattern in cases:
            with self.subTest(overrides=overrides):
                case_dir = Path(self.enterContext(tempfile.TemporaryDirectory()))
                write_fixture(case_dir, **overrides)
                with self.assertRaisesRegex(ValueError, pattern):
                    cv.check_desktop(case_dir, check_monotonic_build=False)

    def test_skip_notes_allows_missing_release_notes(self):
        write_fixture(self.tmp, notes=None)
        result = cv.check_desktop(self.tmp, require_notes=False, check_monotonic_build=False)
        self.assertFalse(result["notes_checked"])

    def test_monotonic_macos_bundle_version_against_git_tag(self):
        write_fixture(
            self.tmp,
            cargo="0.3.8",
            lock="0.3.8",
            plist_short="0.3.8",
            plist_build="16",
            rc_fv="0,3,8,0",
            rc_pv="0,3,8,0",
            rc_fvs="0.3.8",
            rc_pvs="0.3.8",
            notes="## Walkie v0.3.8\n",
        )
        subprocess.run(["git", "-C", str(self.tmp), "init", "-q"], check=True)
        subprocess.run(["git", "-C", str(self.tmp), "config", "user.email", "test@example.com"], check=True)
        subprocess.run(["git", "-C", str(self.tmp), "config", "user.name", "Test"], check=True)
        subprocess.run(["git", "-C", str(self.tmp), "add", "."], check=True)
        subprocess.run(["git", "-C", str(self.tmp), "commit", "-q", "-m", "v0.3.8"], check=True)
        subprocess.run(["git", "-C", str(self.tmp), "tag", "v0.3.8"], check=True)

        # Same version + same build passes
        cv.check_desktop(self.tmp, check_monotonic_build=True)

        # Newer version without incremented CFBundleVersion fails
        write_fixture(self.tmp, plist_build="16")
        with self.assertRaisesRegex(ValueError, "must be greater than v0.3.8"):
            cv.check_desktop(self.tmp, check_monotonic_build=True)

        # Newer version with incremented CFBundleVersion passes
        write_fixture(self.tmp, plist_build="17")
        result = cv.check_desktop(self.tmp, check_monotonic_build=True)
        self.assertEqual(result["bundle_version"], 17)

    def test_android_invalid_cases_fail(self):
        cases = [
            ({"android_app_id": "com.example.other"}, "applicationId"),
            ({"android_code": "0"}, "versionCode"),
            ({"android_code": "abc"}, "versionCode"),
            ({"android_name": "0.2-preview"}, "versionName"),
            ({"android_name": "v0.2.0-preview"}, "versionName"),
        ]
        for overrides, pattern in cases:
            with self.subTest(overrides=overrides):
                case_dir = Path(self.enterContext(tempfile.TemporaryDirectory()))
                write_fixture(case_dir, **overrides)
                with self.assertRaisesRegex(ValueError, pattern):
                    cv.check_android(case_dir)

    def test_android_monotonic_checks_against_mocked_head(self):
        write_fixture(self.tmp, android_name="0.2.0-preview", android_code="9")
        (self.tmp / ".git").mkdir()
        head_gradle = (self.tmp / "android" / "app" / "build.gradle").read_text(encoding="utf-8")

        def mock_head(stdout: str, returncode: int = 0):
            return mock.patch.object(
                cv.subprocess,
                "run",
                return_value=subprocess.CompletedProcess(
                    args=["git"],
                    returncode=returncode,
                    stdout=stdout,
                    stderr="",
                ),
            )

        # Unchanged on HEAD passes
        with mock_head(head_gradle) as run_mock:
            result = cv.check_android(self.tmp, check_monotonic_build=True)
            self.assertEqual(result["version_name"], "0.2.0-preview")
            self.assertEqual(result["version_code"], 9)
            run_mock.assert_called_once_with(
                ["git", "-C", str(self.tmp), "show", "HEAD:android/app/build.gradle"],
                capture_output=True,
                text=True,
                check=False,
            )

        # Same version with higher versionCode passes
        write_fixture(self.tmp, android_name="0.2.0-preview", android_code="10")
        with mock_head(head_gradle):
            result = cv.check_android(self.tmp, check_monotonic_build=True)
            self.assertEqual(result["version_code"], 10)

        # Newer version with incremented versionCode (preview bump and preview -> stable) passes
        for name in ("0.2.1-preview", "0.2.0"):
            with self.subTest(allowed_bump=name):
                write_fixture(self.tmp, android_name=name, android_code="10")
                with mock_head(head_gradle):
                    result = cv.check_android(self.tmp, check_monotonic_build=True)
                    self.assertEqual(result["version_name"], name)
                    self.assertEqual(result["version_code"], 10)

        # Regressions and missing versionCode bump fail
        failing_cases = [
            ("0.2.0-preview", "8", r"versionCode \(8\) is lower than HEAD \(9\)"),
            ("0.1.9-preview", "9", r"versionName \(0\.1\.9-preview\) is lower than HEAD \(0\.2\.0-preview\)"),
            ("0.1.9-preview", "10", r"versionName \(0\.1\.9-preview\) is lower than HEAD \(0\.2\.0-preview\)"),
            ("0.2.1-preview", "9", r"versionCode \(9\) must be greater than HEAD \(9\)"),
            ("0.2.0", "9", r"versionCode \(9\) must be greater than HEAD \(9\)"),
        ]
        for name, code, pattern in failing_cases:
            with self.subTest(name=name, code=code):
                write_fixture(self.tmp, android_name=name, android_code=code)
                with mock_head(head_gradle):
                    with self.assertRaisesRegex(ValueError, pattern):
                        cv.check_android(self.tmp, check_monotonic_build=True)

        # Stable -> preview regression fails
        stable_head = head_gradle.replace("0.2.0-preview", "0.2.0").replace("versionCode = 9", "versionCode = 10")
        write_fixture(self.tmp, android_name="0.2.0-preview", android_code="11")
        with mock_head(stable_head):
            with self.assertRaisesRegex(ValueError, r"versionName \(0\.2\.0-preview\) is lower than HEAD \(0\.2\.0\)"):
                cv.check_android(self.tmp, check_monotonic_build=True)

        # Untracked android/app/build.gradle in HEAD passes
        write_fixture(self.tmp, android_name="0.1.0-preview", android_code="1")
        with mock_head("", returncode=128):
            result = cv.check_android(self.tmp, check_monotonic_build=True)
            self.assertEqual(result["version_code"], 1)

    def test_android_source_snapshot_and_no_git_skip_head_check(self):
        # Source snapshot (no .git) never invokes git
        write_fixture(self.tmp, android_name="0.1.0-preview", android_code="1")
        with mock.patch.object(cv.subprocess, "run") as run_mock:
            result = cv.check_android(self.tmp, check_monotonic_build=True)
            self.assertEqual(result["version_code"], 1)
            run_mock.assert_not_called()

        # --no-git skips git check even when .git exists
        (self.tmp / ".git").mkdir()
        with mock.patch.object(cv.subprocess, "run") as run_mock:
            rc = cv.main(["--root", str(self.tmp), "--android-only", "--no-git"])
            self.assertEqual(rc, 0)
            run_mock.assert_not_called()


if __name__ == "__main__":
    unittest.main()
