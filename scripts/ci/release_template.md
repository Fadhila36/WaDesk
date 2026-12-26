# WaDesk {{VERSION}}

WaDesk provides a Windows desktop client for WhatsApp Web. The Linux and macOS packages run the headless MCP server without a chat UI or a WhatsApp connection.

## What is New in This Release

{{CHANGELOG}}

## Installation Guide

### Windows
- Installer: Download and run `WaDesk-Setup-{{CLEAN_VERSION}}-x86_64.exe` to install WaDesk with Start Menu and desktop shortcuts.
- Portable: Download `WaDesk-{{CLEAN_VERSION}}-Windows-x86_64.zip`, extract to any folder, and launch `wadesk.exe`.

### macOS (Apple Silicon only)

The macOS package runs the headless MCP server. It has no chat window.

- DMG Image: Open `WaDesk-{{CLEAN_VERSION}}-macOS-arm64.dmg` and drag `WaDesk.app` to your `/Applications` directory.
- Application Archive: Download `WaDesk-{{CLEAN_VERSION}}-macOS-arm64.zip`, extract, and move `WaDesk.app` to `/Applications`.
- Requires an Apple Silicon Mac with macOS 11 (Big Sur) or newer. Intel Macs are not supported.

> 💡 **First Time Opening on macOS (Apple Gatekeeper):**
> If macOS shows *"Apple could not verify WaDesk is free of malware"*:
> - **Option 1 (System Settings)**: Open **System Settings > Privacy & Security**, scroll down to the Security section, and click **Open Anyway**.
> - **Option 2 (Terminal - 1 Second)**: Open Terminal and run:
>   ```bash
>   xattr -cr /Applications/WaDesk.app
>   ```

### Linux
- Debian, Ubuntu, and Linux Mint:
  ```bash
  sudo dpkg -i wadesk_{{CLEAN_VERSION}}_amd64.deb
  ```
- Other Linux distributions (Arch, Fedora, openSUSE):
  ```bash
  tar -xzf WaDesk-{{CLEAN_VERSION}}-Linux-x86_64.tar.gz
  cd WaDesk-{{CLEAN_VERSION}}-Linux-x86_64
  sudo ./install.sh
  ```

## Checksum Verification

Verify file integrity using SHA-256 before running:

```bash
sha256sum --ignore-missing -c SHA256SUMS.txt
```

On macOS, use `shasum -a 256 --ignore-missing -c SHA256SUMS.txt`.
