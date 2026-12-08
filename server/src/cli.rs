//! Command line: run the server and manage paired iPhones, web sign-ins and connected coding agents.

use std::ffi::OsString;
use std::io::Write;
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, Subcommand};

use crate::config::{ConfigError, Settings};
use crate::secrets::format_code;
use crate::store::{CodeKind, Store};
use crate::time::human;

#[derive(Parser, Debug)]
#[command(
    name = "relay-hub",
    version,
    about = "Relay Hub: the self-hosted server for the Relay iPhone app. Run the server and manage paired iPhones, \
             web sign-ins and connected coding agents."
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Run the MCP endpoint, the Relay device API and the web UI
    Serve,
    /// Create a one-time code to pair the Relay app
    PairDevice {
        /// Label for the paired device
        #[arg(long, default_value = "iPhone")]
        name: String,
    },
    /// List paired devices
    Devices {
        /// Include revoked devices
        #[arg(long)]
        all: bool,
    },
    /// Revoke a paired device's token
    RevokeDevice { device_id: String },
    /// Create a one-time code to sign in to the web UI
    WebLogin {
        /// Label for the signed-in browser
        #[arg(long, default_value = "Browser")]
        name: String,
    },
    /// List browsers signed in to the web UI
    WebSessions {
        /// Include signed-out and expired browsers
        #[arg(long)]
        all: bool,
    },
    /// Sign a browser out of the web UI
    RevokeWebSession { session_id: String },
    /// List coding agents connected with OAuth
    Agents {
        /// Include disconnected and expired agents
        #[arg(long)]
        all: bool,
    },
    /// Disconnect a coding agent
    RevokeAgent { agent_id: String },
    /// Print a random token for RELAY_HUB_MCP_TOKEN
    GenerateToken,
    /// Write a consistent copy of the database to a new file, while the server keeps running
    Backup {
        /// Where to write the copy, such as backup.sqlite3; must not exist yet
        path: std::path::PathBuf,
    },
    /// Serve MCP over stdin and stdout for a local client such as Claude Desktop (no Node.js needed)
    McpStdio,
}

/// Parse arguments and run a command. `serve` and `mcp-stdio` run until stopped.
pub fn main(args: impl IntoIterator<Item = OsString>) -> ExitCode {
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(error) => {
            let _ = error.print();
            return ExitCode::from(if error.use_stderr() { 2 } else { 0 });
        }
    };
    let code = match cli.command {
        Command::Serve => serve(),
        Command::McpStdio => mcp_stdio(),
        command => run(
            command,
            &|name| std::env::var(name).ok(),
            &mut std::io::stdout(),
            &mut std::io::stderr(),
        ),
    };
    ExitCode::from(code)
}

fn init_logging(default: &str) {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(default));
    // Colours only for a terminal, not for log files.
    let ansi = std::io::IsTerminal::is_terminal(&std::io::stderr());
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(ansi)
        .with_writer(std::io::stderr)
        .try_init();
}

fn settings_or_exit(
    require_mcp_token: bool,
    lookup: &dyn Fn(&str) -> Option<String>,
    err: &mut dyn Write,
) -> Result<Settings, u8> {
    Settings::from_lookup(require_mcp_token, lookup).map_err(|ConfigError(message)| {
        let _ = writeln!(err, "relay-hub: {message}");
        2
    })
}

fn runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread().enable_all().build()
}

fn serve() -> u8 {
    init_logging("info,relay_hub=info");
    let mut err = std::io::stderr();
    let settings = match settings_or_exit(true, &|name| std::env::var(name).ok(), &mut err) {
        Ok(settings) => settings,
        Err(code) => return code,
    };
    let hub = match crate::Hub::open(settings.clone()) {
        Ok(hub) => hub,
        Err(error) => {
            let _ = writeln!(err, "relay-hub: {error}");
            return 1;
        }
    };
    let result = runtime().and_then(|runtime| {
        runtime.block_on(async move {
            let listener = tokio::net::TcpListener::bind((settings.host.as_str(), settings.port)).await?;
            let address = listener.local_addr()?;
            tracing::info!("Relay Hub {} listening on http://{address}", crate::VERSION);
            if let Some(url) = &settings.public_url {
                tracing::info!("Public address {url}: agent sign-in and the plugin marketplace are on");
            }
            crate::serve(listener, hub.router(), shutdown_signal()).await
        })
    });
    match result {
        Ok(()) => 0,
        Err(error) => {
            let _ = writeln!(err, "relay-hub: {error}");
            1
        }
    }
}

/// Ctrl-C, or SIGTERM.
pub async fn shutdown_signal() {
    let interrupt = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = interrupt => {},
        () = terminate => {},
    }
    tracing::info!("Shutting down");
}

fn mcp_stdio() -> u8 {
    init_logging("warn");
    let mut err = std::io::stderr();
    let settings = match settings_or_exit(false, &|name| std::env::var(name).ok(), &mut err) {
        Ok(settings) => settings,
        Err(code) => return code,
    };
    match run_mcp_stdio(settings) {
        Ok(()) => 0,
        Err(error) => {
            let _ = writeln!(err, "relay-hub: {error}");
            1
        }
    }
}

/// Serve MCP over stdio straight from the hub's database. The desktop app uses this too.
pub fn run_mcp_stdio(settings: Settings) -> Result<(), Box<dyn std::error::Error>> {
    let store = Arc::new(Store::open(&settings.database)?);
    let context = crate::tools::ToolContext {
        store,
        settings: Arc::new(settings),
        actor: Some("Local MCP (stdio)".into()),
    };
    runtime()?.block_on(crate::mcp::run_stdio(context))?;
    Ok(())
}

/// The management commands, writing to `out` and `err`. Returns the exit code.
pub fn run(command: Command, lookup: &dyn Fn(&str) -> Option<String>, out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    if let Command::GenerateToken = command {
        return match crate::secrets::token_hex32() {
            Ok(token) => {
                let _ = writeln!(out, "{token}");
                0
            }
            Err(error) => {
                let _ = writeln!(err, "relay-hub: {error}");
                1
            }
        };
    }
    let settings = match settings_or_exit(false, lookup, err) {
        Ok(settings) => settings,
        Err(code) => return code,
    };
    let store = match Store::open(&settings.database) {
        Ok(store) => store,
        Err(error) => {
            let _ = writeln!(err, "relay-hub: {error}");
            return 1;
        }
    };
    match manage(command, &settings, &store, out, err) {
        Ok(code) => code,
        Err(error) => {
            let _ = writeln!(err, "relay-hub: {error}");
            1
        }
    }
}

fn manage(
    command: Command,
    settings: &Settings,
    store: &Store,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<u8, Box<dyn std::error::Error>> {
    match command {
        Command::PairDevice { name } => {
            let (code, expires) = store.create_pairing_code(&name, settings.pairing_minutes, CodeKind::Device)?;
            writeln!(out, "Pairing code: {}", format_code(&code))?;
            writeln!(out, "Valid until {}. It works once.", human(expires, settings.zone()))?;
        }
        Command::Devices { all } => {
            for device in store.list_devices(all)? {
                let state = match &device.revoked_at {
                    Some(_) => "revoked".to_string(),
                    None => format!("last seen {}", device.last_seen_at.as_deref().unwrap_or("never")),
                };
                writeln!(out, "{}  {}  ({state})", device.id, device.name)?;
            }
        }
        Command::RevokeDevice { device_id } => {
            if !store.revoke_device(&device_id)? {
                writeln!(err, "relay-hub: no active device with that id")?;
                return Ok(1);
            }
            writeln!(out, "Revoked. That iPhone must pair again.")?;
        }
        Command::WebLogin { name } => {
            let (code, expires) = store.create_pairing_code(&name, settings.pairing_minutes, CodeKind::Web)?;
            writeln!(out, "Sign-in code: {}", format_code(&code))?;
            writeln!(out, "Valid until {}. It works once.", human(expires, settings.zone()))?;
            writeln!(out, "Open your Relay Hub address in a browser and enter the code.")?;
        }
        Command::WebSessions { all } => {
            for session in store.list_web_sessions(all)? {
                let state = match &session.revoked_at {
                    Some(_) => "signed out".to_string(),
                    None => format!("last used {}", session.last_seen_at),
                };
                writeln!(out, "{}  {}  ({state})", session.id, session.name)?;
            }
        }
        Command::RevokeWebSession { session_id } => {
            if !store.revoke_web_session(&session_id)? {
                writeln!(err, "relay-hub: no signed-in browser with that id")?;
                return Ok(1);
            }
            writeln!(out, "Signed out. That browser needs a new sign-in code.")?;
        }
        Command::Agents { all } => {
            for agent in store.list_agent_grants(all)? {
                let state = match &agent.revoked_at {
                    Some(_) => "disconnected".to_string(),
                    None => format!("last used {}", agent.last_used_at),
                };
                writeln!(out, "{}  {}  ({state})", agent.id, agent.name)?;
            }
        }
        Command::Backup { path } => {
            if path.exists() {
                writeln!(err, "relay-hub: {} already exists", path.display())?;
                return Ok(1);
            }
            store.backup_to(&path)?;
            writeln!(out, "Backed up to {}.", path.display())?;
        }
        Command::RevokeAgent { agent_id } => {
            if !store.revoke_agent_grant(&agent_id)? {
                writeln!(err, "relay-hub: no connected agent with that id")?;
                return Ok(1);
            }
            writeln!(out, "Disconnected. That agent has to sign in again.")?;
        }
        Command::Serve | Command::McpStdio | Command::GenerateToken => {}
    }
    Ok(0)
}
