// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    env,
    fs::File,
    io::{BufRead, BufReader},
};

const MARK: &str = "the copy queue per frame: copies sent (MB) of the fed graphics heap ";
const LABELS: [&str; 4] = [
    "fed graphics heap",
    "buffer objects",
    "taken buffers",
    "pieces",
];
type Result<T> = std::result::Result<T, String>;

#[derive(Debug)]
struct Row {
    time: Option<String>,
    values: [f64; 12],
}

fn take<'a>(s: &mut &'a str, delim: &str) -> Result<&'a str> {
    let (a, b) = s
        .split_once(delim)
        .ok_or_else(|| format!("missing {delim:?}"))?;
    *s = b;
    Ok(a)
}
fn number(s: &str) -> Result<f64> {
    let n: f64 = s
        .parse()
        .map_err(|_| format!("invalid report number {s:?}"))?;
    if n.is_finite() && n >= 0.0 {
        Ok(n)
    } else {
        Err(format!("invalid report number {s:?}"))
    }
}
fn utc(s: &str) -> Option<String> {
    let s = s.strip_suffix('Z')?;
    let (d, ns) = s.split_once('.').unwrap_or((s, ""));
    let pattern = b"0000-00-00T00:00:00";
    if d.len() != pattern.len()
        || !d.bytes().zip(pattern).all(|(a, b)| {
            if *b == b'0' {
                a.is_ascii_digit()
            } else {
                a == *b
            }
        })
        || ns.len() > 9
        || !ns.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some(format!("{d}.{ns:0<9}Z"))
}
fn parse(line: &str) -> Result<Option<Row>> {
    let Some((head, mut rest)) = line.split_once(MARK) else {
        return Ok(None);
    };
    let mut values = [0.0; 12];
    for (class, tail) in [
        "), of buffer objects ",
        "), of taken buffers ",
        "), of pieces ",
        "); ",
    ]
    .into_iter()
    .enumerate()
    {
        values[2 * class] = number(take(&mut rest, " (")?)?;
        values[2 * class + 1] = number(take(&mut rest, tail)?)?;
    }
    for (i, tail) in [
        " lists, ",
        " fence signals; host submissions put behind it ",
        ", of them ",
        " it had not reached",
    ]
    .into_iter()
    .enumerate()
    {
        values[8 + i] = number(take(&mut rest, tail)?)?;
    }
    if !rest.trim().is_empty() {
        return Err("unexpected trailing text".into());
    }
    Ok(Some(Row {
        time: head.split_whitespace().next().and_then(utc),
        values,
    }))
}

#[derive(Default)]
struct Averages {
    n: usize,
    excluded: usize,
    split_wait_counter_windows: usize,
    sum: [f64; 12],
    min_sum: [f64; 12],
    max_sum: [f64; 12],
    first: Option<String>,
    last: Option<String>,
}
fn collect(read: impl BufRead, bounds: Option<(String, String)>) -> Result<Averages> {
    let mut prev = None::<String>;
    let mut sums = Averages::default();
    for (i, line) in read.lines().enumerate() {
        let line = line.map_err(|e| e.to_string())?;
        let Some(row) = parse(&line).map_err(|e| format!("line {}: {e}", i + 1))? else {
            continue;
        };
        let use_row = if let Some((lo, hi)) = &bounds {
            let time = row.time.as_ref().ok_or_else(|| {
                format!(
                    "line {}: UTC bounds require RFC3339 Z run.log prefix",
                    i + 1
                )
            })?;
            if prev.as_ref().is_some_and(|p| p >= time) {
                return Err(format!(
                    "line {}: copy report times are not strictly increasing",
                    i + 1
                ));
            }
            prev.as_ref().is_some_and(|p| p >= lo && time <= hi)
        } else {
            true
        };
        if use_row {
            if row.values[11] > row.values[10] {
                sums.split_wait_counter_windows += 1;
            }
            if sums.n == 0 {
                sums.first = row.time.clone();
            }
            sums.last = row.time.clone();
            for (j, v) in row.values.into_iter().enumerate() {
                sums.sum[j] += v;
                sums.max_sum[j] = v.max(sums.max_sum[j]);
                sums.min_sum[j] = if sums.n == 0 {
                    v
                } else {
                    v.min(sums.min_sum[j])
                };
            }
            sums.n += 1;
        } else {
            sums.excluded += 1;
        }
        prev = row.time;
    }
    if sums.n == 0 {
        return Err("no matching copy queue reports (probe off, all zero/suppressed, or no complete bounded window)".into());
    }
    Ok(sums)
}

fn run() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let (file, bounds) = match &args[..] {
        [file] => (file, None),
        [file, a, b] => {
            let lo = utc(a).ok_or("invalid UTC_FROM")?;
            let hi = utc(b).ok_or("invalid UTC_TO")?;
            if lo >= hi {
                return Err("UTC_FROM must precede UTC_TO".into());
            }
            (file, Some((lo, hi)))
        }
        _ => return Err(
            "usage: copy-queue RUN_LOG [UTC_FROM UTC_TO] (ISO-8601 Z, whole report intervals only)"
                .into(),
        ),
    };
    let s = collect(
        BufReader::new(File::open(file).map_err(|e| e.to_string())?),
        bounds,
    )?;
    let mean = s.sum.map(|v| v / s.n as f64);
    if s.excluded > 0 {
        println!(
            "{} report(s) excluded: first/partial or outside UTC bounds.",
            s.excluded
        );
    }
    println!(
        "{} emitted windows, report endpoints {} to {}; unweighted means of rounded per-frame values.",
        s.n,
        s.first.as_deref().unwrap_or("unknown"),
        s.last.as_deref().unwrap_or("unknown")
    );
    println!(
        "All-zero windows are suppressed by the source; no frame count for these ~1s rows. MB = 1,000,000 bytes."
    );
    println!(
        "{:<24}\t{:>17}\t{:>17}",
        "copy class", "copies/frame", "MB/frame"
    );
    for (i, label) in LABELS.into_iter().enumerate() {
        println!(
            "{label:<24}\t{:17.3}\t{:17.3}",
            mean[2 * i],
            mean[2 * i + 1]
        );
    }
    println!(
        "{:<24}\t{:17.3}\t{:17.3}",
        "all classes",
        (0..4).map(|i| mean[2 * i]).sum::<f64>(),
        (0..4).map(|i| mean[2 * i + 1]).sum::<f64>()
    );
    for (i, label) in [
        "lists sent",
        "fence signals",
        "host submissions put behind copy queue",
        "of those, copy fence not yet reached",
    ]
    .into_iter()
    .enumerate()
    {
        let j = 8 + i;
        println!(
            "{label}: {:.3}/frame (emitted window range {:.1}–{:.1})",
            mean[j], s.min_sum[j], s.max_sum[j]
        );
    }
    if s.split_wait_counter_windows > 0 {
        println!(
            "{} emitted window(s) have not-reached > placed-behind; counters are individually incremented/drained, so a concurrent boundary can split events.",
            s.split_wait_counter_windows
        );
    }
    println!(
        "Submission dependency counts are not GPU/CPU wait durations; don't infer stalls from counts alone."
    );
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
    use std::io::Cursor;
    fn line(t: &str, scale: u8) -> String {
        let x = f64::from(scale);
        format!(
            "{t}  INFO larp_gpu::host: {MARK}{:.1} ({:.2}), of buffer objects {:.1} ({:.2}), of taken buffers {:.1} ({:.2}), of pieces {:.1} ({:.2}); {:.1} lists, {:.1} fence signals; host submissions put behind it {:.1}, of them {:.1} it had not reached\n",
            x * 20.0,
            x * 2.08,
            x * 3.0,
            x * 0.49,
            x * 5.0,
            x * 0.12,
            x * 10.0,
            x * 3.04,
            x * 1.5,
            x * 2.1,
            x * 1.8,
            x * 0.6
        )
    }
    const T1: &str = "2030-01-02T03:04:01Z";
    const T2: &str = "2030-01-02T03:04:02Z";
    const T3: &str = "2030-01-02T03:04:03Z";
    const T4: &str = "2030-01-02T03:04:04Z";
    #[test]
    fn exact_format_includes_count_and_decimal_mb_all_four_classes() {
        let r = parse(&line(T1, 1)).unwrap().unwrap();
        assert_eq!(
            r.values,
            [20., 2.08, 3., 0.49, 5., 0.12, 10., 3.04, 1.5, 2.1, 1.8, 0.6]
        );
    }
    #[test]
    fn bounded_windows_exclude_first_and_partial_ignore_unrelated_frame_count() {
        let s = format!(
            "{}{}times between presents over 177 frames\n{}{}",
            line(T1, 24),
            line(T2, 30),
            line(T3, 1),
            line(T4, 2)
        );
        let b = Some((utc(T2).unwrap(), utc(T4).unwrap()));
        let r = collect(Cursor::new(s), b).unwrap();
        assert_eq!(r.n, 2);
        assert_eq!(r.excluded, 2);
        assert_eq!(r.sum[0] / r.n as f64, 30.);
        assert_eq!(r.first, utc(T3));
    }
    #[test]
    fn missing_malformed_or_reversed_fails_closed() {
        assert!(collect(Cursor::new("an unrelated report"), None).is_err());
        assert!(parse(&format!("t INFO {MARK}4.1 (0.03), of buffer objects")).is_err());
        let s = format!("{}{}", line(T2, 1), line(T1, 1));
        assert!(collect(Cursor::new(s), Some((utc(T1).unwrap(), utc(T3).unwrap()))).is_err());
    }
    #[test]
    fn boundary_split_counters_flag_without_rejection() {
        let s = line(T1, 1).replace("of them 0.6", "of them 2.0");
        let sum = collect(Cursor::new(s), None).unwrap();
        assert_eq!(sum.split_wait_counter_windows, 1);
    }
    #[test]
    fn utc_normalizes_fraction_for_boundary_order() {
        assert!(utc(T1).unwrap() < utc("2030-01-02T03:04:01.100Z").unwrap());
        assert!(utc("Jan 02 03:04:01").is_none());
    }
}
