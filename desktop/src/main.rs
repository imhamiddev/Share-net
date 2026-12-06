#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

slint::include_modules!();

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel, Weak};

const PORT: u16 = 1080;
const PKG: &str = "dev.imhamiddev.sharenet";
const REPO: &str = "imhamiddev/Share-net";

struct AppState {
    tunnel: Mutex<Option<Child>>,
    /// consecutive status checks in which the phone was missing while connected
    missing: AtomicU32,
    /// consecutive status checks in which the phone's proxy stopped answering while connected
    proxy_missing: AtomicU32,
}

struct Shared {
    st: AppState,
    busy: AtomicBool,
    admin: bool,
    update_url: Mutex<Option<String>>,
}

#[derive(Default)]
struct Status {
    /// "no_device" | "unauthorized" | "ready"
    device_state: String,
    device: Option<String>,
    app_installed: bool,
    connected: bool,
    /// true when the tunnel was closed because the phone was unplugged
    dropped: bool,
    /// "device" (phone unplugged) | "phone_stopped" (sharing switched off on the phone)
    dropped_reason: String,
}

// ---------------------------------------------------------------------------------------------
// System side (adb, tunnel, updates) - same logic as the old Tauri backend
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
    let exe = find_tool("adb.exe")?;
    let mut c = Command::new(exe);
    hide(&mut c);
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

fn device_state() -> (String, Option<String>) {
    let _ = adb(&["start-server"]);
    let list = match adb(&["devices"]) {
        Ok(l) => l,
        Err(_) => return ("no_device".into(), None),
    };
    let mut unauthorized = false;
    for line in list.lines().skip(1) {
        let mut it = line.split_whitespace();
        if let (Some(serial), Some(state)) = (it.next(), it.next()) {
            match state {
                "device" => return ("ready".into(), Some(serial.to_string())),
                "unauthorized" => unauthorized = true,
                _ => {}
            }
        }
    }
    if unauthorized {
        ("unauthorized".into(), None)
    } else {
        ("no_device".into(), None)
    }
}

fn socks_probe() -> bool {
    let addr: SocketAddr = ([127, 0, 0, 1], PORT).into();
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

/// Ask the outside world for our IP *through the phone's proxy* (not through the TUN).
fn fetch_ip_via_proxy() -> Option<String> {
    let addr: SocketAddr = ([127, 0, 0, 1], PORT).into();
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(8))).ok()?;
    s.set_write_timeout(Some(Duration::from_secs(8))).ok()?;
    s.write_all(&[5, 1, 0]).ok()?;
    let mut b = [0u8; 2];
    s.read_exact(&mut b).ok()?;
    if b != [5, 0] {
        return None;
    }
    let host = b"api.ipify.org";
    let mut req = vec![5, 1, 0, 3, host.len() as u8];
    req.extend_from_slice(host);
    req.extend_from_slice(&80u16.to_be_bytes());
    s.write_all(&req).ok()?;
    let mut r = [0u8; 10];
    s.read_exact(&mut r).ok()?;
    if r[1] != 0 {
        return None;
    }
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

fn kill_tunnel(st: &AppState) {
    if let Some(mut child) = st.tunnel.lock().unwrap().take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn app_installed_on_phone() -> bool {
    adb(&["shell", "pm", "path", PKG])
        .map(|o| o.contains("package:"))
        .unwrap_or(false)
}

fn status(st: &AppState) -> Status {
    let mut connected = {
        let mut g = st.tunnel.lock().unwrap();
        match g.as_mut() {
            Some(c) => matches!(c.try_wait(), Ok(None)),
            None => false,
        }
    };
    let (ds, serial) = device_state();
    let mut dropped = false;
    let mut dropped_reason = String::new();
    if connected && ds != "ready" {
        // phone unplugged / USB debugging turned off while connected
        if st.missing.fetch_add(1, Ordering::SeqCst) >= 1 {
            kill_tunnel(st);
            st.missing.store(0, Ordering::SeqCst);
            connected = false;
            dropped = true;
            dropped_reason = "device".into();
        }
    } else {
        st.missing.store(0, Ordering::SeqCst);
        if connected && !socks_probe() {
            // the user pressed "stop" on the phone: close the PC side as well
            if st.proxy_missing.fetch_add(1, Ordering::SeqCst) >= 1 {
                kill_tunnel(st);
                let _ = adb(&["forward", "--remove", &format!("tcp:{PORT}")]);
                st.proxy_missing.store(0, Ordering::SeqCst);
                connected = false;
                dropped = true;
                dropped_reason = "phone_stopped".into();
            }
        } else {
            st.proxy_missing.store(0, Ordering::SeqCst);
        }
    }
    let app_installed = ds == "ready" && app_installed_on_phone();
    Status {
        device_state: ds,
        device: serial,
        app_installed,
        connected,
        dropped,
        dropped_reason,
    }
}

fn install_phone_app() -> Result<(), String> {
    let apk = find_tool("sharenet.apk")?;
    let path = apk.to_string_lossy().to_string();
    adb(&["install", "-r", &path]).map(|_| ())
}

fn connect(st: &AppState) -> Result<Option<String>, String> {
    kill_tunnel(st);

    let (ds, _) = device_state();
    match ds.as_str() {
        "unauthorized" => return Err("روی گوشی پیام «Allow USB debugging» را تایید کنید".into()),
        "ready" => {}
        _ => return Err("گوشی پیدا نشد. USB debugging و کابل را بررسی کنید".into()),
    }

    if !app_installed_on_phone() {
        return Err("اپ ShareNet روی گوشی نصب نیست. دکمه «نصب روی گوشی» را بزنید".into());
    }

    adb(&["forward", &format!("tcp:{PORT}"), &format!("tcp:{PORT}")])?;

    // Launch the phone app and ask it to start the proxy service.
    let _ = adb(&[
        "shell", "am", "start", "-n",
        &format!("{PKG}/.MainActivity"),
        "--ez", "autostart", "true",
    ]);

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut up = false;
    while Instant::now() < deadline {
        if socks_probe() {
            up = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    if !up {
        return Err("پروکسی روی گوشی بالا نیامد. اپ را روی گوشی باز کنید و «شروع» را بزنید".into());
    }

    let t2p = find_tool("tun2proxy-bin.exe")?;
    let mut c = Command::new(&t2p);
    hide(&mut c);
    if let Some(dir) = t2p.parent() {
        c.current_dir(dir); // wintun.dll lives next to it
    }
    let child = c
        .args([
            "--setup",
            "--proxy",
            &format!("socks5://127.0.0.1:{PORT}"),
            "--dns",
            "virtual",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("اجرای تونل ناموفق بود: {e}"))?;
    *st.tunnel.lock().unwrap() = Some(child);

    std::thread::sleep(Duration::from_millis(2500));
    {
        let mut g = st.tunnel.lock().unwrap();
        if let Some(c) = g.as_mut() {
            if let Ok(Some(code)) = c.try_wait() {
                *g = None;
                return Err(format!("تونل بلافاصله بسته شد (کد {code}). برنامه را با دسترسی ادمین اجرا کنید"));
            }
        }
    }

    let mut ip = None;
    for _ in 0..4 {
        ip = fetch_ip_via_proxy();
        if ip.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(700));
    }
    Ok(ip)
}

/// Tell the phone app to stop sharing (so "disconnect" on the PC also switches the phone off).
fn stop_phone() {
    let _ = adb(&[
        "shell", "am", "broadcast",
        "-n", &format!("{PKG}/.StopReceiver"),
        "-a", &format!("{PKG}.STOP"),
    ]);
}

fn full_disconnect(st: &AppState) {
    kill_tunnel(st);
    stop_phone();
    let _ = adb(&["forward", "--remove", &format!("tcp:{PORT}")]);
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

/// A previous run that crashed may have left a tunnel process behind.
fn cleanup_stale() {
    let mut c = Command::new("taskkill");
    c.args(["/F", "/IM", "tun2proxy-bin.exe"]);
    hide(&mut c);
    let _ = c.output();
}

/// Download the new installer to %TEMP%, launch it and quit so it can replace the files.
fn download_and_run_update(st: &AppState, url: &str) -> Result<(), String> {
    if !url.starts_with("https://github.com/imhamiddev/") {
        return Err("آدرس به‌روزرسانی معتبر نیست".into());
    }
    let dest = std::env::temp_dir().join("ShareNet-Setup.exe");
    let resp = ureq::get(url)
        .set("User-Agent", "ShareNet-Updater")
        .call()
        .map_err(|e| format!("دانلود ناموفق بود: {e}"))?;
    {
        let mut file = std::fs::File::create(&dest).map_err(|e| e.to_string())?;
        std::io::copy(&mut resp.into_reader(), &mut file)
            .map_err(|e| format!("ذخیره فایل ناموفق بود: {e}"))?;
    }
    full_disconnect(st);
    Command::new(&dest)
        .spawn()
        .map_err(|e| format!("اجرای نصب‌کننده ناموفق بود: {e}"))?;
    std::process::exit(0);
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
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
            .find(|a| a.name.to_lowercase().ends_with(".exe"))
        else {
            return;
        };
        if !newer(&rel.tag_name, env!("CARGO_PKG_VERSION")) {
            return;
        }
        *sh.update_url.lock().unwrap() = Some(asset.browser_download_url.clone());
        let text = format!("نسخه {} اومده", rel.tag_name);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            ui.set_update_text(text.into());
            ui.set_update_visible(true);
        });
    });
}

// ---------------------------------------------------------------------------------------------
// UI side
// ---------------------------------------------------------------------------------------------

fn render(ui: &MainWindow) {
    let c = ui.get_connected();
    ui.set_title_text(if c { "وصله" } else { "قطعه" }.into());
    if !ui.get_busy() {
        ui.set_sub_text(
            if c {
                "کل کامپیوتر از اینترنت گوشی استفاده می‌کنه"
            } else {
                "گوشی رو با کابل وصل کن و دکمه رو بزن"
            }
            .into(),
        );
    }
    if !c {
        ui.set_ip_visible(false);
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
            "no_app" => (
                "↓",
                "برنامه روی گوشی نصب نیست",
                "گوشی آماده‌ست. فقط ShareNet رو روش نصب کن (حدود ۱ مگابایت).",
                vec![],
            ),
            _ => (
                "!",
                "USB debugging روشن نیست؟",
                "گوشی پیدا نشد. بدون اون، ShareNet کار نمی‌کنه.",
                vec![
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
}

fn apply_status(ui: &MainWindow, s: Status) {
    ui.set_connected(s.connected);
    ui.set_dev_ok(s.device_state == "ready");
    if s.dropped {
        show_msg(
            ui,
            if s.dropped_reason == "phone_stopped" {
                "اشتراک از طرف گوشی خاموش شد، پس اتصال هم بسته شد"
            } else {
                "گوشی از کامپیوتر جدا شد و اتصال بسته شد"
            },
            true,
        );
    }
    if s.connected || (s.device_state == "ready" && s.app_installed) {
        ui.set_view(0);
        ui.set_gate_kind("".into());
        ui.set_phone_text(
            match &s.device {
                Some(d) => format!("وصله: {d}"),
                None => "وصله".to_string(),
            }
            .into(),
        );
    } else if s.device_state == "unauthorized" {
        show_gate(ui, "unauthorized");
    } else if s.device_state == "ready" {
        show_gate(ui, "no_app");
    } else {
        show_gate(ui, "no_device");
    }
    render(ui);
}

/// Where the chosen theme ("dark" / "light") is remembered.
fn theme_file() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA").or_else(|| std::env::var_os("HOME"))?;
    Some(PathBuf::from(base).join("ShareNet").join("theme.txt"))
}

/// Windows "apps use dark mode" setting.
fn system_dark() -> bool {
    let mut c = Command::new("reg");
    c.args([
        "query",
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
        "/v",
        "AppsUseLightTheme",
    ]);
    hide(&mut c);
    match c.output() {
        Ok(o) => String::from_utf8_lossy(&o.stdout).trim_end().ends_with("0x0"),
        Err(_) => false,
    }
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
    system_dark()
}

fn main() {
    cleanup_stale();

    let sh = Arc::new(Shared {
        st: AppState {
            tunnel: Mutex::new(None),
            missing: AtomicU32::new(0),
            proxy_missing: AtomicU32::new(0),
        },
        busy: AtomicBool::new(false),
        admin: is_admin(),
        update_url: Mutex::new(None),
    });

    let ui = MainWindow::new().expect("could not create the window");
    ui.set_dark(initial_dark());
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

    // ---- orb: connect / disconnect
    ui.on_orb_clicked({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move || {
            let ui = weak.unwrap();
            if sh.busy.load(Ordering::SeqCst) {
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
                            Ok(ip) => {
                                ui.set_connected(true);
                                if let Some(ip) = ip {
                                    ui.set_ip_text(ip.into());
                                    ui.set_ip_visible(true);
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
                    apply_status(&ui, s);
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
            if sh.busy.load(Ordering::SeqCst) {
                return;
            }
            show_msg(&ui, "", false);
            set_busy(&sh, &ui, true, "دارم نسخه جدید رو دانلود می‌کنم…");
            let weak = weak.clone();
            let sh = sh.clone();
            std::thread::spawn(move || {
                if let Err(e) = download_and_run_update(&sh.st, &url) {
                    let _ = weak.upgrade_in_event_loop(move |ui| {
                        show_msg(&ui, &e, false);
                        set_busy(&sh, &ui, false, "");
                        render(&ui);
                    });
                }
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
    ui.on_modal_ok({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_modal_ok_text("دارم می‌بندم…".into());
            }
            let sh = sh.clone();
            std::thread::spawn(move || {
                full_disconnect(&sh.st);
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
                        apply_status(&ui, s);
                    }
                });
                if sent.is_err() {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(2500));
        });
    }
    check_update(ui.as_weak(), sh.clone());

    let _ = ui.run();
    full_disconnect(&sh.st);
}
