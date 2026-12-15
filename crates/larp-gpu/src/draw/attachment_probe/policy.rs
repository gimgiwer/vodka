use std::env::VarError;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

pub(super) const PAIRS: [(&str, &str); 2] = [
    ("f0c7efd2aceb2aaa", "7d85c9cab3c80721"),
    ("685b26d3f28ba636", "0612ced735800ea2"),
];
const STRIDE: u64 = 120;
const PER_PAIR: usize = 12;

pub(super) fn pair(stages: [(&str, &str); 2]) -> Option<usize> {
    let (a, b) = (stages[0], stages[1]);
    let (m, p) = match (a, b) {
        (("mesh", m), ("pixel", p)) | (("pixel", p), ("mesh", m)) => (m, p),
        _ => return None,
    };
    PAIRS.iter().position(|&pair| pair == (m, p))
}

pub(super) fn first_frame(request: Option<&str>, first: Result<&str, &VarError>) -> Option<u64> {
    if request != Some("1") {
        return None;
    }
    match first {
        Err(VarError::NotPresent) => Some(0),
        Ok(s) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => s.parse().ok(),
        _ => None,
    }
}

/// A missing or unbound title record may still carry a description. Never
/// follow its resource reference in that case.
pub(super) fn read_if_bound<T>(bound: bool, load: impl FnOnce() -> Option<T>) -> Option<T> {
    if bound { load() } else { None }
}

/// No allocation, no lock: cap each pair for the process and sample only
/// one bind per stride of title frames. Frame numbers are a sampling clock,
/// not a promise of the exact frame ultimately presenting the host list.
pub(super) struct Budget {
    last: AtomicU64,
    used: AtomicUsize,
}

impl Budget {
    pub(super) const fn new() -> Self {
        Self {
            last: AtomicU64::new(0),
            used: AtomicUsize::new(0),
        }
    }

    pub(super) fn take(&self, frame: u64, first: u64) -> Option<usize> {
        if frame < first || self.used.load(Relaxed) >= PER_PAIR {
            return None;
        }
        let now = frame.checked_add(1)?;
        let last = self.last.load(Relaxed);
        if last != 0 && now.saturating_sub(last) < STRIDE {
            return None;
        }
        self.last
            .compare_exchange(last, now, Relaxed, Relaxed)
            .ok()?;
        self.used
            .fetch_update(Relaxed, Relaxed, |used| {
                (used < PER_PAIR).then_some(used + 1)
            })
            .ok()
            .map(|used| used + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_order_independent_stage_pairs_only() {
        let ((m, p), (m2, p2)) = (PAIRS[0], PAIRS[1]);
        assert_eq!(pair([("mesh", m), ("pixel", p)]), Some(0));
        assert_eq!(pair([("pixel", p2), ("mesh", m2)]), Some(1));
        assert_eq!(pair([("mesh", m), ("pixel", p2)]), None);
        assert_eq!(pair([("vertex", m), ("pixel", p)]), None);
        assert_eq!(pair([("mesh", &m[..8]), ("pixel", p)]), None);
    }

    #[test]
    fn explicit_only_and_invalid_first_frame_disables() {
        let absent = Err(&VarError::NotPresent);
        assert_eq!(first_frame(None, absent), None);
        assert_eq!(first_frame(Some("true"), absent), None);
        assert_eq!(first_frame(Some("1"), absent), Some(0));
        assert_eq!(first_frame(Some("1"), Ok("3000")), Some(3000));
        for invalid in ["", "+1", "-1", "negative", "18446744073709551616"] {
            assert_eq!(first_frame(Some("1"), Ok(invalid)), None);
        }
        let non_unicode = VarError::NotUnicode(std::ffi::OsString::new());
        assert_eq!(first_frame(Some("1"), Err(&non_unicode)), None);
    }

    #[test]
    fn unbound_metadata_does_not_read_the_resource() {
        assert_eq!(read_if_bound::<u32>(false, || panic!("unbound")), None);
        assert_eq!(read_if_bound(true, || Some(44)), Some(44));
    }
    #[test]
    fn waits_for_arm_and_hard_caps() {
        let b = Budget::new();
        assert_eq!(b.take(2999, 3000), None);
        assert_eq!(b.take(3000, 3000), Some(1));
        assert_eq!(b.take(3119, 3000), None);
        for i in 1..PER_PAIR {
            assert_eq!(b.take(3000 + STRIDE * i as u64, 3000), Some(i + 1));
        }
        assert_eq!(b.take(30_000, 3000), None);
    }

    #[test]
    fn same_frame_is_granted_once_under_contention() {
        let b = Budget::new();
        std::thread::scope(|s| {
            let workers: Vec<_> = (0..24).map(|_| s.spawn(|| b.take(100, 0))).collect();
            let grants = workers
                .into_iter()
                .map(|worker| worker.join().unwrap())
                .filter(Option::is_some)
                .count();
            assert_eq!(grants, 1);
        });
    }
}
