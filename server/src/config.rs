//! Runtime settings, read from environment variables. Secrets have no defaults.

use std::collections::BTreeSet;
use std::path::PathBuf;

use jiff::tz::TimeZone;

pub const MIN_TOKEN_LENGTH: usize = 32;
pub const DEFAULT_PORT: u16 = 8787;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ConfigError(pub String);

/// Everything a running hub needs to know.
#[derive(Clone, Debug)]
pub struct Settings {
    pub database: PathBuf,
    /// Bearer token for MCP clients. Empty disables it.
    pub mcp_token: String,
    /// IANA zone for "today", daily totals and meals logged without a UTC offset.
    pub timezone: String,
    zone: TimeZone,
    pub host: String,
    pub port: u16,
    /// Optional allowlist of Tailscale Serve identities (Tailscale-User-Login), lowercased. Empty disables the check.
    pub tailscale_logins: BTreeSet<String>,
    pub pairing_minutes: i64,
    /// Enables agent sign-in (OAuth) and the plugin marketplace, which both need the hub's public address.
    pub public_url: Option<String>,
}

impl Settings {
    /// Settings with defaults for everything but the database, the MCP token and the time zone.
    pub fn new(
        database: impl Into<PathBuf>,
        mcp_token: impl Into<String>,
        timezone: &str,
    ) -> Result<Settings, ConfigError> {
        Ok(Settings {
            database: database.into(),
            mcp_token: mcp_token.into(),
            timezone: timezone.to_string(),
            zone: zone(timezone)?,
            host: "127.0.0.1".into(),
            port: DEFAULT_PORT,
            tailscale_logins: BTreeSet::new(),
            pairing_minutes: 10,
            public_url: None,
        })
    }

    pub fn with_public_url(mut self, value: Option<&str>) -> Result<Settings, ConfigError> {
        self.public_url = public_url(value)?;
        Ok(self)
    }

    pub fn with_tailscale_logins<I: IntoIterator<Item = S>, S: AsRef<str>>(mut self, logins: I) -> Settings {
        self.tailscale_logins = logins
            .into_iter()
            .map(|login| login.as_ref().trim().to_lowercase())
            .filter(|login| !login.is_empty())
            .collect();
        self
    }

    pub fn zone(&self) -> &TimeZone {
        &self.zone
    }

    /// Read `RELAY_HUB_*` variables. `serve` needs an MCP token; the management commands do not.
    pub fn from_env(require_mcp_token: bool) -> Result<Settings, ConfigError> {
        Settings::from_lookup(require_mcp_token, |name| std::env::var(name).ok())
    }

    pub fn from_lookup(
        require_mcp_token: bool,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Result<Settings, ConfigError> {
        let token = secret("RELAY_HUB_MCP_TOKEN", &lookup)?.unwrap_or_default();
        if require_mcp_token && token.chars().count() < MIN_TOKEN_LENGTH {
            return Err(ConfigError(format!(
                "RELAY_HUB_MCP_TOKEN must be at least {MIN_TOKEN_LENGTH} characters. Generate one with: relay-hub generate-token"
            )));
        }
        let timezone = lookup("RELAY_HUB_TIMEZONE")
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "UTC".into());
        let database = lookup("RELAY_HUB_DATABASE")
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "relay-hub.sqlite3".into());
        let port = match lookup("RELAY_HUB_PORT").filter(|value| !value.is_empty()) {
            Some(value) => value
                .trim()
                .parse()
                .map_err(|_| ConfigError(format!("RELAY_HUB_PORT must be a port number, not {value:?}")))?,
            None => DEFAULT_PORT,
        };
        let pairing_minutes = match lookup("RELAY_HUB_PAIRING_MINUTES").filter(|value| !value.is_empty()) {
            Some(value) => value
                .trim()
                .parse::<i64>()
                .ok()
                .filter(|minutes| (1..=24 * 60).contains(minutes))
                .ok_or_else(|| {
                    ConfigError(format!(
                        "RELAY_HUB_PAIRING_MINUTES must be a number of minutes, not {value:?}"
                    ))
                })?,
            None => 10,
        };
        let logins = lookup("RELAY_HUB_TAILSCALE_LOGINS").unwrap_or_default();
        let mut settings = Settings::new(database, token, &timezone)?
            .with_public_url(lookup("RELAY_HUB_PUBLIC_URL").as_deref())?
            .with_tailscale_logins(logins.split(','));
        settings.host = lookup("RELAY_HUB_HOST")
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "127.0.0.1".into());
        settings.port = port;
        settings.pairing_minutes = pairing_minutes;
        Ok(settings)
    }
}

/// Read NAME, or the file named by NAME_FILE (Docker secrets).
fn secret(name: &str, lookup: &impl Fn(&str) -> Option<String>) -> Result<Option<String>, ConfigError> {
    let value = lookup(name).filter(|value| !value.is_empty());
    let path = lookup(&format!("{name}_FILE")).filter(|value| !value.is_empty());
    let value = match (value, path) {
        (Some(_), Some(_)) => return Err(ConfigError(format!("Set either {name} or {name}_FILE, not both"))),
        (Some(value), None) => Some(value),
        (None, Some(path)) => Some(
            std::fs::read_to_string(&path)
                .map_err(|error| ConfigError(format!("Could not read {name}_FILE ({path}): {error}")))?,
        ),
        (None, None) => None,
    };
    Ok(value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty()))
}

pub fn zone(name: &str) -> Result<TimeZone, ConfigError> {
    crate::time::zone(name).ok_or_else(|| ConfigError(format!("Unknown time zone {name:?}")))
}

/// The hub's address as browsers and agents reach it, such as `https://hub.tailnet.ts.net:8443`.
///
/// Must be an `https://` root address; plain `http://` is accepted for `localhost` and `127.0.0.1` only.
pub fn public_url(value: Option<&str>) -> Result<Option<String>, ConfigError> {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let https = || {
        ConfigError("RELAY_HUB_PUBLIC_URL must be an https:// address, such as https://hub.tailnet.ts.net:8443".into())
    };
    let rooted = || ConfigError("RELAY_HUB_PUBLIC_URL must be the hub's root address, without a path".into());
    let (scheme, rest) = value.split_once("://").ok_or_else(https)?;
    let scheme = scheme.to_ascii_lowercase();
    let netloc_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (netloc, tail) = rest.split_at(netloc_end);
    let host = host_of(netloc);
    let local = matches!(host.as_deref(), Some("localhost" | "127.0.0.1"));
    if host.as_deref().is_none_or(str::is_empty) || (scheme != "https" && !(scheme == "http" && local)) {
        return Err(https());
    }
    let (path, query_fragment) = tail.split_at(tail.find(['?', '#']).unwrap_or(tail.len()));
    // An empty query or fragment ("?" or "#" alone) is ignored, as Python's urlsplit does.
    let has_query_or_fragment = query_fragment.split(['?', '#']).any(|part| !part.is_empty());
    if !path.trim_matches('/').is_empty() || has_query_or_fragment || netloc.contains('@') {
        return Err(rooted());
    }
    Ok(Some(format!("{scheme}://{netloc}")))
}

/// The lowercased host of `user@host:port`, without brackets for IPv6.
fn host_of(netloc: &str) -> Option<String> {
    let host_port = netloc.rsplit('@').next()?;
    let host = if let Some(rest) = host_port.strip_prefix('[') {
        rest.split(']').next()?
    } else {
        host_port.split(':').next()?
    };
    Some(host.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_url_must_be_the_hubs_https_root() -> Result<(), ConfigError> {
        let public = "https://hub.tailnet.ts.net:8443";
        assert_eq!(
            public_url(Some("https://hub.tailnet.ts.net:8443/"))?.as_deref(),
            Some(public)
        );
        assert_eq!(
            public_url(Some("http://127.0.0.1:8787"))?.as_deref(),
            Some("http://127.0.0.1:8787")
        );
        assert_eq!(
            public_url(Some("http://localhost:8787"))?.as_deref(),
            Some("http://localhost:8787")
        );
        assert_eq!(public_url(None)?, None);
        assert_eq!(public_url(Some(""))?, None);
        for wrong in [
            "http://hub.tailnet.ts.net",
            "https://hub.tailnet.ts.net/relay",
            "hub.tailnet.ts.net",
            "ftp://x",
            "https://user@hub.tailnet.ts.net",
            "https://hub.tailnet.ts.net/?q=1",
        ] {
            assert!(public_url(Some(wrong)).is_err(), "{wrong}");
        }
        Ok(())
    }

    #[test]
    fn environment_is_read_like_the_python_hub() -> Result<(), ConfigError> {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| value.to_string())
            }
        };
        let settings = Settings::from_lookup(
            true,
            env(&[
                ("RELAY_HUB_MCP_TOKEN", "  mmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmm  "),
                ("RELAY_HUB_TIMEZONE", "Europe/Brussels"),
                ("RELAY_HUB_TAILSCALE_LOGINS", " Ben@GitHub , ,other@github"),
                ("RELAY_HUB_PORT", "9000"),
            ]),
        )?;
        assert_eq!(settings.mcp_token.len(), 40);
        assert_eq!(settings.timezone, "Europe/Brussels");
        assert_eq!(settings.port, 9000);
        assert_eq!(
            settings.tailscale_logins.iter().collect::<Vec<_>>(),
            ["ben@github", "other@github"]
        );
        assert_eq!(settings.database, PathBuf::from("relay-hub.sqlite3"));
        assert!(Settings::from_lookup(true, env(&[("RELAY_HUB_MCP_TOKEN", "short")])).is_err());
        assert!(Settings::from_lookup(false, env(&[])).is_ok());
        assert!(Settings::from_lookup(false, env(&[("RELAY_HUB_TIMEZONE", "Mars/Olympus")])).is_err());
        assert!(
            Settings::from_lookup(
                false,
                env(&[("RELAY_HUB_MCP_TOKEN", "x"), ("RELAY_HUB_MCP_TOKEN_FILE", "/x")])
            )
            .is_err()
        );
        Ok(())
    }
}
