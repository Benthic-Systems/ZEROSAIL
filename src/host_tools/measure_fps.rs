//! `zero-sail measure-fps` — port of `scripts/measure-fps.py`.
//!
//! Estimates animated FPS by hashing a burst of QMP screendumps.
//! `dumpsys gfxinfo` is not a reliable FPS number for this game
//! (it measures an Android submission surface, not how often Unity
//! renders); this samples the framebuffer instead.
//!
//! Method: connect to QMP at 127.0.0.1 (default port 4444, the
//! supervisor's default qmp_port), negotiate `qmp_capabilities`, then
//! repeatedly `screendump` (PNG first, PPM fallback) at `--interval`
//! for `--seconds`. Each saved frame's raw bytes are hashed with
//! SHA-256; changed hashes mean the picture changed between samples.
//!
//! The headline estimate is distinct hashes / elapsed wall time: an
//! optimistic sampled-frame rate, not a renderer-reported FPS and not
//! a strict upper bound when frames repeat between samples. Never asks
//! QEMU to shut down: one QMP connection is held for the burst, then
//! disconnected. Run it between supervisor operations (see "QMP notes"
//! in docs/diagnostics.md), not while a supervisor
//! screendump/savevm is expected to land.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::host_tools::{hex_lower, local_now, WallClock};
use crate::launcher::Sha256;
use crate::supervisor::QmpClient;

/// Per-command socket timeout after connect (the script's
/// COMMAND_TIMEOUT; the connect retry window is 15 s inside
/// `QmpClient::connect_port`).
const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq)]
struct Args {
    port: u16,
    seconds: f64,
    interval: f64,
    out: PathBuf,
}

const USAGE: &str = "\
usage: zero-sail measure-fps [--port N] [--seconds S] [--interval S] [--out DIR]

Estimate animated FPS from a burst of QMP screendumps: hash each frame
(SHA-256 of the raw file bytes) and report distinct hashes over elapsed
time. Optimistic sampled-frame estimate, not renderer-reported FPS.
Example: zero-sail measure-fps --seconds 30 --interval 0.25";

fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut a = Args {
        port: 4444,
        seconds: 30.0,
        interval: 0.25,
        out: PathBuf::from("images/fps-burst"),
    };
    let mut i = 1; // args[0] is the subcommand
    while i < args.len() {
        let next = args.get(i + 1);
        let take = |i: &mut usize| -> Result<String, String> {
            let v = next
                .cloned()
                .ok_or_else(|| format!("{} needs a value", args[*i]))?;
            *i += 1;
            Ok(v)
        };
        match args[i].as_str() {
            "--port" => {
                let raw: i64 = take(&mut i)?
                    .parse()
                    .map_err(|_| "--port must be an integer".to_string())?;
                if !(1..=65535).contains(&raw) {
                    return Err("--port must be between 1 and 65535".to_string());
                }
                a.port = raw as u16;
            }
            "--seconds" => {
                a.seconds = take(&mut i)?
                    .parse()
                    .map_err(|_| "--seconds must be a number".to_string())?
            }
            "--interval" => {
                a.interval = take(&mut i)?
                    .parse()
                    .map_err(|_| "--interval must be a number".to_string())?
            }
            "--out" => a.out = PathBuf::from(take(&mut i)?),
            other => return Err(format!("unrecognized argument: {other}")),
        }
        i += 1;
    }
    if !a.seconds.is_finite() || a.seconds <= 0.0 {
        return Err("--seconds must be > 0 and finite".to_string());
    }
    if !a.interval.is_finite() || a.interval <= 0.0 {
        return Err("--interval must be > 0 and finite".to_string());
    }
    Ok(a)
}

fn file_nonempty(path: &Path) -> bool {
    std::fs::metadata(path).map(|m| m.is_file() && m.len() > 0).unwrap_or(false)
}

/// Capture one frame to `png_path` (PPM fallback, like the supervisor).
/// Returns `(path, format)` where format is "png" or "ppm".
fn screendump_frame(
    client: &mut QmpClient,
    png_path: &Path,
) -> Result<(PathBuf, &'static str), String> {
    let mut errors: Vec<String> = Vec::new();
    match client.execute_with_args(
        "screendump",
        json!({"filename": png_path.to_string_lossy(), "format": "png"}),
    ) {
        Ok(_) => {
            if file_nonempty(png_path) {
                return Ok((png_path.to_path_buf(), "png"));
            }
            errors.push("png: QMP returned OK but no file was written".to_string());
        }
        Err(e) => errors.push(format!("png: {e}")),
    }
    let ppm_path = png_path.with_extension("ppm");
    match client.execute_with_args(
        "screendump",
        json!({"filename": ppm_path.to_string_lossy(), "format": "ppm"}),
    ) {
        Ok(_) => {
            if file_nonempty(&ppm_path) {
                return Ok((ppm_path, "ppm"));
            }
            errors.push("ppm: QMP returned OK but no file was written".to_string());
        }
        Err(e) => errors.push(format!("ppm: {e}")),
    }
    Err(format!("screendump failed ({})", errors.join("; ")))
}

/// Index + wall-clock timestamp + elapsed offset, e.g.
/// `frame-0007-20261212T140305-t001.250s.png`.
fn frame_filename(index: u32, wall: &WallClock, offset: f64, suffix: &str) -> String {
    format!(
        "frame-{index:04}-{}-t{offset:07.3}s.{suffix}",
        wall.format_compact()
    )
}

fn sha256_file_lower(path: &Path) -> std::io::Result<String> {
    let data = std::fs::read(path)?;
    let mut h = Sha256::new();
    h.update(&data);
    Ok(hex_lower(&h.finalize()))
}

#[derive(Debug)]
struct Summary<'a> {
    started_wall: WallClock,
    port: u16,
    qemu_version: &'a str,
    out_dir: &'a Path,
    seconds: f64,
    interval: f64,
    hashes: &'a [String],
    changed_count: usize,
    elapsed: f64,
    dump_durations: &'a [f64],
    png_count: usize,
    ppm_count: usize,
    failure: Option<&'a str>,
}

/// The full summary block (pure so the statistics are unit-testable).
fn summary(s: &Summary) -> String {
    let frames = s.hashes.len();
    let distinct = s.hashes.iter().collect::<HashSet<_>>().len();
    let ratio = if frames > 0 {
        distinct as f64 / frames as f64
    } else {
        0.0
    };
    let dump_total: f64 = s.dump_durations.iter().sum();
    let net_elapsed = s.elapsed - dump_total;
    let dump_fraction = if s.elapsed > 0.0 {
        dump_total / s.elapsed
    } else {
        0.0
    };
    // If screendumps dominate the burst, elapsed-minus-dump-total is
    // only scheduling slack and the excl.-screendump figure explodes.
    // Suppress it rather than printing an absurd FPS.
    let net_collapsed = frames <= 1 || net_elapsed <= 0.0 || dump_fraction >= 0.9;
    let fps_wall = if s.elapsed > 0.0 {
        distinct as f64 / s.elapsed
    } else {
        0.0
    };
    let fps_net = if net_elapsed > 0.0 && !net_collapsed {
        distinct as f64 / net_elapsed
    } else {
        0.0
    };
    let fps_net_text = if net_collapsed {
        format!(
            "not meaningful (denominator collapsed: {net_elapsed:.3}s excluding {dump_total:.3}s of screendump time in a {:.3}s burst; lengthen --interval and rerun)",
            s.elapsed
        )
    } else {
        format!("{fps_net:.2}")
    };
    let mixed_formats = s.png_count > 0 && s.ppm_count > 0;
    let changed_fps = if s.elapsed > 0.0 {
        s.changed_count as f64 / s.elapsed
    } else {
        0.0
    };
    let sample_rate = if s.elapsed > 0.0 {
        frames as f64 / s.elapsed
    } else {
        0.0
    };
    let (dump_mean, dump_min, dump_max) = if !s.dump_durations.is_empty() {
        let n = s.dump_durations.len() as f64;
        (
            dump_total / n,
            s.dump_durations.iter().copied().fold(f64::INFINITY, f64::min),
            s.dump_durations
                .iter()
                .copied()
                .fold(f64::NEG_INFINITY, f64::max),
        )
    } else {
        (0.0, 0.0, 0.0)
    };
    let cap = if s.interval > 0.0 { 1.0 / s.interval } else { 0.0 };

    let mut lines: Vec<String> = vec![
        "--- FPS measurement (zero-sail measure-fps) ---".to_string(),
        format!(
            "started (wall clock): {}",
            s.started_wall.format_naive()
        ),
        format!(
            "QMP: 127.0.0.1:{} (QEMU {})",
            s.port, s.qemu_version
        ),
        format!("output dir: {}", s.out_dir.display()),
        format!(
            "requested window: {:.3}s at {:.3}s interval (sampling cap ~{cap:.2} samples/s)",
            s.seconds, s.interval
        ),
    ];
    if let Some(failure) = s.failure {
        lines.push(format!("result: incomplete -- {failure}"));
    }
    lines.extend([
        format!("frames captured: {frames}"),
        format!("distinct hashes: {distinct}"),
        format!("distinct-frame ratio: {ratio:.3} ({distinct}/{frames})"),
        format!("frames differing from previous: {}", s.changed_count),
        format!(
            "elapsed (first dump start to last dump end): {:.3}s",
            s.elapsed
        ),
        format!(
            "screendump time total: {dump_total:.3}s over {} dumps (mean {dump_mean:.3}s, min {dump_min:.3}s, max {dump_max:.3}s)",
            s.dump_durations.len()
        ),
        format!(
            "elapsed excluding screendump time: {net_elapsed:.3}s (elapsed - screendump total; approximate)"
        ),
        format!(
            "effective sampling rate: {sample_rate:.2} samples/s (frames / elapsed)"
        ),
        format!(
            "estimated animated FPS (distinct hashes / elapsed): {fps_wall:.2}"
        ),
        format!(
            "estimated animated FPS excl. screendump time (distinct / (elapsed - screendump total)): {fps_net_text}"
        ),
        format!(
            "consecutive-change FPS (frames differing from previous / elapsed): {changed_fps:.2}"
        ),
        format!(
            "formats: {} PNG, {} PPM",
            s.png_count, s.ppm_count
        ),
        "caveats:".to_string(),
        "- Estimated animated FPS is an optimistic sampled-frame rate, not a renderer-reported FPS: every distinct sampled frame is counted as if it were a newly rendered frame. It is not a strict upper bound for repeating frames, whose repeats between samples are missed.".to_string(),
        "- Identical consecutive hashes may mean a static scene OR rendering slower than the sampling interval (sub-frame-rate); this method cannot tell those apart.".to_string(),
        format!(
            "- Screendump itself pauses/occupies the guest briefly and takes time; per-dump durations are recorded above. Only part of a dump may pause the guest, so the excluding-screendump-time figure is an approximation.{}",
            if net_collapsed {
                " In this burst screendump time dominated, so that figure is marked not meaningful above."
            } else {
                ""
            }
        ),
        format!(
            "- Sampling is capped at 1/interval (~{cap:.2}/s): a distinct-frame ratio near 1.000 means the measurement is sampling-limited and the true animated rate may be higher."
        ),
        "- Use on an animated screen (title/login); static and LOADING screens under-read. gfxinfo alone is not a reliable cross-check here (see docs/diagnostics.md).".to_string(),
        "--- end FPS measurement ---".to_string(),
    ]);
    if mixed_formats {
        lines.insert(
            lines.len() - 1,
            "- Mixed PNG/PPM frames in this burst: hashes cover raw encoded bytes, so a format switch can look like a picture change even on a static screen; treat distinct/changed counts cautiously.".to_string(),
        );
    }
    lines.join("\n")
}

pub fn run(args: &[String]) -> ExitCode {
    let a = match parse_args(args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{USAGE}\nmeasure-fps: error: {e}");
            return ExitCode::from(2);
        }
    };

    let started_wall = local_now();
    let mut client = match QmpClient::connect_port(a.port) {
        Ok(mut c) => {
            if let Err(e) = c.execute("qmp_capabilities") {
                eprintln!("error: QMP connect/negotiate failed: {e}");
                return ExitCode::FAILURE;
            }
            c.set_read_timeout(COMMAND_TIMEOUT);
            c
        }
        Err(e) => {
            eprintln!("error: QMP connect/negotiate failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(e) = std::fs::create_dir_all(&a.out) {
        eprintln!("error: QMP connect/negotiate failed: {e}");
        return ExitCode::FAILURE;
    }
    // Absolute path for the QMP filename: QEMU's working directory
    // need not be this process's (same reason the supervisor does this).
    let out_dir = if a.out.is_absolute() {
        a.out.clone()
    } else {
        std::env::current_dir()
            .map(|c| c.join(&a.out))
            .unwrap_or_else(|_| a.out.clone())
    };
    let qemu_version = client.greeting_version();

    let mut hashes: Vec<String> = Vec::new();
    let mut dump_durations: Vec<f64> = Vec::new();
    let mut png_count = 0usize;
    let mut ppm_count = 0usize;
    let mut changed_count = 0usize;
    let mut previous_hash: Option<String> = None;
    let mut failure: Option<String> = None;
    let mut first_start: Option<Instant> = None;
    let mut last_end: Option<Instant> = None;

    let burst_start = Instant::now();
    let mut index: u32 = 0;
    loop {
        let frame_start = Instant::now();
        if index > 0 && burst_start.elapsed().as_secs_f64() >= a.seconds {
            break;
        }
        if first_start.is_none() {
            first_start = Some(frame_start);
        }
        let offset = frame_start.duration_since(burst_start).as_secs_f64();
        let wall = local_now();
        let png_path = out_dir.join(frame_filename(index, &wall, offset, "png"));
        let dump_start = Instant::now();
        let (path, fmt) = match screendump_frame(&mut client, &png_path) {
            Ok(v) => v,
            Err(e) => {
                failure = Some(format!("screendump failed at frame {index}: {e}"));
                break;
            }
        };
        let dump_end = Instant::now();
        let dump_duration = dump_end.duration_since(dump_start).as_secs_f64();
        last_end = Some(dump_end);
        dump_durations.push(dump_duration);
        if fmt == "png" {
            png_count += 1;
        } else {
            ppm_count += 1;
        }
        let digest = match sha256_file_lower(&path) {
            Ok(d) => d,
            Err(e) => {
                failure = Some(format!("could not read captured frame {}: {e}", path.display()));
                break;
            }
        };
        let changed = previous_hash.as_ref().is_some_and(|p| *p != digest);
        if changed {
            changed_count += 1;
        }
        let changed_label = if index == 0 {
            "n/a (first)"
        } else if changed {
            "yes"
        } else {
            "no"
        };
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        println!(
            "frame {index:04} t={offset:7.3}s changed={changed_label} sha256={}... dump={dump_duration:.3}s {name} ({size} bytes)",
            &digest[..12.min(digest.len())]
        );
        hashes.push(digest.clone());
        previous_hash = Some(digest);
        index += 1;
        // Wait until the next scheduled start (capped at the deadline);
        // if this dump overran its slot, go at once.
        let target = (index as f64 * a.interval).min(a.seconds);
        let wait = target - burst_start.elapsed().as_secs_f64();
        if wait > 0.0 {
            std::thread::sleep(Duration::from_secs_f64(wait));
        }
    }
    drop(client);

    let elapsed = match (first_start, last_end) {
        (Some(f), Some(l)) => l.duration_since(f).as_secs_f64(),
        _ => 0.0,
    };

    if !hashes.is_empty() {
        println!(
            "{}",
            summary(&Summary {
                started_wall,
                port: a.port,
                qemu_version: &qemu_version,
                out_dir: &out_dir,
                seconds: a.seconds,
                interval: a.interval,
                hashes: &hashes,
                changed_count,
                elapsed,
                dump_durations: &dump_durations,
                png_count,
                ppm_count,
                failure: failure.as_deref(),
            })
        );
    }
    if let Some(f) = failure {
        eprintln!("error: {f}");
        return ExitCode::FAILURE;
    }
    if hashes.is_empty() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn wall() -> WallClock {
        WallClock {
            year: 2026,
            month: 12,
            day: 12,
            hour: 14,
            minute: 3,
            second: 5,
            utc_offset_minutes: 0,
        }
    }

    fn summary_for(
        hashes: &[&str],
        changed: usize,
        elapsed: f64,
        dumps: &[f64],
        png: usize,
        ppm: usize,
    ) -> String {
        let hashes: Vec<String> = hashes.iter().map(|s| s.to_string()).collect();
        summary(&Summary {
            started_wall: wall(),
            port: 4444,
            qemu_version: "11.1.0",
            out_dir: Path::new("images/fps-burst"),
            seconds: 30.0,
            interval: 0.25,
            hashes: &hashes,
            changed_count: changed,
            elapsed,
            dump_durations: dumps,
            png_count: png,
            ppm_count: ppm,
            failure: None,
        })
    }

    #[test]
    fn args_defaults_and_validation() {
        let a = parse_args(&argv(&["measure-fps"])).unwrap();
        assert_eq!(a.port, 4444);
        assert_eq!(a.seconds, 30.0);
        assert_eq!(a.interval, 0.25);
        assert_eq!(a.out, PathBuf::from("images/fps-burst"));
        for bad in [
            vec!["measure-fps", "--port", "0"],
            vec!["measure-fps", "--port", "65536"],
            vec!["measure-fps", "--seconds", "0"],
            vec!["measure-fps", "--seconds", "NaN"],
            vec!["measure-fps", "--interval", "-1"],
            vec!["measure-fps", "--interval", "inf"],
        ] {
            assert!(parse_args(&argv(&bad)).is_err(), "{bad:?}");
        }
        let a = parse_args(&argv(&[
            "measure-fps",
            "--port",
            "5555",
            "--seconds",
            "2.5",
            "--interval",
            "0.1",
            "--out",
            "x/y",
        ]))
        .unwrap();
        assert_eq!(a.port, 5555);
        assert_eq!(a.seconds, 2.5);
        assert_eq!(a.interval, 0.1);
        assert_eq!(a.out, PathBuf::from("x/y"));
    }

    #[test]
    fn frame_filename_matches_python_shape() {
        assert_eq!(
            frame_filename(7, &wall(), 1.25, "png"),
            "frame-0007-20261212T140305-t001.250s.png"
        );
        assert_eq!(
            frame_filename(0, &wall(), 0.0, "ppm"),
            "frame-0000-20261212T140305-t000.000s.ppm"
        );
    }

    #[test]
    fn summary_statistics() {
        // 3 frames, 2 distinct, one change, 1 s elapsed, 0.3 s dumping.
        let s = summary_for(&["aa", "bb", "aa"], 1, 1.0, &[0.1, 0.1, 0.1], 3, 0);
        assert!(s.contains("frames captured: 3"), "{s}");
        assert!(s.contains("distinct hashes: 2"), "{s}");
        assert!(s.contains("distinct-frame ratio: 0.667 (2/3)"), "{s}");
        assert!(s.contains("frames differing from previous: 1"), "{s}");
        assert!(s.contains("elapsed (first dump start to last dump end): 1.000s"), "{s}");
        assert!(s.contains("screendump time total: 0.300s over 3 dumps (mean 0.100s, min 0.100s, max 0.100s)"), "{s}");
        assert!(s.contains("elapsed excluding screendump time: 0.700s"), "{s}");
        assert!(s.contains("effective sampling rate: 3.00 samples/s"), "{s}");
        assert!(s.contains("estimated animated FPS (distinct hashes / elapsed): 2.00"), "{s}");
        assert!(s.contains("estimated animated FPS excl. screendump time (distinct / (elapsed - screendump total)): 2.86"), "{s}");
        assert!(s.contains("consecutive-change FPS (frames differing from previous / elapsed): 1.00"), "{s}");
        assert!(s.contains("formats: 3 PNG, 0 PPM"), "{s}");
        assert!(s.contains("--- end FPS measurement ---"), "{s}");
    }

    #[test]
    fn summary_marks_collapsed_net_denominator() {
        // One frame: the excl.-screendump FPS is not meaningful.
        let s = summary_for(&["aa"], 0, 0.2, &[0.2], 1, 0);
        assert!(s.contains("not meaningful (denominator collapsed: 0.000s excluding 0.200s of screendump time in a 0.200s burst"), "{s}");
        assert!(s.contains("marked not meaningful above"), "{s}");
        // Dump time >= 90% of elapsed collapses too.
        let s = summary_for(&["aa", "bb"], 1, 1.0, &[0.5, 0.45], 2, 0);
        assert!(s.contains("not meaningful"), "{s}");
        // Mixed formats insert the warning before the end marker.
        let s = summary_for(&["aa", "bb"], 1, 2.0, &[0.1, 0.1], 1, 1);
        assert!(s.contains("Mixed PNG/PPM frames"), "{s}");
        assert!(s.ends_with("--- end FPS measurement ---"), "{s}");
    }

    #[test]
    fn summary_ratios_and_failure_line() {
        let s = summary_for(&["aa", "bb"], 1, 0.5, &[0.1, 0.1], 2, 0);
        assert!(s.contains("distinct-frame ratio: 1.000 (2/2)"), "{s}");
        assert!(s.contains("requested window: 30.000s at 0.250s interval (sampling cap ~4.00 samples/s)"), "{s}");
        // A failure is reported in the summary as incomplete.
        let hashes = vec!["aa".to_string()];
        let s = summary(&Summary {
            started_wall: wall(),
            port: 4444,
            qemu_version: "unknown",
            out_dir: Path::new("x"),
            seconds: 1.0,
            interval: 0.5,
            hashes: &hashes,
            changed_count: 0,
            elapsed: 0.5,
            dump_durations: &[0.5],
            png_count: 1,
            ppm_count: 0,
            failure: Some("screendump failed at frame 1: boom"),
        });
        assert!(s.contains("result: incomplete -- screendump failed at frame 1: boom"), "{s}");
    }

    #[test]
    fn summary_block_matches_python_reference() {
        // Generated by the original scripts/measure-fps.py print_summary
        // with these exact inputs, except the first line, which names the
        // Rust subcommand instead of the retired script.
        let expected = r#"--- FPS measurement (zero-sail measure-fps) ---
started (wall clock): 2026-12-12 14:03:05
QMP: 127.0.0.1:4444 (QEMU 11.1.0)
output dir: E:\zero-sail\target\fps-burst
requested window: 30.000s at 0.250s interval (sampling cap ~4.00 samples/s)
frames captured: 5
distinct hashes: 3
distinct-frame ratio: 0.600 (3/5)
frames differing from previous: 2
elapsed (first dump start to last dump end): 2.000s
screendump time total: 0.800s over 5 dumps (mean 0.160s, min 0.100s, max 0.300s)
elapsed excluding screendump time: 1.200s (elapsed - screendump total; approximate)
effective sampling rate: 2.50 samples/s (frames / elapsed)
estimated animated FPS (distinct hashes / elapsed): 1.50
estimated animated FPS excl. screendump time (distinct / (elapsed - screendump total)): 2.50
consecutive-change FPS (frames differing from previous / elapsed): 1.00
formats: 4 PNG, 1 PPM
caveats:
- Estimated animated FPS is an optimistic sampled-frame rate, not a renderer-reported FPS: every distinct sampled frame is counted as if it were a newly rendered frame. It is not a strict upper bound for repeating frames, whose repeats between samples are missed.
- Identical consecutive hashes may mean a static scene OR rendering slower than the sampling interval (sub-frame-rate); this method cannot tell those apart.
- Screendump itself pauses/occupies the guest briefly and takes time; per-dump durations are recorded above. Only part of a dump may pause the guest, so the excluding-screendump-time figure is an approximation.
- Sampling is capped at 1/interval (~4.00/s): a distinct-frame ratio near 1.000 means the measurement is sampling-limited and the true animated rate may be higher.
- Use on an animated screen (title/login); static and LOADING screens under-read. gfxinfo alone is not a reliable cross-check here (see docs/diagnostics.md).
- Mixed PNG/PPM frames in this burst: hashes cover raw encoded bytes, so a format switch can look like a picture change even on a static screen; treat distinct/changed counts cautiously.
--- end FPS measurement ---"#;
        let hashes = ["aa", "bb", "aa", "cc", "cc"];
        let hashes: Vec<String> = hashes.iter().map(|s| s.to_string()).collect();
        let s = summary(&Summary {
            started_wall: wall(),
            port: 4444,
            qemu_version: "11.1.0",
            out_dir: Path::new(r"E:\zero-sail\target\fps-burst"),
            seconds: 30.0,
            interval: 0.25,
            hashes: &hashes,
            changed_count: 2,
            elapsed: 2.0,
            dump_durations: &[0.1, 0.2, 0.3, 0.1, 0.1],
            png_count: 4,
            ppm_count: 1,
            failure: None,
        });
        assert_eq!(s, expected);
    }

    #[test]
    fn sha256_file_lower_matches_standard_vector() {
        let dir = std::env::temp_dir().join(format!("zero-sail-mfps-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("abc.bin");
        std::fs::write(&p, b"abc").unwrap();
        assert_eq!(
            sha256_file_lower(&p).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
