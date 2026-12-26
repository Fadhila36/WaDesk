#!/bin/bash
# Installs WaDesk.app from the DMG into an empty folder, inspects it and runs it.
set -euo pipefail
cd "$(dirname "$0")/../../.."

version=$(cat ci-workspace/version/version.txt)
assets=ci-workspace/assets/macos
name="WaDesk-$version-macOS-arm64"
work=$(mktemp -d)
mounted=
cleanup() {
  if [ -n "$mounted" ]; then
    hdiutil detach "$work/mount" -force >/dev/null || true
  fi
  rm -rf "$work"
}
trap cleanup EXIT

expect() {
  if [ "$2" != "$3" ]; then
    echo "ERROR: $1 is '$2', expected '$3'" >&2
    exit 1
  fi
  echo "$1: $2"
}

plist() {
  /usr/libexec/PlistBuddy -c "Print :$2" "$1/Contents/Info.plist"
}

inspect() {
  local app=$1 binary=$1/Contents/MacOS/wadesk
  codesign --verify --deep --strict --verbose=2 "$app"
  expect "Signature" "$(codesign --display --verbose=2 "$app" 2>&1 | sed -n 's/^Signature=//p')" adhoc
  expect "Architecture" "$(lipo -archs "$binary" | xargs)" arm64
  expect "Short version" "$(plist "$app" CFBundleShortVersionString)" "$version"
  expect "Bundle version" "$(plist "$app" CFBundleVersion)" "$version"
  expect "Deployment target" "$(vtool -show-build "$binary" | awk '$1 == "minos" { print $2 }')" \
    "$(plist "$app" LSMinimumSystemVersion)"
}

echo "== DMG"
mkdir "$work/mount" "$work/Applications" "$work/zip"
hdiutil attach "$assets/$name.dmg" -readonly -nobrowse -mountpoint "$work/mount"
mounted=yes
ditto "$work/mount/WaDesk.app" "$work/Applications/WaDesk.app"
hdiutil detach "$work/mount"
mounted=
inspect "$work/Applications/WaDesk.app"
python3 scripts/ci/mcp_smoke.py \
  --binary "$work/Applications/WaDesk.app/Contents/MacOS/wadesk" --version "$version"

echo "== ZIP"
ditto -x -k "$assets/$name.zip" "$work/zip"
inspect "$work/zip/WaDesk.app"
