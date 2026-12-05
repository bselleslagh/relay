//! Desktop updates from GitHub Releases: check shortly after launch and every few hours, remember what is waiting,
//! and install it with one click from the dashboard or the tray.
//!
//! Installing downloads and verifies the signed update while the hub keeps serving. On Windows the installer replaces
//! the running app and ends this process, so the hub stops first. On macOS and Linux the new version is installed in
//! place, then the hub stops and the app restarts into it.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use relay_hub::DesktopBackend;
use serde_json::{Value, json};
use tauri::{AppHandle, Runtime};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::hub::Desktop;

/// The first check waits until the hub is up and the network has had a moment after logging in.
const FIRST_CHECK: Duration = Duration::from_secs(30);
/// Then check again this often while the app runs.
const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// What the tray offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Offer {
    /// No newer version is known.
    Nothing,
    /// This version is ready to install.
    Ready(String),
    /// This version is downloading and installing.
    Installing(String),
}

#[derive(Default)]
struct Status {
    update: Option<Update>,
    installing: bool,
    checked_at: Option<String>,
    error: Option<String>,
}

type Listener = Arc<dyn Fn(&Offer) + Send + Sync>;

/// The newest release the app knows about, shared by the dashboard, the tray and the background check.
#[derive(Default)]
pub struct Updates {
    status: Mutex<Status>,
    listeners: Mutex<Vec<Listener>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Updates {
    pub fn new() -> Arc<Updates> {
        Arc::default()
    }

    pub fn offer(&self) -> Offer {
        let status = lock(&self.status);
        match &status.update {
            Some(update) if status.installing => Offer::Installing(update.version.clone()),
            Some(update) => Offer::Ready(update.version.clone()),
            None => Offer::Nothing,
        }
    }

    /// Call `listener` whenever an update is found, starts installing or fails to install.
    pub fn on_change(&self, listener: impl Fn(&Offer) + Send + Sync + 'static) {
        lock(&self.listeners).push(Arc::new(listener));
    }

    fn notify(&self) {
        let offer = self.offer();
        // Call them unlocked: the tray's listener waits for the main thread, which may be notifying too.
        let listeners = lock(&self.listeners).clone();
        for listener in listeners {
            listener(&offer);
        }
    }

    /// What the dashboard shows: the running version, the waiting one and whether it is installing.
    pub fn to_json(&self) -> Value {
        let status = lock(&self.status);
        let update = status.update.as_ref();
        json!({
            "current_version": env!("CARGO_PKG_VERSION"),
            "available": update.is_some(),
            "version": update.map(|update| update.version.clone()),
            "notes": update.and_then(|update| update.body.clone()),
            "date": update.and_then(|update| update.date).map(|date| date.to_string()),
            "installing": status.installing,
            "checked_at": status.checked_at,
            "error": status.error,
        })
    }

    /// Ask GitHub now. Returns the newer version, if any. A failed check keeps what an earlier check found.
    pub async fn check<R: Runtime>(&self, app: &AppHandle<R>) -> Result<Option<String>, String> {
        let found = latest(app).await;
        let checked_at = Some(relay_hub::time::iso_utc(jiff::Timestamp::now()));
        {
            let mut status = lock(&self.status);
            status.checked_at = checked_at;
            match &found {
                // Keep the update that is installing, even if GitHub answers differently meanwhile.
                Ok(update) if !status.installing => {
                    status.update = update.clone();
                    status.error = None;
                }
                Ok(_) => status.error = None,
                Err(message) => status.error = Some(message.clone()),
            }
        }
        self.notify();
        found.map(|update| update.map(|update| update.version))
    }

    /// Start installing the waiting update in the background. The app restarts into it; if it cannot, the returned
    /// task ends with what went wrong.
    pub fn install<R: Runtime>(
        self: &Arc<Self>,
        app: &AppHandle<R>,
        desktop: Arc<Desktop>,
        backend: Arc<dyn DesktopBackend>,
    ) -> Result<tauri::async_runtime::JoinHandle<Option<String>>, String> {
        let update = {
            let mut status = lock(&self.status);
            if status.installing {
                return Err("Relay Hub is already installing an update.".into());
            }
            let Some(update) = status.update.clone() else {
                return Err("No update is ready to install. Check for updates first.".into());
            };
            status.installing = true;
            status.error = None;
            update
        };
        self.notify();
        let updates = self.clone();
        let app = app.clone();
        Ok(tauri::async_runtime::spawn(async move {
            // Ask again, so a release published or signed again since the last check is the one installed.
            let update = match latest(&app).await {
                Ok(Some(fresh)) => {
                    lock(&updates.status).update = Some(fresh.clone());
                    updates.notify();
                    fresh
                }
                Ok(None) => {
                    updates.stop_installing(None, None);
                    return None;
                }
                Err(message) => {
                    tracing::warn!("{message}; installing v{} as found earlier", update.version);
                    update
                }
            };
            let version = update.version.clone();
            let Err(message) = install(&app, update.clone(), &desktop, backend).await;
            tracing::error!("Relay Hub could not update to v{version}: {message}");
            updates.stop_installing(Some(update), Some(message.clone()));
            Some(message)
        }))
    }

    /// The installation ended without restarting: offer `update` again, with what went wrong.
    fn stop_installing(&self, update: Option<Update>, error: Option<String>) {
        {
            let mut status = lock(&self.status);
            status.installing = false;
            status.update = update;
            status.error = error;
        }
        self.notify();
    }
}

/// Ask GitHub for a release newer than this app.
async fn latest<R: Runtime>(app: &AppHandle<R>) -> Result<Option<Update>, String> {
    app.updater()
        .map_err(|error| format!("Could not initialize updates: {error}"))?
        .check()
        .await
        .map_err(|error| format!("Could not check for updates: {error}"))
}

/// Download, verify and install `update`, then restart into it. Returns only when something failed, with the hub
/// serving again.
async fn install<R: Runtime>(
    app: &AppHandle<R>,
    update: Update,
    desktop: &Arc<Desktop>,
    backend: Arc<dyn DesktopBackend>,
) -> Result<std::convert::Infallible, String> {
    tracing::info!("Downloading Relay Hub v{}", update.version);
    let bytes = update
        .download(|_, _| {}, || {})
        .await
        .map_err(|error| format!("Could not download the update: {error}"))?;
    // The Windows installer replaces the running app and ends this process: stop the hub cleanly before it does.
    if cfg!(windows) {
        desktop.stop().await;
    }
    tracing::info!("Installing Relay Hub v{}", update.version);
    let installed = tauri::async_runtime::spawn_blocking(move || update.install(bytes))
        .await
        .map_err(|error| format!("Could not install the update: {error}"))
        .and_then(|result| result.map_err(|error| format!("Could not install the update: {error}")));
    if let Err(message) = installed {
        if cfg!(windows)
            && let Err(start) = desktop.start(backend).await
        {
            tracing::error!("Relay Hub could not start again: {start}");
        }
        return Err(message);
    }
    desktop.stop().await;
    app.restart()
}

/// Check shortly after launch, then every few hours, for as long as the app runs.
pub fn watch<R: Runtime>(app: AppHandle<R>, updates: Arc<Updates>) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST_CHECK).await;
        loop {
            match updates.check(&app).await {
                Ok(Some(version)) => tracing::info!("Relay Hub v{version} is ready to install"),
                Ok(None) => {}
                Err(message) => tracing::warn!("{message}"),
            }
            tokio::time::sleep(CHECK_EVERY).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_offered_before_a_check() {
        let updates = Updates::new();
        assert_eq!(updates.offer(), Offer::Nothing);
        let status = updates.to_json();
        assert_eq!(status["available"], false);
        assert_eq!(status["installing"], false);
        assert_eq!(status["current_version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(status["version"], Value::Null);
    }

    #[test]
    fn listeners_hear_a_failed_check_without_an_offer() {
        let updates = Updates::new();
        let offers = Arc::new(Mutex::new(Vec::new()));
        let seen = offers.clone();
        updates.on_change(move |offer| lock(&seen).push(offer.clone()));
        lock(&updates.status).error = Some("offline".into());
        updates.notify();
        assert_eq!(*lock(&offers), [Offer::Nothing]);
        assert_eq!(updates.to_json()["error"], "offline");
        assert_eq!(updates.to_json()["available"], false);
    }

    #[test]
    fn a_listener_can_wait_for_another_thread_that_notifies() {
        // Like the tray's listener, which waits for the main thread while a tray click there installs and notifies.
        let updates = Updates::new();
        let (other, waited) = (updates.clone(), std::sync::atomic::AtomicBool::new(false));
        updates.on_change(move |_| {
            if !waited.swap(true, std::sync::atomic::Ordering::SeqCst) {
                let other = other.clone();
                std::thread::spawn(move || other.notify()).join().unwrap();
            }
        });
        let (done, finished) = std::sync::mpsc::channel();
        let notifier = updates.clone();
        std::thread::spawn(move || {
            notifier.notify();
            let _ = done.send(());
        });
        assert!(
            finished.recv_timeout(Duration::from_secs(5)).is_ok(),
            "notify deadlocked"
        );
    }
}
