//! Low-rate probe after the first successful NR evaluation. Setting
//! `LARP_NR_EARLY_MEM_PROBE=1` samples title frames for <30 s, at most
//! once a second; `90` samples for <90 s, at most once every two seconds.
//! Neither mode samples a stall with no title frames.
mod early_nr_clock;

use std::sync::atomic::Ordering;
use std::time::Instant;

use crate::hostmem::{Place, Pool};

static GATE: early_nr_clock::Gate = early_nr_clock::Gate::new();

pub(in crate::cardmem) fn arm_after_first_nr() {
    // The existing first-success log's Once is the sole caller.
    if let Some(policy) = early_nr_clock::Policy::of(std::env::var_os("LARP_NR_EARLY_MEM_PROBE").as_deref()) {
        GATE.arm(Instant::now(), policy);
    }
}

#[inline]
pub(in crate::cardmem) fn title_frame() {
    if let Some(ticket) = GATE.take(Instant::now) {
        sample(ticket);
    }
}

#[cold]
fn sample(ticket: early_nr_clock::Ticket) {
    // Not under the NR state/presenter lock or the memory pressure lock.
    // GPU queries and the allocator read happen only after the gate lock
    // has been released. These are adjacent snapshots, not transactions.
    let groups = crate::host::host().and_then(|host| host.video_memory_groups());
    let a = crate::hostmem::now();
    // Read existing counters without resetting them. The window gauge is
    // requested logical bytes (it can include in-progress allocation); the
    // others are lifetime events and scratch bytes requested at creation.
    // These are neither physical resident bytes nor NVIDIA VA-map events.
    let [window_live, window_made, window_spill_for_room, window_shader_writes] =
        crate::shadow::MAPPED.each_ref().map(|n| n.load(Ordering::Relaxed));
    let [scratch_made, scratch_bytes] =
        crate::host::SCRATCH_ON_CARD.each_ref().map(|n| n.load(Ordering::Relaxed));
    // Separately charged subset of Copies. These are book/lease gauges,
    // not another pool or an amount available to reclaim.
    let (copy_slab_granules, [copy_slab_card, copy_slab_pc]) = crate::ownedslab::pressure_probe();
    let asked = super::ASKED.load(Ordering::Relaxed);
    let effective = groups.map(|[local, _]| if asked == 0 { local[0] } else { local[0].min(asked) });
    let mb = |bytes: u64| bytes >> 20;
    let pool = |p: Pool, place: Place| mb(a.pools[p as usize][place as usize]);
    let card = Place::Card;
    let pc = Place::Pc;
    let (early_undrained_objects, early_undrained_objects_process_high) = crate::texevents::early_undrained();
    #[cfg(feature = "early-mip-probe")]
    tracing::info!(
        seq = ticket.seq,
        elapsed_ms = ticket.elapsed.as_millis() as u64,
        early_undrained_piece_bytes = ?crate::texevents::early_undrained_piece_bytes(),
        "early post-NR mip byte envelope (not first demand or residency)",
    );
    tracing::info!(
        seq = ticket.seq,
        elapsed_ms = ticket.elapsed.as_millis() as u64,
        early_undrained_objects,
        early_undrained_objects_process_high,
        dxgi_local_budget_mib = ?groups.map(|x| mb(x[0][0])),
        dxgi_local_used_mib = ?groups.map(|x| mb(x[0][1])),
        dxgi_nonlocal_budget_mib = ?groups.map(|x| mb(x[1][0])),
        dxgi_nonlocal_used_mib = ?groups.map(|x| mb(x[1][1])),
        policy_budget_mib = ?effective.map(mb),
        tracked_card_mib = mb(a.total(card)),
        tracked_pc_mib = mb(a.total(pc)),
        tracked_card_heap_free_mib = mb(a.free[card as usize]),
        tracked_card_streamed_heap_free_mib = mb(a.streamed_free),
        tracked_card_kept_mips_mib = mb(crate::mips::kept_bytes()),
        tracked_card_copies_mib = pool(Pool::Copies, card),
        tracked_pc_copies_mib = pool(Pool::Copies, pc),
        tracked_card_geometry_mib = pool(Pool::Geometry, card),
        tracked_pc_geometry_mib = pool(Pool::Geometry, pc),
        tracked_card_alias_mib = pool(Pool::AliasPool, card),
        tracked_card_rt_mib = pool(Pool::RayTracing, card),
        tracked_card_textures_mib = pool(Pool::Textures, card),
        tracked_card_streamed_mib = pool(Pool::Streamed, card),
        tracked_card_fg_mib = pool(Pool::FrameGen, card),
        d3d12_options16_gpu_upload_usable = ?crate::host::cached_card_mapped_supported(),
        gpu_upload_window_live_logical_bytes = window_live,
        gpu_upload_window_created_lifetime = window_made,
        gpu_upload_window_room_spills_lifetime = window_spill_for_room,
        gpu_upload_window_shader_write_declarations_lifetime = window_shader_writes,
        gpu_upload_scratch_created_lifetime = scratch_made,
        gpu_upload_scratch_requested_bytes_lifetime = scratch_bytes,
        copy_slab_granules = ?copy_slab_granules,
        copy_slab_card = ?copy_slab_card,
        copy_slab_pc = ?copy_slab_pc,
        "early post-NR memory sample; DXGI process and layer accounting, not NVML or dedicated NGX bytes",
    );
}
