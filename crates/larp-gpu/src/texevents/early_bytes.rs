//! Optional accounting of allocator piece bytes between successful Early
//! creation and first mip drain (or the Hosted object's drop). This is
//! not time to first demand, allocator-backing size, or GPU residency.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

pub(super) static METER: Meter = Meter::new();

pub(super) struct Meter {
    now: AtomicU64,
    high: AtomicU64,
    unknown_made_since_launch: AtomicU64,
    invalid: AtomicBool,
}

#[derive(Debug, PartialEq, Eq)]
#[allow(dead_code)] // Printed as a structured field.
pub(crate) struct Sample {
    pub(crate) known_piece_bytes_now: Option<u64>,
    pub(crate) known_piece_bytes_process_high: Option<u64>,
    pub(crate) unknown_piece_size_made_since_launch: u64,
}

impl Meter {
    const fn new() -> Self {
        Self {
            now: AtomicU64::new(0),
            high: AtomicU64::new(0),
            unknown_made_since_launch: AtomicU64::new(0),
            invalid: AtomicBool::new(false),
        }
    }

    pub(super) fn sample(&self) -> Sample {
        let now = self.now.load(Relaxed);
        // An add contributes to the current sum before publishing its
        // high-water update. The two adjacent reads aren't transactional.
        let high = self.high.load(Relaxed).max(now);
        let valid = !self.invalid.load(Relaxed);
        Sample {
            known_piece_bytes_now: valid.then_some(now),
            known_piece_bytes_process_high: valid.then_some(high),
            unknown_piece_size_made_since_launch: self.unknown_made_since_launch.load(Relaxed),
        }
    }
}

/// One charge per Hosted object. No COM reference, allocation, or lock.
#[derive(Default)]
pub(super) struct Charge(AtomicU64);

impl Charge {
    /// Call inside Early's existing creation lock on success, before
    /// publishing the texture. A drain must first resolve it, and Drop
    /// cannot run while the Early job holds its Arc. Thus close cannot
    /// race this initialization on the same Hosted.
    pub(super) fn made(&self, m: &Meter, bytes: u64) {
        if bytes == 0 {
            m.unknown_made_since_launch.fetch_add(1, Relaxed);
            return;
        }
        if self.0.compare_exchange(0, bytes, Relaxed, Relaxed).is_err() {
            m.invalid.store(true, Relaxed);
            return;
        }
        let was = m.now.fetch_add(bytes, Relaxed);
        match was.checked_add(bytes) {
            Some(now) => { m.high.fetch_max(now, Relaxed); }
            None => m.invalid.store(true, Relaxed),
        }
    }

    /// May be called by another drain; at most one call removes the charge.
    /// No-RMW fast path for objects not charged or already drained.
    pub(super) fn drained_or_dropped(&self, m: &Meter) {
        if self.0.load(Relaxed) == 0 {
            return;
        }
        let bytes = self.0.swap(0, Relaxed);
        if bytes != 0 && m.now.fetch_sub(bytes, Relaxed) < bytes {
            m.invalid.store(true, Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier, OnceLock};

    #[test]
    fn tracks_overlapping_successes_and_keeps_short_burst_high_water() {
        let m = Meter::new();
        let a = Charge::default();
        let b = Charge::default();
        a.made(&m, 60);
        b.made(&m, 100);
        a.drained_or_dropped(&m);
        assert_eq!(m.sample().known_piece_bytes_now, Some(100));
        assert_eq!(m.sample().known_piece_bytes_process_high, Some(160));
        a.drained_or_dropped(&m);
        b.drained_or_dropped(&m);
        b.drained_or_dropped(&m);
        assert_eq!(m.sample().known_piece_bytes_now, Some(0));
        assert_eq!(m.sample().known_piece_bytes_process_high, Some(160));
    }

    #[test]
    fn normal_uncharged_or_unknown_objects_have_no_guessed_byte_charge() {
        let m = Meter::new();
        let a = Charge::default();
        a.drained_or_dropped(&m);
        a.made(&m, 0);
        a.drained_or_dropped(&m);
        assert_eq!(m.sample(), Sample {
            known_piece_bytes_now: Some(0), known_piece_bytes_process_high: Some(0),
            unknown_piece_size_made_since_launch: 1,
        });
    }

    #[test]
    fn published_charge_closes_once_with_concurrent_drains() {
        let m = Meter::new();
        let a = Arc::new(Charge::default());
        let published = OnceLock::<Arc<Charge>>::new();
        let made = Barrier::new(9);
        std::thread::scope(|s| {
            let other = &m;
            let made = &made;
            let published = &published;
            for _ in 0..8 {
                s.spawn(move || {
                    made.wait();
                    published.get().expect("published behind barrier").drained_or_dropped(other);
                });
            }
            a.made(&m, 192);
            published.set(a.clone()).ok().unwrap();
            made.wait();
        });
        assert_eq!(m.sample().known_piece_bytes_now, Some(0));
        assert_eq!(m.sample().known_piece_bytes_process_high, Some(192));
    }

    #[test]
    fn invalid_arithmetic_or_double_made_is_not_reported_as_bytes() {
        let m = Meter::new();
        let a = Charge::default();
        let b = Charge::default();
        a.made(&m, u64::MAX);
        b.made(&m, 1);
        assert_eq!(m.sample().known_piece_bytes_now, None);
        let n = Meter::new();
        let a = Charge::default();
        a.made(&n, 64);
        a.made(&n, 128);
        assert_eq!(n.sample().known_piece_bytes_process_high, None);
    }
}
