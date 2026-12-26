#!/bin/bash
# Installs the pinned GitHub CLI for the release job.
set -euo pipefail
cd "$(dirname "$0")/../../.."
# shellcheck source=scripts/ci/versions.env
. scripts/ci/versions.env

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
name="gh_${GH_VERSION}_linux_amd64"
bash scripts/ci/download.sh "https://github.com/cli/cli/releases/download/v$GH_VERSION/$name.tar.gz" \
  "$GH_SHA256_LINUX_X64" "$work/gh.tar.gz"
tar -xzf "$work/gh.tar.gz" -C "$work"
sudo install -m755 "$work/$name/bin/gh" /usr/local/bin/gh
gh --version
