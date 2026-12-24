//! Report instructions retired in the latest sampling interval. A compiled
//! block in the cache alone doesn't establish that it actually ran.
use super::{Duration, GameCube, Instant, Shared};

type Counters = (bool, [u64; 3], u64);

// The pinned upstream core has no Apple JIT. Local Apple builds use the
// inherent GameCube method instead, without consuming take_profile().
#[allow(dead_code)]
trait LegacyCore {
    fn display_copies(&self) -> Option<u64> {
        None
    }
    fn tier_counters(&self) -> Option<Counters> {
        None
    }
}
impl LegacyCore for GameCube {}

#[derive(Default)]
pub(super) struct Meter {
    previous: Option<(Instant, Counters)>,
    copies: Option<u64>,
    pictures: u64,
    speed_sample: Option<(Instant, u64)>,
}

fn label(old: Counters, new: Counters) -> String {
    if !new.0 {
        return "Tiered JIT · Off".into();
    }
    let counts: [u64; 3] = std::array::from_fn(|i| new.1[i].saturating_sub(old.1[i]));
    let Some(tier) = counts.iter().rposition(|&n| n != 0) else {
        return "Tiered JIT · On · Interpreter".into();
    };
    let native = counts.iter().sum::<u64>();
    let total = native + new.2.saturating_sub(old.2);
    let pct = native as f64 * 100.0 / total as f64;
    let share = if pct < 0.1 {
        "<0.1".into()
    } else {
        format!("{pct:.1}")
    };
    format!("Tiered JIT · T{} · {share}% native", tier + 1)
}

impl Meter {
    pub fn reset(&mut self, shared: &Shared) {
        *self = Self::default();
        *shared.rates.lock().unwrap() = None;
        shared.speed.store(0, super::Relaxed);
        *shared.compiler.lock().unwrap() = None;
    }
    pub fn update(&mut self, core: &GameCube, shared: &Shared, boot: bool) {
        let now = Instant::now();
        // Measure emulated video fields independently of delivered pictures.
        let (start, first) = *self.speed_sample.get_or_insert((now, core.frame_count()));
        // Several display copies can form one picture. Count each field
        // with a new XFB copy once, independently of host presentation.
        let copies = core.display_copies();
        if self.copies.is_some() && self.copies != copies {
            self.pictures += 1;
        }
        self.copies = copies;
        let elapsed = now.duration_since(start).as_secs_f64();
        if elapsed >= 1.0 {
            let fields = core.frame_count().saturating_sub(first);
            let pct = fields as f64 * 100.0 / (elapsed * core.refresh_rate());
            if !boot && copies.is_some_and(|n| n > 0) {
                *shared.rates.lock().unwrap() = Some((
                    self.pictures as f32 / elapsed as f32,
                    fields as f32 / elapsed as f32,
                ));
            }
            self.pictures = 0;
            shared.speed.store(pct.round() as u32, super::Relaxed);
            self.speed_sample = Some((now, core.frame_count()));
        }
        if self
            .previous
            .is_some_and(|(then, _)| now.duration_since(then) < Duration::from_millis(500))
        {
            return;
        }
        let Some(current) = core.tier_counters() else {
            return;
        };
        let old = self.previous.replace((now, current));
        let text = if boot {
            "Tiered JIT · IPL interpreter".into()
        } else if let Some((_, prev)) = old {
            label(prev, current)
        } else if current.0 {
            "Tiered JIT · Sampling".into()
        } else {
            "Tiered JIT · Off".into()
        };
        *shared.compiler.lock().unwrap() = Some(text);
    }
}

#[test]
fn overlay_uses_recent_activity_not_cached_tiers() {
    let a = (true, [0, 0, 100], 100);
    assert_eq!(label(a, a), "Tiered JIT · On · Interpreter");
    assert_eq!(label(a, (false, [0, 0, 100], 110)), "Tiered JIT · Off");
    assert_eq!(
        label(a, (true, [1, 0, 100], 109)),
        "Tiered JIT · T1 · 10.0% native"
    );
    assert_eq!(
        label(a, (true, [0, 2, 104], 1094)),
        "Tiered JIT · T3 · 0.6% native"
    );
    assert_eq!(
        label(a, (true, [0, 1, 100], 100000)),
        "Tiered JIT · T2 · <0.1% native"
    );
}
