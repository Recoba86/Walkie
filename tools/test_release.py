# SPDX-License-Identifier: GPL-3.0-or-later
"""Offline tests for the two independent producers and the single publisher."""

import copy
import hashlib
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import release as r

TAG = "v1.10.0"
SHA = "a" * 40
NAMES = r.packages(TAG)


def asset(name, data, owner):
    return {"name": name, "state": "uploaded", "size": len(data),
            "digest": "sha256:" + hashlib.sha256(data).hexdigest(), "uploader": {"id": owner}}


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        self.data = {name: (name + " contents").encode() for name in NAMES.values()}
        self.draft = dict(id=42, tag_name=TAG, target_commitish=SHA, draft=True, prerelease=False,
                          author={"id": r.ACTIONS_ID}, assets=[], body="Original notes", html_url="release")
        self.latest = "v1.9.0"
        self.files = {}
        self.published = []
        self.event = {
            "action": "walkie-macos-ready", "sender": {"id": r.SIGNER_ID},
            "client_payload": {
                "tag": TAG, "commit_sha": SHA,
                "notarization": {"app_submission_id": "a" * 32, "dmg_submission_id": "b" * 32},
                "assets": {key: dict(name=name, sha256=hashlib.sha256(self.data[name]).hexdigest(),
                                     size=len(self.data[name]))
                           for key, name in NAMES.items() if key != "windows"},
            },
        }
        self.enterContext(patch.object(r, "releases", side_effect=lambda: [copy.deepcopy(self.draft)]))
        self.enterContext(patch.object(r, "api", side_effect=self.api))
        self.enterContext(patch.object(r, "upload", side_effect=self.upload))
        self.enterContext(patch.object(r, "command", side_effect=self.download))
        self.public = self.enterContext(patch.object(r, "verify_public"))
        self.tmp = Path(self.enterContext(tempfile.TemporaryDirectory()))

    def api(self, endpoint, method="GET", **fields):
        if endpoint == f"commits/refs%2Ftags%2F{TAG}":
            return {"sha": SHA}
        if endpoint == "releases/latest":
            return {"tag_name": self.latest}
        self.assertEqual(endpoint, "releases/42")
        if method == "PATCH":
            self.assertTrue(self.draft["draft"])
            self.assertIs(fields["draft"], False)
            self.published.append(fields["make_latest"])
            self.draft["draft"] = False
        else:
            self.assertEqual(method, "GET")
        return copy.deepcopy(self.draft)

    def upload(self, tag, path, replace=False):
        self.assertTrue(self.draft["draft"])
        self.assertEqual(tag, TAG)
        self.assertIn(path.name, [NAMES["windows"], r.SUMS])
        if replace:
            self.draft["assets"] = [a for a in self.draft["assets"] if a["name"] != path.name]
        self.files[path.name] = path.read_bytes()
        self.draft["assets"].append(asset(path.name, self.files[path.name], r.ACTIONS_ID))

    def download(self, *args):
        self.assertEqual(args[:4], ("gh", "release", "download", TAG))
        directory = Path(args[args.index("--dir") + 1])
        for name in NAMES.values():
            self.assertIn(name, args)
            (directory / name).write_bytes(self.files[name])

    def mac(self):
        for key in ("dmg", "zip"):
            name = NAMES[key]
            self.files[name] = self.data[name]
            self.draft["assets"].append(asset(name, self.data[name], r.SIGNER_ID))
        return r.validate_ready(self.event, TAG, SHA)

    def windows(self):
        path = self.tmp / NAMES["windows"]
        path.write_bytes(self.data[path.name])
        r.stage_windows(TAG, SHA, self.tmp, r.sha256(path))

    def test_windows_first(self):
        self.windows()
        r.finalize(TAG, SHA)
        self.assertTrue(self.draft["draft"])
        r.finalize(TAG, SHA, self.mac())
        self.assertEqual(self.published, ["true"])
        sums = "".join(f"{hashlib.sha256(value).hexdigest()}  {name}\n"
                       for name, value in sorted(self.data.items()))
        self.assertEqual(self.files[r.SUMS], sums.encode())
        self.assertEqual(self.draft["body"], "Original notes")
        self.public.assert_called_once()
        self.assertEqual(self.public.call_args.args[2], TAG)

    def test_mac_first_and_repeated_events(self):
        receipt = self.mac()
        r.finalize(TAG, SHA, receipt)
        self.assertTrue(self.draft["draft"])
        self.windows()
        self.windows()
        r.finalize(TAG, SHA)
        r.finalize(TAG, SHA, receipt)
        self.assertFalse(r.prepare(TAG, SHA, "new notes"))
        self.assertEqual(self.published, ["true"])
        self.assertEqual(len(self.draft["assets"]), 4)

    def test_out_of_order_old_version(self):
        self.latest = "v1.11.0"
        self.windows()
        r.finalize(TAG, SHA, self.mac())
        self.assertEqual(self.published, ["false"])
        self.assertEqual(self.public.call_args.args[2], self.latest)

    def test_missing_callback_sweep(self):
        self.windows()
        self.mac()
        with patch.object(r, "verify_tag", return_value=(SHA, "")):
            r.sweep()
            r.sweep()
        self.assertEqual(self.published, ["true"])

    def test_invalid_tags(self):
        for tag in ("v01.0.0", "1.0.0", "v1.0", "v1.2.3-rc1", "v1.0.0\n", "v0.3.6/../x"):
            with self.subTest(tag=tag), self.assertRaises(ValueError):
                r.version(tag)

    def test_bad_sender_commit_or_submission(self):
        for path, value in [(("sender", "id"), 1), (("client_payload", "commit_sha"), "0" * 40),
                            (("client_payload", "tag"), "v1.0.0"),
                            (("client_payload", "notarization", "app_submission_id"), "bad"),
                            (("client_payload", "assets", "dmg", "name"), "different.dmg")]:
            event = copy.deepcopy(self.event)
            target = event
            for key in path[:-1]:
                target = target[key]
            target[path[-1]] = value
            with self.subTest(path=path), self.assertRaises(ValueError):
                r.validate_ready(event, TAG, SHA)

    def test_signer_digest_and_size_must_match(self):
        receipt = self.mac()
        self.windows()
        for key, value in (("sha256", "0" * 64), ("size", 1)):
            changed = copy.deepcopy(receipt)
            changed["zip"][key] = value
            with self.subTest(field=key), self.assertRaisesRegex(ValueError, "Digest or size"):
                r.finalize(TAG, SHA, changed)
        self.assertFalse(self.published)

    def test_block_untrusted_or_extra_files(self):
        self.windows()
        self.mac()
        self.draft["assets"].append(asset("extra", b"extra", r.ACTIONS_ID))
        with self.assertRaisesRegex(ValueError, "Unexpected"):
            r.finalize(TAG, SHA)
        self.draft["assets"].pop()
        self.draft["assets"][1]["uploader"]["id"] = r.ACTIONS_ID
        with self.assertRaisesRegex(ValueError, "Wrong uploader"):
            r.finalize(TAG, SHA)
        self.assertFalse(self.published)

    def test_incomplete_upload_and_corrupt_download(self):
        self.windows()
        self.mac()
        self.draft["assets"][1]["state"] = "starter"
        r.finalize(TAG, SHA)
        self.assertTrue(self.draft["draft"])
        self.draft["assets"][1]["state"] = "uploaded"
        self.files[NAMES["zip"]] = b"corrupt"
        with self.assertRaisesRegex(ValueError, "Downloaded bytes differ"):
            r.finalize(TAG, SHA)
        self.assertNotIn(r.SUMS, self.files)

    def test_moved_tag_or_draft_stops_publication(self):
        self.windows()
        self.mac()
        with self.assertRaisesRegex(ValueError, "Remote tag moved"):
            r.finalize(TAG, "f" * 40)
        self.draft["target_commitish"] = "b" * 40
        with self.assertRaisesRegex(ValueError, "different tag or commit"):
            r.finalize(TAG, SHA)

    def test_corrupt_windows_artifact(self):
        (self.tmp / NAMES["windows"]).write_bytes(b"corrupt")
        with self.assertRaisesRegex(ValueError, "differs from build"):
            r.stage_windows(TAG, SHA, self.tmp, "0" * 64)
        self.assertFalse(self.files)

    def test_check_mode_never_writes_to_github(self):
        event = self.tmp / "event.json"
        event.write_text(json.dumps({"inputs": {"tag": TAG, "mode": "check"}}))
        output = self.tmp / "output"
        with patch.dict(os.environ, GITHUB_REPOSITORY=r.REPO, TAG_NAME=TAG, MODE="check",
                        GITHUB_EVENT_PATH=str(event), GITHUB_EVENT_NAME="workflow_dispatch",
                        GITHUB_OUTPUT=str(output)), patch.object(r, "verify_tag", return_value=(SHA, "")):
            r.main("verify")
            r.api.assert_not_called()
            self.assertEqual(output.read_text(), f"commit_sha={SHA}\nactive=false\nbuild=false\n")

    def test_draft_creation_binds_tag_and_commit(self):
        r.releases.return_value = []
        r.releases.side_effect = None
        r.api.side_effect = [{"sha": SHA}, self.draft]
        self.assertTrue(r.prepare(TAG, SHA, "notes"))
        self.assertEqual(r.api.call_args.kwargs, dict(tag_name=TAG, target_commitish=SHA,
                         name=f"Walkie {TAG}", body="notes", draft=True, prerelease=False))


class VerifyTagTests(unittest.TestCase):
    def make_sources(self, *, cargo="1.10.0", lock="1.10.0", plist_short="1.10.0",
                     plist_build="17", rc_fv="1,10,0,0", rc_pv="1,10,0,0",
                     rc_fvs="1.10.0", rc_pvs="1.10.0", notes="## Walkie v1.10.0\n"):
        return {
            "Cargo.toml": f'[package]\nname = "walkie"\nversion = "{cargo}"\n'.encode(),
            "Cargo.lock": f'[[package]]\nname = "walkie"\nversion = "{lock}"\n'.encode(),
            "macos/Info.plist": (
                '<?xml version="1.0" encoding="UTF-8"?>\n'
                '<plist version="1.0"><dict>'
                f'<key>CFBundleShortVersionString</key><string>{plist_short}</string>'
                f'<key>CFBundleVersion</key><string>{plist_build}</string>'
                '</dict></plist>'
            ).encode(),
            "res/walkie.rc": (
                f"1 VERSIONINFO\nFILEVERSION {rc_fv}\nPRODUCTVERSION {rc_pv}\n"
                f'VALUE "FileVersion", "{rc_fvs}\\0"\n'
                f'VALUE "ProductVersion", "{rc_pvs}\\0"\n'
            ).encode(),
            f"release-notes/{TAG}.md": notes.encode(),
        }

    def run_verify(self, sources):
        def fake_command(*args, data=None):
            if args[:3] == ("git", "rev-parse", "--verify"):
                return (SHA + "\n").encode()
            if args[:2] == ("git", "show"):
                _, path = args[2].split(":", 1)
                return sources[path]
            raise AssertionError(f"Unexpected command: {args}")

        with patch.object(r, "command", side_effect=fake_command), \
                patch.object(r.subprocess, "run"):
            return r.verify_tag(TAG, SHA)

    def test_verify_tag_accepts_consistent_versions(self):
        sha, notes = self.run_verify(self.make_sources())
        self.assertEqual(sha, SHA)
        self.assertIn("Walkie v1.10.0", notes)

    def test_verify_tag_rejects_mismatched_lock_build_or_rc_quads(self):
        cases = [
            ({"lock": "1.9.0"}, "Cargo.lock"),
            ({"plist_build": "0"}, "CFBundleVersion"),
            ({"plist_build": "17a"}, "CFBundleVersion"),
            ({"rc_fv": "1,9,0,0"}, "FILEVERSION"),
            ({"rc_pv": "1,9,0,0"}, "PRODUCTVERSION"),
        ]
        for overrides, pattern in cases:
            with self.subTest(overrides=overrides), self.assertRaisesRegex(ValueError, pattern):
                self.run_verify(self.make_sources(**overrides))
