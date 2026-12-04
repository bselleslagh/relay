//! Coding-agent plugin: a Claude Code and Codex marketplace that the hub serves itself, as a read-only Git
//! repository.
//!
//! `claude plugin install relay-hub --marketplace <hub>/agents.git` and `codex plugin marketplace add
//! <hub>/agents.git` clone it over Git's smart HTTP protocol. It holds one plugin with the hub's MCP server (signed
//! in with OAuth, so no secret is ever part of it) and a skill on using the tools well. The repository is built in
//! memory at startup with fixed commit metadata, so its commit only changes when its content does.

use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Write};

use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_ENCODING, CONTENT_TYPE, LOCATION, PRAGMA};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::ZlibEncoder;
use serde_json::{Value, json};
use sha1::{Digest as _, Sha1};
use sha2::Sha256;

use crate::app::AppState;
use crate::http::{BodyError, header, quote, read_body, text};

pub const PLUGIN: &str = "relay-hub";
pub const MARKETPLACE: &str = "relay-hub";
pub const REPOSITORY: &str = "/agents.git";
/// The environment variable clients without OAuth keep the token in. Never the secret itself.
pub const TOKEN_ENV: &str = "RELAY_HUB_MCP_TOKEN";
pub const DESCRIPTION: &str = "Ask about your activity, sleep, workouts, body measurements and nutrition, log meals \
     that Relay saves on your iPhone, and build custom dashboards for the desktop and iPhone apps. Served by your own Relay Hub.";
/// Fixed metadata keeps the commit id stable across restarts: 2026-01-01T00:00:00Z.
pub const COMMIT_TIME: i64 = 1_767_225_600;
pub const MAX_REQUEST_BYTES: usize = 1 << 20;
const AUTHOR: &str = "Relay Hub <relay-hub@localhost>";
const CAPABILITIES: &str =
    "multi_ack_detailed multi_ack side-band-64k side-band thin-pack ofs-delta no-progress shallow object-format=sha1";

/// Python's `json.dumps(value, indent=2)`, plus the trailing newline the plugin files end with.
fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

fn json_file(value: &Value) -> Vec<u8> {
    let mut text = pretty(value);
    text.push('\n');
    text.into_bytes()
}

/// One-click deep links and ready-to-copy configurations for MCP apps connecting to `mcp_url`.
pub fn mcp_install(mcp_url: &str) -> Value {
    let cursor_server = json!({"url": mcp_url});
    let cursor_b64 = STANDARD.encode(serde_json::to_string(&cursor_server).unwrap_or_default());
    let vscode_payload =
        serde_json::to_string(&json!({"name": PLUGIN, "type": "http", "url": mcp_url})).unwrap_or_default();
    let quoted_url = shell_quote(mcp_url);
    json!({
        "claude_code": {
            "command": format!("claude mcp add --transport http --scope user {PLUGIN} {quoted_url}"),
            "config": pretty(&json!({"mcpServers": {PLUGIN: {"type": "http", "url": mcp_url}}})),
        },
        "codex": {
            "command": format!("codex mcp add {PLUGIN} --url {quoted_url}"),
            "config": format!("[mcp_servers.{PLUGIN}]\nurl = \"{mcp_url}\""),
        },
        "antigravity": {
            "config": pretty(&json!({"mcpServers": {PLUGIN: {"url": mcp_url}}})),
        },
        "grok_bot": {
            "connectors_url": "https://grok.com/connectors",
            "command": format!("grok mcp add --transport http {PLUGIN} {quoted_url}"),
            "config": format!("[mcp_servers.{PLUGIN}]\nurl = \"{mcp_url}\""),
            "chat_prompt": format!("Add a custom MCP server named {PLUGIN} at {mcp_url}"),
        },
        "cursor": {
            "deeplink": format!("cursor://anysphere.cursor-deeplink/mcp/install?name={}&config={}", quote(PLUGIN), quote(&cursor_b64)),
            "config": pretty(&json!({"mcpServers": {PLUGIN: cursor_server}})),
        },
        "vscode": {
            "deeplink": format!("vscode:mcp/install?{}", quote(&vscode_payload)),
            "config": pretty(&json!({"servers": {PLUGIN: {"type": "http", "url": mcp_url}}})),
        },
        "gemini_cli": {
            "command": format!("gemini mcp add --transport http --scope user {PLUGIN} {quoted_url}"),
            "config": pretty(&json!({"mcpServers": {PLUGIN: {"httpUrl": mcp_url}}})),
        },
        "windsurf": {
            "config": pretty(&json!({"mcpServers": {PLUGIN: {"serverUrl": mcp_url}}})),
        },
        "claude_desktop": {
            "config": pretty(&json!({"mcpServers": {PLUGIN: {"command": "npx", "args": ["-y", "mcp-remote", mcp_url]}}})),
        },
        "mcp_json": {
            "config": pretty(&json!({"mcpServers": {PLUGIN: {"type": "http", "url": mcp_url}}})),
        },
    })
}

/// Claude Desktop launching a local `relay-hub mcp-stdio` (or the desktop app's equivalent): no Node.js needed.
pub fn claude_desktop_stdio(command: &[String]) -> String {
    let (program, args) = command
        .split_first()
        .map_or(("relay-hub", &[][..]), |(program, args)| (program.as_str(), args));
    pretty(&json!({"mcpServers": {PLUGIN: {"command": program, "args": args}}}))
}

/// Python's `shlex.quote`.
fn shell_quote(text: &str) -> String {
    let safe = !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"@%+=:,./-_".contains(&byte));
    if safe {
        text.to_string()
    } else {
        format!("'{}'", text.replace('\'', "'\"'\"'"))
    }
}

fn normalize_plugin_bytes(path: &str, bytes: &[u8]) -> Vec<u8> {
    if path.ends_with(".md") || path.ends_with(".json") || path.ends_with(".txt") {
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
                i += 1;
                continue;
            }
            out.push(bytes[i]);
            i += 1;
        }
        out
    } else {
        bytes.to_vec()
    }
}

/// Every file in the marketplace repository, by path.
pub fn plugin_files(public_url: &str) -> BTreeMap<String, Vec<u8>> {
    plugin_files_with_version(public_url, crate::VERSION)
}

fn plugin_files_with_version(public_url: &str, base_version: &str) -> BTreeMap<String, Vec<u8>> {
    let root = format!("plugins/{PLUGIN}");
    let mut content: BTreeMap<String, Vec<u8>> = crate::assets::PLUGIN
        .iter()
        .map(|(path, bytes)| (format!("{root}/{path}"), normalize_plugin_bytes(path, bytes)))
        .collect();
    content.insert(
        format!("{root}/assets/icon.png"),
        crate::assets::web("icon.png").unwrap_or_default().to_vec(),
    );
    content.insert(
        format!("{root}/.mcp.json"),
        json_file(&json!({"mcpServers": {PLUGIN: {"type": "http", "url": format!("{public_url}/mcp")}}})),
    );
    // The version follows the content, so agents pick up a changed skill or address when they update.
    let mut hasher = Sha256::new();
    for (path, data) in &content {
        hasher.update(path.as_bytes());
        hasher.update(data);
    }
    let digest = hex::encode(hasher.finalize());
    let version = format!("{base_version}+{}", &digest[..10]);
    let author = json!({"name": "Relay Hub"});
    let homepage = format!("{public_url}/#/hub/agents");
    content.insert(
        ".claude-plugin/marketplace.json".into(),
        json_file(&json!({
            "name": MARKETPLACE,
            "description": "Plugins served by your own Relay Hub.",
            "owner": author,
            "plugins": [{"name": PLUGIN, "source": format!("./{root}"), "description": DESCRIPTION}],
        })),
    );
    content.insert(
        ".agents/plugins/marketplace.json".into(),
        json_file(&json!({
            "name": MARKETPLACE,
            "interface": {"displayName": "Relay Hub"},
            "plugins": [{
                "name": PLUGIN,
                "source": {"source": "local", "path": format!("./{root}")},
                "policy": {"installation": "AVAILABLE", "authentication": "ON_INSTALL"},
                "category": "Productivity",
            }],
        })),
    );
    content.insert(
        format!("{root}/.claude-plugin/plugin.json"),
        json_file(&json!({
            "name": PLUGIN,
            "displayName": "Relay Hub",
            "version": version,
            "description": DESCRIPTION,
            "author": author,
            "homepage": homepage,
        })),
    );
    content.insert(
        format!("{root}/.codex-plugin/plugin.json"),
        json_file(&json!({
            "name": PLUGIN,
            "version": version,
            "description": DESCRIPTION,
            "author": author,
            "homepage": homepage,
            "skills": "./skills/",
            "mcpServers": "./.mcp.json",
            "interface": {
                "displayName": "Relay Hub",
                "shortDescription": "Your health data, custom dashboards and meal logging",
                "longDescription": DESCRIPTION,
                "developerName": "Relay Hub",
                "category": "Productivity",
                "websiteURL": homepage,
                "brandColor": "#87E8C2",
                "composerIcon": "./assets/icon.png",
                "logo": "./assets/icon.png",
            },
        })),
    );
    content
}

/// A Git object: its type code in pack files, and its content.
#[derive(Clone, Debug)]
struct Object {
    kind: u8,
    data: Vec<u8>,
}

const COMMIT: u8 = 1;
const TREE: u8 = 2;
const BLOB: u8 = 3;

fn object_id(kind: u8, data: &[u8]) -> [u8; 20] {
    let name = match kind {
        COMMIT => "commit",
        TREE => "tree",
        _ => "blob",
    };
    let mut hasher = Sha1::new();
    hasher.update(format!("{name} {}\0", data.len()).as_bytes());
    hasher.update(data);
    hasher.finalize().into()
}

/// A directory while the tree is being built.
#[derive(Default)]
struct Folder {
    files: BTreeMap<String, [u8; 20]>,
    folders: BTreeMap<String, Folder>,
}

/// The read-only repository: its precomputed pack file and the one commit `refs/heads/main` points at.
#[derive(Debug)]
pub struct Repository {
    pack: Vec<u8>,
    head: [u8; 20],
}

/// Collects objects once each while the repository is built.
#[derive(Default)]
struct Builder {
    objects: Vec<([u8; 20], Object)>,
    seen: HashSet<[u8; 20]>,
}

impl Builder {
    fn add(&mut self, kind: u8, data: Vec<u8>) -> [u8; 20] {
        let id = object_id(kind, &data);
        if self.seen.insert(id) {
            self.objects.push((id, Object { kind, data }));
        }
        id
    }

    fn tree(&mut self, folder: &Folder) -> [u8; 20] {
        // Git orders tree entries by name, comparing folder names as if they ended in "/".
        let mut entries: Vec<(String, &'static str, [u8; 20])> = Vec::new();
        for (name, child) in &folder.folders {
            entries.push((format!("{name}/"), "40000", self.tree(child)));
        }
        for (name, id) in &folder.files {
            entries.push((name.clone(), "100644", *id));
        }
        entries.sort_by(|left, right| left.0.as_bytes().cmp(right.0.as_bytes()));
        let mut data = Vec::new();
        for (sort_name, mode, id) in entries {
            let name = sort_name.trim_end_matches('/');
            data.extend_from_slice(format!("{mode} {name}\0").as_bytes());
            data.extend_from_slice(&id);
        }
        self.add(TREE, data)
    }
}

impl Repository {
    pub fn build(files: &BTreeMap<String, Vec<u8>>) -> Repository {
        let mut builder = Builder::default();
        let mut root = Folder::default();
        for (path, data) in files {
            let id = builder.add(BLOB, data.clone());
            let mut parts: Vec<&str> = path.split('/').collect();
            let Some(name) = parts.pop() else { continue };
            let mut folder = &mut root;
            for part in parts {
                folder = folder.folders.entry(part.to_string()).or_default();
            }
            folder.files.insert(name.to_string(), id);
        }
        let tree = builder.tree(&root);
        let commit = format!(
            "tree {}\nauthor {AUTHOR} {COMMIT_TIME} +0000\ncommitter {AUTHOR} {COMMIT_TIME} +0000\n\nRelay Hub plugins\n",
            hex::encode(tree)
        );
        let head = builder.add(COMMIT, commit.into_bytes());
        let pack = build_pack(&builder.objects);
        Repository { pack, head }
    }

    pub fn head(&self) -> String {
        hex::encode(self.head)
    }

    fn pack(&self) -> &[u8] {
        &self.pack
    }

    /// `GET info/refs?service=git-upload-pack`: the service banner, then HEAD and main.
    pub fn advertisement(&self) -> Vec<u8> {
        let head = self.head();
        let mut out = Vec::new();
        pkt_line(&mut out, b"# service=git-upload-pack\n");
        out.extend_from_slice(b"0000");
        let agent = format!("agent=relay-hub/{}", crate::VERSION);
        pkt_line(
            &mut out,
            format!("{head} HEAD\0{CAPABILITIES} symref=HEAD:refs/heads/main {agent}\n").as_bytes(),
        );
        pkt_line(&mut out, format!("{head} refs/heads/main\n").as_bytes());
        out.extend_from_slice(b"0000");
        out
    }

    /// `POST git-upload-pack`, stateless: answer one round of wants, haves and depth, and send the pack once the
    /// client is done.
    pub fn upload_pack(&self, request: &[u8]) -> Result<Vec<u8>, String> {
        let mut lines = parse_pkt_lines(request)?.into_iter().peekable();
        let head = self.head();
        let mut wants: Vec<String> = Vec::new();
        let mut capabilities: HashSet<String> = HashSet::new();
        let mut depth: Option<u32> = None;
        let mut client_shallow: HashSet<String> = HashSet::new();
        // The first section, up to a flush: wants, the client's shallow commits and depth limits.
        while let Some(Some(line)) = lines.next() {
            let line = line.trim_end_matches('\n');
            if let Some(rest) = line.strip_prefix("want ") {
                let mut parts = rest.split(' ');
                let id = parts.next().unwrap_or_default();
                if wants.is_empty() {
                    capabilities.extend(parts.map(str::to_string));
                }
                if id != head {
                    return Err(format!("want {id} not valid"));
                }
                wants.push(id.to_string());
            } else if let Some(id) = line.strip_prefix("shallow ") {
                client_shallow.insert(id.to_string());
            } else if let Some(count) = line.strip_prefix("deepen ") {
                depth = Some(count.trim().parse().map_err(|_| format!("Invalid deepen: {count}"))?);
            } else if line.starts_with("deepen-since ") || line.starts_with("deepen-not ") {
                // One commit without parents: any depth limit leaves the same history.
                depth = Some(depth.unwrap_or(1));
            } else if !line.is_empty() && !line.starts_with("filter ") {
                return Err(format!("Unexpected line: {line}"));
            }
        }
        let mut out = Vec::new();
        if wants.is_empty() {
            // Nothing wanted: an empty negotiation, as Git sends when the client is up to date.
            return Ok(out);
        }
        if depth.is_some() {
            // The single commit is the shallow boundary.
            if !client_shallow.contains(&head) {
                pkt_line(&mut out, format!("shallow {head}").as_bytes());
            }
            out.extend_from_slice(b"0000");
        }
        // A stateless client reads the shallow list on its own before it sends haves or "done", as git
        // upload-pack allows: the request ends right after the first section.
        if lines.peek().is_none() {
            return Ok(out);
        }
        let multi_ack = capabilities.contains("multi_ack") || capabilities.contains("multi_ack_detailed");
        let detailed = capabilities.contains("multi_ack_detailed");
        let mut common = false;
        // One round of haves, ended by a flush (more rounds follow in later requests) or by "done".
        loop {
            match lines.next() {
                Some(Some(line)) => {
                    let line = line.trim_end_matches('\n');
                    if line == "done" {
                        break;
                    }
                    let Some(id) = line.strip_prefix("have ") else {
                        return Err(format!("Unexpected line: {line}"));
                    };
                    if id == head {
                        if !common && !multi_ack {
                            pkt_line(&mut out, format!("ACK {head}\n").as_bytes());
                        } else if multi_ack {
                            let kind = if detailed { "common" } else { "continue" };
                            pkt_line(&mut out, format!("ACK {head} {kind}\n").as_bytes());
                        }
                        common = true;
                    }
                }
                None | Some(None) => {
                    if !common || multi_ack {
                        pkt_line(&mut out, b"NAK\n");
                    }
                    return Ok(out);
                }
            }
        }
        if !common {
            pkt_line(&mut out, b"NAK\n");
        } else if multi_ack {
            pkt_line(&mut out, format!("ACK {head}\n").as_bytes());
        }
        let empty;
        let pack: &[u8] = if common {
            empty = empty_pack();
            &empty
        } else {
            self.pack()
        };
        if capabilities.contains("side-band-64k") || capabilities.contains("side-band") {
            let chunk = if capabilities.contains("side-band-64k") {
                65_515
            } else {
                995
            };
            for part in pack.chunks(chunk) {
                let mut data = Vec::with_capacity(part.len() + 1);
                data.push(1);
                data.extend_from_slice(part);
                pkt_line(&mut out, &data);
            }
            out.extend_from_slice(b"0000");
        } else {
            out.extend_from_slice(pack);
        }
        Ok(out)
    }
}

/// Build the immutable pack file with every object: version 2, undeltified, zlib-compressed, with its SHA-1 trailer.
fn build_pack(objects: &[([u8; 20], Object)]) -> Vec<u8> {
    let mut pack = Vec::new();
    pack.extend_from_slice(b"PACK");
    pack.extend_from_slice(&2u32.to_be_bytes());
    pack.extend_from_slice(&(objects.len() as u32).to_be_bytes());
    for (_, object) in objects {
        let mut size = object.data.len();
        let mut byte = (object.kind << 4) | (size & 0x0f) as u8;
        size >>= 4;
        while size > 0 {
            pack.push(byte | 0x80);
            byte = (size & 0x7f) as u8;
            size >>= 7;
        }
        pack.push(byte);
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        // Writing to a Vec cannot fail.
        let _ = encoder.write_all(&object.data);
        pack.extend_from_slice(&encoder.finish().unwrap_or_default());
    }
    let trailer: [u8; 20] = Sha1::digest(&pack).into();
    pack.extend_from_slice(&trailer);
    pack
}

fn empty_pack() -> Vec<u8> {
    let mut pack = Vec::new();
    pack.extend_from_slice(b"PACK");
    pack.extend_from_slice(&2u32.to_be_bytes());
    pack.extend_from_slice(&0u32.to_be_bytes());
    let trailer: [u8; 20] = Sha1::digest(&pack).into();
    pack.extend_from_slice(&trailer);
    pack
}

fn pkt_line(out: &mut Vec<u8>, data: &[u8]) {
    out.extend_from_slice(format!("{:04x}", data.len() + 4).as_bytes());
    out.extend_from_slice(data);
}

/// Split a request into pkt-lines; `None` marks a flush packet.
fn parse_pkt_lines(data: &[u8]) -> Result<Vec<Option<String>>, String> {
    if data.is_empty() {
        return Err("The remote server unexpectedly closed the connection.".into());
    }
    let mut lines = Vec::new();
    let mut position = 0;
    while position < data.len() {
        let prefix = data
            .get(position..position + 4)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .ok_or_else(|| "Invalid pkt-line length prefix".to_string())?;
        let length =
            usize::from_str_radix(prefix, 16).map_err(|_| format!("Invalid pkt-line length prefix: {prefix:?}"))?;
        if length == 0 {
            lines.push(None);
            position += 4;
            continue;
        }
        if length < 4 || position + length > data.len() {
            return Err(format!("Invalid pkt-line length: {length}"));
        }
        let payload = &data[position + 4..position + length];
        lines.push(Some(String::from_utf8_lossy(payload).into_owned()));
        position += length;
    }
    Ok(lines)
}

/// Git compresses large requests. Refuse anything that inflates past the limit.
fn inflate(body: &[u8]) -> Result<Vec<u8>, ()> {
    let mut data = Vec::new();
    GzDecoder::new(body)
        .take(MAX_REQUEST_BYTES as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| ())?;
    if data.len() > MAX_REQUEST_BYTES {
        return Err(());
    }
    Ok(data)
}

fn no_cache(mut response: Response, content_type: &'static str) -> Response {
    let headers = response.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(
        CACHE_CONTROL,
        HeaderValue::from_static("no-cache, max-age=0, must-revalidate"),
    );
    headers.insert(PRAGMA, HeaderValue::from_static("no-cache"));
    response
}

/// Someone opened the clone address in a browser: show the install page instead.
pub async fn landing(State(state): State<AppState>) -> Response {
    if state.repository.is_none() {
        return crate::http::not_found();
    }
    let mut response = StatusCode::SEE_OTHER.into_response();
    response
        .headers_mut()
        .insert(LOCATION, HeaderValue::from_static("/#/hub/agents"));
    response
}

pub async fn refs(State(state): State<AppState>, Query(query): Query<Vec<(String, String)>>) -> Response {
    let Some(repository) = state.repository.clone() else {
        return crate::http::not_found();
    };
    let service = query
        .iter()
        .find(|(key, _)| key == "service")
        .map(|(_, value)| value.as_str());
    if service != Some("git-upload-pack") {
        return text(StatusCode::FORBIDDEN, "Clone this repository with git.");
    }
    no_cache(
        repository.advertisement().into_response(),
        "application/x-git-upload-pack-advertisement",
    )
}

pub async fn upload_pack(State(state): State<AppState>, headers: HeaderMap, body: Body) -> Response {
    let Some(repository) = state.repository.clone() else {
        return crate::http::not_found();
    };
    if header(&headers, CONTENT_TYPE.as_str()) != Some("application/x-git-upload-pack-request") {
        return text(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Expected a git upload-pack request.",
        );
    }
    let body = match read_body(&headers, body, MAX_REQUEST_BYTES).await {
        Ok(body) => body,
        Err(BodyError::TooLarge) => return text(StatusCode::PAYLOAD_TOO_LARGE, "Request is too large."),
        Err(BodyError::Unreadable) => return text(StatusCode::BAD_REQUEST, "Request is too large or corrupt."),
    };
    let data = if header(&headers, CONTENT_ENCODING.as_str()) == Some("gzip") {
        match inflate(&body) {
            Ok(data) => data,
            Err(()) => return text(StatusCode::BAD_REQUEST, "Request is too large or corrupt."),
        }
    } else {
        body.to_vec()
    };
    match crate::app::blocking(move || repository.upload_pack(&data)).await {
        Ok(Ok(result)) => no_cache(result.into_response(), "application/x-git-upload-pack-result"),
        Ok(Err(problem)) => text(StatusCode::BAD_REQUEST, format!("Git request refused: {problem}")),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PUBLIC: &str = "https://hub.tailnet.ts.net:8443";

    #[test]
    fn the_repository_commit_is_deterministic_and_varies_by_address() {
        let first = Repository::build(&plugin_files_with_version(PUBLIC, "0.1.0")).head();
        let second = Repository::build(&plugin_files_with_version(PUBLIC, "0.1.0")).head();
        let local = Repository::build(&plugin_files_with_version("http://127.0.0.1:8787", "0.1.0")).head();
        assert_eq!(first, second);
        assert_eq!(first.len(), 40);
        assert_ne!(first, local);
    }

    #[test]
    fn plugin_files_point_agents_at_this_hub() {
        let files = plugin_files(PUBLIC);
        let root = "plugins/relay-hub";
        let read = |path: &str| -> Value {
            files
                .get(path)
                .and_then(|bytes| serde_json::from_slice(bytes).ok())
                .unwrap_or(Value::Null)
        };
        assert_eq!(
            read(&format!("{root}/.mcp.json")),
            json!({"mcpServers": {"relay-hub": {"type": "http", "url": format!("{PUBLIC}/mcp")}}})
        );
        let claude = read(".claude-plugin/marketplace.json");
        let codex = read(".agents/plugins/marketplace.json");
        assert_eq!(claude["name"], "relay-hub");
        assert_eq!(codex["name"], "relay-hub");
        assert_eq!(claude["plugins"][0]["source"], format!("./{root}"));
        assert_eq!(codex["plugins"][0]["source"]["path"], format!("./{root}"));
        let claude_manifest = read(&format!("{root}/.claude-plugin/plugin.json"));
        let codex_manifest = read(&format!("{root}/.codex-plugin/plugin.json"));
        assert_eq!(claude_manifest["version"], codex_manifest["version"]);
        assert!(
            claude_manifest["version"]
                .as_str()
                .is_some_and(|v| v.starts_with(&format!("{}+", crate::VERSION)))
        );
        assert_eq!(codex_manifest["mcpServers"], "./.mcp.json");
        assert_eq!(codex_manifest["skills"], "./skills/");
        let skill = String::from_utf8_lossy(
            files
                .get(&format!("{root}/skills/health/SKILL.md"))
                .map_or(&[][..], Vec::as_slice),
        )
        .into_owned();
        assert!(skill.starts_with("---\nname: health\ndescription: "));
        let dashboards_skill = String::from_utf8_lossy(
            files
                .get(&format!("{root}/skills/dashboards/SKILL.md"))
                .map_or(&[][..], Vec::as_slice),
        )
        .into_owned();
        assert!(dashboards_skill.starts_with("---\nname: dashboards\ndescription: "));
        let everything: Vec<u8> = files.values().flatten().copied().collect();
        let contains = |needle: &[u8]| everything.windows(needle.len()).any(|window| window == needle);
        assert!(!contains(b"Bearer"));
        assert!(!contains(b"Apple Health"));
        let other = plugin_files("https://other.tailnet.ts.net");
        assert_ne!(
            other.get(&format!("{root}/.claude-plugin/plugin.json")),
            files.get(&format!("{root}/.claude-plugin/plugin.json"))
        );
    }

    #[test]
    fn install_links_and_configs() {
        let install = mcp_install("https://hub.tailnet.ts.net:8443/mcp");
        assert_eq!(
            install["cursor"]["deeplink"],
            "cursor://anysphere.cursor-deeplink/mcp/install?name=relay-hub&config=eyJ1cmwiOiJodHRwczovL2h1Yi50YWlsbmV0LnRzLm5ldDo4NDQzL21jcCJ9"
        );
        assert_eq!(
            install["vscode"]["deeplink"],
            "vscode:mcp/install?%7B%22name%22%3A%22relay-hub%22%2C%22type%22%3A%22http%22%2C%22url%22%3A%22https%3A%2F%2Fhub.tailnet.ts.net%3A8443%2Fmcp%22%7D"
        );
        assert_eq!(
            install["cursor"]["config"],
            "{\n  \"mcpServers\": {\n    \"relay-hub\": {\n      \"url\": \"https://hub.tailnet.ts.net:8443/mcp\"\n    }\n  }\n}"
        );
        assert_eq!(shell_quote("https://x/mcp"), "https://x/mcp");
        assert_eq!(shell_quote("a b"), "'a b'");
    }

    #[test]
    fn stateless_shallow_clones_get_the_shallow_list_first() {
        let repository = Repository::build(&plugin_files(PUBLIC));
        let head = repository.head();
        let mut first = Vec::new();
        pkt_line(
            &mut first,
            format!("want {head} multi_ack_detailed side-band-64k\n").as_bytes(),
        );
        pkt_line(&mut first, b"deepen 1\n");
        first.extend_from_slice(b"0000");
        // Git's first request ends after the depth: only the shallow list comes back, no NAK and no pack.
        assert_eq!(
            repository.upload_pack(&first),
            Ok(format!("0034shallow {head}0000").into_bytes())
        );
        // A round of unknown haves without "done" gets a NAK and waits for more.
        let mut round = first.clone();
        pkt_line(&mut round, format!("have {}\n", "1".repeat(40)).as_bytes());
        round.extend_from_slice(b"0000");
        assert_eq!(
            repository.upload_pack(&round),
            Ok(format!("0034shallow {head}00000008NAK\n").into_bytes())
        );
        // "done" brings the pack.
        let mut done = first;
        pkt_line(&mut done, b"done\n");
        let response = repository.upload_pack(&done).unwrap_or_default();
        assert!(response.starts_with(format!("0034shallow {head}00000008NAK\n").as_bytes()));
        assert!(response.windows(5).any(|window| window == b"\x01PACK"));
    }

    #[test]
    fn upload_pack_refuses_garbage_and_unknown_wants() {
        let repository = Repository::build(&plugin_files(PUBLIC));
        assert!(repository.upload_pack(b"").is_err());
        assert!(repository.upload_pack(b"garbage").is_err());
        assert_eq!(repository.upload_pack(b"0000"), Ok(Vec::new()));
        let mut request = Vec::new();
        pkt_line(
            &mut request,
            format!("want {} side-band-64k\n", "2".repeat(40)).as_bytes(),
        );
        request.extend_from_slice(b"0000");
        pkt_line(&mut request, b"done\n");
        assert!(repository.upload_pack(&request).is_err());
    }
}
