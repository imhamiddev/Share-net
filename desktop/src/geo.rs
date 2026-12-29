//! "Same country as the IP" mode: besides the time zone (see tz.rs) everything a site or browser
//! can read from the PC and that would not match the phone's country is lined up with it, and the
//! leaks that would show the real country are closed. Every change is written down in the
//! settings, so it is undone on disconnect, on exit and (after a crash) on the next start.
//!
//!  * IPv6 to the internet is blocked (the phone only carries IPv4)
//!  * Windows' "smart" name resolution (asks every network card's DNS in parallel) is turned off
//!    and the DNS cache is flushed, so no answer picked for the real country is reused
//!  * Chrome / Edge / Brave (policies): WebRTC shows only the tunnel address, the browser language
//!    list follows the country, sites cannot ask for the location
//!  * Firefox (policies, best effort): the same three
//!  * Windows: location service off, region + number/date formats of the country
//!  * the clock is re-synced

use crate::settings::Settings;
use std::process::Command;

/// ISO country code -> Windows/browser locale. The language list is derived from it.
const LOCALES: &[(&str, &str)] = &[
    ("ae", "ar-AE"), ("am", "hy-AM"), ("ar", "es-AR"), ("at", "de-AT"), ("au", "en-AU"),
    ("az", "az-Latn-AZ"), ("be", "nl-BE"), ("bg", "bg-BG"), ("br", "pt-BR"), ("by", "be-BY"),
    ("ca", "en-CA"), ("ch", "de-CH"), ("cl", "es-CL"), ("cn", "zh-CN"), ("co", "es-CO"),
    ("cy", "el-CY"), ("cz", "cs-CZ"), ("de", "de-DE"), ("dk", "da-DK"), ("ee", "et-EE"),
    ("eg", "ar-EG"), ("es", "es-ES"), ("fi", "fi-FI"), ("fr", "fr-FR"), ("gb", "en-GB"),
    ("ge", "ka-GE"), ("gr", "el-GR"), ("hk", "zh-HK"), ("hr", "hr-HR"), ("hu", "hu-HU"),
    ("id", "id-ID"), ("ie", "en-IE"), ("il", "he-IL"), ("in", "en-IN"), ("iq", "ar-IQ"),
    ("ir", "fa-IR"), ("is", "is-IS"), ("it", "it-IT"), ("jo", "ar-JO"), ("jp", "ja-JP"),
    ("kg", "ky-KG"), ("kr", "ko-KR"), ("kw", "ar-KW"), ("kz", "kk-KZ"), ("lt", "lt-LT"),
    ("lu", "fr-LU"), ("lv", "lv-LV"), ("md", "ro-MD"), ("mx", "es-MX"), ("my", "ms-MY"),
    ("nl", "nl-NL"), ("no", "nb-NO"), ("nz", "en-NZ"), ("pe", "es-PE"), ("ph", "en-PH"),
    ("pk", "ur-PK"), ("pl", "pl-PL"), ("pt", "pt-PT"), ("qa", "ar-QA"), ("ro", "ro-RO"),
    ("rs", "sr-Latn-RS"), ("ru", "ru-RU"), ("sa", "ar-SA"), ("se", "sv-SE"), ("sg", "en-SG"),
    ("si", "sl-SI"), ("sk", "sk-SK"), ("th", "th-TH"), ("tr", "tr-TR"), ("tw", "zh-TW"),
    ("ua", "uk-UA"), ("us", "en-US"), ("uz", "uz-Latn-UZ"), ("vn", "vi-VN"), ("za", "en-ZA"),
];

pub fn locale_for(cc: &str) -> Option<&'static str> {
    let cc = cc.to_ascii_lowercase();
    LOCALES.iter().find(|(c, _)| *c == cc).map(|(_, l)| *l)
}

/// What a browser in that country would send, most wanted first ("de-DE", "de", "en-US", "en").
pub fn language_list(locale: &str) -> Vec<String> {
    let base = locale.split('-').next().unwrap_or(locale).to_string();
    let mut v = vec![locale.to_string()];
    if base != locale {
        v.push(base.clone());
    }
    if base != "en" {
        v.push("en-US".into());
        v.push("en".into());
    }
    v
}

fn run(prog: &str, args: &[&str]) -> Option<String> {
    let mut c = Command::new(prog);
    crate::hide(&mut c);
    let out = c.args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).to_string())
}

fn ps(script: &str) -> Option<String> {
    run("powershell", &["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])
}

// ---- registry helpers: only values that did not exist before are created, and remembered ----

fn value_exists(key: &str, name: &str) -> bool {
    run("reg", &["query", key, "/v", name]).is_some()
}

fn key_exists(key: &str) -> bool {
    run("reg", &["query", key]).is_some()
}

fn add_value(cfg: &mut Settings, key: &str, name: &str, ty: &str, data: &str) {
    if value_exists(key, name) {
        return; // an administrator's own policy: leave it alone
    }
    if run("reg", &["add", key, "/v", name, "/t", ty, "/d", data, "/f"]).is_some() {
        cfg.geo_regs.push(format!("V|{key}|{name}"));
    }
}

fn add_list(cfg: &mut Settings, key: &str, items: &[String]) {
    if key_exists(key) {
        return;
    }
    let mut any = false;
    for (i, it) in items.iter().enumerate() {
        if run("reg", &["add", key, "/v", &(i + 1).to_string(), "/t", "REG_SZ", "/d", it, "/f"]).is_some() {
            any = true;
        }
    }
    if any {
        cfg.geo_regs.push(format!("K|{key}"));
    }
}

const CHROMIUM: &[(&str, &str)] = &[
    ("Chrome", r"HKLM\SOFTWARE\Policies\Google\Chrome"),
    ("Edge", r"HKLM\SOFTWARE\Policies\Microsoft\Edge"),
    ("Brave", r"HKLM\SOFTWARE\Policies\BraveSoftware\Brave"),
];
const FIREFOX: &str = r"HKLM\SOFTWARE\Policies\Mozilla\Firefox\Preferences";
const DNS_POLICY: &str = r"HKLM\SOFTWARE\Policies\Microsoft\Windows NT\DNSClient";
const LOCATION_POLICY: &str = r"HKLM\SOFTWARE\Policies\Microsoft\Windows\LocationAndSensors";

// Recovery data lives in a user-writable file. Only accept entries the app can create.
fn owned_value(key: &str, name: &str) -> bool {
    match key {
        DNS_POLICY => name == "DisableSmartNameResolution",
        LOCATION_POLICY => name == "DisableLocation",
        FIREFOX => matches!(name, "media.peerconnection.ice.default_address_only" | "geo.enabled" | "intl.accept_languages"),
        _ => CHROMIUM.iter().any(|(_, k)| *k == key)
            && matches!(name, "WebRtcIPHandling" | "DefaultGeolocationSetting"),
    }
}

fn owned_list(key: &str) -> bool {
    CHROMIUM.iter().any(|(_, k)| key == format!(r"{k}\ForcedLanguages"))
}

fn valid_culture(name: &str) -> bool {
    !name.is_empty() && name.len() <= 85 && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
}

/// Close the leaks that do not depend on the country (IPv6, DNS). Safe to call without internet.
pub fn protect(cfg: &mut Settings) -> bool {
    if !crate::winfw::ipv6_block_on() { return false; }
    add_value(cfg, DNS_POLICY, "DisableSmartNameResolution", "REG_DWORD", "1");
    let _ = run("ipconfig", &["/flushdns"]);
    true
}

/// Line the PC up with the country `cc` ("de"). Returns notes about what could not be done.
pub fn align(cfg: &mut Settings, cc: &str) -> Vec<String> {
    let mut notes = Vec::new();
    let Some(locale) = locale_for(cc) else {
        notes.push(format!("زبان و فرمت منطقه‌ای برای کشور {} تنظیم نشد (در لیست نیست)", cc.to_uppercase()));
        return notes;
    };
    let langs = language_list(locale);

    for (_, key) in CHROMIUM {
        add_value(cfg, key, "WebRtcIPHandling", "REG_SZ", "default_public_interface_only");
        add_value(cfg, key, "DefaultGeolocationSetting", "REG_DWORD", "2");
        add_list(cfg, &format!(r"{key}\ForcedLanguages"), &langs);
    }
    add_value(cfg, FIREFOX, "media.peerconnection.ice.default_address_only", "REG_DWORD", "1");
    add_value(cfg, FIREFOX, "geo.enabled", "REG_DWORD", "0");
    add_value(cfg, FIREFOX, "intl.accept_languages", "REG_SZ", &langs.join(", "));
    add_value(cfg, LOCATION_POLICY, "DisableLocation", "REG_DWORD", "1");

    // region + formats (per user, no restart of Windows needed; running programs read it at start)
    if cfg.culture_orig.is_empty() {
        if let Some(t) = ps("(Get-Culture).Name; (Get-WinHomeLocation).GeoId") {
            let mut l = t.lines().map(|x| x.trim()).filter(|x| !x.is_empty());
            if let (Some(name), Some(geo)) = (l.next(), l.next()) {
                if valid_culture(name) && geo.parse::<u32>().is_ok() {
                    cfg.culture_orig = name.to_string();
                    cfg.geoid_orig = geo.parse().unwrap_or(-1);
                }
            }
        }
    }
    if !valid_culture(&cfg.culture_orig) || cfg.geoid_orig < 0 {
        notes.push("تنظیمات فعلی منطقه قابل ذخیره نبود، تغییری انجام نشد".into());
        return notes;
    }
    // `locale` comes from the table above, never from the internet
    let script = format!(
        "Set-Culture '{locale}'; Set-WinHomeLocation -GeoId ([Globalization.RegionInfo]::new('{locale}').GeoId)"
    );
    if ps(&script).is_none() {
        notes.push("فرمت منطقه‌ای ویندوز تغییر نکرد".to_string());
    }
    // keep the clock exact (only the zone changed, UTC stays right)
    let _ = run("w32tm", &["/resync", "/nowait"]);
    notes
}

/// Undo everything `protect` and `align` did.
pub fn restore(cfg: &mut Settings) {
    crate::winfw::ipv6_block_off();
    let mut left: Vec<String> = Vec::new();
    for e in std::mem::take(&mut cfg.geo_regs) {
        let parts: Vec<&str> = e.splitn(3, '|').collect();
        let ok = match parts.as_slice() {
            ["V", key, name] if owned_value(key, name) => run("reg", &["delete", key, "/v", name, "/f"]).is_some() || !value_exists(key, name),
            ["K", key] if owned_list(key) => run("reg", &["delete", key, "/f"]).is_some() || !key_exists(key),
            _ => true,
        };
        if !ok {
            left.push(e);
        }
    }
    cfg.geo_regs = left;
    if !valid_culture(&cfg.culture_orig) {
        cfg.culture_orig.clear();
        cfg.geoid_orig = -1;
    } else {
        let name = cfg.culture_orig.clone();
        let mut script = format!("Set-Culture '{name}'");
        if cfg.geoid_orig >= 0 {
            script.push_str(&format!("; Set-WinHomeLocation -GeoId {}", cfg.geoid_orig));
        }
        if ps(&script).is_some() {
            cfg.culture_orig.clear();
            cfg.geoid_orig = -1;
        }
    }
}

/// Is there anything to undo?
pub fn dirty(cfg: &Settings) -> bool {
    cfg.geo_active || !cfg.geo_regs.is_empty() || !cfg.culture_orig.is_empty() || !cfg.tz_orig.is_empty()
}

/// Start a browser with an empty profile (no old cookies, cache or logins from the real country),
/// private mode, the language of the country and no WebRTC address leak.
pub fn open_clean_browser(cc: &str) -> Result<(), String> {
    let locale = locale_for(cc).unwrap_or("en-US");
    let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
    let pf86 = std::env::var("ProgramFiles(x86)").unwrap_or_else(|_| r"C:\Program Files (x86)".into());
    let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let cands: Vec<(String, &str)> = vec![
        (format!(r"{pf}\Google\Chrome\Application\chrome.exe"), "--incognito"),
        (format!(r"{pf86}\Google\Chrome\Application\chrome.exe"), "--incognito"),
        (format!(r"{local}\Google\Chrome\Application\chrome.exe"), "--incognito"),
        (format!(r"{pf86}\Microsoft\Edge\Application\msedge.exe"), "--inprivate"),
        (format!(r"{pf}\Microsoft\Edge\Application\msedge.exe"), "--inprivate"),
    ];
    let (exe, private) = cands
        .into_iter()
        .find(|(p, _)| std::path::Path::new(p).exists())
        .ok_or("Chrome یا Edge پیدا نشد")?;
    let dir = std::env::temp_dir().join("ShareNetBrowser");
    let _ = std::fs::remove_dir_all(&dir);
    Command::new(exe)
        .arg(format!("--user-data-dir={}", dir.display()))
        .arg(private)
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg(format!("--lang={locale}"))
        .arg("--force-webrtc-ip-handling-policy=default_public_interface_only")
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("باز کردن مرورگر ناموفق بود: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_policy_names_can_be_restored() {
        assert!(owned_value(DNS_POLICY, "DisableSmartNameResolution"));
        assert!(!owned_value(DNS_POLICY, "other"));
        assert!(!owned_list(CHROMIUM[0].1));
        assert!(owned_list(&format!(r"{}\ForcedLanguages", CHROMIUM[0].1)));
        assert!(valid_culture("fa-IR"));
        assert!(!valid_culture("en'"));
    }

    #[test]
    fn locales_are_sorted_and_unique() {
        assert!(LOCALES.windows(2).all(|w| w[0].0 < w[1].0));
    }

    #[test]
    fn lookup_and_languages() {
        assert_eq!(locale_for("DE"), Some("de-DE"));
        assert_eq!(locale_for("xx"), None);
        assert_eq!(language_list("de-DE"), ["de-DE", "de", "en-US", "en"]);
        assert_eq!(language_list("en-US"), ["en-US", "en"]);
        assert_eq!(language_list("en-GB"), ["en-GB", "en"]);
    }
}
