#!/usr/bin/env python3
"""Tests for version.py and release.py with throwaway repositories and a fake gh.

Run: python3 scripts/ci/tests/test_ci.py [--shard 1/2 | ReleaseTests.test_name ...]
Every test has its own folders, so they run in parallel processes.
Nothing here contacts GitHub: the remote is a local bare repository, and `gh` is
gh_stub.py, which keeps releases in a JSON file.
"""

from __future__ import annotations

import contextlib
import io
import json
import multiprocessing
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from unittest import mock

CI = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(CI))
sys.dont_write_bytecode = True

import mcp_smoke  # noqa: E402
import release  # noqa: E402
import version as ver  # noqa: E402

IDENTITY = {
    "GIT_AUTHOR_NAME": "Test", "GIT_AUTHOR_EMAIL": "test@example.invalid",
    "GIT_COMMITTER_NAME": "Test", "GIT_COMMITTER_EMAIL": "test@example.invalid",
    "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1",
}


def remove_tree(path: str) -> None:
    def writable(function, name, _error):
        os.chmod(name, stat.S_IWRITE)
        function(name)

    shutil.rmtree(path, onerror=writable)


class CiCase(unittest.TestCase):
    def setUp(self):
        self.temp = Path(tempfile.mkdtemp())
        self.addCleanup(remove_tree, str(self.temp))
        binaries = self.temp / "bin"
        binaries.mkdir()
        stub = Path(__file__).with_name("gh_stub.py")
        if os.name == "nt":
            (binaries / "gh.cmd").write_text(f'@"{sys.executable}" "{stub}" %*\n')
        else:
            (binaries / "gh").write_text(f'#!/bin/sh\nexec "{sys.executable}" "{stub}" "$@"\n')
            (binaries / "gh").chmod(0o755)
        self.state = self.temp / "gh.json"
        self.state.write_text(json.dumps({"next": 1, "calls": [], "releases": []}))
        self.remote = self.temp / "remote.git"
        env = {key: value for key, value in os.environ.items() if not key.startswith(("CIRCLE", "GIT_", "GH_"))}
        env.pop("WADESK_PUBLISH", None)
        env |= IDENTITY | {
            "PATH": f"{binaries}{os.pathsep}{os.environ['PATH']}",
            "GH_STUB_STATE": str(self.state),
            "GH_STUB_REMOTE": str(self.remote),
            "GH_TOKEN": "stub-token",
            "WADESK_RETRY_SECONDS": "0",
        }
        patcher = mock.patch.dict(os.environ, env, clear=True)
        patcher.start()
        self.addCleanup(patcher.stop)

        # Copying one prepared pair of repositories is much faster than making them again.
        self.dev = self.temp / "dev"
        template = os.environ.get("TEST_CI_TEMPLATE")
        if template:
            for name in ("dev", "remote.git"):
                shutil.copytree(Path(template) / name, self.temp / name)
            self.git(self.dev, "remote", "set-url", "origin", str(self.remote))
        else:
            self.make_repositories()

    def make_repositories(self):
        for name in ver.STAMPED:
            (self.dev / name).parent.mkdir(parents=True, exist_ok=True)
        (self.dev / "Cargo.toml").write_text(
            '[package]\nname = "wadesk"\nversion = "1.0.28"\nedition = "2021"\n\n'
            '[dependencies]\nserde = { version = "1.0" }\n', newline="\n")
        (self.dev / "Cargo.lock").write_text(
            'version = 4\n\n[[package]]\nname = "serde"\nversion = "1.0.1"\n\n'
            '[[package]]\nname = "wadesk"\nversion = "1.0.28"\n', newline="\n")
        (self.dev / "installer/windows/wadesk.iss").write_text(
            '#define MyAppName "WaDesk"\n#define MyAppVersion "1.0.28"\n', newline="\n")
        (self.dev / "installer/macos/Info.plist").write_text(
            "<key>CFBundleShortVersionString</key>\n<string>1.0.28</string>\n"
            "<key>CFBundleVersion</key>\n<string>1.0.28</string>\n"
            "<key>LSMinimumSystemVersion</key>\n<string>11.0</string>\n", newline="\n")
        self.git(self.temp, "init", "--quiet", "--bare", "remote.git")
        self.git(self.dev, "init", "--quiet", "--initial-branch=master")
        self.git(self.dev, "remote", "add", "origin", str(self.remote))
        self.commit("feat: first")
        self.git(self.dev, "tag", "-a", "v1.0.28", "-m", "Release v1.0.28")
        self.commit("feat(ui): add a thing")
        self.push()

    def git(self, folder, *args) -> str:
        return ver.git(*args, cwd=folder)

    def commit(self, message: str) -> str:
        with (self.dev / "log.txt").open("a") as file:
            file.write(message + "\n")
        self.git(self.dev, "add", "--all")
        self.git(self.dev, "commit", "--quiet", "-m", message)
        return self.git(self.dev, "rev-parse", "HEAD")

    def push(self):
        self.git(self.dev, "push", "--quiet", "origin", "master", "--tags")

    def remote_ref(self, ref: str) -> str | None:
        with contextlib.suppress(ver.CiError):
            return self.git(self.remote, "rev-parse", "--verify", "--quiet", ref)
        return None

    # A pipeline: `prepare` and the builds once, then any number of release attempts.
    def build(self, name="job", ref="master", tag="") -> Path:
        checkout = self.temp / name
        self.git(self.temp, "clone", "--quiet", str(self.remote), name)
        self.git(checkout, "checkout", "--quiet", "--detach", tag or f"origin/{ref}")
        info = ver.resolve(checkout, "" if tag else ref, tag)
        workspace = self.temp / f"{name}-workspace"
        ver.stamp(checkout, info["version"], workspace / "version/files")
        (workspace / "version/release.json").write_text(json.dumps(info))
        for index, asset in enumerate(release.expected_assets(info["version"])):
            path = workspace / "assets" / str(index % 3) / asset
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(f"{name} {asset}\n")
        return workspace

    def release(self, name="job", publish=True, branch="master", tag="", fail="") -> str:
        """One attempt of the release job, always from a fresh checkout."""
        workspace = self.temp / f"{name}-workspace"
        info = json.loads((workspace / "version/release.json").read_text())
        checkout = self.temp / f"{name}-attempt"
        if checkout.exists():
            remove_tree(str(checkout))
        self.git(self.temp, "clone", "--quiet", str(self.remote), checkout.name)
        self.git(checkout, "checkout", "--quiet", "--detach", info["sha"])
        output = io.StringIO()
        env = {"CIRCLE_BRANCH": "" if tag else branch, "CIRCLE_TAG": tag, "GH_STUB_FAIL": fail}
        with mock.patch.dict(os.environ, env), contextlib.redirect_stdout(output):
            release.Release(checkout, workspace, str(self.remote)).run(publish)
        return output.getvalue()

    def stub(self) -> dict:
        return json.loads(self.state.read_text())

    def published(self) -> list[dict]:
        return [r for r in self.stub()["releases"] if not r["draft"]]

    def add_release(self, tag, **fields):
        """A release that is on GitHub already."""
        state = self.stub()
        state["releases"].append({
            "id": state["next"], "tag_name": tag, "draft": False, "prerelease": False, "body": "",
            "html_url": f"https://example.invalid/{tag}", "assets": []} | fields)
        state["next"] += 1
        self.state.write_text(json.dumps(state))

    def body(self, tag) -> str:
        return next(r["body"] for r in self.stub()["releases"] if r["tag_name"] == tag)

    def land(self, message):
        """Merge one more commit on top of what the pipeline pushed."""
        self.git(self.dev, "pull", "--quiet", "--tags", "origin", "master")
        self.commit(message)
        self.push()


class VersionTests(CiCase):
    def test_next_patch_after_the_highest_tag(self):
        self.assertEqual(ver.resolve(self.dev, "master", "")["tag"], "v1.0.29")

    def test_higher_cargo_version_wins(self):
        path = self.dev / "Cargo.toml"
        path.write_text(path.read_text().replace("1.0.28", "1.1.0"), newline="\n")
        self.assertEqual(ver.resolve(self.dev, "master", "")["tag"], "v1.1.0")

    def test_never_goes_below_a_manually_tagged_release(self):
        self.git(self.dev, "tag", "v1.10.0")
        self.git(self.dev, "tag", "v1.9.0")
        self.git(self.dev, "tag", "v2.0.0-rc.1")
        self.commit("fix: later")
        self.assertEqual(ver.resolve(self.dev, "master", "")["tag"], "v1.10.1")

    def test_tag_names(self):
        self.assertFalse(ver.resolve(self.dev, "", "v3.1.4")["prerelease"])
        self.assertTrue(ver.resolve(self.dev, "", "v3.1.4-rc.1")["prerelease"])
        for tag in ("v1", "v1.2", "vnext", "v1.2.3;rm", "v1.2.3\n"):
            with self.assertRaises(ver.CiError):
                ver.resolve(self.dev, "", tag)

    def test_stamp_changes_only_the_wadesk_version(self):
        out = self.temp / "out"
        ver.stamp(self.dev, "1.0.29", out)
        for name in ver.STAMPED:
            before, after = (self.dev / name).read_text(), (out / name).read_text()
            self.assertEqual(after, before.replace("1.0.28", "1.0.29"), name)

    def test_stamp_fails_when_a_field_is_missing(self):
        (self.dev / "installer/windows/wadesk.iss").write_text("nothing\n")
        with self.assertRaisesRegex(ver.CiError, "wadesk.iss"):
            ver.stamp(self.dev, "1.0.29", self.temp / "out")

    def test_real_project_files_can_be_stamped(self):
        out = self.temp / "out"
        ver.stamp(ver.ROOT, "9.8.7", out)
        for name, count in {"Cargo.toml": 1, "Cargo.lock": 1, "installer/windows/wadesk.iss": 1,
                            "installer/macos/Info.plist": 2}.items():
            self.assertEqual((out / name).read_text("utf-8").count("9.8.7"), count, name)

    def test_cache_key_ignores_the_wadesk_version(self):
        before = ver.cache_key(self.dev)
        path = self.dev / "Cargo.lock"
        path.write_text(path.read_text().replace("1.0.28", "1.0.29"), newline="\n")
        self.assertEqual(ver.cache_key(self.dev), before)
        path.write_text(path.read_text().replace("1.0.1", "1.0.2"), newline="\n")
        self.assertNotEqual(ver.cache_key(self.dev), before)

    def test_notes(self):
        self.commit("fix(ci)!: break")
        self.commit("chore(release): bump version to 1.0.27 in Cargo.toml and installers [skip ci]")
        self.commit("Odd | subject {{X}}".replace("{{X}}", "x"))
        notes = ver.render_notes(self.dev, ver.resolve(self.dev, "feature", ""), "v1.0.28")
        self.assertIn("### Features and Improvements\n- add a thing (", notes)
        self.assertIn("### Bug Fixes\n- break (", notes)
        self.assertIn("- Odd | subject x (", notes)
        self.assertNotIn("chore(release)", notes)
        self.assertIn("compare/v1.0.28...v1.0.29", notes)
        for word in ("Universal", "Intel systems", "{{"):
            self.assertNotIn(word, notes)
        for asset in release.expected_assets("1.0.29"):
            self.assertIn(asset, notes)


    def test_template_problems_are_found_before_the_values_go_in(self):
        good = ver.TEMPLATE.read_text("utf-8")
        self.build()
        for text, problem in ((good + "{{NOPE}}", "Unknown: {{NOPE}}"), (good + "{{", "Unknown: {{"),
                              (good.replace("{{CHANGELOG}}", ""), "Missing: {{CHANGELOG}}")):
            template = self.temp / "template.md"
            template.write_text(text, "utf-8")
            with self.subTest(problem), mock.patch.object(ver, "TEMPLATE", template):
                with self.assertRaisesRegex(ver.CiError, re.escape(problem)):
                    self.release()


class ConfigTests(unittest.TestCase):
    """The conditions in config.yml, evaluated for every kind of pipeline."""

    PUSH = {"pipeline.event.name": "push"}
    PULL = {"pipeline.event.name": "pull_request"}
    BASE = "pipeline.event.pull_request.base.ref"
    # what starts the pipeline, may it release, does macos run
    PIPELINES = [
        (PUSH | {"pipeline.git.branch": "master"}, True, True),
        (PUSH | {"pipeline.git.tag": "v1.2.3"}, True, True),
        (PUSH | {"pipeline.git.tag": "v1.2.3-rc.1", "pipeline.git.branch": ""}, True, True),
        (PUSH | {"pipeline.git.branch": "feature"}, False, False),
        (PUSH | {"pipeline.git.branch": "v1.2.3", "pipeline.git.tag": ""}, False, False),
        (PUSH | {"pipeline.git.branch": "release"}, False, False),
        (PUSH | {"pipeline.git.branch": "master-release"}, False, False),
        (PULL | {"pipeline.git.branch": "feature", BASE: "master"}, False, True),
        (PULL | {"pipeline.git.branch": "v1.2.3", BASE: "master"}, False, True),
        (PULL | {"pipeline.git.branch": "feature", BASE: "develop"}, False, False),
        (PULL | {"pipeline.git.branch": "release", BASE: "develop"}, False, False),
    ]

    def setUp(self):
        self.config = (ver.ROOT / ".circleci/config.yml").read_text("utf-8")

    def evaluate(self, expression, values):
        names = r"pipeline(?:\.[a-z_-]+)+"
        code = re.sub(rf'({names}) starts-with ("[^"]*")', r'(\1 or "").startswith(\2)', expression)
        code = re.sub(names, lambda m: repr(values.get(m.group())), code)
        return eval(" ".join(code.split()), {"__builtins__": {}})

    def job_filter(self, job):
        return re.search(rf"^      - {job}:\n.*?filters: \|\n((?: {{12}}[^\n]*\n)+)", self.config, re.M | re.S).group(1)

    def cache_keys(self):
        steps = re.findall(r"^      - (?:restore|save)_cache:\n(.*?)(?=^  \S|^\S|^      - |\Z)", self.config, re.M | re.S)
        self.assertEqual(len(steps), 2)
        self.assertEqual(len(re.findall(r"(?:restore|save)_cache", self.config)), 2)
        self.assertNotIn("keys:", self.config)
        anchor = re.search(r"key: &cargo-key (.*)", self.config)
        return [anchor.group(1) if anchor and key == "*cargo-key" else re.sub(r"^&\S+ ", "", key)
                for key in (re.search(r"^ *key: (.*)", step, re.M).group(1) for step in steps)]

    def test_release_filter(self):
        for values, releases, _ in self.PIPELINES:
            with self.subTest(values):
                self.assertEqual(bool(self.evaluate(self.job_filter("release"), values)), releases)

    def test_macos_filter(self):
        for values, _, macos in self.PIPELINES:
            with self.subTest(values):
                self.assertEqual(bool(self.evaluate(self.job_filter("macos"), values)), macos)

    def test_release_builds_never_share_a_cache_with_other_builds(self):
        restore, save = self.cache_keys()
        self.assertEqual(restore, save)
        prefixes = {True: set(), False: set()}
        for values, releases, _ in self.PIPELINES:
            # Everything before the first part that depends on the platform or the files.
            start = restore.split("<< parameters.")[0]
            start = re.sub(r"<<(.*?)>>", lambda m: self.evaluate(m.group(1), values), start)
            prefixes[releases].add(start)
        (own,), (other,) = prefixes[True], prefixes[False]
        self.assertFalse(own.startswith(other) or other.startswith(own), (own, other))


class ReleaseTests(CiCase):
    def test_dry_run_changes_nothing(self):
        self.build()
        master = self.remote_ref("master")
        with mock.patch.dict(os.environ):
            del os.environ["GH_TOKEN"]
            output = self.release(publish=False)
        self.assertIn("DRY RUN", output)
        self.assertIn("WaDesk-Setup-1.0.29-x86_64.exe", output)
        self.assertEqual(self.stub()["calls"], [])
        self.assertEqual(self.remote_ref("master"), master)
        self.assertIsNone(self.remote_ref("refs/tags/v1.0.29"))

    def test_publish_from_master(self):
        built = self.remote_ref("master")
        self.build()
        self.release()
        (published,) = self.published()
        self.assertEqual(
            sorted(a["name"] for a in published["assets"]),
            sorted([*release.expected_assets("1.0.29"), "SHA256SUMS.txt"]))
        self.assertEqual(published["make_latest"], "true")
        # Refs were in place before the draft became public.
        self.assertTrue(published["tag_existed_when_published"])
        master = self.remote_ref("master")
        self.assertEqual(self.remote_ref("refs/tags/v1.0.29^{commit}"), master)
        self.assertEqual(self.git(self.remote, "rev-parse", "master^"), built)
        message = self.git(self.remote, "log", "-1", "--format=%B", "master")
        self.assertTrue(message.startswith(ver.RELEASE_SUBJECT + "1.0.29 "))
        self.assertIn("[skip ci]", message)
        changed = self.git(self.remote, "diff", "--name-only", "master^", "master").splitlines()
        self.assertEqual(sorted(changed), sorted(ver.STAMPED))

    def test_checksums_match_the_updater_format(self):
        workspace = self.build()
        self.release(publish=False)
        lines = (workspace / "assets/SHA256SUMS.txt").read_text().splitlines()
        self.assertEqual(len(lines), 6)
        for line in lines:
            digest, name = line.split("  ")
            path = next((workspace / "assets").rglob(name))
            self.assertEqual(digest, release.sha256(path))

    def test_own_commit_and_tag_cannot_release_again(self):
        self.build()
        self.release()
        self.git(self.dev, "fetch", "--quiet", "--tags", "origin")
        self.git(self.dev, "checkout", "--quiet", "origin/master")
        for branch, tag in (("master", ""), ("", "v1.0.29")):
            with self.assertRaisesRegex(ver.CiError, "nothing to release"):
                ver.resolve(self.dev, branch, tag)

    def test_config_guard_matches_the_commit_subject(self):
        config = (ver.ROOT / ".circleci/config.yml").read_text("utf-8")
        self.assertIn(f'starts-with "{ver.RELEASE_SUBJECT}"', config)

    def test_empty_bump_still_makes_a_skipped_commit(self):
        for name in ver.STAMPED:
            path = self.dev / name
            path.write_text(path.read_text().replace("1.0.28", "1.1.0"), newline="\n")
        self.commit("feat: 1.1")
        self.push()
        self.build()
        self.release()
        self.assertIn("[skip ci]", self.git(self.remote, "log", "-1", "--format=%s", "v1.1.0"))

    def check_rerun_after(self, step):
        self.build()
        with self.assertRaises(ver.CiError):
            self.release(fail=step)
        if step != "after-publish":
            self.assertEqual(self.published(), [], "incomplete release became public")
        self.release()
        (published,) = self.published()
        self.assertEqual(len(published["assets"]), 7)
        self.assertEqual(len(self.stub()["releases"]), 1, "stale draft left")
        self.assertEqual(self.git(self.remote, "rev-list", "--count", "v1.0.28..master"), "2")

    def test_rerun_after_failed_create(self):
        self.check_rerun_after("create")

    def test_rerun_after_failed_upload(self):
        self.check_rerun_after("upload")

    def test_rerun_after_failed_publish(self):
        self.check_rerun_after("publish")

    def test_rerun_after_lost_connection_while_publishing(self):
        self.check_rerun_after("after-publish")

    def test_rerun_after_success_changes_nothing(self):
        self.build()
        self.release()
        before, master = self.stub()["releases"], self.remote_ref("master")
        self.assertIn("already published", self.release())
        self.assertEqual(self.stub()["releases"], before)
        self.assertEqual(self.remote_ref("master"), master)

    def test_restart_from_the_start_keeps_the_version(self):
        self.build()
        with self.assertRaises(ver.CiError):
            self.release(fail="publish")
        sha = json.loads((self.temp / "job-workspace/version/release.json").read_text())["sha"]
        self.git(self.dev, "fetch", "--quiet", "--tags", "origin")
        self.git(self.dev, "checkout", "--quiet", sha)
        self.assertEqual(ver.resolve(self.dev, "master", "")["tag"], "v1.0.29")

    def test_resume_still_works_after_master_moved(self):
        self.build()
        with self.assertRaises(ver.CiError):
            self.release(fail="publish")
        self.git(self.dev, "pull", "--quiet", "origin", "master")
        newer = self.commit("feat: newer")
        self.push()
        self.release()
        self.assertEqual(self.published()[0]["tag_name"], "v1.0.29")
        self.assertEqual(self.remote_ref("master"), newer)

    def test_moved_master_stops_before_anything_changes(self):
        self.build()
        newer = self.commit("feat: newer")
        self.push()
        for publish in (True, False):
            with self.assertRaisesRegex(ver.CiError, "master moved"):
                self.release(publish=publish)
        self.assertEqual(self.stub()["releases"], [])
        self.assertEqual(self.remote_ref("master"), newer)
        self.assertIsNone(self.remote_ref("refs/tags/v1.0.29"))
        # The newer pipeline then releases the same version.
        self.build("newer")
        self.release("newer")
        self.assertEqual(self.published()[0]["tag_name"], "v1.0.29")

    def test_master_moving_during_the_push_is_rejected_atomically(self):
        self.build()
        self.commit("feat: raced")
        newer = self.git(self.dev, "rev-parse", "HEAD")
        original = release.Release.check_master
        calls = []

        def race(job, master):
            original(job, master)
            calls.append(master)
            if len(calls) == 2:  # the last look before the push
                self.push()

        with mock.patch.object(release.Release, "check_master", race):
            with self.assertRaisesRegex(ver.CiError, "git push failed"):
                self.release()
        self.assertEqual(self.published(), [])
        self.assertEqual(self.remote_ref("master"), newer)
        self.assertIsNone(self.remote_ref("refs/tags/v1.0.29"))
        # The draft left behind is replaced by the newer pipeline.
        self.build("newer")
        self.release("newer")
        self.assertEqual(len(self.stub()["releases"]), 1)

    def test_version_taken_by_another_commit(self):
        self.build()
        self.git(self.dev, "tag", "v1.0.29", "v1.0.28^{commit}")
        self.push()
        with self.assertRaisesRegex(ver.CiError, "another commit"):
            self.release()
        self.assertEqual(self.stub()["releases"], [])

    def test_manual_tag_publishes_without_touching_master(self):
        self.git(self.dev, "tag", "v1.5.0")
        self.push()
        master = self.remote_ref("master")
        self.build(tag="v1.5.0")
        self.release(tag="v1.5.0")
        self.assertEqual(self.published()[0]["tag_name"], "v1.5.0")
        self.assertEqual(self.remote_ref("master"), master)
        # The master pipeline of the same commit leaves the release to the tag.
        self.build("branch")
        self.assertIn("own pipeline publishes", self.release("branch"))
        self.assertEqual(len(self.published()), 1)

    def test_older_and_prerelease_tags_do_not_become_latest(self):
        self.build()
        self.release()
        for tag in ("v1.0.5", "v9.0.0-rc.1"):
            self.git(self.dev, "tag", tag)
            self.push_tag(tag)
            self.build(tag, tag=tag)
            self.release(tag, tag=tag)
        flags = {r["tag_name"]: (r["make_latest"], r["prerelease"]) for r in self.published()}
        self.assertEqual(flags["v1.0.5"], ("false", False))
        self.assertEqual(flags["v9.0.0-rc.1"], ("false", True))

    def push_tag(self, tag):
        self.git(self.dev, "push", "--quiet", "origin", tag)

    def test_moved_tag_is_refused(self):
        self.git(self.dev, "tag", "v1.5.0")
        self.push()
        self.build(tag="v1.5.0")
        self.git(self.remote, "tag", "--force", "v1.5.0", "v1.0.28")
        with self.assertRaisesRegex(ver.CiError, "no longer"):
            self.release(tag="v1.5.0")

    def test_other_branches_are_refused(self):
        self.build()
        for branch in ("main", "feature", "pull/7", ""):
            with self.assertRaisesRegex(ver.CiError, "only from master"):
                self.release(branch=branch)

    def test_wrong_assets_are_refused(self):
        workspace = self.build()
        dmg = next((workspace / "assets").rglob("*.dmg"))
        content = dmg.read_text()
        dmg.unlink()
        with self.assertRaisesRegex(ver.CiError, "Missing: .*dmg"):
            self.release()
        dmg.write_text("")
        with self.assertRaisesRegex(ver.CiError, "Empty"):
            self.release()
        dmg.write_text(content)
        (dmg.parent / "WaDesk-1.0.30-macOS-arm64.dmg").write_text("x")
        with self.assertRaisesRegex(ver.CiError, "Extra: .*1.0.30"):
            self.release()
        self.assertEqual(self.stub()["calls"], [])

    def test_macos_sidecar_of_an_asset_is_skipped(self):
        workspace = self.build()
        dmg = next((workspace / "assets").rglob("*.dmg"))
        (dmg.parent / f"._{dmg.name}").write_text("attributes")
        output = self.release()
        self.assertIn(f"Skipping macOS metadata file ._{dmg.name}\n", output)
        self.assertNotIn("._", (workspace / "assets/SHA256SUMS.txt").read_text())
        (published,) = self.published()
        self.assertEqual(
            sorted(a["name"] for a in published["assets"]),
            sorted([*release.expected_assets("1.0.29"), "SHA256SUMS.txt"]))

    def test_macos_sidecar_does_not_replace_its_asset(self):
        workspace = self.build()
        dmg = next((workspace / "assets").rglob("*.dmg"))
        dmg.rename(dmg.parent / f"._{dmg.name}")
        with self.assertRaisesRegex(ver.CiError, f"Missing: {dmg.name}. Extra: none"):
            self.release()
        self.assertEqual(self.stub()["calls"], [])

    def test_other_dot_underscore_files_are_refused(self):
        workspace = self.build()
        for name in ("._something", "._WaDesk-1.0.30-macOS-arm64.dmg"):
            with self.subTest(name):
                extra = workspace / "assets" / name
                extra.write_text("x")
                with self.assertRaisesRegex(ver.CiError, f"Missing: none. Extra: {name}"):
                    self.release()
                extra.unlink()
        self.assertEqual(self.stub()["calls"], [])

    def test_corrupted_upload_is_never_published(self):
        self.build()
        with self.assertRaisesRegex(ver.CiError, "does not match"):
            self.release(fail="corrupt")
        self.assertEqual(self.published(), [])
        self.assertIsNone(self.remote_ref("refs/tags/v1.0.29"))

    def test_publishing_needs_the_token(self):
        self.build()
        with mock.patch.dict(os.environ, {"GH_TOKEN": ""}):
            with self.assertRaisesRegex(ver.CiError, "GH_TOKEN"):
                self.release()

    # --- release notes

    def test_braces_in_commit_titles_never_block_a_release(self):
        titles = ["escape {{ in AppId", "close }} again", "explain {{VERSION}} and {{CHANGELOG}}", "use {{NOPE}}"]
        for title in titles:
            self.commit(f"fix(installer): {title}")
        self.push()
        self.build()
        self.release()
        for title in titles:
            self.assertIn(f"- {title} (", self.body("v1.0.29"))
        self.assertEqual(self.body("v1.0.29").count("### Bug Fixes"), 1)

    def test_notes_include_a_version_that_was_tagged_but_never_published(self):
        self.add_release("v1.0.28")
        self.build()
        with self.assertRaises(ver.CiError):
            self.release(fail="publish")
        self.assertIsNotNone(self.remote_ref("refs/tags/v1.0.29"))
        self.land("fix: second thing")
        self.build("next")
        self.release("next")
        notes = self.body("v1.0.30")
        self.assertIn("- add a thing (", notes)
        self.assertIn("- second thing (", notes)
        self.assertNotIn("- first (", notes)
        self.assertIn("compare/v1.0.28...v1.0.30", notes)
        # A late rerun of the older version describes only that version.
        self.release()
        notes = self.body("v1.0.29")
        self.assertIn("- add a thing (", notes)
        self.assertNotIn("second thing", notes)
        self.assertIn("compare/v1.0.28...v1.0.29", notes)
        self.assertEqual(self.stub()["latest"], "v1.0.30")

    def test_notes_start_at_the_last_published_version(self):
        self.add_release("v1.0.28")
        self.build()
        self.release()
        self.land("fix: second thing")
        self.build("next")
        self.release("next")
        notes = self.body("v1.0.30")
        self.assertIn("- second thing (", notes)
        self.assertNotIn("- add a thing (", notes)
        self.assertIn("compare/v1.0.29...v1.0.30", notes)

    def test_notes_of_tag_and_prerelease_builds(self):
        self.add_release("v1.0.28")
        self.add_release("v1.4.0", draft=True)
        self.git(self.dev, "tag", "v1.4.0")
        self.git(self.dev, "tag", "v1.5.0-rc.1")
        self.push()
        self.build("rc", tag="v1.5.0-rc.1")
        self.release("rc", tag="v1.5.0-rc.1")
        self.commit("fix: after the candidate")
        self.git(self.dev, "tag", "v1.5.0")
        self.push()
        self.build("final", tag="v1.5.0")
        self.release("final", tag="v1.5.0")
        # Neither the draft v1.4.0 nor the candidate counts as received.
        self.assertIn("compare/v1.0.28...v1.5.0-rc.1", self.body("v1.5.0-rc.1"))
        notes = self.body("v1.5.0")
        self.assertIn("compare/v1.0.28...v1.5.0\n", notes)
        self.assertIn("- add a thing (", notes)
        self.assertIn("- after the candidate (", notes)

    def test_failed_release_lookup_changes_nothing(self):
        self.build()
        master = self.remote_ref("master")
        for fail, message in (("list", "HTTP 502"), ("list-garbage", "unreadable release list")):
            for publish in (True, False):
                with self.subTest(fail, publish=publish), self.assertRaisesRegex(ver.CiError, message):
                    self.release(fail=fail, publish=publish)
        self.assertEqual(self.stub()["releases"], [])
        self.assertEqual(self.remote_ref("master"), master)

    def test_published_version_without_a_local_tag_stops(self):
        self.add_release("v1.0.27")
        self.build()
        with self.assertRaisesRegex(ver.CiError, "v1.0.27, is missing"):
            self.release()
        self.assertEqual(len(self.stub()["releases"]), 1)

    def test_dry_run_says_where_its_notes_start(self):
        self.add_release("v1.0.28")
        self.git(self.dev, "tag", "v1.0.29")
        self.commit("fix: second thing")
        self.push()
        self.build()
        output = self.release(publish=False)
        self.assertNotIn("PREVIEW", output)
        self.assertIn("compare/v1.0.28...v1.0.30", output)
        with mock.patch.dict(os.environ, {"GH_TOKEN": ""}):
            output = self.release(publish=False)
        self.assertIn("PREVIEW", output)
        self.assertIn("compare/v1.0.29...v1.0.30", output)

    # --- drafts

    def test_a_draft_made_by_hand_is_never_deleted(self):
        master = self.remote_ref("master")
        self.build()
        for body in ("My own notes", "", None, "<!-- WaDesk CI draft v1.0.28 -->\ncopied from the last release"):
            self.state.write_text(json.dumps({"next": 1, "calls": [], "releases": []}))
            self.add_release("v1.0.29", draft=True, body=body)
            before = self.stub()["releases"]
            for publish in (True, False):
                with self.subTest(body, publish=publish):
                    with self.assertRaisesRegex(ver.CiError, "not an unfinished draft of this pipeline"):
                        self.release(publish=publish)
            self.assertEqual(self.stub()["releases"], before)
        self.assertEqual(self.remote_ref("master"), master)
        self.assertIsNone(self.remote_ref("refs/tags/v1.0.29"))

    def test_a_draft_made_by_hand_also_protects_the_pipelines_own(self):
        self.build()
        with self.assertRaises(ver.CiError):
            self.release(fail="upload")
        self.add_release("v1.0.29", draft=True, body="mine")
        with self.assertRaisesRegex(ver.CiError, "not an unfinished draft of this pipeline"):
            self.release()
        self.assertEqual(len(self.stub()["releases"]), 2)

    def test_a_withdrawn_release_is_never_published_again(self):
        self.build()
        self.release()
        state = self.stub()
        state["releases"][0]["draft"] = True
        state["latest"] = "v1.0.28"
        self.state.write_text(json.dumps(state))
        master = self.remote_ref("master")
        for publish in (True, False):
            with self.subTest(publish=publish):
                with self.assertRaisesRegex(ver.CiError, "published and then withdrawn, do not rerun"):
                    self.release(publish=publish)
        self.assertEqual(self.stub()["releases"], state["releases"])
        self.assertEqual(self.stub()["latest"], "v1.0.28")
        self.assertEqual(self.remote_ref("master"), master)

    def test_published_notes_have_no_draft_marker(self):
        self.build()
        with self.assertRaises(ver.CiError):
            self.release(fail="publish")
        marker, notes = self.body("v1.0.29").split("\n", 1)
        self.assertEqual(marker, "<!-- WaDesk CI draft v1.0.29 -->")
        self.release()
        self.assertEqual(len(self.published()), 1)
        self.assertEqual(self.body("v1.0.29"), notes)

    def test_a_draft_whose_publishing_failed_is_replaced(self):
        self.build()
        with self.assertRaises(ver.CiError):
            self.release(fail="publish")
        (draft,) = self.stub()["releases"]
        self.assertTrue(draft["draft"])
        self.assertIn("Removing the unpublished draft", self.release())
        (published,) = self.stub()["releases"]
        self.assertFalse(published["draft"])
        self.assertNotEqual(published["id"], draft["id"])

    def test_a_release_still_listed_as_a_draft_is_not_deleted(self):
        self.build()
        with self.assertRaises(ver.CiError):
            self.release(fail="after-publish")
        before = self.stub()["releases"]
        with self.assertRaisesRegex(ver.CiError, "published a moment ago"):
            self.release(fail="stale-list")
        self.assertEqual(self.stub()["releases"], before)
        self.assertFalse([call for call in self.stub()["calls"] if "DELETE" in call])
        self.assertIn("already published", self.release())

    def test_token_is_not_printed(self):
        self.build()
        self.assertNotIn("stub-token", self.release())


class SmokeTests(unittest.TestCase):
    """The probe of mcp_smoke.py against a server that answers like src/server/mod.rs."""

    def probe(self, *, version="1.0.29", needs_token=True, host="127.0.0.1"):
        class Handler(BaseHTTPRequestHandler):
            def do_POST(self):
                request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                allowed = not needs_token or self.headers["Authorization"] == "Bearer secret"
                info = {"name": "wadesk", "version": version}
                body = json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": {"serverInfo": info}})
                self.send_response(200 if allowed else 401)
                self.end_headers()
                self.wfile.write(body.encode() if allowed else b"Unauthorized")

            def log_message(self, *_):
                pass

        server = HTTPServer(("127.0.0.1", 0), Handler)
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        threading.Thread(target=server.serve_forever, args=(0.05,), daemon=True).start()
        endpoint = {"url": f"http://{host}:{server.server_port}/mcp", "token": "secret"}
        mcp_smoke.check(endpoint, "1.0.29")

    def test_accepts_the_expected_server(self):
        self.probe()

    def test_rejects_wrong_servers(self):
        for problem in ({"version": "1.0.28"}, {"needs_token": False}, {"host": "localhost"}):
            with self.subTest(problem), self.assertRaisesRegex(SystemExit, "ERROR") as caught:
                self.probe(**problem)
            self.assertNotIn("secret", str(caught.exception))


def run_one(name: str) -> tuple[str, bool, str]:
    output = io.StringIO()
    suite = unittest.defaultTestLoader.loadTestsFromName(name, sys.modules[__name__])
    result = unittest.TextTestRunner(stream=output).run(suite)
    return name, result.testsRun == 1 and result.wasSuccessful(), output.getvalue()


def main() -> None:
    # Redirected output on Windows uses a code page that lacks the emoji in the notes.
    sys.stdout.reconfigure(encoding="utf-8", errors="backslashreplace")
    names = [
        f"{case.__name__}.{name}"
        for case in (VersionTests, ConfigTests, ReleaseTests, SmokeTests)
        for name in unittest.defaultTestLoader.getTestCaseNames(case)
    ]
    if sys.argv[1:2] == ["--shard"]:
        index, count = map(int, sys.argv[2].split("/"))
        names = names[index - 1 :: count]
    elif sys.argv[1:]:
        names = sys.argv[1:]

    template = CiCase("setUp")
    template.setUp()
    os.environ["TEST_CI_TEMPLATE"] = str(template.temp)
    try:
        failed = run_all(names)
    finally:
        template.doCleanups()
    print(f"{len(names) - failed} of {len(names)} passed")
    sys.exit(1 if failed else 0)


def run_all(names: list[str]) -> int:
    failed = 0
    with multiprocessing.Pool(max(2, min(8, (os.cpu_count() or 2) // 2))) as pool:
        for name, passed, output in pool.imap_unordered(run_one, names):
            print("ok  " if passed else "FAIL", name, flush=True)
            if not passed:
                failed += 1
                print(output, flush=True)
    return failed


if __name__ == "__main__":
    main()
