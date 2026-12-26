#!/bin/bash
# Installs, runs and removes both Linux packages. Only for a throwaway CI container.
set -euo pipefail
cd "$(dirname "$0")/../../.."

if [ "${CI:-}" != true ]; then
  echo "ERROR: this installs system-wide and runs only in CI" >&2
  exit 1
fi

version=$(cat ci-workspace/version/version.txt)
assets=ci-workspace/assets/linux
desktop=/usr/share/applications/wadesk.desktop

check_install() {
  local binary
  binary=$(sed -n 's/^Exec=//p' "$desktop")
  if [ "$binary" != "$1" ] || [ ! -x "$binary" ]; then
    echo "ERROR: the desktop entry runs '$binary', expected an executable at $1" >&2
    exit 1
  fi
  python3 scripts/ci/mcp_smoke.py --binary "$binary" --version "$version"
}

check_removed() {
  if [ -e "$1" ] || [ -e "$desktop" ]; then
    echo "ERROR: files are left after uninstalling" >&2
    exit 1
  fi
}

echo "== Tarball, with the commands from the release notes"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
tar -xzf "$assets/WaDesk-$version-Linux-x86_64.tar.gz" -C "$work"
(cd "$work/WaDesk-$version-Linux-x86_64" && sudo ./install.sh)
check_install /usr/local/bin/wadesk
(cd "$work/WaDesk-$version-Linux-x86_64" && sudo ./uninstall.sh)
check_removed /usr/local/bin/wadesk

echo "== Debian package"
sudo dpkg -i "$assets/wadesk_${version}_amd64.deb"
check_install /usr/bin/wadesk
sudo dpkg -r wadesk
check_removed /usr/bin/wadesk
