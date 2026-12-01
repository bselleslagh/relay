//! What the dashboard asks the desktop app to do: Tailscale, folders, backups, links, the clipboard and restarts.

use std::sync::Arc;

use relay_hub::DesktopBackend;
use serde_json::{Value, json};
use tauri::{AppHandle, Runtime};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_opener::OpenerExt;

use crate::config;
use crate::hub::Desktop;
use crate::tailscale::{self, Report};

pub struct Backend<R: Runtime> {
    app: AppHandle<R>,
    desktop: Arc<Desktop>,
}

impl<R: Runtime> Clone for Backend<R> {
    fn clone(&self) -> Self {
        Backend {
            app: self.app.clone(),
            desktop: self.desktop.clone(),
        }
    }
}

impl<R: Runtime> Backend<R> {
    pub fn new(app: AppHandle<R>, desktop: Arc<Desktop>) -> Backend<R> {
        Backend { app, desktop }
    }

    fn shared(&self) -> Arc<dyn DesktopBackend> {
        Arc::new(self.clone())
    }

    fn public_url(&self) -> String {
        self.desktop.hub_url()
    }
}

impl<R: Runtime> DesktopBackend for Backend<R> {
    fn info(&self) -> Value {
        let config = self.desktop.config();
        let dir = &self.desktop.data_dir;
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "platform": std::env::consts::OS,
            "data_dir": dir.display().to_string(),
            "database": self.desktop.database().display().to_string(),
            "config_file": dir.join(config::CONFIG_FILE).display().to_string(),
            "log_file": dir.join(crate::app::LOG_FILE).display().to_string(),
            "port": config.port,
            "https_port": config.https_port,
            "time_zone": config.time_zone(),
            "system_time_zone": config::system_timezone(),
            "time_zones": relay_hub::time::zone_names(),
            "mcp_stdio": self.desktop.stdio_command(),
            "public_url": self.public_url(),
        })
    }

    fn tailscale(&self) -> Value {
        let config = self.desktop.config();
        Report::read().to_json(config.port, config.https_port, Some(&self.public_url()))
    }

    fn enable_serve(&self, https_port: Option<u16>, replace: bool) -> Value {
        let config = self.desktop.config();
        let port = https_port.unwrap_or(config.https_port);
        let mut result = tailscale::enable_serve(&Report::read(), config.port, port, replace);
        if result["ok"] != json!(true) {
            return result;
        }
        if let Err(message) = self.desktop.update_config(|config| config.https_port = port) {
            tracing::warn!("could not save the HTTPS port: {message}");
        }
        let fresh = Report::read();
        let url = fresh.hub_url(config.port, port);
        let restarting = url.as_deref().is_some_and(|url| url != self.public_url());
        if restarting {
            self.desktop.schedule_restart(self.shared());
        }
        result["url"] = json!(url);
        result["restarting"] = json!(restarting);
        result["report"] = fresh.to_json(config.port, port, url.as_deref());
        result
    }

    fn open_data_folder(&self) -> Result<(), String> {
        self.app
            .opener()
            .open_path(self.desktop.data_dir.display().to_string(), None::<&str>)
            .map_err(|error| format!("Could not open the folder: {error}"))
    }

    fn backup_database(&self) -> Result<String, String> {
        let folder = self.desktop.data_dir.join("backups");
        config::ensure_private_dir(&folder)?;
        let stamp = jiff::Zoned::now().strftime("%Y-%m-%d-%H%M%S").to_string();
        let path = folder.join(format!("relay-hub-{stamp}.sqlite3"));
        let store = relay_hub::Store::open(self.desktop.database()).map_err(|error| error.to_string())?;
        store
            .backup_to(&path)
            .map_err(|error| format!("The backup failed: {error}"))?;
        config::set_private_file(&path);
        Ok(path.display().to_string())
    }

    fn set_timezone(&self, time_zone: &str) -> Result<(), String> {
        self.desktop
            .update_config(|config| config.timezone = Some(time_zone.to_string()))?;
        self.desktop.schedule_restart(self.shared());
        Ok(())
    }

    fn open_url(&self, url: &str) -> Result<(), String> {
        self.app
            .opener()
            .open_url(url, None::<&str>)
            .map_err(|error| format!("Could not open the link: {error}"))
    }

    fn copy_text(&self, text: &str) -> Result<(), String> {
        self.app
            .clipboard()
            .write_text(text.to_string())
            .map_err(|error| format!("Could not copy: {error}"))
    }

    fn restart(&self) -> Result<(), String> {
        self.desktop.schedule_restart(self.shared());
        Ok(())
    }
}
