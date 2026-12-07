//! User settings, kept in %APPDATA%\ShareNet\settings.json.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Settings {
    /// when the phone link drops by itself, cut the PC's internet instead of leaking the real IP
    pub kill_switch: bool,
    /// carry UDP (games, calls, QUIC) through the phone as well
    pub udp: bool,
    /// data cap in MB, 0 = off
    pub cap_mb: u64,
    /// bytes used so far, across connections, until the user resets it
    pub used_bytes: u64,
    /// programs that are cut off from the internet while ShareNet is connected
    pub blocked_apps: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            kill_switch: false,
            udp: true,
            cap_mb: 0,
            used_bytes: 0,
            blocked_apps: Vec::new(),
        }
    }
}

pub fn data_dir() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA").or_else(|| std::env::var_os("HOME"))?;
    Some(PathBuf::from(base).join("ShareNet"))
}

fn file() -> Option<PathBuf> {
    Some(data_dir()?.join("settings.json"))
}

pub fn load() -> Settings {
    file()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn save(s: &Settings) {
    let Some(p) = file() else { return };
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(t) = serde_json::to_string_pretty(s) {
        let _ = std::fs::write(p, t);
    }
}

/// Cap presets offered in the settings screen (MB). 0 = off.
pub const CAPS_MB: [u64; 8] = [0, 500, 1024, 2048, 5120, 10240, 20480, 51200];

pub fn cap_index(mb: u64) -> usize {
    CAPS_MB
        .iter()
        .position(|&c| c >= mb)
        .unwrap_or(CAPS_MB.len() - 1)
}

pub fn cap_label(mb: u64) -> String {
    if mb == 0 {
        "خاموش".to_string()
    } else if mb < 1024 {
        format!("{mb} MB")
    } else {
        format!("{} GB", mb / 1024)
    }
}
