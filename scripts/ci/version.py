#!/usr/bin/env python3
"""Version and release notes for the CircleCI pipeline.

`resolve` decides the version once per pipeline and writes it, together with the
version-stamped project files, to a folder the other jobs reuse. release.py renders
the notes, because only the release job knows which versions were published.

The other jobs copy the stamped files (apply-version.sh / windows/setup.ps1) and
never compute a version themselves.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
TEMPLATE = Path(__file__).with_name("release_template.md")
REPO = "Fadhila36/WaDesk"

# .circleci/config.yml skips commits whose message starts with RELEASE_SUBJECT.
RELEASE_SUBJECT = "chore(release): bump version to "
RELEASE_TRAILER = "WaDesk-Release"

STABLE_TAG = re.compile(r"v(\d+)\.(\d+)\.(\d+)")
RELEASE_TAG = re.compile(r"v\d+\.\d+\.\d+(-[0-9A-Za-z][0-9A-Za-z.-]*)?")

# file -> [(pattern, how often it must match)]; group 1 and 2 surround the version.
STAMPED = {
    "Cargo.toml": [(r'(\A.*?^version\s*=\s*")[^"]+(")', 1)],
    "Cargo.lock": [(r'(^\[\[package\]\]\nname = "wadesk"\nversion = ")[^"]+(")', 1)],
    "installer/windows/wadesk.iss": [(r'(^#define\s+MyAppVersion\s+")[^"]+(")', 1)],
    "installer/macos/Info.plist": [
        (r"(<key>CFBundleShortVersionString</key>\s*<string>)[^<]+(</string>)", 1),
        (r"(<key>CFBundleVersion</key>\s*<string>)[^<]+(</string>)", 1),
    ],
}


class CiError(Exception):
    """A problem to report without a traceback."""


def git(*args: str, cwd: Path = ROOT) -> str:
    result = subprocess.run(
        ["git", *args], cwd=cwd, capture_output=True, encoding="utf-8", errors="replace"
    )
    if result.returncode:
        raise CiError(f"git {args[0]} failed: {result.stderr.strip()}")
    return result.stdout.strip()


def parse(tag: str) -> tuple[int, int, int] | None:
    """Stable versions only: pre-releases never take part in version ordering."""
    match = STABLE_TAG.fullmatch(tag)
    return tuple(map(int, match.groups())) if match else None


def stable_tags(root: Path) -> list[str]:
    return sorted(filter(parse, git("tag", "--list", cwd=root).splitlines()), key=parse)


def is_release_commit(commit: str, root: Path = ROOT) -> bool:
    return git("log", "-1", "--format=%s", commit, cwd=root).startswith(RELEASE_SUBJECT)


def next_tag(root: Path) -> str:
    """The Cargo.toml version when it is new, else one patch above the highest tag."""
    cargo = re.search(r'^version\s*=\s*"([^"]+)"', (root / "Cargo.toml").read_text("utf-8"), re.M)
    current = parse(f"v{cargo.group(1)}") if cargo else None
    if not current:
        raise CiError("Cargo.toml needs a MAJOR.MINOR.PATCH package version")
    tags = stable_tags(root)
    if tags and current <= parse(tags[-1]):
        major, minor, patch = parse(tags[-1])
        current = (major, minor, patch + 1)
    return "v{}.{}.{}".format(*current)


def resolve(root: Path, branch: str, tag: str) -> dict:
    head = git("rev-parse", "HEAD", cwd=root)
    if tag:
        if not RELEASE_TAG.fullmatch(tag):
            raise CiError(f"Tag {tag} is not vMAJOR.MINOR.PATCH or vMAJOR.MINOR.PATCH-suffix")
        if is_release_commit(head, root):
            raise CiError(f"{tag} is on a version-bump commit made by the pipeline; nothing to release")
        return describe(tag, head, "tag")
    if branch == "master" and is_release_commit(head, root):
        raise CiError("HEAD of master is a version-bump commit made by the pipeline; nothing to release")

    # A pipeline that is started again after its tag was pushed must keep its version.
    for existing in reversed(stable_tags(root)):
        commit = git("rev-list", "-1", existing, cwd=root)
        if commit == head:
            return describe(existing, head, "branch")
        parents = git("rev-list", "-1", "--parents", existing, cwd=root).split()[1:]
        if parents == [head] and is_release_commit(commit, root):
            return describe(existing, head, "branch")
    return describe(next_tag(root), head, "branch")


def describe(tag: str, sha: str, kind: str) -> dict:
    return {
        "tag": tag,
        "version": tag[1:],
        "sha": sha,
        "kind": kind,
        "prerelease": parse(tag) is None,
    }


def stamp(root: Path, version: str, out: Path) -> None:
    """Write copies of the version-carrying files with the version filled in."""
    for name, rules in STAMPED.items():
        text = (root / name).read_text("utf-8")
        for pattern, expected in rules:
            text, count = re.subn(
                pattern, lambda m: m.group(1) + version + m.group(2), text, flags=re.M | re.S
            )
            if count != expected:
                raise CiError(f"{name}: expected {expected} version field, found {count}")
        target = out / name
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(text, "utf-8", newline="\n")


def cache_key(root: Path) -> str:
    """Cargo.lock without WaDesk's own version, so a release keeps the cache valid."""
    lock = (root / "Cargo.lock").read_text("utf-8")
    pattern = STAMPED["Cargo.lock"][0][0]
    tools = Path(__file__).with_name("versions.env").read_text("utf-8")
    rust = re.search(r"^RUST_VERSION=.*$", tools, re.M).group()
    return rust + "\n" + re.sub(pattern, r"\g<1>0\g<2>", lock, flags=re.M | re.S)


def previous_version(tags: list[str], tag: str) -> str | None:
    """The highest stable version in `tags` below `tag`.

    Pass the published versions, not all tags: a tag whose release never became
    public must not end the changelog, or its changes are never announced.
    """
    limit = parse(tag.split("-")[0])
    return max((t for t in tags if parse(t) and parse(t) < limit), key=parse, default=None)


def changelog(root: Path, previous: str | None) -> str:
    if previous:
        try:
            git("rev-parse", "--verify", "--quiet", f"refs/tags/{previous}^{{commit}}", cwd=root)
        except CiError:
            raise CiError(f"The tag of the last published release, {previous}, is missing in this checkout")
    log = git("log", f"{previous}..HEAD" if previous else "HEAD", "--format=%h|%s", cwd=root)

    sections: dict[str, list[str]] = {
        "Features and Improvements": [],
        "Bug Fixes": [],
        "Maintenance and Infrastructure": [],
    }
    for line in log.splitlines():
        commit, _, subject = line.partition("|")
        if subject.startswith(("chore(release):", "ci(release):")):
            continue
        match = re.match(r"(feat|fix|\w+)(\([^)]*\))?!?:\s*(.+)", subject, re.I)
        kind, text = (match.group(1).lower(), match.group(3)) if match else ("", subject)
        name = {"feat": "Features and Improvements", "fix": "Bug Fixes"}.get(
            kind, "Maintenance and Infrastructure"
        )
        sections[name].append(f"- {text} ({commit})")

    parts = [f"### {name}\n" + "\n".join(items) for name, items in sections.items() if items]
    return "\n\n".join(parts) or "- Maintenance release."


def fill(template: str, values: dict[str, str]) -> str:
    """Check the template on its own, then fill it in one pass.

    Values are commit titles: braces in them are text, never placeholders.
    """
    placeholder = re.compile(r"\{\{[^{}]*\}\}|\{\{|\}\}")
    found = set(placeholder.findall(template))
    if found != set(values):
        unknown = ", ".join(sorted(found - set(values))) or "none"
        missing = ", ".join(sorted(set(values) - found)) or "none"
        raise CiError(f"Wrong placeholders in the release template. Unknown: {unknown}. Missing: {missing}")
    return placeholder.sub(lambda match: values[match.group()], template)


def render_notes(root: Path, info: dict, previous: str | None) -> str:
    """Notes for everything after `previous`, the last version users received."""
    notes = fill(TEMPLATE.read_text("utf-8"), {
        "{{VERSION}}": info["tag"],
        "{{CLEAN_VERSION}}": info["version"],
        "{{CHANGELOG}}": changelog(root, previous),
    })
    if previous:
        notes += f"\n**Full Changelog**: https://github.com/{REPO}/compare/{previous}...{info['tag']}\n"
    return notes


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("resolve").add_argument("--out", type=Path, required=True)
    args = parser.parse_args()

    info = resolve(ROOT, os.environ.get("CIRCLE_BRANCH", ""), os.environ.get("CIRCLE_TAG", ""))
    shutil.rmtree(args.out, ignore_errors=True)
    stamp(ROOT, info["version"], args.out / "files")
    (args.out / "release.json").write_text(json.dumps(info, indent=2) + "\n", "utf-8", newline="\n")
    # Plain-text copies for the shell scripts.
    (args.out / "version.txt").write_text(info["version"] + "\n", "utf-8", newline="\n")
    (args.out / "sha.txt").write_text(info["sha"] + "\n", "utf-8", newline="\n")
    (args.out / "cargo.key").write_text(cache_key(ROOT), "utf-8", newline="\n")
    print(json.dumps(info, indent=2))


if __name__ == "__main__":
    try:
        main()
    except CiError as error:
        sys.exit(f"ERROR: {error}")
