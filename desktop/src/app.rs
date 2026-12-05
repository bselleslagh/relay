//! The desktop app: a menu bar / tray icon, the dashboard window, and the hub running inside the app.
//!
//! Closing the window keeps the hub running in the background; the tray brings the window back. Links that leave
//! the dashboard (AI app install links, OAuth sign-ins returning to an agent, the Tailscale download page) open in
//! the operating system, never inside the window.

use std::sync::Arc;
use std::time::Duration;

use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::webview::Color;
use tauri::{AppHandle, Manager, RunEvent, Runtime, Url, WebviewUrl, WebviewWindowBuilder, WindowEvent, Wry};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_opener::OpenerExt;

use crate::backend::Backend;
use crate::config::{self, DesktopConfig};
use crate::hub::{Desktop, State};
use crate::tailscale::Report;
use crate::updates::{self, Offer, Updates};

pub const LOG_FILE: &str = "relay-hub.log";
pub(crate) const WINDOW: &str = "main";
const SETUP_PAGE: &str = "#/hub/setup";
/// The dashboard's smoky ink, so the window never flashes white while it loads.
const INK: Color = Color(6, 19, 22, 255);

/// Log to stderr and to the data folder, so problems can be diagnosed without a terminal.
fn init_logging(data_dir: &std::path::Path) {
    use tracing_subscriber::fmt::writer::MakeWriterExt;
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,relay_hub::http=warn"));
    let _ = config::ensure_private_dir(data_dir);
    let path = data_dir.join(LOG_FILE);
    // Start over once the log grows past a few megabytes.
    if std::fs::metadata(&path).is_ok_and(|metadata| metadata.len() > 5 * 1024 * 1024) {
        let _ = std::fs::remove_file(&path);
    }
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(&path);
    config::set_private_file(&path);
    let builder = tracing_subscriber::fmt().with_env_filter(filter).with_ansi(false);
    let _ = match file {
        Ok(file) => builder
            .with_writer(std::io::stderr.and(std::sync::Mutex::new(file)))
            .try_init(),
        Err(_) => builder.with_writer(std::io::stderr).try_init(),
    };
}

/// Run the desktop app until the user quits it.
pub fn run() -> std::process::ExitCode {
    let data_dir = match config::data_dir() {
        Ok(dir) => dir,
        Err(message) => {
            eprintln!("Relay Hub: {message}");
            return std::process::ExitCode::FAILURE;
        }
    };
    init_logging(&data_dir);
    let built = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_dashboard(app, None)
        }))
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .setup(move |app| {
            setup(app.handle(), data_dir.clone())?;
            Ok(())
        })
        .build(tauri::generate_context!());
    let app = match built {
        Ok(app) => app,
        Err(error) => {
            tracing::error!("Relay Hub could not start: {error}");
            eprintln!("Relay Hub could not start: {error}");
            return std::process::ExitCode::FAILURE;
        }
    };
    app.run(|app, event| match event {
        // Closing the window only hides it when background mode is on and the hub is running.
        RunEvent::ExitRequested { api, code: None, .. }
            if app
                .try_state::<Arc<Desktop>>()
                .is_some_and(|desktop| desktop.run_in_background()) =>
        {
            api.prevent_exit()
        }
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => show_dashboard(app, None),
        RunEvent::Exit => {
            if let Some(desktop) = app.try_state::<Arc<Desktop>>() {
                tauri::async_runtime::block_on(desktop.stop());
            }
        }
        _ => {}
    });
    std::process::ExitCode::SUCCESS
}

fn setup(app: &AppHandle, data_dir: std::path::PathBuf) -> Result<(), Box<dyn std::error::Error>> {
    let (config, created) = match DesktopConfig::load_or_create(&data_dir) {
        Ok(loaded) => loaded,
        Err(message) => {
            open_problem(app, &message)?;
            return Ok(());
        }
    };
    if created {
        tracing::info!("Created {}", data_dir.join(config::CONFIG_FILE).display());
    }
    let desktop = Desktop::new(data_dir, config)?;
    app.manage(desktop.clone());
    let updates = Updates::new();
    app.manage(updates.clone());
    build_tray(app, &desktop, &updates)?;
    let backend = Arc::new(Backend::new(app.clone(), desktop.clone()));
    match tauri::async_runtime::block_on(desktop.start(backend.clone())) {
        Ok(()) => {
            // First run, or nothing paired yet: open on the guided setup.
            let paired = relay_hub::Store::open(desktop.database())
                .and_then(|store| store.list_devices(false))
                .map(|devices| !devices.is_empty())
                .unwrap_or(false);
            show_dashboard(app, (!paired).then_some(SETUP_PAGE));
        }
        Err(message) => open_problem(app, &message)?,
    }
    watch_tailscale(desktop.clone(), backend);
    updates::watch(app.clone(), updates);
    // Logging out, or a service manager stopping the app: stop the hub cleanly, as Quit does.
    let quitting = app.clone();
    tauri::async_runtime::spawn(async move {
        relay_hub::cli::shutdown_signal().await;
        desktop.stop().await;
        quitting.exit(0);
    });
    Ok(())
}

/// Every minute, follow Tailscale Serve: when the hub's public address changes, restart with the new one.
fn watch_tailscale(desktop: Arc<Desktop>, backend: Arc<Backend<Wry>>) {
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            let State::Running { public_url } = desktop.state() else {
                continue;
            };
            let report = tauri::async_runtime::spawn_blocking(Report::read)
                .await
                .unwrap_or_default();
            // Do not restart to a fallback address when Tailscale or Serve status transiently failed.
            if report.has_error() {
                continue;
            }
            let wanted = desktop.resolve_public_url(&report);
            if wanted != public_url {
                tracing::info!("The hub's address changed to {wanted}; restarting");
                if let Err(message) = desktop.restart(backend.clone()).await {
                    tracing::error!("Relay Hub could not restart: {message}");
                }
            }
        }
    });
}

/// The tray's update item: check, install the version found, or show that it is installing.
fn show_offer<R: Runtime>(item: &MenuItem<R>, offer: &Offer) {
    let (text, enabled) = match offer {
        Offer::Nothing => ("Check for Updates…".to_string(), true),
        Offer::Ready(version) => (format!("Install Update v{version}"), true),
        Offer::Installing(version) => (format!("Installing v{version}…"), false),
    };
    let _ = item.set_text(text);
    let _ = item.set_enabled(enabled);
}

/// The tray's update item was clicked: install what is waiting, or check now and say what was found.
fn update_clicked(app: &AppHandle, item: MenuItem<Wry>) {
    let (Some(desktop), Some(updates)) = (app.try_state::<Arc<Desktop>>(), app.try_state::<Arc<Updates>>()) else {
        return;
    };
    let (desktop, updates, app) = (desktop.inner().clone(), updates.inner().clone(), app.clone());
    tauri::async_runtime::spawn(async move {
        let answer = match updates.offer() {
            Offer::Ready(_) => {
                let backend = Arc::new(Backend::new(app.clone(), desktop.clone()));
                match updates.install(&app, desktop, backend) {
                    // The app restarts into the update; the task ends only when it could not.
                    Ok(installing) => installing.await.ok().flatten().map(|_| "Could Not Install Update"),
                    Err(message) => {
                        tracing::warn!("{message}");
                        None
                    }
                }
            }
            Offer::Nothing => {
                let _ = item.set_text("Checking for Updates…");
                let _ = item.set_enabled(false);
                match updates.check(&app).await {
                    Ok(Some(_)) => None,
                    Ok(None) => Some("Relay Hub Is Up to Date"),
                    Err(message) => {
                        tracing::warn!("{message}");
                        Some("Could Not Check for Updates")
                    }
                }
            }
            Offer::Installing(_) => None,
        };
        // Say what happened for a moment, then offer again.
        if let Some(answer) = answer {
            let _ = item.set_text(answer);
            let _ = item.set_enabled(false);
            tokio::time::sleep(Duration::from_secs(5)).await;
            show_offer(&item, &updates.offer());
        }
    });
}

fn build_tray(app: &AppHandle, desktop: &Arc<Desktop>, updates: &Arc<Updates>) -> tauri::Result<()> {
    let status = MenuItem::with_id(app, "status", desktop.state().label(), false, None::<&str>)?;
    let open = MenuItem::with_id(app, "open", "Open Dashboard", true, None::<&str>)?;
    let pair = MenuItem::with_id(app, "pair", "Pair iPhone…", true, None::<&str>)?;
    let copy = MenuItem::with_id(app, "copy", "Copy Hub URL", true, None::<&str>)?;
    let toggle = MenuItem::with_id(
        app,
        "toggle",
        if desktop.state().is_running() {
            "Stop Server"
        } else {
            "Start Server"
        },
        true,
        None::<&str>,
    )?;
    let update = MenuItem::with_id(app, "update", "Check for Updates…", true, None::<&str>)?;
    show_offer(&update, &updates.offer());
    let quit = MenuItem::with_id(app, "quit", "Quit Relay Hub", true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[
            &status,
            &PredefinedMenuItem::separator(app)?,
            &open,
            &pair,
            &copy,
            &PredefinedMenuItem::separator(app)?,
            &toggle,
            &update,
            &quit,
        ],
    )?;
    let label = status.clone();
    let toggle_label = toggle.clone();
    desktop.on_state(move |state| {
        let _ = label.set_text(state.label());
        let _ = toggle_label.set_text(if state.is_running() {
            "Stop Server"
        } else {
            "Start Server"
        });
    });
    let offered = update.clone();
    updates.on_change(move |offer| show_offer(&offered, offer));
    TrayIconBuilder::with_id("relay-hub")
        .icon(Image::from_bytes(include_bytes!("../icons/tray.png"))?)
        .tooltip("Relay Hub")
        .menu(&menu)
        // Windows convention: click opens the app, right-click shows the menu.
        .show_menu_on_left_click(!cfg!(windows))
        .on_menu_event(move |app, event| match event.id().as_ref() {
            "open" => show_dashboard(app, None),
            "update" => update_clicked(app, update.clone()),
            "pair" => show_dashboard(app, Some(SETUP_PAGE)),
            "copy" => {
                if let Some(desktop) = app.try_state::<Arc<Desktop>>() {
                    let _ = app.clipboard().write_text(desktop.hub_url());
                }
            }
            "toggle" => {
                if let Some(desktop) = app.try_state::<Arc<Desktop>>() {
                    if desktop.state().is_running() {
                        desktop.stop_serving();
                    } else {
                        desktop.start_serving();
                    }
                }
            }
            "quit" => {
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    if let Some(desktop) = app.try_state::<Arc<Desktop>>() {
                        desktop.stop().await;
                    }
                    app.exit(0);
                });
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
                && cfg!(windows)
            {
                show_dashboard(tray.app_handle(), None);
            }
        })
        .build(app)?;
    Ok(())
}

/// Whether a navigation stays inside the dashboard: the hub on this computer, or the app's own pages.
fn inside(url: &Url, port: u16) -> bool {
    let local = url.scheme() == "http"
        && matches!(url.host_str(), Some("127.0.0.1") | Some("localhost"))
        && url.port() == Some(port);
    local || url.scheme() == "tauri" || url.host_str() == Some("tauri.localhost") || url.as_str() == "about:blank"
}

/// On macOS, keep the rounded frame, shadow and resize handles of an overlay title bar while hiding the native
/// traffic lights and titlebar separator so the dashboard can draw its own glass header cleanly.
#[cfg(target_os = "macos")]
fn hide_native_titlebar_buttons<R: Runtime>(window: &tauri::WebviewWindow<R>) {
    let target = window.clone();
    let _ = window.run_on_main_thread(move || {
        use objc2_app_kit::{NSTitlebarSeparatorStyle, NSWindow, NSWindowButton};
        if let Ok(ns_window) = target.ns_window() {
            // SAFETY: Tauri hands back a valid NSWindow pointer for this window on the main thread.
            let ns_window = unsafe { &*(ns_window as *const NSWindow) };
            ns_window.setTitlebarSeparatorStyle(NSTitlebarSeparatorStyle::None);
            for button in [
                NSWindowButton::CloseButton,
                NSWindowButton::MiniaturizeButton,
                NSWindowButton::ZoomButton,
            ] {
                if let Some(view) = ns_window.standardWindowButton(button) {
                    view.setHidden(true);
                }
            }
        }
    });
}

#[cfg(target_os = "macos")]
fn activate_macos_app() {
    use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication};
    #[allow(deprecated)]
    let _ = NSRunningApplication::currentApplication()
        .activateWithOptions(NSApplicationActivationOptions::ActivateIgnoringOtherApps);
}

/// Show the dashboard, creating its window if needed, optionally on a page such as the setup.
pub fn show_dashboard<R: Runtime>(app: &AppHandle<R>, page: Option<&str>) {
    let Some(desktop) = app.try_state::<Arc<Desktop>>() else {
        return;
    };
    if let State::Failed(message) = desktop.state() {
        let _ = open_problem(app, &message);
        return;
    }
    if let Some(window) = app.get_webview_window(WINDOW) {
        if let Some(page) = page
            && let Ok(url) = Url::parse(&desktop.bootstrap_url(Some(page)))
        {
            let _ = window.navigate(url);
        }
        #[cfg(target_os = "macos")]
        hide_native_titlebar_buttons(&window);
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
        #[cfg(target_os = "macos")]
        activate_macos_app();
        return;
    }
    let Ok(url) = Url::parse(&desktop.bootstrap_url(page)) else {
        return;
    };
    let port = desktop.port();
    let opener = app.clone();
    let builder = WebviewWindowBuilder::new(app, WINDOW, WebviewUrl::External(url))
        .title("Relay Hub")
        .inner_size(1100.0, 760.0)
        .resizable(false)
        .maximizable(false)
        .background_color(INK)
        .center()
        .on_navigation(move |url| {
            if inside(url, port) {
                return true;
            }
            if let Err(error) = opener.opener().open_url(url.as_str(), None::<&str>) {
                tracing::warn!("could not open a link outside Relay Hub: {error}");
            }
            false
        });
    #[cfg(target_os = "macos")]
    let builder = builder
        .title_bar_style(tauri::TitleBarStyle::Overlay)
        .hidden_title(true);
    #[cfg(not(target_os = "macos"))]
    let builder = builder.decorations(false);
    let built = builder.build();
    match built {
        Ok(window) => {
            #[cfg(target_os = "macos")]
            hide_native_titlebar_buttons(&window);
            #[cfg(target_os = "macos")]
            activate_macos_app();
            let hidden = window.clone();
            let app_handle = app.clone();
            let desktop_ref = desktop.inner().clone();
            window.on_window_event(move |event| {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    if desktop_ref.run_in_background() {
                        let _ = hidden.hide();
                    } else {
                        let app = app_handle.clone();
                        let desktop = desktop_ref.clone();
                        tauri::async_runtime::spawn(async move {
                            desktop.stop().await;
                            app.exit(0);
                        });
                    }
                }
            });
        }
        Err(error) => tracing::error!("could not open the dashboard: {error}"),
    }
}

/// The app's own page explaining why the hub could not start.
fn open_problem<R: Runtime>(app: &AppHandle<R>, message: &str) -> tauri::Result<()> {
    let page = format!("index.html#{}", relay_hub::http::quote(message));
    if let Some(window) = app.get_webview_window(WINDOW) {
        window.close()?;
    }
    WebviewWindowBuilder::new(app, WINDOW, WebviewUrl::App(page.into()))
        .title("Relay Hub")
        .inner_size(640.0, 520.0)
        .background_color(INK)
        .center()
        .build()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_local_hub_stays_inside_the_window() -> Result<(), Box<dyn std::error::Error>> {
        assert!(inside(&Url::parse("http://127.0.0.1:8787/#/hub")?, 8787));
        assert!(inside(
            &Url::parse("http://localhost:8787/desktop/bootstrap?token=x")?,
            8787
        ));
        assert!(inside(&Url::parse("tauri://localhost/index.html")?, 8787));
        assert!(!inside(&Url::parse("http://127.0.0.1:43123/callback?code=x")?, 8787));
        assert!(!inside(&Url::parse("https://hub.tailnet.ts.net:8443/")?, 8787));
        assert!(!inside(&Url::parse("claude-cli://open?q=x")?, 8787));
        assert!(!inside(&Url::parse("https://tailscale.com/download")?, 8787));
        Ok(())
    }
}
