use std::{
    env,
    fs::File,
    io::{BufRead, BufReader},
    path::Path,
};

type R<T> = Result<T, String>;
#[derive(Clone, Copy, Debug)]
struct Origin {
    lo: i128,
    hi: i128,
    drift_ppm: i128,
}
#[derive(Clone, Copy, Debug)]
struct Window {
    begin: i128,
    end: i128,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Membership {
    Inside,
    Outside,
    Ambiguous,
}
impl Origin {
    fn bounds(&self, elapsed: i128) -> (i128, i128) {
        let drift = (elapsed.abs() * self.drift_ppm + 999_999) / 1_000_000;
        (self.lo + elapsed - drift, self.hi + elapsed + drift)
    }
}
impl Window {
    fn membership(&self, o: Origin, p: Sample) -> Membership {
        // Count only frames with the whole reported interval in [begin, end).
        let (start_lo, start_hi) = o.bounds(p.elapsed - p.frametime_ns);
        let (end_lo, end_hi) = o.bounds(p.elapsed);
        if start_lo >= self.begin && end_hi < self.end {
            return Membership::Inside;
        }
        // Use the same origin for both ends; a frame wider than the window
        // is not ambiguous merely because its boundaries can each fit alone.
        let first_possible_origin = o.lo.max(self.begin - (start_hi - o.hi));
        let last_possible_origin = o.hi.min((self.end - 1) - (end_lo - o.lo));
        if first_possible_origin <= last_possible_origin {
            Membership::Ambiguous
        } else {
            Membership::Outside
        }
    }
}
#[derive(Clone, Copy, Debug)]
struct Sample {
    elapsed: i128,
    frametime_ns: i128,
    frametime_ms: f64,
}

fn dec(t: &str, name: &str) -> R<i128> {
    let v = t.parse::<i128>().map_err(|_| format!("invalid {name}"))?;
    if v < 0 || v > i64::MAX.into() {
        return Err(format!("{name} outside nonnegative i64 range"));
    }
    Ok(v)
}
fn parse<Rd: BufRead>(read: Rd) -> R<Vec<Sample>> {
    let mut lines = read.lines();
    for _ in 0..2 {
        let _ = lines
            .next()
            .ok_or("missing MangoHud system metadata")?
            .map_err(|e| e.to_string())?;
    }
    let hdr = lines
        .next()
        .ok_or("missing MangoHud CSV header")?
        .map_err(|e| e.to_string())?;
    let fields = hdr.split(',').collect::<Vec<_>>();
    let index = |name| -> R<usize> {
        let matching = fields
            .iter()
            .enumerate()
            .filter(|(_, s)| **s == name)
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        if matching.len() != 1 {
            return Err(format!("expected one {name} header"));
        }
        Ok(matching[0])
    };
    let elapsed = index("elapsed")?;
    let frametime = index("frametime")?;
    let fps = index("fps")?;
    let mut ss: Vec<Sample> = Vec::new();
    for (i, l) in lines.enumerate() {
        let l = l.map_err(|e| e.to_string())?;
        let row = || -> R<Sample> {
            let cells = l.split(',').collect::<Vec<_>>();
            if cells.len() != fields.len() {
                return Err("wrong column count (partial or corrupt line)".into());
            }
            let nt = dec(cells[elapsed], "elapsed ns")?;
            if ss.last().is_some_and(|last| last.elapsed >= nt) {
                return Err("elapsed clock not strictly increasing".into());
            }
            let ft = cells[frametime]
                .parse::<f64>()
                .map_err(|_| "invalid frametime ms")?;
            if !(ft > 0.0 && ft <= 60_000.0) {
                return Err("frametime ms out of range".into());
            }
            let fps_v = cells[fps].parse::<f64>().map_err(|_| "invalid FPS")?;
            if !(fps_v > 0.0 && (fps_v * ft / 1000.0 - 1.0).abs() <= 0.01) {
                return Err(
                    "expected per-frame log_interval=0 with FPS × frametime(ms) ≈ 1000".into(),
                );
            }
            Ok(Sample {
                elapsed: nt,
                frametime_ns: (ft * 1_000_000.0).ceil() as i128,
                frametime_ms: ft,
            })
        };
        ss.push(row().map_err(|e| format!("MangoHud CSV line {}: {e}", i + 4))?);
    }
    if ss.is_empty() {
        return Err("no complete frame samples".into());
    }
    Ok(ss)
}

fn run(argv: &[String]) -> R<()> {
    let (raw, args) = if argv.first().is_some_and(|s| s == "--raw") {
        (true, &argv[1..])
    } else {
        (false, argv)
    };
    if args.len() != if raw { 5 } else { 6 } {
        return Err("usage: mango-window CSV ORIGIN_LO_UNIX_NS ORIGIN_HI_UNIX_NS WINDOW_BEGIN_UNIX_NS WINDOW_END_UNIX_NS RAW_WALL_DRIFT_PPM\n       mango-window --raw CSV ORIGIN_LO_RAW_NS ORIGIN_HI_RAW_NS WINDOW_BEGIN_RAW_NS WINDOW_END_RAW_NS".into());
    }
    let origin = Origin {
        lo: dec(&args[1], "origin lower bound")?,
        hi: dec(&args[2], "origin upper bound")?,
        drift_ppm: if raw {
            0
        } else {
            dec(&args[5], "raw-wall ppm bound")?
        },
    };
    let window = Window {
        begin: dec(&args[3], "window begin")?,
        end: dec(&args[4], "window end")?,
    };
    if origin.lo > origin.hi || window.begin >= window.end || origin.drift_ppm > 10_000 {
        return Err("origin/window bounds are reversed or ppm exceeds 10000".into());
    }
    let path = Path::new(&args[0]);
    let samples = parse(BufReader::new(File::open(path).map_err(|e| e.to_string())?))?;
    let mut safe = Vec::with_capacity(samples.len());
    let mut possible = 0usize;
    for s in &samples {
        match window.membership(origin, *s) {
            Membership::Inside => safe.push(s.frametime_ms),
            Membership::Ambiguous => possible += 1,
            Membership::Outside => {}
        }
    }
    let pos = safe.len();
    let last = samples.last().unwrap().elapsed;
    let domain = if raw { "raw" } else { "unix" };
    print!(
        r#"{{"rows_total":{},"elapsed_clock":"CLOCK_MONOTONIC_RAW ns","origin_lo_{domain}_ns":{},"origin_hi_{domain}_ns":{},"raw_wall_max_ppm":{},"last_elapsed_ns":{},"window_begin_{domain}_ns":{},"window_end_{domain}_ns":{},"safe_rows":{},"boundary_ambiguous_rows":{}"#,
        samples.len(),
        origin.lo,
        origin.hi,
        origin.drift_ppm,
        last,
        window.begin,
        window.end,
        pos,
        possible
    );
    if pos != 0 {
        safe.sort_by(f64::total_cmp);
        let full = safe.iter().sum::<f64>();
        let tail = pos.div_ceil(100);
        let slow = safe[pos - tail..].iter().sum::<f64>();
        let p95 = safe[(pos * 95).div_ceil(100) - 1];
        print!(
            r#","present_avg_fps":{:.3},"present_1pct_tail_mean_fps":{:.3},"present_p95_ms":{:.3}"#,
            1000.0 * pos as f64 / full,
            1000.0 * tail as f64 / slow,
            p95
        );
    }
    println!("}}");
    Ok(())
}
fn main() {
    if let Err(e) = run(&env::args().skip(1).collect::<Vec<_>>()) {
        eprintln!("{e}");
        std::process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    fn s(e: i128, f: i128) -> Sample {
        Sample {
            elapsed: e,
            frametime_ns: f,
            frametime_ms: f as f64 / 1e6,
        }
    }
    #[test]
    fn only_definite_frame_overlap_is_included() {
        let o = Origin {
            lo: 30,
            hi: 50,
            drift_ppm: 0,
        };
        let w = Window {
            begin: 100,
            end: 221,
        };
        assert_eq!(w.membership(o, s(90, 20)), Membership::Inside);
        assert_eq!(w.membership(o, s(89, 20)), Membership::Ambiguous);
        assert_eq!(w.membership(o, s(170, 20)), Membership::Inside);
        assert_eq!(w.membership(o, s(171, 20)), Membership::Ambiguous);
        assert_eq!(w.membership(o, s(30, 20)), Membership::Outside);
        assert_eq!(w.membership(o, s(212, 20)), Membership::Outside);
    }
    #[test]
    fn a_frame_that_cannot_fit_is_never_counted() {
        let o = Origin {
            lo: 30,
            hi: 200,
            drift_ppm: 0,
        };
        let w = Window {
            begin: 100,
            end: 121,
        };
        assert_eq!(w.membership(o, s(90, 22)), Membership::Outside);
        let exact = Origin {
            lo: 100,
            hi: 100,
            drift_ppm: 0,
        };
        assert_eq!(w.membership(exact, s(10, 15)), Membership::Outside);
    }
    #[test]
    fn supports_origin_before_filename_second_and_drift_conservatively() {
        let o = Origin {
            lo: 9_990_000_000,
            hi: 10_999_999_999,
            drift_ppm: 500,
        };
        assert_eq!(
            o.bounds(100_000_000_000),
            (109_940_000_000, 111_049_999_999)
        );
    }
    #[test]
    fn parses_real_units_and_rejects_nonmonotonic_and_truncated_rows() {
        let head = "system\nspecs\nfps,frametime,elapsed\n";
        let a = format!("{head}30,33.333333,66666666\n60,16.666667,83333333\n");
        assert_eq!(parse(Cursor::new(&a)).unwrap()[1].frametime_ns, 16_666_667);
        assert!(
            parse(Cursor::new(format!("{a}30,33.33,1\n")))
                .unwrap_err()
                .contains("not strictly increasing")
        );
        assert!(
            parse(Cursor::new(format!("{a}30,33.33\n")))
                .unwrap_err()
                .contains("column count")
        );
        assert!(
            parse(Cursor::new(format!("{head}30,16,60000\n")))
                .unwrap_err()
                .contains("per-frame")
        );
    }
}
