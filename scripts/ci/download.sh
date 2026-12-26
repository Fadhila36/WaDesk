#!/bin/bash
# Usage: download.sh <url> <sha256> <file>
set -euo pipefail

curl --fail --silent --show-error --location --retry 3 --output "$3" "$1"
if command -v sha256sum >/dev/null; then
  actual=$(sha256sum "$3" | cut -d' ' -f1)
else
  actual=$(shasum -a 256 "$3" | cut -d' ' -f1)
fi
if [ "$actual" != "$2" ]; then
  rm -f "$3"
  echo "ERROR: checksum mismatch for $1: expected $2, got $actual" >&2
  exit 1
fi
