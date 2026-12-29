//! Source selection for USB proxies and Windows adapters.
//! A lease keeps an established connection on one route. Weighted scheduling,
//! per-site affinity and app pins apply only when opening new connections.

use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};

pub struct Backend {
    pub meter: crate::links::Meter,
    pub adapter: Mutex<Option<crate::native::Adapter>>,
    pub serial: String,
    pub name: String,
    /// Unique per-session slot. For USB it also identifies the forwarded port.
    pub socks: u16,
    /// local port mapped to this phone's UDP gateway
    pub gw: u16,
    /// does this phone's UDP gateway answer?
    pub udp: AtomicBool,
    /// connections / UDP associations that are open right now
    pub active: AtomicUsize,
    pub alive: AtomicBool,
    pub detached: AtomicBool,
    /// the user switched this phone off: it stays plugged in but gets no new connections
    pub enabled: AtomicBool,
}

impl Backend {
    pub fn new(serial: &str, name: &str, socks: u16, gw: u16, udp: bool) -> Backend {
        Backend {
            meter: crate::links::Meter::new(),
            adapter: Mutex::new(None),
            serial: serial.to_string(),
            name: name.to_string(),
            socks,
            gw,
            udp: AtomicBool::new(udp),
            active: AtomicUsize::new(0),
            alive: AtomicBool::new(true),
            detached: AtomicBool::new(false),
            enabled: AtomicBool::new(true),
        }
    }

    /// Can this phone take a new connection right now?
    pub fn usable(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
            && self.enabled.load(Ordering::SeqCst)
            && !self.meter.exhausted()
            && self.meter.failures.load(Ordering::Relaxed) < 3
    }
}

/// One open connection through a phone.
pub struct Flow {
    pub id: u64,
    pub backend: Arc<Backend>,
    /// "1.2.3.4:443" or "example.com:443"
    pub dest: String,
    /// the program that opened it ("" until it is known)
    pub app: Mutex<String>,
    /// bytes sent PC -> phone and received phone -> PC
    pub up: AtomicU64,
    pub down: AtomicU64,
    socks: Mutex<Vec<TcpStream>>,
}

impl Flow {
    /// Remember the two sockets of the connection so it can be cut on demand.
    pub fn hold(&self, a: &TcpStream, b: &TcpStream) {
        let mut g = self.socks.lock().unwrap();
        if let Ok(x) = a.try_clone() {
            g.push(x);
        }
        if let Ok(x) = b.try_clone() {
            g.push(x);
        }
    }

    /// Cut the connection (the program usually opens a new one, which then goes to another phone).
    pub fn kill(&self) {
        for s in self.socks.lock().unwrap().iter() {
            let _ = s.shutdown(Shutdown::Both);
        }
    }
}

/// Bytes and connections a program used on one phone.
#[derive(Clone, Default)]
pub struct AppUse {
    pub serial: String,
    pub app: String,
    pub up: u64,
    pub down: u64,
    pub conns: usize,
}

#[derive(Default, Clone)]
struct Total {
    up: u64,
    down: u64,
}

pub struct Pool {
    list: RwLock<Vec<Arc<Backend>>>,
    pub sticky: AtomicBool,
    rotation: Mutex<crate::links::Rotation>,
    pub profile: std::sync::atomic::AtomicU8,
    /// program (lowercase, no ".exe") -> serial of the phone it must use
    pins: RwLock<HashMap<String, String>>,
    flows: Mutex<Vec<Arc<Flow>>>,
    next_flow: AtomicU64,
    /// finished connections, added up per (serial, program)
    done: Mutex<HashMap<(String, String), Total>>,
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

/// Registered while a connection is open; unregisters itself (and files its bytes) when dropped.
pub struct FlowGuard<'a> {
    pool: &'a Pool,
    pub flow: Arc<Flow>,
}

impl Drop for FlowGuard<'_> {
    fn drop(&mut self) {
        self.pool.finish(&self.flow);
    }
}

/// Programs are compared in lowercase and without ".exe".
pub fn app_key(name: &str) -> String {
    let n = name.trim().to_lowercase();
    n.strip_suffix(".exe").unwrap_or(&n).to_string()
}

impl Pool {
    pub fn new(backends: Vec<Backend>, sticky: bool) -> Arc<Pool> {
        Arc::new(Pool {
            list: RwLock::new(backends.into_iter().map(Arc::new).collect()),
            sticky: AtomicBool::new(sticky),
            rotation: Default::default(),
            profile: Default::default(),
            pins: RwLock::new(HashMap::new()),
            flows: Mutex::new(Vec::new()),
            next_flow: AtomicU64::new(1),
            done: Mutex::new(HashMap::new()),
        })
    }

    /// Every phone of the pool (also the ones switched off), in a fixed order.
    pub fn list(&self) -> Vec<Arc<Backend>> {
        self.list.read().unwrap().clone()
    }

    pub fn len(&self) -> usize {
        self.list.read().unwrap().len()
    }

    pub fn get(&self, serial: &str) -> Option<Arc<Backend>> {
        self.list.read().unwrap().iter().find(|b| b.serial == serial).cloned()
    }

    /// Add a phone while the connection is up. Phones are never removed, so indexes stay stable.
    pub fn add(&self, b: Backend) -> Arc<Backend> {
        let b = Arc::new(b);
        self.list.write().unwrap().push(b.clone());
        b
    }

    /// Choose a phone. `key` is the destination (used when sticky), `need_udp` limits the choice to
    /// phones with a working UDP gateway, `skip` are phones that already failed for this connection.
    pub fn pick(&self, key: Option<&[u8]>, need_udp: bool, skip: &[usize]) -> Option<Lease> {
        let list = self.list();
        let ok =
            |i: usize, b: &Arc<Backend>| !skip.contains(&i) && b.usable() && (!need_udp || b.udp.load(Ordering::SeqCst));
        let profile = self.profile.load(Ordering::Relaxed);
        let weights: Vec<f64> =
            list.iter().enumerate().map(|(i, b)| if ok(i, b) { b.meter.score(profile) } else { 0.0 }).collect();
        let best = if let Some(k) = key.filter(|_| self.sticky.load(Ordering::Relaxed) || profile == 2) {
            // Weighted rendezvous hashing keeps a site's IP stable.
            let mut best = None;
            let mut cost = f64::INFINITY;
            for (i, b) in list.iter().enumerate() {
                if weights[i] == 0.0 {
                    continue;
                }
                let mut hash = DefaultHasher::new();
                k.hash(&mut hash);
                b.serial.hash(&mut hash);
                let x = (hash.finish() as f64 + 1.0) / (u64::MAX as f64 + 1.0);
                let value = -x.ln() / b.meter.weight.load(Ordering::Relaxed) as f64;
                if value < cost {
                    cost = value;
                    best = Some(i);
                }
            }
            best
        } else if profile == 4 {
            weights.iter().enumerate().filter(|(_, w)| **w > 0.0).max_by(|a, b| a.1.total_cmp(b.1)).map(|(i, _)| i)
        } else {
            self.rotation.lock().unwrap().next(&weights)
        };
        let b = list[best?].clone();
        b.active.fetch_add(1, Ordering::SeqCst);
        Some(Lease(b))
    }

    /// Like `pick`, but the phone is the one the user pinned the program to, when it can be used.
    pub fn pick_pinned(&self, serial: &str, need_udp: bool, skip: &[usize]) -> Option<Lease> {
        let list = self.list();
        let i = list.iter().position(|b| b.serial == serial)?;
        let b = &list[i];
        if skip.contains(&i) || !b.usable() || (need_udp && !b.udp.load(Ordering::SeqCst)) {
            return None;
        }
        b.active.fetch_add(1, Ordering::SeqCst);
        Some(Lease(b.clone()))
    }

    pub fn index_of(&self, b: &Arc<Backend>) -> Option<usize> {
        self.list.read().unwrap().iter().position(|x| Arc::ptr_eq(x, b))
    }

    /// Phones that are plugged in, answering and switched on.
    pub fn alive_count(&self) -> usize {
        self.list.read().unwrap().iter().filter(|b| b.usable()).count()
    }

    // ---- programs pinned to a phone

    pub fn pin_of(&self, app: &str) -> Option<String> {
        self.pins.read().unwrap().get(&app_key(app)).cloned()
    }

    pub fn has_pins(&self) -> bool {
        !self.pins.read().unwrap().is_empty()
    }

    pub fn pins(&self) -> HashMap<String, String> {
        self.pins.read().unwrap().clone()
    }

    /// Send a program to `serial` from now on, and cut its open connections on the other phones
    /// so they come back through the chosen phone.
    pub fn move_app(&self, app: &str, serial: &str) {
        let key = app_key(app);
        self.pins.write().unwrap().insert(key.clone(), serial.to_string());
        let flows = self.flows.lock().unwrap().clone();
        for f in flows {
            if app_key(&f.app.lock().unwrap()) == key && f.backend.serial != serial {
                f.kill();
            }
        }
    }

    /// Let the program use any phone again.
    pub fn unpin_app(&self, app: &str) {
        self.pins.write().unwrap().remove(&app_key(app));
    }

    /// Forget every pin that points at this phone (it was switched off or unplugged).
    pub fn drop_pins_to(&self, serial: &str) {
        self.pins.write().unwrap().retain(|_, v| v != serial);
    }

    // ---- connections

    pub fn begin(&self, backend: &Arc<Backend>, dest: String, app: String) -> FlowGuard<'_> {
        let flow = Arc::new(Flow {
            id: self.next_flow.fetch_add(1, Ordering::SeqCst),
            backend: backend.clone(),
            dest,
            app: Mutex::new(app),
            up: AtomicU64::new(0),
            down: AtomicU64::new(0),
            socks: Mutex::new(Vec::new()),
        });
        self.flows.lock().unwrap().push(flow.clone());
        FlowGuard { pool: self, flow }
    }

    fn finish(&self, f: &Arc<Flow>) {
        self.flows.lock().unwrap().retain(|x| x.id != f.id);
        let app = f.app.lock().unwrap().clone();
        let app = if app.is_empty() { UNKNOWN.to_string() } else { app };
        let mut d = self.done.lock().unwrap();
        let t = d.entry((f.backend.serial.clone(), app)).or_default();
        t.up += f.up.load(Ordering::SeqCst);
        t.down += f.down.load(Ordering::SeqCst);
    }

    /// Open connections, for the program resolver.
    pub fn open_flows(&self) -> Vec<Arc<Flow>> {
        self.flows.lock().unwrap().clone()
    }

    /// Per phone and program: everything carried since the connection started (finished and open).
    pub fn app_usage(&self) -> Vec<AppUse> {
        let mut map: HashMap<(String, String), AppUse> = HashMap::new();
        for ((serial, app), t) in self.done.lock().unwrap().iter() {
            let e = map.entry((serial.clone(), app.clone())).or_default();
            e.serial = serial.clone();
            e.app = app.clone();
            e.up += t.up;
            e.down += t.down;
        }
        for f in self.flows.lock().unwrap().iter() {
            let app = f.app.lock().unwrap().clone();
            let app = if app.is_empty() { UNKNOWN.to_string() } else { app };
            let e = map.entry((f.backend.serial.clone(), app.clone())).or_default();
            e.serial = f.backend.serial.clone();
            e.app = app;
            e.up += f.up.load(Ordering::SeqCst);
            e.down += f.down.load(Ordering::SeqCst);
            e.conns += 1;
        }
        map.into_values().collect()
    }

    /// Cut every open connection of a phone (it was switched off).
    pub fn kill_flows_of(&self, serial: &str) {
        let flows = self.flows.lock().unwrap().clone();
        for f in flows {
            if f.backend.serial == serial {
                f.kill();
            }
        }
    }
}

/// Shown for connections whose program could not be found.
pub const UNKNOWN: &str = "نامشخص";

#[cfg(test)]
mod tests {
    use super::*;

    fn pool3() -> Arc<Pool> {
        Pool::new(
            vec![
                Backend::new("a", "A", 1, 2, true),
                Backend::new("b", "B", 3, 4, true),
                Backend::new("c", "C", 5, 6, true),
            ],
            false,
        )
    }

    #[test]
    fn switched_off_phone_gets_nothing() {
        let p = pool3();
        p.get("b").unwrap().enabled.store(false, Ordering::SeqCst);
        let mut leases = Vec::new();
        for _ in 0..20 {
            leases.push(p.pick(None, false, &[]).unwrap());
        }
        assert_eq!(p.get("b").unwrap().active.load(Ordering::SeqCst), 0);
        assert_eq!(p.alive_count(), 2);
    }

    #[test]
    fn pinned_phone_is_chosen_when_usable() {
        let p = pool3();
        p.pins.write().unwrap().insert("chrome".into(), "c".into());
        assert_eq!(p.pin_of("Chrome.exe").as_deref(), Some("c"));
        let l = p.pick_pinned("c", false, &[]).unwrap();
        assert_eq!(l.backend().serial, "c");
        p.get("c").unwrap().enabled.store(false, Ordering::SeqCst);
        assert!(p.pick_pinned("c", false, &[]).is_none());
    }

    #[test]
    fn phone_can_be_added_later() {
        let p = pool3();
        p.add(Backend::new("d", "D", 7, 8, false));
        assert_eq!(p.len(), 4);
        assert!(p.get("d").is_some());
    }

    #[test]
    fn app_usage_adds_open_and_finished_connections() {
        let p = pool3();
        let b = p.get("a").unwrap();
        {
            let g = p.begin(&b, "1.1.1.1:443".into(), "chrome".into());
            g.flow.up.fetch_add(10, Ordering::SeqCst);
            g.flow.down.fetch_add(100, Ordering::SeqCst);
        }
        let g2 = p.begin(&b, "1.1.1.1:80".into(), "chrome".into());
        g2.flow.down.fetch_add(5, Ordering::SeqCst);
        let u = p.app_usage();
        let c = u.iter().find(|x| x.app == "chrome").unwrap();
        assert_eq!((c.up, c.down, c.conns), (10, 105, 1));
    }

    #[test]
    fn move_app_pins_and_unpin_clears() {
        let p = pool3();
        p.move_app("Telegram.exe", "b");
        assert_eq!(p.pin_of("telegram").as_deref(), Some("b"));
        p.drop_pins_to("b");
        assert!(p.pin_of("telegram").is_none());
    }
}
