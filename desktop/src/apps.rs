//! Which program uses which phone, and moving a program to another phone.
//!
//! sing-box (the split engine) has a small local control API. It lists every open connection with
//! the program that opened it, its byte counters and the outbound it left through. From that we
//! build the per-program list. Moving a program to a phone means: write it into that phone's pin
//! file (sing-box reloads the file by itself) and close the program's open connections, so they come
//! back through the new phone.

use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

/// Where a program's traffic leaves.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Target {
    /// pinned to phone number i
    Phone(usize),
    /// spread over all phones
    Auto,
    /// not through the phones at all
    Direct,
}

#[derive(Clone, Debug)]
pub struct Conn {
    pub id: String,
    /// full path of the program (empty when sing-box could not tell)
    pub process: String,
    pub up: u64,
    pub down: u64,
    pub target: Target,
}

#[derive(Clone)]
pub struct Api {
    pub port: u16,
    pub secret: String,
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout(Duration::from_millis(2500)).build()
}

impl Api {
    fn get(&self, path: &str) -> Option<Value> {
        let url = format!("http://127.0.0.1:{}{}", self.port, path);
        let r = agent().get(&url).set("Authorization", &format!("Bearer {}", self.secret)).call().ok()?;
        serde_json::from_reader(r.into_reader()).ok()
    }

    /// Every open connection that goes through sing-box right now.
    pub fn connections(&self) -> Option<Vec<Conn>> {
        let v = self.get("/connections")?;
        Some(parse_connections(&v))
    }

    /// Close one connection (the program opens a new one, which follows the current rules).
    pub fn close(&self, id: &str) {
        let url = format!("http://127.0.0.1:{}/connections/{}", self.port, id);
        let _ = agent().delete(&url).set("Authorization", &format!("Bearer {}", self.secret)).call();
    }
}

fn target_of(chains: &[String]) -> Target {
    for c in chains {
        if let Some(n) = c.strip_prefix("phone-") {
            if let Ok(i) = n.parse::<usize>() {
                return Target::Phone(i);
            }
        }
    }
    if chains.iter().any(|c| c == "direct") {
        Target::Direct
    } else {
        Target::Auto
    }
}

pub fn parse_connections(v: &Value) -> Vec<Conn> {
    let mut out = Vec::new();
    let Some(list) = v.get("connections").and_then(|c| c.as_array()) else { return out };
    for c in list {
        let id = c.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string();
        if id.is_empty() {
            continue;
        }
        let process = c
            .get("metadata")
            .and_then(|m| m.get("processPath"))
            .and_then(|p| p.as_str())
            .unwrap_or("")
            .to_string();
        let chains: Vec<String> = c
            .get("chains")
            .and_then(|x| x.as_array())
            .map(|a| a.iter().filter_map(|s| s.as_str().map(|s| s.to_string())).collect())
            .unwrap_or_default();
        out.push(Conn {
            id,
            process,
            up: c.get("upload").and_then(|x| x.as_u64()).unwrap_or(0),
            down: c.get("download").and_then(|x| x.as_u64()).unwrap_or(0),
            target: target_of(&chains),
        });
    }
    out
}

/// Program name shown in the UI.
pub fn short_name(path: &str) -> String {
    if path.is_empty() {
        return "برنامه‌ی ناشناس".to_string();
    }
    let n = Path::new(path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| path.to_string());
    match n.strip_suffix(".exe").or_else(|| n.strip_suffix(".EXE")) {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => n,
    }
}

pub fn same_path(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

#[derive(Clone, Debug)]
pub struct AppRow {
    pub path: String,
    pub name: String,
    pub target: Target,
    /// bytes this program moved through the phones since the connection started
    pub total: u64,
    /// bytes per second right now (smoothed)
    pub rate: f64,
    pub conns: usize,
}

struct Acc {
    total: u64,
    rate: f64,
    last_seen: Instant,
    target: Target,
    conns: usize,
}

/// Turns the raw connection lists (one per second) into per-program totals and speeds.
#[derive(Default)]
pub struct Tracker {
    seen: HashMap<String, (u64, u64)>,
    apps: HashMap<String, Acc>,
    last: Option<Instant>,
}

impl Tracker {
    pub fn update(&mut self, conns: &[Conn]) -> Vec<AppRow> {
        let now = Instant::now();
        let dt = self.last.map(|t| now.duration_since(t).as_secs_f64()).unwrap_or(1.0).max(0.2);
        self.last = Some(now);

        let mut delta: HashMap<String, u64> = HashMap::new();
        let mut count: HashMap<String, usize> = HashMap::new();
        let mut target: HashMap<String, Target> = HashMap::new();
        let mut live: HashMap<String, (u64, u64)> = HashMap::new();
        for c in conns {
            if c.target == Target::Direct {
                continue;
            }
            let key = c.process.to_lowercase();
            let (pu, pd) = self.seen.get(&c.id).copied().unwrap_or((0, 0));
            let d = (c.up.saturating_sub(pu)) + (c.down.saturating_sub(pd));
            *delta.entry(key.clone()).or_insert(0) += d;
            *count.entry(key.clone()).or_insert(0) += 1;
            target.insert(key.clone(), c.target);
            live.insert(c.id.clone(), (c.up, c.down));
            self.apps.entry(key).or_insert(Acc { total: 0, rate: 0.0, last_seen: now, target: c.target, conns: 0 });
        }
        self.seen = live;

        for (k, a) in self.apps.iter_mut() {
            let d = delta.get(k).copied().unwrap_or(0);
            a.total += d;
            let inst = d as f64 / dt;
            a.rate = if a.rate == 0.0 { inst } else { a.rate * 0.6 + inst * 0.4 };
            a.conns = count.get(k).copied().unwrap_or(0);
            if a.conns > 0 {
                a.last_seen = now;
                if let Some(t) = target.get(k) {
                    a.target = *t;
                }
            } else {
                a.rate = 0.0;
            }
        }
        // programs that have been quiet for a while leave the list
        self.apps.retain(|_, a| now.duration_since(a.last_seen) < Duration::from_secs(45));

        // the real path of a program (not the lower-cased key)
        let mut names: HashMap<String, String> = HashMap::new();
        for c in conns {
            names.entry(c.process.to_lowercase()).or_insert_with(|| c.process.clone());
        }
        let mut rows: Vec<AppRow> = self
            .apps
            .iter()
            .map(|(k, a)| {
                let path = names.get(k).cloned().unwrap_or_else(|| k.clone());
                AppRow { name: short_name(&path), path, target: a.target, total: a.total, rate: a.rate, conns: a.conns }
            })
            .collect();
        rows.sort_by(|a, b| b.total.cmp(&a.total).then(a.name.cmp(&b.name)));
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_connection_list() {
        let v: Value = serde_json::from_str(
            r#"{"connections":[
              {"id":"a","metadata":{"processPath":"C:\\Apps\\chrome.exe"},"upload":10,"download":90,"chains":["phone-1"]},
              {"id":"b","metadata":{"processPath":"C:\\Apps\\game.exe"},"upload":1,"download":2,"chains":["phone"]},
              {"id":"c","metadata":{},"upload":0,"download":0,"chains":["direct"]}
            ]}"#,
        )
        .unwrap();
        let c = parse_connections(&v);
        assert_eq!(c.len(), 3);
        assert_eq!(c[0].target, Target::Phone(1));
        assert_eq!(c[1].target, Target::Auto);
        assert_eq!(c[2].target, Target::Direct);
        assert_eq!(short_name(&c[0].process), "chrome");
    }

    #[test]
    fn totals_only_count_new_bytes() {
        let mk = |up, down| Conn { id: "x".into(), process: "C:\\a\\app.exe".into(), up, down, target: Target::Auto };
        let mut t = Tracker::default();
        let r = t.update(&[mk(10, 90)]);
        assert_eq!(r[0].total, 100);
        let r = t.update(&[mk(20, 180)]);
        assert_eq!(r[0].total, 200);
        // the connection ends and a new one starts from zero: nothing is counted twice
        let r = t.update(&[Conn { id: "y".into(), ..mk(5, 5) }]);
        assert_eq!(r[0].total, 210);
    }
}
