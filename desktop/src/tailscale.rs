//! Tailscale: find the CLI, read whether this computer is on a tailnet and whether Tailscale Serve exposes the hub,
//! and turn Serve on. The iPhone reaches the hub at `https://<machine>.<tailnet>.ts.net:8443` through Serve.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

pub const DOWNLOAD_URL: &str = "https://tailscale.com/download";
pub const DNS_SETTINGS_URL: &str = "https://login.tailscale.com/admin/dns";

/// The Tailscale CLI: `RELAY_TAILSCALE_BIN`, `tailscale` on the PATH, or where each platform's installer puts it.
pub fn find_binary() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("RELAY_TAILSCALE_BIN").filter(|path| !path.is_empty()) {
        let path = PathBuf::from(path);
        return path.is_file().then_some(path);
    }
    let name = if cfg!(windows) { "tailscale.exe" } else { "tailscale" };
    if let Some(found) = std::env::var_os("PATH")
        .iter()
        .flat_map(std::env::split_paths)
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
    {
        return Some(found);
    }
    candidates().into_iter().find(|path| path.is_file())
}

/// Install locations outside the PATH. Apps opened from Finder or the Start menu get a minimal PATH.
fn candidates() -> Vec<PathBuf> {
    if cfg!(target_os = "macos") {
        vec![
            "/Applications/Tailscale.app/Contents/MacOS/Tailscale".into(),
            "/opt/homebrew/bin/tailscale".into(),
            "/usr/local/bin/tailscale".into(),
        ]
    } else if cfg!(windows) {
        ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
            .iter()
            .filter_map(std::env::var_os)
            .map(|base| PathBuf::from(base).join("Tailscale").join("tailscale.exe"))
            .collect()
    } else {
        [
            "/usr/bin/tailscale",
            "/usr/local/bin/tailscale",
            "/usr/sbin/tailscale",
            "/snap/bin/tailscale",
        ]
        .iter()
        .map(PathBuf::from)
        .collect()
    }
}

/// What a finished (or stopped) command printed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Output {
    pub success: bool,
    pub text: String,
    pub timed_out: bool,
}

/// Run the CLI with a time limit, stopping early once `stop_when` sees what it waits for in the output (such as a
/// sign-in link Tailscale would otherwise wait on).
pub fn run(binary: &Path, args: &[&str], timeout: Duration, stop_when: fn(&str) -> bool) -> std::io::Result<Output> {
    let mut command = Command::new(binary);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: no console flashes up for a GUI app's background command.
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn()?;
    let collected = Arc::new(Mutex::new(String::new()));
    let readers: Vec<_> = [
        child.stdout.take().map(|pipe| Box::new(pipe) as Box<dyn Read + Send>),
        child.stderr.take().map(|pipe| Box::new(pipe) as Box<dyn Read + Send>),
    ]
    .into_iter()
    .flatten()
    .map(|mut pipe| {
        let collected = collected.clone();
        std::thread::spawn(move || {
            let mut buffer = [0u8; 4096];
            while let Ok(read) = pipe.read(&mut buffer) {
                if read == 0 {
                    break;
                }
                if let Ok(mut text) = collected.lock() {
                    text.push_str(&String::from_utf8_lossy(&buffer[..read]));
                }
            }
        })
    })
    .collect();
    let started = Instant::now();
    let text = || collected.lock().map(|text| text.clone()).unwrap_or_default();
    let (success, timed_out) = loop {
        if let Some(status) = child.try_wait()? {
            break (status.success(), false);
        }
        if started.elapsed() > timeout || stop_when(&text()) {
            let _ = child.kill();
            let _ = child.wait();
            break (false, true);
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    if !timed_out {
        for reader in readers {
            let _ = reader.join();
        }
    }
    Ok(Output {
        success,
        text: text(),
        timed_out,
    })
}

fn never(_: &str) -> bool {
    false
}

/// This computer's Tailscale state, from `tailscale status --json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    /// `Running`, `NeedsLogin`, `NeedsMachineAuth`, `Stopped`, `Starting` or `NoState`.
    pub backend_state: String,
    /// This machine's MagicDNS name, such as `laptop.tail1234.ts.net`, without the trailing dot.
    pub dns_name: Option<String>,
    pub tailnet: Option<String>,
    pub login: Option<String>,
    /// HTTPS certificates are enabled for the tailnet, which Serve's `https://` needs.
    pub https: bool,
    pub auth_url: Option<String>,
}

impl Status {
    pub fn running(&self) -> bool {
        self.backend_state == "Running"
    }
}

pub fn parse_status(text: &str) -> Result<Status, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|error| format!("Tailscale's status is unreadable: {error}"))?;
    let string = |value: &Value| value.as_str().map(str::to_string).filter(|text| !text.is_empty());
    let own = &value["Self"];
    let login = own["UserID"]
        .as_i64()
        .map(|id| id.to_string())
        .and_then(|id| string(&value["User"][id]["LoginName"]));
    Ok(Status {
        backend_state: string(&value["BackendState"]).unwrap_or_else(|| "NoState".into()),
        dns_name: string(&own["DNSName"])
            .map(|name| name.trim_end_matches('.').to_string())
            .filter(|name| !name.is_empty()),
        tailnet: string(&value["CurrentTailnet"]["Name"]),
        login,
        https: value["CertDomains"]
            .as_array()
            .is_some_and(|domains| !domains.is_empty()),
        auth_url: string(&value["AuthURL"]),
    })
}

/// One Tailscale Serve web handler: `https://<host>:<https_port><path>` proxied to `target`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mapping {
    pub host: String,
    pub https_port: u16,
    pub path: String,
    pub target: String,
}

/// Web handlers and Funnel (public internet) ports, from `tailscale serve status --json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Serve {
    pub mappings: Vec<Mapping>,
    /// HTTPS ports with Tailscale Funnel on.
    pub funnel: Vec<u16>,
    /// TCP ports Serve listens on, whatever they forward to.
    pub ports: Vec<u16>,
}

pub fn parse_serve(text: &str) -> Result<Serve, String> {
    if text.trim().is_empty() {
        return Ok(Serve::default());
    }
    let value: Value =
        serde_json::from_str(text).map_err(|error| format!("Tailscale Serve's status is unreadable: {error}"))?;
    let mut serve = Serve::default();
    let split = |key: &str| {
        key.rsplit_once(':')
            .and_then(|(host, port)| Some((host.to_string(), port.parse::<u16>().ok()?)))
    };
    if let Some(ports) = value["TCP"].as_object() {
        serve.ports = ports.keys().filter_map(|port| port.parse().ok()).collect();
    }
    if let Some(web) = value["Web"].as_object() {
        for (key, site) in web {
            let Some((host, https_port)) = split(key) else { continue };
            let Some(handlers) = site["Handlers"].as_object() else {
                continue;
            };
            for (path, handler) in handlers {
                if let Some(target) = handler["Proxy"].as_str() {
                    serve.mappings.push(Mapping {
                        host: host.clone(),
                        https_port,
                        path: path.clone(),
                        target: target.to_string(),
                    });
                }
            }
        }
    }
    if let Some(funnel) = value["AllowFunnel"].as_object() {
        serve.funnel = funnel
            .iter()
            .filter(|(_, enabled)| enabled.as_bool() == Some(true))
            .filter_map(|(key, _)| split(key).map(|(_, port)| port))
            .collect();
    }
    serve.ports.sort_unstable();
    Ok(serve)
}

/// Whether a Serve target (`http://127.0.0.1:8787`, `localhost:8787`, …) is the hub on `port`.
pub fn targets_local(target: &str, port: u16) -> bool {
    let address = target.strip_prefix("http://").unwrap_or(target).trim_end_matches('/');
    let address = address.replace("localhost", "127.0.0.1");
    address == format!("127.0.0.1:{port}")
}

impl Serve {
    /// The HTTPS port Serve exposes the hub on: the preferred one when it does, otherwise the first.
    pub fn hub_port(&self, host: &str, local_port: u16, preferred: u16) -> Option<u16> {
        let ours: Vec<u16> = self
            .mappings
            .iter()
            .filter(|mapping| {
                mapping.path == "/"
                    && mapping.host.eq_ignore_ascii_case(host)
                    && targets_local(&mapping.target, local_port)
            })
            .map(|mapping| mapping.https_port)
            .collect();
        ours.iter()
            .copied()
            .find(|port| *port == preferred)
            .or_else(|| ours.first().copied())
    }

    /// What `https_port` already serves, when it is something other than the hub.
    pub fn conflict(&self, host: &str, local_port: u16, https_port: u16) -> Option<String> {
        if let Some(mapping) = self.mappings.iter().find(|mapping| {
            mapping.https_port == https_port && mapping.host.eq_ignore_ascii_case(host) && mapping.path == "/"
        }) {
            return (!targets_local(&mapping.target, local_port)).then(|| mapping.target.clone());
        }
        self.ports.contains(&https_port).then(|| "another service".to_string())
    }

    /// The first HTTPS port from 8443 that Serve does not use yet.
    pub fn free_port(&self, start: u16) -> u16 {
        (start..start.saturating_add(100))
            .find(|port| !self.ports.contains(port))
            .unwrap_or(start)
    }
}

pub fn https_url(host: &str, port: u16) -> String {
    if port == 443 {
        format!("https://{host}")
    } else {
        format!("https://{host}:{port}")
    }
}

/// Everything the setup page shows about Tailscale, read fresh.
#[derive(Debug, Clone, Default)]
pub struct Report {
    pub binary: Option<PathBuf>,
    pub status: Option<Status>,
    pub serve: Serve,
    pub error: Option<String>,
    /// Set when `tailscale serve status --json` failed or timed out, so callers do not mistake an error for "empty".
    pub serve_error: Option<String>,
}

impl Report {
    /// Whether reading Tailscale or Tailscale Serve status failed transiently.
    pub fn has_error(&self) -> bool {
        self.error.is_some() || self.serve_error.is_some()
    }

    pub fn read() -> Report {
        let Some(binary) = find_binary() else {
            return Report::default();
        };
        let timeout = Duration::from_secs(5);
        let status = match run(&binary, &["status", "--json"], timeout, never) {
            Ok(output) if !output.text.trim().is_empty() => match parse_status(json_part(&output.text)) {
                Ok(status) => status,
                Err(error) => {
                    return Report {
                        binary: Some(binary),
                        error: Some(error),
                        ..Report::default()
                    };
                }
            },
            Ok(output) => {
                let error = if output.timed_out {
                    "Tailscale did not answer.".to_string()
                } else {
                    output.text
                };
                return Report {
                    binary: Some(binary),
                    error: Some(error),
                    ..Report::default()
                };
            }
            Err(error) => {
                return Report {
                    binary: Some(binary),
                    error: Some(error.to_string()),
                    ..Report::default()
                };
            }
        };
        let (serve, serve_error) = if status.running() {
            match run(&binary, &["serve", "status", "--json"], timeout, never) {
                Ok(output) if output.success => match parse_serve(json_part(&output.text)) {
                    Ok(serve) => (serve, None),
                    Err(error) => (Serve::default(), Some(error)),
                },
                Ok(output) => {
                    let message = if output.timed_out {
                        "Tailscale Serve did not answer.".to_string()
                    } else {
                        let trimmed = output.text.trim();
                        if trimmed.is_empty() {
                            "Could not read Tailscale Serve status.".to_string()
                        } else {
                            trimmed.to_string()
                        }
                    };
                    (Serve::default(), Some(message))
                }
                Err(error) => (Serve::default(), Some(error.to_string())),
            }
        } else {
            (Serve::default(), None)
        };
        Report {
            binary: Some(binary),
            status: Some(status),
            serve,
            error: None,
            serve_error,
        }
    }

    /// `https://<machine>.<tailnet>.ts.net:<port>` when Serve exposes the hub on `local_port`.
    pub fn hub_url(&self, local_port: u16, preferred: u16) -> Option<String> {
        let status = self.status.as_ref().filter(|status| status.running())?;
        let host = status.dns_name.as_deref()?;
        self.serve
            .hub_port(host, local_port, preferred)
            .map(|port| https_url(host, port))
    }

    pub fn to_json(&self, local_port: u16, preferred: u16, public_url: Option<&str>) -> Value {
        let status = self.status.clone().unwrap_or_default();
        let host = status.dns_name.clone();
        let serving = host
            .as_deref()
            .and_then(|host| self.serve.hub_port(host, local_port, preferred));
        let conflict = host
            .as_deref()
            .and_then(|host| self.serve.conflict(host, local_port, preferred));
        json!({
            "installed": self.binary.is_some(),
            "binary": self.binary.as_ref().map(|path| path.display().to_string()),
            "backend_state": self.status.as_ref().map(|status| status.backend_state.clone()),
            "running": status.running(),
            "logged_in": self.status.is_some() && !matches!(status.backend_state.as_str(), "NeedsLogin" | "NoState"),
            "login": status.login,
            "dns_name": host,
            "tailnet": status.tailnet,
            "https_enabled": status.https,
            "auth_url": status.auth_url,
            "serve": {
                "active": serving.is_some(),
                "https_port": serving,
                "url": host.as_deref().zip(serving).map(|(host, port)| https_url(host, port)),
                "target": format!("http://127.0.0.1:{local_port}"),
                "funnel": serving.is_some_and(|port| self.serve.funnel.contains(&port)),
            },
            "preferred_port": preferred,
            "conflict": conflict.map(|target| json!({"https_port": preferred, "target": target})),
            "suggested_port": self.serve.free_port(preferred),
            "public_url": public_url,
            "download_url": DOWNLOAD_URL,
            "dns_settings_url": DNS_SETTINGS_URL,
            "operator_command": operator_command(),
            "error": self.error.clone().or_else(|| self.serve_error.clone()),
        })
    }
}

/// Tailscale sometimes prints a warning before the JSON; read from the first brace.
fn json_part(text: &str) -> &str {
    text.find('{').map_or(text, |index| &text[index..])
}

/// On Linux, Serve can only be configured by root or the Tailscale operator.
pub fn operator_command() -> Option<String> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let user = std::env::var("USER")
        .ok()
        .filter(|user| !user.is_empty())
        .unwrap_or_else(|| "$USER".into());
    Some(format!("sudo tailscale set --operator={user}"))
}

fn waits_for_admin(text: &str) -> bool {
    // Wait until whitespace/newline follows the admin URL so we never kill Tailscale mid-link.
    let Some(start) = text.find("https://login.tailscale.com/") else {
        return false;
    };
    let rest = &text[start + "https://login.tailscale.com/".len()..];
    rest.contains(char::is_whitespace)
}

fn first_link(text: &str) -> Option<String> {
    let start = text.find("https://")?;
    Some(
        text[start..]
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .trim_end_matches(['.', ','])
            .to_string(),
    )
}

/// Turn on Tailscale Serve for the hub. Explains what to do when Tailscale refuses.
pub fn enable_serve(report: &Report, local_port: u16, https_port: u16, replace: bool) -> Value {
    let Some(binary) = report.binary.as_ref() else {
        return json!({"ok": false, "action": "install", "error": "Tailscale isn't installed on this computer.", "url": DOWNLOAD_URL});
    };
    let Some(status) = report.status.as_ref() else {
        return json!({"ok": false, "action": "start", "error": report.error.clone().unwrap_or_else(|| "Tailscale isn't running. Open the Tailscale app first.".into())});
    };
    if !status.running() {
        return json!({
            "ok": false,
            "action": "login",
            "error": "Sign in to Tailscale first, then try again.",
            "url": status.auth_url,
        });
    }
    if let Some(serve_error) = report.serve_error.as_deref()
        && !replace
    {
        return json!({
            "ok": false,
            "action": "retry",
            "error": "Could not check existing Tailscale Serve ports, so Relay Hub did not change Serve.",
            "detail": serve_error,
        });
    }
    if let Some(host) = status.dns_name.as_deref()
        && !replace
        && let Some(target) = report.serve.conflict(host, local_port, https_port)
    {
        return json!({
            "ok": false,
            "action": "conflict",
            "error": format!("Tailscale Serve already uses port {https_port} for {target}."),
            "conflict": {"https_port": https_port, "target": target},
            "suggested_port": report.serve.free_port(https_port),
        });
    }
    let target = format!("http://127.0.0.1:{local_port}");
    let https = format!("--https={https_port}");
    let output = match run(
        binary,
        &["serve", "--bg", &https, &target],
        Duration::from_secs(20),
        waits_for_admin,
    ) {
        Ok(output) => output,
        Err(error) => {
            return json!({"ok": false, "action": "retry", "error": format!("Could not run Tailscale: {error}")});
        }
    };
    if output.success {
        return json!({"ok": true});
    }
    let lowered = output.text.to_lowercase();
    if waits_for_admin(&output.text) {
        return json!({
            "ok": false,
            "action": "admin",
            "error": "Serve and HTTPS certificates aren't enabled on your tailnet yet. Open the link, enable them, then try again.",
            "url": first_link(&output.text),
        });
    }
    if lowered.contains("access denied") || lowered.contains("permission denied") || lowered.contains("operator") {
        let command = operator_command();
        let message = if command.is_some() {
            "Tailscale needs your permission before Relay Hub can set up Serve. Run this once in a terminal, then try again."
        } else if cfg!(windows) {
            "Tailscale denied permission to configure Serve. Make sure you're signed in to the Tailscale app as the current Windows user, or run Tailscale Serve once from an elevated prompt."
        } else {
            "Tailscale denied permission to configure Serve. Open the Tailscale app, confirm you're signed in, and try again."
        };
        return json!({
            "ok": false,
            "action": "operator",
            "error": message,
            "command": command,
            "detail": output.text.trim(),
        });
    }
    if lowered.contains("https") && lowered.contains("not enabled") {
        return json!({
            "ok": false,
            "action": "admin",
            "error": "HTTPS certificates aren't enabled on your tailnet. Turn them on under DNS in the Tailscale admin console.",
            "url": DNS_SETTINGS_URL,
        });
    }
    let detail = if output.timed_out {
        "Tailscale did not answer.".to_string()
    } else {
        output.text.trim().to_string()
    };
    json!({"ok": false, "action": "retry", "error": "Tailscale could not turn on Serve.", "detail": detail})
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATUS: &str = r#"{
        "Version": "1.104.2",
        "BackendState": "Running",
        "AuthURL": "",
        "Self": {"HostName": "laptop", "DNSName": "laptop.tail1234.ts.net.", "UserID": 42, "Online": true},
        "User": {"42": {"LoginName": "ben@github"}},
        "CurrentTailnet": {"Name": "ben@github", "MagicDNSSuffix": "tail1234.ts.net", "MagicDNSEnabled": true},
        "CertDomains": ["laptop.tail1234.ts.net"]
    }"#;

    const SERVE: &str = r#"{
        "TCP": {"8443": {"HTTPS": true}, "443": {"HTTPS": true}, "10000": {"TCPForward": "127.0.0.1:22"}},
        "Web": {
            "laptop.tail1234.ts.net:8443": {"Handlers": {"/": {"Proxy": "http://127.0.0.1:8787"}}},
            "laptop.tail1234.ts.net:443": {"Handlers": {"/": {"Proxy": "http://127.0.0.1:3000"}}}
        },
        "AllowFunnel": {"laptop.tail1234.ts.net:443": true}
    }"#;

    #[test]
    fn status_is_read() -> Result<(), String> {
        let status = parse_status(STATUS)?;
        assert!(status.running());
        assert_eq!(status.dns_name.as_deref(), Some("laptop.tail1234.ts.net"));
        assert_eq!(status.login.as_deref(), Some("ben@github"));
        assert_eq!(status.tailnet.as_deref(), Some("ben@github"));
        assert!(status.https);
        assert_eq!(status.auth_url, None);
        let signed_out = parse_status(
            r#"{"BackendState": "NeedsLogin", "AuthURL": "https://login.tailscale.com/a/x", "Self": {"DNSName": ""}, "CertDomains": null}"#,
        )?;
        assert!(!signed_out.running());
        assert_eq!(signed_out.dns_name, None);
        assert!(!signed_out.https);
        assert_eq!(signed_out.auth_url.as_deref(), Some("https://login.tailscale.com/a/x"));
        assert!(parse_status("not json").is_err());
        Ok(())
    }

    #[test]
    fn serve_mappings_find_the_hub_and_conflicts() -> Result<(), String> {
        let serve = parse_serve(SERVE)?;
        let host = "laptop.tail1234.ts.net";
        assert_eq!(serve.hub_port(host, 8787, 8443), Some(8443));
        assert_eq!(serve.hub_port(host, 8788, 8443), None);
        assert_eq!(serve.conflict(host, 8787, 8443), None);
        assert_eq!(
            serve.conflict(host, 8787, 443).as_deref(),
            Some("http://127.0.0.1:3000")
        );
        assert_eq!(serve.conflict(host, 8787, 10000).as_deref(), Some("another service"));
        assert_eq!(serve.conflict(host, 8787, 8444), None);
        assert_eq!(serve.free_port(8443), 8444);
        assert_eq!(serve.funnel, [443]);
        assert_eq!(parse_serve("")?, Serve::default());
        assert_eq!(parse_serve("{}")?, Serve::default());
        Ok(())
    }

    #[test]
    fn hub_urls_come_from_serve() -> Result<(), String> {
        let report = Report {
            binary: Some("tailscale".into()),
            status: Some(parse_status(STATUS)?),
            serve: parse_serve(SERVE)?,
            error: None,
            serve_error: None,
        };
        assert_eq!(
            report.hub_url(8787, 8443).as_deref(),
            Some("https://laptop.tail1234.ts.net:8443")
        );
        assert_eq!(report.hub_url(9999, 8443), None);
        let json = report.to_json(8787, 8443, Some("https://laptop.tail1234.ts.net:8443"));
        assert_eq!(json["serve"]["active"], true);
        assert_eq!(json["serve"]["url"], "https://laptop.tail1234.ts.net:8443");
        assert_eq!(json["serve"]["funnel"], false);
        assert_eq!(json["logged_in"], true);
        assert_eq!(json["conflict"], Value::Null);
        assert_eq!(https_url("x.ts.net", 443), "https://x.ts.net");
        assert!(targets_local("localhost:8787/", 8787) && targets_local("http://127.0.0.1:8787", 8787));
        assert!(!targets_local("http://127.0.0.1:87870", 8787));
        Ok(())
    }

    #[test]
    fn missing_tailscale_is_explained() {
        let report = Report::default();
        let json = report.to_json(8787, 8443, None);
        assert_eq!(json["installed"], false);
        assert_eq!(json["download_url"], DOWNLOAD_URL);
        let result = enable_serve(&report, 8787, 8443, false);
        assert_eq!(result["action"], "install");
    }

    #[test]
    fn conflicts_are_not_replaced_without_asking() -> Result<(), String> {
        let report = Report {
            binary: Some("/nonexistent/tailscale".into()),
            status: Some(parse_status(STATUS)?),
            serve: parse_serve(SERVE)?,
            error: None,
            serve_error: None,
        };
        let refused = enable_serve(&report, 8787, 443, false);
        assert_eq!(refused["action"], "conflict");
        assert_eq!(refused["conflict"]["target"], "http://127.0.0.1:3000");
        assert_eq!(refused["suggested_port"], 444);
        // Unknown Serve status fails closed rather than clobbering an unknown port.
        let unknown = Report {
            serve: Serve::default(),
            serve_error: Some("timed out".into()),
            ..report
        };
        assert!(unknown.has_error());
        let refused_unknown = enable_serve(&unknown, 8787, 8443, false);
        assert_eq!(refused_unknown["ok"], false);
        assert_eq!(refused_unknown["action"], "retry");
        Ok(())
    }

    #[test]
    fn commands_are_time_limited() -> std::io::Result<()> {
        if cfg!(windows) {
            return Ok(());
        }
        let quick = run(
            Path::new("/bin/sh"),
            &["-c", "echo hello; echo oops >&2"],
            Duration::from_secs(5),
            never,
        )?;
        assert!(quick.success && quick.text.contains("hello") && quick.text.contains("oops"));
        let slow = run(
            Path::new("/bin/sh"),
            &["-c", "echo https://login.tailscale.com/f/serve?node=1; exec sleep 30"],
            Duration::from_secs(10),
            waits_for_admin,
        )?;
        assert!(slow.timed_out);
        assert_eq!(
            first_link(&slow.text).as_deref(),
            Some("https://login.tailscale.com/f/serve?node=1")
        );
        Ok(())
    }
}
