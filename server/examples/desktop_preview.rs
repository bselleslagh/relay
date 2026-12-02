//! Preview the dashboard as the desktop app shows it, in any browser, without building the desktop app.
//!
//! Serves a hub in desktop mode on a temporary database, with a stand-in for the desktop app's operating-system
//! actions (Tailscale reads as "Serve off"; other actions only log). Open the printed address to land signed in on
//! the setup page:
//!
//! ```text
//! cargo run -p relay-hub --example desktop_preview -- [port]
//! ```

use std::sync::Arc;

use relay_hub::{DesktopBackend, DesktopMode, Hub, Settings, Store};
use serde_json::{Value, json};

struct Preview;

impl DesktopBackend for Preview {
    fn info(&self) -> Value {
        json!({
            "version": relay_hub::VERSION,
            "platform": std::env::consts::OS,
            "data_dir": "/home/you/.local/share/io.github.bselleslagh.relayhub",
            "database": "/home/you/.local/share/io.github.bselleslagh.relayhub/relay-hub.sqlite3",
            "time_zone": "Europe/Brussels",
            "system_time_zone": "Europe/Brussels",
            "time_zones": relay_hub::time::zone_names(),
            "mcp_stdio": ["/Applications/Relay Hub.app/Contents/MacOS/relay-desktop", "mcp-stdio"],
        })
    }

    fn tailscale(&self) -> Value {
        json!({
            "installed": true,
            "running": true,
            "logged_in": true,
            "login": "you@example.com",
            "dns_name": "laptop.tail1234.ts.net",
            "https_enabled": true,
            "serve": {"active": false, "https_port": null, "url": null, "target": "http://127.0.0.1:8787", "funnel": false},
            "preferred_port": 8443,
            "conflict": null,
            "suggested_port": 8443,
            "download_url": "https://tailscale.com/download",
        })
    }

    fn enable_serve(&self, https_port: Option<u16>, replace: bool) -> Value {
        println!("enable Serve on {https_port:?} (replace: {replace})");
        json!({
            "ok": false,
            "action": "operator",
            "error": "Tailscale needs your permission before Relay Hub can set up Serve. Run this once in a terminal, then try again.",
            "command": "sudo tailscale set --operator=you",
        })
    }

    fn open_data_folder(&self) -> Result<(), String> {
        println!("open the data folder");
        Ok(())
    }

    fn backup_database(&self) -> Result<String, String> {
        Ok("/home/you/.local/share/io.github.bselleslagh.relayhub/backups/relay-hub.sqlite3".into())
    }

    fn set_timezone(&self, time_zone: &str) -> Result<(), String> {
        println!("time zone {time_zone}");
        Ok(())
    }

    fn open_url(&self, url: &str) -> Result<(), String> {
        println!("open {url}");
        Ok(())
    }

    fn copy_text(&self, text: &str) -> Result<(), String> {
        println!("copy {text}");
        Ok(())
    }

    fn restart(&self) -> Result<(), String> {
        println!("restart");
        Ok(())
    }

    fn mcp_clients(&self) -> Result<Value, String> {
        Ok(json!({
            "clients": [
                {
                    "id": "claude_desktop",
                    "name": "Claude Desktop",
                    "detected": true,
                    "installed": false,
                    "up_to_date": false,
                    "config_path": "~/Library/Application Support/Claude/claude_desktop_config.json",
                    "auth": "local",
                    "note": "Quit and reopen Claude Desktop after installing. No sign-in or expiry.",
                },
                {
                    "id": "claude_code",
                    "name": "Claude Code",
                    "detected": true,
                    "installed": false,
                    "up_to_date": false,
                    "config_path": "~/.claude.json",
                    "auth": "token",
                    "note": "Ready in new Claude Code sessions. Stays authenticated for 1+ year.",
                },
                {
                    "id": "codex",
                    "name": "Codex",
                    "detected": true,
                    "installed": false,
                    "up_to_date": false,
                    "config_path": "~/.codex/config.toml",
                    "auth": "token",
                    "note": "Ready in Codex CLI and Codex app. Stays authenticated for 1+ year.",
                },
                {
                    "id": "antigravity",
                    "name": "AntiGravity",
                    "detected": true,
                    "installed": false,
                    "up_to_date": false,
                    "config_path": "~/.gemini/config/mcp_config.json",
                    "auth": "token",
                    "note": "Open MCP Servers in AntiGravity to see Relay Hub. Stays authenticated for 1+ year.",
                },
                {
                    "id": "grok_cli",
                    "name": "Grok CLI",
                    "detected": true,
                    "installed": false,
                    "up_to_date": false,
                    "config_path": "~/.grok/config.toml",
                    "auth": "token",
                    "note": "Ready in Grok CLI (~/.grok/config.toml). Stays authenticated for 1+ year.",
                },
            ]
        }))
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let port: u16 = std::env::args()
        .nth(1)
        .and_then(|port| port.parse().ok())
        .unwrap_or(8799);
    let folder = std::env::temp_dir().join(format!("relay-hub-desktop-preview-{port}"));
    let database = folder.join("hub.sqlite3");
    let mut settings = Settings::new(&database, relay_hub::secrets::token_hex32()?, "Europe/Brussels")?
        .with_public_url(Some(&format!("http://127.0.0.1:{port}")))?;
    settings.port = port;
    let secret = "preview";
    let store = Arc::new(Store::open(&database)?);
    let router = Hub::new(settings, store)
        .desktop(
            DesktopMode::new(secret, Arc::new(Preview))
                .with_stdio_command(vec!["relay-desktop".into(), "mcp-stdio".into()]),
        )
        .router();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    println!(
        "Open http://127.0.0.1:{port}{}",
        DesktopMode::bootstrap_path(secret, Some("#/hub/setup"))
    );
    relay_hub::serve(listener, router, relay_hub::cli::shutdown_signal()).await?;
    Ok(())
}
