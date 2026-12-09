//! Usage statistics: per day, how much was used and how long the phone connection was up.
//! Kept locally in %APPDATA%\ShareNet\stats.json (nothing is ever sent anywhere).

use serde::{Deserialize, Serialize};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// how many days of history are kept
const KEEP_DAYS: i64 = 400;

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
struct Day {
    day: i64,
    up: u64,
    down: u64,
    secs: u64,
    sessions: u32,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Store {
    days: Vec<Day>,
}

struct State {
    store: Store,
    dirty: bool,
    last_save: Option<Instant>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static OFFSET: OnceLock<i64> = OnceLock::new();

/// One bar of the weekly chart.
pub struct Bar {
    pub label: &'static str,
    pub bytes: u64,
    /// 0.0 ..= 1.0 relative to the biggest day of the week
    pub frac: f32,
    pub today: bool,
}

pub struct Snapshot {
    pub bars: Vec<Bar>,
    pub today_bytes: u64,
    pub today_secs: u64,
    pub week_bytes: u64,
    pub week_secs: u64,
    pub all_bytes: u64,
    pub all_secs: u64,
    pub sessions: u64,
}

/// Seconds between UTC and this PC's local time (so "today" changes at local midnight).
fn local_offset() -> i64 {
    *OFFSET.get_or_init(|| {
        #[cfg(windows)]
        {
            let mut c = std::process::Command::new("powershell");
            crate::hide(&mut c);
            c.args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "[int][TimeZoneInfo]::Local.GetUtcOffset([DateTime]::UtcNow).TotalSeconds",
            ])
            .stdin(std::process::Stdio::null());
            if let Ok(o) = c.output() {
                if let Ok(v) = String::from_utf8_lossy(&o.stdout).trim().parse::<i64>() {
                    if v.abs() <= 15 * 3600 {
                        return v;
                    }
                }
            }
        }
        0
    })
}

fn today() -> i64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    (now + local_offset()).div_euclid(86_400)
}

fn file() -> Option<std::path::PathBuf> {
    Some(crate::settings::data_dir()?.join("stats.json"))
}

fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut g = STATE.lock().unwrap();
    if g.is_none() {
        let store: Store = file()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        *g = Some(State { store, dirty: false, last_save: None });
    }
    f(g.as_mut().unwrap())
}

fn day_mut(st: &mut State, d: i64) -> &mut Day {
    if let Some(i) = st.store.days.iter().position(|x| x.day == d) {
        return &mut st.store.days[i];
    }
    st.store.days.push(Day { day: d, ..Day::default() });
    // keep the history short and sorted
    st.store.days.retain(|x| x.day > d - KEEP_DAYS);
    st.store.days.sort_by_key(|x| x.day);
    let i = st.store.days.iter().position(|x| x.day == d).unwrap_or(0);
    &mut st.store.days[i]
}

/// Add traffic (bytes) and connected time (seconds) to today.
pub fn add(up: u64, down: u64, secs: u64) {
    if up == 0 && down == 0 && secs == 0 {
        return;
    }
    let d = today();
    with_state(|st| {
        let day = day_mut(st, d);
        day.up = day.up.saturating_add(up);
        day.down = day.down.saturating_add(down);
        day.secs = day.secs.saturating_add(secs);
        st.dirty = true;
    });
}

/// A new connection was made.
pub fn new_session() {
    let d = today();
    with_state(|st| {
        let day = day_mut(st, d);
        day.sessions = day.sessions.saturating_add(1);
        st.dirty = true;
    });
}

fn write(st: &mut State) {
    let Some(p) = file() else { return };
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(t) = serde_json::to_string(&st.store) {
        // temp file + rename: a crash in the middle can never leave a broken stats file
        let tmp = p.with_extension("json.tmp");
        if std::fs::write(&tmp, &t).is_ok() {
            if std::fs::rename(&tmp, &p).is_err() {
                let _ = std::fs::write(&p, &t);
                let _ = std::fs::remove_file(&tmp);
            }
        } else {
            let _ = std::fs::write(&p, &t);
        }
    }
    st.dirty = false;
    st.last_save = Some(Instant::now());
}

/// Write to disk now (if anything changed).
pub fn save() {
    with_state(|st| {
        if st.dirty {
            write(st);
        }
    });
}

/// Write to disk, but at most once every 10 seconds.
pub fn save_throttled() {
    with_state(|st| {
        if st.dirty && st.last_save.map(|t| t.elapsed().as_secs() >= 10).unwrap_or(true) {
            write(st);
        }
    });
}

/// Forget everything.
pub fn reset() {
    with_state(|st| {
        st.store.days.clear();
        write(st);
    });
}

pub fn snapshot() -> Snapshot {
    let t = today();
    with_state(|st| {
        // Saturday = 0 ... Friday = 6 (1 Jan 1970 was a Thursday)
        const LABELS: [&str; 7] = ["ش", "ی", "د", "س", "چ", "پ", "ج"];
        let find = |d: i64| st.store.days.iter().find(|x| x.day == d);
        let mut bars: Vec<Bar> = Vec::new();
        let (mut week_bytes, mut week_secs) = (0u64, 0u64);
        let mut biggest = 0u64;
        for k in (0..7).rev() {
            let d = t - k;
            let (b, s) = find(d).map(|x| (x.up.saturating_add(x.down), x.secs)).unwrap_or((0, 0));
            week_bytes = week_bytes.saturating_add(b);
            week_secs = week_secs.saturating_add(s);
            biggest = biggest.max(b);
            bars.push(Bar { label: LABELS[(d + 5).rem_euclid(7) as usize], bytes: b, frac: 0.0, today: k == 0 });
        }
        for b in bars.iter_mut() {
            b.frac = if biggest == 0 { 0.0 } else { (b.bytes as f64 / biggest as f64) as f32 };
        }
        let (today_bytes, today_secs) = find(t).map(|x| (x.up.saturating_add(x.down), x.secs)).unwrap_or((0, 0));
        let mut all_bytes = 0u64;
        let mut all_secs = 0u64;
        let mut sessions = 0u64;
        for x in &st.store.days {
            all_bytes = all_bytes.saturating_add(x.up.saturating_add(x.down));
            all_secs = all_secs.saturating_add(x.secs);
            sessions += x.sessions as u64;
        }
        Snapshot { bars, today_bytes, today_secs, week_bytes, week_secs, all_bytes, all_secs, sessions }
    })
}
