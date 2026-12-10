//! Multi-phone downloader: one file is cut into pieces and every piece is fetched through a phone.
//! With three phones that each give 10 MB/s the file arrives at about 30 MB/s (if the server allows
//! several connections and answers "Range" requests, which almost every download server does).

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

/// connections per phone
const PER_PHONE: usize = 3;
const MIN_SPLIT: u64 = 2 * 1024 * 1024;

pub struct Phone {
    pub name: String,
    pub port: u16,
    /// bytes this phone has delivered so far
    pub bytes: AtomicU64,
}

pub struct Job {
    pub url: String,
    pub file_name: Mutex<String>,
    pub path: Mutex<PathBuf>,
    pub total: AtomicU64,
    pub done: AtomicU64,
    pub state: AtomicU8,
    pub error: Mutex<String>,
    pub phones: Vec<Phone>,
    pub cancel: AtomicBool,
}

impl Job {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    fn fail(&self, msg: &str) {
        *self.error.lock().unwrap() = msg.to_string();
        self.state.store(FAILED, Ordering::SeqCst);
    }
}

pub fn downloads_dir() -> PathBuf {
    if let Some(h) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        let d = PathBuf::from(h).join("Downloads");
        if d.is_dir() {
            return d;
        }
    }
    crate::settings::data_dir().unwrap_or_else(std::env::temp_dir).join("downloads")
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
    let mut n: String = raw
        .chars()
        .map(|c| if c.is_control() || "\\/:*?\"<>|".contains(c) { '_' } else { c })
        .collect();
    n = n.trim().trim_matches('.').to_string();
    if n.chars().count() > 120 {
        n = n.chars().take(120).collect();
    }
    if n.is_empty() {
        n = "download.bin".to_string();
    }
    n
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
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

fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    if !p.exists() && !dir.join(format!("{name}.part")).exists() {
        return p;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    for k in 1..1000 {
        let q = dir.join(format!("{stem} ({k}){ext}"));
        if !q.exists() && !dir.join(format!("{stem} ({k}){ext}.part")).exists() {
            return q;
        }
    }
    p
}

struct Probe {
    url: String,
    total: u64,
    ranges: bool,
    name: String,
}

/// Ask the server (through a phone) for the size and whether it understands "Range".
fn probe(url: &str, ports: &[u16]) -> Result<Probe, String> {
    let mut last = String::from("به هیچ سروری وصل نشد");
    for &port in ports {
        let Some(a) = agent(port) else { continue };
        match a.get(url).set("Range", "bytes=0-0").call() {
            Ok(resp) => {
                let status = resp.status();
                let final_url = resp.get_url().to_string();
                let disp = resp.header("Content-Disposition").map(|s| s.to_string());
                let name = name_from(&final_url, disp.as_deref());
                if status == 206 {
                    // Content-Range: bytes 0-0/12345
                    let total = resp
                        .header("Content-Range")
                        .and_then(|v| v.rsplit('/').next())
                        .and_then(|t| t.trim().parse::<u64>().ok())
                        .unwrap_or(0);
                    return Ok(Probe { url: final_url, total, ranges: total > 0, name });
                }
                let total = resp.header("Content-Length").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
                return Ok(Probe { url: final_url, total, ranges: false, name });
            }
            Err(ureq::Error::Status(code, _)) => {
                return Err(format!("سرور جواب {code} داد؛ لینک درست و بدون نیاز به ورود باشه"));
            }
            Err(e) => last = format!("اتصال ناموفق بود: {e}"),
        }
    }
    Err(last)
}

pub fn start(url: String, phones: Vec<(String, u16)>) -> Arc<Job> {
    let job = Arc::new(Job {
        url: url.clone(),
        file_name: Mutex::new(String::new()),
        path: Mutex::new(PathBuf::new()),
        total: AtomicU64::new(0),
        done: AtomicU64::new(0),
        state: AtomicU8::new(STARTING),
        error: Mutex::new(String::new()),
        phones: phones
            .into_iter()
            .map(|(name, port)| Phone { name, port, bytes: AtomicU64::new(0) })
            .collect(),
        cancel: AtomicBool::new(false),
    });
    let j = job.clone();
    std::thread::spawn(move || run(j));
    job
}

fn run(job: Arc<Job>) {
    let url = job.url.trim().to_string();
    if !(url.starts_with("http://") || url.starts_with("https://")) || url.len() > 4000 || url.contains(char::is_whitespace) {
        job.fail("لینک باید با http یا https شروع بشه و فاصله نداشته باشه");
        return;
    }
    if job.phones.is_empty() {
        job.fail("گوشی‌ای وصل نیست");
        return;
    }
    let ports: Vec<u16> = job.phones.iter().map(|p| p.port).collect();
    let pr = match probe(&url, &ports) {
        Ok(p) => p,
        Err(e) => {
            job.fail(&e);
            return;
        }
    };
    let dir = downloads_dir();
    let _ = std::fs::create_dir_all(&dir);
    let final_path = unique_path(&dir, &pr.name);
    let part_path = PathBuf::from(format!("{}.part", final_path.display()));
    *job.file_name.lock().unwrap() = final_path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    *job.path.lock().unwrap() = final_path.clone();
    job.total.store(pr.total, Ordering::SeqCst);
    job.state.store(RUNNING, Ordering::SeqCst);

    let file = match std::fs::OpenOptions::new().create(true).write(true).truncate(true).open(&part_path) {
        Ok(f) => f,
        Err(e) => {
            job.fail(&format!("ساخت فایل ناموفق بود: {e}"));
            return;
        }
    };
    let result = if pr.ranges && pr.total >= MIN_SPLIT {
        let _ = file.set_len(pr.total);
        download_split(&job, &pr, file)
    } else {
        download_single(&job, &pr, file)
    };
    match result {
        Ok(()) => {
            if let Err(e) = std::fs::rename(&part_path, &final_path) {
                job.fail(&format!("تغییر نام فایل ناموفق بود: {e}"));
            } else {
                job.state.store(DONE, Ordering::SeqCst);
            }
        }
        Err(e) => {
            let _ = std::fs::remove_file(&part_path);
            if job.cancel.load(Ordering::SeqCst) {
                job.state.store(CANCELLED, Ordering::SeqCst);
            } else {
                job.fail(&e);
            }
        }
    }
}

/// The server can't (or needn't) be split: one stream through the first working phone.
fn download_single(job: &Arc<Job>, pr: &Probe, mut file: std::fs::File) -> Result<(), String> {
    let mut last = String::from("دانلود ناموفق بود");
    for (i, ph) in job.phones.iter().enumerate() {
        let Some(a) = agent(ph.port) else { continue };
        let resp = match a.get(&pr.url).call() {
            Ok(r) => r,
            Err(e) => {
                last = format!("دانلود ناموفق بود: {e}");
                continue;
            }
        };
        if job.total.load(Ordering::SeqCst) == 0 {
            if let Some(n) = resp.header("Content-Length").and_then(|v| v.parse::<u64>().ok()) {
                job.total.store(n, Ordering::SeqCst);
            }
        }
        let mut rd = resp.into_reader();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            if job.cancel.load(Ordering::SeqCst) {
                return Err("لغو شد".into());
            }
            let n = rd.read(&mut buf).map_err(|e| format!("قطع شد: {e}"))?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n]).map_err(|e| format!("نوشتن فایل ناموفق بود: {e}"))?;
            job.done.fetch_add(n as u64, Ordering::SeqCst);
            job.phones[i].bytes.fetch_add(n as u64, Ordering::SeqCst);
        }
        return Ok(());
    }
    Err(last)
}

/// Cut into pieces; every phone keeps `PER_PHONE` connections busy taking the next piece.
fn download_split(job: &Arc<Job>, pr: &Probe, file: std::fs::File) -> Result<(), String> {
    let total = pr.total;
    let n_phones = job.phones.len() as u64;
    let chunk = (total / (n_phones * 6)).clamp(1024 * 1024, 16 * 1024 * 1024);
    let mut queue: VecDeque<(u64, u64, u64, u32)> = VecDeque::new(); // index, from, to (inclusive), attempts
    let mut from = 0u64;
    let mut idx = 0u64;
    while from < total {
        let to = (from + chunk - 1).min(total - 1);
        queue.push_back((idx, from, to, 0));
        from = to + 1;
        idx += 1;
    }
    let queue = Mutex::new(queue);
    let file = Mutex::new(file);
    let fatal: Mutex<Option<String>> = Mutex::new(None);
    let alive_workers = std::sync::atomic::AtomicUsize::new(0);

    std::thread::scope(|sc| {
        for (pi, ph) in job.phones.iter().enumerate() {
            for _ in 0..PER_PHONE {
                alive_workers.fetch_add(1, Ordering::SeqCst);
                let (queue, file, fatal, alive_workers) = (&queue, &file, &fatal, &alive_workers);
                sc.spawn(move || {
                    let Some(a) = agent(ph.port) else {
                        alive_workers.fetch_sub(1, Ordering::SeqCst);
                        return;
                    };
                    let mut my_failures = 0u32;
                    loop {
                        if job.cancel.load(Ordering::SeqCst) || fatal.lock().unwrap().is_some() {
                            break;
                        }
                        let Some((ci, a0, a1, attempts)) = queue.lock().unwrap().pop_front() else { break };
                        match fetch_piece(&a, &pr.url, a0, a1, file, job, pi) {
                            Ok(()) => my_failures = 0,
                            Err(e) => {
                                // the piece goes back in the queue so another phone can take it
                                if attempts + 1 >= 8 {
                                    *fatal.lock().unwrap() = Some(format!("یه تکه از فایل بعد از چند بار تلاش دانلود نشد: {e}"));
                                    break;
                                }
                                queue.lock().unwrap().push_back((ci, a0, a1, attempts + 1));
                                my_failures += 1;
                                if e == "norange" {
                                    *fatal.lock().unwrap() = Some("این سرور دانلود تکه‌تکه رو قبول نمی‌کنه".into());
                                    break;
                                }
                                if my_failures >= 4 {
                                    break; // this connection gives up, the others carry on
                                }
                                std::thread::sleep(Duration::from_millis(700));
                            }
                        }
                    }
                    alive_workers.fetch_sub(1, Ordering::SeqCst);
                });
            }
        }
    });

    if job.cancel.load(Ordering::SeqCst) {
        return Err("لغو شد".into());
    }
    if let Some(e) = fatal.lock().unwrap().clone() {
        return Err(e);
    }
    if job.done.load(Ordering::SeqCst) < total {
        return Err("همه‌ی گوشی‌ها بین راه خطا دادن؛ دوباره امتحان کن".into());
    }
    Ok(())
}

/// Fetch bytes `from..=to` through one phone and write them into the file at the right place.
/// If it fails half way, what it had counted is taken off again (the piece is fetched again).
fn fetch_piece(
    a: &ureq::Agent,
    url: &str,
    from: u64,
    to: u64,
    file: &Mutex<std::fs::File>,
    job: &Arc<Job>,
    phone: usize,
) -> Result<(), String> {
    let mut counted = 0u64;
    let r = fetch_piece_inner(a, url, from, to, file, job, phone, &mut counted);
    if r.is_err() && counted > 0 {
        job.done.fetch_sub(counted, Ordering::SeqCst);
        job.phones[phone].bytes.fetch_sub(counted, Ordering::SeqCst);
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
    phone: usize,
    counted: &mut u64,
) -> Result<(), String> {
    let resp = a
        .get(url)
        .set("Range", &format!("bytes={from}-{to}"))
        .call()
        .map_err(|e| e.to_string())?;
    if resp.status() != 206 {
        return Err("norange".into());
    }
    let mut rd = resp.into_reader();
    let want = to - from + 1;
    let mut got = 0u64;
    let mut buf = vec![0u8; 128 * 1024];
    while got < want {
        if job.cancel.load(Ordering::SeqCst) {
            return Err("cancelled".into());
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
        job.phones[phone].bytes.fetch_add(n as u64, Ordering::SeqCst);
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

        let job = start(format!("http://127.0.0.1:{web}/files/test%20file.bin"), phones);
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
        for p in &job.phones {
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
        let job = start(format!("http://127.0.0.1:{web}/plain.bin"), phones);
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
        let job = start(format!("http://127.0.0.1:{web}/x.bin"), phones);
        wait(&job);
        assert_eq!(job.state.load(Ordering::SeqCst), DONE, "error: {}", job.error.lock().unwrap());
        let got = std::fs::read(job.path.lock().unwrap().clone()).unwrap();
        assert!(got == *data);
    }
}
