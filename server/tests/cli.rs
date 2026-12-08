//! The `relay-hub` binary: the stdio MCP server, `serve`, and configuration errors.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const BINARY: &str = env!("CARGO_BIN_EXE_relay-hub");
const TOKEN: &str = "mmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmm";

fn hub(database: &std::path::Path) -> Command {
    let mut command = Command::new(BINARY);
    command
        .env_clear()
        .env("RELAY_HUB_DATABASE", database)
        .env("RELAY_HUB_TIMEZONE", "Europe/Brussels")
        .env("PATH", std::env::var_os("PATH").unwrap_or_default());
    // Windows needs these for sockets and temporary files even in a cleared environment.
    for name in ["SystemRoot", "SYSTEMROOT", "TEMP", "TMP"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command
}

#[test]
fn mcp_stdio_speaks_json_rpc_over_pipes() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut child = hub(&dir.path().join("hub.sqlite3"))
        .arg("mcp-stdio")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdin = child.stdin.take().ok_or("stdin")?;
    let messages = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "claude-desktop", "version": "1"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "list_data_types", "arguments": {}}}),
        json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "log_meal", "arguments": {"energy_kcal": 500, "protein_g": 30, "carbohydrates_g": 50, "fat_g": 18}}}),
    ];
    for message in &messages {
        writeln!(stdin, "{message}")?;
    }
    writeln!(stdin, "not json")?;
    drop(stdin);
    let lines: Vec<Value> = BufReader::new(child.stdout.take().ok_or("stdout")?)
        .lines()
        .map_while(Result::ok)
        .map(|line| serde_json::from_str(&line).unwrap_or(Value::Null))
        .collect();
    assert!(child.wait()?.success());
    // One answer per request; none for the notification.
    assert_eq!(lines.len(), 5, "{lines:?}");
    assert_eq!(lines[0]["result"]["serverInfo"]["name"], "relay-hub");
    assert_eq!(
        lines[1]["result"]["tools"].as_array().map(Vec::len),
        Some(relay_hub::tools::TOOL_NAMES.len())
    );
    assert_eq!(lines[2]["result"]["structuredContent"]["types"], json!([]));
    assert_eq!(lines[2]["result"]["structuredContent"]["time_zone"], "Europe/Brussels");
    assert_eq!(lines[3]["result"]["structuredContent"]["entry"]["status"], "pending");
    assert_eq!(lines[4]["error"]["code"], -32700);
    Ok(())
}

fn free_port() -> std::io::Result<u16> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

/// True when the server on this port answers `GET /healthz` with 200 and `{"status":"ok"}`.
fn healthy(port: &str) -> bool {
    let Ok(mut stream) = std::net::TcpStream::connect(format!("127.0.0.1:{port}")) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(4)));
    let request = format!("GET /healthz HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    let mut response = String::new();
    stream.write_all(request.as_bytes()).is_ok()
        && stream.read_to_string(&mut response).is_ok()
        && response.starts_with("HTTP/1.1 200")
        && response.contains(r#""status":"ok""#)
}

#[test]
fn serve_answers_healthz() -> TestResult {
    let dir = tempfile::tempdir()?;
    let port = free_port()?.to_string();
    let mut server = hub(&dir.path().join("hub.sqlite3"))
        .args(["serve"])
        .env("RELAY_HUB_MCP_TOKEN", TOKEN)
        .env("RELAY_HUB_PORT", &port)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut answered = false;
    while Instant::now() < deadline {
        if healthy(&port) {
            answered = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = server.kill();
    let _ = server.wait();
    assert!(answered, "the server never answered /healthz");
    Ok(())
}

#[test]
fn serve_refuses_to_start_without_a_strong_token() -> TestResult {
    let dir = tempfile::tempdir()?;
    let output = hub(&dir.path().join("hub.sqlite3"))
        .arg("serve")
        .env("RELAY_HUB_MCP_TOKEN", "short")
        .output()?;
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .starts_with("relay-hub: RELAY_HUB_MCP_TOKEN must be at least 32 characters")
    );
    let output = hub(&dir.path().join("hub.sqlite3"))
        .arg("serve")
        .env("RELAY_HUB_MCP_TOKEN", TOKEN)
        .env("RELAY_HUB_PUBLIC_URL", "http://hub.tailnet.ts.net")
        .output()?;
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("RELAY_HUB_PUBLIC_URL must be an https:// address"));
    Ok(())
}

#[test]
fn generates_tokens_and_lists_every_command() -> TestResult {
    let output = Command::new(BINARY).arg("generate-token").output()?;
    let token = String::from_utf8(output.stdout)?;
    assert_eq!(token.trim().len(), 64);
    assert!(token.trim().bytes().all(|byte| byte.is_ascii_hexdigit()));
    let help = Command::new(BINARY).arg("--help").output()?;
    let help = String::from_utf8(help.stdout)?;
    for command in [
        "serve",
        "pair-device",
        "devices",
        "revoke-device",
        "web-login",
        "web-sessions",
        "revoke-web-session",
        "agents",
        "revoke-agent",
        "generate-token",
        "backup",
        "mcp-stdio",
    ] {
        assert!(help.contains(command), "{command}");
    }
    Ok(())
}
