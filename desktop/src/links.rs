//! Counters live on the shared data path (including the download manager).
use crate::{pool::Backend, settings::Source};
use std::sync::atomic::{AtomicU16, AtomicU32, AtomicU64, Ordering::Relaxed};

#[derive(Default)]
pub struct Meter {
    pub lane: AtomicU16,
    pub up: AtomicU64,
    pub down: AtomicU64,
    pub used: AtomicU64,
    cap: AtomicU64,
    pub weight: AtomicU32,
    pub delay: AtomicU32,
    pub failures: AtomicU32,
    pub speed: AtomicU64,
}

impl Meter {
    pub fn new() -> Self {
        Self { weight: AtomicU32::new(100), ..Default::default() }
    }
    pub fn configure(&self, s: &Source) {
        self.weight.store(s.weight.clamp(1, 100), Relaxed);
        self.cap.store(s.cap_mb.saturating_mul(1 << 20), Relaxed);
    }
    pub fn exhausted(&self) -> bool {
        let cap = self.cap.load(Relaxed);
        cap > 0 && self.used.load(Relaxed) >= cap
    }
    // Reserve before forwarding. Concurrent transfers cannot each spend the same last bytes.
    pub fn charge(&self, n: usize, down: bool) -> bool {
        let n = n as u64;
        let cap = self.cap.load(Relaxed);
        let mut old = self.used.load(Relaxed);
        loop {
            if cap > 0 && old >= cap {
                return false;
            }
            let next = old.saturating_add(n);
            let fits = cap == 0 || next <= cap;
            match self.used.compare_exchange_weak(old, if fits { next } else { cap }, Relaxed, Relaxed) {
                Ok(_) => {
                    if fits {
                        (if down { &self.down } else { &self.up }).fetch_add(n, Relaxed);
                    }
                    return fits;
                }
                Err(value) => old = value,
            }
        }
    }
    pub fn sample(&self, ms: Option<u32>) {
        if let Some(ms) = ms {
            let old = self.delay.load(Relaxed);
            self.delay.store(if old == 0 { ms.max(1) } else { (old * 2 + ms) / 3 }, Relaxed);
            self.failures.store(0, Relaxed);
        } else {
            self.failures.fetch_add(1, Relaxed);
        }
    }
    pub fn quality(&self) -> String {
        let ms = self.delay.load(Relaxed);
        match self.failures.load(Relaxed) {
            3.. => "بدون دسترسی".into(),
            1.. => "ناپایدار".into(),
            _ if ms == 0 => "در حال سنجش".into(),
            _ => format!(
                "{} · \u{200e}{ms} ms",
                match ms {
                    0..=80 => "عالی",
                    81..=180 => "خوب",
                    _ => "ضعیف",
                }
            ),
        }
    }
    // 0 manual balance, 1 throughput, 2 sticky browsing, 3 streaming, 4 low latency.
    pub fn score(&self, profile: u8) -> f64 {
        let ms = self.delay.load(Relaxed);
        let latency = 120.0 / if ms == 0 { 120.0 } else { ms.clamp(15, 1500) as f64 };
        let rate = self.speed.load(Relaxed) as f64 / 1_048_576.0;
        let speed = (1.0 + rate.min(100.0)).sqrt();
        let bias = match profile {
            1 => speed,
            3 => speed * latency.sqrt(),
            4 => latency * latency,
            _ => 1.0,
        };
        let penalty = if self.failures.load(Relaxed) > 0 { 0.1 } else { 1.0 };
        self.weight.load(Relaxed) as f64 * bias * penalty
    }
}

// Smooth weighted round robin. Each completed turn pays the sum of active weights.
#[derive(Default)]
pub struct Rotation(Vec<f64>);
impl Rotation {
    pub fn next(&mut self, weights: &[f64]) -> Option<usize> {
        self.0.resize(weights.len(), 0.0);
        let mut total = 0.0;
        let mut best = None;
        for (i, &w) in weights.iter().enumerate() {
            if w <= 0.0 {
                self.0[i] = 0.0;
                continue;
            }
            total += w;
            self.0[i] += w;
            if best.is_none_or(|j: usize| self.0[i] > self.0[j]) {
                best = Some(i);
            }
        }
        self.0[best?] -= total;
        best
    }
}

pub fn capacity() -> usize {
    // Port pairs are disjoint. Limit the number of listeners and workers on small PCs.
    let cores = std::thread::available_parallelism().map_or(2, usize::from);
    (cores * 8).clamp(16, (crate::POOL_GW_BASE - crate::POOL_SOCKS_BASE) as usize)
}

pub fn init(b: &Backend, s: &Source) {
    b.meter.configure(s);
    b.meter.used.store(s.used, Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn proportional_with_failover() {
        let mut r = Rotation::default();
        assert_eq!((0..100).filter(|_| r.next(&[70., 30.]) == Some(0)).count(), 70);
        assert_eq!(r.next(&[0., 30.]), Some(1));
        assert_eq!(r.next(&[0., 0.]), None);
    }
    #[test]
    fn quota_is_shared_across_directions() {
        let m = Meter::new();
        m.configure(&Source { cap_mb: 1, ..Default::default() });
        std::thread::scope(|s| {
            for i in 0..4 {
                let m = &m;
                s.spawn(move || {
                    for _ in 0..32 {
                        m.charge(32 * 1024, i % 2 == 0);
                    }
                });
            }
        });
        assert_eq!(m.up.load(Relaxed) + m.down.load(Relaxed), 1 << 20);
        assert!(m.exhausted());
        assert!(!m.charge(1, true));
    }
}
