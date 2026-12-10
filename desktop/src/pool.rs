//! Several phones at once: every phone is one backend, and new connections are spread over them.
//!
//! * `pick` chooses the phone for a new connection: the one with the fewest open connections, or,
//!   when "sticky" is on, always the same phone for the same site (so a login keeps its IP).
//! * a phone that stops answering is marked dead and skipped until it answers again.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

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
        }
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
            !skip.contains(&i) && b.alive.load(Ordering::SeqCst) && (!need_udp || b.udp.load(Ordering::SeqCst))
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

    pub fn index_of(&self, b: &Arc<Backend>) -> Option<usize> {
        self.backends.iter().position(|x| Arc::ptr_eq(x, b))
    }

    pub fn alive_count(&self) -> usize {
        self.backends.iter().filter(|b| b.alive.load(Ordering::SeqCst)).count()
    }
}
