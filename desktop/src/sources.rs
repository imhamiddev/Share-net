//! Settings and live feedback for the sources page.
use super::*;
use std::sync::atomic::Ordering::Relaxed;

fn weight(cfg: &Settings, id: &str) -> f64 {
    cfg.source(id).weight.clamp(1, 100) as f64
}

// Scale all other sources proportionally when the selected share changes.
pub fn adjust(cfg: &mut Settings, ids: &[String], id: &str, step: i32) {
    if ids.len() < 2 || !ids.iter().any(|s| s == id) {
        return;
    }
    let sum: f64 = ids.iter().map(|s| weight(cfg, s)).sum();
    let old = weight(cfg, id);
    let new = (100.0 * old / sum + step as f64).clamp(1.0, 99.0);
    for s in ids {
        let amount = if s == id { new } else { (100.0 - new) * weight(cfg, s) / (sum - old) };
        cfg.sources.entry(s.clone()).or_default().weight = amount.round().max(1.0) as u32;
    }
}

pub fn bind(ui: &MainWindow, shared: &Arc<Shared>) {
    let sh = shared.clone();
    let weak = ui.as_weak();
    ui.on_profile_selected(move |mode| {
        let mode = mode.clamp(0, 4) as u8;
        update_settings(&sh, |cfg| cfg.profile = mode);
        if let Some(p) = current_pool() {
            p.profile.store(mode, Relaxed);
        }
        if let Some(ui) = weak.upgrade() {
            ui.set_profile(mode as i32);
        }
    });
    let sh = shared.clone();
    let weak = ui.as_weak();
    ui.on_source_setting(move |id, action| {
        if sh.busy.load(Relaxed) {
            return;
        }
        let id = id.to_string();
        let pool = current_pool();
        let devs = sh.devs.lock().unwrap().clone();
        let cfg = update_settings(&sh, |cfg| {
            let ids = if let Some(p) = &pool {
                p.list().iter().filter(|b| b.usable()).map(|b| b.serial.clone()).collect()
            } else {
                chosen_set(&devs, cfg).into_iter().map(|d| d.serial).collect::<Vec<_>>()
            };
            match action {
                -5 | 5 => adjust(cfg, &ids, &id, action),
                1 => {
                    let s = cfg.sources.entry(id.clone()).or_default();
                    let idx = (settings::cap_index(s.cap_mb) + 1) % settings::CAPS_MB.len();
                    s.cap_mb = settings::CAPS_MB[idx];
                }
                2 => {
                    if let Some(b) = pool.as_ref().and_then(|p| p.get(&id)) {
                        b.meter.used.store(0, Relaxed);
                    }
                    cfg.sources.entry(id.clone()).or_default().used = 0;
                }
                _ => return,
            }
            if let Some(p) = &pool {
                for b in p.list() {
                    b.meter.configure(&cfg.source(&b.serial));
                    if b.meter.exhausted() {
                        p.kill_flows_of(&b.serial);
                    }
                }
                save_counters(cfg, p);
            }
        });
        // Reflect every click before the next one-second traffic sample.
        if let Some(ui) = weak.upgrade() {
            let rows = ui.get_phones();
            let mut items: Vec<_> = rows.iter().collect();
            decorate(&mut items, &cfg, pool.as_deref());
            sync_model(rows, items);
        }
    });
}

pub fn decorate(items: &mut [PhoneItem], cfg: &Settings, pool: Option<&pool::Pool>) {
    let sum: f64 = items.iter().filter(|r| matches!(r.state, 0 | 4)).map(|r| weight(cfg, &r.serial)).sum();
    for it in items {
        let id = it.serial.as_str();
        let s = cfg.source(id);
        let b = pool.and_then(|p| p.get(id));
        let used = b.as_ref().map_or(s.used, |b| b.meter.used.load(Relaxed));
        it.used = fmt_bytes(used).into();
        it.limit = settings::cap_label(s.cap_mb).into();
        if matches!(it.state, 0 | 4) {
            it.share_percent = (weight(cfg, id) * 100.0 / sum.max(1.0)) as f32;
            it.adjustable = sum > weight(cfg, id);
        } else {
            it.share_percent = -1.0;
            it.adjustable = false;
        }
        if let Some(b) = b {
            if b.meter.exhausted() {
                it.state_text = "سقف مصرف پر شد".into();
            } else if it.state == 0 {
                it.state_text = b.meter.quality().into();
            } else if it.state == 2 {
                it.state_text = "قطع شده · تلاش برای اتصال مجدد".into();
            }
        } else if id.starts_with("win:") && it.state == 5 {
            it.state_text = "خاموش · مسیر مستقیم با آی‌پی ویندوز".into();
        }
    }
}

pub fn spawn_health(sh: Arc<Shared>) {
    std::thread::spawn(move || loop {
        let Some(p) = current_pool().filter(|_| sh.st.expected.load(Relaxed)) else {
            std::thread::sleep(Duration::from_secs(1));
            continue;
        };
        let routes = p.list();
        for group in routes.chunks(6) {
            if !current_pool().is_some_and(|cur| Arc::ptr_eq(&cur, &p)) {
                break;
            }
            std::thread::scope(|scope| {
                for b in group {
                    if b.enabled.load(Relaxed) && b.alive.load(Relaxed) && !b.meter.exhausted() {
                        scope.spawn(|| {
                            let before = b.meter.down.load(Relaxed);
                            let ms = relay::latency(b);
                            if ms.is_some() || b.meter.down.load(Relaxed) == before {
                                b.meter.sample(ms);
                            }
                            if !b.usable() {
                                p.kill_flows_of(&b.serial);
                            }
                        });
                    }
                }
            });
        }
        for _ in 0..8 {
            std::thread::sleep(Duration::from_secs(1));
            if !current_pool().is_some_and(|cur| Arc::ptr_eq(&cur, &p)) {
                break;
            }
        }
    });
}
