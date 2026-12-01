//! The embedded Relay Hub: served in-process on `127.0.0.1:<port>` on Tauri's async runtime, restarted when its
//! public address changes (Tailscale Serve turned on or off, a new time zone).

use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex, MutexGuard};

use relay_hub::{DesktopBackend, DesktopMode, Hub, ServerControl, Settings, Store};
use tokio::sync::{Mutex, oneshot};

use crate::config::{self, DesktopConfig};
use crate::tailscale::Report;

/// What the hub is doing, as the tray shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Starting,
    Running { public_url: String },
    Stopped { public_url: String },
    Failed(String),
}

impl State {
    pub fn label(&self) -> String {
        match self {
            State::Starting => "Relay Hub · Starting…".into(),
            State::Running { .. } => "Relay Hub · Running".into(),
            State::Stopped { .. } | State::Failed(_) => "Relay Hub · Stopped".into(),
        }
    }

    pub fn is_running(&self) -> bool {
        matches!(self, State::Running { .. })
    }
}

struct Running {
    stop: oneshot::Sender<()>,
    task: tauri::async_runtime::JoinHandle<()>,
}

type Listener = Box<dyn Fn(&State) + Send + Sync>;

/// The desktop app's hub: its folder, settings, per-process window secret and server.
pub struct Desktop {
    pub data_dir: PathBuf,
    /// Opens the desktop window signed in; lives only as long as this process.
    pub secret: String,
    control: Arc<ServerControl>,
    config: StdMutex<DesktopConfig>,
    server: Mutex<Option<Running>>,
    state: StdMutex<State>,
    listeners: StdMutex<Vec<Listener>>,
}

fn lock<T>(mutex: &StdMutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Desktop {
    pub fn new(data_dir: PathBuf, config: DesktopConfig) -> Result<Arc<Desktop>, String> {
        Ok(Arc::new(Desktop {
            data_dir,
            secret: relay_hub::secrets::token_urlsafe32().map_err(|error| error.to_string())?,
            control: ServerControl::new(relay_hub::time::iso_utc(jiff::Timestamp::now())),
            config: StdMutex::new(config),
            server: Mutex::new(None),
            state: StdMutex::new(State::Starting),
            listeners: StdMutex::new(Vec::new()),
        }))
    }

    pub fn config(&self) -> DesktopConfig {
        lock(&self.config).clone()
    }

    /// Change and save the settings.
    pub fn update_config(&self, change: impl FnOnce(&mut DesktopConfig)) -> Result<(), String> {
        let mut config = lock(&self.config);
        let mut updated = config.clone();
        change(&mut updated);
        updated.save(&self.data_dir)?;
        *config = updated;
        Ok(())
    }

    pub fn port(&self) -> u16 {
        lock(&self.config).port
    }

    pub fn run_in_background(&self) -> bool {
        lock(&self.config).run_in_background
    }

    /// Pause serving external iPhone/MCP traffic while keeping the desktop window open.
    pub fn stop_serving(&self) {
        self.control.set_running(false, None);
        let public_url = match self.state() {
            State::Running { public_url } | State::Stopped { public_url } => public_url,
            _ => self.local_url(),
        };
        tracing::info!("Relay Hub paused by user");
        self.set_state(State::Stopped { public_url });
    }

    /// Resume serving external iPhone/MCP traffic after pausing.
    pub fn start_serving(&self) {
        self.control
            .set_running(true, Some(relay_hub::time::iso_utc(jiff::Timestamp::now())));
        let public_url = match self.state() {
            State::Running { public_url } | State::Stopped { public_url } => public_url,
            _ => self.local_url(),
        };
        tracing::info!("Relay Hub resumed by user");
        self.set_state(State::Running { public_url });
    }

    pub fn database(&self) -> PathBuf {
        config::database(&self.data_dir)
    }

    pub fn local_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port())
    }

    pub fn state(&self) -> State {
        lock(&self.state).clone()
    }

    fn set_state(&self, state: State) {
        *lock(&self.state) = state.clone();
        for listener in lock(&self.listeners).iter() {
            listener(&state);
        }
    }

    /// Call `listener` whenever the hub starts, stops or fails.
    pub fn on_state(&self, listener: impl Fn(&State) + Send + Sync + 'static) {
        lock(&self.listeners).push(Box::new(listener));
    }

    /// The address the iPhone and agents use: Tailscale Serve's when it is on, otherwise this computer's.
    pub fn hub_url(&self) -> String {
        match self.state() {
            State::Running { public_url } | State::Stopped { public_url } => public_url,
            _ => self.local_url(),
        }
    }

    /// The URL the desktop window opens, landing on `page` (such as `#/hub/setup`).
    pub fn bootstrap_url(&self, page: Option<&str>) -> String {
        format!(
            "{}{}",
            self.local_url(),
            DesktopMode::bootstrap_path(&self.secret, page)
        )
    }

    /// How Claude Desktop starts this app's MCP server over stdio.
    pub fn stdio_command(&self) -> Vec<String> {
        let program = std::env::current_exe()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|_| "relay-desktop".into());
        vec![program, "mcp-stdio".into()]
    }

    /// A fixed address from the settings, else Tailscale Serve's, else this computer's loopback address (so agent
    /// sign-in and the plugin always work locally).
    pub fn resolve_public_url(&self, report: &Report) -> String {
        let config = self.config();
        if let Some(manual) = config
            .public_url
            .as_deref()
            .and_then(|url| relay_hub::config::public_url(Some(url)).ok().flatten())
        {
            return manual;
        }
        report
            .hub_url(config.port, config.https_port)
            .unwrap_or_else(|| self.local_url())
    }

    /// Start serving. Fails with a message for the user when the port is taken or the database is unusable.
    pub async fn start(self: &Arc<Self>, backend: Arc<dyn DesktopBackend>) -> Result<(), String> {
        let mut server = self.server.lock().await;
        if server.is_some() {
            return Ok(());
        }
        self.start_locked(&mut server, backend, None).await
    }

    async fn start_locked(
        self: &Arc<Self>,
        server: &mut Option<Running>,
        backend: Arc<dyn DesktopBackend>,
        report: Option<Report>,
    ) -> Result<(), String> {
        self.set_state(State::Starting);
        let result = self.launch(backend, report).await;
        match result {
            Ok((running, public_url)) => {
                *server = Some(running);
                tracing::info!(
                    "Relay Hub is serving {} (public address {public_url})",
                    self.local_url()
                );
                self.set_state(State::Running { public_url });
                Ok(())
            }
            Err(message) => {
                tracing::error!("Relay Hub could not start: {message}");
                self.set_state(State::Failed(message.clone()));
                Err(message)
            }
        }
    }

    async fn launch(
        self: &Arc<Self>,
        backend: Arc<dyn DesktopBackend>,
        report: Option<Report>,
    ) -> Result<(Running, String), String> {
        let config = self.config();
        let report = match report {
            Some(report) => report,
            None => tauri::async_runtime::spawn_blocking(Report::read)
                .await
                .unwrap_or_default(),
        };
        let public_url = self.resolve_public_url(&report);
        let mut settings = Settings::new(self.database(), config.mcp_token.clone(), &config.time_zone())
            .and_then(|settings| settings.with_public_url(Some(&public_url)))
            .map_err(|error| error.to_string())?;
        settings.host = "127.0.0.1".into();
        settings.port = config.port;
        let listener = std::net::TcpListener::bind(("127.0.0.1", config.port)).map_err(|error| {
            format!(
                "Port {} on this computer is already in use ({error}). Quit the other program using it, or change \
                 \"port\" in {} and open Relay Hub again.",
                config.port,
                self.data_dir.join(config::CONFIG_FILE).display()
            )
        })?;
        listener.set_nonblocking(true).map_err(|error| error.to_string())?;
        let database = self.database();
        let data_dir = self.data_dir.clone();
        let store = tauri::async_runtime::spawn_blocking(move || {
            let store = Store::open(database)?;
            config::harden_data_dir(&data_dir);
            Ok::<_, relay_hub::store::StoreError>(store)
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| format!("Relay Hub could not open its database: {error}"))?;
        self.control
            .set_running(true, Some(relay_hub::time::iso_utc(jiff::Timestamp::now())));
        let mode = DesktopMode::new(self.secret.clone(), backend).with_stdio_command(self.stdio_command());
        let router = Hub::new(settings, Arc::new(store))
            .desktop(mode)
            .control(self.control.clone())
            .router();
        let (stop, stopped) = oneshot::channel::<()>();
        let task = tauri::async_runtime::spawn(async move {
            let listener = match tokio::net::TcpListener::from_std(listener) {
                Ok(listener) => listener,
                Err(error) => {
                    tracing::error!("Relay Hub could not listen: {error}");
                    return;
                }
            };
            if let Err(error) = relay_hub::serve(listener, router, async move {
                let _ = stopped.await;
            })
            .await
            {
                tracing::error!("Relay Hub stopped: {error}");
            }
        });
        Ok((Running { stop, task }, public_url))
    }

    /// Stop serving, waiting briefly for open requests to finish before aborting stalled connections.
    async fn stop_locked(server: &mut Option<Running>) {
        if let Some(running) = server.take() {
            let _ = running.stop.send(());
            let mut task = running.task;
            if tokio::time::timeout(std::time::Duration::from_secs(3), &mut task)
                .await
                .is_err()
            {
                tracing::warn!("Relay Hub shutdown timed out after 3s; aborting remaining connections");
                task.abort();
                let _ = task.await;
            }
            tracing::info!("Relay Hub stopped");
        }
    }

    /// Stop serving, letting open requests finish.
    pub async fn stop(&self) {
        let mut server = self.server.lock().await;
        Self::stop_locked(&mut server).await;
    }

    /// Restart atomically under the server lock, probing Tailscale before taking the old listener down.
    pub async fn restart(self: &Arc<Self>, backend: Arc<dyn DesktopBackend>) -> Result<(), String> {
        let report = tauri::async_runtime::spawn_blocking(Report::read)
            .await
            .unwrap_or_default();
        let mut server = self.server.lock().await;
        Self::stop_locked(&mut server).await;
        self.start_locked(&mut server, backend, Some(report)).await
    }

    /// Restart shortly, from a request handler that must answer before its server stops.
    pub fn schedule_restart(self: &Arc<Self>, backend: Arc<dyn DesktopBackend>) {
        let desktop = self.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            if let Err(message) = desktop.restart(backend).await {
                tracing::error!("Relay Hub could not restart: {message}");
            }
        });
    }
}
