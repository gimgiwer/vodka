//! One bounded diagnostic window. Not a scheduler and never catches up.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const INTERVAL: Duration = Duration::from_secs(1);
const WINDOW: Duration = Duration::from_secs(30);
const MAX_SAMPLES: u32 = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Ticket {
    pub seq: u32,
    pub elapsed: Duration,
}

struct Window {
    began: Instant,
    last: Option<Duration>,
    sent: u32,
}

pub(super) struct Gate {
    active: AtomicBool,
    once: OnceLock<Mutex<Window>>,
}

impl Gate {
    pub(super) const fn new() -> Self {
        Self { active: AtomicBool::new(false), once: OnceLock::new() }
    }

    pub(super) fn arm(&self, began: Instant) -> bool {
        if self.once.set(Mutex::new(Window { began, last: None, sent: 0 })).is_err() {
            return false;
        }
        self.active.store(true, Ordering::Release);
        true
    }

    #[inline]
    pub(super) fn take(&self, now: impl FnOnce() -> Instant) -> Option<Ticket> {
        if !self.active.load(Ordering::Acquire) {
            return None;
        }
        self.take_active(now)
    }

    fn take_active(&self, now: impl FnOnce() -> Instant) -> Option<Ticket> {
        let mut w = self.once.get()?.try_lock().ok()?;
        let elapsed = now().checked_duration_since(w.began)?;
        if elapsed >= WINDOW || w.sent >= MAX_SAMPLES {
            self.active.store(false, Ordering::Release);
            return None;
        }
        if w.last.is_some_and(|last| elapsed.saturating_sub(last) < INTERVAL) {
            return None;
        }
        w.last = Some(elapsed);
        w.sent += 1;
        if w.sent == MAX_SAMPLES {
            self.active.store(false, Ordering::Release);
        }
        Some(Ticket { seq: w.sent, elapsed })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disabled_does_not_read_the_clock() {
        let gate = Gate::new();
        assert_eq!(gate.take(|| panic!("clock queried while disabled")), None);
    }

    #[test]
    fn never_catches_up_and_enforces_a_second_between_samples() {
        let gate = Gate::new();
        let start = Instant::now();
        assert!(gate.arm(start));
        let take = |ms| gate.take(|| start + Duration::from_millis(ms));
        assert_eq!(take(8).unwrap().seq, 1);
        assert!(take(1007).is_none());
        assert_eq!(take(1008).unwrap().seq, 2);
        // Missing frames don't generate synthetic measurements.
        assert_eq!(take(12000).unwrap().seq, 3);
        assert!(take(12001).is_none());
        assert!(take(30000).is_none());
    }

    #[test]
    fn bounded_and_cannot_rearm_after_expiry_or_feature_recreation() {
        let gate = Gate::new();
        let start = Instant::now();
        assert!(gate.arm(start));
        assert!(!gate.arm(start + INTERVAL));
        for n in 0..30 {
            assert_eq!(gate.take(|| start + Duration::from_secs(n)).unwrap().seq, n as u32 + 1);
        }
        assert_eq!(gate.take(|| panic!("clock queried after last sample")), None);
        assert!(!gate.arm(start + WINDOW));
        assert_eq!(gate.take(|| panic!("expired probe was armed again")), None);
    }

    #[test]
    fn contended_gate_skips_a_measurement_and_bad_clock_does_not_burn_one() {
        let gate = Gate::new();
        let start = Instant::now();
        assert!(gate.arm(start));
        {
            let _guard = gate.once.get().unwrap().lock().unwrap();
            assert!(gate.take(|| panic!("clock queried under contention")).is_none());
        }
        assert!(gate.take(|| start - INTERVAL).is_none());
        assert_eq!(gate.take(|| start).unwrap().seq, 1);
    }
}
