#!/bin/bash
# Builds the .deb and the tarball from target/release/wadesk.
set -euo pipefail
cd "$(dirname "$0")/../../.."

version=$(cat ci-workspace/version/version.txt)
assets=ci-workspace/assets/linux
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$assets"

# Debian sorts "1.2.0~rc" before "1.2.0"; with "-" it would sort after it.
deb_version=$(printf '%s' "$version" | sed 's/-/~/')
deb="$work/deb"
install -Dm755 target/release/wadesk "$deb/usr/bin/wadesk"
install -Dm644 installer/linux/wadesk.desktop "$deb/usr/share/applications/wadesk.desktop"
install -Dm644 assets/whatsapp.svg "$deb/usr/share/icons/hicolor/scalable/apps/wadesk.svg"
mkdir -p "$deb/DEBIAN"
cat > "$deb/DEBIAN/control" <<EOF
Package: wadesk
Version: $deb_version
Section: net
Priority: optional
Architecture: amd64
Maintainer: WaDesk Team <support@wadesk.io>
Description: Headless WaDesk MCP server
 Local Model Context Protocol server of WaDesk. The Linux package has no chat
 window and no WhatsApp connection; those are available on Windows only.
EOF
dpkg-deb --root-owner-group --build "$deb" "$assets/wadesk_${version}_amd64.deb"

# Tarball: one top-level folder, as the release notes describe.
name="WaDesk-$version-Linux-x86_64"
install -Dm755 -t "$work/$name" target/release/wadesk installer/linux/install.sh installer/linux/uninstall.sh
install -Dm644 -t "$work/$name" installer/linux/wadesk.desktop README.md
install -Dm644 assets/whatsapp.svg "$work/$name/wadesk.svg"
tar -czf "$assets/$name.tar.gz" --owner=0 --group=0 -C "$work" "$name"

ls -l "$assets"
