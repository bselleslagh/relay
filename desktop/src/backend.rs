//! What the dashboard asks the desktop app to do: Tailscale, folders, backups, links, the clipboard and restarts.

use std::sync::Arc;

use relay_hub::DesktopBackend;
use serde_json::{Value, json};
use tauri::{AppHandle, Manager, Runtime};
use tauri_plugin_autostart::ManagerExt as AutostartExt;
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_opener::OpenerExt;
use tauri_plugin_updater::UpdaterExt;

use crate::clients::{self, ClientKind, ClientPaths};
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
            "run_in_background": config.run_in_background,
            "launch_at_login": self.app.autolaunch().is_enabled().unwrap_or(false),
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

    fn stop_server(&self) -> Result<(), String> {
        self.desktop.stop_serving();
        Ok(())
    }

    fn start_server(&self) -> Result<(), String> {
        self.desktop.start_serving();
        Ok(())
    }

    fn set_run_in_background(&self, enabled: bool) -> Result<(), String> {
        self.desktop.update_config(|config| config.run_in_background = enabled)
    }

    fn set_launch_at_login(&self, enabled: bool) -> Result<(), String> {
        let manager = self.app.autolaunch();
        let result = if enabled { manager.enable() } else { manager.disable() };
        result.map_err(|error| format!("Could not update launch at login: {error}"))
    }

    fn check_update(&self) -> Result<Value, String> {
        let updater = self
            .app
            .updater()
            .map_err(|error| format!("Could not initialize updates: {error}"))?;
        let update = tauri::async_runtime::block_on(updater.check())
            .map_err(|error| format!("Could not check for updates: {error}"))?;
        match update {
            Some(update) => Ok(json!({
                "available": true,
                "current_version": update.current_version,
                "version": update.version,
                "notes": update.body,
                "date": update.date.map(|date| date.to_string()),
            })),
            None => Ok(json!({
                "available": false,
                "current_version": env!("CARGO_PKG_VERSION"),
            })),
        }
    }

    fn install_update(&self) -> Result<(), String> {
        let updater = self
            .app
            .updater()
            .map_err(|error| format!("Could not initialize updates: {error}"))?;
        let update = tauri::async_runtime::block_on(updater.check())
            .map_err(|error| format!("Could not check for updates: {error}"))?;
        let Some(update) = update else {
            return Err("Relay Hub is already up to date.".into());
        };
        tauri::async_runtime::block_on(update.download_and_install(|_, _| {}, || {}))
            .map_err(|error| format!("Could not install update: {error}"))?;
        let app = self.app.clone();
        let desktop = self.desktop.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            desktop.stop().await;
            app.restart();
        });
        Ok(())
    }

    fn quit_app(&self) -> Result<(), String> {
        let app = self.app.clone();
        let desktop = self.desktop.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
            desktop.stop().await;
            app.exit(0);
        });
        Ok(())
    }

    fn minimize_window(&self) -> Result<(), String> {
        if let Some(window) = self.app.get_webview_window(crate::app::WINDOW) {
            window
                .minimize()
                .map_err(|error| format!("Could not minimize the window: {error}"))?;
        }
        Ok(())
    }

    fn close_window(&self) -> Result<(), String> {
        if self.desktop.run_in_background() {
            if let Some(window) = self.app.get_webview_window(crate::app::WINDOW) {
                window
                    .hide()
                    .map_err(|error| format!("Could not hide the window: {error}"))?;
            }
            Ok(())
        } else {
            self.quit_app()
        }
    }

    fn start_dragging(&self) -> Result<(), String> {
        if let Some(window) = self.app.get_webview_window(crate::app::WINDOW) {
            window
                .start_dragging()
                .map_err(|error| format!("Could not move the window: {error}"))?;
        }
        Ok(())
    }

    fn open_page(&self, page: &str) -> Result<(), String> {
        let app = self.app.clone();
        let target = page.to_string();
        self.app
            .run_on_main_thread(move || {
                crate::app::show_dashboard(&app, Some(&target));
            })
            .map_err(|error| format!("Could not open the Relay Hub window: {error}"))
    }

    fn mcp_clients(&self) -> Result<Value, String> {
        let paths = ClientPaths::discover()?;
        let mcp_url = format!("{}/mcp", self.public_url());
        let stdio = self.desktop.stdio_command();
        Ok(clients::status_all(&paths, &mcp_url, &stdio))
    }

    fn install_mcp_client(&self, client_id: &str, token: Option<&str>) -> Result<Value, String> {
        let kind = ClientKind::parse(client_id).ok_or_else(|| format!("Unknown MCP client: {client_id}"))?;
        let paths = ClientPaths::discover()?;
        let mcp_url = format!("{}/mcp", self.public_url());
        let stdio = self.desktop.stdio_command();
        clients::install(&paths, kind, &mcp_url, &stdio, token)
    }

    fn uninstall_mcp_client(&self, client_id: &str) -> Result<Value, String> {
        let kind = ClientKind::parse(client_id).ok_or_else(|| format!("Unknown MCP client: {client_id}"))?;
        let paths = ClientPaths::discover()?;
        let mcp_url = format!("{}/mcp", self.public_url());
        let stdio = self.desktop.stdio_command();
        clients::uninstall(&paths, kind, &mcp_url, &stdio)
    }
}
