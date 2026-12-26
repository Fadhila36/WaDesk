#!/bin/bash
# Resolves the version once and stamps it into copies of the project files.
set -euo pipefail
cd "$(dirname "$0")/../.."

git fetch --quiet --force --tags origin
python3 scripts/ci/version.py resolve --out ci-workspace/version
