# Relay Hub for Mac, Windows and Linux

The Relay Hub desktop app runs your Relay Hub on your own computer, with no server and no terminal. It is the same
hub as the Docker image (the `relay_hub` Rust library, served inside the app), plus a menu bar / tray icon and a
guided setup.

```text
Relay (iPhone) ──HTTPS over Tailscale──▶ Relay Hub app on this computer ◀──MCP── Claude Desktop, Claude Code, Codex…
                                          (dashboard window, SQLite in the app's data folder)
```

## Setting up

Open Relay Hub. The first time, it opens on **Set up Relay Hub**:

1. **Connect with Tailscale.** Your iPhone reaches this computer over your private tailnet. The app shows whether
   Tailscale is installed and signed in, and **Enable Tailscale Serve** gives the hub its HTTPS address,
   `https://<machine>.<tailnet>.ts.net:8443`, with a copy button. If port 8443 already serves something else, the app
   offers the next free port instead of replacing it. When Tailscale needs your permission (Linux) or Serve and HTTPS
   certificates are still off for your tailnet, it says exactly what to do.
2. **Pair your iPhone.** **Generate pairing code** shows a one-time `XXXX-XXXX` code with a countdown. In Relay, tap
   **Connect your Relay Hub** and enter the hub address and the code. Paired iPhones are listed with an **Unpair**
   button.
3. **Connect AI apps.** **Connect an AI app** has one-click installs for Claude Code, Codex, Cursor and VS Code. The
   Claude Desktop configuration starts this app's own MCP server over stdio (`relay-desktop mcp-stdio`), so Claude
   Desktop needs no Node.js and nothing to sign in to. **Sign in your browser** signs your browser in to the hub with a
   one-time link, so agents' OAuth sign-ins can be approved there.

**Settings** has the time zone, the data folder (**Open**), **Back up** for the database, the hub's addresses and
**Restart**. Setup stays available under **Hub → Setup**, and **Pair iPhone…** in the tray menu opens it.

The window opens signed in. Closing it keeps the hub running in the menu bar or tray so your iPhone can keep syncing;
**Open Dashboard** brings it back and **Quit Relay Hub** stops the hub.

## How it works

- **One process.** The hub serves on `127.0.0.1:<port>` inside the app (default 8787, or the next free port on first
  launch). Tailscale Serve forwards your tailnet's HTTPS traffic to it; nothing listens on other interfaces.
- **Public address.** At launch and every minute, the app reads `tailscale status --json` and
  `tailscale serve status --json`. When Serve exposes the hub, the hub's public address (for OAuth and the agent
  plugin) is the Serve URL; otherwise it is `http://127.0.0.1:<port>`, so local agents always work. The hub restarts
  itself when that address changes.
- **Signed in without a code.** The window first loads `/desktop/bootstrap` with a secret that only lives as long as
  the app process. That sets a cookie that works only on the loopback address the app serves, never through
  Tailscale Serve or any proxy. Browsers keep signing in with one-time codes and the strict `__Host-` cookie.
  Desktop-only endpoints (`/web/api/desktop/*`: pairing codes, devices, Tailscale, backups) answer only that window.
- **Updates.** About 30 seconds after launch and every 6 hours, the app checks GitHub Releases for a newer signed
  version. When it finds one, the dashboard's top bar, the Server tab and the tray menu offer it, and one click
  downloads it, verifies its signature, installs it and restarts Relay Hub. On Windows the installer takes over and
  reopens the app; on Linux, `.deb` and `.rpm` installs ask for your password.
- **Links leave the window.** AI app install links (`claude-cli://`, `codex://`, `cursor://`, `vscode:`), an agent's
  OAuth return to its own `http://127.0.0.1` address and web pages open in the operating system.
- **Data folder.** `relay-hub.sqlite3`, `config.json` (with the MCP token, readable only by you) and `relay-hub.log`
  live in the app data folder: `~/Library/Application Support/io.github.bselleslagh.relayhub` on macOS,
  `%APPDATA%\io.github.bselleslagh.relayhub` on Windows and `~/.local/share/io.github.bselleslagh.relayhub` (or
  `$XDG_DATA_HOME/…`) on Linux. `RELAY_DESKTOP_DATA_DIR` overrides it. The database is the same format as the Docker
  hub's, so a `relay-hub.sqlite3` can move between them.

`config.json`:

| Key | Default | Purpose |
| --- | --- | --- |
| `mcp_token` | random | Bearer token for MCP clients without OAuth. |
| `port` | 8787, or the next free port | The hub's port on `127.0.0.1`. |
| `timezone` | this computer's | IANA zone for "today" and daily totals. Change it in Settings. |
| `https_port` | 8443 | The tailnet HTTPS port Tailscale Serve uses for the hub. |
| `public_url` | none | A fixed public address instead of the detected one (advanced). |

## Building

You need Rust 1.88 or later and the platform's WebView:

- **Linux:** `webkit2gtk-4.1`, `libayatana-appindicator3` (tray), `librsvg2`, `openssl`, `pkg-config` and a C compiler
  (on Debian/Ubuntu: `libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libssl-dev build-essential`).
- **macOS:** the Xcode command line tools.
- **Windows:** the Microsoft C++ build tools; WebView2 ships with Windows 10 and 11. The repository's
  `.cargo/config.toml` links the Visual C++ runtime into the app, so the installed app does not need the Visual C++
  Redistributable.

```sh
cargo build -p relay-desktop --release   # target/release/relay-desktop
cargo run -p relay-desktop               # run it from the repository
```

Installers (`.dmg`/`.app`, `.msi`/`.exe`, `.deb`/`.rpm`/`.AppImage`) come from the Tauri CLI, run in this folder:

```sh
cargo install tauri-cli --version "^2" --locked
cargo tauri build
```

To work on the setup page in any browser without building the app, run
`cargo run -p relay-hub --example desktop_preview` and open the address it prints. It serves the dashboard in desktop
mode with a stand-in for the app's operating-system actions.

Icons in `icons/` are generated from the iPhone app icon (`Relay/Assets.xcassets/AppIcon.appiconset/icon.png`); the
tray icon is the dashboard's pixel heart.
