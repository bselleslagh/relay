//! Relay Hub for macOS, Windows and Linux: the hub for the Relay iPhone app, running inside a desktop app with a
//! menu bar / tray icon and a guided setup (Tailscale, iPhone pairing, AI apps).
//!
//! The hub itself is the `relay_hub` library, served in-process: one native binary, no sidecar.

pub mod app;
pub mod backend;
pub mod config;
pub mod hub;
pub mod tailscale;

pub use app::run;

/// `relay-desktop mcp-stdio`: serve MCP over stdin/stdout straight from the desktop app's database, for Claude
/// Desktop on this computer. No window, no Node.js.
pub fn stdio() -> std::process::ExitCode {
    let result = (|| -> Result<(), Box<dyn std::error::Error>> {
        let dir = config::data_dir()?;
        let (config, _) = config::DesktopConfig::load_or_create(&dir)?;
        let settings = relay_hub::Settings::new(config::database(&dir), config.mcp_token.clone(), &config.time_zone())?;
        config::harden_data_dir(&dir);
        relay_hub::cli::run_mcp_stdio(settings)
    })();
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("relay-desktop: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
