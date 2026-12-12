//! `zero-sail measure-fps` — sampled-FPS estimate from QMP screendumps.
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
use std::io::Read;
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
        let (flag, inline) = crate::host_tools::split_flag(&args[i]);
        let next = args.get(i + 1);
        let take = |i: &mut usize| -> Result<String, String> {
            if let Some(v) = inline {
                return Ok(v.to_string());
            }
            let v = next
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value"))?;
            *i += 1;
            Ok(v)
        };
        match flag {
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
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.len() > 0)
        .unwrap_or(false)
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
    // Stream the frame file: screendumps can be multi-MB and the burst
    // loop hashes one per interval, so never hold the whole file.
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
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
            s.dump_durations
                .iter()
                .copied()
                .fold(f64::INFINITY, f64::min),
            s.dump_durations
                .iter()
                .copied()
                .fold(f64::NEG_INFINITY, f64::max),
        )
    } else {
        (0.0, 0.0, 0.0)
    };
    let cap = if s.interval > 0.0 {
        1.0 / s.interval
    } else {
        0.0
    };

    let mut lines: Vec<String> = vec![
        "--- FPS measurement (zero-sail measure-fps) ---".to_string(),
        format!("started (wall clock): {}", s.started_wall.format_naive()),
        format!("QMP: 127.0.0.1:{} (QEMU {})", s.port, s.qemu_version),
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

/// Ctrl-C: the first event sets a flag so the burst loop can stop and print
/// the partial summary (exit 130); a second event falls through to the
/// default handler and terminates. No portable std hook exists, so other
/// platforms keep the default terminate behavior.
#[cfg(windows)]
mod ctrl_c {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    static INTERRUPTED: AtomicBool = AtomicBool::new(false);
    static SEEN: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "system" fn handler(ctrl_type: u32) -> i32 {
        // CTRL_C_EVENT = 0, CTRL_BREAK_EVENT = 1.
        if (ctrl_type == 0 || ctrl_type == 1) && SEEN.fetch_add(1, Ordering::SeqCst) == 0 {
            INTERRUPTED.store(true, Ordering::SeqCst);
            return 1; // handled: let the burst loop wind down
        }
        0 // second event (or close/logoff): default handler
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetConsoleCtrlHandler(
            handler: Option<unsafe extern "system" fn(u32) -> i32>,
            add: i32,
        ) -> i32;
    }

    pub fn install() {
        unsafe {
            SetConsoleCtrlHandler(Some(handler), 1);
        }
    }

    pub fn interrupted() -> bool {
        INTERRUPTED.load(Ordering::SeqCst)
    }
}

#[cfg(not(windows))]
mod ctrl_c {
    pub fn install() {}
    pub fn interrupted() -> bool {
        false
    }
}

/// Everything one screendump burst accumulated (so the loop is testable
/// against a fake QMP server and the summary stays a pure function).
#[derive(Debug, Default)]
struct Burst {
    hashes: Vec<String>,
    dump_durations: Vec<f64>,
    png_count: usize,
    ppm_count: usize,
    changed_count: usize,
    failure: Option<String>,
    interrupted: bool,
    first_start: Option<Instant>,
    last_end: Option<Instant>,
}

impl Burst {
    /// First dump start → last dump end (the script's elapsed).
    fn elapsed(&self) -> f64 {
        match (self.first_start, self.last_end) {
            (Some(f), Some(l)) => l.duration_since(f).as_secs_f64(),
            _ => 0.0,
        }
    }
}

/// The screendump burst: sample at `--interval` until `--seconds`, hashing
/// every captured frame. Prints one line per frame (like the script).
fn capture_burst(client: &mut QmpClient, a: &Args, out_dir: &Path) -> Burst {
    let mut b = Burst::default();
    let mut previous_hash: Option<String> = None;
    let burst_start = Instant::now();
    let mut index: u32 = 0;
    'burst: loop {
        if ctrl_c::interrupted() {
            b.failure = Some("interrupted (KeyboardInterrupt)".to_string());
            b.interrupted = true;
            break;
        }
        let frame_start = Instant::now();
        if index > 0 && burst_start.elapsed().as_secs_f64() >= a.seconds {
            break;
        }
        if b.first_start.is_none() {
            b.first_start = Some(frame_start);
        }
        let offset = frame_start.duration_since(burst_start).as_secs_f64();
        let wall = local_now();
        let png_path = out_dir.join(frame_filename(index, &wall, offset, "png"));
        let dump_start = Instant::now();
        let (path, fmt) = match screendump_frame(client, &png_path) {
            Ok(v) => v,
            Err(e) => {
                b.failure = Some(format!("screendump failed at frame {index}: {e}"));
                break;
            }
        };
        let dump_end = Instant::now();
        let dump_duration = dump_end.duration_since(dump_start).as_secs_f64();
        b.last_end = Some(dump_end);
        b.dump_durations.push(dump_duration);
        if fmt == "png" {
            b.png_count += 1;
        } else {
            b.ppm_count += 1;
        }
        let digest = match sha256_file_lower(&path) {
            Ok(d) => d,
            Err(e) => {
                b.failure = Some(format!(
                    "could not read captured frame {}: {e}",
                    path.display()
                ));
                break;
            }
        };
        let changed = previous_hash.as_ref().is_some_and(|p| *p != digest);
        if changed {
            b.changed_count += 1;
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
        b.hashes.push(digest.clone());
        previous_hash = Some(digest);
        index += 1;
        // Wait until the next scheduled start (capped at the deadline);
        // if this dump overran its slot, go at once. Sleep in slices so
        // Ctrl-C is noticed promptly (the handler runs on another thread).
        let target = (index as f64 * a.interval).min(a.seconds);
        let mut wait = target - burst_start.elapsed().as_secs_f64();
        while wait > 0.0 {
            if ctrl_c::interrupted() {
                b.failure = Some("interrupted (KeyboardInterrupt)".to_string());
                b.interrupted = true;
                break 'burst;
            }
            let slice = wait.min(0.05);
            std::thread::sleep(Duration::from_secs_f64(slice));
            wait -= slice;
        }
    }
    b
}

pub fn run(args: &[String]) -> ExitCode {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let a = match parse_args(args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{USAGE}\nmeasure-fps: error: {e}");
            return ExitCode::from(2);
        }
    };

    let started_wall = local_now();
    // The script sets its 30 s socket timeout before reading the greeting.
    let mut client = match QmpClient::connect_port_with_timeout(a.port, COMMAND_TIMEOUT) {
        Ok(mut c) => {
            if let Err(e) = c.execute("qmp_capabilities") {
                eprintln!("error: QMP connect/negotiate failed: {e}");
                return ExitCode::FAILURE;
            }
            c
        }
        Err(e) => {
            eprintln!("error: QMP connect/negotiate failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(e) = std::fs::create_dir_all(&a.out) {
        eprintln!("error: cannot create output dir {}: {e}", a.out.display());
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

    ctrl_c::install();
    let b = capture_burst(&mut client, &a, &out_dir);
    drop(client);

    if !b.hashes.is_empty() {
        println!(
            "{}",
            summary(&Summary {
                started_wall,
                port: a.port,
                qemu_version: &qemu_version,
                out_dir: &out_dir,
                seconds: a.seconds,
                interval: a.interval,
                hashes: &b.hashes,
                changed_count: b.changed_count,
                elapsed: b.elapsed(),
                dump_durations: &b.dump_durations,
                png_count: b.png_count,
                ppm_count: b.ppm_count,
                failure: b.failure.as_deref(),
            })
        );
    }
    if let Some(f) = b.failure {
        eprintln!("error: {f}");
        return if b.interrupted {
            ExitCode::from(130)
        } else {
            ExitCode::FAILURE
        };
    }
    if b.hashes.is_empty() {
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
        assert!(
            s.contains("elapsed (first dump start to last dump end): 1.000s"),
            "{s}"
        );
        assert!(
            s.contains(
                "screendump time total: 0.300s over 3 dumps (mean 0.100s, min 0.100s, max 0.100s)"
            ),
            "{s}"
        );
        assert!(
            s.contains("elapsed excluding screendump time: 0.700s"),
            "{s}"
        );
        assert!(s.contains("effective sampling rate: 3.00 samples/s"), "{s}");
        assert!(
            s.contains("estimated animated FPS (distinct hashes / elapsed): 2.00"),
            "{s}"
        );
        assert!(s.contains("estimated animated FPS excl. screendump time (distinct / (elapsed - screendump total)): 2.86"), "{s}");
        assert!(
            s.contains("consecutive-change FPS (frames differing from previous / elapsed): 1.00"),
            "{s}"
        );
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
        assert!(
            s.contains(
                "requested window: 30.000s at 0.250s interval (sampling cap ~4.00 samples/s)"
            ),
            "{s}"
        );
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
        assert!(
            s.contains("result: incomplete -- screendump failed at frame 1: boom"),
            "{s}"
        );
    }

    #[test]
    fn summary_block_matches_python_reference() {
        // Generated by the original Python print_summary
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

    // -- fake QMP server (burst loop / screendump fallback) --------------

    /// How the fake server answers `screendump`.
    #[derive(Clone, Copy)]
    enum DumpReply {
        /// Write the file for PNG requests.
        WritePng,
        /// Error on PNG, write the file for the PPM fallback.
        FailPngWritePpm,
        /// Error on both formats.
        FailBoth,
    }

    fn scratch_dir(tag: &str) -> PathBuf {
        let dir = PathBuf::from("target")
            .join(format!("measure-fps-scratch-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn remove_scratch(dir: &Path) {
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Minimal QMP server on an ephemeral port: greeting, qmp_capabilities,
    /// and screendump requests answered per `behavior`. `constant_frame`
    /// writes identical frame bytes every time (repeat detection).
    fn fake_qmp(behavior: DumpReply, constant_frame: bool) -> (u16, std::thread::JoinHandle<()>) {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut writer = stream.try_clone().unwrap();
            let mut reader = BufReader::new(stream);
            writeln!(
                writer,
                "{{\"QMP\": {{\"version\": {{\"qemu\": {{\"major\": 11, \"minor\": 1, \"micro\": 0}}, \"package\": \"\"}}, \"capabilities\": []}}}}"
            )
            .unwrap();
            writer.flush().unwrap();
            let mut seq = 0u32;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    break; // client disconnected
                }
                let v: serde_json::Value = serde_json::from_str(&line).unwrap();
                let cmd = v["execute"].as_str().unwrap_or("");
                let reply = if cmd == "screendump" {
                    let filename = v["arguments"]["filename"].as_str().unwrap();
                    let format = v["arguments"]["format"].as_str().unwrap_or("");
                    seq += 1;
                    let write = match behavior {
                        DumpReply::WritePng => format == "png",
                        DumpReply::FailPngWritePpm => format == "ppm",
                        DumpReply::FailBoth => false,
                    };
                    if write {
                        let payload = if constant_frame {
                            "same-frame".to_string()
                        } else {
                            format!("frame-{seq}")
                        };
                        std::fs::write(filename, payload).unwrap();
                        "{\"return\": {}}".to_string()
                    } else {
                        "{\"error\": {\"class\": \"GenericError\", \"desc\": \"synthetic failure\"}}"
                            .to_string()
                    }
                } else {
                    "{\"return\": {}}".to_string()
                };
                writeln!(writer, "{reply}").unwrap();
                writer.flush().unwrap();
            }
        });
        (port, handle)
    }

    #[test]
    fn screendump_falls_back_to_ppm() {
        let dir = scratch_dir("ppm");
        let (port, server) = fake_qmp(DumpReply::FailPngWritePpm, false);
        let mut c = QmpClient::connect_port_with_timeout(port, Duration::from_secs(10)).unwrap();
        c.execute("qmp_capabilities").unwrap();
        let (path, fmt) = screendump_frame(&mut c, &dir.join("frame.png")).unwrap();
        assert_eq!(fmt, "ppm");
        assert_eq!(path.extension().unwrap(), "ppm");
        assert!(path.exists());
        drop(c);
        server.join().unwrap();
        remove_scratch(&dir);
    }

    #[test]
    fn screendump_reports_both_failures() {
        let dir = scratch_dir("fail");
        let (port, server) = fake_qmp(DumpReply::FailBoth, false);
        let mut c = QmpClient::connect_port_with_timeout(port, Duration::from_secs(10)).unwrap();
        c.execute("qmp_capabilities").unwrap();
        let err = screendump_frame(&mut c, &dir.join("frame.png")).unwrap_err();
        assert!(err.starts_with("screendump failed (png: "), "{err}");
        assert!(err.contains("; ppm: "), "{err}");
        assert!(!dir.join("frame.png").exists());
        drop(c);
        server.join().unwrap();
        remove_scratch(&dir);
    }

    #[test]
    fn burst_captures_distinct_frames() {
        let dir = scratch_dir("burst");
        let (port, server) = fake_qmp(DumpReply::WritePng, false);
        let mut c = QmpClient::connect_port_with_timeout(port, Duration::from_secs(10)).unwrap();
        c.execute("qmp_capabilities").unwrap();
        let a = Args {
            port,
            seconds: 0.02,
            interval: 0.001,
            out: dir.clone(),
        };
        let b = capture_burst(&mut c, &a, &dir);
        assert!(b.failure.is_none(), "{:?}", b.failure);
        assert!(!b.interrupted);
        assert!(b.hashes.len() >= 2, "captured {}", b.hashes.len());
        assert_eq!(b.png_count, b.hashes.len());
        assert_eq!(b.ppm_count, 0);
        assert_eq!(b.changed_count, b.hashes.len() - 1);
        assert!(b.elapsed() > 0.0);
        assert_eq!(b.dump_durations.len(), b.hashes.len());
        drop(c);
        server.join().unwrap();
        remove_scratch(&dir);
    }

    #[test]
    fn burst_repeated_frames_are_not_changes() {
        let dir = scratch_dir("repeat");
        let (port, server) = fake_qmp(DumpReply::WritePng, true);
        let mut c = QmpClient::connect_port_with_timeout(port, Duration::from_secs(10)).unwrap();
        c.execute("qmp_capabilities").unwrap();
        let a = Args {
            port,
            seconds: 0.02,
            interval: 0.001,
            out: dir.clone(),
        };
        let b = capture_burst(&mut c, &a, &dir);
        assert!(b.failure.is_none(), "{:?}", b.failure);
        assert!(b.hashes.len() >= 2, "captured {}", b.hashes.len());
        assert_eq!(b.changed_count, 0);
        assert!(b.hashes.windows(2).all(|w| w[0] == w[1]));
        drop(c);
        server.join().unwrap();
        remove_scratch(&dir);
    }

    #[test]
    fn args_accept_flag_equals_value_form() {
        let a = parse_args(&argv(&[
            "measure-fps",
            "--port=5555",
            "--seconds=2.5",
            "--interval=0.1",
            "--out=x/y",
        ]))
        .unwrap();
        assert_eq!(a.port, 5555);
        assert_eq!(a.seconds, 2.5);
        assert_eq!(a.interval, 0.1);
        assert_eq!(a.out, PathBuf::from("x/y"));
    }
}
