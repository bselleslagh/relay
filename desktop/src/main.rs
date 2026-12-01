// A GUI app on Windows: no console window. Claude Desktop still gets stdio for `mcp-stdio` through its pipes.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::process::ExitCode;

fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        Some("mcp-stdio") => relay_desktop::stdio(),
        Some("--version" | "-V") => {
            println!("relay-desktop {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some("--help" | "-h") => {
            println!(
                "Relay Hub {}\n\nUsage:\n  relay-desktop             Open Relay Hub (menu bar / tray app)\n  \
                 relay-desktop mcp-stdio   Serve MCP over stdin/stdout for Claude Desktop on this computer\n\n\
                 RELAY_DESKTOP_DATA_DIR overrides the data folder.",
                env!("CARGO_PKG_VERSION")
            );
            ExitCode::SUCCESS
        }
        _ => relay_desktop::run(),
    }
}
