//! "Follow the phone's country": while connected, the PC's time zone is switched to the zone of
//! the country the internet sees us in (so Windows, browsers and every program that reads the
//! system clock show the local date and time of that country). The real zone is put back on
//! disconnect, on exit, and on the next start if the app was killed in between.
//!
//! The UTC clock itself is never touched: only the zone changes, so certificates, logins and
//! two-factor codes keep working.

use crate::settings::Settings;
use crate::tzmap::MAP;
use std::process::Command;

const AUTO_KEY: &str = r"HKLM\SYSTEM\CurrentControlSet\Services\tzautoupdate";

/// Old/new spellings of the same zone (the table has one of them, ip-api.com may send the other).
const ALIASES: &[(&str, &str)] = &[
    ("Europe/Kiev", "Europe/Kyiv"),
    ("Asia/Calcutta", "Asia/Kolkata"),
    ("Asia/Katmandu", "Asia/Kathmandu"),
    ("Asia/Rangoon", "Asia/Yangon"),
    ("Asia/Saigon", "Asia/Ho_Chi_Minh"),
    ("America/Buenos_Aires", "America/Argentina/Buenos_Aires"),
    ("Atlantic/Faeroe", "Atlantic/Faroe"),
    ("Pacific/Truk", "Pacific/Chuuk"),
];

/// Windows time zone id for an IANA name like "Europe/Berlin".
pub fn windows_id(iana: &str) -> Option<&'static str> {
    let find = |n: &str| MAP.binary_search_by(|(k, _)| (*k).cmp(n)).ok().map(|i| MAP[i].1);
    find(iana).or_else(|| {
        ALIASES.iter().find_map(|(a, b)| {
            if *a == iana {
                find(b)
            } else if *b == iana {
                find(a)
            } else {
                None
            }
        })
    })
}

/// An IANA name from the internet: letters, digits and `/ _ + -` only, and not absurdly long.
pub fn clean_iana(s: &str) -> Option<String> {
    let s = s.trim();
    let ok = !s.is_empty()
        && s.len() <= 60
        && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '+' | '-'));
    ok.then(|| s.to_string())
}

fn run(prog: &str, args: &[&str]) -> Option<String> {
    let mut c = Command::new(prog);
    crate::hide(&mut c);
    let out = c.args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The zone Windows uses right now (`tzutil /g`).
pub fn current() -> Option<String> {
    run("tzutil", &["/g"]).filter(|s| !s.is_empty())
}

fn set(id: &str) -> bool {
    run("tzutil", &["/s", id]).is_some()
}

/// The `Start` value of the "Auto Time Zone Updater" service (3 = manual, 4 = disabled).
fn auto_start() -> Option<u32> {
    let t = run("reg", &["query", AUTO_KEY, "/v", "Start"])?;
    let last = t.split_whitespace().last()?;
    u32::from_str_radix(last.trim_start_matches("0x"), 16).ok()
}

fn set_auto_start(v: u32) -> bool {
    run("reg", &["add", AUTO_KEY, "/v", "Start", "/t", "REG_DWORD", "/d", &v.to_string(), "/f"]).is_some()
}

/// Switch the PC to `iana`'s zone. Remembers the original zone in `cfg` (the caller saves it).
/// Returns the Windows zone id that is active now.
pub fn apply(cfg: &mut Settings, iana: &str) -> Result<String, String> {
    let id = windows_id(iana).ok_or_else(|| format!("منطقه‌ی زمانی {iana} برای ویندوز شناخته نشد"))?;
    if cfg.tz_orig.is_empty() {
        // first change of this session: remember what to put back
        cfg.tz_orig = current().ok_or("منطقه‌ی زمانی فعلی ویندوز خونده نشد (برنامه رو با Admin باز کن)")?;
        cfg.tz_auto_orig = auto_start().map(|v| v as i64).unwrap_or(-1);
    }
    // "Set time zone automatically" would switch it back by location: park the service
    if cfg.tz_auto_orig >= 0 && cfg.tz_auto_orig != 4 {
        set_auto_start(4);
    }
    if current().as_deref() != Some(id) && !set(id) {
        return Err("تغییر منطقه‌ی زمانی ممکن نشد (برنامه باید با Admin اجرا بشه)".to_string());
    }
    Ok(id.to_string())
}

/// Put the original zone (and the automatic-zone service) back, if we changed them.
pub fn restore(cfg: &mut Settings) {
    if cfg.tz_orig.is_empty() {
        return;
    }
    let ok = set(&cfg.tz_orig);
    if cfg.tz_auto_orig >= 0 && cfg.tz_auto_orig != 4 {
        set_auto_start(cfg.tz_auto_orig as u32);
    }
    if ok || current().as_deref() == Some(cfg.tz_orig.as_str()) {
        cfg.tz_orig.clear();
        cfg.tz_auto_orig = -1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_is_sorted_for_binary_search() {
        assert!(MAP.windows(2).all(|w| w[0].0 < w[1].0));
    }

    #[test]
    fn known_zones() {
        assert_eq!(windows_id("Europe/Berlin"), Some("W. Europe Standard Time"));
        assert_eq!(windows_id("Asia/Tehran"), Some("Iran Standard Time"));
        assert_eq!(windows_id("Europe/Kiev"), windows_id("Europe/Kyiv"));
        assert_eq!(windows_id("Mars/Base"), None);
    }

    #[test]
    fn iana_is_cleaned() {
        assert_eq!(clean_iana(" America/New_York "), Some("America/New_York".into()));
        assert_eq!(clean_iana("a b; rm -rf"), None);
        assert_eq!(clean_iana(""), None);
    }
}
