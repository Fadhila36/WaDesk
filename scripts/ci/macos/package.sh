#!/bin/bash
# Builds WaDesk.app, the DMG and the ZIP from target/release/wadesk.
set -euo pipefail
cd "$(dirname "$0")/../../.."

version=$(cat ci-workspace/version/version.txt)
assets="$PWD/ci-workspace/assets/macos"
name="WaDesk-$version-macOS-arm64"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$assets"

app="$work/dmg/WaDesk.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
install -m755 target/release/wadesk "$app/Contents/MacOS/wadesk"
cp installer/macos/Info.plist "$app/Contents/Info.plist"

iconset="$work/icon.iconset"
mkdir "$iconset"
for size in 16 32 128 256 512; do
  sips -z "$size" "$size" assets/whatsapp.png --out "$iconset/icon_${size}x${size}.png" >/dev/null
  # 512@2x is left out, as before.
  if [ "$size" != 512 ]; then
    double=$((size * 2))
    sips -z "$double" "$double" assets/whatsapp.png --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
  fi
done
iconutil -c icns "$iconset" -o "$app/Contents/Resources/AppIcon.icns"

# Ad-hoc signature: there is no Apple Developer certificate.
codesign --force --deep --sign - --entitlements installer/macos/WaDesk.entitlements "$app"
codesign --verify --deep --strict --verbose=2 "$app"

ditto -c -k --keepParent "$app" "$assets/$name.zip"

ln -s /Applications "$work/dmg/Applications"
cat > "$work/dmg/INSTALL_INSTRUCTIONS.txt" <<'EOF'
======================================================
WaDesk for macOS (Apple Silicon)
======================================================

This is the headless WaDesk MCP server. It has no chat window.

1. Drag WaDesk.app into the Applications shortcut.
2. If macOS Gatekeeper displays an untrusted developer prompt:
   - Open System Settings -> Privacy & Security -> Security section.
   - Click 'Open Anyway' and enter your Mac password.
   - OR run this one-line command in Terminal:
     xattr -cr /Applications/WaDesk.app
======================================================
EOF

# hdiutil sometimes fails with "Resource busy" on CI machines.
for attempt in 1 2 3; do
  if hdiutil create -volname WaDesk -srcfolder "$work/dmg" -ov -format UDZO "$assets/$name.dmg"; then
    break
  fi
  if [ "$attempt" = 3 ]; then
    echo "ERROR: could not create the disk image" >&2
    exit 1
  fi
  sleep 5
done

ls -l "$assets"
