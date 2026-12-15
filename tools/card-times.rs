// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    collections::BTreeMap,
    env,
    fs::File,
    io::{BufRead, BufReader},
};

const TITLE: &str = "the card's time by what ran (LARP_CARD_TIMES), per frame over ";
const HEAVY: &str = "; the heaviest as ms a frame (stretches a frame, the longest stretch in ms): ";
const DRAWS: &str = "; the draws of all pipelines by their last stage's program";
const COMPUTE: &str = " (compute queue)";
const GAP: &str = "between lists";
type Res<T> = Result<T, String>;

#[derive(Debug)]
struct Zone {
    name: String,
    queue: usize,
    ms: f64,
    longest: f64,
    gap: bool,
}
#[derive(Debug)]
struct Report {
    utc: Option<String>,
    frames: u64,
    queue: [f64; 2],
    kinds: [usize; 2],
    skipped: f64,
    zones: Vec<Zone>,
}

fn number(s: &str, what: &str) -> Res<f64> {
    let v: f64 = s.parse().map_err(|_| format!("invalid {what}"))?;
    (v.is_finite() && v >= 0.0)
        .then_some(v)
        .ok_or_else(|| format!("invalid {what}"))
}
fn split<'s>(s: &'s str, separator: &str) -> Res<(&'s str, &'s str)> {
    s.split_once(separator)
        .ok_or_else(|| format!("missing {separator:?}"))
}
fn utc(s: &str) -> Option<String> {
    let s = s.strip_suffix('Z')?;
    let (main, fraction) = s.split_once('.').unwrap_or((s, ""));
    let pattern = b"0000-00-00T00:00:00";
    if main.len() != pattern.len()
        || fraction.len() > 9
        || !fraction.bytes().all(|c| c.is_ascii_digit())
        || !main.bytes().zip(pattern).all(|(v, m)| {
            if *m == b'0' {
                v.is_ascii_digit()
            } else {
                v == *m
            }
        })
    {
        return None;
    }
    Some(format!("{main}.{fraction:0<9}Z"))
}
fn zone(s: &str) -> Res<Zone> {
    let (head, tail) = s.rsplit_once(" (").ok_or("missing zone timing suffix")?;
    let (name, ms) = head.rsplit_once(' ').ok_or("missing zone duration")?;
    let (stretches, longest) = split(
        tail.strip_suffix(')')
            .ok_or("incomplete zone timing suffix")?,
        ", ",
    )?;
    number(stretches, "zone stretches")?;
    let (name, queue) = name
        .strip_suffix(COMPUTE)
        .map_or((name, 0), |name| (name, 1));
    if name.is_empty() {
        return Err("empty zone name".into());
    }
    Ok(Zone {
        name: name.into(),
        ms: number(ms, "zone ms/frame")?,
        longest: number(longest, "longest zone stretch")?,
        queue,
        gap: name == GAP || name.strip_prefix(GAP).is_some_and(|s| s.starts_with(':')),
    })
}
fn parse(line: &str) -> Res<Option<Report>> {
    let Some((prefix, body)) = line.split_once(TITLE) else {
        return Ok(None);
    };
    let (frames, body) = split(body, " frames: graphics queue ")?;
    let frames: u64 = frames
        .parse()
        .ok()
        .filter(|n| *n > 0)
        .ok_or("invalid frame count")?;
    let (g, body) = split(body, " ms in ")?;
    let (g_kinds, body) = split(body, " kinds, compute queue ")?;
    let (c, body) = split(body, " ms in ")?;
    let (c_kinds, body) = split(body, " kinds, ")?;
    let (skip, body) = split(body, " marks not taken (list full)")?;
    let body = body.strip_prefix(HEAVY).ok_or("missing top-40 section")?;
    let (body, draws) = split(body, DRAWS)?;
    let (_, draws) = split(draws, "the heaviest thirty of ")?;
    let (draw_count, _) = split(draws, " as ms a frame:")?;
    draw_count
        .parse::<usize>()
        .map_err(|_| "invalid draw aggregate count")?;
    let zones = if body.is_empty() {
        vec![]
    } else {
        body.split("; ").map(zone).collect::<Res<Vec<_>>>()?
    };
    if zones.len() > 40 {
        return Err("more than 40 named rows".into());
    }
    let kinds = [
        g_kinds
            .parse()
            .map_err(|_| "invalid graphics queue kinds")?,
        c_kinds.parse().map_err(|_| "invalid compute queue kinds")?,
    ];
    Ok(Some(Report {
        utc: prefix.split_whitespace().next().and_then(utc),
        frames,
        queue: [number(g, "graphics total")?, number(c, "compute total")?],
        kinds,
        skipped: number(skip, "skipped marks")?,
        zones,
    }))
}
#[derive(Default)]
struct Agg {
    windows: usize,
    frames: u64,
    sum_ms: f64,
    queue_ms: f64,
    longest: f64,
    counted: usize,
}
fn summarize(reports: &[Report]) -> Res<String> {
    use std::fmt::Write as _;
    let mut ranked = BTreeMap::<(usize, bool, &str), Agg>::new();
    let mut totals: [Agg; 2] = Default::default();
    let mut skip_weighted = 0.0;
    let mut nframes = 0;
    for report in reports {
        nframes += report.frames;
        skip_weighted += report.skipped * report.frames as f64;
        for (q, v) in totals.iter_mut().enumerate() {
            if report.kinds[q] == 0 {
                continue;
            }
            v.windows += 1;
            v.frames += report.frames;
            v.sum_ms += report.queue[q] * report.frames as f64;
        }
        let mut window = BTreeMap::<(usize, bool, &str), (f64, f64)>::new();
        for z in &report.zones {
            let item = window.entry((z.queue, z.gap, z.name.as_str())).or_default();
            item.0 += z.ms;
            item.1 = item.1.max(z.longest);
        }
        for (key, (ms, max)) in window {
            let (q, gap, _) = key;
            if report.kinds[q] == 0 || (ms == 0.0 && max == 0.0) {
                continue;
            }
            let a = ranked.entry(key).or_default();
            a.windows += 1;
            a.frames += report.frames;
            a.sum_ms += ms * report.frames as f64;
            a.longest = a.longest.max(max);
            if !gap && report.queue[q] > 0.0 {
                a.counted += 1;
                a.queue_ms += report.queue[q] * report.frames as f64;
            }
        }
    }
    if !ranked.keys().any(|k| !k.1) {
        return Err("no actual positive-duration top-40 GPU work samples (empty timing, gaps only, or filtered range)".into());
    }
    let mut out = String::new();
    writeln!(
        out,
        "{} reports, {} reported frames; skipped marks ≈ {:.2}/frame",
        reports.len(),
        nframes,
        skip_weighted / nframes as f64
    )
    .unwrap();
    writeln!(out, "Approximate rounded per-queue time, not frame-wall time or whole-GPU percentages. Queues overlap; top-40 omissions are unknown. Gaps can overlap and are excluded from work shares.").unwrap();
    for (q, total) in totals.iter().enumerate() {
        let qname = ["graphics", "compute"][q];
        if total.frames == 0 {
            writeln!(out, "{qname}: no timed windows").unwrap();
            continue;
        }
        writeln!(
            out,
            "{qname}: ≈ {:.3} timed ms/reported frame, {} windows, {} frames",
            total.sum_ms / total.frames as f64,
            total.windows,
            total.frames
        )
        .unwrap();
        for (gap, title) in [(false, "work"), (true, "gaps, overlapping")] {
            let mut rows: Vec<_> = ranked
                .iter()
                .filter(|((queue, is_gap, _), _)| *queue == q && *is_gap == gap)
                .collect();
            rows.sort_by(|a, b| {
                let key = |a: &Agg| (a.windows >= 2, a.sum_ms / total.frames as f64);
                let (ar, av) = key(a.1);
                let (br, bv) = key(b.1);
                br.cmp(&ar)
                    .then_with(|| bv.total_cmp(&av))
                    .then_with(|| a.0.2.cmp(b.0.2))
            });
            if rows.is_empty() {
                continue;
            }
            writeln!(out, "  {title}:").unwrap();
            for ((_, _, name), a) in rows.into_iter().take(15) {
                let approx = if a.counted == a.windows && a.queue_ms > 0.0 {
                    format!(
                        "{:.1}% of same-queue timed work (visible windows)",
                        100.0 * a.sum_ms / a.queue_ms
                    )
                } else {
                    "-".into()
                };
                writeln!(out, "    {:>6.3} ms seen/frame | {:>6.3} ms across queue windows (missing = 0 for ranking only) | {}/{} windows | max {:.3} ms | {approx} | {name}",
                    a.sum_ms / a.frames as f64, a.sum_ms / total.frames as f64, a.windows, total.windows, a.longest).unwrap();
            }
        }
    }
    let attributable = |key: &(usize, bool, &str)| {
        !key.1
            && !matches!(
                key.2,
                "list start, before a draw or dispatch" | "draws" | "dispatches"
            )
    };
    if !ranked.keys().any(attributable) {
        writeln!(
            out,
            "No attributed shader or pass candidate; work samples were only generic marks."
        )
        .unwrap();
    }
    if !ranked
        .iter()
        .any(|(key, agg)| attributable(key) && agg.windows >= 2)
    {
        writeln!(
            out,
            "No recurring work zone found (requires at least two visible report windows)."
        )
        .unwrap();
    }
    Ok(out)
}

fn run() -> Res<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    if args.len() != 1 && args.len() != 3 {
        return Err(
            "usage: card-times RUN_LOG [UTC_FROM UTC_TO] (ISO-8601 Z, whole report intervals only)"
                .into(),
        );
    }
    let bounds = if args.len() == 3 {
        let a = utc(&args[1]).ok_or("invalid UTC_FROM")?;
        let b = utc(&args[2]).ok_or("invalid UTC_TO")?;
        if a >= b {
            return Err("UTC_FROM must precede UTC_TO".into());
        }
        Some((a, b))
    } else {
        None
    };
    let path = &args[0];
    let mut reports = Vec::new();
    let mut prev = None::<String>;
    let mut excluded = 0;
    for (idx, line) in BufReader::new(File::open(path).map_err(|e| e.to_string())?)
        .lines()
        .enumerate()
    {
        let line = line.map_err(|e| e.to_string())?;
        let Some(report) = parse(&line).map_err(|e| format!("line {}: {e}", idx + 1))? else {
            continue;
        };
        let include = if let Some((lo, hi)) = &bounds {
            let end = report
                .utc
                .as_ref()
                .ok_or("report missing RFC3339 timestamp")?;
            if prev.as_ref().is_some_and(|start| start >= end) {
                return Err("report timestamps not increasing".into());
            }
            let include = prev.as_ref().is_some_and(|start| start >= lo && end <= hi);
            prev = Some(end.clone());
            include
        } else {
            true
        };
        if include {
            reports.push(report);
        } else {
            excluded += 1;
        }
    }
    if excluded > 0 {
        eprintln!("{excluded} report(s) excluded: incomplete or outside UTC bounds");
    }
    print!("{}", summarize(&reports)?);
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn line(timestamp: &str, frames: u64, g: f64, c: f64, heavy: &str) -> String {
        format!(
            "{timestamp}  INFO larp_gpu::cardzones: {TITLE}{frames} frames: graphics queue {g:.2} ms in 2 kinds, compute queue {c:.2} ms in 1 kinds, 0.1 marks not taken (list full){HEAVY}{heavy}{DRAWS} (the pixel program where there is one), the heaviest thirty of 2 as ms a frame: pixel (61) 2.113; pixel (20) 0.125"
        )
    }
    #[test]
    fn exact_format_labels_compute_gaps_and_keeps_parentheses() {
        let r = parse(&line("2030-01-02T03:04:12.123Z", 120, 10.1, 3.2,
            "between lists: a list the queue had and not begun, after RT (sample) 5.120 (2.0, 7.000); layer: AMD RCAS sharpening of DLSS's picture 2.125 (1.0, 3.004); dispatch compute (0xabcd) (compute queue) 1.500 (1.5, 2.000)")).unwrap().unwrap();
        assert_eq!(r.utc.as_deref(), Some("2030-01-02T03:04:12.123000000Z"));
        assert_eq!(r.frames, 120);
        assert!(r.zones[0].gap);
        assert_eq!(r.zones[2].name, "dispatch compute (0xabcd)");
        assert_eq!(r.zones[2].queue, 1);
    }
    #[test]
    fn report_weighted_and_compute_shares_not_graphics() {
        let a = parse(&line("2030-01-02T03:04:12Z", 120, 10.0, 2.0,
            "RCAS 2.000 (1.0, 3.000); dispatch (compute queue) 1.000 (1.0, 1.000); between lists 0.800 (1.0, 3.000)")).unwrap().unwrap();
        let b = parse(&line("2030-01-02T03:04:17Z", 60, 16.0, 4.0,
            "RCAS 4.000 (1.0, 5.000); dispatch (compute queue) 2.000 (1.0, 3.000); pixel x 0.500 (1.0, 0.500)")).unwrap().unwrap();
        let report = summarize(&[a, b]).unwrap();
        assert!(report.contains("2.667 ms seen/frame"), "{report}");
        assert!(
            report.contains("22.2% of same-queue timed work (visible windows) | RCAS"),
            "{report}"
        );
        assert!(
            report.contains("50.0% of same-queue timed work (visible windows) | dispatch"),
            "{report}"
        );
        assert!(
            report.contains("gaps, overlapping")
                && !report.contains("timed work (visible windows) | between lists")
        );
    }
    #[test]
    fn no_work_rejected_and_truncated_section_error() {
        let gap = parse(&line(
            "2030-01-02T03:04:12Z",
            60,
            0.0,
            0.0,
            "between lists 5.100 (1.0, 8.000)",
        ))
        .unwrap()
        .unwrap();
        assert!(summarize(&[gap]).is_err());
        assert!(parse(&format!("Time INFO {TITLE}12 frames: graphics queue 1.0")).is_err());
        assert!(
            parse("the time submissions stood sent and not begun (LARP_CARD_TIMES), per frame")
                .unwrap()
                .is_none()
        );
    }
    #[test]
    fn normalize_utc_for_bounds() {
        assert!(utc("2030-01-02T03:04:12Z").unwrap() < utc("2030-01-02T03:04:12.001Z").unwrap());
        assert!(utc("2030-01-02T03:04:12.001+00:00").is_none());
    }
}
