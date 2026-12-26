#!/usr/bin/env python3
"""Publish a GitHub release from the assets the build jobs made.

Dry run unless WADESK_PUBLISH is exactly "true". Both WADESK_PUBLISH and GH_TOKEN
come from the restricted CircleCI context `wadesk-release`.

Order, so that `releases/latest` never shows an incomplete release:
  1. check the asset list, write SHA256SUMS.txt, check master and the tag on GitHub
  2. create a draft with every asset and compare it with the local files
  3. master builds: push the version-bump commit and the tag in one atomic push
  4. publish the draft and check the result

A re-run continues from whichever step failed. Nothing is ever force-pushed, and
published or withdrawn releases, existing tags and drafts made by hand are never changed.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import version as ver
from version import REPO, CiError, git

REMOTE = f"https://github.com/{REPO}.git"
MASTER = "refs/heads/master"
SUMS = "SHA256SUMS.txt"


def expected_assets(version: str) -> list[str]:
    # src/gui/updater.rs looks up the installer and SHA256SUMS.txt by these names.
    return [
        f"WaDesk-Setup-{version}-x86_64.exe",
        f"WaDesk-{version}-Windows-x86_64.zip",
        f"WaDesk-{version}-Linux-x86_64.tar.gz",
        f"wadesk_{version}_amd64.deb",
        f"WaDesk-{version}-macOS-arm64.dmg",
        f"WaDesk-{version}-macOS-arm64.zip",
    ]


def sha256(path: Path) -> str:
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def collect_assets(folder: Path, version: str) -> dict[str, Path]:
    found = {path.name: path for path in folder.rglob("*") if path.is_file()}
    found.pop(SUMS, None)
    expected = set(expected_assets(version))
    # macOS tar stores extended attributes as "._<name>" when the workspace is saved, and
    # Linux unpacks them as ordinary files. Any other extra file still stops the release.
    for name in sorted(set(found) & {f"._{asset}" for asset in expected}):
        print(f"Skipping macOS metadata file {name}")
        del found[name]
    if set(found) != expected:
        missing = ", ".join(sorted(expected - set(found))) or "none"
        extra = ", ".join(sorted(set(found) - expected)) or "none"
        raise CiError(f"Unexpected asset list. Missing: {missing}. Extra: {extra}")
    empty = [name for name, path in found.items() if not path.stat().st_size]
    if empty:
        raise CiError(f"Empty assets: {', '.join(empty)}")
    sums = folder / SUMS
    lines = [f"{sha256(found[name])}  {name}\n" for name in sorted(found)]
    sums.write_text("".join(lines), "utf-8", newline="\n")
    return {name: found[name] for name in sorted(found)} | {SUMS: sums}


class Release:
    def __init__(self, root: Path, workspace: Path, remote: str = REMOTE):
        self.root = root
        self.remote = remote
        self.stamped = workspace / "version" / "files"
        self.info = json.loads((workspace / "version" / "release.json").read_text("utf-8"))
        self.tag, self.sha = self.info["tag"], self.info["sha"]
        self.assets = collect_assets(workspace / "assets", self.info["version"])
        self.tag_pushed = False
        # First line of every draft made here; GitHub does not display it. Publishing removes
        # it, so a release that was withdrawn (set back to draft) is not taken for a leftover.
        self.marker = f"<!-- WaDesk CI draft {self.tag} -->"

    # --- git -----------------------------------------------------------------

    def remote_git(self, *args: str) -> str:
        """Run git against GitHub with only the context token.

        CircleCI's checkout can rewrite https://github.com to SSH and use its own
        deploy key, so the global and system git configuration is ignored here.
        """
        with tempfile.TemporaryDirectory() as folder:
            helper = Path(folder) / "askpass.sh"
            helper.write_text(
                "#!/bin/sh\n"
                'case "$1" in Username*) echo x-access-token ;; *) echo "$GH_TOKEN" ;; esac\n',
                "utf-8",
                newline="\n",
            )
            helper.chmod(0o700)
            env = os.environ | {
                "GIT_ASKPASS": str(helper),
                "GIT_TERMINAL_PROMPT": "0",
                "GIT_CONFIG_GLOBAL": os.devnull,
                "GIT_CONFIG_NOSYSTEM": "1",
            }
            result = subprocess.run(
                ["git", *args], cwd=self.root, env=env, capture_output=True, encoding="utf-8"
            )
        if result.returncode:
            raise CiError(f"git {args[0]} failed:\n{result.stderr.strip()}")
        return result.stdout

    def remote_refs(self) -> dict[str, str]:
        output = self.remote_git(
            "ls-remote", self.remote, MASTER, f"refs/tags/{self.tag}", f"refs/tags/{self.tag}^{{}}"
        )
        return {ref: sha for sha, ref in (line.split("\t") for line in output.splitlines())}

    def check_remote(self) -> bool:
        """Return False when another pipeline owns this version."""
        refs = self.remote_refs()
        # The ^{} entry is the commit behind an annotated tag.
        tagged = refs.get(f"refs/tags/{self.tag}^{{}}") or refs.get(f"refs/tags/{self.tag}")

        if self.info["kind"] == "tag":
            if tagged != self.sha:
                raise CiError(f"{self.tag} on GitHub is no longer at the commit that was built")
            self.tag_pushed = True
            return True

        if tagged is None:
            self.check_master(refs.get(MASTER))
            return True
        if tagged == self.sha:
            print(f"{self.tag} was pushed for this commit, so the tag's own pipeline publishes it.")
            return False

        self.remote_git("fetch", "--quiet", "--no-tags", self.remote, f"refs/tags/{self.tag}")
        parents = git("rev-list", "-1", "--parents", tagged, cwd=self.root).split()[1:]
        if parents != [self.sha] or not ver.is_release_commit(tagged, self.root):
            raise CiError(
                f"{self.tag} already exists on GitHub for another commit. "
                "Rerun this workflow from the start to get a new version."
            )
        print(f"Continuing an earlier attempt: {self.tag} is already pushed.")
        self.tag_pushed = True
        return True

    def check_master(self, master: str | None) -> None:
        if master != self.sha:
            raise CiError(
                f"master moved from {self.sha[:7]} to {(master or 'nothing')[:7]} during the build. "
                "Nothing was tagged or published; the pipeline of the newer commit releases both."
            )

    def push_version_commit(self) -> None:
        """Push the bump commit and its tag together, or neither."""
        git("checkout", "--quiet", "--detach", self.sha, cwd=self.root)
        names = list(ver.STAMPED)
        for name in names:
            shutil.copyfile(self.stamped / name, self.root / name)
        identity = ("-c", "user.name=WaDesk CI", "-c", "user.email=ci@wadesk.invalid")
        git("add", "--", *names, cwd=self.root)
        subject = f"{ver.RELEASE_SUBJECT}{self.info['version']} in Cargo.toml and installers [skip ci]"
        # --allow-empty: Cargo.toml may already have this version, and the tag must still
        # be on a commit that carries the skip marker.
        git(
            *identity, "commit", "--quiet", "--allow-empty", "--no-verify", "-m", subject,
            "-m", f"{ver.RELEASE_TRAILER}: {self.tag}", cwd=self.root,
        )
        commit = git("rev-parse", "HEAD", cwd=self.root)
        git(*identity, "tag", "--annotate", "--force", self.tag, "-m", f"Release {self.tag}", cwd=self.root)

        self.check_master(self.remote_refs().get(MASTER))
        # Without force, GitHub rejects both refs if master moved or the tag exists.
        self.remote_git(
            "push", "--atomic", self.remote, f"{commit}:{MASTER}", f"refs/tags/{self.tag}:refs/tags/{self.tag}"
        )
        self.tag_pushed = True
        print(f"Pushed {commit[:7]} to master and {self.tag}.")

    # --- GitHub releases -----------------------------------------------------

    def gh(self, *args: str) -> str:
        program = shutil.which("gh")
        if not program:
            raise CiError("gh is not installed")
        result = subprocess.run(
            [program, *args], cwd=self.root, capture_output=True, encoding="utf-8"
        )
        if result.returncode:
            raise CiError(f"gh {' '.join(args[:2])} failed:\n{result.stderr.strip()}")
        return result.stdout

    def releases(self) -> list[dict]:
        output = self.gh("api", "--paginate", "--slurp", f"repos/{REPO}/releases?per_page=100")
        try:
            releases = [release for page in json.loads(output) for release in page]
            for release in releases:
                release["tag_name"], release["draft"], release["prerelease"]
        except (ValueError, TypeError, KeyError):
            raise CiError("GitHub returned an unreadable release list; rerun this job")
        return releases

    def previous(self, releases: list[dict]) -> str | None:
        """The last version users received before this one."""
        public = [r["tag_name"] for r in releases if not r["draft"] and not r["prerelease"]]
        return ver.previous_version(public, self.tag)

    def own_drafts(self, releases: list[dict]) -> list[dict]:
        """Drafts left by earlier attempts. Any other draft stops the release."""
        drafts = [r for r in releases if r["draft"] and r["tag_name"] == self.tag]
        for draft in drafts:
            if not (draft.get("body") or "").startswith(self.marker):
                raise CiError(
                    f"The draft release {self.tag} on GitHub is not an unfinished draft of this pipeline: "
                    f"{draft.get('html_url')}\nIt was left as it is, and nothing was published.\n"
                    f"If {self.tag} was published and then withdrawn, do not rerun this job; release a "
                    "higher version instead.\nIf someone made the draft by hand, save what you need from "
                    "it, delete it or give it another tag, then rerun this job."
                )
        return drafts

    def check_still_draft(self, draft: dict) -> None:
        """The list can lag behind: never delete a release that an earlier attempt just published."""
        current = json.loads(self.gh("api", f"repos/{REPO}/releases/{draft['id']}"))
        if not current["draft"]:
            raise CiError(f"{self.tag} was published a moment ago; rerun this job in a few minutes to check it")

    def verify_assets(self, release: dict) -> None:
        remote = {asset["name"]: asset for asset in release["assets"]}
        if set(remote) != set(self.assets) or len(release["assets"]) != len(self.assets):
            raise CiError(f"{self.tag} on GitHub has the wrong asset list: {sorted(remote)}")
        for name, path in self.assets.items():
            asset = remote[name]
            digest = asset.get("digest")
            if (
                asset["state"] != "uploaded"
                or asset["size"] != path.stat().st_size
                or (digest and digest != f"sha256:{sha256(path)}")
            ):
                raise CiError(f"{name} on GitHub does not match the built file")

    def create_draft(self, notes: str) -> dict:
        with tempfile.TemporaryDirectory() as folder:
            file = Path(folder) / "notes.md"
            file.write_text(f"{self.marker}\n{notes}", "utf-8", newline="\n")
            args = [
                "release", "create", self.tag, "--repo", REPO, "--draft", "--target", self.sha,
                "--title", f"WaDesk {self.tag}", "--notes-file", str(file),
            ]
            if self.info["prerelease"]:
                args.append("--prerelease")
            self.gh(*args, *map(str, self.assets.values()))
        for _ in range(5):
            drafts = [r for r in self.releases() if r["tag_name"] == self.tag and r["draft"]]
            if len(drafts) == 1:
                self.verify_assets(drafts[0])
                print(f"Draft {self.tag} has all {len(self.assets)} assets.")
                return drafts[0]
            time.sleep(float(os.environ.get("WADESK_RETRY_SECONDS", "3")))
        raise CiError(f"Expected one draft for {self.tag}, found {len(drafts)}")

    def becomes_latest(self, releases: list[dict]) -> bool:
        """An older or pre-release tag must not replace what the updater offers."""
        own = ver.parse(self.tag)
        published = [ver.parse(r["tag_name"]) for r in releases if not r["draft"] and not r["prerelease"]]
        return own is not None and all(own > other for other in published if other)

    def publish(self) -> None:
        releases = self.releases()
        own = [release for release in releases if release["tag_name"] == self.tag]
        if any(not release["draft"] for release in own):
            if not self.tag_pushed:
                raise CiError(f"A release {self.tag} is published, but its tag is missing on GitHub")
            self.verify_published_names(next(r for r in own if not r["draft"]))
            print(f"{self.tag} is already published and complete; nothing to do.")
            return

        # Everything that can refuse comes before the first change.
        latest = self.becomes_latest(releases)
        drafts = self.own_drafts(releases)
        notes = ver.render_notes(self.root, self.info, self.previous(releases))
        for draft in drafts:
            self.check_still_draft(draft)
            print(f"Removing the unpublished draft {self.tag} of an earlier attempt.")
            self.gh("api", "--method", "DELETE", f"repos/{REPO}/releases/{draft['id']}")
        draft = self.create_draft(notes)
        if not self.tag_pushed:
            self.push_version_commit()

        # One request publishes and removes the marker: if it fails, the draft still has it.
        with tempfile.TemporaryDirectory() as folder:
            file = Path(folder) / "notes.md"
            file.write_text(notes, "utf-8", newline="\n")
            self.gh(
                "api", "--method", "PATCH", f"repos/{REPO}/releases/{draft['id']}",
                "-F", "draft=false", "-f", f"make_latest={'true' if latest else 'false'}",
                "-F", f"body=@{file}",
            )
        published = [r for r in self.releases() if r["tag_name"] == self.tag and not r["draft"]]
        if len(published) != 1:
            raise CiError(f"{self.tag} is not published; rerun this job")
        self.verify_assets(published[0])
        if latest:
            self.wait_until_latest()
        print(f"Published {self.tag}: {published[0]['html_url']}")

    def verify_published_names(self, release: dict) -> None:
        # Names only: a full rebuild gives different bytes, and published files stay as they are.
        if {asset["name"] for asset in release["assets"]} != set(self.assets):
            raise CiError(f"{self.tag} is published with the wrong asset list; fix it by hand")

    def wait_until_latest(self) -> None:
        for _ in range(5):
            if json.loads(self.gh("api", f"repos/{REPO}/releases/latest"))["tag_name"] == self.tag:
                return
            time.sleep(float(os.environ.get("WADESK_RETRY_SECONDS", "3")))
        raise CiError(f"{self.tag} is published, but GitHub does not report it as the latest release")

    # --- entry ---------------------------------------------------------------

    def dry_run(self) -> None:
        if os.environ.get("GH_TOKEN"):
            releases = self.releases()
            self.own_drafts(releases)
            previous = self.previous(releases)
        else:
            previous = ver.previous_version(ver.stable_tags(self.root), self.tag)
            print(
                f"PREVIEW: without GH_TOKEN the published releases are unknown. These notes start at "
                f"the tag {previous}; the real ones start at the last published version."
            )
        print("--- Release notes ---\n" + ver.render_notes(self.root, self.info, previous) + "--- End ---")
        if not self.tag_pushed:
            print(f"Would push a version-bump commit and {self.tag} to master.")
        print(f"Would publish {self.tag} with the {len(self.assets)} files above.")
        print("DRY RUN: nothing was changed. WADESK_PUBLISH is not 'true'.")

    def run(self, publish: bool) -> None:
        branch, tag = os.environ.get("CIRCLE_BRANCH", ""), os.environ.get("CIRCLE_TAG", "")
        if not (tag == self.tag if self.info["kind"] == "tag" else not tag and branch == "master"):
            raise CiError("Releases are made only from master and v* tags")
        if git("rev-parse", "HEAD", cwd=self.root) != self.sha:
            raise CiError("The checkout is not the commit that was built")

        print(f"Release {self.tag} from {self.sha}")
        for name, path in self.assets.items():
            print(f"  {path.stat().st_size:>10}  {name}")
        print(self.assets[SUMS].read_text("utf-8"))
        if not self.check_remote():
            return

        if not publish:
            self.dry_run()
            return
        if not os.environ.get("GH_TOKEN"):
            raise CiError("WADESK_PUBLISH is true, but GH_TOKEN is missing from the context")
        self.publish()


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--workspace", type=Path, required=True)
    args = parser.parse_args()
    sys.stdout.reconfigure(encoding="utf-8", line_buffering=True)
    Release(ver.ROOT, args.workspace.resolve()).run(os.environ.get("WADESK_PUBLISH") == "true")


if __name__ == "__main__":
    try:
        main()
    except CiError as error:
        sys.exit(f"ERROR: {error}")
