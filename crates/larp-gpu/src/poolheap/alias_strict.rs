//! Scratch reference. Rigidly packs the existing alias graph; it does not
//! allocate on the GPU or add/remove any overlap present in the baseline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Item {
    pub size: u64,
    pub alignment: u64,
    pub heap: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Span {
    pub from: u64,
    pub to: u64,
    pub member: usize,
}
use std::cmp::Reverse;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct OverlapDelta {
    pub added: usize,
    pub removed: usize,
    pub shifted: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct HeapMetrics {
    pub baseline: u64,
    pub strict: u64,
    pub rounded_union_floor: u64,
    pub components: usize,
    pub largest_extent: u64,
}

#[derive(Debug)]
pub(super) struct Strict {
    pub heaps: Vec<Vec<Span>>,
    pub metrics: Vec<HeapMetrics>,
}

#[derive(Debug)]
struct Component {
    from: u64,
    to: u64,
    period: u64,
    spans: Vec<Span>,
}

fn half_open_overlap(a: Span, b: Span) -> bool {
    a.from < b.to && b.from < a.to
}

fn by_member(items: &[Item], heaps: &[Vec<Span>]) -> Option<Vec<Span>> {
    let mut sorted = vec![None; items.len()];
    for (heap, members) in heaps.iter().enumerate() {
        for &s in members {
            let item = items.get(s.member)?;
            let slot = sorted.get_mut(s.member)?;
            if item.heap != heap
                || item.size == 0
                || s.from.checked_rem(item.alignment) != Some(0)
                || s.to.checked_sub(s.from) != Some(item.size)
                || slot.replace(s).is_some()
            {
                return None;
            }
        }
    }
    sorted.into_iter().collect()
}

/// Conservatively flag any newly overlapping pair, any previously overlapping
/// pair that is now disjoint, or any changed relative start of an overlap.
fn overlap_delta(
    items: &[Item],
    base: &[Vec<Span>],
    moved: &[Vec<Span>],
) -> Option<OverlapDelta> {
    if base.len() != moved.len() {
        return None;
    }
    let a = by_member(items, base)?;
    let b = by_member(items, moved)?;
    let mut delta = OverlapDelta::default();
    for i in 0..items.len() {
        for j in 0..i {
            if items[i].heap != items[j].heap {
                continue;
            }
            match (half_open_overlap(a[i], a[j]), half_open_overlap(b[i], b[j])) {
                (false, true) => delta.added += 1,
                (true, false) => delta.removed += 1,
                (true, true)
                    if i128::from(a[i].from) - i128::from(a[j].from)
                        != i128::from(b[i].from) - i128::from(b[j].from) =>
                {
                    delta.shifted += 1;
                }
                _ => {}
            }
        }
    }
    Some(delta)
}

fn components(items: &[Item], mut spans: Vec<Span>) -> Option<Vec<Component>> {
    spans.sort_by_key(|s| (s.from, s.to, s.member));
    let mut out: Vec<Component> = Vec::new();
    for span in spans {
        let p = items.get(span.member)?.alignment;
        // The largest member alignment is the LCM for powers of two.
        // On unexpected input there is no experimental candidate.
        if !p.is_power_of_two() {
            return None;
        }
        if let Some(last) = out.last_mut()
            && last.to > span.from
        {
            last.to = last.to.max(span.to);
            last.period = last.period.max(p);
            last.spans.push(span);
        } else {
            out.push(Component { from: span.from, to: span.to, period: p, spans: vec![span] });
        }
    }
    Some(out)
}

fn next_with_residue(from: u64, period: u64, residue: u64) -> Option<u64> {
    let now = from.checked_rem(period)?;
    let extra = if residue >= now { residue - now } else { period - (now - residue) };
    from.checked_add(extra)
}

fn rounded_heap_bytes(raw: u64, minimum: u64, align: u64) -> Option<u64> {
    next_with_residue(raw.max(minimum), align, 0)
}

fn pack_order(c: &[Component], order: &[usize]) -> Option<(Vec<Span>, u64)> {
    let mut taken: Vec<(u64, u64)> = Vec::new();
    let mut moved = Vec::new();
    let mut raw = 0u64;
    for &i in order {
        let extent = c.get(i)?;
        let residue = extent.from % extent.period;
        let size = extent.to.checked_sub(extent.from)?;
        let mut at = residue;
        for &(from, until) in &taken {
            if at.checked_add(size)? <= from {
                break;
            }
            if at < until {
                at = next_with_residue(until, extent.period, residue)?;
            }
        }
        let end = at.checked_add(size)?;
        taken.insert(taken.partition_point(|&(from, _)| from < at), (at, end));
        raw = raw.max(end);
        for span in &extent.spans {
            moved.push(Span {
                from: at.checked_add(span.from.checked_sub(extent.from)?)?,
                to: at.checked_add(span.to.checked_sub(extent.from)?)?,
                member: span.member,
            });
        }
    }
    Some((moved, raw))
}

/// Keep actual heap count, product kind and per-heap size alignment. Return
/// a strict candidate plan, which can be exactly the baseline if all legal
/// options tried are tied. A budget measurement has no selection side effect.
pub(super) fn strict_plan(
    items: &[Item],
    base: &[Vec<Span>],
    heap_alignments: &[u64],
    heap_minimum: u64,
) -> Option<Strict> {
    if base.len() != heap_alignments.len() {
        return None;
    }
    by_member(items, base)?;
    let mut heaps = Vec::new();
    let mut metrics = Vec::new();
    for (spans, &alignment) in base.iter().zip(heap_alignments) {
        let all = components(items, spans.clone())?;
        let old_raw = spans.iter().map(|s| s.to).max().unwrap_or(0);
        let baseline = rounded_heap_bytes(old_raw, heap_minimum, alignment)?;
        let union_raw = all.iter().try_fold(0_u64, |total, c| total.checked_add(c.to - c.from))?;
        let floor = rounded_heap_bytes(union_raw, heap_minimum, alignment)?;
        let mut best = (spans.clone(), baseline);
        let mut order: Vec<_> = (0..all.len()).collect();
        for mode in 0..3 {
            match mode {
                1 => order.sort_by_key(|&i| (Reverse(all[i].period), Reverse(all[i].to - all[i].from), i)),
                2 => order.sort_by_key(|&i| (Reverse(all[i].to - all[i].from), Reverse(all[i].period), i)),
                _ => {}
            }
            let Some((placed, raw)) = pack_order(&all, &order) else { continue };
            let bytes = rounded_heap_bytes(raw, heap_minimum, alignment)?;
            if bytes < best.1 {
                best = (placed, bytes);
            }
        }
        if !(floor <= best.1 && best.1 <= baseline) {
            return None;
        }
        let largest_extent = all.iter().map(|c| c.to - c.from).max().unwrap_or(0);
        metrics.push(HeapMetrics {
            baseline,
            strict: best.1,
            rounded_union_floor: floor,
            components: all.len(),
            largest_extent,
        });
        heaps.push(best.0);
    }
    if overlap_delta(items, base, &heaps)? != OverlapDelta::default() {
        return None;
    }
    Some(Strict { heaps, metrics })
}

#[cfg(test)]
mod tests {
    use super::*;
    const fn item(size: u64, alignment: u64) -> Item { Item { size, alignment, heap: 0 } }
    const fn span(from: u64, to: u64, member: usize) -> Span { Span { from, to, member } }

    #[test]
    fn rigid_component_preserves_chain_and_member_alignment() {
        // A shares with B, B shares with C, A and C are disjoint.
        let items = [item(8, 2), item(8, 4), item(4, 2), item(8, 8)];
        let base = vec![vec![span(10,18,0), span(12,20,1), span(18,22,2), span(32,40,3)]];
        let got = strict_plan(&items, &base, &[8], 8).unwrap();
        assert_eq!(overlap_delta(&items, &base, &got.heaps), Some(OverlapDelta::default()));
        assert_eq!(got.metrics[0], HeapMetrics { baseline: 40, strict: 24, rounded_union_floor: 24, components: 2, largest_extent: 12 });
    }

    #[test]
    fn preserves_separate_heaps_and_rejects_bad_members() {
        let materials = [item(8, 8), Item { size: 2, alignment: 2, heap: 2 }];
        let base = vec![vec![span(8,16,0)], vec![], vec![span(2,4,1)]];
        let got = strict_plan(&materials, &base, &[8; 3], 8).unwrap();
        assert_eq!(got.metrics[0].strict, 8);
        assert_eq!(got.metrics[1].strict, 8); // Existing empty heap minimum.
        assert_eq!(got.heaps[2], base[2]);
        assert!(strict_plan(&materials, &base, &[8; 2], 8).is_none());
        let invalid = vec![vec![span(8,16,0),span(0,8,0)], vec![], vec![span(2,4,1)]];
        assert!(strict_plan(&materials, &invalid, &[8; 3], 8).is_none());
    }

    #[test]
    fn topology_check_detects_loose_new_removed_and_shifted_pairs() {
        let items = [item(8, 1), item(8, 1), item(8, 1), item(8, 1)];
        let base = vec![vec![span(0,8,0), span(2,10,1), span(11,19,2), span(17,25,3)]];
        let moved = vec![vec![span(0,8,0), span(3,11,1), span(9,17,2), span(17,25,3)]];
        assert_eq!(overlap_delta(&items, &base, &moved), Some(OverlapDelta { added: 1, removed: 1, shifted: 1 }));
    }

    #[test]
    fn tied_rounded_bytes_leaves_baseline_untouched() {
        let items = [item(2, 2), item(2, 2)];
        let base = vec![vec![span(2,4,0), span(6,8,1)]];
        let got = strict_plan(&items, &base, &[8], 8).unwrap();
        assert_eq!(got.heaps, base);
        assert_eq!(got.metrics[0].strict, 8);
    }

    #[test]
    fn alignment_residue_prevents_illegal_front_placement() {
        let items = [item(8, 4), item(8, 8)];
        let base = vec![vec![span(4,12,0), span(8,16,1)]];
        let got = strict_plan(&items, &base, &[8], 8).unwrap();
        assert_eq!(got.heaps, base);
        assert_eq!(got.metrics[0], HeapMetrics { baseline: 16, strict: 16, rounded_union_floor: 16, components: 1, largest_extent: 12 });
        assert!(strict_plan(&[item(3,3)], &[vec![span(0,3,0)]], &[8], 8).is_none());
    }
}
