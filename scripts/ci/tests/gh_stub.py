"""A fake `gh` for test_ci.py: the few calls release.py makes, stored in a JSON file.

GH_STUB_FAIL makes one step fail: create, upload, corrupt, publish,
after-publish, list, list-garbage or stale-list (published releases still listed as drafts).
"""

import hashlib
import json
import os
import subprocess
import sys
from pathlib import Path

REPO = "repos/Fadhila36/WaDesk/releases"
path = Path(os.environ["GH_STUB_STATE"])
state = json.loads(path.read_text())
args = sys.argv[1:]
fail = os.environ.get("GH_STUB_FAIL", "")
state["calls"].append(args)


def finish(output=None, error=""):
    path.write_text(json.dumps(state))
    if output is not None:
        print(json.dumps(output))
    sys.exit(f"stub: {error}" if error else 0)


def option(name):
    return args[args.index(name) + 1]


def by_id(url):
    return next(r for r in state["releases"] if r["id"] == int(url.rsplit("/", 1)[1]))


if args[:2] == ["release", "create"]:
    if fail == "create":
        finish(error="create failed")
    valued = {"--repo", "--target", "--title", "--notes-file"}
    files = [Path(a) for i, a in enumerate(args[3:], 3) if not a.startswith("--") and args[i - 1] not in valued]
    if "--draft" not in args:
        finish(error="release.py must create drafts")
    if fail == "upload":
        files = files[:3]
    release = {
        "id": state["next"], "tag_name": args[2], "draft": True, "prerelease": "--prerelease" in args,
        "html_url": "https://example.invalid/release", "body": Path(option("--notes-file")).read_text("utf-8"),
        "assets": [
            {"name": f.name, "state": "uploaded", "size": f.stat().st_size,
             "digest": "sha256:" + hashlib.sha256(f.read_bytes() + (b"x" if fail == "corrupt" else b"")).hexdigest()}
            for f in files
        ],
    }
    state["next"] += 1
    state["releases"].append(release)
    finish(error="upload failed" if fail == "upload" else "")

if args[0] == "api":
    url = next(a for a in args if a.startswith("repos/"))
    method = option("--method") if "--method" in args else "GET"
    if method == "DELETE":
        release = by_id(url)
        if not release["draft"]:
            finish(error="refusing to delete a published release")
        state["releases"].remove(release)
        finish()
    if method == "PATCH":
        if fail == "publish":
            finish(error="publish failed")
        release = by_id(url)
        tag = subprocess.run(
            ["git", "rev-parse", "--verify", "--quiet", f"refs/tags/{release['tag_name']}"],
            cwd=os.environ["GH_STUB_REMOTE"], capture_output=True)
        fields = dict(a.split("=", 1) for i, a in enumerate(args) if args[i - 1] in ("-f", "-F"))
        # GitHub wants a boolean here, which only -F sends, and a string there, which needs -f.
        assert args[args.index("draft=false") - 1] == "-F"
        assert args[args.index(f"make_latest={fields['make_latest']}") - 1] == "-f"
        if "body" in fields:
            # Like gh, -F reads the value from a file when it starts with @.
            assert fields["body"].startswith("@") and args[args.index(f"body={fields['body']}") - 1] == "-F"
            release["body"] = Path(fields["body"][1:]).read_text("utf-8")
        release |= {"draft": False, "make_latest": fields["make_latest"],
                    "tag_existed_when_published": tag.returncode == 0}
        if release["make_latest"] == "true":
            state["latest"] = release["tag_name"]
        finish(release, error="connection lost" if fail == "after-publish" else "")
    if url == f"{REPO}/latest":
        finish({"tag_name": state.get("latest")})
    if url == f"{REPO}?per_page=100":
        if fail == "list":
            finish(error="HTTP 502")
        if fail == "list-garbage":
            finish({"message": "Something went wrong"})
        if fail == "stale-list":
            finish([[r | {"draft": True, "body": f"<!-- WaDesk CI draft {r['tag_name']} -->\n{r['body']}"}
                     for r in state["releases"]]])
        finish([state["releases"]])
    if method == "GET":
        finish(by_id(url))

finish(error=f"unexpected call {args}")
