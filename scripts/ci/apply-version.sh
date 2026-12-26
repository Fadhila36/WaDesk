#!/bin/bash
# Puts the files stamped by the prepare job into this checkout.
set -euo pipefail
cd "$(dirname "$0")/../.."

if [ "$(git rev-parse HEAD)" != "$(cat ci-workspace/version/sha.txt)" ]; then
  echo "ERROR: this checkout is not the commit the version was made for" >&2
  exit 1
fi
cp -R ci-workspace/version/files/. .
echo "Version $(cat ci-workspace/version/version.txt)"
