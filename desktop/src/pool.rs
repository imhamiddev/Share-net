//! Several phones at once: every phone is one backend, and new connections are spread over them.
//!
//! * `pick` chooses the phone for a new connection: the one with the fewest open connections, or,
//!   when "sticky" is on, always the same phone for the same site (so a login keeps its IP).
//! * a phone that stops answering is marked dead and skipped until it answers again.

use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

pub struct Backend {
    pub serial: String,
    pub name: String,
    /// local port that `adb forward` maps to this phone's SOCKS proxy
    pub socks: u16,
    /// local port mapped to this phone's UDP gateway
    pub gw: u16,
    /// does this phone's UDP gateway answer?
    pub udp: AtomicBool,
    /// connections / UDP associations that are open right now
    pub active: AtomicUsize,
    pub alive: AtomicBool,
    /// the user switched this phone off (it stays plugged in, but gets no new connections)
    pub enabled: AtomicBool,
    /// bytes sent to / received from the internet through this phone since the connection started
    pub up: AtomicU64,
    pub down: AtomicU64,
    /// open connections that can be cut when the user disconnects this phone (id -> socket)
    conns: Mutex<HashMap<u64, TcpStream>>,
    next_conn: AtomicU64,
    /// the sites this phone talks to: host -> (bytes up, bytes down), kept small
    hosts: Mutex<HashMap<String, (u64, u64)>>,
}

impl Backend {
    pub fn new(serial: &str, name: &str, socks: u16, gw: u16, udp: bool) -> Backend {
        Backend {
            serial: serial.to_string(),
            name: name.to_string(),
            socks,
            gw,
            udp: AtomicBool::new(udp),
            active: AtomicUsize::new(0),
            alive: AtomicBool::new(true),
            enabled: AtomicBool::new(true),
            up: AtomicU64::new(0),
            down: AtomicU64::new(0),
            conns: Mutex::new(HashMap::new()),
            next_conn: AtomicU64::new(1),
            hosts: Mutex::new(HashMap::new()),
        }
    }

    /// Can this phone take a new connection right now?
    pub fn usable(&self) -> bool {
        self.alive.load(Ordering::SeqCst) && self.enabled.load(Ordering::SeqCst)
    }

    /// Remember an open connection so "disconnect this phone" can cut it. Returns its id.
    pub fn track(&self, s: &TcpStream) -> u64 {
        let id = self.next_conn.fetch_add(1, Ordering::SeqCst);
        if let Ok(c) = s.try_clone() {
            self.conns.lock().unwrap().insert(id, c);
        }
        id
    }

    pub fn untrack(&self, id: u64) {
        self.conns.lock().unwrap().remove(&id);
    }

    /// Close every connection that goes through this phone (the programs simply reconnect, and the
    /// relay hands them to a phone that is still on).
    pub fn cut_all(&self) {
        let all: Vec<TcpStream> = self.conns.lock().unwrap().drain().map(|(_, s)| s).collect();
        for s in all {
            let _ = s.shutdown(Shutdown::Both);
        }
    }

    pub fn add_host(&self, host: &str, up: u64, down: u64) {
        let mut h = self.hosts.lock().unwrap();
        if !h.contains_key(host) && h.len() >= 200 {
            // keep the table small: drop the quietest site
            if let Some(k) = h.iter().min_by_key(|(_, v)| v.0 + v.1).map(|(k, _)| k.clone()) {
                h.remove(&k);
            }
        }
        let e = h.entry(host.to_string()).or_insert((0, 0));
        e.0 += up;
        e.1 += down;
    }

    /// The busiest sites of this phone, biggest first.
    pub fn top_hosts(&self, n: usize) -> Vec<(String, u64)> {
        let mut v: Vec<(String, u64)> =
            self.hosts.lock().unwrap().iter().map(|(k, v)| (k.clone(), v.0 + v.1)).collect();
        v.sort_by(|a, b| b.1.cmp(&a.1));
        v.truncate(n);
        v
    }
}

pub struct Pool {
    pub backends: Vec<Arc<Backend>>,
    pub sticky: bool,
    rr: AtomicUsize,
}

/// Keeps a phone's "open connections" counter right for as long as it is alive.
pub struct Lease(Arc<Backend>);

impl Lease {
    pub fn backend(&self) -> &Arc<Backend> {
        &self.0
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Pool {
    pub fn new(backends: Vec<Backend>, sticky: bool) -> Arc<Pool> {
        Arc::new(Pool { backends: backends.into_iter().map(Arc::new).collect(), sticky, rr: AtomicUsize::new(0) })
    }

    /// The classic single phone: its proxy and UDP gateway on the usual local ports.
    pub fn single(socks: u16, gw: u16) -> Arc<Pool> {
        Pool::new(vec![Backend::new("", "", socks, gw, true)], false)
    }

    /// Choose a phone. `key` is the destination (used when sticky), `need_udp` limits the choice to
    /// phones with a working UDP gateway, `skip` are phones that already failed for this connection.
    pub fn pick(&self, key: Option<&[u8]>, need_udp: bool, skip: &[usize]) -> Option<Lease> {
        let ok = |i: usize, b: &Arc<Backend>| {
            !skip.contains(&i) && b.usable() && (!need_udp || b.udp.load(Ordering::SeqCst))
        };
        let mut best: Option<usize> = None;
        if self.sticky && key.is_some() {
            // the same site always lands on the same phone (highest hash wins, stable when one leaves)
            let k = key.unwrap_or(&[]);
            let mut best_score = 0u64;
            for (i, b) in self.backends.iter().enumerate() {
                if !ok(i, b) {
                    continue;
                }
                let mut h = DefaultHasher::new();
                k.hash(&mut h);
                i.hash(&mut h);
                let s = h.finish();
                if best.is_none() || s > best_score {
                    best = Some(i);
                    best_score = s;
                }
            }
        } else {
            let n = self.backends.len();
            let start = self.rr.fetch_add(1, Ordering::SeqCst);
            let mut best_load = usize::MAX;
            for off in 0..n {
                let i = (start + off) % n;
                let b = &self.backends[i];
                if !ok(i, b) {
                    continue;
                }
                let load = b.active.load(Ordering::SeqCst);
                if load < best_load {
                    best_load = load;
                    best = Some(i);
                }
            }
        }
        let b = self.backends[best?].clone();
        b.active.fetch_add(1, Ordering::SeqCst);
        Some(Lease(b))
    }

    /// Take phone number `i` (a program that was moved to that phone). If that phone is off or
    /// does not answer, fall back to the normal spread so the program is never left without internet.
    pub fn pick_forced(&self, i: usize, key: Option<&[u8]>, need_udp: bool, skip: &[usize]) -> Option<Lease> {
        if let Some(b) = self.backends.get(i) {
            if b.usable() && !skip.contains(&i) && (!need_udp || b.udp.load(Ordering::SeqCst)) {
                let b = b.clone();
                b.active.fetch_add(1, Ordering::SeqCst);
                return Some(Lease(b));
            }
        }
        self.pick(key, need_udp, skip)
    }

    pub fn index_of(&self, b: &Arc<Backend>) -> Option<usize> {
        self.backends.iter().position(|x| Arc::ptr_eq(x, b))
    }

    pub fn alive_count(&self) -> usize {
        self.backends.iter().filter(|b| b.usable()).count()
    }
}
