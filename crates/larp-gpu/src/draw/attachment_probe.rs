//! Bounded CPU-side attachment metadata for two measured draw pairs.
//! No resource contents, logged addresses, queue, descriptor, or phase changes.
use std::sync::OnceLock;

use super::{DEPTH_READ, DEPTH_WRITE, HostPipeline, State};
use crate::descriptor::RtvRecord;

mod policy;

static FIRST: OnceLock<Option<u64>> = OnceLock::new();
static BUDGETS: [policy::Budget; 2] = [const { policy::Budget::new() }; 2];

fn attachment(view: &RtvRecord, bound: bool) -> String {
    let raw_title_view_format = view.raw_title_view_format();
    let resource = policy::read_if_bound(bound, || {
        // The helper releases the registry lock before returning the pin.
        // This is the live texture at the address, not proof of identity if
        // the title address was recycled since the view was recorded.
        let held = crate::resource::held_texture(view.resource as usize)?;
        crate::resource::existing_attachment_desc(&held)
    });
    match resource {
        Some(desc) => format!(
            "resource={}x{}x{} mips={} samples={} format={} raw_title_view_format={raw_title_view_format:?}",
            desc.Width,
            desc.Height,
            desc.DepthOrArraySize,
            desc.MipLevels,
            desc.SampleDesc.Count,
            desc.Format.0
        ),
        None => {
            format!(
                "resource=unbound_unpinned_or_not_materialized raw_title_view_format={raw_title_view_format:?}"
            )
        }
    }
}

#[inline]
pub(super) fn note(state: &State, p: &HostPipeline) {
    if !p.mesh {
        return;
    }
    let Some(first) = *FIRST.get_or_init(|| {
        policy::first_frame(
            std::env::var("LARP_PASS_ATTACHMENT_PROBE").ok().as_deref(),
            std::env::var("LARP_PASS_ATTACHMENT_FIRST_FRAME").as_deref(),
        )
    }) else {
        return;
    };
    let [a, b] = p.stages.as_slice() else {
        return;
    };
    let Some(pair) = policy::pair([
        (a.shader.stage, a.shader.hash.as_str()),
        (b.shader.stage, b.shader.hash.as_str()),
    ]) else {
        return;
    };
    let frame = crate::frame::current();
    if let Some(sample) = BUDGETS[pair].take(frame, first) {
        report(state, pair, sample, frame);
    }
}

#[cold]
#[inline(never)]
fn report(state: &State, pair: usize, sample: usize, frame: u64) {
    const MAX_METADATA_TARGETS: usize = 8;
    let (mesh, pixel) = policy::PAIRS[pair];
    // This is the sequence of recorded descriptions, not a reconstruction
    // of slots lost to a missing/unrepresentable view. Host slot count may
    // include typed nulls; live target count excludes those.
    let rtvs: Vec<_> = state
        .target_views
        .iter()
        .take(MAX_METADATA_TARGETS)
        .map(|view| attachment(view, state.targets.contains(&(view.resource as usize))))
        .collect();
    let dsv = state.depth_view.as_ref().map(|view| {
        attachment(
            view,
            state.depth != 0 && state.depth == view.resource as usize,
        )
    });
    let dsv_layout = if state.depth == 0 {
        "no_host_dsv"
    } else {
        match state.depth_state {
            DEPTH_READ => "read_only_layout",
            DEPTH_WRITE => "write_allowed_layout",
            _ => "unknown",
        }
    };
    tracing::info!(
        mesh,
        pixel,
        sample,
        title_frame_hint = frame,
        title_phase = "unknown",
        rtv_requested = state.target_handles.len(),
        rtv_recorded = state.target_views.len(),
        rtv_host_slots = state.scratch.rtvs.len(),
        rtv_live = state.targets.len(),
        rtv_metadata_truncated = state.target_views.len() > MAX_METADATA_TARGETS,
        rtv_records = ?rtvs,
        dsv_bound = state.depth != 0,
        dsv_layout,
        dsv_record = ?dsv,
        "draw attachment probe: successful bind metadata (LARP_PASS_ATTACHMENT_PROBE)"
    );
}
