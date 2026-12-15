//! Opt-in overflow placement for the already committed large geometry pool.
//! No change of address, capacity, ordering, or residency of existing buffers.

/// Match mem1's lower bound, integer MiB and default disabled.
pub(super) fn parse_cap(raw: Option<&str>) -> Option<u64> {
    let mb = raw?.parse::<u32>().ok()?;
    (mb >= 128).then_some(u64::from(mb) << 20)
}

/// (Accounted local whole bytes before this allocation, cap) for overflow.
/// Do not examine the pool when disabled or on a sparse-capable path (including
/// a failed reserved allocation on a device which normally reserves).
pub(super) fn overflow_at(
    cap: Option<u64>,
    size: u64,
    reserves: impl FnOnce() -> bool,
    local_bytes: impl FnOnce() -> u64,
) -> Option<(u64, u64)> {
    let cap = cap?;
    if reserves() {
        return None;
    }
    let local = local_bytes();
    (local.checked_add(size).is_none_or(|total| total > cap)).then_some((local, cap))
}

/// The allocated object and its charge to the *local large-committed* pool.
/// L0 remains best-effort; do not query or choose it for own allocations.
pub(super) fn committed<T>(
    size: u64,
    large: bool,
    make_overflow: impl FnOnce() -> Option<T>,
    make_local: impl FnOnce() -> Option<T>,
) -> Option<(T, u64)> {
    if large && let Some(resource) = make_overflow() {
        return Some((resource, 0));
    }
    make_local().map(|resource| (resource, if large { size } else { 0 }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1 << 20;

    #[test]
    fn parse_disabled_invalid_and_minimum() {
        for raw in [
            None,
            Some(""),
            Some("abc"),
            Some("0"),
            Some("127"),
            Some("-704"),
            Some("4294967296"),
        ] {
            assert_eq!(parse_cap(raw), None, "{raw:?}");
        }
        assert_eq!(parse_cap(Some("128")), Some(128 * MIB));
        assert_eq!(parse_cap(Some("704")), Some(704 * MIB));
    }

    #[test]
    fn skip_all_probes_when_disabled_and_skip_scan_on_sparse() {
        assert_eq!(
            overflow_at(None, 32 * MIB, || panic!("tier"), || panic!("scan")),
            None
        );
        assert_eq!(
            overflow_at(Some(704 * MIB), 32 * MIB, || true, || panic!("scan")),
            None
        );
    }

    #[test]
    fn strictly_over_limit_using_true_backing_bytes() {
        let admit = |local, width| overflow_at(Some(704 * MIB), width, || false, || local);
        assert_eq!(admit(640 * MIB, 32 * MIB), None);
        assert_eq!(admit(672 * MIB, 32 * MIB), None);
        assert_eq!(admit(704 * MIB, 32 * MIB), Some((704 * MIB, 704 * MIB)));
        assert_eq!(admit(640 * MIB, 256 * MIB), Some((640 * MIB, 704 * MIB)));
        assert_eq!(admit(u64::MAX, 1), Some((u64::MAX, 704 * MIB)));
    }

    #[test]
    fn local_own_and_overflow_have_distinct_charges() {
        let bytes = 32 * MIB;
        assert_eq!(
            committed(bytes, false, || panic!("own overflow"), || Some("own")),
            Some(("own", 0))
        );
        assert_eq!(
            committed(bytes, true, || Some("L0"), || panic!("L0 succeeded")),
            Some(("L0", 0))
        );
        assert_eq!(
            committed(bytes, true, || None, || Some("local")),
            Some(("local", bytes))
        );
        assert_eq!(committed::<&str>(bytes, true, || None, || None), None);
    }

    #[test]
    fn mixed_pool_charges_only_successful_local_large_commits() {
        let bytes = 32 * MIB;
        let cap = parse_cap(Some("704"));
        let mut local = 0;
        let mut nonlocal = 0;
        let placements = (0..28)
            .filter(|&i| i != 3)
            .map(|i| (true, i != 24))
            .chain([(false, true)]);
        for (large, can_spill) in placements {
            let (on_card, charged) = committed(
                bytes,
                large,
                || {
                    (overflow_at(cap, bytes, || false, || local).is_some() && can_spill)
                        .then_some(false)
                },
                || Some(true),
            )
            .unwrap();
            if !on_card {
                nonlocal += bytes;
            }
            local += charged;
        }
        assert_eq!(local, 23 * bytes); // 22 to reach the cap, then one L0 failure.
        assert_eq!(nonlocal, 4 * bytes);
    }
}
