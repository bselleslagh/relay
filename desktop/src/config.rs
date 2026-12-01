//! Where the desktop app keeps its data, and its settings file (`config.json`).
//!
//! Everything lives in the operating system's app data folder: the database (`relay-hub.sqlite3`), `config.json`
//! and the log. `config.json` is created on first launch with a random MCP token, the first free port from 8787 and
//! the computer's time zone.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The app's identifier; its data folder is named after it, as Tauri names it.
pub const IDENTIFIER: &str = "io.github.bselleslagh.relayhub";
pub const DATABASE_FILE: &str = "relay-hub.sqlite3";
pub const CONFIG_FILE: &str = "config.json";
pub const DEFAULT_PORT: u16 = 8787;
pub const DEFAULT_HTTPS_PORT: u16 = 8443;

/// The data folder: `RELAY_DESKTOP_DATA_DIR` when set, otherwise the operating system's app data folder
/// (`~/.local/share/<id>` or `$XDG_DATA_HOME/<id>` on Linux, `~/Library/Application Support/<id>` on macOS,
/// `%APPDATA%\<id>` on Windows).
pub fn data_dir() -> Result<PathBuf, String> {
    if let Some(dir) = std::env::var_os("RELAY_DESKTOP_DATA_DIR").filter(|dir| !dir.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    dirs::data_dir()
        .map(|dir| dir.join(IDENTIFIER))
        .ok_or_else(|| "This computer has no folder for app data.".to_string())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopConfig {
    /// Bearer token for MCP clients without OAuth (the same role as `RELAY_HUB_MCP_TOKEN`).
    pub mcp_token: String,
    /// The local port the hub listens on, on 127.0.0.1 only.
    #[serde(default = "default_port")]
    pub port: u16,
    /// IANA time zone for "today" and daily totals.
    #[serde(default)]
    pub timezone: Option<String>,
    /// The tailnet HTTPS port Tailscale Serve exposes the hub on.
    #[serde(default = "default_https_port")]
    pub https_port: u16,
    /// A fixed public address instead of the one detected from Tailscale Serve (advanced).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_url: Option<String>,
    /// Keep Relay Hub running in the menu bar / tray when its window is closed.
    #[serde(default = "default_run_in_background")]
    pub run_in_background: bool,
}

fn default_port() -> u16 {
    DEFAULT_PORT
}

fn default_https_port() -> u16 {
    DEFAULT_HTTPS_PORT
}

fn default_run_in_background() -> bool {
    true
}

/// Create `dir` (if needed) and restrict it to the current user (`0700` on Unix).
pub fn ensure_private_dir(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|error| format!("Could not create {}: {error}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|error| format!("Could not protect {}: {error}", dir.display()))?;
    }
    Ok(())
}

/// Restrict an existing file to the current user (`0600` on Unix).
pub fn set_private_file(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if path.is_file() {
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Tighten permissions on the desktop data folder, SQLite files, logs and backups on Unix.
pub fn harden_data_dir(dir: &Path) {
    let _ = ensure_private_dir(dir);
    for name in [
        CONFIG_FILE,
        DATABASE_FILE,
        "relay-hub.sqlite3-wal",
        "relay-hub.sqlite3-shm",
        "relay-hub.log",
    ] {
        set_private_file(&dir.join(name));
    }
    let backups = dir.join("backups");
    if backups.is_dir() {
        let _ = ensure_private_dir(&backups);
        if let Ok(entries) = std::fs::read_dir(&backups) {
            for entry in entries.flatten() {
                set_private_file(&entry.path());
            }
        }
    }
}

impl DesktopConfig {
    /// A new configuration: a random token, the first free port from 8787 and this computer's time zone.
    pub fn generate() -> Result<DesktopConfig, String> {
        Ok(DesktopConfig {
            mcp_token: relay_hub::secrets::token_hex32().map_err(|error| error.to_string())?,
            port: first_free_port(DEFAULT_PORT),
            timezone: Some(system_timezone()),
            https_port: DEFAULT_HTTPS_PORT,
            public_url: None,
            run_in_background: true,
        })
    }

    /// Read `config.json`, creating it (and the folder) on first launch. Returns whether it was created.
    pub fn load_or_create(dir: &Path) -> Result<(DesktopConfig, bool), String> {
        let path = dir.join(CONFIG_FILE);
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let mut config: DesktopConfig =
                    serde_json::from_str(&text).map_err(|error| format!("{} is not valid: {error}", path.display()))?;
                if config.mcp_token.chars().count() < relay_hub::config::MIN_TOKEN_LENGTH {
                    config.mcp_token = relay_hub::secrets::token_hex32().map_err(|error| error.to_string())?;
                    config.save(dir)?;
                }
                Ok((config, false))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let config = DesktopConfig::generate()?;
                config.save(dir)?;
                Ok((config, true))
            }
            Err(error) => Err(format!("Could not read {}: {error}", path.display())),
        }
    }

    /// Write `config.json` atomically. It holds the MCP token, so only the user may read it.
    pub fn save(&self, dir: &Path) -> Result<(), String> {
        ensure_private_dir(dir)?;
        let path = dir.join(CONFIG_FILE);
        let temporary = dir.join(format!("{CONFIG_FILE}.tmp"));
        let mut text = serde_json::to_string_pretty(self).map_err(|error| error.to_string())?;
        text.push('\n');
        let write = || -> std::io::Result<()> {
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&temporary)?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            std::fs::rename(&temporary, &path)
        };
        write().map_err(|error| format!("Could not save {}: {error}", path.display()))?;
        set_private_file(&path);
        Ok(())
    }

    /// The configured time zone if it exists, otherwise this computer's.
    pub fn time_zone(&self) -> String {
        self.timezone
            .clone()
            .filter(|zone| relay_hub::time::zone(zone).is_some())
            .unwrap_or_else(system_timezone)
    }
}

pub fn database(dir: &Path) -> PathBuf {
    dir.join(DATABASE_FILE)
}

/// The computer's IANA time zone, or UTC when it cannot be determined or is unknown to the bundled database.
pub fn system_timezone() -> String {
    iana_time_zone::get_timezone()
        .ok()
        .filter(|zone| relay_hub::time::zone(zone).is_some())
        .unwrap_or_else(|| "UTC".into())
}

/// The first port from `start` that is free on 127.0.0.1, trying a dozen.
pub fn first_free_port(start: u16) -> u16 {
    (start..start.saturating_add(12))
        .find(|port| std::net::TcpListener::bind(("127.0.0.1", *port)).is_ok())
        .unwrap_or(start)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_launch_creates_a_private_config() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
        let folder = dir.path().join("nested");
        let (config, created) = DesktopConfig::load_or_create(&folder)?;
        assert!(created);
        assert_eq!(config.mcp_token.len(), 64);
        assert!(config.mcp_token.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert!(config.timezone.as_deref().and_then(relay_hub::time::zone).is_some());
        assert_eq!(config.https_port, DEFAULT_HTTPS_PORT);
        let (again, created) = DesktopConfig::load_or_create(&folder)?;
        assert!(!created);
        assert_eq!(again, config);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = std::fs::metadata(&folder)
                .map_err(|error| error.to_string())?
                .permissions()
                .mode();
            assert_eq!(dir_mode & 0o777, 0o700);
            let mode = std::fs::metadata(folder.join(CONFIG_FILE))
                .map_err(|error| error.to_string())?
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
            // Existing permissive DB and backups are tightened by harden_data_dir.
            let db = folder.join(DATABASE_FILE);
            let backups = folder.join("backups");
            std::fs::create_dir_all(&backups).map_err(|error| error.to_string())?;
            let backup = backups.join("old.sqlite3");
            std::fs::write(&db, b"x").map_err(|error| error.to_string())?;
            std::fs::write(&backup, b"x").map_err(|error| error.to_string())?;
            std::fs::set_permissions(&db, std::fs::Permissions::from_mode(0o644)).map_err(|error| error.to_string())?;
            std::fs::set_permissions(&backup, std::fs::Permissions::from_mode(0o644))
                .map_err(|error| error.to_string())?;
            harden_data_dir(&folder);
            assert_eq!(
                std::fs::metadata(&db)
                    .map_err(|error| error.to_string())?
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
            assert_eq!(
                std::fs::metadata(&backup)
                    .map_err(|error| error.to_string())?
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
            assert_eq!(
                std::fs::metadata(&backups)
                    .map_err(|error| error.to_string())?
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
        }
        Ok(())
    }

    #[test]
    fn old_or_partial_configs_get_defaults() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
        std::fs::write(
            dir.path().join(CONFIG_FILE),
            r#"{"mcp_token": "short", "timezone": "Mars/Base"}"#,
        )
        .map_err(|error| error.to_string())?;
        let (config, created) = DesktopConfig::load_or_create(dir.path())?;
        assert!(!created);
        assert_eq!(config.mcp_token.len(), 64, "a weak token is replaced");
        assert_eq!(config.port, DEFAULT_PORT);
        assert_eq!(
            config.time_zone(),
            system_timezone(),
            "an unknown zone falls back to the computer's"
        );
        std::fs::write(dir.path().join(CONFIG_FILE), "not json").map_err(|error| error.to_string())?;
        assert!(DesktopConfig::load_or_create(dir.path()).is_err());
        Ok(())
    }

    #[test]
    fn busy_ports_are_skipped() -> Result<(), String> {
        let taken = std::net::TcpListener::bind("127.0.0.1:0").map_err(|error| error.to_string())?;
        let port = taken.local_addr().map_err(|error| error.to_string())?.port();
        assert_ne!(first_free_port(port), port);
        Ok(())
    }
}
