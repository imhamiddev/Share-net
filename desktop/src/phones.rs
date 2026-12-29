//! What the "Phones" page shows: for every phone its speed, data used and open connections, and
//! for every program which phone it goes through and how much it uses.
//!
//! The numbers of a phone come from the phone itself (its app counts the bytes it carries, also
//! for downloads); the numbers of a program come from the relay (see `pool::Flow`).

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::pool::{app_key, Pool, UNKNOWN};
use crate::procmap;

/// What a phone says about itself: bytes sent, bytes received, open connections.
#[derive(Clone, Copy, Default)]
pub struct Counters {
    pub up: u64,
    pub down: u64,
    pub active: u32,
}

#[derive(Clone, Default)]
pub struct PhoneRow {
    pub serial: String,
    pub name: String,
    /// 0 = carrying the connection, 1 = switched off, 2 = lost (unplugged / not answering),
    /// 3 = plugged in but not part of the connection
    pub state: u8,
    pub used: u64,
    pub down_rate: f64,
    pub up_rate: f64,
    pub conns: usize,
}

#[derive(Clone, Default)]
pub struct AppRow {
    pub key: String,
    pub name: String,
    pub up: u64,
    pub down: u64,
    pub conns: usize,
    /// bytes per second right now
    pub rate: f64,
    /// names of the phones its connections go through right now
    pub phones: Vec<String>,
    /// serial of the phone the user pinned it to
    pub pinned: Option<String>,
}

#[derive(Default)]
pub struct Snapshot {
    pub rows: Vec<PhoneRow>,
    pub apps: Vec<AppRow>,
}

#[derive(Default)]
pub struct Monitor {
    last: HashMap<String, (Instant, Counters)>,
    total: HashMap<String, u64>,
    smooth: HashMap<String, (f64, f64)>,
    app_last: HashMap<String, (Instant, u64)>,
    app_smooth: HashMap<String, f64>,
}

fn ema(old: f64, new: f64) -> f64 {
    if old == 0.0 {
        new
    } else {
        old * 0.6 + new * 0.4
    }
}

impl Monitor {
    pub fn reset(&mut self) {
        *self = Monitor::default();
    }

    /// One reading of one phone: updates its total, its speed and returns (used, down, up).
    fn phone(&mut self, serial: &str, c: Option<Counters>) -> (u64, f64, f64) {
        let now = Instant::now();
        let Some(c) = c else {
            // not answering: show the total so far, no speed
            self.smooth.insert(serial.to_string(), (0.0, 0.0));
            self.last.remove(serial);
            return (self.total.get(serial).copied().unwrap_or(0), 0.0, 0.0);
        };
        let (mut du, mut dd, mut dt) = (0u64, 0u64, 1.0f64);
        if let Some((t, p)) = self.last.get(serial) {
            dt = now.duration_since(*t).as_secs_f64().max(0.2);
            // a phone whose counters restarted counts from zero again
            du = if c.up >= p.up { c.up - p.up } else { c.up };
            dd = if c.down >= p.down { c.down - p.down } else { c.down };
        }
        self.last.insert(serial.to_string(), (now, c));
        let total = self.total.entry(serial.to_string()).or_insert(0);
        *total = total.saturating_add(du).saturating_add(dd);
        let used = *total;
        let s = self.smooth.entry(serial.to_string()).or_insert((0.0, 0.0));
        s.0 = ema(s.0, dd as f64 / dt);
        s.1 = ema(s.1, du as f64 / dt);
        (used, s.0, s.1)
    }

    /// `pool` is the multi-phone connection (None = one phone on the classic port, given in
    /// `single` as (serial, name, local port)). `stats` reads a phone's counters by local port.
    /// `plugged` are the phones adb sees right now, as (serial, name).
    pub fn sample(
        &mut self,
        pool: Option<&Pool>,
        single: Option<(&str, &str, u16)>,
        plugged: &[(String, String)],
        stats: &dyn Fn(u16) -> Option<Counters>,
    ) -> Snapshot {
        let mut snap = Snapshot::default();
        let mut in_conn: Vec<String> = Vec::new();
        if let Some(p) = pool {
            for b in p.list() {
                let present = plugged.iter().any(|(s, _)| *s == b.serial);
                let c = if b.alive.load(Ordering::SeqCst) && b.enabled.load(Ordering::SeqCst) {
                    stats(b.socks)
                } else {
                    None
                };
                let (used, down, up) = self.phone(&b.serial, c);
                let state = if !b.enabled.load(Ordering::SeqCst) {
                    1
                } else if !present || !b.alive.load(Ordering::SeqCst) {
                    2
                } else {
                    0
                };
                snap.rows.push(PhoneRow {
                    serial: b.serial.clone(),
                    name: b.name.clone(),
                    state,
                    used,
                    down_rate: down,
                    up_rate: up,
                    conns: if state == 0 { b.active.load(Ordering::SeqCst) } else { 0 },
                });
                in_conn.push(b.serial.clone());
            }
        } else if let Some((serial, name, port)) = single {
            let c = stats(port);
            let (used, down, up) = self.phone(serial, c);
            snap.rows.push(PhoneRow {
                serial: serial.to_string(),
                name: name.to_string(),
                state: if c.is_some() { 0 } else { 2 },
                used,
                down_rate: down,
                up_rate: up,
                conns: c.map(|c| c.active as usize).unwrap_or(0),
            });
            in_conn.push(serial.to_string());
        }
        for (serial, name) in plugged {
            if !in_conn.contains(serial) {
                snap.rows.push(PhoneRow { serial: serial.clone(), name: name.clone(), state: 3, ..Default::default() });
            }
        }
        if let Some(p) = pool {
            snap.apps = self.apps(p);
        }
        snap
    }

    fn apps(&mut self, pool: &Pool) -> Vec<AppRow> {
        let names: HashMap<String, String> = pool.list().iter().map(|b| (b.serial.clone(), b.name.clone())).collect();
        let pins = pool.pins();
        // programs with open connections, and the phones those go through
        let mut live: HashMap<String, Vec<String>> = HashMap::new();
        for f in pool.open_flows() {
            let a = f.app.lock().unwrap().clone();
            let a = if a.is_empty() { UNKNOWN.to_string() } else { a };
            let n = names.get(&f.backend.serial).cloned().unwrap_or_default();
            let e = live.entry(app_key(&a)).or_default();
            if !e.contains(&n) {
                e.push(n);
            }
        }
        let mut by_app: HashMap<String, AppRow> = HashMap::new();
        let mut display: HashMap<String, String> = HashMap::new();
        for u in pool.app_usage() {
            let key = app_key(&u.app);
            display.entry(key.clone()).or_insert_with(|| u.app.clone());
            let e = by_app.entry(key.clone()).or_default();
            e.key = key;
            e.name = u.app.clone();
            e.up += u.up;
            e.down += u.down;
            e.conns += u.conns;
        }
        // pinned programs stay listed even without traffic, so they can be released again
        for (k, serial) in &pins {
            let e = by_app.entry(k.clone()).or_default();
            if e.key.is_empty() {
                e.key = k.clone();
                e.name = k.clone();
            }
            e.pinned = Some(serial.clone());
        }
        let now = Instant::now();
        let mut out: Vec<AppRow> = Vec::new();
        for (k, mut a) in by_app {
            a.phones = live.get(&k).cloned().unwrap_or_default();
            let bytes = a.up + a.down;
            let mut rate = 0.0;
            if let Some((t, b)) = self.app_last.get(&k) {
                let dt = now.duration_since(*t).as_secs_f64().max(0.2);
                rate = bytes.saturating_sub(*b) as f64 / dt;
            }
            self.app_last.insert(k.clone(), (now, bytes));
            let s = self.app_smooth.entry(k.clone()).or_insert(0.0);
            *s = ema(*s, rate);
            a.rate = *s;
            if !procmap::is_own_helper(&a.name) {
                out.push(a);
            }
        }
        out.sort_by(|x, y| {
            let xu = x.name == UNKNOWN;
            let yu = y.name == UNKNOWN;
            xu.cmp(&yu)
                .then(y.rate.partial_cmp(&x.rate).unwrap_or(std::cmp::Ordering::Equal))
                .then((y.up + y.down).cmp(&(x.up + x.down)))
                .then(x.name.cmp(&y.name))
        });
        out.truncate(12);
        out
    }
}

/// Fill in the program of every open connection that does not have one yet.
pub fn resolve_flows(pool: &Pool) {
    let open: Vec<_> = pool.open_flows().into_iter().filter(|f| f.app.lock().unwrap().is_empty()).collect();
    if open.is_empty() {
        return;
    }
    for f in open {
        let Some((h, p)) = f.dest.rsplit_once(':') else { continue };
        let Ok(p) = p.parse::<u16>() else { continue };
        if let Some(app) = procmap::lookup(h, p, Duration::from_millis(900)) {
            *f.app.lock().unwrap() = app;
        }
    }
}

/// A short human line under a phone's name ("USB • 3 connections").
pub fn state_text(state: u8) -> &'static str {
    match state {
        0 => "وصل و فعال",
        1 => "خاموش (وصل نیست)",
        2 => "قطع شده یا جواب نمی‌ده",
        3 => "وصله ولی تو این اتصال نیست",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Backend;

    fn pool2() -> std::sync::Arc<Pool> {
        Pool::new(vec![Backend::new("a", "A", 1, 2, true), Backend::new("b", "B", 3, 4, true)], false)
    }

    #[test]
    fn totals_survive_a_counter_restart() {
        let mut m = Monitor::default();
        let (u1, _, _) = m.phone("a", Some(Counters { up: 100, down: 900, active: 0 }));
        assert_eq!(u1, 0); // the first reading only sets the baseline
        let (u2, _, _) = m.phone("a", Some(Counters { up: 150, down: 1500, active: 0 }));
        assert_eq!(u2, 650);
        // the phone app restarted: counters begin again at a small number
        let (u3, _, _) = m.phone("a", Some(Counters { up: 10, down: 20, active: 0 }));
        assert_eq!(u3, 680);
    }

    #[test]
    fn rows_show_off_and_lost_phones() {
        let p = pool2();
        p.get("b").unwrap().enabled.store(false, Ordering::SeqCst);
        let mut m = Monitor::default();
        let plugged = vec![("a".to_string(), "A".to_string()), ("c".to_string(), "C".to_string())];
        let s = m.sample(Some(&p), None, &plugged, &|_| Some(Counters::default()));
        let st: Vec<(String, u8)> = s.rows.iter().map(|r| (r.serial.clone(), r.state)).collect();
        assert_eq!(st, vec![("a".into(), 0), ("b".into(), 1), ("c".into(), 3)]);
        // a phone that is unplugged is "lost"
        let s2 = m.sample(Some(&p), None, &[], &|_| None);
        assert_eq!(s2.rows[0].state, 2);
    }

    #[test]
    fn programs_are_listed_with_their_pin() {
        let p = pool2();
        let b = p.get("a").unwrap();
        let g = p.begin(&b, "1.2.3.4:443".into(), "chrome".into());
        g.flow.down.fetch_add(1000, Ordering::SeqCst);
        p.move_app("Telegram", "b");
        let mut m = Monitor::default();
        let s = m.sample(Some(&p), None, &[], &|_| None);
        let chrome = s.apps.iter().find(|a| a.key == "chrome").unwrap();
        assert_eq!(chrome.down, 1000);
        assert_eq!(chrome.phones, vec!["A".to_string()]);
        let tg = s.apps.iter().find(|a| a.key == "telegram").unwrap();
        assert_eq!(tg.pinned.as_deref(), Some("b"));
    }

    #[test]
    fn single_phone_has_one_row() {
        let mut m = Monitor::default();
        let s = m.sample(None, Some(("x", "Pixel", 1080)), &[], &|_| Some(Counters { up: 1, down: 2, active: 5 }));
        assert_eq!(s.rows.len(), 1);
        assert_eq!(s.rows[0].conns, 5);
        assert!(s.apps.is_empty());
    }
}
