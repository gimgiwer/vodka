// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    env,
    fs::File,
    io::{self, BufRead, BufReader},
};

const MIB: f64 = 1_048_576.0;

#[derive(Debug, Copy, Clone)]
struct Slab {
    reserved: u64,
    leased: u64,
    tail: Option<u64>,
    remainder: Option<u64>,
}

#[derive(Debug, Copy, Clone)]
struct Record {
    elapsed: u64,
    card: Slab,
    pc: Slab,
    copies_mib: u64,
}

fn value<'a>(s: &'a str, key: &str) -> Option<&'a str> {
    let (_, v) = s.split_once(key)?;
    let v = v.split([',', '}', ' ']).next()?;
    (!v.is_empty()).then_some(v)
}

fn optional(s: &str, key: &str) -> Option<Option<u64>> {
    let v = value(s, key)?;
    if v == "None" {
        return Some(None);
    }
    Some(Some(
        v.strip_prefix("Some(")?.strip_suffix(')')?.parse().ok()?,
    ))
}

fn slab(line: &str, label: &str) -> Option<Slab> {
    let (_, s) = line.split_once(label)?;
    let s = s.split_once(" }")?.0;
    let r = Slab {
        reserved: value(s, "book_reserved_bytes: ")?.parse().ok()?,
        leased: value(s, "placed_lease_bytes: ")?.parse().ok()?,
        tail: optional(s, "appendable_tail_bytes: ")?,
        remainder: optional(s, "not_leased_not_appendable_bytes: ")?,
    };
    if let Some(remainder) = r.remainder {
        let expected = r.reserved.checked_sub(r.leased)?.checked_sub(r.tail?)?;
        if expected != remainder {
            return None;
        }
    }
    Some(r)
}

fn record(line: &str) -> Option<Record> {
    Some(Record {
        elapsed: value(line, "elapsed_ms=")?.parse().ok()?,
        card: slab(line, "copy_slab_card=ProbeSample { ")?,
        pc: slab(line, "copy_slab_pc=ProbeSample { ")?,
        copies_mib: value(line, "tracked_card_copies_mib=")?.parse().ok()?,
    })
}

fn describe<I: Iterator<Item = u64>>(label: &str, values: I, scale: f64, total: usize) {
    let mut v: Vec<_> = values.collect();
    if v.is_empty() {
        println!("{label}: unavailable (0/{total})");
        return;
    }
    v.sort_unstable();
    let m = v.len() / 2;
    let median = if v.len() % 2 == 0 {
        (v[m - 1] as f64 + v[m] as f64) / 2.0
    } else {
        v[m] as f64
    };
    println!(
        "{label}: {:.2}/{:.2}/{:.2} MiB ({}/{total})",
        v[0] as f64 / scale,
        median / scale,
        v[v.len() - 1] as f64 / scale,
        v.len()
    );
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    if !matches!(args.len(), 1 | 3) {
        return Err("Usage: copy-slab-summary LOG [START_MS END_MS]".into());
    }
    let (lo, hi): (u64, u64) = if args.len() == 3 {
        (args[1].parse()?, args[2].parse()?)
    } else {
        (0, u64::MAX)
    };
    if lo > hi {
        return Err("Inverted elapsed bounds".into());
    }
    let mut records = Vec::new();
    let mut malformed = 0;
    for line in BufReader::new(File::open(&args[0])?).lines() {
        let line = line?;
        if !line.contains("copy_slab_card=") {
            continue;
        }
        match record(&line) {
            Some(r) if (lo..=hi).contains(&r.elapsed) => records.push(r),
            Some(_) => (),
            None => malformed += 1,
        }
    }
    if records.is_empty() {
        return Err(io::Error::other(format!(
            "No parsed slab records in window; malformed={malformed}"
        ))
        .into());
    }
    let n = records.len();
    let first = records.iter().map(|r| r.elapsed).min().unwrap();
    let last = records.iter().map(|r| r.elapsed).max().unwrap();
    println!(
        "{n} samples over {first}..{last} ms from NR; malformed={malformed}; min/median/max. Residual is allocator accounting, NOT reclaimable VRAM."
    );
    describe(
        "All tracked local Copies",
        records.iter().map(|r| r.copies_mib),
        1.0,
        n,
    );
    for (name, select) in [
        ("Card", (|r: &Record| r.card) as fn(&Record) -> Slab),
        ("PC", |r: &Record| r.pc),
    ] {
        describe(
            &format!("{name} book reservation"),
            records.iter().map(|r| select(r).reserved),
            MIB,
            n,
        );
        describe(
            &format!("{name} placed leases"),
            records.iter().map(|r| select(r).leased),
            MIB,
            n,
        );
        describe(
            &format!("{name} appendable tail"),
            records.iter().filter_map(|r| select(r).tail),
            MIB,
            n,
        );
        describe(
            &format!("{name} accounting remainder"),
            records.iter().filter_map(|r| select(r).remainder),
            MIB,
            n,
        );
    }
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
    const SAMPLE: &str = "elapsed_ms=6 tracked_card_copies_mib=731 copy_slab_card=ProbeSample { book_reserved_bytes: 32, placed_lease_bytes: 25, appendable_tail_bytes: Some(5), not_leased_not_appendable_bytes: Some(2) } copy_slab_pc=ProbeSample { book_reserved_bytes: 0, placed_lease_bytes: 0, appendable_tail_bytes: None, not_leased_not_appendable_bytes: None }";
    #[test]
    fn reads_bytes_and_separate_pc_unknown() {
        let r = record(SAMPLE).unwrap();
        assert_eq!(
            (r.elapsed, r.copies_mib, r.card.remainder, r.pc.tail),
            (6, 731, Some(2), None)
        );
    }
    #[test]
    fn rejects_impossible_or_truncated_derived_values() {
        assert!(record(&SAMPLE.replace("Some(2)", "Some(8)")).is_none());
        assert!(record(SAMPLE.strip_suffix(" }").unwrap()).is_none());
    }
}
