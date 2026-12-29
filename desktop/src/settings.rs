//! User settings, kept in %APPDATA%\ShareNet\settings.json.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Settings {
    /// when the phone link drops by itself, cut the PC's internet instead of leaking the real IP
    pub kill_switch: bool,
    pub sources: std::collections::HashMap<String, Source>,
    pub profile: u8,
    /// carry UDP (games, calls, QUIC) through the phone as well
    pub udp: bool,
    /// data cap in MB, 0 = off
    pub cap_mb: u64,
    /// bytes used so far, across connections, until the user resets it
    pub used_bytes: u64,
    /// the program list used by `split_mode` (full paths to .exe files)
    pub blocked_apps: Vec<String>,
    /// 0 = everything through the phone, 1 = only the listed programs through the phone,
    /// 2 = everything except the listed programs, 3 = the listed programs get no internet at all
    pub split_mode: u8,
    /// which way the list works when split tunneling is on: 1 = only these, 2 = all except these
    pub split_pref: u8,
    /// several phones: keep each site on the same phone (the same IP), instead of the fastest spread
    pub pool_sticky: bool,
    /// show which program uses which phone (needs the sing-box engine, also with one phone)
    pub app_monitor: bool,
    /// default folder for downloads ("" = the Downloads folder)
    pub dl_dir: String,
    /// put every download in a folder for its kind (Music, Videos, Pictures, Files, Other)
    pub dl_sort: bool,
    /// 0 = all phones work on one file at a time, 1 = every phone takes a different file
    pub dl_mode: u8,
    /// "same country as the IP" mode: time zone, language, region, WebRTC, DNS, IPv6, location
    #[serde(alias = "sync_tz")]
    pub geo_mode: bool,
    /// the mode changed something on the PC that has not been undone yet
    pub geo_active: bool,
    /// registry entries the mode created ("V|key|name" or "K|key"), deleted again on restore
    pub geo_regs: Vec<String>,
    /// Windows region format and home location before the mode changed them ("" = untouched)
    pub culture_orig: String,
    pub geoid_orig: i64,
    /// Windows zone id to put back ("" = we have not changed anything)
    pub tz_orig: String,
    /// original `Start` of the automatic time zone service (-1 = unknown / not touched)
    pub tz_auto_orig: i64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            kill_switch: false,
            sources: Default::default(),
            profile: 0,
            udp: true,
            cap_mb: 0,
            used_bytes: 0,
            blocked_apps: Vec::new(),
            split_mode: 0,
            split_pref: 1,
            pool_sticky: false,
            app_monitor: false,
            dl_dir: String::new(),
            dl_sort: false,
            dl_mode: 0,
            geo_mode: false,
            geo_active: false,
            geo_regs: Vec::new(),
            culture_orig: String::new(),
            geoid_orig: -1,
            tz_orig: String::new(),
            tz_auto_orig: -1,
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
    let mut s: Settings = file()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    // the old "block these programs" mode is gone from the UI
    if s.split_mode == 3 {
        s.split_mode = 0;
    }
    if s.dl_mode > 1 {
        s.dl_mode = 0;
    }
    if s.split_pref != 1 && s.split_pref != 2 {
        s.split_pref = if s.split_mode == 2 { 2 } else { 1 };
    }
    s
}

pub fn save(s: &Settings) {
    let Some(p) = file() else { return };
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(t) = serde_json::to_string_pretty(s) {
        // write next to the file and rename over it, so a crash or power loss in the middle of a
        // save can never leave a half-written settings.json (which would reset every setting)
        let tmp = p.with_extension("json.tmp");
        if std::fs::write(&tmp, &t).is_ok() {
            if std::fs::rename(&tmp, &p).is_err() {
                let _ = std::fs::write(&p, &t);
                let _ = std::fs::remove_file(&tmp);
            }
        } else {
            let _ = std::fs::write(&p, &t);
        }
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

pub fn split_mode_text(m: u8) -> &'static str {
    match m {
        1 => "فقط برنامه‌های انتخابی از گوشی",
        2 => "همه به جز برنامه‌های انتخابی",
        3 => "برنامه‌های انتخابی بی‌اینترنت",
        _ => "همه برنامه‌ها از گوشی",
    }
}

pub fn split_mode_desc(m: u8) -> &'static str {
    match m {
        1 => "فقط برنامه‌های لیست از اینترنت گوشی استفاده می‌کنن. بقیه از اینترنت خود PC می‌رن (اگه PC اینترنتی نداشته باشه، بی‌اینترنت می‌مونن).",
        2 => "برنامه‌های لیست از اینترنت گوشی استفاده نمی‌کنن و مستقیم از اینترنت خود PC می‌رن. بقیه از گوشی.",
        3 => "همه از گوشی می‌رن، ولی برنامه‌های لیست کلاً اینترنت ندارن (با Windows Firewall بسته می‌شن).",
        _ => "هیچ فیلتری نیست و کل ترافیک PC از گوشی رد می‌شه.",
    }
}


#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Source {
    pub enabled: Option<bool>,
    pub weight: u32,
    pub cap_mb: u64,
    pub used: u64,
}

impl Default for Source {
    fn default() -> Self {
        Self { enabled: None, weight: 100, cap_mb: 0, used: 0 }
    }
}

impl Settings {
    pub fn source(&self, id: &str) -> Source {
        self.sources.get(id).cloned().unwrap_or_default()
    }

    pub fn selected(&self, id: &str) -> bool {
        self.sources.get(id).and_then(|s| s.enabled).unwrap_or(!id.starts_with("win:"))
    }
}
