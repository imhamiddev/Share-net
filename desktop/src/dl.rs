//! Multi-phone download manager.
//!
//! * a list of downloads, each one checked before it is added;
//! * a queue: the next one starts when the one before it is done;
//! * two ways to use the phones: all phones work on one file (it is cut into pieces and every piece
//!   is fetched through a phone), or every phone takes a different file;
//! * pause / resume (pieces already downloaded are kept), stop, remove;
//! * files are sorted by kind (music, video, pictures, files, other) into a default folder.
//!
//! With three phones that each give 10 MB/s one file arrives at about 30 MB/s (if the server allows
//! several connections and answers "Range" requests, which almost every download server does).

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const STARTING: u8 = 0;
pub const RUNNING: u8 = 1;
pub const DONE: u8 = 2;
pub const FAILED: u8 = 3;
pub const CANCELLED: u8 = 4;
/// waiting for its turn
pub const QUEUED: u8 = 5;
pub const PAUSED: u8 = 6;

pub const CAT_OTHER: u8 = 0;
pub const CAT_VIDEO: u8 = 1;
pub const CAT_MUSIC: u8 = 2;
pub const CAT_IMAGE: u8 = 3;
pub const CAT_FILE: u8 = 4;

/// connections per phone
const PER_PHONE: usize = 3;
const MIN_SPLIT: u64 = 2 * 1024 * 1024;

pub struct Phone {
    pub name: String,
    pub port: u16,
    /// bytes this phone has delivered so far
    pub bytes: AtomicU64,
}

/// What we know about the file and how far the pieces are (kept while a download is paused).
#[derive(Clone, Default)]
pub struct Meta {
    pub final_url: String,
    pub ranges: bool,
    pub chunk: u64,
    pub done_chunks: Vec<bool>,
    pub part: PathBuf,
    pub prepared: bool,
}

pub struct Job {
    pub id: u64,
    pub url: String,
    pub file_name: Mutex<String>,
    pub path: Mutex<PathBuf>,
    pub total: AtomicU64,
    pub done: AtomicU64,
    pub state: AtomicU8,
    pub error: Mutex<String>,
    /// the phones this download uses right now (set when it starts)
    pub phones: Mutex<Arc<Vec<Phone>>>,
    /// stop for good
    pub cancel: AtomicBool,
    /// stop for now, keep what is downloaded
    pub pause: AtomicBool,
    pub category: AtomicU8,
    pub meta: Mutex<Meta>,
}

impl Job {
    fn stop_requested(&self) -> bool {
        self.cancel.load(Ordering::SeqCst) || self.pause.load(Ordering::SeqCst)
    }

    fn fail(&self, msg: &str) {
        *self.error.lock().unwrap() = msg.to_string();
        self.state.store(FAILED, Ordering::SeqCst);
        DIRTY.store(true, Ordering::SeqCst);
    }

    pub fn is_active(&self) -> bool {
        matches!(self.state.load(Ordering::SeqCst), STARTING | RUNNING)
    }

    /// (phone name, bytes delivered) for every phone of this download
    pub fn phone_bytes(&self) -> Vec<(String, u64)> {
        self.phones.lock().unwrap().iter().map(|p| (p.name.clone(), p.bytes.load(Ordering::SeqCst))).collect()
    }
}

// ---------------------------------------------------------------------------------------------
// folders and kinds
// ---------------------------------------------------------------------------------------------

struct Config {
    dir: String,
    sort: bool,
}

static CONFIG: Mutex<Config> = Mutex::new(Config { dir: String::new(), sort: false });
static JOBS: Mutex<Vec<Arc<Job>>> = Mutex::new(Vec::new());
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
/// the saved list is out of date
static DIRTY: AtomicBool = AtomicBool::new(false);

/// The folder the user chose for downloads ("" = the Downloads folder) and whether files go into
/// a folder per kind.
pub fn set_config(dir: &str, sort: bool) {
    let mut c = CONFIG.lock().unwrap();
    c.dir = dir.trim().to_string();
    c.sort = sort;
}

fn default_dir() -> PathBuf {
    if let Some(h) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        let d = PathBuf::from(h).join("Downloads");
        if d.is_dir() {
            return d;
        }
    }
    crate::settings::data_dir().unwrap_or_else(std::env::temp_dir).join("downloads")
}

/// The main download folder (the chosen one, or Downloads).
pub fn downloads_dir() -> PathBuf {
    let chosen = CONFIG.lock().unwrap().dir.clone();
    if !chosen.is_empty() {
        let p = PathBuf::from(&chosen);
        if std::fs::create_dir_all(&p).is_ok() {
            return p;
        }
    }
    default_dir()
}

pub fn category_folder(c: u8) -> &'static str {
    match c {
        CAT_VIDEO => "Videos",
        CAT_MUSIC => "Music",
        CAT_IMAGE => "Pictures",
        CAT_FILE => "Files",
        _ => "Other",
    }
}

/// Where a file of this kind goes.
pub fn target_dir(cat: u8) -> PathBuf {
    let base = downloads_dir();
    if CONFIG.lock().unwrap().sort {
        base.join(category_folder(cat))
    } else {
        base
    }
}

pub fn category_of(name: &str) -> u8 {
    let ext = match name.rfind('.') {
        Some(i) if i + 1 < name.len() => name[i + 1..].to_ascii_lowercase(),
        _ => return CAT_OTHER,
    };
    match ext.as_str() {
        "mp3" | "flac" | "wav" | "aac" | "ogg" | "m4a" | "wma" | "opus" | "aiff" | "mid" => CAT_MUSIC,
        "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" | "m4v" | "mpg" | "mpeg" | "ts" | "3gp" => CAT_VIDEO,
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "svg" | "heic" | "tif" | "tiff" | "ico" | "raw" => CAT_IMAGE,
        "zip" | "rar" | "7z" | "tar" | "gz" | "xz" | "bz2" | "iso" | "exe" | "msi" | "apk" | "dmg" | "pdf" | "doc"
        | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "txt" | "csv" | "epub" | "json" | "bin" | "deb" | "rpm" => CAT_FILE,
        _ => CAT_OTHER,
    }
}

/// Free space (bytes) on the drive that holds `dir`. Only known on Windows.
#[cfg(windows)]
pub fn free_space(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(dir: *const u16, avail: *mut u64, total: *mut u64, free: *mut u64) -> i32;
    }
    let mut d: &Path = dir;
    while !d.exists() {
        d = d.parent()?;
    }
    let mut w: Vec<u16> = d.as_os_str().encode_wide().collect();
    w.push(0);
    let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
    // SAFETY: `w` is a zero-terminated UTF-16 path and the three outputs point to live u64 values.
    let ok = unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut avail, &mut total, &mut free) };
    if ok != 0 {
        Some(avail)
    } else {
        None
    }
}

#[cfg(not(windows))]
pub fn free_space(_dir: &Path) -> Option<u64> {
    None
}

fn size_text(n: u64) -> String {
    let f = n as f64;
    if f < 1_048_576.0 {
        format!("{:.0} KB", f / 1024.0)
    } else if f < 1_073_741_824.0 {
        format!("{:.1} MB", f / 1_048_576.0)
    } else {
        format!("{:.2} GB", f / 1_073_741_824.0)
    }
}

fn agent(port: u16) -> Option<ureq::Agent> {
    let proxy = ureq::Proxy::new(format!("socks5://127.0.0.1:{port}")).ok()?;
    Some(
        ureq::AgentBuilder::new()
            .proxy(proxy)
            .timeout_connect(Duration::from_secs(15))
            .timeout_read(Duration::from_secs(30))
            .redirects(8)
            .build(),
    )
}

/// A file name that is safe on Windows.
fn clean_name(raw: &str) -> String {
    let mut n: String = raw.trim_matches([' ', '.']).chars()
        .map(|c| if c.is_control() || "\\/:*?\"<>|".contains(c)
            || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') { '_' } else { c })
        .take(120)
        .collect();
    n.truncate(n.trim_end_matches([' ', '.']).len());
    if n.is_empty() {
        return "download.bin".into();
    }
    let stem = n.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let numbered = stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT"));
    if matches!(stem.as_str(), "CON" | "NUL" | "PRN" | "AUX" | "CONIN$" | "CONOUT$")
        || numbered.is_some_and(|v| v.chars().count() == 1 && "0123456789¹²³".contains(v))
    {
        n.insert(0, '_');
    }
    n
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = s.get(i + 1..i + 3).and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn name_from(url: &str, disposition: Option<&str>) -> String {
    if let Some(d) = disposition {
        // filename*=UTF-8''name  or  filename="name"
        if let Some(i) = d.find("filename*=") {
            let v = d[i + 10..].split(';').next().unwrap_or("").trim().trim_matches('"');
            let v = v.rsplit("''").next().unwrap_or(v);
            let n = percent_decode(v);
            if !n.is_empty() {
                return clean_name(&n);
            }
        }
        if let Some(i) = d.find("filename=") {
            let v = d[i + 9..].split(';').next().unwrap_or("").trim().trim_matches('"');
            if !v.is_empty() {
                return clean_name(&percent_decode(v));
            }
        }
    }
    let path = url.split(['?', '#']).next().unwrap_or("");
    let last = path.rsplit('/').next().unwrap_or("");
    clean_name(&percent_decode(last))
}

// Reserve the partial file before returning the name, even if another worker chose it too.
fn reserve_path(dir: &Path, name: &str) -> std::io::Result<(PathBuf, PathBuf, std::fs::File)> {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    for k in 0..1000 {
        let candidate = if k == 0 { name.to_owned() } else { format!("{stem} ({k}){ext}") };
        let path = dir.join(&candidate);
        if path.try_exists()? { continue; }
        let part = dir.join(format!("{candidate}.part"));
        match std::fs::File::create_new(&part) {
            Ok(f) => return Ok((path, part, f)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

#[cfg(windows)]
fn publish(part: &Path, path: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn MoveFileW(from: *const u16, to: *const u16) -> i32;
    }
    let wide = |p: &Path| p.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<_>>();
    let (from, to) = (wide(part), wide(path));
    // SAFETY: both UTF-16 paths are terminated and live through the call.
    // MoveFileW fails if a file appeared at the destination during the download.
    if unsafe { MoveFileW(from.as_ptr(), to.as_ptr()) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
fn publish(part: &Path, path: &Path) -> std::io::Result<()> {
    std::fs::hard_link(part, path)?;
    std::fs::remove_file(part)
}

fn range_total(header: &str, from: u64, to: u64) -> Option<u64> {
    let (unit, body) = header.trim().split_once(' ')?;
    let (range, size) = body.split_once('/')?;
    let total = size.parse::<u64>().ok()?;
    (unit.eq_ignore_ascii_case("bytes") && range == format!("{from}-{to}") && to < total).then_some(total)
}

struct Probe {
    url: String,
    total: u64,
    ranges: bool,
    name: String,
    /// the server sent a web page, not a file
    html: bool,
}

/// Ask the server (through a phone) for the size and whether it understands "Range".
fn probe(url: &str, ports: &[u16]) -> Result<Probe, String> {
    let mut last = String::from("به هیچ سروری وصل نشد");
    for &port in ports {
        if !crate::socks_probe_port(port) { continue; }
        let Some(a) = agent(port) else { continue };
        match a.get(url).set("Accept-Encoding", "identity").set("Range", "bytes=0-0").call() {
            Ok(resp) => {
                let status = resp.status();
                let final_url = resp.get_url().to_string();
                let disp = resp.header("Content-Disposition").map(|s| s.to_string());
                let ctype = resp.header("Content-Type").unwrap_or("").to_ascii_lowercase();
                let html = ctype.starts_with("text/html") && disp.is_none();
                let name = name_from(&final_url, disp.as_deref());
                if status == 206 {
                    // Content-Range: bytes 0-0/12345
                    let total = resp
                        .header("Content-Range")
                        .and_then(|v| range_total(v, 0, 0))
                        .ok_or("بازه‌ی فایل در پاسخ سرور درست نیست")?;
                    return Ok(Probe { url: final_url, total, ranges: total > 0, name, html });
                }
                if status != 200 { return Err("پاسخ سرور فایل کامل نیست".into()); }
                let total = resp.header("Content-Length").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
                return Ok(Probe { url: final_url, total, ranges: false, name, html });
            }
            Err(ureq::Error::Status(code, _)) => {
                return Err(match code {
                    401 | 403 => "سرور اجازه‌ی دانلود نمی‌ده؛ لینک نیاز به ورود داره یا منقضی شده".to_string(),
                    404 | 410 => "فایل پیدا نشد؛ لینک خراب یا حذف شده".to_string(),
                    429 => "سرور می‌گه درخواست‌ها زیاده؛ چند دقیقه بعد امتحان کن".to_string(),
                    c => format!("سرور جواب {c} داد؛ لینک درست و بدون نیاز به ورود باشه"),
                });
            }
            Err(e) => last = format!("اتصال ناموفق بود: {e}"),
        }
    }
    Err(last)
}

/// The result of checking a link before it is added.
#[derive(Clone)]
pub struct Check {
    /// the link can be added
    pub ok: bool,
    /// it works, but the user should read the message
    pub warn: bool,
    pub name: String,
    pub total: u64,
    pub ranges: bool,
    pub category: u8,
    pub final_url: String,
    /// what to tell the user (Persian)
    pub message: String,
}

/// Check a link through the phones: does it work, how big is it, can all phones share it, is there
/// room on the disk, is it already in the list.
pub fn check(url: &str, ports: &[u16]) -> Check {
    let url = url.trim().to_string();
    let bad = |m: &str| Check {
        ok: false,
        warn: false,
        name: String::new(),
        total: 0,
        ranges: false,
        category: CAT_OTHER,
        final_url: url.clone(),
        message: m.to_string(),
    };
    if !(url.starts_with("http://") || url.starts_with("https://")) || url.len() > 4000 || url.contains(char::is_whitespace)
    {
        return bad("لینک باید با http یا https شروع بشه و فاصله نداشته باشه");
    }
    if ports.is_empty() {
        return bad("منبع فعالی پیدا نشد");
    }
    let dup = JOBS
        .lock()
        .unwrap()
        .iter()
        .any(|j| j.url == url && !matches!(j.state.load(Ordering::SeqCst), FAILED | CANCELLED));
    if dup {
        return bad("این لینک قبلاً توی لیست هست");
    }
    let p = match probe(&url, ports) {
        Ok(p) => p,
        Err(e) => return bad(&e),
    };
    let cat = category_of(&p.name);
    if p.total > 0 {
        if let Some(free) = free_space(&target_dir(cat)) {
            if free < p.total.saturating_add(64 * 1024 * 1024) {
                return Check {
                    ok: false,
                    warn: false,
                    name: p.name,
                    total: p.total,
                    ranges: p.ranges,
                    category: cat,
                    final_url: p.url,
                    message: format!("جای خالی دیسک کم‌ـه (آزاد: {}، لازم: {})", size_text(free), size_text(p.total)),
                };
            }
        }
    }
    let (warn, message) = if p.html {
        (true, "این لینک شبیه یه صفحه‌ی وبه، نه خودِ فایل؛ مطمئن باش لینک مستقیم دانلوده".to_string())
    } else if p.total == 0 {
        (true, "حجم فایل معلوم نیست، ولی دانلود می‌شه (فقط با یک منبع)".to_string())
    } else if !p.ranges {
        (true, "سرور دانلود تکه‌تکه رو قبول نمی‌کنه؛ فقط با یک منبع دانلود می‌شه".to_string())
    } else if p.total >= MIN_SPLIT {
        (false, "درسته؛ همهٔ منابع می‌تونن با هم دانلودش کنن".to_string())
    } else {
        (false, "درسته؛ فایل کوچیکه".to_string())
    };
    Check {
        ok: true,
        warn,
        name: p.name,
        total: p.total,
        ranges: p.ranges,
        category: cat,
        final_url: p.url,
        message,
    }
}

// ---------------------------------------------------------------------------------------------
// the list
// ---------------------------------------------------------------------------------------------

pub fn jobs() -> Vec<Arc<Job>> {
    JOBS.lock().unwrap().clone()
}

fn find(id: u64) -> Option<Arc<Job>> {
    JOBS.lock().unwrap().iter().find(|j| j.id == id).cloned()
}

/// Put a checked link at the end of the queue.
pub fn add(url: &str, chk: &Check) -> Arc<Job> {
    let job = Arc::new(Job {
        id: NEXT_ID.fetch_add(1, Ordering::SeqCst),
        url: url.trim().to_string(),
        file_name: Mutex::new(chk.name.clone()),
        path: Mutex::new(PathBuf::new()),
        total: AtomicU64::new(chk.total),
        done: AtomicU64::new(0),
        state: AtomicU8::new(QUEUED),
        error: Mutex::new(String::new()),
        phones: Mutex::new(Arc::new(Vec::new())),
        cancel: AtomicBool::new(false),
        pause: AtomicBool::new(false),
        category: AtomicU8::new(chk.category),
        meta: Mutex::new(Meta { final_url: chk.final_url.clone(), ranges: chk.ranges, ..Meta::default() }),
    });
    JOBS.lock().unwrap().push(job.clone());
    job
}

/// Start whatever is next in the queue. `phones` are the phones that can carry downloads now;
/// `mode` 0 = every phone works on one file at a time, 1 = every phone takes its own file.
pub fn schedule(phones: &[(String, u16)], mode: u8) {
    if phones.is_empty() {
        return;
    }
    let all = jobs();
    let active: Vec<&Arc<Job>> = all.iter().filter(|j| j.is_active()).collect();
    let queued: Vec<&Arc<Job>> =
        all.iter().filter(|j| j.state.load(Ordering::SeqCst) == QUEUED).collect();
    if queued.is_empty() {
        return;
    }
    if mode == 0 {
        if active.is_empty() {
            start_job(queued[0], phones.to_vec());
        }
        return;
    }
    let mut busy: Vec<u16> = Vec::new();
    for j in &active {
        for p in j.phones.lock().unwrap().iter() {
            busy.push(p.port);
        }
    }
    let mut free: Vec<(String, u16)> = phones.iter().filter(|p| !busy.contains(&p.1)).cloned().collect();
    for j in queued {
        if free.is_empty() {
            break;
        }
        let ph = free.remove(0);
        start_job(j, vec![ph]);
    }
}

/// Start a download now through the given phones.
pub fn start_job(job: &Arc<Job>, phones: Vec<(String, u16)>) {
    start_on(job, phones, crate::current_pool());
}

// Keep the exact route set that owned the ports when the job was dispatched.
fn start_on(job: &Arc<Job>, phones: Vec<(String, u16)>, pool: Option<Arc<crate::pool::Pool>>) {
    if job.state.compare_exchange(QUEUED, STARTING, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        return;
    }
    let list: Vec<Phone> =
        phones.into_iter().map(|(name, port)| Phone { name, port, bytes: AtomicU64::new(0) }).collect();
    *job.phones.lock().unwrap() = Arc::new(list);
    let j = job.clone();
    std::thread::spawn(move || run(j, pool));
}

/// Pause: what is downloaded stays, the phones are free for the next one.
pub fn pause(id: u64) {
    if let Some(j) = find(id) {
        match j.state.load(Ordering::SeqCst) {
            QUEUED => {
                if j.state.compare_exchange(QUEUED, PAUSED, Ordering::SeqCst, Ordering::SeqCst).is_err() && j.is_active() {
                    j.pause.store(true, Ordering::SeqCst);
                }
            }
            STARTING | RUNNING => j.pause.store(true, Ordering::SeqCst),
            _ => {}
        }
    }
}

pub fn pause_all() {
    for j in jobs() {
        pause(j.id);
    }
}

/// Continue a paused download: it goes back to the queue.
pub fn resume(id: u64) {
    if let Some(j) = find(id) {
        if j.state.load(Ordering::SeqCst) == PAUSED {
            j.pause.store(false, Ordering::SeqCst);
            j.state.store(QUEUED, Ordering::SeqCst);
        }
    }
}

/// Try a failed or cancelled download again from the start.
pub fn retry(id: u64) {
    if let Some(j) = find(id) {
        let st = j.state.load(Ordering::SeqCst);
        if st == FAILED || st == CANCELLED {
            j.cancel.store(false, Ordering::SeqCst);
            j.pause.store(false, Ordering::SeqCst);
            j.done.store(0, Ordering::SeqCst);
            j.error.lock().unwrap().clear();
            {
                let mut m = j.meta.lock().unwrap();
                *m = Meta::default(); // refresh expiring redirects and the server's range support
            }
            j.state.store(QUEUED, Ordering::SeqCst);
            DIRTY.store(true, Ordering::SeqCst);
        }
    }
}

/// Take a download out of the list. A running one is stopped and its half file is deleted;
/// `delete_file` also deletes a finished file from the disk.
pub fn remove(id: u64, delete_file: bool) {
    let job = {
        let mut l = JOBS.lock().unwrap();
        match l.iter().position(|j| j.id == id) {
            Some(i) => l.remove(i),
            None => return,
        }
    };
    job.cancel.store(true, Ordering::SeqCst);
    let st = job.state.load(Ordering::SeqCst);
    let path = job.path.lock().unwrap().clone();
    if st == DONE {
        if delete_file && !path.as_os_str().is_empty() {
            let _ = std::fs::remove_file(&path);
        }
    } else if !job.is_active() {
        // not running: nothing else will clean its half file
        let part = job.meta.lock().unwrap().part.clone();
        if !part.as_os_str().is_empty() {
            let _ = std::fs::remove_file(part);
        }
    }
    DIRTY.store(true, Ordering::SeqCst);
}

/// Clear finished, failed and cancelled entries from the list (files stay on the disk).
pub fn clear_finished() {
    JOBS.lock().unwrap().retain(|j| !matches!(j.state.load(Ordering::SeqCst), DONE | FAILED | CANCELLED));
    DIRTY.store(true, Ordering::SeqCst);
}

// ---------------------------------------------------------------------------------------------
// the saved list (finished and failed downloads survive a restart)
// ---------------------------------------------------------------------------------------------

#[derive(Serialize, Deserialize)]
struct Saved {
    url: String,
    name: String,
    path: String,
    total: u64,
    state: u8,
    category: u8,
    error: String,
}

fn history_file() -> Option<PathBuf> {
    Some(crate::settings::data_dir()?.join("downloads.json"))
}

pub fn load_history() {
    let Some(f) = history_file() else { return };
    let Ok(text) = std::fs::read_to_string(f) else { return };
    let Ok(list) = serde_json::from_str::<Vec<Saved>>(&text) else { return };
    let mut jobs = JOBS.lock().unwrap();
    for s in list.into_iter().take(500) {
        if s.state != DONE && s.state != FAILED {
            continue;
        }
        jobs.push(Arc::new(Job {
            id: NEXT_ID.fetch_add(1, Ordering::SeqCst),
            url: s.url,
            file_name: Mutex::new(s.name),
            path: Mutex::new(PathBuf::from(s.path)),
            total: AtomicU64::new(s.total),
            done: AtomicU64::new(if s.state == DONE { s.total } else { 0 }),
            state: AtomicU8::new(s.state),
            error: Mutex::new(s.error),
            phones: Mutex::new(Arc::new(Vec::new())),
            cancel: AtomicBool::new(false),
            pause: AtomicBool::new(false),
            category: AtomicU8::new(s.category),
            meta: Mutex::new(Meta::default()),
        }));
    }
}

/// Write the list down if something changed since the last time.
pub fn save_if_dirty() {
    if !DIRTY.swap(false, Ordering::SeqCst) {
        return;
    }
    let Some(f) = history_file() else { return };
    let list: Vec<Saved> = jobs()
        .iter()
        .filter_map(|j| {
            let st = j.state.load(Ordering::SeqCst);
            if st != DONE && st != FAILED {
                return None;
            }
            Some(Saved {
                url: j.url.clone(),
                name: j.file_name.lock().unwrap().clone(),
                path: j.path.lock().unwrap().to_string_lossy().to_string(),
                total: j.total.load(Ordering::SeqCst),
                state: st,
                category: j.category.load(Ordering::SeqCst),
                error: j.error.lock().unwrap().clone(),
            })
        })
        .collect();
    if let Some(dir) = f.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(text) = serde_json::to_string(&list) {
        let tmp = f.with_extension("json.tmp");
        if std::fs::write(&tmp, &text).is_ok() {
            if std::fs::rename(&tmp, &f).is_err() {
                let _ = std::fs::write(&f, &text);
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// one download
// ---------------------------------------------------------------------------------------------

fn run(job: Arc<Job>, pool: Option<Arc<crate::pool::Pool>>) {
    let phones = job.phones.lock().unwrap().clone();
    let url = job.url.trim().to_string();
    if phones.is_empty() {
        job.fail("منبع فعالی پیدا نشد");
        return;
    }
    let ports: Vec<u16> = phones.iter().map(|p| p.port).collect();
    let mut meta = job.meta.lock().unwrap().clone();

    if meta.final_url.is_empty() {
        match probe(&url, &ports) {
            Ok(pr) => {
                meta.final_url = pr.url;
                meta.ranges = pr.ranges;
                job.total.store(pr.total, Ordering::SeqCst);
                *job.file_name.lock().unwrap() = pr.name;
            }
            Err(e) => {
                job.fail(&e);
                return;
            }
        }
    }
    if !meta.prepared {
        let name = job.file_name.lock().unwrap().clone();
        let cat = category_of(&name);
        job.category.store(cat, Ordering::SeqCst);
        let dir = target_dir(cat);
        let _ = std::fs::create_dir_all(&dir);
        let total = job.total.load(Ordering::SeqCst);
        if meta.ranges && total > 16 * 1024u64.pow(4) {
            job.fail("فایل برای دانلود چندبخشی بیش از حد بزرگه");
            return;
        }
        let (final_path, part, f) = match reserve_path(&dir, &clean_name(&name)) {
            Ok(paths) => paths,
            Err(e) => {
                job.fail(&format!("ساخت فایل ناموفق بود: {e}"));
                return;
            }
        };
        meta.part = part;
        *job.file_name.lock().unwrap() =
            final_path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        *job.path.lock().unwrap() = final_path;
        if meta.ranges && total >= MIN_SPLIT {
            let n = phones.len().max(1) as u64;
            meta.chunk = (total / (n * 6)).clamp(1024 * 1024, 16 * 1024 * 1024);
            let count = total.div_ceil(meta.chunk) as usize;
            meta.done_chunks = vec![false; count];
        } else {
            meta.done_chunks = Vec::new();
        }
        if !meta.done_chunks.is_empty() {
            if let Err(e) = f.set_len(total) {
                drop(f);
                let _ = std::fs::remove_file(&meta.part);
                job.fail(&format!("فضای فایل آماده نشد: {e}"));
                return;
            }
        }
        drop(f);
        meta.prepared = true;
        job.done.store(0, Ordering::SeqCst);
        *job.meta.lock().unwrap() = meta.clone();
    }

    let file = match std::fs::OpenOptions::new().write(true).open(&meta.part) {
        Ok(f) => f,
        Err(e) => {
            job.fail(&format!("باز کردن فایل ناموفق بود: {e}"));
            return;
        }
    };
    job.state.store(RUNNING, Ordering::SeqCst);
    let split = !meta.done_chunks.is_empty();
    let result = if split { download_split(&job, &phones, &meta, file, pool.as_deref()) } else { download_single(&job, &phones, &meta.final_url, file) };
    let final_path = job.path.lock().unwrap().clone();
    match result {
        Ok(()) if job.cancel.load(Ordering::SeqCst) => {
            let _ = std::fs::remove_file(&meta.part);
            job.state.store(CANCELLED, Ordering::SeqCst);
        }
        Ok(()) => {
            if let Err(e) = publish(&meta.part, &final_path) {
                job.fail(&format!("تغییر نام فایل ناموفق بود: {e}"));
            } else {
                job.state.store(DONE, Ordering::SeqCst);
                DIRTY.store(true, Ordering::SeqCst);
            }
        }
        Err(e) => {
            if job.cancel.load(Ordering::SeqCst) {
                let _ = std::fs::remove_file(&meta.part);
                job.state.store(CANCELLED, Ordering::SeqCst);
            } else if job.pause.load(Ordering::SeqCst) {
                if !split {
                    // one stream can't be continued: it starts again from the beginning later
                    let _ = std::fs::remove_file(&meta.part);
                    job.done.store(0, Ordering::SeqCst);
                    job.meta.lock().unwrap().prepared = false;
                }
                job.state.store(PAUSED, Ordering::SeqCst);
            } else {
                let _ = std::fs::remove_file(&meta.part);
                job.meta.lock().unwrap().prepared = false;
                job.fail(&e);
            }
        }
    }
}

/// The server can't (or needn't) be split: one stream through the first working phone.
fn download_single(job: &Arc<Job>, phones: &Arc<Vec<Phone>>, url: &str, mut file: std::fs::File) -> Result<(), String> {
    let mut last = String::from("دانلود ناموفق بود");
    for (i, ph) in phones.iter().enumerate() {
        let Some(a) = agent(ph.port) else { continue };
        let resp = match a.get(url).set("Accept-Encoding", "identity").call() {
            Ok(r) => r,
            Err(e) => {
                last = format!("دانلود ناموفق بود: {e}");
                continue;
            }
        };
        if resp.status() != 200 { return Err("سرور فایل کامل رو نفرستاد".into()); }
        if job.total.load(Ordering::SeqCst) == 0 {
            if let Some(n) = resp.header("Content-Length").and_then(|v| v.parse::<u64>().ok()) {
                job.total.store(n, Ordering::SeqCst);
            }
        }
        let expected = job.total.load(Ordering::SeqCst);
        let mut rd = resp.into_reader();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            if job.stop_requested() {
                return Err("متوقف شد".into());
            }
            let n = rd.read(&mut buf).map_err(|e| format!("قطع شد: {e}"))?;
            if n == 0 {
                break;
            }
            if expected > 0 && job.done.load(Ordering::SeqCst).saturating_add(n as u64) > expected {
                return Err("اندازه فایل تغییر کرد".into());
            }
            file.write_all(&buf[..n]).map_err(|e| format!("نوشتن فایل ناموفق بود: {e}"))?;
            job.done.fetch_add(n as u64, Ordering::SeqCst);
            phones[i].bytes.fetch_add(n as u64, Ordering::SeqCst);
        }
        if expected > 0 && job.done.load(Ordering::SeqCst) != expected {
            return Err("دانلود ناقصه".into());
        }
        return Ok(());
    }
    Err(last)
}

/// Schedule missing pieces across eligible paths, using a bounded group of workers.
fn download_split(
    job: &Arc<Job>,
    phones: &Arc<Vec<Phone>>,
    meta: &Meta,
    file: std::fs::File,
    pool: Option<&crate::pool::Pool>,
) -> Result<(), String> {
    let total = job.total.load(Ordering::SeqCst);
    let chunk = meta.chunk.max(1);
    let mut queue: VecDeque<(usize, u64, u64, u32)> = VecDeque::new(); // index, from, to (inclusive), attempts
    let mut already = 0u64;
    for (idx, done) in meta.done_chunks.iter().enumerate() {
        let from = idx as u64 * chunk;
        let to = (from + chunk - 1).min(total - 1);
        if *done {
            already += to - from + 1;
        } else {
            queue.push_back((idx, from, to, 0));
        }
    }
    job.done.store(already, Ordering::SeqCst);
    struct Work {
        pending: VecDeque<(usize, u64, u64, u32)>,
        remaining: usize,
        fatal: Option<String>,
        rotation: crate::links::Rotation,
        inflight: Vec<usize>,
        errors: Vec<usize>,
        waiting_since: Option<std::time::Instant>,
    }
    // Select the route for each piece, not once per worker. A blocked or slow
    // connection cannot hold up the rest of the queue. Retry only unfinished pieces.
    let paths: Vec<_> = phones
        .iter()
        .map(|ph| pool.as_ref()?.list().into_iter().find(|b| b.meter.lane.load(Ordering::Relaxed) == ph.port))
        .collect();
    let agents: Vec<_> = phones.iter().map(|ph| agent(ph.port)).collect();
    let workers = (PER_PHONE * phones.len()).min(queue.len()).min(crate::links::capacity());
    let work = Mutex::new(Work {
        remaining: queue.len(),
        pending: queue,
        fatal: None,
        waiting_since: None,
        rotation: Default::default(),
        inflight: vec![0; phones.len()],
        errors: vec![0; phones.len()],
    });
    let changed = std::sync::Condvar::new();
    let file = Mutex::new(file);
    let url = meta.final_url.as_str();

    std::thread::scope(|sc| {
        for _ in 0..workers {
            sc.spawn(|| {
                loop {
                    let (pi, (ci, from, to, attempts)) = {
                        let mut w = work.lock().unwrap();
                        loop {
                            if job.stop_requested() || w.fatal.is_some() || w.remaining == 0 {
                                return;
                            }
                            if !w.pending.is_empty() {
                                let mode = pool.as_ref().map_or(0, |p| p.profile.load(Ordering::Relaxed));
                                let weights: Vec<_> = paths
                                    .iter()
                                    .enumerate()
                                    .map(|(i, b)| {
                                        if agents[i].is_none() || w.errors[i] >= 3 || w.inflight[i] >= PER_PHONE * 2 {
                                            return 0.0;
                                        }
                                        let score = match b {
                                            Some(b) if b.usable() => b.meter.score(mode),
                                            Some(_) => 0.0,
                                            None if pool.is_none() => 1.0,
                                            None => 0.0,
                                        };
                                        score / (1 + w.errors[i] * 10) as f64
                                    })
                                    .collect();
                                if let Some(pi) = w.rotation.next(&weights) {
                                    w.waiting_since = None;
                                    w.inflight[pi] += 1;
                                    break (pi, w.pending.pop_front().unwrap());
                                }
                                if w.inflight.iter().all(|n| *n == 0) {
                                    // Allow a momentary outage to recover. If every source
                                    // hits a quota or stays absent, retain the completed chunks.
                                    if paths.iter().flatten().all(|b| !b.usable()) && pool.is_some() {
                                        let elapsed =
                                            w.waiting_since.get_or_insert_with(std::time::Instant::now).elapsed();
                                        if elapsed < Duration::from_secs(60)
                                            && paths
                                                .iter()
                                                .flatten()
                                                .any(|b| !b.meter.exhausted() && b.enabled.load(Ordering::Relaxed))
                                        {
                                            w.errors.fill(0);
                                            w = changed.wait_timeout(w, Duration::from_millis(500)).unwrap().0;
                                            continue;
                                        }
                                        job.pause.store(true, Ordering::SeqCst);
                                    }
                                    w.fatal = Some("مسیر فعالی باقی نموند. بعد از اتصال دوباره تلاش کن".into());
                                    changed.notify_all();
                                    return;
                                }
                            }
                            w = changed.wait(w).unwrap();
                        }
                    };
                    let result = fetch_piece(agents[pi].as_ref().unwrap(), url, from, to, &file, job, phones, pi);
                    let mut w = work.lock().unwrap();
                    w.inflight[pi] -= 1;
                    match result {
                        Ok(()) => {
                            w.errors[pi] = 0;
                            job.meta.lock().unwrap().done_chunks[ci] = true;
                            w.remaining -= 1;
                        }
                        Err(_) if job.stop_requested() => {}
                        Err(e) if attempts >= 7 => w.fatal = Some(format!("دانلود این بخش ممکن نبود {e}")),
                        Err(e) => {
                            w.pending.push_back((ci, from, to, attempts + 1));
                            w.errors[pi] += if e == "norange" { 3 } else { 1 };
                        }
                    }
                    changed.notify_all();
                }
            });
        }
    });

    if job.stop_requested() {
        return Err("متوقف شد".into());
    }
    if let Some(e) = work.into_inner().unwrap().fatal {
        return Err(e);
    }
    if job.meta.lock().unwrap().done_chunks.iter().any(|d| !*d) {
        return Err("همهٔ منابع بین راه خطا دادن؛ دوباره امتحان کن".into());
    }
    Ok(())
}

/// Fetch bytes `from..=to` through one phone and write them into the file at the right place.
/// If it fails half way, what it had counted is taken off again (the piece is fetched again).
#[allow(clippy::too_many_arguments)]
fn fetch_piece(
    a: &ureq::Agent,
    url: &str,
    from: u64,
    to: u64,
    file: &Mutex<std::fs::File>,
    job: &Arc<Job>,
    phones: &Arc<Vec<Phone>>,
    phone: usize,
) -> Result<(), String> {
    let mut counted = 0u64;
    let r = fetch_piece_inner(a, url, from, to, file, job, phones, phone, &mut counted);
    if r.is_err() && counted > 0 {
        job.done.fetch_sub(counted, Ordering::SeqCst);
        phones[phone].bytes.fetch_sub(counted, Ordering::SeqCst);
    }
    r
}

#[allow(clippy::too_many_arguments)]
fn fetch_piece_inner(
    a: &ureq::Agent,
    url: &str,
    from: u64,
    to: u64,
    file: &Mutex<std::fs::File>,
    job: &Arc<Job>,
    phones: &Arc<Vec<Phone>>,
    phone: usize,
    counted: &mut u64,
) -> Result<(), String> {
    let resp = a
        .get(url)
        .set("Accept-Encoding", "identity")
        .set("Range", &format!("bytes={from}-{to}"))
        .call()
        .map_err(|e| e.to_string())?;
    let total = job.total.load(Ordering::SeqCst);
    if resp.status() != 206 || resp.header("Content-Range").and_then(|h| range_total(h, from, to)) != Some(total) {
        return Err("norange".into());
    }
    let mut rd = resp.into_reader();
    let want = to - from + 1;
    let mut got = 0u64;
    let mut buf = vec![0u8; 128 * 1024];
    while got < want {
        if job.stop_requested() {
            return Err("stopped".into());
        }
        let cap = ((want - got) as usize).min(buf.len());
        let n = rd.read(&mut buf[..cap]).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        {
            let mut f = file.lock().unwrap();
            f.seek(SeekFrom::Start(from + got)).map_err(|e| e.to_string())?;
            f.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        }
        got += n as u64;
        *counted += n as u64;
        job.done.fetch_add(n as u64, Ordering::SeqCst);
        phones[phone].bytes.fetch_add(n as u64, Ordering::SeqCst);
    }
    if got != want {
        return Err("short".into());
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::net::{Shutdown, TcpListener, TcpStream};
    use std::sync::atomic::AtomicUsize;

    /// A tiny SOCKS5 proxy (CONNECT only) that counts the bytes it carries: stands in for a phone.
    pub(crate) fn fake_phone(carried: Arc<AtomicU64>) -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for c in l.incoming().flatten() {
                let carried = carried.clone();
                std::thread::spawn(move || {
                    let mut c = c;
                    let mut h = [0u8; 2];
                    if c.read_exact(&mut h).is_err() {
                        return;
                    }
                    let mut m = vec![0u8; h[1] as usize];
                    let _ = c.read_exact(&mut m);
                    let _ = c.write_all(&[5, 0]);
                    let mut head = [0u8; 4];
                    if c.read_exact(&mut head).is_err() {
                        return;
                    }
                    let host: String = match head[3] {
                        1 => {
                            let mut a = [0u8; 4];
                            let _ = c.read_exact(&mut a);
                            format!("{}.{}.{}.{}", a[0], a[1], a[2], a[3])
                        }
                        3 => {
                            let mut l = [0u8; 1];
                            let _ = c.read_exact(&mut l);
                            let mut n = vec![0u8; l[0] as usize];
                            let _ = c.read_exact(&mut n);
                            String::from_utf8_lossy(&n).to_string()
                        }
                        _ => return,
                    };
                    let mut p = [0u8; 2];
                    let _ = c.read_exact(&mut p);
                    let port = u16::from_be_bytes(p);
                    let Ok(r) = TcpStream::connect((host.as_str(), port)) else {
                        let _ = c.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]);
                        return;
                    };
                    let _ = c.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
                    let (mut c2, mut r2) = (c.try_clone().unwrap(), r.try_clone().unwrap());
                    let carried2 = carried.clone();
                    let t = std::thread::spawn(move || {
                        let mut b = [0u8; 16384];
                        while let Ok(n) = r2.read(&mut b) {
                            if n == 0 || c2.write_all(&b[..n]).is_err() {
                                break;
                            }
                            carried2.fetch_add(n as u64, Ordering::SeqCst);
                        }
                        let _ = c2.shutdown(Shutdown::Both);
                    });
                    let (mut c, mut r) = (c, r);
                    let mut b = [0u8; 16384];
                    while let Ok(n) = c.read(&mut b) {
                        if n == 0 || r.write_all(&b[..n]).is_err() {
                            break;
                        }
                    }
                    let _ = r.shutdown(Shutdown::Both);
                    let _ = t.join();
                });
            }
        });
        port
    }

    /// A small HTTP server that answers Range requests (and slows each reply a little).
    fn fake_server(data: Arc<Vec<u8>>, ranges: bool, hits: Arc<AtomicUsize>) -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for c in l.incoming().flatten() {
                let (data, hits) = (data.clone(), hits.clone());
                std::thread::spawn(move || {
                    let mut c = c;
                    let mut req = Vec::new();
                    let mut b = [0u8; 1];
                    while !req.ends_with(b"\r\n\r\n") {
                        if c.read(&mut b).unwrap_or(0) == 0 {
                            return;
                        }
                        req.push(b[0]);
                    }
                    hits.fetch_add(1, Ordering::SeqCst);
                    let text = String::from_utf8_lossy(&req).to_string();
                    let range = text.lines().find_map(|l| {
                        let l = l.to_ascii_lowercase();
                        l.strip_prefix("range: bytes=").map(|v| v.trim().to_string())
                    });
                    let total = data.len();
                    match (range, ranges) {
                        (Some(r), true) => {
                            let (a, b) = r.split_once('-').unwrap();
                            let a: usize = a.parse().unwrap();
                            let b: usize = b.parse().unwrap();
                            let body = &data[a..=b.min(total - 1)];
                            let _ = c.write_all(
                                format!(
                                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {a}-{}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    a + body.len() - 1,
                                    body.len()
                                )
                                .as_bytes(),
                            );
                            for ch in body.chunks(32 * 1024) {
                                if c.write_all(ch).is_err() {
                                    break;
                                }
                                std::thread::sleep(Duration::from_millis(2));
                            }
                        }
                        _ => {
                            let _ = c.write_all(
                                format!("HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n").as_bytes(),
                            );
                            let _ = c.write_all(&data);
                        }
                    }
                });
            }
        });
        port
    }

    fn sample(n: usize) -> Vec<u8> {
        let mut x = 12345u32;
        (0..n)
            .map(|_| {
                x = x.wrapping_mul(1664525).wrapping_add(1013904223);
                (x >> 24) as u8
            })
            .collect()
    }

    fn run_job(url: String, phones: Vec<(String, u16)>) -> Arc<Job> {
        let ports: Vec<u16> = phones.iter().map(|p| p.1).collect();
        let chk = check(&url, &ports);
        assert!(chk.ok, "check failed: {}", chk.message);
        let job = add(&url, &chk);
        start_job(&job, phones);
        job
    }

    fn wait(job: &Arc<Job>) {
        for _ in 0..400 {
            let s = job.state.load(Ordering::SeqCst);
            if s == DONE || s == FAILED || s == CANCELLED {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("download did not finish");
    }

    #[test]
    fn mixed_four_phones_and_local_interface_reconstruct_the_file() {
        use crate::pool::{Backend, Pool};
        let dir = std::env::temp_dir().join(format!("sn-mixed-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Downloads")).unwrap();
        std::env::set_var("USERPROFILE", &dir);
        std::env::set_var("HOME", &dir);
        let mut inputs: Vec<_> = (0..4)
            .map(|i| Backend::new(&format!("p{i}"), "usb", fake_phone(Arc::new(AtomicU64::new(0))), 0, false))
            .collect();
        let nic = Backend::new("win:local", "local", 0, 0, false);
        *nic.adapter.lock().unwrap() = Some(crate::native::Adapter { index: 0, ip: std::net::Ipv4Addr::LOCALHOST });
        inputs.push(nic);
        let p = Pool::new(inputs, false);
        let relay = crate::relay::Relay::start(0, p.clone()).unwrap();
        let routes: Vec<(String, u16)> = p
            .list()
            .iter()
            .map(|b| {
                relay.add_lane(b).unwrap();
                (b.serial.clone(), b.meter.lane.load(Ordering::Relaxed))
            })
            .collect();
        let data = Arc::new(sample(12 * 1024 * 1024 + 77));
        let web = fake_server(data.clone(), true, Arc::new(AtomicUsize::new(0)));
        let url = format!("http://127.0.0.1:{web}/mixed.bin");
        let chk = check(&url, &[routes[0].1]);
        assert!(chk.ok);
        let job = add(&url, &chk);
        start_on(&job, routes.clone(), Some(p.clone()));
        wait(&job);
        assert_eq!(job.state.load(Ordering::SeqCst), DONE, "{}", job.error.lock().unwrap());
        assert!(std::fs::read(job.path.lock().unwrap().clone()).unwrap() == *data);
        for b in p.list() {
            assert!(b.meter.down.load(Ordering::Relaxed) > 500000, "{}", b.serial);
        }
        // The PC adapter has almost no quota left. Its unfinished pieces must
        // move to USB, including when they were already in flight.
        let local = p.get("win:local").unwrap();
        local.meter.used.store(0, Ordering::Relaxed);
        local.meter.configure(&crate::settings::Source { cap_mb: 1, ..Default::default() });
        let url = format!("http://127.0.0.1:{web}/capped.bin");
        let chk = check(&url, &[routes[0].1]);
        let job = add(&url, &chk);
        start_on(&job, routes, Some(p.clone()));
        wait(&job);
        assert!(local.meter.exhausted());
        assert_eq!(p.alive_count(), 4);
        assert_eq!(job.state.load(Ordering::SeqCst), DONE, "{}", job.error.lock().unwrap());
        assert!(std::fs::read(job.path.lock().unwrap().clone()).unwrap() == *data);
    }

    #[test]
    fn one_file_through_three_phones() {
        let dir = std::env::temp_dir().join(format!("sn-dl-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(dir.join("Downloads"));
        std::env::set_var("USERPROFILE", &dir);
        std::env::set_var("HOME", &dir);

        let data = Arc::new(sample(9 * 1024 * 1024 + 123));
        let hits = Arc::new(AtomicUsize::new(0));
        let web = fake_server(data.clone(), true, hits);
        let carried: Vec<Arc<AtomicU64>> = (0..3).map(|_| Arc::new(AtomicU64::new(0))).collect();
        let phones: Vec<(String, u16)> =
            carried.iter().enumerate().map(|(i, c)| (format!("phone{i}"), fake_phone(c.clone()))).collect();

        let job = run_job(format!("http://127.0.0.1:{web}/files/test%20file.bin"), phones);
        wait(&job);
        assert_eq!(job.state.load(Ordering::SeqCst), DONE, "error: {}", job.error.lock().unwrap());
        let path = job.path.lock().unwrap().clone();
        let got = std::fs::read(&path).unwrap();
        assert_eq!(got.len(), data.len());
        assert!(got == *data, "the downloaded file differs from the original");
        assert_eq!(path.file_name().unwrap().to_string_lossy(), "test file.bin");
        // every phone carried a share of the file
        for (i, c) in carried.iter().enumerate() {
            assert!(c.load(Ordering::SeqCst) > 500_000, "phone {i} carried too little");
        }
        for p in job.phones.lock().unwrap().iter() {
            assert!(p.bytes.load(Ordering::SeqCst) > 500_000);
        }
        assert_eq!(job.done.load(Ordering::SeqCst), data.len() as u64);
    }

    #[test]
    fn server_without_range_falls_back_to_one_phone() {
        let dir = std::env::temp_dir().join(format!("sn-dl-test2-{}", std::process::id()));
        let _ = std::fs::create_dir_all(dir.join("Downloads"));
        std::env::set_var("USERPROFILE", &dir);
        let data = Arc::new(sample(3 * 1024 * 1024));
        let web = fake_server(data.clone(), false, Arc::new(AtomicUsize::new(0)));
        let c0 = Arc::new(AtomicU64::new(0));
        let phones = vec![("phone".to_string(), fake_phone(c0))];
        let job = run_job(format!("http://127.0.0.1:{web}/plain.bin"), phones);
        wait(&job);
        assert_eq!(job.state.load(Ordering::SeqCst), DONE, "error: {}", job.error.lock().unwrap());
        let got = std::fs::read(job.path.lock().unwrap().clone()).unwrap();
        assert!(got == *data);
    }

    #[test]
    fn dead_phone_does_not_break_the_download() {
        let dir = std::env::temp_dir().join(format!("sn-dl-test3-{}", std::process::id()));
        let _ = std::fs::create_dir_all(dir.join("Downloads"));
        std::env::set_var("USERPROFILE", &dir);
        let data = Arc::new(sample(6 * 1024 * 1024));
        let web = fake_server(data.clone(), true, Arc::new(AtomicUsize::new(0)));
        let good = Arc::new(AtomicU64::new(0));
        // the first "phone" is a port nobody listens on
        let dead = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let phones = vec![("dead".to_string(), dead), ("good".to_string(), fake_phone(good.clone()))];
        let job = run_job(format!("http://127.0.0.1:{web}/x.bin"), phones);
        wait(&job);
        assert_eq!(job.state.load(Ordering::SeqCst), DONE, "error: {}", job.error.lock().unwrap());
        let got = std::fs::read(job.path.lock().unwrap().clone()).unwrap();
        assert!(got == *data);
    }

    #[test]
    fn unicode_and_windows_file_names() {
        assert_eq!(percent_decode("a%2ب"), "a%2ب");
        assert_eq!(percent_decode("%D8%A7"), "ا");
        assert_eq!(clean_name("CON.txt"), "_CON.txt");
        assert_eq!(clean_name("lpt1"), "_lpt1");
        assert_eq!(clean_name(".."), "download.bin");
        assert_eq!(clean_name("x\u{202e}jpg.exe"), "x_jpg.exe");
    }

    #[test]
    fn range_must_be_the_requested_piece() {
        assert_eq!(range_total("bytes 11-19/20", 11, 19), Some(20));
        assert_eq!(range_total("bytes 0-8/20", 11, 19), None);
        assert_eq!(range_total("bytes 11-19/19", 11, 19), None);
    }

    #[test]
    fn concurrent_names_and_existing_destination() {
        let dir = std::env::temp_dir().join(format!("sn-reserve-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, part, f1) = reserve_path(&dir, "same.bin").unwrap();
        let (b, _, f2) = reserve_path(&dir, "same.bin").unwrap();
        assert_ne!(a, b);
        drop((f1, f2));
        std::fs::write(&a, b"existing").unwrap();
        assert!(publish(&part, &a).is_err());
        assert_eq!(std::fs::read(a).unwrap(), b"existing");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn kinds_of_files() {
        assert_eq!(category_of("song.MP3"), CAT_MUSIC);
        assert_eq!(category_of("film.mkv"), CAT_VIDEO);
        assert_eq!(category_of("photo.jpeg"), CAT_IMAGE);
        assert_eq!(category_of("setup.exe"), CAT_FILE);
        assert_eq!(category_of("noextension"), CAT_OTHER);
        assert_eq!(category_of("data.xyz"), CAT_OTHER);
    }
}
