//! Which program opened a connection? Windows lists every TCP connection with the id of the
//! process that owns it (`netstat -ano`), and the names of the processes come from `tasklist`.
//! The relay knows the destination of each connection it carries, so matching that destination
//! against the table tells which program is using which phone. This is a best-effort guess: a
//! connection that is too new or too short may stay "unknown".

use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Cache {
    at: Option<Instant>,
    /// (remote ip, remote port) -> process id
    conns: HashMap<(String, u16), u32>,
    names: HashMap<u32, String>,
    names_at: Option<Instant>,
}

static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(|| Mutex::new(Cache::default()));

fn run(cmd: &str, args: &[&str]) -> Option<String> {
    let mut c = Command::new(cmd);
    c.args(args).stdin(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = c.output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).to_string())
}

/// Read the connection table out of `netstat -ano -p TCP` output.
pub fn parse_netstat(text: &str) -> HashMap<(String, u16), u32> {
    let mut m = HashMap::new();
    for line in text.lines() {
        let t: Vec<&str> = line.split_whitespace().collect();
        if t.len() < 5 || !t[0].eq_ignore_ascii_case("tcp") {
            continue;
        }
        let state = t[3].to_ascii_uppercase();
        if state != "ESTABLISHED" && state != "SYN_SENT" {
            continue;
        }
        let Some((host, port)) = t[2].rsplit_once(':') else { continue };
        let (Ok(port), Ok(pid)) = (port.parse::<u16>(), t[4].parse::<u32>()) else { continue };
        if pid <= 4 {
            continue; // System / Idle
        }
        m.entry((host.trim_matches(['[', ']']).to_string(), port)).or_insert(pid);
    }
    m
}

/// Read pid -> name out of `tasklist /FO CSV /NH` output.
pub fn parse_tasklist(text: &str) -> HashMap<u32, String> {
    let mut m = HashMap::new();
    for line in text.lines() {
        let f: Vec<&str> = line.split("\",\"").collect();
        if f.len() < 2 {
            continue;
        }
        let name = f[0].trim_matches('"');
        let Ok(pid) = f[1].trim_matches('"').parse::<u32>() else { continue };
        let n = name.strip_suffix(".exe").or_else(|| name.strip_suffix(".EXE")).unwrap_or(name);
        m.insert(pid, n.to_string());
    }
    m
}

/// Refresh the table when it is older than `max_age`.
fn refresh(max_age: Duration) {
    let mut g = CACHE.lock().unwrap();
    if g.at.map(|t| t.elapsed() < max_age).unwrap_or(false) {
        return;
    }
    if let Some(t) = run("netstat", &["-ano", "-p", "TCP"]) {
        g.conns = parse_netstat(&t);
    }
    g.at = Some(Instant::now());
}

fn name_of(pid: u32) -> Option<String> {
    let mut g = CACHE.lock().unwrap();
    if let Some(n) = g.names.get(&pid) {
        return Some(n.clone());
    }
    // an unknown process: read the list again (at most every two seconds)
    if g.names_at.map(|t| t.elapsed() > Duration::from_secs(2)).unwrap_or(true) {
        if let Some(t) = run("tasklist", &["/FO", "CSV", "/NH"]) {
            g.names = parse_tasklist(&t);
        }
        g.names_at = Some(Instant::now());
    }
    g.names.get(&pid).cloned()
}

/// The program that has a connection to `host:port` right now. `max_age` says how old the
/// connection table may be (a younger one is used as it is; an older one is read again).
pub fn lookup(host: &str, port: u16, max_age: Duration) -> Option<String> {
    refresh(max_age);
    let pid = CACHE.lock().unwrap().conns.get(&(host.to_string(), port)).copied()?;
    name_of(pid)
}

/// Programs that are not worth listing: the tunnel's own helpers.
pub fn is_own_helper(name: &str) -> bool {
    let n = name.to_lowercase();
    matches!(n.as_str(), "sing-box" | "tun2proxy-bin" | "sharenet" | "adb")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn netstat_lines_are_read() {
        let t = "\nActive Connections\n\n  Proto  Local Address          Foreign Address        State           PID\n  TCP    172.19.0.1:50111       142.250.1.1:443        ESTABLISHED     4242\n  TCP    172.19.0.1:50112       93.184.216.34:80       SYN_SENT        777\n  TCP    0.0.0.0:135            0.0.0.0:0              LISTENING       900\n  TCP    [::1]:5000             [::1]:6000             ESTABLISHED     55\n";
        let m = parse_netstat(t);
        assert_eq!(m.get(&("142.250.1.1".to_string(), 443)), Some(&4242));
        assert_eq!(m.get(&("93.184.216.34".to_string(), 80)), Some(&777));
        assert_eq!(m.get(&("::1".to_string(), 6000)), Some(&55));
        assert!(!m.contains_key(&("0.0.0.0".to_string(), 0)));
    }

    #[test]
    fn tasklist_lines_are_read() {
        let t = "\"chrome.exe\",\"4242\",\"Console\",\"1\",\"250,000 K\"\n\"Telegram.exe\",\"777\",\"Console\",\"1\",\"90,000 K\"\n";
        let m = parse_tasklist(t);
        assert_eq!(m.get(&4242).map(|s| s.as_str()), Some("chrome"));
        assert_eq!(m.get(&777).map(|s| s.as_str()), Some("Telegram"));
    }
}
