//! Files embedded at compile time from `server/web` (the web UI) and `server/plugin` (the coding-agent plugin).

include!(concat!(env!("OUT_DIR"), "/assets.rs"));

/// One web UI file by name, such as `icon.png`.
pub fn web(name: &str) -> Option<&'static [u8]> {
    WEB.iter().find(|(path, _)| *path == name).map(|(_, bytes)| *bytes)
}
