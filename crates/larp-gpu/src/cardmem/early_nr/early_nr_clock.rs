//! One bounded diagnostic window. Not a scheduler and never catches up.
use std::ffi::OsStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Policy {
    interval: Duration,
    window: Duration,
    max_samples: u32,
}

impl Policy {
    const SHORT: Self = Self { interval: Duration::from_secs(1), window: Duration::from_secs(30), max_samples: 30 };
    const LONG: Self = Self { interval: Duration::from_secs(2), window: Duration::from_secs(90), max_samples: 45 };

    /// Only explicit modes arm the probe. Preserve the existing exact
    /// value `1`; do not turn arbitrary numbers into unbounded windows.
    pub(super) fn of(value: Option<&OsStr>) -> Option<Self> {
        match value {
            Some(val) if val == "1" => Some(Self::SHORT),
            Some(val) if val == "90" => Some(Self::LONG),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Ticket {
    pub seq: u32,
    pub elapsed: Duration,
}

struct Window {
    policy: Policy,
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

    pub(super) fn arm(&self, began: Instant, policy: Policy) -> bool {
        if self.once.set(Mutex::new(Window { policy, began, last: None, sent: 0 })).is_err() {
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
        if elapsed >= w.policy.window || w.sent >= w.policy.max_samples {
            self.active.store(false, Ordering::Release);
            return None;
        }
        if w.last.is_some_and(|last| elapsed.saturating_sub(last) < w.policy.interval) {
            return None;
        }
        w.last = Some(elapsed);
        w.sent += 1;
        if w.sent == w.policy.max_samples {
            self.active.store(false, Ordering::Release);
        }
        Some(Ticket { seq: w.sent, elapsed })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepts_only_the_two_explicit_modes() {
        assert_eq!(Policy::of(None), None);
        for value in ["", "0", "on", "1 ", " 90", "91", "9000"] {
            assert_eq!(Policy::of(Some(OsStr::new(value))), None, "{value:?}");
        }
        assert_eq!(Policy::of(Some(OsStr::new("1"))), Some(Policy::SHORT));
        assert_eq!(Policy::of(Some(OsStr::new("90"))), Some(Policy::LONG));
    }

    #[test]
    fn extended_mode_samples_beyond_one_minute_but_not_at_90_seconds() {
        let gate = Gate::new();
        let start = Instant::now();
        assert!(gate.arm(start, Policy::LONG));
        let take = |ms| gate.take(|| start + Duration::from_millis(ms));
        assert_eq!(take(11).unwrap().seq, 1);
        assert!(take(2010).is_none());
        assert_eq!(take(2011).unwrap().seq, 2);
        // Missing frames still do not generate catch-up samples.
        assert_eq!(take(55000).unwrap().seq, 3);
        assert_eq!(take(67000).unwrap().seq, 4);
        assert_eq!(take(89999).unwrap().seq, 5);
        assert!(take(90000).is_none());
        assert!(gate.take(|| panic!("clock queried after the long window")).is_none());
    }

    #[test]
    fn extended_mode_caps_at_45_samples_and_cannot_rearm() {
        let gate = Gate::new();
        let start = Instant::now();
        assert!(gate.arm(start, Policy::LONG));
        for n in 0..45 {
            assert_eq!(gate.take(|| start + Duration::from_secs(n * 2)).unwrap().seq, n as u32 + 1);
        }
        assert!(gate.take(|| panic!("clock queried after sample cap")).is_none());
        assert!(!gate.arm(start + Duration::from_secs(90), Policy::SHORT));
    }

    #[test]
    fn disabled_does_not_read_the_clock() {
        let gate = Gate::new();
        assert_eq!(gate.take(|| panic!("clock queried while disabled")), None);
    }

    #[test]
    fn never_catches_up_and_enforces_a_second_between_samples() {
        let gate = Gate::new();
        let start = Instant::now();
        assert!(gate.arm(start, Policy::SHORT));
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
        assert!(gate.arm(start, Policy::SHORT));
        assert!(!gate.arm(start + Policy::SHORT.interval, Policy::LONG));
        for n in 0..30 {
            assert_eq!(gate.take(|| start + Duration::from_secs(n)).unwrap().seq, n as u32 + 1);
        }
        assert_eq!(gate.take(|| panic!("clock queried after last sample")), None);
        assert!(!gate.arm(start + Policy::SHORT.window, Policy::LONG));
        assert_eq!(gate.take(|| panic!("expired probe was armed again")), None);
    }

    #[test]
    fn contended_gate_skips_a_measurement_and_bad_clock_does_not_burn_one() {
        let gate = Gate::new();
        let start = Instant::now();
        assert!(gate.arm(start, Policy::SHORT));
        {
            let _guard = gate.once.get().unwrap().lock().unwrap();
            assert!(gate.take(|| panic!("clock queried under contention")).is_none());
        }
        assert!(gate.take(|| start - Policy::SHORT.interval).is_none());
        assert_eq!(gate.take(|| start).unwrap().seq, 1);
    }
}
