//! ShareNet for Windows 7 - 11 (x86 and x64).
//!
//! Plain `std` only, so it builds with Rust 1.77.2 (the last release that runs on Windows 7).
//! The UI is a small local web page (served on 127.0.0.1 only) opened in the user's browser,
//! because WebView2 does not exist on Windows 7.
//!
//! Flow: `adb forward` -> phone SOCKS5 proxy -> tun2socks (Wintun adapter) -> routes + DNS shim.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::collections::hash_map::RandomState;
use std::ffi::{c_void, OsStr};
use std::hash::{BuildHasher, Hasher};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const UI_PORT: u16 = 17321;
const PROXY_PORT: u16 = 1080;
const PKG: &str = "dev.imhamiddev.sharenet";
const TUN_NAME: &str = "ShareNet";
const TUN_IP: &str = "198.18.0.1";
const TUN_GW: &str = "198.18.0.2";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const INDEX_HTML: &str = include_str!("../ui/index.html");
const APP_JS: &str = include_str!("../ui/app.js");
const STYLE_CSS: &str = include_str!("../ui/style.css");
const ICON_PNG: &[u8] = include_bytes!("../../assets/icon.png");

struct Tunnel {
    child: Child,
    dns_stop: Arc<AtomicBool>,
}

static TUNNEL: Mutex<Option<Tunnel>> = Mutex::new(None);
static MISSING: AtomicU64 = AtomicU64::new(0);
static LAST_SEEN: AtomicU64 = AtomicU64::new(0);
static BUSY: AtomicBool = AtomicBool::new(false);

#[link(name = "kernel32")]
extern "system" {
    fn AttachConsole(pid: u32) -> i32;
    fn FreeConsole() -> i32;
    fn SetConsoleCtrlHandler(handler: *const c_void, add: i32) -> i32;
    fn GenerateConsoleCtrlEvent(event: u32, group: u32) -> i32;
}

// ───────────────────────── helpers ─────────────────────────

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_default()
}

fn tool(name: &str) -> Result<PathBuf, String> {
    let p = exe_dir().join(name);
    if p.exists() {
        Ok(p)
    } else {
        Err(format!("فایل {name} کنار برنامه پیدا نشد. برنامه را دوباره نصب کنید"))
    }
}

fn cmd<S: AsRef<OsStr>>(prog: S) -> Command {
    let mut c = Command::new(prog);
    c.creation_flags(CREATE_NO_WINDOW).stdin(Stdio::null());
    c
}

fn run(mut c: Command) -> Result<String, String> {
    let out = c.output().map_err(|e| format!("اجرای دستور ناموفق بود: {e}"))?;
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

fn adb(args: &[&str]) -> Result<String, String> {
    let mut c = cmd(tool("adb.exe")?);
    c.args(args);
    run(c)
}

fn sys(prog: &str, args: &[&str]) -> Result<String, String> {
    let mut c = cmd(prog);
    c.args(args);
    run(c)
}

fn js(s: &str) -> String {
    let mut o = String::new();
    for ch in s.chars() {
        match ch {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' | '\r' => o.push(' '),
            c if (c as u32) < 0x20 => {}
            c => o.push(c),
        }
    }
    o
}

fn make_token() -> String {
    let mut out = String::new();
    for i in 0..4u64 {
        let mut h = RandomState::new().build_hasher();
        h.write_u64(i ^ now_secs());
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out
}

fn open_ui() {
    // explorer.exe hands the URL to the (non-elevated) shell, so the default browser opens normally.
    let _ = cmd("explorer.exe")
        .arg(format!("http://127.0.0.1:{UI_PORT}/"))
        .spawn();
}

// ───────────────────────── phone / adb ─────────────────────────

fn device_state() -> (&'static str, Option<String>) {
    let Ok(list) = adb(&["devices"]) else {
        return ("no_device", None);
    };
    let mut unauthorized = false;
    for line in list.lines() {
        let mut it = line.split_whitespace();
        if let (Some(serial), Some(state)) = (it.next(), it.next()) {
            match state {
                "device" => return ("ready", Some(serial.to_string())),
                "unauthorized" => unauthorized = true,
                _ => {}
            }
        }
    }
    (if unauthorized { "unauthorized" } else { "no_device" }, None)
}

fn app_installed() -> bool {
    adb(&["shell", "pm", "path", PKG])
        .map(|o| o.contains("package:"))
        .unwrap_or(false)
}

// ───────────────────────── SOCKS5 client ─────────────────────────

fn proxy_addr() -> SocketAddr {
    ([127, 0, 0, 1], PROXY_PORT).into()
}

fn socks_handshake(s: &mut TcpStream) -> bool {
    if s.write_all(&[5, 1, 0]).is_err() {
        return false;
    }
    let mut b = [0u8; 2];
    s.read_exact(&mut b).is_ok() && b == [5, 0]
}

/// `dest` is ATYP + address bytes, e.g. [1,8,8,8,8] or [3,len,..domain..].
fn socks_connect(dest: &[u8], port: u16) -> Option<TcpStream> {
    let mut s = TcpStream::connect_timeout(&proxy_addr(), Duration::from_secs(3)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(8))).ok()?;
    s.set_write_timeout(Some(Duration::from_secs(8))).ok()?;
    if !socks_handshake(&mut s) {
        return None;
    }
    let mut req = vec![5, 1, 0];
    req.extend_from_slice(dest);
    req.extend_from_slice(&port.to_be_bytes());
    s.write_all(&req).ok()?;
    let mut r = [0u8; 10];
    s.read_exact(&mut r).ok()?;
    if r[1] != 0 {
        return None;
    }
    Some(s)
}

fn socks_probe() -> bool {
    let Ok(mut s) = TcpStream::connect_timeout(&proxy_addr(), Duration::from_millis(800)) else {
        return false;
    };
    let _ = s.set_read_timeout(Some(Duration::from_millis(1500)));
    socks_handshake(&mut s)
}

/// Our public IP as seen *through the phone* (not through the tunnel).
fn fetch_ip_via_proxy() -> Option<String> {
    let host = b"api.ipify.org";
    let mut dest = vec![3, host.len() as u8];
    dest.extend_from_slice(host);
    let mut s = socks_connect(&dest, 80)?;
    s.write_all(b"GET / HTTP/1.1\r\nHost: api.ipify.org\r\nConnection: close\r\n\r\n")
        .ok()?;
    let mut body = String::new();
    s.read_to_string(&mut body).ok()?;
    let ip = body.rsplit("\r\n\r\n").next()?.trim().to_string();
    if ip.is_empty() || ip.len() > 45 {
        None
    } else {
        Some(ip)
    }
}

// ───────────────────────── DNS shim ─────────────────────────
// adb forward is TCP-only, so DNS (UDP) is answered locally and forwarded as DNS-over-TCP via the phone.

fn dns_over_proxy(query: &[u8]) -> Option<Vec<u8>> {
    let mut s = socks_connect(&[1, 8, 8, 8, 8], 53)?;
    let mut msg = (query.len() as u16).to_be_bytes().to_vec();
    msg.extend_from_slice(query);
    s.write_all(&msg).ok()?;
    let mut l = [0u8; 2];
    s.read_exact(&mut l).ok()?;
    let mut resp = vec![0u8; u16::from_be_bytes(l) as usize];
    s.read_exact(&mut resp).ok()?;
    Some(resp)
}

fn dns_loop(sock: UdpSocket, stop: Arc<AtomicBool>) {
    let mut buf = [0u8; 1500];
    while !stop.load(Ordering::Relaxed) {
        if let Ok((n, src)) = sock.recv_from(&mut buf) {
            let q = buf[..n].to_vec();
            if let Ok(reply_sock) = sock.try_clone() {
                thread::spawn(move || {
                    if let Some(r) = dns_over_proxy(&q) {
                        let _ = reply_sock.send_to(&r, src);
                    }
                });
            }
        }
    }
}

// ───────────────────────── tunnel ─────────────────────────

fn stop_child(child: &mut Child) {
    // Ask tun2socks to shut down cleanly (Ctrl+C) so it removes the Wintun adapter.
    unsafe {
        FreeConsole();
        if AttachConsole(child.id()) != 0 {
            SetConsoleCtrlHandler(std::ptr::null(), 1);
            GenerateConsoleCtrlEvent(0, 0);
        }
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok(Some(_)) = child.try_wait() {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    unsafe {
        FreeConsole();
        SetConsoleCtrlHandler(std::ptr::null(), 0);
    }
    if let Ok(None) = child.try_wait() {
        let _ = child.kill();
    }
    let _ = child.wait();
}

fn delete_routes() {
    for dest in ["0.0.0.0", "128.0.0.0"] {
        let _ = sys("route", &["delete", dest, "mask", "128.0.0.0", TUN_GW]);
    }
}

fn start_tunnel() -> Result<Tunnel, String> {
    let exe = tool("tun2socks.exe")?;
    let dir = exe.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let device_arg = format!("tun://{TUN_NAME}");
    let proxy_arg = format!("socks5://127.0.0.1:{PROXY_PORT}");
    let mut c = cmd(&exe);
    c.current_dir(&dir)
        .args(["-device", device_arg.as_str(), "-proxy", proxy_arg.as_str(), "-loglevel", "silent"])
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = c
        .spawn()
        .map_err(|e| format!("اجرای تونل ناموفق بود: {e}"))?;

    // 1) wait for the virtual adapter to appear
    let name_arg = format!("name={TUN_NAME}");
    let mut ready = false;
    for _ in 0..60 {
        if let Ok(Some(code)) = child.try_wait() {
            return Err(format!(
                "تونل بلافاصله بسته شد (کد {code}). آنتی‌ویروس ممکن است wintun.dll را مسدود کرده باشد"
            ));
        }
        if sys("netsh", &["interface", "ip", "show", "address", &name_arg]).is_ok() {
            ready = true;
            break;
        }
        thread::sleep(Duration::from_millis(300));
    }
    if !ready {
        stop_child(&mut child);
        return Err("کارت شبکه مجازی ساخته نشد (درایور Wintun). برنامه را با دسترسی ادمین اجرا کنید".into());
    }

    // 2) address, DNS, metric, routes
    let steps: Result<(), String> = (|| {
        sys(
            "netsh",
            &[
                "interface", "ip", "set", "address", &name_arg, "source=static",
                &format!("addr={TUN_IP}"), "mask=255.255.0.0", "gateway=none",
            ],
        )
        .map_err(|e| format!("تنظیم آدرس کارت شبکه ناموفق بود: {e}"))?;
        let _ = sys(
            "netsh",
            &[
                "interface", "ip", "set", "dns", &name_arg, "source=static",
                &format!("addr={TUN_IP}"), "register=none",
            ],
        );
        let _ = sys(
            "netsh",
            &["interface", "ipv4", "set", "interface", &format!("interface={TUN_NAME}"), "metric=1"],
        );
        for dest in ["0.0.0.0", "128.0.0.0"] {
            sys("route", &["add", dest, "mask", "128.0.0.0", TUN_GW, "metric", "1"])
                .map_err(|e| format!("افزودن مسیر شبکه ناموفق بود: {e}"))?;
        }
        Ok(())
    })();
    if let Err(e) = steps {
        delete_routes();
        stop_child(&mut child);
        return Err(e);
    }

    // 3) DNS shim on the adapter's own address (the address needs a moment to become usable)
    let mut sock = None;
    for _ in 0..20 {
        match UdpSocket::bind((Ipv4Addr::new(198, 18, 0, 1), 53)) {
            Ok(s) => {
                sock = Some(s);
                break;
            }
            Err(_) => thread::sleep(Duration::from_millis(500)),
        }
    }
    let Some(sock) = sock else {
        delete_routes();
        stop_child(&mut child);
        return Err("راه‌اندازی DNS ناموفق بود (پورت ۵۳ در دسترس نیست)".into());
    };
    let _ = sock.set_read_timeout(Some(Duration::from_millis(500)));
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    thread::spawn(move || dns_loop(sock, stop2));
    let _ = sys("ipconfig", &["/flushdns"]);

    Ok(Tunnel { child, dns_stop: stop })
}

fn tunnel_alive() -> bool {
    let mut g = TUNNEL.lock().unwrap();
    let dead = match g.as_mut() {
        Some(t) => !matches!(t.child.try_wait(), Ok(None)),
        None => return false,
    };
    if dead {
        if let Some(t) = g.take() {
            t.dns_stop.store(true, Ordering::Relaxed);
        }
        delete_routes();
        return false;
    }
    true
}

fn disconnect_inner() {
    let t = TUNNEL.lock().unwrap().take();
    if let Some(mut t) = t {
        t.dns_stop.store(true, Ordering::Relaxed);
        stop_child(&mut t.child);
    }
    delete_routes();
    let _ = sys("ipconfig", &["/flushdns"]);
    let _ = adb(&["forward", "--remove", &format!("tcp:{PROXY_PORT}")]);
}

fn cleanup_stale() {
    let _ = sys("taskkill", &["/F", "/IM", "tun2socks.exe"]);
    delete_routes();
}

// ───────────────────────── actions ─────────────────────────

fn connect() -> Result<Option<String>, String> {
    disconnect_inner();

    let (ds, _) = device_state();
    match ds {
        "unauthorized" => return Err("روی گوشی پیام «Allow USB debugging» را تایید کنید".into()),
        "ready" => {}
        _ => return Err("گوشی پیدا نشد. USB debugging و کابل را بررسی کنید".into()),
    }
    if !app_installed() {
        return Err("اپ ShareNet روی گوشی نصب نیست. دکمه «نصب روی گوشی» را بزنید".into());
    }

    adb(&["forward", &format!("tcp:{PROXY_PORT}"), &format!("tcp:{PROXY_PORT}")])?;
    let _ = adb(&[
        "shell", "am", "start", "-n", &format!("{PKG}/.MainActivity"), "--ez", "autostart", "true",
    ]);

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut up = false;
    while Instant::now() < deadline {
        if socks_probe() {
            up = true;
            break;
        }
        thread::sleep(Duration::from_millis(500));
    }
    if !up {
        let _ = adb(&["forward", "--remove", &format!("tcp:{PROXY_PORT}")]);
        return Err("پروکسی روی گوشی بالا نیامد. اپ را روی گوشی باز کنید و «شروع» را بزنید".into());
    }

    let t = match start_tunnel() {
        Ok(t) => t,
        Err(e) => {
            let _ = adb(&["forward", "--remove", &format!("tcp:{PROXY_PORT}")]);
            return Err(e);
        }
    };
    *TUNNEL.lock().unwrap() = Some(t);

    let mut ip = None;
    for _ in 0..4 {
        ip = fetch_ip_via_proxy();
        if ip.is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(700));
    }
    Ok(ip)
}

fn install_phone_app() -> Result<(), String> {
    let apk = tool("sharenet.apk")?;
    adb(&["install", "-r", &apk.to_string_lossy()]).map(|_| ())
}

fn status_json() -> String {
    let (ds, serial) = device_state();
    let mut connected = tunnel_alive();
    let mut dropped = false;
    if connected && ds != "ready" {
        // phone unplugged / USB debugging turned off while connected
        if MISSING.fetch_add(1, Ordering::SeqCst) >= 1 {
            disconnect_inner();
            MISSING.store(0, Ordering::SeqCst);
            connected = false;
            dropped = true;
        }
    } else {
        MISSING.store(0, Ordering::SeqCst);
    }
    let installed = ds == "ready" && app_installed();
    let dev = match serial {
        Some(s) => format!("\"{}\"", js(&s)),
        None => "null".to_string(),
    };
    format!(
        "{{\"device_state\":\"{ds}\",\"device\":{dev},\"app_installed\":{installed},\"connected\":{connected},\"dropped\":{dropped},\"version\":\"{VERSION}\"}}"
    )
}

// ───────────────────────── tiny HTTP server (127.0.0.1 only) ─────────────────────────

fn respond(s: &mut TcpStream, code: u16, ctype: &str, body: &[u8]) {
    let status = match code {
        200 => "OK",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {code} {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = s.write_all(head.as_bytes());
    let _ = s.write_all(body);
}

fn json_result(r: Result<String, String>) -> String {
    match r {
        Ok(extra) => format!("{{\"ok\":true{extra}}}"),
        Err(e) => format!("{{\"ok\":false,\"error\":\"{}\"}}", js(&e)),
    }
}

fn handle(mut s: TcpStream, token: &str) {
    let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
    let mut data = Vec::new();
    let mut buf = [0u8; 2048];
    loop {
        match s.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                data.extend_from_slice(&buf[..n]);
                if data.windows(4).any(|w| w == b"\r\n\r\n") || data.len() > 16 * 1024 {
                    break;
                }
            }
            Err(_) => return,
        }
    }
    let text = String::from_utf8_lossy(&data).to_string();
    let mut lines = text.split("\r\n");
    let first = lines.next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("/").split('?').next().unwrap_or("/");
    let (mut host, mut tok) = (String::new(), String::new());
    for l in lines {
        if l.is_empty() {
            break;
        }
        if let Some((k, v)) = l.split_once(':') {
            match k.trim().to_ascii_lowercase().as_str() {
                "host" => host = v.trim().to_string(),
                "x-token" => tok = v.trim().to_string(),
                _ => {}
            }
        }
    }
    // reject DNS-rebinding style requests
    if host != format!("127.0.0.1:{UI_PORT}") && host != format!("localhost:{UI_PORT}") {
        respond(&mut s, 403, "text/plain", b"forbidden");
        return;
    }

    match (method, path) {
        ("GET", "/") | ("GET", "/index.html") => {
            LAST_SEEN.store(now_secs(), Ordering::Relaxed);
            let html = INDEX_HTML.replace("__TOKEN__", token).replace("__VERSION__", VERSION);
            respond(&mut s, 200, "text/html; charset=utf-8", html.as_bytes());
        }
        ("GET", "/app.js") => respond(&mut s, 200, "application/javascript; charset=utf-8", APP_JS.as_bytes()),
        ("GET", "/style.css") => respond(&mut s, 200, "text/css; charset=utf-8", STYLE_CSS.as_bytes()),
        ("GET", "/icon.png") => respond(&mut s, 200, "image/png", ICON_PNG),
        ("GET", "/api/status") => {
            LAST_SEEN.store(now_secs(), Ordering::Relaxed);
            respond(&mut s, 200, "application/json", status_json().as_bytes());
        }
        ("POST", p) if p.starts_with("/api/") => {
            if tok != token {
                respond(&mut s, 403, "text/plain", b"bad token");
                return;
            }
            LAST_SEEN.store(now_secs(), Ordering::Relaxed);
            let body = match p {
                "/api/connect" => {
                    if BUSY.swap(true, Ordering::SeqCst) {
                        json_result(Err("یک عملیات در حال انجام است".into()))
                    } else {
                        let r = connect().map(|ip| match ip {
                            Some(ip) => format!(",\"ip\":\"{}\"", js(&ip)),
                            None => ",\"ip\":null".to_string(),
                        });
                        BUSY.store(false, Ordering::SeqCst);
                        json_result(r)
                    }
                }
                "/api/disconnect" => {
                    BUSY.store(true, Ordering::SeqCst);
                    disconnect_inner();
                    BUSY.store(false, Ordering::SeqCst);
                    json_result(Ok(String::new()))
                }
                "/api/install" => {
                    BUSY.store(true, Ordering::SeqCst);
                    let r = install_phone_app().map(|_| String::new());
                    BUSY.store(false, Ordering::SeqCst);
                    json_result(r)
                }
                "/api/exit" => {
                    respond(&mut s, 200, "application/json", b"{\"ok\":true}");
                    thread::spawn(|| {
                        disconnect_inner();
                        std::process::exit(0);
                    });
                    return;
                }
                _ => {
                    respond(&mut s, 404, "text/plain", b"not found");
                    return;
                }
            };
            respond(&mut s, 200, "application/json", body.as_bytes());
        }
        _ => respond(&mut s, 404, "text/plain", b"not found"),
    }
}

fn main() {
    LAST_SEEN.store(now_secs(), Ordering::Relaxed);
    let listener = match TcpListener::bind(("127.0.0.1", UI_PORT)) {
        Ok(l) => l,
        Err(_) => {
            // already running: just show the window again
            open_ui();
            return;
        }
    };
    cleanup_stale();
    let token = Arc::new(make_token());

    // Quit by itself when nobody looks at the UI any more and no tunnel is active.
    thread::spawn(|| loop {
        thread::sleep(Duration::from_secs(5));
        let idle = now_secs().saturating_sub(LAST_SEEN.load(Ordering::Relaxed)) > 60;
        if idle && !BUSY.load(Ordering::SeqCst) && !tunnel_alive() {
            disconnect_inner();
            std::process::exit(0);
        }
    });

    open_ui();
    for conn in listener.incoming().flatten() {
        let t = token.clone();
        thread::spawn(move || handle(conn, &t));
    }
}
