#!/bin/bash
# Installs the pinned Rust toolchain and sets the deployment target for later steps.
set -euo pipefail
cd "$(dirname "$0")/../../.."
# shellcheck source=scripts/ci/versions.env
. scripts/ci/versions.env

installer=$(mktemp -d)/rustup-init
bash scripts/ci/download.sh \
  "https://static.rust-lang.org/rustup/archive/$RUSTUP_VERSION/aarch64-apple-darwin/rustup-init" \
  "$RUSTUP_SHA256_MACOS_ARM64" "$installer"
chmod +x "$installer"
"$installer" -y --no-modify-path --profile minimal --default-toolchain "$RUST_VERSION"

# Info.plist is the only place that names the minimum macOS version.
minimum=$(/usr/libexec/PlistBuddy -c 'Print :LSMinimumSystemVersion' installer/macos/Info.plist)
{
  echo "export PATH=\"$HOME/.cargo/bin:\$PATH\""
  echo "export MACOSX_DEPLOYMENT_TARGET='$minimum'"
} >> "$BASH_ENV"
"$HOME/.cargo/bin/rustc" --version
echo "Deployment target: macOS $minimum"
