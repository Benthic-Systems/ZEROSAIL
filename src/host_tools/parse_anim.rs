//! `zero-sail parse-anim` — SurfaceFlinger latency-ring parser.
//!
//! Parses SurfaceFlinger `--latency` ring captures
//! (`target/sf-loop/<prefix>-HHMMSS.txt`) into frame-interval stats.
//! Each file holds the SF ring buffer's last ~127 presented-frame
//! timestamps at sample time; column 2 (actual-present time) is used
//! (column 3 is frame-ready time and is ignored). Consecutive samples
//! leave a HOLE between files (the ring is shorter than the poll
//! interval), so deltas are computed WITHIN each file only and
//! animation windows never stitch across files.
//!
//! Filtering (docs/diagnostics.md methodology): zero timestamps and
//! intervals > 1000 ms (scene cuts / stale-ring mixing) are discarded
//! before window detection and also break animation runs; their counts
//! are reported. Overlapping ring windows are reported, not
//! deduplicated.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const MAX_INTERVAL_MS: f64 = 1000.0;
const ANIM_MS: f64 = 50.0;
const MIN_RUN: usize = 3;
/// Run boundary kept for a discarded >MAX_INTERVAL_MS interval.
const GAP: f64 = f64::INFINITY;

fn fps(ms: f64) -> f64 {
    if ms > 0.0 {
        1000.0 / ms
    } else {
        0.0
    }
}

/// Median of the last `n` values after sorting (the script's
/// `tail_med`: robust against the early warm-up of a run).
fn tail_med(xs: &[f64], n: usize) -> f64 {
    let mut t: Vec<f64> = xs.to_vec();
    t.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let k = t.len().saturating_sub(n).max(0);
    let t = &t[k..];
    let k = t.len();
    if k == 0 {
        return 0.0;
    }
    if k % 2 == 1 {
        t[k / 2]
    } else {
        (t[k / 2 - 1] + t[k / 2]) / 2.0
    }
}

/// Overall median of all values (unlike `tail_med`, which only looks at
/// the slowest `n` - the two were being conflated in the dwell line).
fn median(xs: &[f64]) -> f64 {
    if xs.is_empty() {
        return 0.0;
    }
    let mut t = xs.to_vec();
    t.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let k = t.len() / 2;
    if t.len() % 2 == 1 {
        t[k]
    } else {
        (t[k - 1] + t[k]) / 2.0
    }
}

/// Nearest-rank percentile (0..=1) over all values.
fn percentile(xs: &[f64], p: f64) -> f64 {
    if xs.is_empty() {
        return 0.0;
    }
    let mut t = xs.to_vec();
    t.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let idx = ((t.len() - 1) as f64 * p.clamp(0.0, 1.0)).round() as usize;
    t[idx]
}

/// Timestamp label from a file name, independent of the separator
/// (`a1-090817.txt` → `090817`).
fn file_label(path: &Path) -> String {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    match stem.rsplit_once('-') {
        Some((_, tail)) if !tail.is_empty() => tail.to_string(),
        _ => stem,
    }
}

/// Chronological order by HHMMSS within one day; unparsable names
/// last. HHMMSS is fixed-width, so lexicographic order is
/// chronological (a capture set crossing midnight can order wrongly).
fn sort_key(path: &Path) -> (u8, String, String) {
    let label = file_label(path);
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !label.is_empty() && label.chars().all(|c| c.is_ascii_digit()) {
        (0, label, name)
    } else {
        (1, String::new(), name)
    }
}

/// Filter counts shared across the capture set.
#[derive(Debug, Default, PartialEq, Eq)]
struct Stats {
    zero_ts: usize,
    long_intervals: usize,
    overlap: usize,
}

/// One file's label and within-file intervals (GAP marks a discarded
/// >1000 ms interval as a run boundary).
type PerFile = Vec<(String, Vec<f64>)>;

/// Parse one capture file's text; `seen` accumulates timestamps for
/// the cross-file overlap count.
fn parse_capture(text: &str, seen: &mut HashSet<i64>, stats: &mut Stats) -> Vec<f64> {
    let mut vals: Vec<i64> = Vec::new();
    for line in text.lines() {
        let mut parts = line.trim().split('\t');
        let _first = parts.next();
        let Some(second) = parts.next() else { continue };
        let Ok(v) = second.trim().parse::<i64>() else {
            continue;
        };
        if v <= 0 {
            stats.zero_ts += 1;
            continue;
        }
        vals.push(v);
    }
    vals.sort_unstable();
    stats.overlap += vals.iter().filter(|v| seen.contains(v)).count();
    seen.extend(vals.iter().copied());
    let mut d = Vec::new();
    for i in 1..vals.len() {
        let delta = (vals[i] - vals[i - 1]) as f64 / 1e6;
        if delta <= 0.0 {
            continue;
        }
        if delta > MAX_INTERVAL_MS {
            stats.long_intervals += 1;
            d.push(GAP); // keep the hole as a run boundary
            continue;
        }
        d.push(delta);
    }
    d
}

/// Capture files for `prefix` under `target/sf-loop`, sorted
/// chronologically (the script's `glob` + `sort_key`).
fn capture_files(prefix: &str) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let dir = Path::new("target/sf-loop");
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with(&format!("{prefix}-")) && name.ends_with(".txt") {
                files.push(e.path());
            }
        }
    }
    files.sort_by_key(|p| sort_key(p));
    files
}

/// Render the full report (everything after the per-file parse).
fn report(n_files: usize, per_file: &PerFile, stats: &Stats) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let all_deltas: Vec<f64> = per_file
        .iter()
        .flat_map(|(_, d)| d.iter().copied().filter(|x| *x != GAP))
        .collect();
    let _ = writeln!(
        out,
        "files={n_files} within-file intervals={}",
        all_deltas.len()
    );
    let _ = writeln!(
        out,
        "filtered: zero/non-positive timestamps={}, intervals >{MAX_INTERVAL_MS:.0}ms={}",
        stats.zero_ts, stats.long_intervals
    );
    if stats.overlap > 0 {
        let _ = writeln!(
            out,
            "cross-file ring overlap: {} timestamp(s) repeated across files (pooled stats count them once per file; not deduplicated)",
            stats.overlap
        );
    }
    if all_deltas.is_empty() {
        return out;
    }

    // Per-file view (chronological): contamination check.
    for (label, d) in per_file {
        let xs: Vec<f64> = d.iter().copied().filter(|x| *x != GAP).collect();
        if xs.is_empty() {
            continue;
        }
        let n50 = xs.iter().filter(|x| **x > ANIM_MS).count();
        let max = xs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let _ = writeln!(
            out,
            "  {label}: n={} med={:.1}ms >50ms={n50}/{} max={max:.0}ms",
            xs.len(),
            tail_med(&xs, 40),
            xs.len()
        );
    }

    // Animation windows: runs of >=MIN_RUN consecutive intervals
    // >ANIM_MS, reset at every file boundary (never stitched across the
    // sampling hole).
    let mut windows: Vec<Vec<(usize, usize)>> = Vec::new();
    for (fi, (_, d)) in per_file.iter().enumerate() {
        let mut run: Vec<(usize, usize)> = Vec::new();
        for (i, x) in d.iter().enumerate() {
            if *x > ANIM_MS && *x != GAP {
                run.push((fi, i));
            } else {
                if run.len() >= MIN_RUN {
                    windows.push(std::mem::take(&mut run));
                }
                run.clear();
            }
        }
        if run.len() >= MIN_RUN {
            windows.push(run);
        }
    }

    let in_window: HashSet<(usize, usize)> = windows.iter().flatten().copied().collect();
    let mut dwell: Vec<f64> = Vec::new();
    for (fi, (_, d)) in per_file.iter().enumerate() {
        for (i, x) in d.iter().enumerate() {
            if !in_window.contains(&(fi, i)) && *x != GAP {
                dwell.push(*x);
            }
        }
    }
    if !dwell.is_empty() {
        let med = median(&dwell);
        let tail = tail_med(&dwell, 40);
        let p90 = percentile(&dwell, 0.90);
        let mean = dwell.iter().sum::<f64>() / dwell.len() as f64;
        let _ = writeln!(
            out,
            "\ndwell (outside windows): n={} median={med:.3}ms ({:.2} FPS) mean={mean:.3}ms ({:.2} FPS) p90={p90:.3}ms ({:.2} FPS) tail-med40={tail:.3}ms ({:.2} FPS)",
            dwell.len(),
            fps(med),
            fps(mean),
            fps(p90),
            fps(tail)
        );
    }

    let _ = writeln!(
        out,
        "\nanimation windows (>{ANIM_MS:.0} ms intervals, >= {MIN_RUN}-interval runs, within-file): {}",
        windows.len()
    );
    for (j, w) in windows.iter().enumerate() {
        let xs: Vec<f64> = w.iter().map(|(fi, i)| per_file[*fi].1[*i]).collect();
        let period_avg = xs.iter().sum::<f64>() / xs.len() as f64;
        let tm = tail_med(&xs, std::cmp::max(1, xs.len() / 2));
        let mut labels: Vec<&str> = w.iter().map(|(fi, _)| per_file[*fi].0.as_str()).collect();
        labels.sort_unstable();
        labels.dedup();
        let min = xs.iter().copied().fold(f64::INFINITY, f64::min);
        let max = xs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let _ = writeln!(
            out,
            "  window {}: n={} files={}..{} period-avg={period_avg:.2}ms ({:.2} FPS) tail-median={tm:.2}ms ({:.2} FPS) min={min:.1} max={max:.1}",
            j + 1,
            xs.len(),
            labels[0],
            labels[labels.len() - 1],
            fps(period_avg),
            fps(tm)
        );
    }

    let _ = writeln!(
        out,
        "\nbaselines: dwell 30.57/28.65 median; anim period-avg 8.83 FPS (r5), 7.34/11.46 (r6); anim tail-median 13.10 (r5), 11.46 (r6)"
    );
    out
}

const USAGE: &str = "\
usage: zero-sail parse-anim [PREFIX]

Parse SurfaceFlinger --latency ring captures under target/sf-loop/
(<prefix>-*.txt, default prefix sf3) into dwell and animation-window
frame-interval/FPS statistics (zero timestamps and >1000 ms intervals
are filtered; runs never stitch across files).";

pub fn run(args: &[String]) -> ExitCode {
    if args.iter().skip(1).any(|a| a == "-h" || a == "--help") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    // The script takes argv[1] as the prefix, default "sf3".
    let prefix = args.get(1).map(|s| s.as_str()).unwrap_or("sf3");
    let files = capture_files(prefix);
    if files.is_empty() {
        println!("no files for prefix '{prefix}'");
        return ExitCode::FAILURE;
    }
    let mut seen = HashSet::new();
    let mut stats = Stats::default();
    let mut per_file: PerFile = Vec::new();
    for f in &files {
        let text = match std::fs::read(f) {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(e) => {
                eprintln!("error: cannot read {}: {e}", f.display());
                return ExitCode::FAILURE;
            }
        };
        let d = parse_capture(&text, &mut seen, &mut stats);
        per_file.push((file_label(f), d));
    }
    print!("{}", report(files.len(), &per_file, &stats));
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Small representative capture (the real files are ~5 KB ring
    /// dumps; these are the same tab-separated shape: a pid line, then
    /// `present ready frame-ready` in ns).
    const CAP_A: &str = "16665600\n\
        1000000000\t2000000000\t1000000000\n\
        1010000000\t2010000000\t1010000000\n\
        1035000000\t2035000000\t1035000000\n\
        1040000000\t2040000000\t1040000000\n\
        1100000000\t2100000000\t1100000000\n";

    /// Second sample: repeats one timestamp from A (ring overlap),
    /// includes a zero timestamp and a >1000 ms hole.
    const CAP_B: &str = "16665600\n\
        0\t0\t0\n\
        1100000000\t2100000000\t1100000000\n\
        1110000000\t2110000000\t1110000000\n\
        1125000000\t2125000000\t1125000000\n\
        1140000000\t2140000000\t1140000000\n\
        9000000000\t9100000000\t9000000000\n";

    fn parse_all(caps: &[(&str, &str)]) -> (PerFile, Stats) {
        let mut seen = HashSet::new();
        let mut stats = Stats::default();
        let mut per_file = Vec::new();
        for (label, text) in caps {
            let d = parse_capture(text, &mut seen, &mut stats);
            per_file.push((label.to_string(), d));
        }
        (per_file, stats)
    }

    #[test]
    fn filters_zeros_and_long_intervals_and_counts_overlap() {
        let (per_file, stats) = parse_all(&[("090000", CAP_A), ("090005", CAP_B)]);
        // A: 10, 25, 5, 60 ms; B: 10, 15, 15, 7860->GAP.
        assert_eq!(per_file[0].1, vec![10.0, 25.0, 5.0, 60.0]);
        assert_eq!(per_file[1].1, vec![10.0, 15.0, 15.0, GAP]);
        assert_eq!(stats.zero_ts, 1);
        assert_eq!(stats.long_intervals, 1);
        assert_eq!(stats.overlap, 1);
    }

    #[test]
    fn animation_window_needs_three_consecutive_over_50ms() {
        // One 60 ms interval alone is not a window; dwell keeps it.
        let (per_file, stats) = parse_all(&[("090000", CAP_A)]);
        let text = report(1, &per_file, &stats);
        assert!(text
            .contains("animation windows (>50 ms intervals, >= 3-interval runs, within-file): 0"));
        assert!(text.contains("dwell (outside windows): n=4"));
    }

    #[test]
    fn window_stats_and_tail_median() {
        let cap = "1\n\
            1000000000\t2000000000\t1000000000\n\
            1060000000\t2060000000\t1060000000\n\
            1140000000\t2140000000\t1140000000\n\
            1240000000\t2240000000\t1240000000\n";
        let (per_file, stats) = parse_all(&[("090000", cap)]);
        let text = report(1, &per_file, &stats);
        // intervals 60, 80, 100 → one 3-interval window, period avg 80.
        assert!(
            text.contains(
                "animation windows (>50 ms intervals, >= 3-interval runs, within-file): 1"
            ),
            "{text}"
        );
        assert!(text.contains("window 1: n=3 files=090000..090000 period-avg=80.00ms (12.50 FPS) tail-median=100.00ms (10.00 FPS) min=60.0 max=100.0"), "{text}");
        // tail_med of 4 values (even count) averages the middle two.
        assert_eq!(tail_med(&[10.0, 30.0, 20.0, 40.0], 40), 25.0);
        // `n` caps the tail window.
        assert_eq!(tail_med(&[1.0, 100.0, 200.0], 2), 150.0);
        // The overall median is NOT the tail median.
        assert_eq!(median(&[10.0, 30.0, 20.0, 40.0]), 25.0);
        assert_eq!(median(&[3.0, 1.0, 2.0]), 2.0);
        assert_eq!(percentile(&[10.0, 20.0, 30.0, 40.0], 0.90), 40.0);
    }

    #[test]
    fn labels_and_ordering() {
        assert_eq!(
            file_label(Path::new("target/sf-loop/a1-090817.txt")),
            "090817"
        );
        assert_eq!(file_label(Path::new("no-dash.txt")), "dash");
        let mut names = [
            Path::new("x/b-120000.txt"),
            Path::new("x/a-090000.txt"),
            Path::new("x/zzz.txt"),
            Path::new("x/c-010000.txt"),
        ];
        names.sort_by_key(|p| sort_key(p));
        assert_eq!(names[0].file_name().unwrap(), "c-010000.txt");
        assert_eq!(names[1].file_name().unwrap(), "a-090000.txt");
        assert_eq!(names[2].file_name().unwrap(), "b-120000.txt");
        assert_eq!(names[3].file_name().unwrap(), "zzz.txt");
    }

    #[test]
    fn empty_report_stops_after_filter_lines() {
        let text = "1\n0\t0\t0\n";
        let (per_file, stats) = parse_all(&[("090000", text)]);
        let out = report(1, &per_file, &stats);
        assert_eq!(
            out,
            "files=1 within-file intervals=0\nfiltered: zero/non-positive timestamps=1, intervals >1000ms=0\n"
        );
    }
}
