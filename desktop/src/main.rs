#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

slint::include_modules!();

#[cfg(windows)]
mod lnk;
mod relay;
mod native;
mod links;
mod sources;
mod settings;
mod singbox;
mod dl;
mod phones;
mod pool;
mod procmap;
mod geo;
mod tray;
mod tz;
mod tzmap;
mod usage;
mod winfw;
#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;
use slint::{ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel, Weak};

use settings::Settings;

const PORT: u16 = 1080;
/// UDP gateway on the phone (see UdpGateway.kt); tun2proxy talks to it with --udpgw-server.
const UDP_PORT: u16 = 7300;
/// local front for the phone used by the split-tunnel engine (see relay.rs)
const RELAY_PORT: u16 = 1081;
const PKG: &str = "dev.imhamiddev.sharenet";
const REPO: &str = "imhamiddev/Share-net";

/// The phones of the current connection when more than one is used.
static POOL: Mutex<Option<Arc<pool::Pool>>> = Mutex::new(None);
/// local ports of phone number i: its SOCKS proxy and its UDP gateway
const POOL_SOCKS_BASE: u16 = 11080;
const POOL_GW_BASE: u16 = 17300;

fn current_pool() -> Option<Arc<pool::Pool>> {
    POOL.lock().unwrap().clone()
}

/// The local SOCKS port to use for the PC's own lookups: a working phone of the pool, or the usual one.
fn primary_port() -> u16 {
    match current_pool() {
        Some(p) => {
            let l = p.list();
            l.iter().find(|b| b.usable()).map(|b| b.meter.lane.load(Ordering::Relaxed)).unwrap_or(0)
        }
        None => PORT,
    }
}

/// Serial of the phone the user picked (None = no phone chosen yet). Every adb call targets it.
static SELECTED: Mutex<Option<String>> = Mutex::new(None);

#[derive(Clone)]
struct Dev {
    adapter: Option<native::Adapter>,
    serial: String,
    name: String,
}

struct AppState {
    // A poll that started before the user clicked disconnect must not tear down the next tunnel.
    operation: Mutex<()>,
    // Session baseline. The legacy single-phone counters can include earlier traffic.
    baseline: Mutex<Option<StatsAcc>>,
    tunnel: Mutex<Option<Child>>,
    /// local SOCKS5/UDP front for the phone, only running with the split-tunnel engine
    relay: Mutex<Option<relay::Relay>>,
    /// consecutive status checks in which the phone was missing while connected
    missing: AtomicU32,
    /// consecutive status checks in which the phone's proxy stopped answering while connected
    proxy_missing: AtomicU32,
    /// a connection is up and nobody asked to end it (if the tunnel dies now, that is a drop)
    expected: AtomicBool,
    /// the kill-switch firewall rule is in place right now
    killed: AtomicBool,
    settings: Mutex<Settings>,
}

struct Shared {
    st: AppState,
    busy: AtomicBool,
    admin: bool,
    update_url: Mutex<Option<String>>,
    /// "sha256:..." that GitHub publishes for the update installer
    update_digest: Mutex<Option<String>>,
    /// phones seen by the last status check (for the picker)
    devs: Mutex<Vec<Dev>>,
    diag_busy: AtomicBool,
    last_report: Mutex<String>,
    /// every program offered by the picker (name, path), and the part currently shown
    pick_all: Mutex<Vec<(String, String)>>,
    pick_shown: Mutex<Vec<(String, String)>>,
    /// program icons already extracted: lowercase path -> (width, height, RGBA pixels)
    icons: Mutex<std::collections::HashMap<String, (u32, u32, Vec<u8>)>>,
    pick_busy: AtomicBool,
}

#[derive(Default)]
struct Status {
    /// "no_device" | "unauthorized" | "choose" | "ready"
    device_state: String,
    device: Option<String>,
    devices: Vec<Dev>,
    app_installed: bool,
    connected: bool,
    /// true when the tunnel was closed because the phone was unplugged
    dropped: bool,
    /// "device" (phone unplugged) | "phone_stopped" (sharing switched off on the phone) | "tunnel"
    dropped_reason: String,
    kill_active: bool,
    /// how many phones carry the connection (0 = not connected)
    pool_size: usize,
}

struct ConnectInfo {
    notes: Vec<String>,
    /// the phone app is too old for live stats / UDP (the user can update it with a button)
    phone_outdated: bool,
    /// the phone app is NEWER than this Windows app (the user should update Windows)
    pc_outdated: bool,
    ip: Option<String>,
    country: Option<String>,
    country_code: Option<String>,
    /// None = UDP switched off in settings, Some(false) = the phone app could not do it
    udp: Option<bool>,
}

#[derive(Clone, Copy)]
struct PhoneStats {
    started: u64,
    up: u64,
    down: u64,
    /// connections the phone has open right now
    active: u32,
}

/// Adds up the byte counters of every phone of the connection into one steadily growing total
/// (a phone that leaves or restarts never makes the total jump).
#[derive(Default)]
struct StatsAcc {
    ports: std::collections::HashMap<u16, PhoneStats>,
    up: u64,
    down: u64,
}

impl StatsAcc {
    fn record(&mut self, port: u16, current: PhoneStats) {
        let previous = self.ports.insert(port, current).filter(|p| p.started == current.started);
        let delta = |n: u64, prev: u64| n.checked_sub(prev).unwrap_or(n);
        self.up = self.up.saturating_add(delta(current.up, previous.map_or(0, |p| p.up)));
        self.down = self.down.saturating_add(delta(current.down, previous.map_or(0, |p| p.down)));
    }

    fn sample(&mut self) -> Option<(u64, u64)> {
        if let Some(p) = current_pool() {
            for b in p.list() {
                self.record(b.socks,PhoneStats {
                    up:b.meter.up.load(Ordering::Relaxed),down:b.meter.down.load(Ordering::Relaxed),
                    active:b.active.load(Ordering::Relaxed) as u32,started:1
                });
            }
        } else { self.record(PORT,fetch_stats_port(PORT)?); }
        Some((self.up,self.down))
    }
}

// ---------------------------------------------------------------------------------------------
// System side (adb, tunnel, updates)
// ---------------------------------------------------------------------------------------------

fn hide(c: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

fn find_tool(name: &str) -> Result<PathBuf, String> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            dirs.push(d.join("bin"));
            dirs.push(d.to_path_buf());
        }
    }
    for d in dirs {
        let p = d.join(name);
        if p.exists() {
            return Ok(p);
        }
    }
    Err(format!("فایل {name} کنار برنامه پیدا نشد"))
}

fn adb(args: &[&str]) -> Result<String, String> {
    let sel = SELECTED.lock().unwrap().clone();
    adb_with(sel, args)
}

/// Run adb against one particular phone.
fn adb_on(serial: &str, args: &[&str]) -> Result<String, String> {
    adb_with(Some(serial.to_string()), args)
}

fn adb_with(sel: Option<String>, args: &[&str]) -> Result<String, String> {
    let exe = find_tool("adb.exe")?;
    let mut c = Command::new(exe);
    hide(&mut c);
    let first = args.first().copied().unwrap_or("");
    if !matches!(first, "devices" | "start-server" | "kill-server") {
        if let Some(s) = sel {
            c.args(["-s", s.as_str()]);
        }
    }
    let out = c
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("اجرای adb ناموفق بود: {e}"))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if out.status.success() {
        Ok(text)
    } else {
        Err(text.trim().to_string())
    }
}

/// Friendly phone names, read from the phone once ("Samsung Galaxy S21" instead of "SM G991B").
static TITLES: std::sync::LazyLock<Mutex<std::collections::HashMap<String, String>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

fn prop(serial: &str, name: &str) -> String {
    adb_on(serial, &["shell", "getprop", name]).map(|s| s.trim().to_string()).unwrap_or_default()
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

fn device_title(serial: &str, model: &str) -> String {
    if let Some(t) = TITLES.lock().unwrap().get(serial) {
        return t.clone();
    }
    let market = {
        let a = prop(serial, "ro.product.marketname");
        if a.is_empty() { prop(serial, "ro.config.marketing_name") } else { a }
    };
    let maker = capitalize(&prop(serial, "ro.product.manufacturer"));
    let base = if !market.is_empty() { market } else { model.to_string() };
    let title = if maker.is_empty() || base.to_lowercase().contains(&maker.to_lowercase()) {
        base
    } else {
        format!("{maker} {base}")
    };
    if !title.is_empty() && title != serial {
        TITLES.lock().unwrap().insert(serial.to_string(), title.clone());
    }
    title
}

struct Scan {
    ready: Vec<Dev>,
    unauthorized: bool,
}

fn scan_devices() -> Scan {
    let _ = adb(&["start-server"]);
    let mut ready: Vec<Dev> = Vec::new();
    let mut unauthorized = false;
    if let Ok(list) = adb(&["devices", "-l"]) {
        for line in list.lines().skip_while(|l| !l.starts_with("List of devices")).skip(1) {
            let mut it = line.split_whitespace();
            let (Some(serial), Some(state)) = (it.next(), it.next()) else { continue };
            if serial.starts_with("win:") {continue;} // Reserved for adapter GUIDs.
            match state {
                "device" => {
                    let name = line
                        .split_whitespace()
                        .find_map(|t| t.strip_prefix("model:"))
                        .map(|m| m.replace('_', " "))
                        .unwrap_or_else(|| serial.to_string());
                    let name = device_title(serial, &name);
                    ready.push(Dev { adapter: None, serial: serial.to_string(), name });
                }
                "unauthorized" => unauthorized = true,
                _ => {}
            }
        }
    }
    // two phones of the same model: tell them apart by the end of the serial number
    let names: Vec<String> = ready.iter().map(|d| d.name.clone()).collect();
    for d in ready.iter_mut() {
        if names.iter().filter(|n| **n == d.name).count() > 1 {
            let tail: String = d.serial.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
            d.name = format!("{} ({tail})", d.name);
        }
    }
    ready.extend(native::discover());
    Scan { ready, unauthorized }
}

fn chosen_set(ready: &[Dev], cfg: &Settings) -> Vec<Dev> {
    ready.iter().filter(|d| cfg.selected(&d.serial)).cloned().collect()
}

fn device_status(connected: bool, cfg: &Settings) -> (String, Option<Dev>, Vec<Dev>) {
    let scan = scan_devices();
    let pool = current_pool();
    let selected = SELECTED.lock().unwrap().clone();
    let chosen = scan
        .ready
        .iter()
        .find(|d| {
            if let Some(p) = &pool {
                return p.get(&d.serial).is_some_and(|b| b.enabled.load(Ordering::Relaxed));
            }
            if connected {
                return selected.as_ref() == Some(&d.serial);
            }
            cfg.selected(&d.serial)
        })
        .cloned();
    let first_usb = scan.ready.iter().find(|d| {
        d.adapter.is_none() && cfg.selected(&d.serial) && pool.as_ref().is_none_or(|p| p.get(&d.serial).is_some())
    });
    *SELECTED.lock().unwrap() = first_usb.map(|d| d.serial.clone());
    let state = if chosen.is_some() {
        "ready"
    } else if scan.unauthorized {
        "unauthorized"
    } else if !scan.ready.is_empty() {
        "choose"
    } else {
        "no_device"
    };
    (state.to_string(), chosen, scan.ready)
}

/// Keep the TUN attached when every path disappears. This avoids routing through
/// an unselected NIC while waiting for the original adapter or phone to return.
fn reconcile(p: &Arc<pool::Pool>, ready: &[Dev], udp: bool) {
    for b in p.list() {
        if !b.enabled.load(Ordering::Relaxed) {
            continue;
        }
        if b.meter.exhausted() {
            p.kill_flows_of(&b.serial);
            continue;
        }
        let Some(d) = ready.iter().find(|d| d.serial == b.serial) else {
            if b.alive.swap(false, Ordering::SeqCst) {
                p.kill_flows_of(&b.serial);
            }
            b.detached.store(true, Ordering::Relaxed);
            continue;
        };
        let was_out = b.detached.swap(false, Ordering::Relaxed);
        if was_out {
            b.meter.failures.store(0, Ordering::Relaxed);
        }
        if let Some(nic) = d.adapter {
            let mut prev = b.adapter.lock().unwrap();
            if *prev != Some(nic) {
                p.kill_flows_of(&b.serial);
                *prev = Some(nic);
            }
            b.alive.store(true, Ordering::SeqCst);
        } else {
            let mut ok = !was_out && socks_probe_port(b.socks);
            if !ok {
                if was_out {
                    launch_phone(&d.serial);
                }
                ok = forward(&d.serial, b.socks, PORT).is_ok() && socks_probe_port(b.socks);
            }
            if ok && udp && (was_out || !b.alive.load(Ordering::Relaxed) || !b.udp.load(Ordering::Relaxed)) {
                b.udp.store(forward(&d.serial, b.gw, UDP_PORT).is_ok() && udpgw_probe_port(b.gw), Ordering::SeqCst);
            }
            if b.alive.swap(ok, Ordering::SeqCst) && !ok {
                p.kill_flows_of(&b.serial);
            }
        }
    }
}

/// Does the phone behind this local port answer as a SOCKS5 proxy?
fn socks_probe_port(port: u16) -> bool {
    let addr: SocketAddr = ([127, 0, 0, 1], port).into();
    let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_millis(800)) else {
        return false;
    };
    let _ = s.set_read_timeout(Some(Duration::from_millis(1500)));
    if s.write_all(&[5, 1, 0]).is_err() {
        return false;
    }
    let mut b = [0u8; 2];
    s.read_exact(&mut b).is_ok() && b == [5, 0]
}

fn udpgw_probe() -> bool {
    match current_pool() {
        Some(p) => p.list().iter().any(|b| b.usable() && b.udp.load(Ordering::SeqCst) && (b.serial.starts_with("win:") || udpgw_probe_port(b.gw))),
        None => udpgw_probe_port(UDP_PORT),
    }
}

/// Does a phone's UDP gateway answer a keep-alive frame?
fn udpgw_probe_port(port: u16) -> bool {
    let addr: SocketAddr = ([127, 0, 0, 1], port).into();
    let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_millis(800)) else {
        return false;
    };
    let _ = s.set_read_timeout(Some(Duration::from_millis(1500)));
    // LEN=3, FLAGS=keep-alive, CONN_ID=0
    if s.write_all(&[0, 3, 0x01, 0, 0]).is_err() {
        return false;
    }
    let mut b = [0u8; 5];
    s.read_exact(&mut b).is_ok() && b == [0, 3, 0x01, 0, 0]
}

/// Byte counters from the phone (private SOCKS command 0x80). None on an old phone app.
fn fetch_stats() -> Option<PhoneStats> {
    fetch_stats_port(primary_port())
}

fn fetch_stats_port(port: u16) -> Option<PhoneStats> {
    let addr: SocketAddr = ([127, 0, 0, 1], port).into();
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_millis(800)).ok()?;
    s.set_read_timeout(Some(Duration::from_millis(1500))).ok()?;
    s.write_all(&[5, 1, 0]).ok()?;
    let mut b = [0u8; 2];
    s.read_exact(&mut b).ok()?;
    if b != [5, 0] {
        return None;
    }
    s.write_all(&[5, 0x80, 0, 1, 0, 0, 0, 0, 0, 0]).ok()?;
    // 10-byte reply header + up(8) down(8) active(4) udp flows(4) started(8)
    let mut r = [0u8; 42];
    s.read_exact(&mut r).ok()?;
    if r[..10] != [5, 0, 0, 1, 0, 0, 0, 0, 0, 0] {
        return None;
    }
    let up = u64::from_be_bytes(r[10..18].try_into().ok()?);
    let down = u64::from_be_bytes(r[18..26].try_into().ok()?);
    let active = u32::from_be_bytes(r[26..30].try_into().ok()?);
    let started = u64::from_be_bytes(r[34..42].try_into().ok()?);
    Some(PhoneStats { up, down, active, started })
}

#[derive(Default)]
struct NetworkInfo {
    ip: Option<String>,
    country: Option<String>,
    code: Option<String>,
    zone: Option<String>,
}

fn parse_network_info(body: &str) -> Option<NetworkInfo> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    if v["success"].as_bool() != Some(true) {
        return None;
    }
    let ip = v["ip"].as_str()?.parse::<std::net::IpAddr>().ok()?;
    let country = v["country"].as_str()
        .filter(|s| !s.is_empty() && s.chars().count() <= 60 && !s.contains(char::is_control))
        .map(str::to_owned);
    let code = v["country_code"].as_str()
        .filter(|s| s.len() == 2 && s.bytes().all(|b| b.is_ascii_alphabetic()))
        .map(str::to_ascii_lowercase);
    let zone = v["timezone"]["id"].as_str().and_then(tz::clean_iana);
    Some(NetworkInfo { ip: Some(ip.to_string()), country, code, zone })
}

/// One authenticated lookup for the address, country and time zone. Never fall back to PC networking.
fn network_info() -> NetworkInfo {
    let Ok(proxy) = ureq::Proxy::new(format!("socks5://127.0.0.1:{}", primary_port())) else {
        return NetworkInfo::default();
    };
    let agent = ureq::AgentBuilder::new()
        .proxy(proxy)
        .redirects(0)
        .timeout(Duration::from_secs(5))
        .build();
    let get = |url: &str| -> Option<String> {
        let response = agent.get(url).set("User-Agent", "ShareNet").call().ok()?;
        if response.status() != 200 { return None; }
        let mut text = String::new();
        response.into_reader().take(16385).read_to_string(&mut text).ok()?;
        (text.len() <= 16384).then_some(text)
    };
    if let Some(info) = get("https://ipwho.is/?fields=success,ip,country,country_code,timezone")
        .and_then(|body| parse_network_info(&body)) {
        return info;
    }
    let ip = get("https://api.ipify.org/")
        .and_then(|body| body.trim().parse::<std::net::IpAddr>().ok())
        .map(|ip| ip.to_string());
    NetworkInfo { ip, ..Default::default() }
}

/// The country code the PC is currently lined up with (for the "clean browser" button).
static GEO_CC: Mutex<String> = Mutex::new(String::new());

fn geo_protect(st: &AppState) -> Result<(), String> {
    let mut g = st.settings.lock().unwrap();
    if g.geo_mode && current_pool().is_some_and(|p|p.list().iter().any(|b|b.serial.starts_with("win:") && b.enabled.load(Ordering::SeqCst))) {
        return Err("قبل از فعال کردن حالت کشور، اینترنت مستقیم ویندوز رو از بخش منابع قطع کن".into());
    }
    if g.geo_mode && !g.geo_active {
        if !geo::protect(&mut g) {
            return Err("محافظت IPv6 فعال نشد، تنظیمات فایروال ویندوز رو بررسی کن".into());
        }
        g.geo_active = true;
        settings::save(&g);
    }
    Ok(())
}

fn geo_apply(st: &AppState, info: &NetworkInfo) -> Vec<String> {
    let mut g = st.settings.lock().unwrap();
    if !g.geo_mode || !g.geo_active || !st.expected.load(Ordering::SeqCst) {
        return Vec::new();
    }
    let mut notes = Vec::new();
    let (Some(iana), Some(cc)) = (&info.zone, &info.code) else {
        notes.push("کشور یا منطقه زمانی پیدا نشد، تنظیمات منطقه تغییر نکرد".to_string());
        return notes;
    };
    *GEO_CC.lock().unwrap() = cc.clone();
    if let Err(e) = tz::apply(&mut g, iana) {
        notes.push(e);
    }
    notes.extend(geo::align(&mut g, cc));
    settings::save(&g); // what was changed is written down even if a step failed half way
    notes
}

/// Undo everything the mode changed (no-op when it changed nothing).
fn geo_restore(st: &AppState) {
    let mut g = st.settings.lock().unwrap();
    if geo::dirty(&g) {
        tz::restore(&mut g);
        geo::restore(&mut g);
        g.geo_active = false;
        settings::save(&g);
    }
    GEO_CC.lock().unwrap().clear();
}

/// Decode a PNG into RGBA pixels.
fn decode_png_rgba(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut r = dec.read_info().ok()?;
    if r.info().width > 1024 || r.info().height > 1024 { return None; }
    let mut buf = vec![0u8; r.output_buffer_size()];
    let info = r.next_frame(&mut buf).ok()?;
    let raw = &buf[..info.buffer_size()];
    let n = (info.width as usize) * (info.height as usize);
    let mut px: Vec<u8> = Vec::with_capacity(n * 4);
    match info.color_type {
        png::ColorType::Rgba => px.extend_from_slice(raw),
        png::ColorType::Rgb => {
            for c in raw.chunks_exact(3) {
                px.extend_from_slice(&[c[0], c[1], c[2], 255]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for c in raw.chunks_exact(2) {
                px.extend_from_slice(&[c[0], c[0], c[0], c[1]]);
            }
        }
        png::ColorType::Grayscale => {
            for c in raw.iter() {
                px.extend_from_slice(&[*c, *c, *c, 255]);
            }
        }
        _ => return None,
    }
    if px.len() != n * 4 {
        return None;
    }
    Some((info.width, info.height, px))
}

/// The flag picture of a country (cached on disk after the first download).
fn load_flag_pixels(cc: &str) -> Option<(u32, u32, Vec<u8>)> {
    if cc.len() != 2 || !cc.chars().all(|c| c.is_ascii_lowercase()) {
        return None;
    }
    let dir = settings::data_dir()?.join("flags");
    let file = dir.join(format!("{cc}.png"));
    if let Ok(f) = std::fs::File::open(&file) {
        let mut bytes = Vec::new();
        if f.take(300 * 1024).read_to_end(&mut bytes).is_ok() {
            if let Some(px) = decode_png_rgba(&bytes) { return Some(px); }
        }
    }
    let proxy = ureq::Proxy::new(format!("socks5://127.0.0.1:{}", primary_port())).ok()?;
    let resp = ureq::AgentBuilder::new()
        .proxy(proxy)
        .timeout(Duration::from_secs(8))
        .build()
        .get(&format!("https://flagcdn.com/w160/{cc}.png"))
        .call()
        .ok()?;
    let mut bytes = Vec::new();
    resp.into_reader().take(300 * 1024).read_to_end(&mut bytes).ok()?;
    let px = decode_png_rgba(&bytes)?;
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(&file, &bytes);
    Some(px)
}

/// Fetch the flag in the background and show it on the home screen.
fn show_flag(weak: Weak<MainWindow>, cc: String, request: i32) {
    std::thread::spawn(move || {
        let px = load_flag_pixels(&cc);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            if !ui.get_connected() || ui.get_ip_request() != request {
                return;
            }
            match px {
                Some((w, h, p)) => {
                    ui.set_flag(Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&p, w, h)));
                    ui.set_has_flag(true);
                }
                None => ui.set_has_flag(false),
            }
        });
    });
}

fn fmt_short(n: u64) -> String {
    let f = n as f64;
    if n == 0 {
        String::new()
    } else if f < 1_048_576.0 {
        "<1M".to_string()
    } else if f < 1_073_741_824.0 {
        format!("{:.0}M", f / 1_048_576.0)
    } else {
        format!("{:.1}G", f / 1_073_741_824.0)
    }
}

/// 3725 -> "1:02:05"
fn fmt_hms(secs: u64) -> String {
    format!("{}:{:02}:{:02}", secs / 3600, (secs % 3600) / 60, secs % 60)
}

/// Everything the statistics page shows, as plain strings (so it can travel between threads).
struct StatsUi {
    bars: Vec<(String, f32, String, bool)>,
    week_total: String,
    today: String,
    time_today: String,
    week: String,
    time_week: String,
    all: String,
    time_all: String,
    sessions: String,
}

fn stats_ui() -> StatsUi {
    let s = usage::snapshot();
    StatsUi {
        bars: s.bars.iter().map(|b| (b.label.to_string(), b.frac, fmt_short(b.bytes), b.today)).collect(),
        week_total: fmt_bytes(s.week_bytes),
        today: fmt_bytes(s.today_bytes),
        time_today: fmt_hms(s.today_secs),
        week: fmt_bytes(s.week_bytes),
        time_week: fmt_hms(s.week_secs),
        all: fmt_bytes(s.all_bytes),
        time_all: fmt_hms(s.all_secs),
        sessions: s.sessions.to_string(),
    }
}

fn apply_stats(ui: &MainWindow, s: StatsUi) {
    let bars: Vec<BarItem> = s
        .bars
        .into_iter()
        .map(|(label, frac, text, today)| BarItem { label: label.into(), frac, text: text.into(), today })
        .collect();
    ui.set_stats_bars(ModelRc::new(VecModel::from(bars)));
    ui.set_stats_week_total(s.week_total.into());
    ui.set_stats_today(s.today.into());
    ui.set_stats_time_today(s.time_today.into());
    ui.set_stats_week(s.week.into());
    ui.set_stats_time_week(s.time_week.into());
    ui.set_stats_all(s.all.into());
    ui.set_stats_time_all(s.time_all.into());
    ui.set_stats_sessions(s.sessions.into());
}

fn kill_tunnel(st: &AppState) {
    if let Some(mut child) = st.tunnel.lock().unwrap().take() {
        let _ = child.kill();
        let _ = child.wait();
    }
    if let Some(r) = st.relay.lock().unwrap().take() {
        r.stop();
    }
    if let Some(p)=current_pool(){
        let mut g=st.settings.lock().unwrap();
        save_counters(&mut g,&p);
        settings::save(&g);
    }
}

fn tunnel_alive(st: &AppState) -> bool {
    let mut g = st.tunnel.lock().unwrap();
    match g.as_mut() {
        Some(c) => matches!(c.try_wait(), Ok(None)),
        None => false,
    }
}

// ADB forwards are shared by all adb clients on the PC. Never rebind another device's port.
static FORWARDS: Mutex<Vec<(String, u16, u16)>> = Mutex::new(Vec::new());

fn mapped(list: &str, serial: &str, local: u16, remote: u16) -> bool {
    let (from, to) = (format!("tcp:{local}"), format!("tcp:{remote}"));
    list.lines().any(|line| line.split_whitespace().eq([serial, &from, &to]))
}

fn forward(serial: &str, local: u16, remote: u16) -> Result<(), String> {
    let result = adb_on(serial, &["forward", "--no-rebind", &format!("tcp:{local}"), &format!("tcp:{remote}")]);
    if let Err(e) = result {
        // A previous run may already have set up exactly this mapping.
        let list = adb_on(serial, &["forward", "--list"]).unwrap_or_default();
        if !mapped(&list, serial, local, remote) { return Err(e); }
    }
    let entry = (serial.to_string(), local, remote);
    let mut tracked = FORWARDS.lock().unwrap();
    if !tracked.contains(&entry) { tracked.push(entry); }
    Ok(())
}

fn clear_forwards(only: Option<&str>) {
    let entries: Vec<_> = FORWARDS.lock().unwrap()
        .extract_if(.., |(serial, _, _)| only.is_none_or(|s| s == serial)).collect();
    if entries.is_empty() { return; }
    let Ok(list) = adb_with(None, &["forward", "--list"]) else { return };
    for (serial, local, remote) in entries {
        if mapped(&list, &serial, local, remote) {
            let _ = adb_on(&serial, &["forward", "--remove", &format!("tcp:{local}")]);
        }
    }
}

fn remove_forwards() {
    POOL.lock().unwrap().take();
    clear_forwards(None);
}

/// The version name of the ShareNet app on the phone (e.g. "1.1.0"), if adb can tell.
fn phone_version() -> Option<String> {
    let out = adb(&["shell", "dumpsys", "package", PKG]).ok()?;
    out.lines()
        .find_map(|l| l.trim().strip_prefix("versionName="))
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn app_installed_on_phone() -> bool {
    adb(&["shell", "pm", "path", PKG])
        .map(|o| o.contains("package:"))
        .unwrap_or(false)
}

/// The link dropped by itself: forget the connection, free the blocked programs and, when the user
/// turned the kill switch on, shut the PC's internet so the real IP never leaks.
fn on_drop(st: &AppState) {
    st.expected.store(false, Ordering::SeqCst);
    let ks = st.settings.lock().unwrap().kill_switch;
    if ks && winfw::killswitch_on() {
        st.killed.store(true, Ordering::SeqCst);
    }
    kill_tunnel(st);
    dl::pause_all();
    usage::save();
    remove_forwards();
    winfw::unblock_apps();
    geo_restore(st);
}

fn status(st: &AppState) -> Status {
    let _guard = st.operation.lock().unwrap();
    let mut connected = tunnel_alive(st);
    let mut dropped = false;
    let mut dropped_reason = String::new();

    if !connected && st.expected.load(Ordering::SeqCst) {
        // the tunnel process ended on its own while a connection was supposed to be up
        on_drop(st);
        dropped = true;
        dropped_reason = "tunnel".into();
    }

    let cfg = st.settings.lock().unwrap().clone();
    let (ds, chosen, ready) = device_status(connected, &cfg);
    if let Some(p) = current_pool().filter(|_| connected) {
        reconcile(&p, &ready, cfg.udp);
        // Keep the firewall closed while all selected physical sources are gone.
        // A failed Internet probe alone must not block the probes needed for recovery.
        let attached = p
            .list()
            .iter()
            .any(|b| b.enabled.load(Ordering::Relaxed) && b.alive.load(Ordering::Relaxed) && !b.meter.exhausted());
        if attached || !cfg.kill_switch {
            if st.killed.load(Ordering::SeqCst) {
                release_kill_switch(st);
            }
        } else if !st.killed.load(Ordering::SeqCst) && winfw::killswitch_on() {
            st.killed.store(true, Ordering::SeqCst);
        }
    } else if connected && ds != "ready" {
        // phone unplugged / USB debugging turned off while connected
        if st.missing.fetch_add(1, Ordering::SeqCst) >= 1 {
            st.missing.store(0, Ordering::SeqCst);
            connected = false;
            dropped = true;
            dropped_reason = "device".into();
        }
    } else {
        st.missing.store(0, Ordering::SeqCst);
        if connected && !socks_probe_port(PORT) {
            // the user pressed "stop" on the phone: close the PC side as well
            if st.proxy_missing.fetch_add(1, Ordering::SeqCst) >= 1 {
                st.proxy_missing.store(0, Ordering::SeqCst);
                connected = false;
                dropped = true;
                dropped_reason = "phone_stopped".into();
            }
        } else {
            st.proxy_missing.store(0, Ordering::SeqCst);
        }
    }
    if dropped && st.expected.load(Ordering::SeqCst) {
        on_drop(st);
    }
    let app_installed = ds == "ready"
        && (connected
            || ready.iter().any(|d| d.adapter.is_some() && cfg.selected(&d.serial))
            || app_installed_on_phone());
    Status {
        device_state: ds,
        device: chosen.map(|d| d.name),
        devices: ready,
        app_installed,
        connected,
        dropped,
        dropped_reason,
        kill_active: st.killed.load(Ordering::SeqCst),
        pool_size: current_pool().map(|p| p.alive_count()).unwrap_or(0),
    }
}

fn install_phone_app() -> Result<(), String> {
    let apk = find_tool("sharenet.apk")?;
    let path = apk.to_string_lossy().to_string();
    adb(&["install", "-r", &path]).map(|_| ())
}

fn spawn_tunnel(t2p: &Path, udp: bool) -> Result<Child, String> {
    let mut c = Command::new(t2p);
    hide(&mut c);
    if let Some(dir) = t2p.parent() {
        c.current_dir(dir); // wintun.dll lives next to it
    }
    c.args([
        "--setup",
        "--proxy",
        &format!("socks5://127.0.0.1:{PORT}"),
        "--dns",
        "virtual",
    ]);
    if udp {
        c.args(["--udpgw-server", &format!("127.0.0.1:{UDP_PORT}")]);
    }
    c.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("اجرای تونل ناموفق بود: {e}"))
}

/// Split-tunnel engine: our relay in front of the phone + sing-box deciding per program.
fn start_split(st: &AppState, cfg: &Settings, pool: Arc<pool::Pool>) -> Result<Child, String> {
    let sb = find_tool("sing-box.exe")?;
    let relay = relay::Relay::start(RELAY_PORT, pool.clone())
        .map_err(|e| format!("پورت {RELAY_PORT} آزاد نیست ({e}). برنامه دیگه‌ای ازش استفاده می‌کنه؟"))?;
    for b in pool.list() {
        relay.add_lane(&b).map_err(|e| format!("ساخت مسیر دانلود ممکن نشد {e}"))?;
    }
    *st.relay.lock().unwrap() = Some(relay);

    let dir = settings::data_dir().unwrap_or_else(std::env::temp_dir);
    let _ = std::fs::create_dir_all(&dir);
    let cfg_path = dir.join("singbox.json");
    let log_path = dir.join("singbox.log");
    // without a program list "split_mode 2" simply means: everything goes through the phones
    let (mode, apps): (u8, Vec<String>) =
        if matches!(cfg.split_mode, 1 | 2) { (cfg.split_mode, cfg.blocked_apps.clone()) } else { (2, Vec::new()) };
    std::fs::write(&cfg_path, singbox::config(mode, &apps, RELAY_PORT))
        .map_err(|e| format!("ساخت فایل تنظیمات ناموفق بود: {e}"))?;
    let log = std::fs::File::create(&log_path).map_err(|e| e.to_string())?;
    let log2 = log.try_clone().map_err(|e| e.to_string())?;

    let mut c = Command::new(&sb);
    hide(&mut c);
    if let Some(d) = sb.parent() {
        c.current_dir(d); // wintun.dll lives next to it
    }
    c.args(["run", "-c"]).arg(&cfg_path).arg("--disable-color");
    let mut child = c
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log2))
        .spawn()
        .map_err(|e| format!("اجرای موتور تونل ناموفق بود: {e}"))?;
    std::thread::sleep(Duration::from_millis(3000));
    if let Ok(Some(code)) = child.try_wait() {
        let tail: String = std::fs::read_to_string(&log_path)
            .unwrap_or_default()
            .lines()
            .rev()
            .take(2)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join(" | ");
        kill_tunnel(st);
        return Err(format!("موتور تونل بلافاصله بسته شد (کد {code}) {tail}"));
    }
    Ok(child)
}

/// New phone builds protect the adb entry point with android.permission.DUMP.
/// Older builds only support the original MainActivity extra.
fn launch_phone(serial: &str) {
    let result = adb_on(serial, &["shell", "am", "start", "-n", &format!("{PKG}/.AdbStart")]);
    if !matches!(result, Ok(ref msg) if !msg.contains("Error")) {
        let _ = adb_on(serial, &[
            "shell", "am", "start", "-n", &format!("{PKG}/.MainActivity"), "--ez", "autostart", "true",
        ]);
    }
}

fn launch_and_wait_proxy(secs: u64) -> bool {
    let Some(serial) = SELECTED.lock().unwrap().clone() else { return false };
    launch_phone(&serial);
    let deadline = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < deadline {
        if socks_probe_port(PORT) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    false
}

/// Connect, and if it fails leave nothing behind: no half-started tunnel engine, no relay holding
/// its port and no adb forwards (the next attempt would otherwise trip over them).
fn connect(st: &AppState) -> Result<ConnectInfo, String> {
    let _guard = st.operation.lock().unwrap();
    let res = connect_inner(st);
    if res.is_err() {
        st.expected.store(false, Ordering::SeqCst);
        kill_tunnel(st);
        if current_pool().is_some(){stop_phone();}
        remove_forwards();
        geo_restore(st);
    }
    res
}

/// Get one phone ready: adb forwards, start its app, wait until its proxy answers.
/// Returns (the phone, its UDP gateway works, its initial counters if supported).
fn prepare_phone(d: &Dev, i: usize, udp: bool) -> Option<(pool::Backend, bool, Option<PhoneStats>)> {
    if let Some(adapter) = d.adapter {
        let b = pool::Backend::new(&d.serial, &d.name, POOL_SOCKS_BASE + i as u16, 0, udp);
        *b.adapter.lock().unwrap() = Some(adapter);
        return Some((b, udp, None));
    }
    let installed = adb_on(&d.serial, &["shell", "pm", "path", PKG]).map(|o| o.contains("package:")).unwrap_or(false);
    if !installed {
        return None;
    }
    let sp = POOL_SOCKS_BASE + i as u16;
    let gp = POOL_GW_BASE + i as u16;
    forward(&d.serial, sp, PORT).ok()?;
    let udp = udp && forward(&d.serial, gp, UDP_PORT).is_ok();
    launch_phone(&d.serial);
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut up = false;
    while Instant::now() < deadline {
        if socks_probe_port(sp) {
            up = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    if !up {
        clear_forwards(Some(&d.serial));
        return None;
    }
    let mut udp_ok = false;
    if udp {
        for _ in 0..6 {
            if udpgw_probe_port(gp) {
                udp_ok = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    }
    Some((pool::Backend::new(&d.serial, &d.name, sp, gp, udp_ok), udp_ok, fetch_stats_port(sp)))
}

fn connect_pool(st: &AppState, cfg: &Settings, set: Vec<Dev>) -> Result<ConnectInfo, String> {
    if set.len() > links::capacity() {
        return Err(format!("ظرفیت هم‌زمان این سیستم {} منبعه. چند مورد رو خاموش کن", links::capacity()));
    }
    if cfg.geo_mode && set.iter().any(|d| d.adapter.is_some()) {
        return Err("در حالت کشور فقط گوشی مجازه. اینترنت مستقیم ویندوز رو غیرفعال کن".into());
    }
    let udp = cfg.udp;
    let mut results = Vec::new();
    for (batch, ds) in set.chunks(6).enumerate() {
        std::thread::scope(|sc| {
            let tasks: Vec<_> =
                ds.iter().enumerate().map(|(i, d)| sc.spawn(move || prepare_phone(d, batch * 6 + i, udp))).collect();
            for task in tasks {
                results.push(task.join().ok().flatten());
            }
        });
    }

    let mut backends: Vec<pool::Backend> = Vec::new();
    let mut udp_any = false;
    let mut phone_outdated = false;
    let baseline = StatsAcc::default();
    for (b, ok, stats) in results.into_iter().flatten() {
        links::init(&b, &cfg.source(&b.serial));
        udp_any |= ok;
        phone_outdated |= stats.is_none() && !b.serial.starts_with("win:");
        backends.push(b);
    }
    if backends.is_empty() {
        return Err("هیچ منبعی آماده نشد. برنامه گوشی و اتصال شبکه رو بررسی کن".into());
    }
    let pool = pool::Pool::new(backends, cfg.pool_sticky);
    pool.profile.store(cfg.profile, Ordering::Relaxed);
    if pool.alive_count() == 0 {
        *POOL.lock().unwrap() = Some(pool);
        return Err("همهٔ منابع به سقف مصرف رسیدن".into());
    }
    let unavailable = set.len() - pool.len();
    let phone_ver = if set.iter().any(|d| d.adapter.is_none()) { phone_version() } else { None };
    let ver = env!("CARGO_PKG_VERSION");
    phone_outdated |= phone_ver.as_ref().is_some_and(|v| newer(ver, v));
    let pc_outdated = phone_ver.as_ref().is_some_and(|v| newer(v, ver));
    *POOL.lock().unwrap() = Some(pool.clone());

    geo_protect(st)?;
    let child = start_split(st, cfg, pool)?;
    let (info, mut notes) = activate_tunnel(st, cfg, child, baseline)?;
    if unavailable > 0 {
        notes.push(format!("{unavailable} منبع آماده نشد. از قسمت منابع دوباره تلاش کن"));
    }
    Ok(ConnectInfo {
        phone_outdated,
        pc_outdated,
        ip: info.ip,
        country: info.country,
        country_code: info.code,
        notes,
        udp: if cfg.udp { Some(udp_any) } else { None },
    })
}

/// Switch a phone of the running connection off: no new connections, the open ones are cut (the
/// programs reconnect through the other phones), its app stops and its adb forwards go away.
fn phone_disable(serial: &str) {
    let Some(p) = current_pool() else { return };
    let Some(b) = p.get(serial) else { return };
    if b.usable() && p.alive_count() <= 1 {
        return;
    }
    b.enabled.store(false, Ordering::SeqCst);
    p.drop_pins_to(serial);
    p.kill_flows_of(serial);
    if serial.starts_with("win:") {
        return;
    }
    let _ = adb_on(
        serial,
        &["shell", "am", "broadcast", "-n", &format!("{PKG}/.StopReceiver"), "-a", &format!("{PKG}.STOP")],
    );
    clear_forwards(Some(serial));
}

// A failed parallel preparation leaves a hole. Pool indices are not port numbers.
fn available_slot(p: &pool::Pool) -> Option<usize> {
    let phones = p.list();
    (0..links::capacity()).find(|i| phones.iter().all(|b| b.socks != POOL_SOCKS_BASE + *i as u16))
}

/// Bring a switched-off phone back, or add a phone that was plugged in after the connection began.
fn phone_enable(st: &AppState, serial: &str, udp: bool) -> Result<(), String> {
    let Some(p) = current_pool() else {
        return Err("این اتصال با یه گوشی بالا اومده؛ گوشی جدید رو قبل از وصل شدن انتخاب کن".into());
    };
    let scan = scan_devices();
    let Some(d) = scan.ready.iter().find(|d| d.serial == serial).cloned() else {
        return Err("این گوشی به کامپیوتر وصل نیست".into());
    };
    let cfg = st.settings.lock().unwrap().clone();
    if d.adapter.is_some() && (cfg.geo_mode || cfg.geo_active) {
        return Err("اینترنت مستقیم با حالت کشور سازگار نیست".into());
    }
    match p.get(serial) {
        Some(b) => {
            let idx = usize::from(b.socks - POOL_SOCKS_BASE);
            let Some((nb, udp_ok, _)) = prepare_phone(&d, idx, udp) else {
                return Err("گوشی آماده نشد؛ اپ ShareNet نصب و USB debugging روشن باشه".into());
            };
            if b.meter.lane.load(Ordering::Relaxed) == 0 {
                let guard = st.relay.lock().unwrap();
                guard.as_ref().ok_or("اتصال بسته شده")?.add_lane(&b).map_err(|e| e.to_string())?;
            }
            *b.adapter.lock().unwrap() = *nb.adapter.lock().unwrap();
            b.meter.failures.store(0, Ordering::Relaxed);
            b.udp.store(nb.udp.load(Ordering::SeqCst) && udp_ok, Ordering::SeqCst);
            b.alive.store(true, Ordering::SeqCst);
            b.enabled.store(true, Ordering::SeqCst);
            Ok(())
        }
        None => {
            let idx = available_slot(&p).ok_or("پورت آزاد برای گوشی پیدا نشد")?;
            let Some((nb, _, _)) = prepare_phone(&d, idx, udp) else {
                return Err("گوشی آماده نشد؛ اپ ShareNet نصب و USB debugging روشن باشه".into());
            };
            links::init(&nb, &cfg.source(serial));
            let b = p.add(nb);
            let guard = st.relay.lock().unwrap();
            let relay = guard.as_ref().ok_or("اتصال بسته شده")?;
            if let Err(e) = relay.add_lane(&b) {
                b.enabled.store(false, Ordering::Relaxed);
                return Err(e.to_string());
            }
            Ok(())
        }
    }
}

fn release_kill_switch(st: &AppState) -> bool {
    if !st.killed.load(Ordering::SeqCst) { return true; }
    if !winfw::killswitch_off() && winfw::killswitch_active() { return false; }
    st.killed.store(false, Ordering::SeqCst);
    true
}

// Keep any previous kill-switch rule until the replacement tunnel has actually started.
fn activate_tunnel(st: &AppState, cfg: &Settings, child: Child, baseline: StatsAcc) -> Result<(NetworkInfo, Vec<String>), String> {
    *st.baseline.lock().unwrap() = Some(baseline);
    *st.tunnel.lock().unwrap() = Some(child);
    if cfg.split_mode == 3 && !cfg.blocked_apps.is_empty() {
        winfw::block_apps(&cfg.blocked_apps);
    }
    if !release_kill_switch(st) {
        return Err("باز کردن اینترنت از فایروال انجام نشد".into());
    }
    st.expected.store(true, Ordering::SeqCst);
    // Ordinary connections are ready now. Only country mode needs the result during setup.
    let info = if cfg.geo_mode { network_info() } else { NetworkInfo::default() };
    let notes = geo_apply(st, &info);
    usage::new_session();
    Ok((info, notes))
}

fn connect_inner(st: &AppState) -> Result<ConnectInfo, String> {
    kill_tunnel(st);
    st.expected.store(false, Ordering::SeqCst);

    st.missing.store(0, Ordering::SeqCst);
    st.proxy_missing.store(0, Ordering::SeqCst);
    let mut cfg = st.settings.lock().unwrap().clone();
    if cfg.geo_mode {
        cfg.split_mode = 0; // a program that bypasses the phone would show the real country
    }
    if cfg.cap_mb > 0 && cfg.used_bytes >= cfg.cap_mb.saturating_mul(1_048_576) {
        return Err("سقف حجم تموم شده؛ از «تنظیمات» مصرف رو صفر کن یا سقف رو بیشتر کن".into());
    }
    let split = matches!(cfg.split_mode, 1 | 2);
    if split && cfg.blocked_apps.is_empty() {
        return Err("حالت Split tunneling روشنه ولی لیست برنامه‌ها خالیه. از «تنظیمات» برنامه اضافه کن".into());
    }
    let (ds, _, ready) = device_status(false,&cfg);
    match ds.as_str() {
        "choose"=> return Err("در بخش منابع، یک مسیر اینترنت فعال کن".into()),
        "unauthorized" => return Err("روی گوشی پیام «Allow USB debugging» را تایید کنید".into()),
        "ready" => {}
        _ => return Err("گوشی پیدا نشد. اول کابل USB و بعد USB debugging رو بررسی کن".into()),
    }

    let set=chosen_set(&ready,&cfg);
    if set.is_empty() {return Err("یک منبع اینترنت فعال کن".into());}
    if find_tool("sing-box.exe").is_ok() || set.len()>1 || set[0].adapter.is_some() || cfg.source(&set[0].serial).cap_mb>0 {
        return connect_pool(st,&cfg,set);
    }

    if !app_installed_on_phone() {
        return Err("اپ ShareNet روی گوشی نصب نیست. دکمه «نصب روی گوشی» را بزنید".into());
    }

    let serial = SELECTED.lock().unwrap().clone().ok_or("گوشی پیدا نشد")?;
    forward(&serial, PORT, PORT)?;
    let udp_forwarded = cfg.udp && forward(&serial, UDP_PORT, UDP_PORT).is_ok();

    if !launch_and_wait_proxy(15) {
        return Err("پروکسی بالا نیامد. اپ را روی گوشی باز کنید و «شروع» را بزنید".into());
    }

    // An old phone app (from before stats / UDP existed) is never touched without the user's say-so:
    // we only notice it and let the UI offer an "update" button.
    // The Windows and phone apps must be the same version: older phone app -> "update" button,
    // newer phone app -> tell the user to update Windows.
    let pc_ver = env!("CARGO_PKG_VERSION");
    let ph_ver = phone_version();
    let mut baseline = StatsAcc::default();
    let stats = fetch_stats();
    if let Some(initial) = stats { baseline.ports.insert(PORT, initial); }
    let phone_outdated = stats.is_none() || ph_ver.as_deref().map(|v| newer(pc_ver, v)).unwrap_or(false);
    let pc_outdated = ph_ver.as_deref().map(|v| newer(v, pc_ver)).unwrap_or(false);

    // UDP needs the new phone app; an old one simply has nothing listening on the UDP port.
    let mut udp_ok = false;
    if udp_forwarded {
        for _ in 0..6 {
            if udpgw_probe() {
                udp_ok = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    }

    geo_protect(st)?;
    let child = if split {
        let backend = pool::Backend::new(&serial, "", PORT, UDP_PORT, udp_ok);
        start_split(st, &cfg, pool::Pool::new(vec![backend], false))?
    } else {
        let t2p = find_tool("tun2proxy-bin.exe")?;
        let mut child = spawn_tunnel(&t2p, udp_ok)?;
        std::thread::sleep(Duration::from_millis(2500));
        if let Ok(Some(code)) = child.try_wait() {
            if udp_ok {
                // this tunnel build may not know --udpgw-server: go on with TCP only
                udp_ok = false;
                child = spawn_tunnel(&t2p, false)?;
                std::thread::sleep(Duration::from_millis(2500));
                if let Ok(Some(code)) = child.try_wait() {
                    return Err(format!("تونل بلافاصله بسته شد (کد {code}). برنامه را با دسترسی ادمین اجرا کنید"));
                }
            } else {
                return Err(format!("تونل بلافاصله بسته شد (کد {code}). برنامه را با دسترسی ادمین اجرا کنید"));
            }
        }
        child
    };
    let (info, notes) = activate_tunnel(st, &cfg, child, baseline)?;
    Ok(ConnectInfo {
        phone_outdated,
        pc_outdated,
        ip: info.ip,
        country: info.country,
        country_code: info.code,
        notes,
        udp: if cfg.udp { Some(udp_ok) } else { None },
    })
}

/// Tell the phone app to stop sharing (so "disconnect" on the PC also switches the phone off).
fn stop_phone() {
    if let Some(pool) = current_pool() {
        for b in pool.list().iter() {
            if b.serial.starts_with("win:"){continue;}
            let _ = adb_on(&b.serial, &[
                "shell", "am", "broadcast",
                "-n", &format!("{PKG}/.StopReceiver"),
                "-a", &format!("{PKG}.STOP"),
            ]);
        }
        return;
    }
    let _ = adb(&[
        "shell", "am", "broadcast",
        "-n", &format!("{PKG}/.StopReceiver"),
        "-a", &format!("{PKG}.STOP"),
    ]);
}

/// The user (or a limit) ends the connection on purpose: nothing may stay blocked afterwards,
/// not even by the kill switch.
fn full_disconnect(st: &AppState) {
    let _guard = st.operation.lock().unwrap();
    dl::pause_all();
    usage::save(); // write the statistics down before anything is torn down
    let was_connected = st.expected.swap(false, Ordering::SeqCst);
    kill_tunnel(st);
    if was_connected {
        stop_phone();
        remove_forwards();
    }
    winfw::unblock_apps();
    release_kill_switch(st);
    geo_restore(st);
    settings::save(&st.settings.lock().unwrap());
}

/// Is the app running with administrator rights? (`fltmc` only works for admins.)
fn is_admin() -> bool {
    #[cfg(windows)]
    {
        let mut c = Command::new("cmd");
        hide(&mut c);
        return c
            .args(["/C", "fltmc >nul 2>&1"])
            .status()
            .map(|s| s.success())
            .unwrap_or(true);
    }
    #[cfg(not(windows))]
    true
}

/// Re-launch ShareNet through the Windows UAC prompt. If the user says "No" we stay open.
fn restart_as_admin(st: &AppState) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let script = format!(
        "try {{ Start-Process -FilePath '{}' -Verb RunAs -ErrorAction Stop; exit 0 }} catch {{ exit 1 }}",
        exe.display().to_string().replace('\'', "''")
    );
    let mut c = Command::new("powershell");
    hide(&mut c);
    let ok = c
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &script])
        .status()
        .map_err(|e| format!("اجرا نشد: {e}"))?;
    if ok.success() {
        kill_tunnel(st);
        std::process::exit(0);
    }
    Err("اجازه ادمین داده نشد. دوباره امتحان کن و توی پنجره ویندوز روی «Yes» بزن".into())
}

/// Stop our own helper processes, found by path. Same-named programs that belong to something
/// else (for example the user's own sing-box VPN client) are left alone.
fn kill_own(names: &[&str]) {
    let Ok(exe) = std::env::current_exe() else { return };
    let Some(dir) = exe.parent() else { return };
    let dir = format!(r"{}\", dir.display()).replace('\'', "''");
    let list = names.iter().map(|n| format!("'{n}'")).collect::<Vec<_>>().join(",");
    let script = format!(
        "Get-Process -Name {list} -ErrorAction SilentlyContinue | \
         Where-Object {{ $_.Path -and $_.Path.StartsWith('{dir}', [System.StringComparison]::OrdinalIgnoreCase) }} | \
         Stop-Process -Force -ErrorAction SilentlyContinue"
    );
    let mut c = Command::new("powershell");
    hide(&mut c);
    c.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &script])
        .stdin(Stdio::null());
    let _ = c.output();
}

/// A previous run that crashed may have left a tunnel process (and blocked-program rules) behind.
fn cleanup_stale() {
    kill_own(&["tun2proxy-bin", "sing-box"]);
    winfw::unblock_apps();
}

/// Stop every helper process that keeps files of the install folder open (adb's background
/// server is the usual one: it keeps running after the app closes and blocks the installer
/// with "DeleteFile failed; code 5").
fn kill_helpers() {
    let _ = adb(&["kill-server"]);
    kill_own(&["adb", "tun2proxy-bin", "sing-box"]);
    std::thread::sleep(Duration::from_millis(600));
}

fn show_progress(weak: &Weak<MainWindow>, text: String, progress: f32) {
    let _ = weak.upgrade_in_event_loop(move |ui| {
        ui.set_update_text(text.into());
        ui.set_update_progress(progress);
    });
}

/// SHA-256 of a file as lowercase hex.
fn sha256_file(mut f: &std::fs::File) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

const INSTALLER: &str = "ShareNet-Windows-Setup.exe";
const MAX_INSTALLER: u64 = 256 * 1024 * 1024;

fn valid_update(url: &str, digest: &str) -> bool {
    let Some(tag) = url.strip_prefix(&format!("https://github.com/{REPO}/releases/download/"))
        .and_then(|path| path.strip_suffix(&format!("/{INSTALLER}"))) else { return false };
    let parts: Vec<_> = tag.strip_prefix('v').unwrap_or(tag).split('.').collect();
    (2..=4).contains(&parts.len()) && parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        && digest.strip_prefix("sha256:").is_some_and(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
}

struct PendingInstaller(PathBuf);

impl Drop for PendingInstaller {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Download the new installer to %TEMP% (with a live percentage), launch it and quit so it can
/// replace the files.
fn download_and_run_update(st: &AppState, weak: &Weak<MainWindow>, url: &str, digest: &str) -> Result<(), String> {
    use std::io::{Read, Write};
    if !valid_update(url, digest) {
        return Err("آدرس به‌روزرسانی معتبر نیست".into());
    }
    // not a fixed, guessable name: other programs must not be able to pre-place or swap the file
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tag = format!("{}-{nonce:x}", std::process::id());
    let dest = std::env::temp_dir().join(format!("ShareNet-Setup-{tag}.exe"));
    let resp = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(30))
        .build()
        .get(url)
        .set("User-Agent", "ShareNet-Updater")
        .call()
        .map_err(|e| format!("دانلود ناموفق بود: {e}"))?;
    let total: u64 = resp
        .header("Content-Length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if total > MAX_INSTALLER || resp.status() != 200 || !resp.get_url().starts_with("https://") {
        return Err("پاسخ سرور به‌روزرسانی معتبر نیست".into());
    }
    let mut reader = resp.into_reader();
    let mut done: u64 = 0;
    let mut last_pct: i32 = -1;
    let file = std::fs::File::create_new(&dest).map_err(|e| e.to_string())?;
    let _cleanup = PendingInstaller(dest.clone());
    {
        let mut file = file;
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|e| format!("دانلود قطع شد: {e}"))?;
            if n == 0 {
                break;
            }
            if done + n as u64 > MAX_INSTALLER { return Err("فایل به‌روزرسانی بیش از حد بزرگه".into()); }
            file.write_all(&buf[..n])
                .map_err(|e| format!("ذخیره فایل ناموفق بود: {e}"))?;
            done += n as u64;
            if total > 0 {
                let pct = (done * 100 / total) as i32;
                if pct != last_pct {
                    last_pct = pct;
                    show_progress(weak, format!("دانلود نسخه جدید… {pct}٪"), pct as f32 / 100.0);
                }
            } else {
                let mb = (done / 1_048_576) as i32;
                if mb != last_pct {
                    last_pct = mb;
                    show_progress(weak, format!("دانلود نسخه جدید… {mb} مگابایت"), -1.0);
                }
            }
        }
        file.sync_all().map_err(|e| e.to_string())?;
    }
    if total > 0 && done != total {
        return Err("دانلود کامل نشد، دوباره امتحان کن".into());
    }
    // the installer runs with administrator rights: only run exactly what GitHub published
    let want = digest.trim().trim_start_matches("sha256:").to_lowercase();
    // Keep this handle through CreateProcess. On Windows deny writes and renames during verification.
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1); // FILE_SHARE_READ
    }
    let verified = options.open(&dest).map_err(|e| e.to_string())?;
    let got = sha256_file(&verified)?;
    if want.is_empty() || got != want {
        return Err("فایل دانلودشده با فایل اصلی نمی‌خونه (هش اشتباهه)؛ برای امنیت نصبش نکردم".into());
    }
    show_progress(weak, "دارم نصب‌کننده رو باز می‌کنم…".into(), 1.0);
    full_disconnect(st);
    kill_helpers();
    Command::new(&dest)
        .spawn()
        .map_err(|e| format!("اجرای نصب‌کننده ناموفق بود: {e}"))?;
    std::process::exit(0);
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    digest: Option<String>,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    assets: Vec<Asset>,
}

/// is version `a` newer than `b`?
fn newer(a: &str, b: &str) -> bool {
    let parse = |v: &str| -> Vec<u32> {
        v.trim_start_matches('v')
            .split('.')
            .map(|x| x.parse::<u32>().unwrap_or(0))
            .collect()
    };
    let (x, y) = (parse(a), parse(b));
    for i in 0..x.len().max(y.len()) {
        let (p, q) = (x.get(i).copied().unwrap_or(0), y.get(i).copied().unwrap_or(0));
        if p != q {
            return p > q;
        }
    }
    false
}

fn check_update(weak: Weak<MainWindow>, sh: Arc<Shared>) {
    std::thread::spawn(move || {
        let Ok(resp) = ureq::get(&format!("https://api.github.com/repos/{REPO}/releases/latest"))
            .set("User-Agent", "ShareNet-Updater")
            .set("Accept", "application/vnd.github+json")
            .timeout(Duration::from_secs(10))
            .call()
        else {
            return;
        };
        let Ok(body) = resp.into_string() else { return };
        let Ok(rel) = serde_json::from_str::<Release>(&body) else { return };
        let Some(asset) = rel
            .assets
            .iter()
            .find(|a| a.name == INSTALLER && a.browser_download_url == format!("https://github.com/{REPO}/releases/download/{}/{INSTALLER}", rel.tag_name))
        else {
            return;
        };
        if !newer(&rel.tag_name, env!("CARGO_PKG_VERSION")) {
            return;
        }
        // without a published SHA-256 we cannot verify the installer, so we do not offer it
        let Some(digest) = asset.digest.clone().filter(|d| valid_update(&asset.browser_download_url, d)) else {
            return;
        };
        *sh.update_digest.lock().unwrap() = Some(digest);
        *sh.update_url.lock().unwrap() = Some(asset.browser_download_url.clone());
        let text = format!("نسخه {} اومده", rel.tag_name);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            ui.set_update_text(text.into());
            ui.set_update_visible(true);
        });
    });
}

// ---------------------------------------------------------------------------------------------
// Diagnostics
// ---------------------------------------------------------------------------------------------

struct DiagRow {
    /// 0 = fine, 1 = needs attention, 2 = broken
    state: i32,
    title: String,
    hint: String,
}

fn row(state: i32, title: impl Into<String>, hint: impl Into<String>) -> DiagRow {
    DiagRow { state, title: title.into(), hint: hint.into() }
}

fn run_diagnostics(sh: &Shared) -> Vec<DiagRow> {
    let mut rows: Vec<DiagRow> = Vec::new();
    let connected = tunnel_alive(&sh.st);
    let cfg = sh.st.settings.lock().unwrap().clone();

    if sh.admin {
        rows.push(row(0, "دسترسی ادمین داریم", ""));
    } else {
        rows.push(row(2, "دسترسی ادمین نداریم", "برنامه رو با دکمه «اجرا با دسترسی ادمین» دوباره باز کن"));
    }

    let needed = vec!["adb.exe", "sing-box.exe", "wintun.dll", "sharenet.apk"];
    let missing: Vec<&str> = needed.into_iter().filter(|n| find_tool(n).is_err()).collect();
    if missing.is_empty() {
        rows.push(row(0, "فایل‌های برنامه سالمن", ""));
    } else {
        rows.push(row(
            2,
            "فایل‌های برنامه ناقصه",
            format!("{} کنار برنامه نیست. ShareNet رو دوباره نصب کن", missing.join("، ")),
        ));
    }

    let (ds, chosen, ready) = device_status(connected,&cfg);
    let direct=chosen.as_ref().is_some_and(|d|d.adapter.is_some());
    match ds.as_str() {
        "ready" => {
            let name = chosen.map(|d| d.name).unwrap_or_default();
            let extra = if ready.len() > 1 { format!(" (از بین {} منبع)", ready.len()) } else { String::new() };
            rows.push(row(0, format!("منبع پیدا شد: {name}{extra}"), ""));
        }
        "unauthorized" => rows.push(row(
            2,
            "گوشی اجازه USB debugging نداده",
            "صفحه گوشی رو روشن کن و توی پیام Allow USB debugging روی Allow بزن",
        )),
        _ => rows.push(row(
            2,
            "گوشی پیدا نشد",
            "USB debugging رو روشن کن، کابل داده بزن و حالت USB رو روی File Transfer بذار",
        )),
    }

    if ds == "ready" && !direct {
        if app_installed_on_phone() {
            rows.push(row(0, "اپ ShareNet روی گوشی نصبه", ""));
        } else {
            rows.push(row(
                2,
                "اپ ShareNet روی گوشی نصب نیست",
                "دکمه «آپدیت اپ گوشی» پایین همین صفحه رو بزن",
            ));
        }
        let ping_ok = match adb(&["shell", "ping", "-c", "1", "-W", "3", "1.1.1.1"]) {
            Ok(o) => o.contains("bytes from"),
            Err(_) => false,
        };
        if ping_ok {
            rows.push(row(0, "گوشی به اینترنت وصله", ""));
        } else {
            rows.push(row(
                1,
                "از گوشی به اینترنت نرسیدیم",
                "اینترنت یا VPN گوشی رو چک کن (بعضی VPNها ping رو نمی‌دن، پس این همیشه مشکل نیست)",
            ));
        }
    }

    if connected {
        if socks_probe_port(primary_port()) {
            rows.push(row(0, "پروکسی جواب می‌ده", ""));
        } else {
            rows.push(row(2, "پروکسی جواب نمی‌ده", "اشتراک روی گوشی خاموش شده؛ یه بار قطع و دوباره وصل کن"));
        }
        if cfg.udp {
            if udpgw_probe() {
                rows.push(row(0, "UDP فعاله", ""));
            } else {
                rows.push(row(
                    1,
                    "UDP جواب نمی‌ده",
                    "اپ گوشی قدیمیه؛ «آپدیت اپ گوشی» رو بزن (باید وصل نباشی) و دوباره وصل شو",
                ));
            }
        } else {
            rows.push(row(1, "UDP توی تنظیمات خاموشه", "بازی آنلاین و تماس تصویری ممکنه کار نکنه"));
        }
        match network_info().ip {
            Some(ip) => rows.push(row(0, format!("اینترنت از مسیر انتخابی کار می‌کنه ({ip})"), "")),
            None => rows.push(row(
                2,
                "از مسیر انتخابی به اینترنت نرسیدیم",
                "اینترنت یا VPN گوشی رو چک کن، بعد قطع و وصل کن",
            )),
        }
    } else {
        rows.push(row(0, "الان وصل نیستی", "تست پروکسی، UDP و آیپی فقط موقع اتصال انجام می‌شه"));
    }

    if sh.st.killed.load(Ordering::SeqCst) {
        rows.push(row(
            1,
            "کیل سویچ اینترنت PC رو بسته",
            "دکمه «اینترنت عادی» بالای برنامه رو بزن یا دوباره وصل شو",
        ));
    }
    rows
}

fn report_text(rows: &[DiagRow]) -> String {
    let mut t = format!("\u{FEFF}ShareNet {} - گزارش تشخیص مشکل\r\n\r\n", env!("CARGO_PKG_VERSION"));
    for r in rows {
        let tag = match r.state {
            0 => "[OK]  ",
            1 => "[!]   ",
            _ => "[FAIL]",
        };
        t.push_str(&format!("{tag} {}\r\n", r.title));
        if !r.hint.is_empty() {
            t.push_str(&format!("       {}\r\n", r.hint));
        }
    }
    t
}

fn start_diag(weak: Weak<MainWindow>, sh: Arc<Shared>) {
    if sh.diag_busy.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = weak.upgrade_in_event_loop(|ui| {
        ui.set_diag_busy(true);
        ui.set_diag_note("دارم چک می‌کنم…".into());
    });
    std::thread::spawn(move || {
        let rows = run_diagnostics(&sh);
        let bad = rows.iter().filter(|r| r.state == 2).count();
        let warn = rows.iter().filter(|r| r.state == 1).count();
        let note = if bad == 0 && warn == 0 {
            "همه‌چی درسته".to_string()
        } else if bad == 0 {
            format!("{warn} مورد نیاز به توجه داره")
        } else {
            format!("{bad} مورد مشکل داره")
        };
        // must match DiagRow's height in app.slint (48 or 96, plus 8 spacing)
        let height: f32 = rows.iter().map(|r| if r.hint.is_empty() { 56.0 } else { 104.0 }).sum();
        *sh.last_report.lock().unwrap() = report_text(&rows);
        let data: Vec<(i32, String, String)> = rows.into_iter().map(|r| (r.state, r.title, r.hint)).collect();
        sh.diag_busy.store(false, Ordering::SeqCst);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let items: Vec<DiagItem> = data
                .into_iter()
                .map(|(state, title, hint)| DiagItem { state, title: title.into(), hint: hint.into() })
                .collect();
            ui.set_diag_items(ModelRc::new(VecModel::from(items)));
            ui.set_diag_height(height);
            ui.set_diag_note(note.into());
            ui.set_diag_busy(false);
        });
    });
}

// ---------------------------------------------------------------------------------------------
// UI side
// ---------------------------------------------------------------------------------------------

fn fmt_bytes(n: u64) -> String {
    let f = n as f64;
    if f < 1024.0 {
        format!("{n} B")
    } else if f < 1_048_576.0 {
        format!("{:.0} KB", f / 1024.0)
    } else if f < 1_073_741_824.0 {
        format!("{:.1} MB", f / 1_048_576.0)
    } else {
        format!("{:.2} GB", f / 1_073_741_824.0)
    }
}

/// One row of the download list, as plain data (it travels from the worker thread to the window).
struct DlRow {
    id: u64,
    name: String,
    /// 0 waiting, 1 running, 2 done, 3 failed, 4 cancelled, 5 paused
    state: i32,
    progress: f32,
    size: String,
    speed: String,
    detail: String,
    category: i32,
}

static DL_SNAP: Mutex<Vec<DlRow>> = Mutex::new(Vec::new());

fn dl_ui_state(st: u8) -> i32 {
    match st {
        dl::QUEUED => 0,
        dl::DONE => 2,
        dl::FAILED => 3,
        dl::CANCELLED => 4,
        dl::PAUSED => 5,
        _ => 1,
    }
}

/// The phones that can carry downloads right now: (name, local proxy port).
fn dl_phones() -> Vec<(String, u16)> {
    match current_pool() {
        Some(p) => p.list().iter().filter(|b| b.usable()).map(|b| (b.name.clone(), b.meter.lane.load(Ordering::Relaxed))).filter(|(_,port)|*port!=0).collect(),
        None => vec![("گوشی".to_string(), PORT)],
    }
}

fn fmt_eta(secs: u64) -> String {
    if secs < 60 {
        format!("{secs} ثانیه")
    } else if secs < 3600 {
        format!("{} دقیقه", secs / 60)
    } else {
        format!("{} ساعت و {} دقیقه", secs / 3600, (secs % 3600) / 60)
    }
}

/// Once a second: starts the next download of the queue, keeps the saved list up to date and
/// works out how far every download is and how fast each phone delivers.
fn spawn_dl_thread(sh: Arc<Shared>) {
    std::thread::spawn(move || {
        // job id -> (bytes at the last look, smoothed speed)
        let mut rates: std::collections::HashMap<u64, (u64, f64)> = std::collections::HashMap::new();
        // (job id, phone number) -> (bytes at the last look, smoothed speed)
        let mut ph_rates: std::collections::HashMap<(u64, usize), (u64, f64)> = std::collections::HashMap::new();
        let mut t = Instant::now();
        loop {
            std::thread::sleep(Duration::from_millis(1000));
            let cfg = sh.st.settings.lock().unwrap().clone();
            dl::set_config(&cfg.dl_dir, cfg.dl_sort);
            if tunnel_alive(&sh.st) && !sh.busy.load(Ordering::SeqCst) {
                dl::schedule(&dl_phones(), cfg.dl_mode);
            }
            dl::save_if_dirty();

            let now = Instant::now();
            let dt = now.duration_since(t).as_secs_f64().max(0.2);
            t = now;
            let jobs = dl::jobs();
            let ids: Vec<u64> = jobs.iter().map(|j| j.id).collect();
            rates.retain(|id, _| ids.contains(id));
            ph_rates.retain(|(id, _), _| ids.contains(id));
            let mut rows: Vec<DlRow> = Vec::new();
            for j in &jobs {
                let st = j.state.load(Ordering::SeqCst);
                let total = j.total.load(Ordering::SeqCst);
                let done = j.done.load(Ordering::SeqCst);
                let active = j.is_active();
                let e = rates.entry(j.id).or_insert((done, 0.0));
                let inst = if active { done.saturating_sub(e.0) as f64 / dt } else { 0.0 };
                e.0 = done;
                e.1 = if !active { 0.0 } else if e.1 == 0.0 { inst } else { e.1 * 0.6 + inst * 0.4 };
                let rate = e.1;

                let mut detail = String::new();
                let mut speed = String::new();
                if active {
                    speed = fmt_rate(rate);
                    if rate > 1.0 && total > done {
                        speed = format!("{} · {}", speed, fmt_eta(((total - done) as f64 / rate) as u64));
                    }
                    let bytes = j.phone_bytes();
                    if bytes.len() > 1 {
                        let mut parts: Vec<String> = Vec::new();
                        for (i, (name, b)) in bytes.iter().enumerate() {
                            let pe = ph_rates.entry((j.id, i)).or_insert((*b, 0.0));
                            let r = b.saturating_sub(pe.0) as f64 / dt;
                            pe.0 = *b;
                            pe.1 = if pe.1 == 0.0 { r } else { pe.1 * 0.6 + r * 0.4 };
                            parts.push(format!("{name} {}", fmt_rate(pe.1)));
                        }
                        detail = parts.join(" · ");
                    } else if let Some((name, _)) = bytes.first() {
                        detail = format!("با {name}");
                    }
                } else {
                    match st {
                        dl::QUEUED => detail = "توی صف".to_string(),
                        dl::PAUSED => {
                            let resumable = !j.meta.lock().unwrap().done_chunks.is_empty();
                            detail = if resumable { "متوقف شده؛ ادامه می‌ده از همین جا".to_string() } else { "متوقف شده؛ از اول شروع می‌شه".to_string() };
                        }
                        dl::FAILED => detail = j.error.lock().unwrap().clone(),
                        dl::CANCELLED => detail = "لغو شد".to_string(),
                        _ => {}
                    }
                }
                let name = {
                    let n = j.file_name.lock().unwrap().clone();
                    if n.is_empty() { j.url.clone() } else { n }
                };
                let size = if st == dl::DONE {
                    fmt_bytes(total.max(done))
                } else if total > 0 {
                    format!("{} / {}", fmt_bytes(done), fmt_bytes(total))
                } else {
                    fmt_bytes(done)
                };
                rows.push(DlRow {
                    id: j.id,
                    name,
                    state: dl_ui_state(st),
                    progress: if st == dl::DONE { 1.0 } else if total > 0 { (done as f64 / total as f64).min(1.0) as f32 } else { 0.0 },
                    size,
                    speed,
                    detail,
                    category: j.category.load(Ordering::SeqCst) as i32,
                });
            }
            *DL_SNAP.lock().unwrap() = rows;
        }
    });
}

fn fmt_rate(bytes_per_sec: f64) -> String {
    format!("{}/s", fmt_bytes(bytes_per_sec as u64))
}

fn usage_label(s: &Settings) -> String {
    if s.cap_mb > 0 {
        format!("مصرف: {} از {}", fmt_bytes(s.used_bytes), settings::cap_label(s.cap_mb))
    } else {
        format!("مصرف: {}", fmt_bytes(s.used_bytes))
    }
}

fn file_name(p: &str) -> String {
    Path::new(p)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| p.to_string())
}

fn sync_settings_ui(ui: &MainWindow, s: &Settings) {
    ui.set_kill_switch(s.kill_switch);
    ui.set_udp_on(s.udp);
    ui.set_pool_sticky(s.pool_sticky);
    ui.set_profile(s.profile.min(4) as i32);
    ui.set_dl_mode(s.dl_mode as i32);
    ui.set_dl_sort(s.dl_sort);
    ui.set_dl_dir_text(
        if s.dl_dir.trim().is_empty() { "پوشه‌ی Downloads (پیش‌فرض)".to_string() } else { s.dl_dir.clone() }.into(),
    );
    ui.set_app_monitor(s.app_monitor);
    ui.set_geo_mode(s.geo_mode);
    ui.set_split_on(s.split_mode == 1 || s.split_mode == 2);
    ui.set_split_mode(s.split_pref as i32);
    ui.set_split_desc(settings::split_mode_desc(if s.split_mode == 0 { 0 } else { s.split_pref }).into());
    ui.set_split_mode_text(settings::split_mode_text(s.split_mode).into());
    ui.set_cap_text(settings::cap_label(s.cap_mb).into());
    ui.set_usage_text(usage_label(s).into());
    let items: Vec<AppItem> = s
        .blocked_apps
        .iter()
        .map(|p| AppItem { name: file_name(p).into(), path: p.clone().into() })
        .collect();
    ui.set_blocked_apps(ModelRc::new(VecModel::from(items)));
}

/// Change a setting, save it to disk and hand back a copy.
fn update_settings(sh: &Shared, f: impl FnOnce(&mut Settings)) -> Settings {
    let mut g = sh.st.settings.lock().unwrap();
    f(&mut g);
    settings::save(&g);
    g.clone()
}

fn render(ui: &MainWindow) {
    let c = ui.get_connected();
    let waiting=c && current_pool().is_some_and(|p|p.alive_count()==0);
    ui.set_waiting_for_source(waiting);
    ui.set_title_text(if waiting {"در انتظار شبکه"} else if c { "وصله" } else { "قطعه" }.into());
    if !ui.get_busy() {
        ui.set_sub_text(
            if waiting {
                "منابع و سقف مصرف رو بررسی کن. اتصال خودکار دوباره تلاش می‌کنه"
            } else if c {
                "اتصال‌های جدید بین منابع فعال پخش می‌شن"
            } else {
                "منابع اینترنت رو انتخاب کن و دکمه رو بزن"
            }
            .into(),
        );
    }
    if !c || waiting {
        if ui.get_ip_busy() || ui.get_ip_visible() {
            ui.set_ip_request(ui.get_ip_request().wrapping_add(1));
        }
        ui.set_ip_busy(false);
        ui.set_total_rate("0 B/s".into());
        if !c { sync_model(ui.get_speed_history(),vec![0.0f32;60]); ui.set_peak_text("0 B/s".into()); }
        ui.set_down_text("0 B/s".into());
        ui.set_up_text("0 B/s".into());
        ui.set_ip_visible(false);
        ui.set_ip_country("".into());
        ui.set_has_flag(false);
    }
}

fn show_msg(ui: &MainWindow, msg: &str, info: bool) {
    ui.set_error_text(msg.into());
    ui.set_error_info(info);
}

fn set_busy(sh: &Shared, ui: &MainWindow, v: bool, text: &str) {
    sh.busy.store(v, Ordering::SeqCst);
    ui.set_busy(v);
    if !text.is_empty() {
        ui.set_sub_text(text.into());
    }
}

fn show_gate(ui: &MainWindow, kind: &str) {
    if ui.get_gate_kind().as_str() != kind {
        let (icon, title, text, steps): (&str, &str, &str, Vec<&str>) = match kind {
            "admin" => (
                "!",
                "ShareNet دسترسی ادمین می‌خواد",
                "برای ساختن کارت شبکه مجازی و رد کردن اینترنت گوشی از کل کامپیوتر، ویندوز باید اجازه بده. (برنامه‌هایی مثل PdaNet این اجازه رو موقع نصب می‌گیرن، ما موقع باز شدن.)",
                vec!["روی دکمه پایین بزن", "توی پنجره ویندوز روی «Yes» بزن", "برنامه خودش دوباره باز می‌شه"],
            ),
            "unauthorized" => (
                "!",
                "اجازه رو تایید کن",
                "گوشی وصله ولی هنوز اجازه ندادی.",
                vec![
                    "صفحه گوشی رو روشن و قفلش رو باز کن",
                    "توی پیام «Allow USB debugging?» تیک «Always allow» رو بزن و Allow رو بزن",
                ],
            ),
            "choose" => (
                "⇄",
                "منبع اینترنت رو انتخاب کن",
                "از منوی منابع، وای‌فای، کابل شبکه یا مودم رو فعال کن. برای استفاده از اینترنت گوشی هم می‌تونی کابل USB رو وصل کنی.",
                vec!["فقط منابع مورد اعتماد رو انتخاب کن", "به خانه برگرد و دکمهٔ اتصال رو بزن"],
            ),
            "no_app" => (
                "↓",
                "برنامه روی گوشی نصب نیست",
                "گوشی آماده‌ست. فقط ShareNet رو روش نصب کن (حدود ۱ مگابایت).",
                vec![],
            ),
            _ => (
                "!",
                "گوشی وصل نیست؟",
                "گوشی پیدا نشد. اول مطمئن شو کابل USB بین گوشی و کامپیوتر وصله، بعد USB debugging رو چک کن.",
                vec![
                    "کابل رو وصل کن (کابل داده، نه فقط شارژ)",
                    "توی گوشی: تنظیمات ‹ درباره گوشی ‹ «شماره بیلد» رو ۷ بار بزن",
                    "برو تو «گزینه‌های توسعه‌دهنده» و USB debugging رو روشن کن",
                    "گوشی رو با کابل داده (نه فقط شارژ) وصل کن و حالت USB رو روی File Transfer بذار",
                    "هنوز پیدا نشد؟ درایور USB گوشی رو روی ویندوز نصب کن",
                ],
            ),
        };
        ui.set_gate_icon(icon.into());
        ui.set_gate_title(title.into());
        ui.set_gate_text(text.into());
        let model: Vec<SharedString> = steps.into_iter().map(SharedString::from).collect();
        ui.set_gate_steps(ModelRc::new(VecModel::from(model)));
        ui.set_gate_kind(kind.into());
    }
    ui.set_view(1);
    ui.set_base_view(1);
}

fn apply_status(ui: &MainWindow, sh: &Shared, s: Status) {
    *sh.devs.lock().unwrap() = s.devices.clone();
    let recovered = ui.get_connected() && ui.get_waiting_for_source() && s.pool_size > 0 && s.connected;
    ui.set_connected(s.connected);
    if recovered {ui.invoke_ip_refresh();}
    ui.set_dev_ok(s.device_state == "ready");
    ui.set_kill_active(s.kill_active);

    // a phone is "on" when it takes part in the next (or the current) connection
    let in_use: Vec<String> = match current_pool() {
        Some(p) => p.list().iter().filter(|b| b.enabled.load(Ordering::SeqCst)).map(|b| b.serial.clone()).collect(),
        None => chosen_set(&s.devices,&sh.st.settings.lock().unwrap()).into_iter().map(|d| d.serial).collect(),
    };
    let chips: Vec<DeviceItem> = s
        .devices
        .iter()
        .map(|d| DeviceItem { name: d.name.clone().into(), selected: in_use.contains(&d.serial) })
        .collect();
    ui.set_has_direct(s.devices.iter().any(|d|d.adapter.is_some()));
    sync_model(ui.get_devices(), chips);

    if s.dropped {
        let mut msg = match s.dropped_reason.as_str() {
            "phone_stopped" => "اشتراک از طرف گوشی خاموش شد، پس اتصال هم بسته شد",
            "tunnel" => "تونل ناگهانی بسته شد و اتصال قطع شد",
            _ => "گوشی از کامپیوتر جدا شد و اتصال بسته شد",
        }
        .to_string();
        if s.kill_active {
            msg.push_str(" — کیل سویچ اینترنت PC رو بست");
        } else if sh.st.settings.lock().unwrap().kill_switch {
            msg.push_str(" — فایروال نتونست اینترنت رو ببنده");
        }
        show_msg(ui, &msg, true);
    }

    // which main screen "home" in the sidebar leads to
    let ready = s.connected || (s.device_state == "ready" && s.app_installed);
    ui.set_base_view(if ready { 0 } else { 1 });

    // the diagnostics / settings screens must not be pulled away by the background check
    let on_main = ui.get_view() < 2;
    if s.connected || (s.device_state == "ready" && s.app_installed) {
        if on_main {
            ui.set_view(0);
            ui.set_gate_kind("".into());
        }
        ui.set_phone_text(
            match &s.device {
                _ if s.pool_size > 1 => format!("وصله: {} منبع با هم", s.pool_size),
                _ if s.connected && current_pool().is_some() && s.pool_size==0 => "در انتظار اینترنت".into(),
                Some(d) => d.clone(),
                None => "وصله".to_string(),
            }
            .into(),
        );
    } else if on_main {
        if s.device_state == "choose" {
            show_gate(ui,"choose");
        } else if s.device_state == "unauthorized" {
            show_gate(ui, "unauthorized");
        } else if s.device_state == "ready" {
            show_gate(ui, "no_app");
        } else {
            show_gate(ui, "no_device");
        }
    }
    render(ui);
}

/// Where the chosen theme ("dark" / "light") is remembered.
fn theme_file() -> Option<PathBuf> {
    Some(settings::data_dir()?.join("theme.txt"))
}

fn initial_dark() -> bool {
    if let Some(p) = theme_file() {
        if let Ok(t) = std::fs::read_to_string(p) {
            match t.trim() {
                "dark" => return true,
                "light" => return false,
                _ => {}
            }
        }
    }
    // the design is dark first; the user can switch to light and that choice is remembered
    true
}

/// Windows file picker (through PowerShell, so no extra dependency). Returns the chosen .exe paths.
/// Let the user choose a folder (the usual Windows folder dialog).
fn pick_folder() -> Option<String> {
    #[cfg(windows)]
    {
        let script = "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
            Add-Type -AssemblyName System.Windows.Forms; \
            $o = New-Object System.Windows.Forms.Form; $o.TopMost = $true; \
            $d = New-Object System.Windows.Forms.FolderBrowserDialog; \
            if ($d.ShowDialog($o) -eq [System.Windows.Forms.DialogResult]::OK) { $d.SelectedPath }";
        let mut c = Command::new("powershell");
        hide(&mut c);
        c.args(["-NoProfile", "-STA", "-ExecutionPolicy", "Bypass", "-Command", script]).stdin(Stdio::null());
        let out = c.output().ok()?;
        let p = String::from_utf8_lossy(&out.stdout).lines().next().unwrap_or("").trim().to_string();
        return if p.is_empty() { None } else { Some(p) };
    }
    #[cfg(not(windows))]
    None
}

/// Show `items` in a model that is already on screen: when the rows are the same ones only the
/// changed values are written (so nothing blinks and no row animation restarts).
fn sync_rows<T: Clone + PartialEq + 'static>(m: &VecModel<T>, items: Vec<T>, same: impl Fn(&T, &T) -> bool) {
    let n = m.row_count();
    let same_shape = n == items.len() && (0..n).all(|i| m.row_data(i).map(|o| same(&o, &items[i])).unwrap_or(false));
    if same_shape {
        for (i, it) in items.into_iter().enumerate() {
            if m.row_data(i).as_ref() != Some(&it) {
                m.set_row_data(i, it);
            }
        }
    } else {
        m.set_vec(items);
    }
}

fn check_items() -> Vec<CheckItem> {
    CHECKS
        .lock()
        .unwrap()
        .iter()
        .map(|(url, c)| CheckItem {
            name: if c.name.is_empty() { url.clone() } else { c.name.clone() }.into(),
            size: if c.total > 0 { fmt_bytes(c.total) } else { "نامعلوم".to_string() }.into(),
            message: c.message.clone().into(),
            ok: c.ok,
            warn: c.warn,
            category: c.category as i32,
        })
        .collect()
}

/// Links that were checked and wait for the user's OK: (link, result).
static CHECKS: Mutex<Vec<(String, dl::Check)>> = Mutex::new(Vec::new());

/// The download list, from what the worker thread last measured.
fn sync_dl(dm: &VecModel<DlItem>) {
    let dl_rows: Vec<DlItem> = DL_SNAP
        .lock()
        .unwrap()
        .iter()
        .map(|r| DlItem {
            id: r.id as i32,
            name: r.name.clone().into(),
            state: r.state,
            progress: r.progress,
            size: r.size.clone().into(),
            speed: r.speed.clone().into(),
            detail: r.detail.clone().into(),
            category: r.category,
        })
        .collect();
    sync_rows(dm, dl_rows, |a, b| a.id == b.id);
}

fn pick_programs() -> Vec<String> {
    #[cfg(windows)]
    {
        let script = "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
            Add-Type -AssemblyName System.Windows.Forms; \
            $o = New-Object System.Windows.Forms.Form; $o.TopMost = $true; \
            $d = New-Object System.Windows.Forms.OpenFileDialog; \
            $d.Filter = 'Programs (*.exe)|*.exe'; $d.Multiselect = $true; \
            if ($d.ShowDialog($o) -eq [System.Windows.Forms.DialogResult]::OK) { $d.FileNames }";
        let mut c = Command::new("powershell");
        hide(&mut c);
        c.args(["-NoProfile", "-STA", "-ExecutionPolicy", "Bypass", "-Command", script])
            .stdin(Stdio::null());
        return match c.output() {
            Ok(o) => String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect(),
            Err(_) => Vec::new(),
        };
    }
    #[cfg(not(windows))]
    Vec::new()
}

#[cfg(windows)]
fn env_dir(var: &str, rest: &str) -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os(var)?).join(rest))
}

/// Every .lnk below `dir` (a few levels deep is plenty for the Start menu).
#[cfg(windows)]
fn collect_lnks(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            if depth < 4 {
                collect_lnks(&p, depth + 1, out);
            }
        } else if p
            .extension()
            .map(|x| x.to_string_lossy().eq_ignore_ascii_case("lnk"))
            .unwrap_or(false)
        {
            out.push(p);
        }
    }
}

/// `reg query` output -> the .exe paths found in its values.
#[cfg(windows)]
fn exes_from_reg(args: &[&str]) -> Vec<String> {
    let mut c = Command::new("reg");
    hide(&mut c);
    c.arg("query").args(args).stdin(Stdio::null());
    let Ok(o) = c.output() else { return Vec::new() };
    let text = String::from_utf8_lossy(&o.stdout);
    let mut out = Vec::new();
    for line in text.lines() {
        let Some(pos) = line.find("REG_SZ").or_else(|| line.find("REG_EXPAND_SZ")) else { continue };
        let tail = &line[pos..];
        let val = tail.splitn(2, char::is_whitespace).nth(1).unwrap_or("").trim();
        let mut v = val.trim_matches('"').to_string();
        if let Some(i) = v.to_lowercase().find(".exe") {
            v.truncate(i + 4);
        } else {
            continue;
        }
        let v = v.trim_matches('"').to_string();
        if !v.contains('%') && v.len() > 6 {
            out.push(v);
        }
    }
    out
}

/// Installed programs, found without starting PowerShell: Start-menu / Desktop shortcuts and the
/// registry lists Windows keeps (App Paths and the uninstall entries' icons). Takes a few 100 ms.
fn installed_programs() -> Vec<String> {
    #[cfg(windows)]
    {
        let mut out: Vec<String> = Vec::new();
        let mut lnks = Vec::new();
        for (var, rest) in [
            ("ProgramData", r"Microsoft\Windows\Start Menu\Programs"),
            ("APPDATA", r"Microsoft\Windows\Start Menu\Programs"),
            ("PUBLIC", "Desktop"),
            ("USERPROFILE", "Desktop"),
        ] {
            if let Some(d) = env_dir(var, rest) {
                collect_lnks(&d, 0, &mut lnks);
            }
        }
        for l in lnks {
            out.extend(lnk::targets(&l));
        }
        // the registry queries are slowish: run them side by side
        let jobs: Vec<std::thread::JoinHandle<Vec<String>>> = vec![
            std::thread::spawn(|| exes_from_reg(&[r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths", "/s", "/ve"])),
            std::thread::spawn(|| exes_from_reg(&[r"HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths", "/s", "/ve"])),
            std::thread::spawn(|| exes_from_reg(&[r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall", "/s", "/v", "DisplayIcon"])),
            std::thread::spawn(|| exes_from_reg(&[r"HKLM\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall", "/s", "/v", "DisplayIcon"])),
            std::thread::spawn(|| exes_from_reg(&[r"HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall", "/s", "/v", "DisplayIcon"])),
        ];
        for j in jobs {
            if let Ok(v) = j.join() {
                out.extend(v);
            }
        }
        out.retain(|p| p.to_lowercase().ends_with(".exe") && Path::new(p).exists());
        return out;
    }
    #[cfg(not(windows))]
    Vec::new()
}

/// Programs that are running right now (the part that needs PowerShell).
fn running_programs() -> Vec<String> {
    #[cfg(windows)]
    {
        let script = "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
            Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Path } | ForEach-Object { $_.Path } | Sort-Object -Unique";
        let mut c = Command::new("powershell");
        hide(&mut c);
        c.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])
            .stdin(Stdio::null());
        return match c.output() {
            Ok(o) => String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(|l| l.trim().to_string())
                .filter(|l| l.to_lowercase().ends_with(".exe"))
                .collect(),
            Err(_) => Vec::new(),
        };
    }
    #[cfg(not(windows))]
    Vec::new()
}

#[cfg(windows)]
fn decode_png(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::EXPAND);
    let mut reader = dec.read_info().ok()?;
    if reader.info().width > 1024 || reader.info().height > 1024 { return None; }
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let data = &buf[..info.buffer_size()];
    match (info.color_type, info.bit_depth) {
        (png::ColorType::Rgba, png::BitDepth::Eight) => Some((info.width, info.height, data.to_vec())),
        (png::ColorType::Rgb, png::BitDepth::Eight) => {
            let mut v = Vec::with_capacity(data.len() / 3 * 4);
            for px in data.chunks_exact(3) {
                v.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
            Some((info.width, info.height, v))
        }
        _ => None,
    }
}

/// Pull the icons out of the given programs (one PowerShell run for all of them).
fn extract_icons(paths: &[String]) -> Vec<(String, (u32, u32, Vec<u8>))> {
    #[cfg(windows)]
    {
        if paths.is_empty() {
            return Vec::new();
        }
        let tmp = std::env::temp_dir();
        let list = tmp.join("sharenet-icons-in.txt");
        let out_dir = tmp.join("sharenet-icons");
        let _ = std::fs::remove_dir_all(&out_dir);
        let _ = std::fs::create_dir_all(&out_dir);
        if std::fs::write(&list, paths.join("\n")).is_err() {
            return Vec::new();
        }
        let script = format!(
            "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
             Add-Type -AssemblyName System.Drawing; \
             $i = 0; \
             Get-Content -LiteralPath '{list}' -Encoding UTF8 | ForEach-Object {{ \
               $n = $i; $i++; \
               try {{ $ic = [System.Drawing.Icon]::ExtractAssociatedIcon($_); \
                     if ($ic) {{ $b = $ic.ToBitmap(); $b.Save('{out}\\' + $n + '.png', [System.Drawing.Imaging.ImageFormat]::Png); $b.Dispose(); $ic.Dispose() }} }} catch {{}} }}",
            list = list.display().to_string().replace('\'', "''"),
            out = out_dir.display().to_string().replace('\'', "''"),
        );
        let mut c = Command::new("powershell");
        hide(&mut c);
        c.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &script])
            .stdin(Stdio::null());
        let _ = c.output();
        let mut res = Vec::new();
        for (i, p) in paths.iter().enumerate() {
            if let Ok(bytes) = std::fs::read(out_dir.join(format!("{i}.png"))) {
                if let Some(img) = decode_png(&bytes) {
                    res.push((p.to_lowercase(), img));
                }
            }
        }
        let _ = std::fs::remove_dir_all(&out_dir);
        let _ = std::fs::remove_file(&list);
        return res;
    }
    #[cfg(not(windows))]
    {
        let _ = paths;
        Vec::new()
    }
}

/// (display name, path) pairs for the picker: no system folders, no ShareNet's own tools, no uninstallers.
fn picker_entries(paths: Vec<String>, keep: &[String]) -> Vec<(String, String)> {
    let skip_names = ["adb.exe", "tun2proxy-bin.exe", "sing-box.exe", "sharenet.exe"];
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<(String, String)> = Vec::new();
    for p in paths.into_iter().chain(keep.iter().cloned()) {
        let low = p.to_lowercase();
        let fname = file_name(&p);
        let fl = fname.to_lowercase();
        let already_chosen = keep.iter().any(|k| k.eq_ignore_ascii_case(&p));
        if !already_chosen
            && (low.starts_with("c:\\windows\\")
                || fl.contains("unins")
                || fl.contains("setup")
                || skip_names.contains(&fl.as_str()))
        {
            continue;
        }
        if !seen.insert(low) {
            continue;
        }
        let name = fname.trim_end_matches(".exe").trim_end_matches(".EXE").to_string();
        out.push((name, p));
    }
    out.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    out
}

/// Fill the picker list (search filter applied, chosen programs first, icons where we have them).
fn rebuild_pick(ui: &MainWindow, sh: &Shared) {
    let q = ui.get_pick_query().to_string().to_lowercase();
    let chosen = sh.st.settings.lock().unwrap().blocked_apps.clone();
    let is_chosen = |p: &str| chosen.iter().any(|c| c.eq_ignore_ascii_case(p));
    let mut shown: Vec<(String, String)> = sh
        .pick_all
        .lock()
        .unwrap()
        .iter()
        .filter(|(n, p)| q.is_empty() || n.to_lowercase().contains(&q) || p.to_lowercase().contains(&q))
        .cloned()
        .collect();
    shown.sort_by_key(|(_, p)| !is_chosen(p)); // stable: chosen first, then A-Z
    let icons = sh.icons.lock().unwrap();
    let items: Vec<PickItem> = shown
        .iter()
        .map(|(n, p)| {
            let icon = icons.get(&p.to_lowercase()).map(|(w, h, px)| {
                Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(px, *w, *h))
            });
            PickItem {
                name: n.clone().into(),
                path: p.clone().into(),
                selected: is_chosen(p),
                has_icon: icon.is_some(),
                icon: icon.unwrap_or_default(),
                letter: n.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default().into(),
            }
        })
        .collect();
    drop(icons);
    ui.set_pick_note(format!("{} برنامه", items.len()).into());
    let model = ui.get_pick_items();
    match model.as_any().downcast_ref::<VecModel<PickItem>>() {
        Some(vm) => vm.set_vec(items),
        None => ui.set_pick_items(ModelRc::new(VecModel::from(items))),
    }
    *sh.pick_shown.lock().unwrap() = shown;
}

/// Open the programs page: the list shows up at once from what we already know, then fills in.
fn start_pick_load(weak: Weak<MainWindow>, sh: Arc<Shared>) {
    if sh.pick_busy.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = weak.upgrade_in_event_loop({
        let sh = sh.clone();
        move |ui| {
            ui.set_pick_loading(true);
            if sh.pick_all.lock().unwrap().is_empty() {
                ui.set_pick_note("دارم برنامه‌ها رو می‌خونم…".into());
            }
            rebuild_pick(&ui, &sh);
        }
    });
    std::thread::spawn(move || {
        let keep = sh.st.settings.lock().unwrap().blocked_apps.clone();
        let refresh = |sh: &Arc<Shared>| {
            let sh2 = sh.clone();
            let _ = weak.upgrade_in_event_loop(move |ui| rebuild_pick(&ui, &sh2));
        };

        // 1) installed programs: quick
        let installed = installed_programs();
        *sh.pick_all.lock().unwrap() = picker_entries(installed.clone(), &keep);
        refresh(&sh);

        // 2) what is running right now
        let mut all = installed;
        all.extend(running_programs());
        *sh.pick_all.lock().unwrap() = picker_entries(all, &keep);
        refresh(&sh);

        // 3) icons, for the programs that do not have one yet
        let missing: Vec<String> = {
            let icons = sh.icons.lock().unwrap();
            sh.pick_all
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, p)| !icons.contains_key(&p.to_lowercase()))
                .map(|(_, p)| p.clone())
                .collect()
        };
        let got = extract_icons(&missing);
        {
            let mut icons = sh.icons.lock().unwrap();
            for (k, v) in got {
                icons.insert(k, v);
            }
        }
        sh.pick_busy.store(false, Ordering::SeqCst);
        let sh2 = sh.clone();
        let _ = weak.upgrade_in_event_loop(move |ui| {
            ui.set_pick_loading(false);
            rebuild_pick(&ui, &sh2);
        });
    });
}

/// Re-read the public IP (and country) through the phone and show it.
fn refresh_ip(weak: Weak<MainWindow>, request: i32) {
    let info = network_info();
    let ip = info.ip;
    let country = info.country.unwrap_or_default();
    let cc = info.code.unwrap_or_default();
    let _ = weak.upgrade_in_event_loop(move |ui| {
        if !ui.get_connected() || ui.get_ip_request() != request {
            return;
        }
        ui.set_ip_busy(false);
        if let Some(ip) = ip {
            ui.set_ip_text(ip.into());
            ui.set_ip_country(country.into());
            ui.set_ip_visible(true);
            if !cc.is_empty() {
                show_flag(ui.as_weak(), cc, request);
            } else {
                ui.set_has_flag(false);
            }
        } else {
            ui.set_ip_visible(false);
            ui.set_has_flag(false);
        }
    });
}

/// Once a second while connected: phone counters -> speeds, data cap, IP refresh.

// ---------------------------------------------------------------------------------------------
// Phones page
// ---------------------------------------------------------------------------------------------

/// Only one "bring this phone back" at a time (it can take a few seconds).
static PHONE_BUSY: AtomicBool = AtomicBool::new(false);

/// Update a list model in place: rows that did not change are left alone, so hover and
/// animations on them are not reset every second.
fn sync_model<T: Clone + PartialEq + 'static>(model: ModelRc<T>, items: Vec<T>) {
    let Some(vm) = model.as_any().downcast_ref::<VecModel<T>>() else { return };
    if vm.row_count() == items.len() {
        for (i, it) in items.into_iter().enumerate() {
            if vm.row_data(i).as_ref() != Some(&it) {
                vm.set_row_data(i, it);
            }
        }
    } else {
        vm.set_vec(items);
    }
}

fn phone_item(r: &phones::PhoneRow, usable: usize, pooled: bool, idle: bool) -> PhoneItem {
    let mut it = PhoneItem {
        serial: r.serial.clone().into(),
        name: r.name.clone().into(),
        state: r.state as i32,
        state_text: phones::state_text(r.state).into(),
        used: fmt_bytes(r.used).into(),
        down: fmt_rate(r.down_rate).into(),
        up: fmt_rate(r.up_rate).into(),
        conns: r.conns.to_string().into(),
        can_off: false,
        can_on: false,
        action_text: "".into(),
        traffic: ((r.down_rate+r.up_rate) / 1048576.0).sqrt().min(4.0) as f32,
        ..Default::default()
    };
    if idle {
        // not connected: the phone is on or off for the next connection
        if r.state == 4 {
            it.state_text = "برای اتصال بعدی استفاده می‌شه".into();
            it.can_off = true;
            it.action_text = "غیرفعال".into();
        } else {
            it.state_text = "برای اتصال بعدی استفاده نمی‌شه".into();
            it.can_on = true;
            it.action_text = "فعال".into();
        }
        return it;
    }
    match r.state {
        0 if pooled && usable > 1 => {
            it.can_off = true;
            it.action_text = "قطع".into();
        }
        1 => {
            it.can_on = true;
            it.action_text = "وصل کن".into();
        }
        2 if pooled => {
            it.can_off=true;
            it.action_text="غیرفعال".into();
        }
        3 if pooled => {
            it.can_on = true;
            it.action_text = "اضافه کن".into();
        }
        3 => it.state_text = "تو اتصال بعدی اضافه می‌شه".into(),
        _ => {}
    }
    it
}

fn phone_app_item(a: &phones::AppRow, pooled: bool) -> PhoneApp {
    let letter: String = a.name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
    PhoneApp {
        key: a.key.clone().into(),
        name: a.name.clone().into(),
        letter: letter.into(),
        usage: fmt_bytes(a.up + a.down).into(),
        rate: if a.rate >= 1024.0 { fmt_rate(a.rate) } else { String::new() }.into(),
        on_text: if a.phones.is_empty() { "الان اتصال بازی نداره".to_string() } else { a.phones.join("، ") }.into(),
        pinned: a.pinned.clone().unwrap_or_default().into(),
        can_move: pooled && a.name != pool::UNKNOWN,
    }
}

/// Once a second: read every phone and every program, and put them on the Phones page.
fn spawn_phones_thread(weak: Weak<MainWindow>, sh: Arc<Shared>) {
    std::thread::spawn(move || {
        let mut mon = phones::Monitor::default();
        let mut previous = std::sync::Weak::<pool::Pool>::new();
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let devs = sh.devs.lock().unwrap().clone();
            let connected = tunnel_alive(&sh.st);
            let settings = sh.st.settings.lock().unwrap().clone();
            let (mut items, apps, note) = if connected {
                let pool = current_pool();
                let plugged: Vec<(String, String)> = devs.iter().map(|d| (d.serial.clone(), d.name.clone())).collect();
                let single: Option<(String, String)> = if pool.is_none() {
                    let sel = SELECTED.lock().unwrap().clone().unwrap_or_default();
                    let name =
                        devs.iter().find(|d| d.serial == sel).map(|d| d.name.clone()).unwrap_or_else(|| "گوشی".into());
                    Some((sel, name))
                } else {
                    None
                };
                if let Some(p) = &pool {
                    if !previous.ptr_eq(&Arc::downgrade(p)) {
                        mon.reset();
                        previous = Arc::downgrade(p);
                    }
                    if settings.app_monitor {
                        phones::resolve_flows(p);
                    }
                }
                let by_port: std::collections::HashMap<_, _> =
                    pool.as_ref().map(|p| p.list().into_iter().map(|b| (b.socks, b)).collect()).unwrap_or_default();
                let snap = mon.sample(
                    pool.as_deref(),
                    single.as_ref().map(|(s, n)| (s.as_str(), n.as_str(), PORT)),
                    &plugged,
                    &|port| {
                        if let Some(b) = by_port.get(&port) {
                            return Some(phones::Counters {
                                up: b.meter.up.load(Ordering::Relaxed),
                                down: b.meter.down.load(Ordering::Relaxed),
                                active: b.active.load(Ordering::Relaxed) as u32,
                            });
                        }
                        fetch_stats_port(port).map(|s| phones::Counters { up: s.up, down: s.down, active: s.active })
                    },
                );
                if let Some(p) = &pool {
                    for r in &snap.rows {
                        if let Some(b) = p.get(&r.serial) {
                            b.meter.speed.store(r.down_rate as u64, Ordering::Relaxed);
                        }
                    }
                }
                let pooled = pool.is_some();
                let usable = snap.rows.iter().filter(|r| r.state == 0).count();
                let items: Vec<PhoneItem> = snap.rows.iter().map(|r| phone_item(r, usable, pooled, false)).collect();
                let apps: Vec<PhoneApp> = if settings.app_monitor {
                    snap.apps.iter().map(|a| phone_app_item(a, pooled)).collect()
                } else {
                    Vec::new()
                };
                let note = if pooled {
                    String::new()
                } else {
                    "این اتصال با یک گوشی و بدون گزارش برنامه‌ها بالا اومده. با چند گوشی یا با روشن‌کردن «دیدن مصرف هر برنامه» از اتصال بعدی همه‌چیز فعاله".to_string()
                };
                (items, apps, note)
            } else {
                mon.reset();
                let chosen: Vec<String> = chosen_set(&devs, &settings).into_iter().map(|d| d.serial).collect();
                let rows: Vec<phones::PhoneRow> = devs
                    .iter()
                    .map(|d| phones::PhoneRow {
                        serial: d.serial.clone(),
                        name: d.name.clone(),
                        state: if chosen.contains(&d.serial) { 4 } else { 5 },
                        ..Default::default()
                    })
                    .collect();
                let usable = rows.iter().filter(|r| r.state == 4).count();
                let items: Vec<PhoneItem> = rows.iter().map(|r| phone_item(r, usable, false, true)).collect();
                (items, Vec::new(), String::new())
            };
            let shared = sh.clone();
            let _ = weak.upgrade_in_event_loop(move |ui| {
                // A click may have changed the shares while this sample was in flight.
                let latest = shared.st.settings.lock().unwrap().clone();
                sources::decorate(&mut items, &latest, current_pool().as_deref());
                sync_model(ui.get_phones(), items);
                sync_model(ui.get_phone_apps(), apps);
                if !PHONE_BUSY.load(Ordering::SeqCst) {
                    ui.set_phones_note(note.into());
                }
            });
        }
    });
}

fn save_counters(cfg: &mut Settings, p: &pool::Pool) {
    for b in p.list() {
        cfg.sources.entry(b.serial.clone()).or_default().used = b.meter.used.load(Ordering::Relaxed);
    }
}

fn spawn_stats_thread(weak: Weak<MainWindow>, sh: Arc<Shared>) {
    std::thread::spawn(move || {
        let mut last: Option<(Instant, u64, u64)> = None;
        let mut last_ip = Instant::now();
        let mut last_save = Instant::now();
        let mut dirty = false;
        let mut warned = false;
        let mut last_tick: Option<Instant> = None;
        let mut sec_acc = 0.0f64;
        let mut acc = StatsAcc::default();
        let mut history = [0.0f32; 60];
        loop {
            std::thread::sleep(Duration::from_secs(1));
            if !tunnel_alive(&sh.st) {
                usage::save();
                acc = StatsAcc::default();
                last_tick = None;
                sec_acc = 0.0;
                if last.is_some() {
                    // the connection ended: write the usage down and start fresh next time
                    last = None;
                    warned = false;
                }
                if dirty {
                    settings::save(&sh.st.settings.lock().unwrap());
                    dirty = false;
                }
                continue;
            }
            if let Some(initial) = sh.st.baseline.lock().unwrap().take() {
                acc = initial;
                history.fill(0.0);
                last = None;
                last_ip = Instant::now();
                last_tick = None;
                sec_acc = 0.0;
                warned = false;
            }
            // connected time (whole seconds, the remainder carries over)
            let tick = Instant::now();
            let dt = last_tick.map(|t| tick.duration_since(t).as_secs_f64()).unwrap_or(0.0).min(10.0);
            last_tick = Some(tick);
            if sh.busy.load(Ordering::SeqCst) {
                continue;
            }
            sec_acc += dt;
            let whole = sec_acc.floor();
            sec_acc -= whole;
            usage::add(0, 0, whole as u64);
            let Some((up, down)) = acc.sample() else { continue };
            if !sh.st.expected.load(Ordering::SeqCst) || sh.busy.load(Ordering::SeqCst) { continue; }
            let now = Instant::now();
            let (du, dd, up_rate, down_rate) = match last {
                Some((t, u, d)) if up >= u && down >= d => {
                    let dt = now.duration_since(t).as_secs_f64().max(0.2);
                    (up - u, down - d, (up - u) as f64 / dt, (down - d) as f64 / dt)
                }
                // first sample of this connection (or the phone counters restarted)
                _ => (up, down, 0.0, 0.0),
            };
            last = Some((now, up, down));

            let snap = {
                let mut g = sh.st.settings.lock().unwrap();
                if let Some(p) = current_pool() { save_counters(&mut g, &p); }
                if du != 0 || dd != 0 {
                    g.used_bytes = g.used_bytes.saturating_add(du.saturating_add(dd));
                    usage::add(du, dd, 0);
                    dirty = true;
                }
                g.clone()
            };
            if dirty && last_save.elapsed() >= Duration::from_secs(5) {
                settings::save(&sh.st.settings.lock().unwrap());
                dirty = false;
                last_save = now;
            }

            let cap = snap.cap_mb.saturating_mul(1_048_576);
            let over = cap > 0 && snap.used_bytes >= cap;
            let near = cap > 0 && !over && snap.used_bytes >= cap - cap / 5;
            if !near && !over {
                warned = false;
            }
            let warn_now = near && !warned;
            if warn_now {
                warned = true;
            }

            if over {
                // the cap is reached: end the connection like a normal disconnect
                if sh.busy.swap(true, Ordering::SeqCst) { continue; }
                full_disconnect(&sh.st);
                dirty = false;
                last = None;
                warned = false;
                let sh2 = sh.clone();
                let text = format!("به سقف حجم رسیدی ({}) و اتصال قطع شد", settings::cap_label(snap.cap_mb));
                let usage = usage_label(&snap);
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    ui.set_connected(false);
                    set_busy(&sh2, &ui, false, "");
                    ui.set_usage_text(usage.into());
                    show_msg(&ui, &text, true);
                    render(&ui);
                });
                continue;
            }

            history.rotate_left(1);
            history[59] = (up_rate + down_rate) as f32;
            let peak = history.iter().copied().fold(0.0f32, f32::max);
            let graph = history.map(|v| v / peak.max(1.0));
            let high = fmt_rate(peak as f64);
            let combined = fmt_rate(up_rate + down_rate);
            let down_t = fmt_rate(down_rate);
            let up_t = fmt_rate(up_rate);
            let used_t = fmt_bytes(up.saturating_add(down));
            let usage_t = usage_label(&snap);
            let warn_text = if warn_now {
                Some(format!("۸۰٪ از سقف حجمت مصرف شد ({})", usage_t))
            } else {
                None
            };
            usage::save_throttled();
            let _ = weak.upgrade_in_event_loop(move |ui| {
                if !ui.get_connected() {
                    return;
                }
                sync_model(ui.get_speed_history(), graph.to_vec());
                ui.set_peak_text(high.into());
                ui.set_total_rate(combined.into());
                ui.set_down_text(down_t.into());
                ui.set_up_text(up_t.into());
                ui.set_used_text(used_t.into());
                ui.set_usage_text(usage_t.into());
                if ui.get_view() == 5 { apply_stats(&ui, stats_ui()); }
                if let Some(t) = warn_text {
                    show_msg(&ui, &t, true);
                }
            });

            if last_ip.elapsed() >= Duration::from_secs(60) {
                last_ip = now;
                let _ = weak.upgrade_in_event_loop(|ui| ui.invoke_ip_refresh());
            }
        }
    });
}

fn main() {
    let admin = is_admin();
    if admin { cleanup_stale(); }
    let mut cfg = settings::load();
    // the app was killed while the country mode was on: put everything back
    if admin && geo::dirty(&cfg) {
        tz::restore(&mut cfg);
        geo::restore(&mut cfg);
        cfg.geo_active = false;
        settings::save(&cfg);
    }
    let killed_at_start = admin && winfw::killswitch_active();

    let sh = Arc::new(Shared {
        st: AppState {
            operation: Mutex::new(()),
            baseline: Mutex::new(None),
            tunnel: Mutex::new(None),
            relay: Mutex::new(None),
            missing: AtomicU32::new(0),
            proxy_missing: AtomicU32::new(0),
            expected: AtomicBool::new(false),
            killed: AtomicBool::new(killed_at_start),
            settings: Mutex::new(cfg.clone()),
        },
        busy: AtomicBool::new(false),
        admin,
        update_url: Mutex::new(None),
        update_digest: Mutex::new(None),
        devs: Mutex::new(Vec::new()),
        diag_busy: AtomicBool::new(false),
        last_report: Mutex::new(String::new()),
        pick_all: Mutex::new(Vec::new()),
        pick_shown: Mutex::new(Vec::new()),
        icons: Mutex::new(std::collections::HashMap::new()),
        pick_busy: AtomicBool::new(false),
    });

    let ui = MainWindow::new().expect("could not create the window");
    ui.set_dark(initial_dark());
    ui.set_kill_active(killed_at_start);
    ui.set_pick_items(ModelRc::new(VecModel::from(Vec::<PickItem>::new())));
    sync_settings_ui(&ui, &cfg);
    dl::set_config(&cfg.dl_dir, cfg.dl_sort);
    dl::load_history();
    let dl_model = Rc::new(VecModel::<DlItem>::default());
    ui.set_dl_items(ModelRc::from(dl_model.clone()));
    ui.set_check_items(ModelRc::new(VecModel::from(Vec::<CheckItem>::new())));
    // the download list follows what the worker thread measures
    let dl_timer = slint::Timer::default();
    {
        let dm = dl_model.clone();
        dl_timer.start(slint::TimerMode::Repeated, Duration::from_millis(800), move || sync_dl(&dm));
    }
    ui.on_theme_toggled({
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                let d = !ui.get_dark();
                ui.set_dark(d);
                if let Some(p) = theme_file() {
                    if let Some(dir) = p.parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    let _ = std::fs::write(p, if d { "dark" } else { "light" });
                }
            }
        }
    });
    render(&ui);

    // ---- tray icon (the window can hide there while the connection keeps running)
    let tray_cell = Rc::new(RefCell::new(tray::create()));
    ui.set_tray_available(tray_cell.borrow().is_some());
    let tray_timer = slint::Timer::default();
    {
        let weak = ui.as_weak();
        let sh = sh.clone();
        let tray_cell = tray_cell.clone();
        tray_timer.start(slint::TimerMode::Repeated, Duration::from_millis(250), move || {
            let mut guard = tray_cell.borrow_mut();
            let Some(t) = guard.as_mut() else { return };
            let Some(ui) = weak.upgrade() else { return };
            for action in t.poll() {
                match action {
                    tray::TrayAction::Open => {
                        let _ = ui.show();
                    }
                    tray::TrayAction::Disconnect => {
                        if ui.get_connected() {
                            ui.invoke_orb_clicked();
                        }
                    }
                    tray::TrayAction::Quit => {
                        let sh = sh.clone();
                        std::thread::spawn(move || {
                            if sh.admin { full_disconnect(&sh.st); }
                            std::process::exit(0);
                        });
                    }
                }
            }
            let connected = ui.get_connected();
            let tip = if connected {
                format!("ShareNet - وصل | ↓ {}  ↑ {}", ui.get_down_text(), ui.get_up_text())
            } else {
                "ShareNet - قطع".to_string()
            };
            t.update(connected, &tip);
        });
    }

    // ---- orb: connect / disconnect
    ui.on_orb_clicked({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move || {
            let ui = weak.unwrap();
            if !sh.admin || sh.busy.load(Ordering::SeqCst) {
                return;
            }
            show_msg(&ui, "", false);
            let weak = weak.clone();
            let sh2 = sh.clone();
            if ui.get_connected() {
                set_busy(&sh, &ui, true, "دارم قطع می‌کنم…");
                std::thread::spawn(move || {
                    full_disconnect(&sh2.st);
                    let _ = weak.upgrade_in_event_loop(move |ui| {
                        ui.set_connected(false);
                        ui.set_kill_active(sh2.st.killed.load(Ordering::SeqCst));
                        set_busy(&sh2, &ui, false, "");
                        render(&ui);
                    });
                });
            } else {
                set_busy(&sh, &ui, true, "دارم وصل می‌شم…");
                std::thread::spawn(move || {
                    let res = connect(&sh2.st);
                    let _ = weak.upgrade_in_event_loop(move |ui| {
                        match res {
                            Ok(info) => {
                                let ConnectInfo { notes, phone_outdated, pc_outdated, ip, country, country_code, udp } = info;
                                ui.set_connected(true);
                                ui.set_phone_outdated(phone_outdated);
                                ui.set_kill_active(false);
                                ui.set_down_text("0 B/s".into());
                                ui.set_up_text("0 B/s".into());
                                ui.set_used_text("0 B".into());
                                if let Some(ip) = ip {
                                    ui.set_ip_text(ip.into());
                                    ui.set_ip_country(country.unwrap_or_default().into());
                                    ui.set_ip_visible(true);
                                    match country_code {
                                        Some(cc) if !cc.is_empty() => show_flag(ui.as_weak(), cc, ui.get_ip_request()),
                                        _ => ui.set_has_flag(false),
                                    }
                                } else {
                                    ui.invoke_ip_refresh();
                                }
                                if !notes.is_empty() {
                                    show_msg(&ui, &notes.join(" — "), true);
                                } else if pc_outdated {
                                    show_msg(&ui, "نسخه اپ گوشی از نسخه ویندوز جدیدتره؛ برنامه ویندوز رو هم به آخرین نسخه آپدیت کن", true);
                                } else if udp == Some(false) && !phone_outdated {
                                    show_msg(&ui, "وصل شدی ولی UDP کار نمی‌کنه. از «تشخیص مشکل» نگاه کن", true);
                                }
                            }
                            Err(e) => {
                                show_msg(&ui, &e, false);
                                ui.set_connected(false);
                            }
                        }
                        set_busy(&sh2, &ui, false, "");
                        render(&ui);
                    });
                });
            }
        }
    });

    // ---- "check again"
    ui.on_recheck_clicked({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move || {
            let ui = weak.unwrap();
            ui.set_recheck_text("دارم چک می‌کنم…".into());
            let weak = weak.clone();
            let sh = sh.clone();
            std::thread::spawn(move || {
                let s = status(&sh.st);
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    apply_status(&ui, &sh, s);
                    ui.set_recheck_text("یه بار دیگه چک کن".into());
                });
            });
        }
    });

    // ---- install the APK on the phone
    ui.on_install_clicked({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move || {
            let ui = weak.unwrap();
            if sh.busy.load(Ordering::SeqCst) {
                return;
            }
            show_msg(&ui, "", false);
            set_busy(&sh, &ui, true, "");
            ui.set_install_text("دارم روی گوشی نصب می‌کنم…".into());
            let weak = weak.clone();
            let sh = sh.clone();
            std::thread::spawn(move || {
                let res = install_phone_app();
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    if let Err(e) = res {
                        show_msg(&ui, &e, false);
                    }
                    ui.set_install_text("نصب روی گوشی".into());
                    set_busy(&sh, &ui, false, "");
                });
            });
        }
    });

    // ---- restart with admin rights
    ui.on_admin_clicked({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move || {
            let ui = weak.unwrap();
            show_msg(&ui, "", false);
            let weak = weak.clone();
            let sh = sh.clone();
            std::thread::spawn(move || {
                if let Err(e) = restart_as_admin(&sh.st) {
                    let _ = weak.upgrade_in_event_loop(move |ui| show_msg(&ui, &e, false));
                }
            });
        }
    });

    // ---- update
    ui.on_update_clicked({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move || {
            let ui = weak.unwrap();
            let Some(url) = sh.update_url.lock().unwrap().clone() else { return };
            let Some(digest) = sh.update_digest.lock().unwrap().clone() else { return };
            if sh.busy.load(Ordering::SeqCst) {
                return;
            }
            show_msg(&ui, "", false);
            set_busy(&sh, &ui, true, "دارم نسخه جدید رو دانلود می‌کنم…");
            ui.set_update_downloading(true);
            ui.set_update_progress(0.0);
            ui.set_update_text("دانلود نسخه جدید… ۰٪".into());
            let weak = weak.clone();
            let sh = sh.clone();
            std::thread::spawn(move || {
                let w2 = weak.clone();
                if let Err(e) = download_and_run_update(&sh.st, &w2, &url, &digest) {
                    let _ = weak.upgrade_in_event_loop(move |ui| {
                        ui.set_update_progress(-1.0);
                        ui.set_update_downloading(false);
                        ui.set_update_text("بروزرسانی ناموفق بود، دوباره امتحان کن".into());
                        show_msg(&ui, &e, false);
                        set_busy(&sh, &ui, false, "");
                        render(&ui);
                    });
                }
            });
        }
    });

    // ---- choose another phone
    // ---- the user asked to update the phone app (disconnects first: the install restarts the app)
    ui.on_phone_update_clicked({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move || {
            let ui = weak.unwrap();
            if sh.busy.load(Ordering::SeqCst) {
                return;
            }
            show_msg(&ui, "", false);
            set_busy(&sh, &ui, true, "دارم اپ گوشی رو آپدیت می‌کنم…");
            let weak = weak.clone();
            let sh2 = sh.clone();
            std::thread::spawn(move || {
                if tunnel_alive(&sh2.st) {
                    full_disconnect(&sh2.st);
                }
                let res = install_phone_app();
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    ui.set_connected(false);
                    match res {
                        Ok(()) => {
                            ui.set_phone_outdated(false);
                            show_msg(&ui, "اپ گوشی آپدیت شد؛ دوباره وصل شو", true);
                        }
                        Err(e) => show_msg(&ui, &format!("آپدیت نشد: {e}"), false),
                    }
                    set_busy(&sh2, &ui, false, "");
                    render(&ui);
                });
            });
        }
    });
    ui.on_device_selected({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move |i| {
            let ui = weak.unwrap();
            if ui.get_connected() || sh.busy.load(Ordering::SeqCst) {
                return;
            }
            let devs = sh.devs.lock().unwrap().clone();
            let Some(d) = devs.get(i as usize) else { return };
            {
                update_settings(&sh,|cfg|{
                    let selected=cfg.selected(&d.serial);
                    cfg.sources.entry(d.serial.clone()).or_default().enabled=Some(!selected);
                });
            }
            let weak = weak.clone();
            let sh = sh.clone();
            std::thread::spawn(move || {
                let s = status(&sh.st);
                let _ = weak.upgrade_in_event_loop(move |ui| apply_status(&ui, &sh, s));
            });
        }
    });

    // ---- current IP: tap the pill to refresh
    ui.on_ip_refresh({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            if !sh.st.expected.load(Ordering::SeqCst) || !ui.get_connected() || ui.get_ip_busy() { return; }
            let request = ui.get_ip_request().wrapping_add(1);
            ui.set_ip_request(request);
            ui.set_ip_busy(true);
            let weak = weak.clone();
            std::thread::spawn(move || refresh_ip(weak, request));
        }
    });

    // ---- diagnostics
    ui.on_open_diag({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move || start_diag(weak.clone(), sh.clone())
    });
    ui.on_diag_run({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move || start_diag(weak.clone(), sh.clone())
    });
    ui.on_diag_save({
        let sh = sh.clone();
        move || {
            let txt = sh.last_report.lock().unwrap().clone();
            if txt.is_empty() {
                return;
            }
            let path = std::env::temp_dir().join("ShareNet-report.txt");
            if std::fs::write(&path, txt).is_ok() {
                #[cfg(windows)]
                {
                    let _ = Command::new("notepad").arg(&path).spawn();
                }
            }
        }
    });
    ui.on_diag_install({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move || {
            let ui = weak.unwrap();
            if sh.busy.load(Ordering::SeqCst) {
                return;
            }
            if ui.get_connected() {
                ui.set_diag_note("اول اتصال رو قطع کن، بعد اپ گوشی رو آپدیت کن".into());
                return;
            }
            set_busy(&sh, &ui, true, "");
            ui.set_diag_note("دارم اپ رو روی گوشی نصب می‌کنم…".into());
            let weak = weak.clone();
            let sh = sh.clone();
            std::thread::spawn(move || {
                let res = install_phone_app();
                let weak2 = weak.clone();
                let sh_ui = sh.clone();
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    set_busy(&sh_ui, &ui, false, "");
                    match res {
                        Ok(()) => ui.set_diag_note("اپ گوشی نصب و به‌روز شد؛ دوباره چک می‌کنم…".into()),
                        Err(e) => ui.set_diag_note(e.into()),
                    }
                });
                start_diag(weak2, sh);
            });
        }
    });

    // ---- back from diagnostics / settings
    ui.set_devices(ModelRc::new(VecModel::from(Vec::<DeviceItem>::new())));
    ui.set_phones(ModelRc::new(VecModel::from(Vec::<PhoneItem>::new())));
    ui.set_phone_apps(ModelRc::new(VecModel::from(Vec::<PhoneApp>::new())));
    sources::bind(&ui, &sh);
    ui.set_speed_history(ModelRc::new(VecModel::from(vec![0.0f32;60])));
    ui.on_open_phones(|| {});
    ui.on_phone_off({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move |serial| {
            let serial = serial.to_string();
            let ui = weak.unwrap();
            if ui.get_connected() {
                let sh = sh.clone();
                std::thread::spawn(move || {
                    let _guard = sh.st.operation.lock().unwrap();
                    phone_disable(&serial);
                    if current_pool().and_then(|p|p.get(&serial)).is_some_and(|b|!b.enabled.load(Ordering::Relaxed)){
                        update_settings(&sh,|cfg|cfg.sources.entry(serial).or_default().enabled=Some(false));
                    }
                });
                return;
            }
            update_settings(&sh,|cfg|cfg.sources.entry(serial).or_default().enabled=Some(false));
        }
    });
    ui.on_phone_on({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move |serial| {
            let serial = serial.to_string();
            let ui = weak.unwrap();
            if !ui.get_connected() {
                update_settings(&sh,|cfg|cfg.sources.entry(serial).or_default().enabled=Some(true));
                return;
            }
            if PHONE_BUSY.swap(true, Ordering::SeqCst) {
                return;
            }
            ui.set_phones_note("در حال آماده‌سازی منبع…".into());
            let weak = weak.clone();
            let udp = sh.st.settings.lock().unwrap().udp;
            let sh = sh.clone();
            std::thread::spawn(move || {
                let res = {
                    let _guard = sh.st.operation.lock().unwrap();
                    phone_enable(&sh.st,&serial, udp).inspect(|_|{
                        update_settings(&sh,|cfg|cfg.sources.entry(serial.clone()).or_default().enabled=Some(true));
                    })
                };
                PHONE_BUSY.store(false, Ordering::SeqCst);
                let _ = weak.upgrade_in_event_loop(move |ui| match res {
                    Ok(()) => ui.set_phones_note("".into()),
                    Err(e) => ui.set_phones_note(e.into()),
                });
            });
        }
    });
    ui.on_app_move(|key, serial| {
        if let Some(p) = current_pool() {
            p.move_app(&key, &serial);
        }
    });
    ui.on_app_auto(|key| {
        if let Some(p) = current_pool() {
            p.unpin_app(&key);
        }
    });
    ui.on_app_monitor_toggled({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move |v| {
            let snap = update_settings(&sh, |s| s.app_monitor = v);
            sync_settings_ui(&weak.unwrap(), &snap);
        }
    });
    ui.on_sticky_toggled({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move |v| {
            if let Some(p)=current_pool(){p.sticky.store(v,Ordering::Relaxed);}
            let snap = update_settings(&sh, |s| s.pool_sticky = v);
            sync_settings_ui(&weak.unwrap(), &snap);
        }
    });
    // ---- download list
    ui.on_dl_check({
        let weak = ui.as_weak();
        move |text| {
            let ui = weak.unwrap();
            if !ui.get_connected() {
                ui.set_dl_note("اول از صفحه‌ی خانه وصل شو، بعد لینک‌ها رو بذار".into());
                return;
            }
            if ui.get_check_busy() {
                return;
            }
            let mut links: Vec<String> = Vec::new();
            for l in text.split_whitespace() {
                if !links.iter().any(|x| x == l) {
                    links.push(l.to_string());
                }
            }
            links.truncate(60);
            if links.is_empty() {
                ui.set_dl_note("یه لینک یا چند تا لینک (هر کدوم تو یه خط) بذار".into());
                return;
            }
            ui.set_dl_note("".into());
            CHECKS.lock().unwrap().clear();
            ui.set_check_items(ModelRc::new(VecModel::from(Vec::<CheckItem>::new())));
            ui.set_check_open(true);
            ui.set_check_ok(0);
            ui.set_check_busy(true);
            let ports: Vec<u16> = dl_phones().iter().map(|p| p.1).collect();
            let weak2 = weak.clone();
            std::thread::spawn(move || {
                // up to six links are checked at the same time
                let per = (links.len() + 5) / 6;
                let results: Mutex<Vec<(usize, String, dl::Check)>> = Mutex::new(Vec::new());
                std::thread::scope(|sc| {
                    for (ci, part) in links.chunks(per.max(1)).enumerate() {
                        let (results, ports) = (&results, &ports);
                        sc.spawn(move || {
                            for (k, url) in part.iter().enumerate() {
                                let c = dl::check(url, ports);
                                results.lock().unwrap().push((ci * per.max(1) + k, url.clone(), c));
                            }
                        });
                    }
                });
                let mut all = results.into_inner().unwrap_or_default();
                all.sort_by_key(|(i, _, _)| *i);
                *CHECKS.lock().unwrap() = all.into_iter().map(|(_, u, c)| (u, c)).collect();
                let _ = weak2.upgrade_in_event_loop(move |ui| {
                    ui.set_check_items(ModelRc::new(VecModel::from(check_items())));
                    ui.set_check_ok(CHECKS.lock().unwrap().iter().filter(|(_, c)| c.ok).count() as i32);
                    ui.set_check_busy(false);
                });
            });
        }
    });
    ui.on_dl_add_checked({
        let weak = ui.as_weak();
        move || {
            let ui = weak.unwrap();
            let list: Vec<(String, dl::Check)> = CHECKS.lock().unwrap().drain(..).collect();
            for (url, c) in list {
                if c.ok {
                    dl::add(&url, &c);
                }
            }
            ui.set_check_open(false);
            ui.set_dl_links("".into());
            ui.set_check_items(ModelRc::new(VecModel::from(Vec::<CheckItem>::new())));
        }
    });
    ui.on_dl_check_close({
        let weak = ui.as_weak();
        move || {
            CHECKS.lock().unwrap().clear();
            let ui = weak.unwrap();
            ui.set_check_open(false);
            ui.set_check_items(ModelRc::new(VecModel::from(Vec::<CheckItem>::new())));
        }
    });
    ui.on_dl_pause(|id| dl::pause(id as u64));
    ui.on_dl_resume(|id| dl::resume(id as u64));
    ui.on_dl_retry(|id| dl::retry(id as u64));
    ui.on_dl_remove(|id, delete_file| dl::remove(id as u64, delete_file));
    ui.on_dl_clear_finished(|| dl::clear_finished());
    ui.on_dl_open_folder(|id| {
        let path = dl::jobs().into_iter().find(|j| j.id == id as u64).map(|j| j.path.lock().unwrap().clone());
        let mut c = Command::new("explorer");
        match path {
            Some(p) if p.exists() => {
                c.arg(format!("/select,{}", p.display()));
            }
            _ => {
                c.arg(dl::downloads_dir());
            }
        }
        let _ = c.spawn();
    });
    ui.on_dl_mode_selected({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move |m| {
            let snap = update_settings(&sh, |s| s.dl_mode = if m == 1 { 1 } else { 0 });
            sync_settings_ui(&weak.unwrap(), &snap);
        }
    });
    ui.on_dl_sort_toggled({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move |v| {
            let snap = update_settings(&sh, |s| s.dl_sort = v);
            dl::set_config(&snap.dl_dir, snap.dl_sort);
            sync_settings_ui(&weak.unwrap(), &snap);
        }
    });
    ui.on_dl_pick_dir({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move || {
            let weak = weak.clone();
            let sh = sh.clone();
            std::thread::spawn(move || {
                let Some(dir) = pick_folder() else { return };
                let snap = update_settings(&sh, |s| s.dl_dir = dir.clone());
                dl::set_config(&snap.dl_dir, snap.dl_sort);
                let _ = weak.upgrade_in_event_loop(move |ui| sync_settings_ui(&ui, &snap));
            });
        }
    });
    ui.on_dl_reset_dir({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move || {
            let snap = update_settings(&sh, |s| s.dl_dir = String::new());
            dl::set_config(&snap.dl_dir, snap.dl_sort);
            sync_settings_ui(&weak.unwrap(), &snap);
        }
    });

    ui.on_open_link(|url| {
        // only the project's own pages can be opened from here
        let url = url.to_string();
        if url == "https://github.com/imhamiddev/Share-net" || url == "https://github.com/imhamiddev" {
            let mut c = Command::new("cmd");
            c.args(["/C", "start", "", &url]);
            hide(&mut c);
            let _ = c.spawn();
        }
    });
    ui.on_open_stats({
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                apply_stats(&ui, stats_ui());
            }
        }
    });
    ui.on_stats_reset({
        let weak = ui.as_weak();
        move || {
            usage::reset();
            if let Some(ui) = weak.upgrade() {
                apply_stats(&ui, stats_ui());
            }
        }
    });
    ui.on_back_clicked({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move || {
            if !sh.admin {
                return;
            }
            let weak = weak.clone();
            let sh = sh.clone();
            std::thread::spawn(move || {
                let s = status(&sh.st);
                let _ = weak.upgrade_in_event_loop(move |ui| apply_status(&ui, &sh, s));
            });
        }
    });

    // ---- settings screen
    ui.on_open_settings({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move || {
            let ui = weak.unwrap();
            let snap = sh.st.settings.lock().unwrap().clone();
            sync_settings_ui(&ui, &snap);
        }
    });
    ui.on_kill_toggled({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move |v| {
            let snap = update_settings(&sh, |s| s.kill_switch = v);
            sync_settings_ui(&weak.unwrap(), &snap);
        }
    });
    ui.on_geo_mode_toggled({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move |v| {
            let snap = update_settings(&sh, |s| s.geo_mode = v);
            sync_settings_ui(&weak.unwrap(), &snap);
            if weak.unwrap().get_connected() {
                // already connected: apply (or undo) right now instead of at the next connection
                let weak = weak.clone();
                let sh = sh.clone();
                std::thread::spawn(move || {
                    let msg = if v {
                        let _guard = sh.st.operation.lock().unwrap();
                        if !sh.st.expected.load(Ordering::SeqCst) { return; }
                        if let Err(e) = geo_protect(&sh.st) {
                            let snap = update_settings(&sh, |s| s.geo_mode = false);
                            let _ = weak.upgrade_in_event_loop(move |ui| {
                                sync_settings_ui(&ui, &snap);
                                show_msg(&ui, &e, false);
                            });
                            return;
                        }
                        let mut n = geo_apply(&sh.st, &network_info());
                        n.push("مرورگرهای بازشده رو یه بار ببند و دوباره باز کن".to_string());
                        n.push("ساعت و فرمت‌ها از اتصال بعدی برنامه‌ها اعمال می‌شن".to_string());
                        n.truncate(2);
                        n.join(" — ")
                    } else {
                        let _guard = sh.st.operation.lock().unwrap();
                        if sh.st.settings.lock().unwrap().geo_mode { return; }
                        geo_restore(&sh.st);
                        String::new()
                    };
                    if !msg.is_empty() {
                        let _ = weak.upgrade_in_event_loop(move |ui| show_msg(&ui, &msg, true));
                    }
                });
            } else if v && !sh.admin {
                show_msg(&weak.unwrap(), "برای این حالت، برنامه باید با Admin اجرا بشه", true);
            }
        }
    });
    ui.on_open_clean_browser({
        let weak = ui.as_weak();
        move || {
            let cc = GEO_CC.lock().unwrap().clone();
            let ui = weak.unwrap();
            if cc.is_empty() {
                show_msg(&ui, "اول وصل شو و «حالت کشور آیپی» رو روشن کن", true);
            } else if let Err(e) = geo::open_clean_browser(&cc) {
                show_msg(&ui, &e, false);
            }
        }
    });
    ui.on_udp_toggled({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move |v| {
            let snap = update_settings(&sh, |s| s.udp = v);
            sync_settings_ui(&weak.unwrap(), &snap);
        }
    });
    ui.on_cap_prev({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move || {
            let cur = sh.st.settings.lock().unwrap().cap_mb;
            let idx = settings::cap_index(cur);
            let next = settings::CAPS_MB[idx.saturating_sub(1)];
            let snap = update_settings(&sh, |s| s.cap_mb = next);
            sync_settings_ui(&weak.unwrap(), &snap);
        }
    });
    ui.on_cap_next({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move || {
            let cur = sh.st.settings.lock().unwrap().cap_mb;
            let idx = settings::cap_index(cur);
            let next = settings::CAPS_MB[(idx + 1).min(settings::CAPS_MB.len() - 1)];
            let snap = update_settings(&sh, |s| s.cap_mb = next);
            sync_settings_ui(&weak.unwrap(), &snap);
        }
    });
    ui.on_split_toggled({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move |on| {
            let snap = update_settings(&sh, |s| s.split_mode = if on { s.split_pref } else { 0 });
            let ui = weak.unwrap();
            sync_settings_ui(&ui, &snap);
            if ui.get_connected() {
                show_msg(&ui, "تغییر از اتصال بعدی اعمال می‌شه", true);
            }
        }
    });
    ui.on_split_mode_selected({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move |m| {
            let m = if m == 2 { 2u8 } else { 1u8 };
            let snap = update_settings(&sh, |s| {
                s.split_pref = m;
                if s.split_mode != 0 {
                    s.split_mode = m;
                }
            });
            let ui = weak.unwrap();
            sync_settings_ui(&ui, &snap);
            if ui.get_connected() {
                show_msg(&ui, "تغییر حالت از اتصال بعدی اعمال می‌شه", true);
            }
        }
    });
    ui.on_usage_reset({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move || {
            let snap = update_settings(&sh, |s| s.used_bytes = 0);
            sync_settings_ui(&weak.unwrap(), &snap);
        }
    });
    ui.on_app_add({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move || {
            let ui = weak.unwrap();
            ui.set_apps_busy(true);
            let weak = weak.clone();
            let sh = sh.clone();
            let sh3 = sh.clone();
            std::thread::spawn(move || {
                let picked = pick_programs();
                {
                    // programs picked by hand join the list too
                    let mut all = sh.pick_all.lock().unwrap();
                    for p in &picked {
                        if !all.iter().any(|(_, x)| x.eq_ignore_ascii_case(p)) {
                            all.push((file_name(p).trim_end_matches(".exe").to_string(), p.clone()));
                        }
                    }
                    all.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
                }
                let snap = update_settings(&sh, |s| {
                    for p in picked {
                        if !s.blocked_apps.iter().any(|x| x.eq_ignore_ascii_case(&p)) {
                            s.blocked_apps.push(p);
                        }
                    }
                });
                if tunnel_alive(&sh.st) && snap.split_mode == 3 {
                    winfw::block_apps(&snap.blocked_apps);
                }
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    ui.set_apps_busy(false);
                    if snap.split_mode == 1 || snap.split_mode == 2 {
                        if ui.get_connected() {
                            show_msg(&ui, "تغییر لیست از اتصال بعدی اعمال می‌شه", true);
                        }
                    }
                    sync_settings_ui(&ui, &snap);
                    rebuild_pick(&ui, &sh3);
                });
            });
        }
    });
    ui.on_pick_open({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move || start_pick_load(weak.clone(), sh.clone())
    });
    ui.on_pick_filter({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move |_| rebuild_pick(&weak.unwrap(), &sh)
    });
    ui.on_pick_toggle({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move |i| {
            let Some((_, path)) = sh.pick_shown.lock().unwrap().get(i as usize).cloned() else { return };
            let snap = update_settings(&sh, |s| {
                if let Some(pos) = s.blocked_apps.iter().position(|x| x.eq_ignore_ascii_case(&path)) {
                    s.blocked_apps.remove(pos);
                } else {
                    s.blocked_apps.push(path.clone());
                }
            });
            let ui = weak.unwrap();
            // flip only this row, so its tick animates and the list does not jump
            let model = ui.get_pick_items();
            if let Some(vm) = model.as_any().downcast_ref::<VecModel<PickItem>>() {
                if let Some(mut row) = vm.row_data(i as usize) {
                    row.selected = !row.selected;
                    vm.set_row_data(i as usize, row);
                }
            }
            sync_settings_ui(&ui, &snap);
            if ui.get_connected() && snap.split_mode != 0 {
                show_msg(&ui, "تغییر لیست از اتصال بعدی اعمال می‌شه", true);
            }
        }
    });
    ui.on_app_remove({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move |i| {
            let snap = update_settings(&sh, |s| {
                let i = i as usize;
                if i < s.blocked_apps.len() {
                    s.blocked_apps.remove(i);
                }
            });
            sync_settings_ui(&weak.unwrap(), &snap);
            if tunnel_alive(&sh.st) && snap.split_mode == 3 {
                let sh = sh.clone();
                std::thread::spawn(move || {
                    winfw::block_apps(&snap.blocked_apps);
                    let _ = &sh;
                });
            }
        }
    });

    // ---- give the internet back after the kill switch closed it
    ui.on_kill_release({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move || {
            let weak = weak.clone();
            let sh = sh.clone();
            std::thread::spawn(move || {
                let _guard = sh.st.operation.lock().unwrap();
                let ok = release_kill_switch(&sh.st);
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    ui.set_kill_active(!ok);
                    let msg = if ok { "اینترنت PC به حالت عادی برگشت" } else { "باز کردن اینترنت از فایروال انجام نشد" };
                    show_msg(&ui, msg, ok);
                });
            });
        }
    });

    // ---- closing the window always asks first
    ui.window().on_close_requested({
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_modal_text(
                    if ui.get_connected() {
                        "اتصال قطع می‌شه و اشتراک روی گوشی هم خاموش می‌شه."
                    } else {
                        "مطمئنی می‌خوای ShareNet رو ببندی؟"
                    }
                    .into(),
                );
                ui.set_modal_ok_text("بستن برنامه".into());
                ui.set_modal_visible(true);
            }
            slint::CloseRequestResponse::KeepWindowShown
        }
    });
    ui.on_modal_cancel({
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_modal_visible(false);
            }
        }
    });
    ui.on_modal_tray({
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_modal_visible(false);
                let _ = ui.hide();
            }
        }
    });
    ui.on_modal_ok({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_modal_ok_text("دارم می‌بندم…".into());
            }
            let sh = sh.clone();
            std::thread::spawn(move || {
                if sh.admin { full_disconnect(&sh.st); }
                std::process::exit(0);
            });
        }
    });

    // ---- start: admin gate, or poll the phone every 2.5 s
    if !sh.admin {
        show_gate(&ui, "admin");
    } else {
        let weak = ui.as_weak();
        let sh2 = sh.clone();
        std::thread::spawn(move || loop {
            if !sh2.busy.load(Ordering::SeqCst) {
                let s = status(&sh2.st);
                let sh3 = sh2.clone();
                let sent = weak.upgrade_in_event_loop(move |ui| {
                    if !sh3.busy.load(Ordering::SeqCst) {
                        apply_status(&ui, &sh3, s);
                    }
                });
                if sent.is_err() {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(2500));
        });
        sources::spawn_health(sh.clone());
        spawn_stats_thread(ui.as_weak(), sh.clone());
        spawn_phones_thread(ui.as_weak(), sh.clone());
        spawn_dl_thread(sh.clone());
    }
    check_update(ui.as_weak(), sh.clone());

    // the event loop keeps running while the window is hidden in the tray
    let _ = ui.show();
    let _ = slint::run_event_loop_until_quit();
    if sh.admin { full_disconnect(&sh.st); }
}
