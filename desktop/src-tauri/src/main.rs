#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

const PORT: u16 = 1080;
const PKG: &str = "dev.imhamiddev.sharenet";

struct AppState {
    tunnel: Mutex<Option<Child>>,
    /// consecutive status checks in which the phone was missing while connected
    missing: AtomicU32,
    /// consecutive status checks in which the phone's proxy stopped answering while connected
    proxy_missing: AtomicU32,
}

#[derive(Serialize, Default)]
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

#[derive(Serialize)]
struct ConnectInfo {
    ip: Option<String>,
}

fn hide(c: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

fn find_tool(app: &AppHandle, name: &str) -> Result<PathBuf, String> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(res) = app.path().resource_dir() {
        dirs.push(res.join("bin"));
        dirs.push(res.join("_up_").join("bin"));
        dirs.push(res.clone());
    }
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

fn adb(app: &AppHandle, args: &[&str]) -> Result<String, String> {
    let exe = find_tool(app, "adb.exe")?;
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

fn device_state(app: &AppHandle) -> (String, Option<String>) {
    let _ = adb(app, &["start-server"]);
    let list = match adb(app, &["devices"]) {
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

fn kill_tunnel(state: &AppState) {
    if let Some(mut child) = state.tunnel.lock().unwrap().take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[tauri::command]
async fn status(app: AppHandle, state: State<'_, AppState>) -> Result<Status, String> {
    let connected = {
        let mut g = state.tunnel.lock().unwrap();
        match g.as_mut() {
            Some(c) => matches!(c.try_wait(), Ok(None)),
            None => false,
        }
    };
    let (ds, serial) = device_state(&app);
    let mut connected = connected;
    let mut dropped = false;
    let mut dropped_reason = String::new();
    if connected && ds != "ready" {
        // phone unplugged / USB debugging turned off while connected
        if state.missing.fetch_add(1, Ordering::SeqCst) >= 1 {
            kill_tunnel(&state);
            state.missing.store(0, Ordering::SeqCst);
            connected = false;
            dropped = true;
            dropped_reason = "device".into();
        }
    } else {
        state.missing.store(0, Ordering::SeqCst);
        if connected && !socks_probe() {
            // the user pressed "stop" on the phone: close the PC side as well
            if state.proxy_missing.fetch_add(1, Ordering::SeqCst) >= 1 {
                kill_tunnel(&state);
                let _ = adb(&app, &["forward", "--remove", &format!("tcp:{PORT}")]);
                state.proxy_missing.store(0, Ordering::SeqCst);
                connected = false;
                dropped = true;
                dropped_reason = "phone_stopped".into();
            }
        } else {
            state.proxy_missing.store(0, Ordering::SeqCst);
        }
    }
    let app_installed = if ds == "ready" {
        adb(&app, &["shell", "pm", "path", PKG])
            .map(|o| o.contains("package:"))
            .unwrap_or(false)
    } else {
        false
    };
    Ok(Status {
        device_state: ds,
        device: serial,
        app_installed,
        connected,
        dropped,
        dropped_reason,
    })
}

#[tauri::command]
async fn install_phone_app(app: AppHandle) -> Result<(), String> {
    let apk = find_tool(&app, "sharenet.apk")?;
    let path = apk.to_string_lossy().to_string();
    adb(&app, &["install", "-r", &path]).map(|_| ())
}

#[tauri::command]
async fn connect(app: AppHandle, state: State<'_, AppState>) -> Result<ConnectInfo, String> {
    kill_tunnel(&state);

    let (ds, _) = device_state(&app);
    match ds.as_str() {
        "unauthorized" => return Err("روی گوشی پیام «Allow USB debugging» را تایید کنید".into()),
        "ready" => {}
        _ => return Err("گوشی پیدا نشد. USB debugging و کابل را بررسی کنید".into()),
    }

    let installed = adb(&app, &["shell", "pm", "path", PKG])
        .map(|o| o.contains("package:"))
        .unwrap_or(false);
    if !installed {
        return Err("اپ ShareNet روی گوشی نصب نیست. دکمه «نصب روی گوشی» را بزنید".into());
    }

    adb(&app, &["forward", &format!("tcp:{PORT}"), &format!("tcp:{PORT}")])?;

    // Launch the phone app and ask it to start the proxy service.
    let _ = adb(
        &app,
        &[
            "shell", "am", "start", "-n",
            &format!("{PKG}/.MainActivity"),
            "--ez", "autostart", "true",
        ],
    );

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

    let t2p = find_tool(&app, "tun2proxy-bin.exe")?;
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
    *state.tunnel.lock().unwrap() = Some(child);

    std::thread::sleep(Duration::from_millis(2500));
    {
        let mut g = state.tunnel.lock().unwrap();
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
    Ok(ConnectInfo { ip })
}

#[tauri::command]
fn app_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// Download the new installer to %TEMP%, launch it and quit so it can replace the files.
#[tauri::command]
async fn download_and_run_update(
    app: AppHandle,
    state: State<'_, AppState>,
    url: String,
) -> Result<(), String> {
    if !url.starts_with("https://github.com/imhamiddev/") {
        return Err("آدرس به‌روزرسانی معتبر نیست".into());
    }
    let dest = std::env::temp_dir().join("ShareNet-Setup.exe");
    let resp = ureq::get(&url)
        .set("User-Agent", "ShareNet-Updater")
        .call()
        .map_err(|e| format!("دانلود ناموفق بود: {e}"))?;
    {
        let mut file = std::fs::File::create(&dest).map_err(|e| e.to_string())?;
        std::io::copy(&mut resp.into_reader(), &mut file)
            .map_err(|e| format!("ذخیره فایل ناموفق بود: {e}"))?;
    }
    full_disconnect(&app, &state);
    Command::new(&dest)
        .spawn()
        .map_err(|e| format!("اجرای نصب‌کننده ناموفق بود: {e}"))?;
    app.exit(0);
    Ok(())
}

/// Tell the phone app to stop sharing (so "disconnect" on the PC also switches the phone off).
fn stop_phone(app: &AppHandle) {
    let _ = adb(
        app,
        &[
            "shell", "am", "broadcast",
            "-n", &format!("{PKG}/.StopReceiver"),
            "-a", &format!("{PKG}.STOP"),
        ],
    );
}

fn full_disconnect(app: &AppHandle, state: &AppState) {
    kill_tunnel(state);
    stop_phone(app);
    let _ = adb(app, &["forward", "--remove", &format!("tcp:{PORT}")]);
}

#[tauri::command]
async fn disconnect(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    full_disconnect(&app, &state);
    Ok(())
}

/// Close the app for real (the UI asked the user first): tunnel down, phone stopped.
#[tauri::command]
async fn quit_app(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    full_disconnect(&app, &state);
    app.exit(0);
    Ok(())
}

/// Is the app running with administrator rights? (`fltmc` only works for admins.)
#[tauri::command]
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
#[tauri::command]
async fn restart_as_admin(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let script = format!(
        "try {{ Start-Process -FilePath '{}' -Verb RunAs -ErrorAction Stop; exit 0 }} catch {{ exit 1 }}",
        exe.display().to_string().replace('\'', "''")
    );
    let mut c = Command::new("powershell");
    hide(&mut c);
    let st = c
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &script])
        .status()
        .map_err(|e| format!("اجرا نشد: {e}"))?;
    if st.success() {
        kill_tunnel(&state);
        app.exit(0);
        Ok(())
    } else {
        Err("اجازه ادمین داده نشد. دوباره امتحان کن و توی پنجره ویندوز روی «Yes» بزن".into())
    }
}

/// A previous run that crashed may have left a tunnel process behind.
fn cleanup_stale() {
    let mut c = Command::new("taskkill");
    c.args(["/F", "/IM", "tun2proxy-bin.exe"]);
    hide(&mut c);
    let _ = c.output();
}

fn main() {
    cleanup_stale();
    tauri::Builder::default()
        .manage(AppState {
            tunnel: Mutex::new(None),
            missing: AtomicU32::new(0),
            proxy_missing: AtomicU32::new(0),
        })
        .on_window_event(|window, event| {
            // never close silently: the UI asks "close?" and calls quit_app on confirm
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.emit("close-requested", ());
            }
        })
        .invoke_handler(tauri::generate_handler![
            status,
            connect,
            disconnect,
            app_version,
            download_and_run_update,
            install_phone_app,
            quit_app,
            is_admin,
            restart_as_admin
        ])
        .build(tauri::generate_context!())
        .expect("error while building ShareNet")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                if let Some(st) = app.try_state::<AppState>() {
                    full_disconnect(app, &st);
                }
            }
        });
}
