# WaDesk

WaDesk is a desktop client for WhatsApp Web built with Rust and Microsoft Edge WebView2 on Windows, with a headless MCP server on macOS and Linux. Only Windows has the desktop UI and live WhatsApp chat tools. The headless server responds to initialization, tool discovery, and status requests until stopped with Ctrl+C.

It provides native desktop windowing, system tray integration, multi-account isolation, and a local Model Context Protocol (MCP) server for AI assistants, packaged in an executable of approximately 1.1 MB.

---

## Features

### Performance and Resource Usage
- **Compact footprint**: Compiles to a single binary under 2 MB, using the operating system's existing WebView runtime instead of bundling an independent Chromium installation.
- **EcoQoS and memory trimming**: Applies Windows EcoQoS efficiency mode and trims WebView memory allocations when minimized to the system tray.
- **Background audio controls**: Integrates with the Windows WASAPI audio mixer under the name "WhatsApp" and can automatically mute audio when the window is hidden.

### Privacy and Desktop Usability
- **Privacy blur modes**: Blur message text and chat previews, or blur media separately. Contact names remain visible. Automatic text blur starts after 30 seconds of inactivity by default. These display settings do not change MCP or webhook data.
- **System tray integration**: Closes to the system tray, displays native balloon notifications for new incoming messages, and restores on single or double click.
- **Notification privacy**: Select **Sembunyikan Isi Notifikasi** in the tray menu to hide sender names and message content in notifications independently of privacy blur.
- **Storage**: WebView2 is configured with a 100 MiB disk-cache target per profile. Disk cache is cleared when due at startup and checked hourly; the last successful cleanup is tracked per profile. Select **Bersihkan Cache Web** to clear it manually. **Bersihkan Cache WhatsApp** shows the active profile's Cache Storage size and asks before clearing it. Cookies and IndexedDB are not targeted; cached resources may be downloaded again and total storage can exceed the disk-cache target.
- **Manual export**: Open a chat and select **Ekspor Chat Terbuka** in the tray to download JSON containing up to 500 messages currently loaded in the page. Media files and unloaded history are not included.
- **External links** open in your default browser. WhatsApp Web can open its own windows inside WebView2.
- **Startup on boot**: Toggle Windows autostart directly from the system tray menu.

### Voice and video calls on Windows

Open an individual chat and select **Call**, then **Voice** or **Video** when available. Allow microphone access when prompted. Video also needs camera access. If you want audio while the window is hidden, clear **Mute Audio saat Minimized** in the tray.

Right-click the WaDesk tray icon and choose **Cek Panggilan** to check WebRTC, media API support and site permissions for the current profile. The check never activates a device or places a call. It cannot confirm that WhatsApp has enabled calling for that session.

[WhatsApp documents a gradual rollout](https://faq.whatsapp.com/2092488194268012/?cms_platform=web). If the call menu still offers the Windows app, choose **Buka WhatsApp Web di Browser** in the tray. Your default browser uses its own session and may ask you to link the device.

### Multi-Account Profiles
- **Isolated sessions**: Run multiple accounts simultaneously. Each profile stores cookies, local cache, and indexed databases in its own directory under `%APPDATA%\WaDesk\profiles\<id>`.
- **Fast switching**: Open the account manager using `Ctrl+Shift+A` to launch or switch between profiles.

### Non-Disruptive Updates
- **Background downloads**: Downloads installer packages in the background using temporary `.part` files without interrupting active calls or chats.
- **Install on Exit**: Select **Pasang Saat Keluar** to install automatically when closing WhatsApp with **X** or choosing **Keluar** from the tray. Without a scheduled update, closing the window hides it to the tray. Dismissing the update dialog leaves installation unscheduled unless previously requested.
- **Integrity verification**: Checks the installer against its entry in SHA256SUMS.txt after download and again before launch. If a verified installer is unavailable, the dialog offers the release page.

---

## Keyboard Shortcuts

| Shortcut | Action |
| :--- | :--- |
| `Ctrl+Shift+P` | Toggle privacy blur mode |
| `Ctrl+Shift+A` | Open account switcher |
| `Ctrl+M` | Minimize directly to the system tray |
| `F5` or `Ctrl+R` | Refresh current WhatsApp Web session |
| `Ctrl+0` | Reset zoom level to 100% |
| `Ctrl+=` / `Ctrl+-` | Zoom in and zoom out |

---

## Model Context Protocol (MCP) Integration

WaDesk includes an embedded Model Context Protocol (MCP) loopback server listening on `http://127.0.0.1:5987/mcp`. AI coding assistants and desktop agents can interact with WhatsApp chats through structured tools.

### Authentication

On first launch, WaDesk generates a cryptographically secure random bearer token, encrypts it with Windows DPAPI, and writes the endpoint configuration to:

```text
%APPDATA%\WaDesk\mcp.json
```

File content structure:
```json
{
  "url": "http://127.0.0.1:5987/mcp",
  "token": "wadesk_sec_..."
}
```

### Client Configuration

#### Claude Desktop (`claude_desktop_config.json`)

Add the following entry to `%APPDATA%\Claude\claude_desktop_config.json`:

```json
{
  "mcpServers": {
    "wadesk": {
      "command": "curl",
      "args": [
        "-s",
        "-X", "POST",
        "http://127.0.0.1:5987/mcp",
        "-H", "Content-Type: application/json",
        "-H", "Authorization: Bearer <TOKEN_FROM_MCP_JSON>"
      ]
    }
  }
}
```

#### Antigravity, Cursor, and Other MCP Clients

Configure an HTTP POST connection:
- **Endpoint URL**: `http://127.0.0.1:5987/mcp`
- **Headers**:
  - `Content-Type: application/json`
  - `Authorization: Bearer <TOKEN_FROM_MCP_JSON>`

#### Terminal Verification (PowerShell)

```powershell
$config = Get-Content "$env:APPDATA\WaDesk\mcp.json" | ConvertFrom-Json
curl.exe -X POST $config.url `
  -H "Content-Type: application/json" `
  -H "Authorization: Bearer $($config.token)" `
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'
```

### Available Tools

| Tool | Purpose | Parameters |
| :--- | :--- | :--- |
| `app_status` | Returns runtime state, active profile name, and connection status | None |
| `list_chats` | Returns recent conversations, unread badges, and last messages | None |
| `open_chat` | Opens a unique exact display name or displayed phone number | `{"name": "Contact Name"}` |
| `read_messages` | Fetches recent messages including images, videos, audio, and documents | `{"limit": 50, "include_media": true, "max_media_size": 400}` |
| `conversation_summary` | Retrieves conversation text, media statistics, and messages | `{"limit": 50, "include_media": true}` |
| `send_message` | Submits text to the active chat or an optional exact `chat` target | `{"text": "Message content"}` |
| `export_chat` | Exports message history from the active chat including media | `{"limit": 100, "include_media": true}` |

### HTTP REST API (`/send`)

For scripts or third-party webhooks that do not use the JSON-RPC format, WaDesk exposes a direct REST endpoint:

- **Method**: `POST`
- **URL**: `http://127.0.0.1:5987/send`
- **Headers**:
  - `Content-Type: application/json`
  - `Authorization: Bearer <TOKEN_FROM_MCP_JSON>`
- **Payload**:
  ```json
  {
    "text": "Hello from external script",
    "chat": "Contact or Group Name",
    "pace_ms": 1000
  }
  ```

---

For automated sends, include the exact display name in the same request as the text. The agent rejects ambiguous visible matches, existing drafts and unconfirmed recipients. A successful submission means the composer cleared after the send action. Check the conversation before retrying a timeout or unconfirmed submission. Delivery receipts are not tracked.

## Data Storage

Session storage, authentication credentials, and local settings are stored locally on your device:

```text
%APPDATA%\WaDesk\UserData                  # Primary profile session and cache
%APPDATA%\WaDesk\profiles\<id>\UserData    # Additional profile data
%APPDATA%\WaDesk\accounts.json             # Profile list and display names
%APPDATA%\WaDesk\window_state.json         # Window dimensions, position, and maximize state
%APPDATA%\WaDesk\prefs.json                # User preferences (privacy blur, mute on minimize)
%APPDATA%\WaDesk\webhooks.json             # Registered webhook notification URLs
%APPDATA%\WaDesk\mcp.json                  # Loopback server discovery endpoint and bearer token
%APPDATA%\WaDesk\mcp-token                 # DPAPI-encrypted API bearer token
```

WaDesk does not transmit messages, chat logs, or account tokens to external telemetry servers. Network requests connect directly to `web.whatsapp.com` and GitHub for release checks.

---

## Installation

### Windows
- **Installer**: Download `WaDesk-Setup-<version>-x86_64.exe` from the latest release to install Start Menu and desktop shortcuts.
- **Portable**: Download `WaDesk-<version>-Windows-x86_64.zip`, extract to any folder, and run `wadesk.exe`.

#### Uninstalling

Choose **Keluar** in the tray menu of every running profile, then uninstall WaDesk from Windows Settings. The uninstaller asks whether to keep or delete your data, and asks again before deleting. Keeping it is the default, and a silent uninstall always keeps it.

Deleting removes `%APPDATA%\WaDesk`: the login sessions of all accounts, settings and tokens on this computer. This cannot be undone. The device stays listed in WhatsApp on your phone until you remove it under **Linked devices**. Data of other Windows users is never removed. Portable copies use the same folder, so their data is deleted too; if you only use the portable version, close WaDesk and delete that folder yourself.

### macOS

Download `WaDesk-<version>-macOS-Universal.dmg` (supports both Apple Silicon and Intel systems):

1. **Opening the Disk Image (`.dmg`)**:
   - Because WaDesk is distributed directly via GitHub releases without a paid Apple Developer certificate ($99/yr), macOS Gatekeeper (especially on macOS Sequoia 15+ and Sonoma 14+) blocks direct double-clicking of the `.dmg` file with an alert: *"WaDesk-...dmg Not Opened (Apple could not verify it is free of malware)"*.
   - **Resolution (GUI - Recommended)**:
     1. Click **Done** on the alert (do not select "Move to Trash").
     2. Open **System Settings > Privacy & Security**.
     3. Scroll down to the **Security** section where you will see: *"WaDesk-...dmg was blocked from use because it is not from an identified developer"*.
     4. Click **Open Anyway** and confirm with your Mac password or Touch ID. The disk image will immediately mount in Finder.
   - **Resolution (Terminal - 1 Second)**:
     Open Terminal and run:
     ```bash
     xattr -d com.apple.quarantine ~/Downloads/WaDesk-*.dmg
     ```
     Then double-click the `.dmg` file normally.

2. **Installing the Application**:
   - Drag `WaDesk.app` into your `/Applications` directory.
   - If macOS displays a similar verification prompt when launching `WaDesk.app` for the first time, either allow it via **System Settings > Privacy & Security > Open Anyway**, or remove the quarantine flag in Terminal:
     ```bash
     xattr -cr /Applications/WaDesk.app
     ```
   - Alternatively, you can download `WaDesk-<version>-macOS-Universal.zip`, extract it to `/Applications`, and run the `xattr -cr` command above.

### Linux
- **Debian / Ubuntu**:
  ```bash
  sudo dpkg -i wadesk_<version>_amd64.deb
  ```
- **Archive**: Extract `WaDesk-<version>-Linux-x86_64.tar.gz` and execute `./install.sh`.

---

## Building from Source

### Prerequisites
- [Rust toolchain](https://rustup.rs/) (version 1.80 or newer)
- On Windows: Windows 10/11 with the Microsoft Edge WebView2 runtime installed
- On Linux: standard build utilities for the headless server

### Compile

```bash
# Run unit and integration tests
cargo test --locked

# Run the local DOM tests with Chrome and Python 3
python tests/run_ui.py

# Optional Windows smoke test with an empty WebView2 profile and a network connection
cargo test --locked --test webview_call_test -- --ignored --nocapture

# Optional Windows uninstaller test, needs Inno Setup 6 and installs a separate test variant
cargo test --locked --test uninstaller_test -- --ignored --nocapture

# Compile an optimized release binary
cargo build --release
```

The resulting binary will be located at `target/release/wadesk.exe` (or `target/release/wadesk` on Unix).

---

## License

This project is licensed under either the MIT License or the Apache License 2.0.

WaDesk is an independent open-source project and is not affiliated with, sponsored by, or endorsed by WhatsApp LLC, Meta Platforms, Inc., or Microsoft Corporation.
