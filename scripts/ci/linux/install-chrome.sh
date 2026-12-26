#!/bin/bash
# Installs a pinned Chrome for Testing for tests/run_ui.py and sets CHROME_BIN.
set -euo pipefail
cd "$(dirname "$0")/../../.."
# shellcheck source=scripts/ci/versions.env
. scripts/ci/versions.env

folder="$HOME/chrome-for-testing"
mkdir -p "$folder"
bash scripts/ci/download.sh \
  "https://storage.googleapis.com/chrome-for-testing-public/$CHROME_VERSION/linux64/chrome-linux64.zip" \
  "$CHROME_SHA256_LINUX_X64" "$folder/chrome.zip"
unzip -q "$folder/chrome.zip" -d "$folder"
rm "$folder/chrome.zip"

# The archive lists the system libraries this version needs.
sudo apt-get update -qq
sudo apt-get satisfy -y -qq --no-install-recommends \
  "$(paste -sd, "$folder/chrome-linux64/deb.deps")"

# The CI container does not allow Chrome's sandbox. The only page opened is tests/ui.html.
cat > "$folder/chrome" <<EOF
#!/bin/sh
exec "$folder/chrome-linux64/chrome" --no-sandbox "\$@"
EOF
chmod +x "$folder/chrome"
"$folder/chrome" --version
echo "export CHROME_BIN='$folder/chrome'" >> "$BASH_ENV"
