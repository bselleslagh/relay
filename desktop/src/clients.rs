//! One-click local MCP client configuration for the Relay Hub desktop app.
//!
//! Reads, merges and removes the `relay-hub` entry in each supported client's own config file without touching other
//! MCP servers, comments or settings:
//! - Claude Desktop: `claude_desktop_config.json` (local `relay-desktop mcp-stdio`, never expires)
//! - Claude Code: `~/.claude.json` (Streamable HTTP with a revocable 1-year+ sliding token)
//! - Codex: `~/.codex/config.toml` (`[mcp_servers.relay-hub]` with `http_headers`)
//! - AntiGravity: `~/.gemini/config/mcp_config.json` (`url` + `headers`)
//! - Grok CLI: `~/.grok/config.toml` (`[mcp_servers.relay-hub]` with `headers`)

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use toml_edit::{DocumentMut, InlineTable, Item, Table, value};

use crate::config;

const SERVER_KEY: &str = "relay-hub";

/// Where each local client stores its MCP configuration on this computer.
#[derive(Clone, Debug)]
pub struct ClientPaths {
    pub claude_desktop: PathBuf,
    pub claude_code: PathBuf,
    pub codex: PathBuf,
    pub antigravity: PathBuf,
    pub grok_cli: PathBuf,
}

impl ClientPaths {
    pub fn discover() -> Result<ClientPaths, String> {
        let home = dirs::home_dir().ok_or_else(|| "Could not find your home folder.".to_string())?;
        let claude_desktop = claude_desktop_config_path(&home);
        Ok(ClientPaths {
            claude_desktop,
            claude_code: home.join(".claude.json"),
            codex: home.join(".codex").join("config.toml"),
            antigravity: home.join(".gemini").join("config").join("mcp_config.json"),
            grok_cli: home.join(".grok").join("config.toml"),
        })
    }

    pub fn path(&self, client: ClientKind) -> &Path {
        match client {
            ClientKind::ClaudeDesktop => &self.claude_desktop,
            ClientKind::ClaudeCode => &self.claude_code,
            ClientKind::Codex => &self.codex,
            ClientKind::AntiGravity => &self.antigravity,
            ClientKind::GrokCli => &self.grok_cli,
        }
    }
}

fn claude_desktop_config_path(home: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        home.join("Library")
            .join("Application Support")
            .join("Claude")
            .join("claude_desktop_config.json")
    }
    #[cfg(target_os = "windows")]
    {
        dirs::config_dir()
            .unwrap_or_else(|| home.join("AppData").join("Roaming"))
            .join("Claude")
            .join("claude_desktop_config.json")
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        dirs::config_dir()
            .unwrap_or_else(|| home.join(".config"))
            .join("Claude")
            .join("claude_desktop_config.json")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientKind {
    ClaudeDesktop,
    ClaudeCode,
    Codex,
    AntiGravity,
    GrokCli,
}

impl ClientKind {
    pub const ALL: [ClientKind; 5] = [
        ClientKind::ClaudeDesktop,
        ClientKind::ClaudeCode,
        ClientKind::Codex,
        ClientKind::AntiGravity,
        ClientKind::GrokCli,
    ];

    pub fn parse(id: &str) -> Option<ClientKind> {
        match id {
            "claude_desktop" => Some(ClientKind::ClaudeDesktop),
            "claude_code" => Some(ClientKind::ClaudeCode),
            "codex" => Some(ClientKind::Codex),
            "antigravity" => Some(ClientKind::AntiGravity),
            "grok_cli" => Some(ClientKind::GrokCli),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            ClientKind::ClaudeDesktop => "claude_desktop",
            ClientKind::ClaudeCode => "claude_code",
            ClientKind::Codex => "codex",
            ClientKind::AntiGravity => "antigravity",
            ClientKind::GrokCli => "grok_cli",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            ClientKind::ClaudeDesktop => "Claude Desktop",
            ClientKind::ClaudeCode => "Claude Code",
            ClientKind::Codex => "Codex",
            ClientKind::AntiGravity => "AntiGravity",
            ClientKind::GrokCli => "Grok CLI",
        }
    }

    pub fn auth_kind(self) -> &'static str {
        match self {
            ClientKind::ClaudeDesktop => "local",
            ClientKind::ClaudeCode | ClientKind::Codex | ClientKind::AntiGravity | ClientKind::GrokCli => "token",
        }
    }

    pub fn note(self) -> &'static str {
        match self {
            ClientKind::ClaudeDesktop => "Quit and reopen Claude Desktop after installing. No sign-in or expiry.",
            ClientKind::ClaudeCode => "Ready in new Claude Code sessions. Stays authenticated for 1+ year.",
            ClientKind::Codex => "Ready in Codex CLI and Codex app. Stays authenticated for 1+ year.",
            ClientKind::AntiGravity => {
                "Open MCP Servers in AntiGravity to see Relay Hub. Stays authenticated for 1+ year."
            }
            ClientKind::GrokCli => "Ready in Grok CLI (~/.grok/config.toml). Stays authenticated for 1+ year.",
        }
    }
}

/// Inspect all supported local MCP clients on this computer.
pub fn status_all(paths: &ClientPaths, mcp_url: &str, stdio_command: &[String]) -> Value {
    let clients: Vec<Value> = ClientKind::ALL
        .into_iter()
        .map(|kind| status_one(paths, kind, mcp_url, stdio_command))
        .collect();
    json!({ "clients": clients })
}

pub fn status_one(paths: &ClientPaths, kind: ClientKind, mcp_url: &str, stdio_command: &[String]) -> Value {
    let path = paths.path(kind);
    let detected = is_detected(kind, path);
    let (installed, up_to_date) = inspect_installed(kind, path, mcp_url, stdio_command);
    json!({
        "id": kind.id(),
        "name": kind.name(),
        "detected": detected,
        "installed": installed,
        "up_to_date": up_to_date,
        "config_path": path.display().to_string(),
        "auth": kind.auth_kind(),
        "note": kind.note(),
    })
}

fn is_detected(kind: ClientKind, path: &Path) -> bool {
    if path.exists() {
        return true;
    }
    match kind {
        ClientKind::ClaudeDesktop => {
            path.parent().is_some_and(Path::exists) || Path::new("/Applications/Claude.app").exists()
        }
        ClientKind::ClaudeCode => path.parent().is_some_and(|home| home.join(".claude").exists()),
        ClientKind::Codex => path.parent().is_some_and(Path::exists),
        ClientKind::AntiGravity => {
            path.parent().is_some_and(Path::exists) || path.parent().and_then(Path::parent).is_some_and(Path::exists)
        }
        ClientKind::GrokCli => path.parent().is_some_and(Path::exists),
    }
}

fn inspect_installed(kind: ClientKind, path: &Path, mcp_url: &str, stdio_command: &[String]) -> (bool, bool) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return (false, false);
    };
    match kind {
        ClientKind::ClaudeDesktop => {
            let Ok(Value::Object(root)) = serde_json::from_str::<Value>(&text) else {
                return (false, false);
            };
            let Some(entry) = root
                .get("mcpServers")
                .and_then(Value::as_object)
                .and_then(|servers| servers.get(SERVER_KEY))
                .and_then(Value::as_object)
            else {
                return (false, false);
            };
            let (program, args) = split_stdio(stdio_command);
            let same_program = entry.get("command").and_then(Value::as_str) == Some(program);
            let same_args = entry
                .get("args")
                .and_then(Value::as_array)
                .map(|items| items.iter().filter_map(Value::as_str).collect::<Vec<_>>())
                .is_some_and(|items| items == args);
            (true, same_program && same_args)
        }
        ClientKind::ClaudeCode | ClientKind::AntiGravity => {
            let Ok(Value::Object(root)) = serde_json::from_str::<Value>(&text) else {
                return (false, false);
            };
            let Some(entry) = root
                .get("mcpServers")
                .and_then(Value::as_object)
                .and_then(|servers| servers.get(SERVER_KEY))
                .and_then(Value::as_object)
            else {
                return (false, false);
            };
            let configured_url = entry
                .get("url")
                .or_else(|| entry.get("serverUrl"))
                .and_then(Value::as_str);
            let has_auth = entry
                .get("headers")
                .and_then(Value::as_object)
                .and_then(|headers| headers.get("Authorization"))
                .and_then(Value::as_str)
                .is_some_and(|header| header.starts_with("Bearer "));
            (true, configured_url == Some(mcp_url) && has_auth)
        }
        ClientKind::Codex | ClientKind::GrokCli => {
            let Ok(doc) = text.parse::<DocumentMut>() else {
                return (false, false);
            };
            let Some(entry) = doc
                .get("mcp_servers")
                .and_then(Item::as_table_like)
                .and_then(|servers| servers.get(SERVER_KEY))
                .and_then(Item::as_table_like)
            else {
                return (false, false);
            };
            let configured_url = entry.get("url").and_then(Item::as_str);
            let header_key = if kind == ClientKind::Codex {
                "http_headers"
            } else {
                "headers"
            };
            let has_auth = entry
                .get(header_key)
                .and_then(Item::as_table_like)
                .and_then(|headers| headers.get("Authorization"))
                .and_then(Item::as_str)
                .is_some_and(|header| header.starts_with("Bearer "));
            (true, configured_url == Some(mcp_url) && has_auth)
        }
    }
}

fn split_stdio(stdio_command: &[String]) -> (&str, Vec<&str>) {
    match stdio_command.split_first() {
        Some((program, args)) => (program.as_str(), args.iter().map(String::as_str).collect()),
        None => ("relay-desktop", vec!["mcp-stdio"]),
    }
}

/// Write or update `relay-hub` in the chosen client's config file, preserving all other settings.
pub fn install(
    paths: &ClientPaths,
    kind: ClientKind,
    mcp_url: &str,
    stdio_command: &[String],
    token: Option<&str>,
) -> Result<Value, String> {
    let path = paths.path(kind);
    match kind {
        ClientKind::ClaudeDesktop => {
            let (program, args) = split_stdio(stdio_command);
            update_json_mcp_server(path, Some(json!({ "command": program, "args": args })))?;
        }
        ClientKind::ClaudeCode => {
            let token = token.ok_or_else(|| "Missing authentication token for Claude Code.".to_string())?;
            update_json_mcp_server(
                path,
                Some(json!({
                    "type": "http",
                    "url": mcp_url,
                    "headers": { "Authorization": format!("Bearer {token}") },
                })),
            )?;
        }
        ClientKind::AntiGravity => {
            let token = token.ok_or_else(|| "Missing authentication token for AntiGravity.".to_string())?;
            update_json_mcp_server(
                path,
                Some(json!({
                    "url": mcp_url,
                    "headers": { "Authorization": format!("Bearer {token}") },
                })),
            )?;
        }
        ClientKind::Codex => {
            let token = token.ok_or_else(|| "Missing authentication token for Codex.".to_string())?;
            update_toml_mcp_server(path, mcp_url, "http_headers", Some(token))?;
        }
        ClientKind::GrokCli => {
            let token = token.ok_or_else(|| "Missing authentication token for Grok CLI.".to_string())?;
            update_toml_mcp_server(path, mcp_url, "headers", Some(token))?;
        }
    }
    Ok(status_one(paths, kind, mcp_url, stdio_command))
}

/// Remove `relay-hub` from the chosen client's config file, preserving all other servers and settings.
pub fn uninstall(
    paths: &ClientPaths,
    kind: ClientKind,
    mcp_url: &str,
    stdio_command: &[String],
) -> Result<Value, String> {
    let path = paths.path(kind);
    if path.exists() {
        match kind {
            ClientKind::ClaudeDesktop | ClientKind::ClaudeCode | ClientKind::AntiGravity => {
                update_json_mcp_server(path, None)?;
            }
            ClientKind::Codex => {
                update_toml_mcp_server(path, mcp_url, "http_headers", None)?;
            }
            ClientKind::GrokCli => {
                update_toml_mcp_server(path, mcp_url, "headers", None)?;
            }
        }
    }
    Ok(status_one(paths, kind, mcp_url, stdio_command))
}

fn update_json_mcp_server(path: &Path, entry: Option<Value>) -> Result<(), String> {
    let mut root = if path.exists() {
        let text =
            std::fs::read_to_string(path).map_err(|error| format!("Could not read {}: {error}", path.display()))?;
        if text.trim().is_empty() {
            Map::new()
        } else {
            match serde_json::from_str::<Value>(&text) {
                Ok(Value::Object(map)) => map,
                Ok(_) => {
                    return Err(format!(
                        "{} does not contain a JSON object; leaving it untouched.",
                        path.display()
                    ));
                }
                Err(error) => {
                    return Err(format!(
                        "{} is not valid JSON ({error}); fix it before installing.",
                        path.display()
                    ));
                }
            }
        }
    } else {
        Map::new()
    };

    match entry {
        Some(server_value) => {
            let servers = match root.entry("mcpServers".to_string()) {
                serde_json::map::Entry::Vacant(slot) => slot.insert(Value::Object(Map::new())),
                serde_json::map::Entry::Occupied(slot) => slot.into_mut(),
            };
            let Some(servers) = servers.as_object_mut() else {
                return Err(format!(
                    "\"mcpServers\" in {} is not an object; leaving it untouched.",
                    path.display()
                ));
            };
            servers.insert(SERVER_KEY.to_string(), server_value);
        }
        None => {
            if let Some(servers) = root.get_mut("mcpServers").and_then(Value::as_object_mut) {
                servers.remove(SERVER_KEY);
            }
        }
    }

    let mut out = serde_json::to_string_pretty(&Value::Object(root))
        .map_err(|error| format!("Could not format {}: {error}", path.display()))?;
    out.push('\n');
    write_atomic_private(path, out.as_bytes())
}

fn update_toml_mcp_server(path: &Path, mcp_url: &str, header_key: &str, token: Option<&str>) -> Result<(), String> {
    let mut doc = if path.exists() {
        let text =
            std::fs::read_to_string(path).map_err(|error| format!("Could not read {}: {error}", path.display()))?;
        text.parse::<DocumentMut>().map_err(|error| {
            format!(
                "{} is not valid TOML ({error}); fix it before installing.",
                path.display()
            )
        })?
    } else {
        DocumentMut::new()
    };

    match token {
        Some(token) => {
            if !doc.contains_key("mcp_servers") {
                let mut parent = Table::new();
                parent.set_implicit(true);
                doc["mcp_servers"] = Item::Table(parent);
            }
            let Some(servers) = doc["mcp_servers"].as_table_mut() else {
                return Err(format!(
                    "\"mcp_servers\" in {} is not a TOML table; leaving it untouched.",
                    path.display()
                ));
            };
            let mut server = Table::new();
            server["url"] = value(mcp_url);
            let mut headers = InlineTable::new();
            headers.insert("Authorization", format!("Bearer {token}").into());
            server[header_key] = value(headers);
            servers[SERVER_KEY] = Item::Table(server);
        }
        None => {
            if let Some(servers) = doc.get_mut("mcp_servers").and_then(Item::as_table_mut) {
                servers.remove(SERVER_KEY);
            }
        }
    }

    write_atomic_private(path, doc.to_string().as_bytes())
}

fn write_atomic_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| format!("Could not create {}: {error}", parent.display()))?;
    }
    let name = path.file_name().and_then(|name| name.to_str()).unwrap_or("config");
    let tmp = path.with_file_name(format!(".{name}.relay-hub.tmp.{}", std::process::id()));
    std::fs::write(&tmp, bytes).map_err(|error| format!("Could not write {}: {error}", tmp.display()))?;
    config::set_private_file(&tmp);
    #[cfg(windows)]
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
    std::fs::rename(&tmp, path).map_err(|error| {
        let _ = std::fs::remove_file(&tmp);
        format!("Could not update {}: {error}", path.display())
    })?;
    config::set_private_file(path);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_paths(dir: &Path) -> ClientPaths {
        ClientPaths {
            claude_desktop: dir.join("Claude/claude_desktop_config.json"),
            claude_code: dir.join(".claude.json"),
            codex: dir.join(".codex/config.toml"),
            antigravity: dir.join(".gemini/config/mcp_config.json"),
            grok_cli: dir.join(".grok/config.toml"),
        }
    }

    #[test]
    fn json_clients_install_preserve_existing_and_uninstall() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let paths = test_paths(dir.path());
        let url = "https://hub.tailnet.ts.net:8443/mcp";
        let stdio = vec![
            "/Applications/Relay Hub.app/Contents/MacOS/relay-desktop".into(),
            "mcp-stdio".into(),
        ];

        // Seed existing configs with other servers and top-level fields.
        std::fs::write(
            &paths.claude_code,
            r#"{"numStartups": 42, "mcpServers": {"other": {"type": "http", "url": "https://other.example/mcp"}}}"#,
        )?;
        std::fs::create_dir_all(paths.antigravity.parent().unwrap())?;
        std::fs::write(
            &paths.antigravity,
            r#"{"mcpServers": {"aikido": {"command": "aikido-mcp"}}}"#,
        )?;

        let claude_desktop = install(&paths, ClientKind::ClaudeDesktop, url, &stdio, None)?;
        assert_eq!(claude_desktop["installed"], true);
        assert_eq!(claude_desktop["up_to_date"], true);

        let claude_code = install(&paths, ClientKind::ClaudeCode, url, &stdio, Some("rha_secret_1"))?;
        assert_eq!(claude_code["installed"], true);
        assert_eq!(claude_code["up_to_date"], true);
        let parsed: Value = serde_json::from_str(&std::fs::read_to_string(&paths.claude_code)?)?;
        assert_eq!(parsed["numStartups"], 42);
        assert_eq!(parsed["mcpServers"]["other"]["url"], "https://other.example/mcp");
        assert_eq!(parsed["mcpServers"]["relay-hub"]["type"], "http");
        assert_eq!(parsed["mcpServers"]["relay-hub"]["url"], url);
        assert_eq!(
            parsed["mcpServers"]["relay-hub"]["headers"]["Authorization"],
            "Bearer rha_secret_1"
        );

        let antigravity = install(&paths, ClientKind::AntiGravity, url, &stdio, Some("rha_secret_2"))?;
        assert_eq!(antigravity["installed"], true);
        assert_eq!(antigravity["up_to_date"], true);
        let ag_parsed: Value = serde_json::from_str(&std::fs::read_to_string(&paths.antigravity)?)?;
        assert_eq!(ag_parsed["mcpServers"]["aikido"]["command"], "aikido-mcp");
        assert_eq!(ag_parsed["mcpServers"]["relay-hub"]["url"], url);
        assert_eq!(
            ag_parsed["mcpServers"]["relay-hub"]["headers"]["Authorization"],
            "Bearer rha_secret_2"
        );

        // Uninstall removes only relay-hub.
        let removed = uninstall(&paths, ClientKind::ClaudeCode, url, &stdio)?;
        assert_eq!(removed["installed"], false);
        let parsed: Value = serde_json::from_str(&std::fs::read_to_string(&paths.claude_code)?)?;
        assert_eq!(parsed["numStartups"], 42);
        assert!(parsed["mcpServers"]["other"].is_object());
        assert!(parsed["mcpServers"].get("relay-hub").is_none());
        Ok(())
    }

    #[test]
    fn toml_clients_install_preserve_comments_and_uninstall() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let paths = test_paths(dir.path());
        let url = "https://hub.tailnet.ts.net:8443/mcp";
        let stdio = vec!["relay-desktop".into(), "mcp-stdio".into()];

        std::fs::create_dir_all(paths.codex.parent().unwrap())?;
        std::fs::write(
            &paths.codex,
            "# keep my comment\nmodel = \"o3\"\n\n[mcp_servers.executor]\nurl = \"http://localhost:1234/mcp\"\n",
        )?;

        let codex = install(&paths, ClientKind::Codex, url, &stdio, Some("rha_codex"))?;
        assert_eq!(codex["installed"], true);
        assert_eq!(codex["up_to_date"], true);
        let text = std::fs::read_to_string(&paths.codex)?;
        assert!(text.contains("# keep my comment"));
        assert!(text.contains("http_headers"));
        assert!(text.contains("Bearer rha_codex"));
        assert!(text.contains("[mcp_servers.executor]"));

        let grok = install(&paths, ClientKind::GrokCli, url, &stdio, Some("rha_grok"))?;
        assert_eq!(grok["installed"], true);
        assert_eq!(grok["up_to_date"], true);
        let grok_text = std::fs::read_to_string(&paths.grok_cli)?;
        assert!(grok_text.contains("headers = { Authorization = \"Bearer rha_grok\" }"));

        // Detecting URL change marks up_to_date = false.
        let stale = status_one(&paths, ClientKind::Codex, "https://other.ts.net:8443/mcp", &stdio);
        assert_eq!(stale["installed"], true);
        assert_eq!(stale["up_to_date"], false);

        let removed = uninstall(&paths, ClientKind::Codex, url, &stdio)?;
        assert_eq!(removed["installed"], false);
        let after = std::fs::read_to_string(&paths.codex)?;
        assert!(after.contains("# keep my comment"));
        assert!(after.contains("[mcp_servers.executor]"));
        assert!(!after.contains("relay-hub"));
        Ok(())
    }

    #[test]
    fn corrupt_json_is_refused_without_overwriting() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let paths = test_paths(dir.path());
        std::fs::write(&paths.claude_code, "{not valid json")?;
        let error = install(
            &paths,
            ClientKind::ClaudeCode,
            "https://hub.ts.net:8443/mcp",
            &[],
            Some("rha_x"),
        )
        .unwrap_err();
        assert!(error.contains("not valid JSON"));
        assert_eq!(std::fs::read_to_string(&paths.claude_code)?, "{not valid json");
        Ok(())
    }
}
