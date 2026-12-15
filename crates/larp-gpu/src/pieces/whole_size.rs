//! Size policy for committed geometry blocks, independent of GPU calls.
const MIB: u64 = 1 << 20;

/// Restrict non-default opt-ins to the range used by VODKA #1146.
pub(super) fn requested_bytes(value: Option<&str>, stride: u64) -> u64 {
    value
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|mb| (8..=stride / MIB).contains(mb))
        .map_or(stride, |mb| mb * MIB)
}

/// A tiled slot continues to cover its full virtual span.
pub(super) fn backing_bytes(requested: u64, stride: u64, tiled: bool) -> u64 {
    if tiled { stride } else { requested }
}

/// The data area excludes space for rounded reads past the last piece.
pub(super) fn units_of(size: u64, tail: u64, unit: u64) -> u32 {
    ((size - tail) / unit) as u32
}

/// Do not fragment the shared free list with a very large single piece.
pub(super) fn shared_limit(size: u64) -> u64 {
    size / 2
}

#[cfg(test)]
mod tests {
    use super::*;
    const STRIDE: u64 = 256 * MIB;
    const TAIL: u64 = MIB;
    const UNIT: u64 = 256;

    #[test]
    fn unset_and_invalid_keep_main_default() {
        for setting in [
            None,
            Some(""),
            Some("7"),
            Some("257"),
            Some("-1"),
            Some("NaN"),
            Some("18446744073709551615"),
        ] {
            assert_eq!(requested_bytes(setting, STRIDE), STRIDE);
        }
    }

    #[test]
    fn opt_in_remains_a_committed_only_policy() {
        for mb in [8, 32, 64, 128, 256] {
            let input = format!(" {mb} ");
            let requested = requested_bytes(Some(&input), STRIDE);
            assert_eq!(backing_bytes(requested, STRIDE, false), mb * MIB);
            assert_eq!(backing_bytes(requested, STRIDE, true), STRIDE);
        }
    }

    #[test]
    fn tail_and_shared_piece_threshold_follow_actual_backing() {
        for (size, usable, shared) in [(8, 7, 4), (32, 31, 16), (64, 63, 32), (256, 255, 128)] {
            let size = size * MIB;
            let unit_capacity = u64::from(units_of(size, TAIL, UNIT)) * UNIT;
            assert_eq!(unit_capacity, usable * MIB);
            assert_eq!(unit_capacity + TAIL, size);
            assert_eq!(shared_limit(size), shared * MIB);
            assert!(shared_limit(size) <= unit_capacity);
        }
    }

    #[test]
    fn backing_size_does_not_change_virtual_slot_stride() {
        let span = |slot: u64| slot * STRIDE;
        let size = requested_bytes(Some("32"), STRIDE);
        assert!(span(3) + size < span(4));
        assert_eq!(span(4) - span(3), STRIDE);
    }
}
