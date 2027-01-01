# SPDX-License-Identifier: GPL-3.0-or-later
"""Coordinate Walkie drafts on GitHub. Run only from the trusted main branch."""

import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import subprocess
import sys
import tempfile
import time
import tomllib
import uuid

REPO = "Recoba86/Walkie"
API = f"repos/{REPO}"
SIGNER_ID = 373784329  # walkie-release-signer[bot], App 6401413
ACTIONS_ID = 41898282  # github-actions[bot]
SUMS = "SHA256SUMS.txt"
STABLE = re.compile(r"v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def version(tag):
    match = STABLE.fullmatch(tag)
    require(match, "Expected a stable vMAJOR.MINOR.PATCH tag")
    return tuple(map(int, match.groups()))


def packages(tag):
    return {
        "dmg": f"Walkie-{tag}-macos-arm64.dmg",
        "zip": f"Walkie-{tag}-macos-arm64.zip",
        "windows": f"Walkie-{tag}-windows-x64.zip",
    }


def command(*args, data=None):
    return subprocess.check_output(args, input=data)


def api(endpoint, method="GET", **kwargs):
    args = ["gh", "api", f"{API}/{endpoint}", "--method", method]
    if kwargs:
        args += ["--input", "-"]
    return json.loads(command(*args, data=json.dumps(kwargs).encode() if kwargs else None))


def releases():
    # GET /releases/tags/{tag} hides drafts. Include every page and fail on API errors.
    pages = json.loads(command("gh", "api", f"{API}/releases?per_page=100", "--paginate", "--slurp"))
    return [release for page in pages for release in page]


def find_release(tag):
    matches = [r for r in releases() if r["tag_name"] == tag]
    require(len(matches) <= 1, "Duplicate release for this tag")
    return matches[0] if matches else None


def verify_tag(tag, expected=None):
    major, minor, patch = version(tag)
    sha = command("git", "rev-parse", "--verify", f"refs/tags/{tag}^{{commit}}").decode().strip()
    require(re.fullmatch("[0-9a-f]{40}", sha), "Invalid commit SHA")
    require(expected is None or expected == sha, "Commit does not match the release event")
    subprocess.run(["git", "merge-base", "--is-ancestor", sha, "origin/main"], check=True)

    def source(path):
        return command("git", "show", f"{sha}:{path}")

    value = tag[1:]
    require(tomllib.loads(source("Cargo.toml").decode())["package"]["version"] == value,
            "Cargo.toml version mismatch")
    lock_packages = tomllib.loads(source("Cargo.lock").decode()).get("package", [])
    walkie_lock = [p for p in lock_packages if p.get("name") == "walkie"]
    require(len(walkie_lock) == 1 and walkie_lock[0].get("version") == value,
            "Cargo.lock version mismatch")
    info = plistlib.loads(source("macos/Info.plist"))
    require(info.get("CFBundleShortVersionString") == value, "Info.plist version mismatch")
    bundle_version = info.get("CFBundleVersion")
    require(isinstance(bundle_version, str) and re.fullmatch(r"[1-9][0-9]*", bundle_version),
            "Info.plist CFBundleVersion must be a positive integer")
    rc = source("res/walkie.rc").decode()
    quad = f"{major},{minor},{patch},0"
    for key in ("FILEVERSION", "PRODUCTVERSION"):
        require(re.search(rf"(?m)^\s*{key}\s+{re.escape(quad)}\s*$", rc),
                f"walkie.rc {key} mismatch")
    for key in ("FileVersion", "ProductVersion"):
        require(f'"{key}", "{value}\\0"' in rc, f"walkie.rc {key} mismatch")
    notes = source(f"release-notes/{tag}.md").decode()
    require(notes.strip(), "Missing release notes")
    return sha, notes


def check_remote(tag, sha):
    # Resolve the commit, including annotated tags, again before each write.
    require(api(f"commits/refs%2Ftags%2F{tag}")["sha"] == sha, "Remote tag moved")


def check_draft(release, tag, sha):
    require(release and release["draft"] and not release["prerelease"], "Expected a draft")
    require(release["tag_name"] == tag and release["target_commitish"] == sha,
            "Draft belongs to a different tag or commit")
    require(release["author"]["id"] == ACTIONS_ID, "Unexpected draft creator")


def prepare(tag, sha, notes):
    check_remote(tag, sha)
    release = find_release(tag)
    if release and not release["draft"]:
        print(f"{tag} is already public. No changes.")
        return False
    if not release:
        release = api("releases", "POST", tag_name=tag, target_commitish=sha,
                      name=f"Walkie {tag}", body=notes, draft=True, prerelease=False)
    check_draft(release, tag, sha)
    return True


def validate_ready(event, tag, sha):
    require(event["sender"]["id"] == SIGNER_ID and event["action"] == "walkie-macos-ready",
            "Unexpected event or sender")
    payload = event["client_payload"]
    require(payload["tag"] == tag and payload["commit_sha"] == sha, "Wrong signer tag or commit")
    for key in ("app_submission_id", "dmg_submission_id"):
        require(uuid.UUID(payload["notarization"][key]).int, "Missing notarization ID")
    for key in ("dmg", "zip"):
        asset = payload["assets"][key]
        require(asset["name"] == packages(tag)[key] and type(asset["size"]) is int
                and asset["size"] > 0 and re.fullmatch("[0-9a-f]{64}", asset["sha256"]),
                f"Invalid signer metadata for {key}")
    return payload["assets"]


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def match_asset(asset, owner, digest=None, size=None):
    name = asset["name"]
    require(asset["uploader"]["id"] == owner, f"Wrong uploader for {name}")
    require(asset["state"] == "uploaded" and asset["size"] > 0, f"Incomplete upload for {name}")
    require(re.fullmatch(r"sha256:[a-f0-9]{64}", asset["digest"] or ""), f"Missing SHA-256 for {name}")
    if digest is not None:
        require(asset["digest"] == f"sha256:{digest}" and asset["size"] == size,
                f"Digest or size changed for {name}")


def upload(tag, path, replace=False):
    args = ["gh", "release", "upload", tag, str(path), "--repo", REPO]
    if replace:
        args.append("--clobber")
    command(*args)


def stage_windows(tag, sha, directory, expected):
    path = directory / packages(tag)["windows"]
    require(path.is_file() and not path.is_symlink() and sha256(path) == expected,
            "Windows artifact differs from build output")
    check_remote(tag, sha)
    draft = find_release(tag)
    if draft and not draft["draft"]:
        return
    check_draft(draft, tag, sha)
    old = next((a for a in draft["assets"] if a["name"] == path.name), None)
    if old and old["state"] == "uploaded":
        match_asset(old, ACTIONS_ID)
        print("Keeping the completed Windows build for this commit.")
        return
    if old:
        require(old["uploader"]["id"] == ACTIONS_ID, "Unrecognized incomplete Windows upload")
    upload(tag, path, replace=bool(old))
    fresh = api(f"releases/{draft['id']}")
    match_asset(next(a for a in fresh["assets"] if a["name"] == path.name),
                ACTIONS_ID, expected, path.stat().st_size)


def package_digests(release, tag, receipt=None):
    names = packages(tag)
    assets = {a["name"]: a for a in release["assets"]}
    require(len(assets) == len(release["assets"]) and set(assets) <= {*names.values(), SUMS},
            "Unexpected or duplicate draft assets")
    digests = {}
    for key, name in names.items():
        asset = assets.get(name)
        mac = key != "windows"
        if not asset or asset["state"] != "uploaded":
            require(not (receipt and mac), "Signer reported missing or incomplete uploads")
            continue
        match_asset(asset, SIGNER_ID if mac else ACTIONS_ID)
        if receipt and mac:
            match_asset(asset, SIGNER_ID, receipt[key]["sha256"], receipt[key]["size"])
        digests[name] = (asset["digest"][7:], asset["size"])
    return digests


def checksums(digests):
    require(len(digests) == 3, "Expected three packages")
    return "".join(f"{digests[name][0]}  {name}\n" for name in sorted(digests))


def verify_downloads(tag, digests, directory):
    args = ["gh", "release", "download", tag, "--repo", REPO, "--dir", str(directory)]
    for name in digests:
        args.extend(["--pattern", name])
    command(*args)
    for name, (digest, size) in digests.items():
        path = directory / name
        require(path.stat().st_size == size and sha256(path) == digest,
                f"Downloaded bytes differ for {name}")


def latest_tag():
    return api("releases/latest")["tag_name"]


def verify_public(tag, digests, latest):
    base = f"https://github.com/{REPO}/releases/download/{tag}"
    for attempt in range(5):
        try:
            meta = json.loads(command("curl", "-qfsSL", "--max-time", "20",
                                      f"https://api.github.com/{API}/releases/latest"))
            require(meta["tag_name"] == latest and not meta["draft"] and not meta["prerelease"],
                    "Public latest version has not updated")
            public = json.loads(command("curl", "-qfsSL", "--max-time", "20",
                                        f"https://api.github.com/{API}/releases/tags/{tag}"))
            require(not public["draft"] and not public["prerelease"] and public["tag_name"] == tag,
                    "Release not publicly visible")
            require({a["name"]: (a["digest"], a["size"]) for a in public["assets"]}
                    == {name: ("sha256:" + digest, size) for name, (digest, size) in digests.items()},
                    "Public release assets changed")
            for name in digests:
                status = command("curl", "-qfsSLI", "--max-time", "30", "-o", os.devnull,
                                 "-w", "%{http_code}", f"{base}/{name}")
                require(status == b"200", f"Public URL unavailable for {name}")
            return
        except (ValueError, subprocess.CalledProcessError):
            if attempt == 4:
                raise
            time.sleep(2 ** (attempt + 1))


def finalize(tag, sha, receipt=None):
    check_remote(tag, sha)
    draft = find_release(tag)
    if draft and not draft["draft"]:
        print(f"{tag} already published. No writes.")
        return
    check_draft(draft, tag, sha)
    digests = package_digests(draft, tag, receipt)
    if len(digests) < 3:
        print(f"{tag} remains a draft while waiting for the other platform.")
        return

    with tempfile.TemporaryDirectory() as tmp:
        directory = Path(tmp)
        verify_downloads(tag, digests, directory)
        sums = directory / SUMS
        sums.write_text(checksums(digests), encoding="ascii")
        endpoint = f"releases/{draft['id']}"
        fresh = api(endpoint)
        check_draft(fresh, tag, sha)
        require(package_digests(fresh, tag, receipt) == digests, "Packages changed before upload")
        upload(tag, sums, replace=True)
        fresh = api(endpoint)
        check_draft(fresh, tag, sha)
        require(package_digests(fresh, tag, receipt) == digests, "Packages changed before publication")
        match_asset(next(a for a in fresh["assets"] if a["name"] == SUMS),
                    ACTIONS_ID, sha256(sums), sums.stat().st_size)
        digests[SUMS] = (sha256(sums), sums.stat().st_size)

    check_remote(tag, sha)
    previous = latest_tag()
    promote = version(tag) > version(previous)
    result = api(endpoint, "PATCH", draft=False, make_latest="true" if promote else "false")
    require(not result["draft"] and result["tag_name"] == tag, "Publication failed")
    verify_public(tag, digests, tag if promote else previous)
    print(f"Verified {result['html_url']}")


def sweep():
    # Only drafts created by this workflow have a full commit as target.
    for draft in releases():
        tag = draft["tag_name"]
        if not (draft["draft"] and not draft["prerelease"] and STABLE.fullmatch(tag)
                and draft["author"]["id"] == ACTIONS_ID
                and re.fullmatch("[0-9a-f]{40}", draft["target_commitish"])):
            continue
        ready = {a["name"] for a in draft["assets"] if a["state"] == "uploaded"}
        if set(packages(tag).values()) <= ready:
            sha, _ = verify_tag(tag, draft["target_commitish"])
            finalize(tag, sha)


def main(action):
    require(os.environ["GITHUB_REPOSITORY"] == REPO, "Unexpected repository")
    tag = os.environ["TAG_NAME"]
    event = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text())
    kind = os.environ["GITHUB_EVENT_NAME"]
    if kind == "schedule" and action == "finalize":
        sweep()
        return
    if action == "verify":
        expected = None
        if kind == "push":
            require(event["ref"] == f"refs/tags/{tag}" and event["created"] and not event["deleted"],
                    "Only newly created tags may start a build")
            expected = command("git", "rev-parse", "--verify", os.environ["GITHUB_SHA"] + "^{commit}").decode().strip()
        sha, notes = verify_tag(tag, expected)
        if kind == "repository_dispatch":
            validate_ready(event, tag, sha)
        mode = os.environ["MODE"]
        require(mode in ("release", "check", "finalize"), "Unknown mode")
        active = mode == "finalize" or (mode == "release" and prepare(tag, sha, notes))
        print(f"Verified {tag} at {sha}, mode={mode}, active={active}")
        with open(os.environ["GITHUB_OUTPUT"], "a") as out:
            print(f"commit_sha={sha}\nactive={str(active).lower()}", file=out)
            print(f"build={str(active and mode == 'release').lower()}", file=out)
        return

    version(tag)
    sha = os.environ["COMMIT_SHA"]
    if action == "windows":
        stage_windows(tag, sha, Path("release-assets"), os.environ["WINDOWS_SHA256"])
    elif action == "finalize":
        receipt = validate_ready(event, tag, sha) if kind == "repository_dispatch" else None
        finalize(tag, sha, receipt)
    else:
        raise ValueError("Unknown operation")


if __name__ == "__main__":
    main(sys.argv[1])
