//! `zero-sail fps-overlay`: sampled frame-change FPS estimate for a running
//! guest.
//!
//! Kept from the original Python overlay: the QMP sampler (one short-lived
//! connection per dump: connect -> `qmp_capabilities` -> `screendump` with
//! PNG and PPM fallback -> `query-status` -> disconnect, so a concurrent
//! supervisor screendump is not starved), SHA-256 frame digests, the
//! sliding-window estimate (sampled / distinct / changed rates, dump
//! durations, saturation warning), transient-failure backoff with a fatal
//! threshold after 5 consecutive dumps, and the console stats line.
//!
//! Dropped: the Tk overlay window (`--integrate` click-through graph panel,
//! `--corner`/`--alpha`/`--panel-*`) and the `--title-only` QEMU-title-bar
//! mode. This is a dev-only diagnostic; its useful part is the sampled
//! estimate, and a Rust console needs no GUI toolkit. `--duration` was
//! added for bounded/scripted runs.

use std::collections::{HashSet, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::supervisor::QmpClient;

/// Minimum sliding window the estimate accepts (same as the Python parser).
pub const MIN_WINDOW_SECONDS: f64 = 2.0;
/// Consecutive failed dumps before the sampler gives up.
pub const FATAL_CONSECUTIVE_FAILURES: u32 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameFormat {
    Png,
    Ppm,
}

/// One sampled frame in the sliding window.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameEvent {
    /// Monotonic timestamp (seconds since sampler start).
    pub ts: f64,
    pub digest: String,
    pub changed: bool,
    pub dump_duration: f64,
    pub fmt: FrameFormat,
}

/// Running totals carried alongside the window (not part of the window).
#[derive(Debug, Clone, Default)]
pub struct Counters {
    pub status: String,
    pub frames_total: u64,
    pub failures: u64,
    pub png_count: u64,
    pub ppm_count: u64,
}

impl Counters {
    pub fn new() -> Self {
        Self {
            status: "?".to_string(),
            ..Self::default()
        }
    }
}

/// Sliding-window estimate (the Python `estimate()` dict, typed).
#[derive(Debug, Clone, PartialEq)]
pub struct Estimate {
    pub ready: bool,
    pub status: String,
    pub samples: usize,
    pub frames_total: u64,
    pub failures: u64,
    pub distinct: usize,
    pub distinct_ratio: f64,
    pub changed: usize,
    pub span: f64,
    pub sample_rate: f64,
    pub distinct_rate: f64,
    pub changed_rate: f64,
    pub dump_mean_ms: f64,
    pub dump_max_ms: f64,
    pub png_count: u64,
    pub ppm_count: u64,
    pub saturated: bool,
}

/// Drop events older than the window (always keep at least 2).
pub fn prune(events: &mut VecDeque<FrameEvent>, now: f64, window_seconds: f64) {
    let cutoff = now - window_seconds;
    while events.len() > 2 && events[0].ts < cutoff {
        events.pop_front();
    }
}

/// Sliding-window rates from sampled frame events (pure function).
pub fn estimate(events: &VecDeque<FrameEvent>, now: f64, c: &Counters) -> Estimate {
    let samples = events.len();
    if samples == 0 {
        return Estimate {
            ready: false,
            status: c.status.clone(),
            samples: 0,
            frames_total: c.frames_total,
            failures: c.failures,
            distinct: 0,
            distinct_ratio: 0.0,
            changed: 0,
            span: 0.0,
            sample_rate: 0.0,
            distinct_rate: 0.0,
            changed_rate: 0.0,
            dump_mean_ms: 0.0,
            dump_max_ms: 0.0,
            png_count: c.png_count,
            ppm_count: c.ppm_count,
            saturated: false,
        };
    }
    let span = now - events[0].ts;
    let mut digests: HashSet<&str> = HashSet::new();
    let mut changed = 0usize;
    let mut dump_sum = 0.0f64;
    let mut dump_max = 0.0f64;
    for e in events {
        digests.insert(e.digest.as_str());
        if e.changed {
            changed += 1;
        }
        dump_sum += e.dump_duration;
        dump_max = dump_max.max(e.dump_duration);
    }
    let distinct = digests.len();
    let usable = span > 0.0 && samples > 1;
    let rate = |n: f64| if usable { n / span } else { 0.0 };
    Estimate {
        ready: usable && span >= 1.0,
        status: c.status.clone(),
        samples,
        frames_total: c.frames_total,
        failures: c.failures,
        distinct,
        distinct_ratio: distinct as f64 / samples as f64,
        changed,
        span,
        sample_rate: rate(samples as f64),
        distinct_rate: rate(distinct as f64),
        changed_rate: rate(changed as f64),
        dump_mean_ms: dump_sum / samples as f64 * 1000.0,
        dump_max_ms: dump_max * 1000.0,
        png_count: c.png_count,
        ppm_count: c.ppm_count,
        saturated: samples > 3 && distinct as f64 / samples as f64 >= 0.9,
    }
}

/// Single-line console stats, mirroring the Python `format_stats`.
pub fn format_stats(s: &Estimate, interval: f64) -> String {
    let cap = if interval > 0.0 { 1.0 / interval } else { 0.0 };
    let state = if s.ready { "ready" } else { "warming up" };
    let warn = if s.saturated { " SAMPLING-LIMITED" } else { "" };
    format!(
        "[{state}] guest={} FPS~{:.2}/s changes ({} changed / {} samples in {:.1}s) \
         distinct~{:.2}/s ratio={:.3} sample={:.2}/s (cap {:.2}/s) \
         dump mean {:.1}ms max {:.1}ms PNG {} PPM {} failures={}{warn}",
        s.status,
        s.changed_rate,
        s.changed,
        s.samples,
        s.span,
        s.distinct_rate,
        s.distinct_ratio,
        s.sample_rate,
        cap,
        s.dump_mean_ms,
        s.dump_max_ms,
        s.png_count,
        s.ppm_count,
        s.failures,
    )
}

/// `fps-overlay` options.
#[derive(Debug, Clone, PartialEq)]
pub struct OverlayOptions {
    pub port: u16,
    pub interval: f64,
    pub window_seconds: f64,
    pub out: PathBuf,
    /// Stop after this many seconds; `None` runs until Ctrl-C.
    pub duration: Option<f64>,
}

impl Default for OverlayOptions {
    fn default() -> Self {
        Self {
            port: 4444,
            interval: 0.25,
            window_seconds: 10.0,
            out: PathBuf::from("images/fps-overlay"),
            duration: None,
        }
    }
}

/// Parse and validate `fps-overlay` options (`args[0]` is the subcommand).
pub fn parse_options(args: &[String]) -> Result<OverlayOptions, String> {
    let mut o = OverlayOptions::default();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--port" => {
                if let Some(v) = args.get(i + 1) {
                    o.port = v.parse().map_err(|_| format!("bad --port '{v}'"))?;
                    i += 1;
                }
            }
            "--interval" => {
                if let Some(v) = args.get(i + 1) {
                    o.interval = v.parse().map_err(|_| format!("bad --interval '{v}'"))?;
                    i += 1;
                }
            }
            "--window-seconds" => {
                if let Some(v) = args.get(i + 1) {
                    o.window_seconds = v
                        .parse()
                        .map_err(|_| format!("bad --window-seconds '{v}'"))?;
                    i += 1;
                }
            }
            "--out" => {
                if let Some(v) = args.get(i + 1) {
                    o.out = PathBuf::from(v);
                    i += 1;
                }
            }
            "--duration" => {
                if let Some(v) = args.get(i + 1) {
                    o.duration = Some(v.parse().map_err(|_| format!("bad --duration '{v}'"))?);
                    i += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    if !(1..=65535).contains(&o.port) {
        return Err("--port must be between 1 and 65535".to_string());
    }
    if !o.interval.is_finite() || o.interval <= 0.0 {
        return Err("--interval must be positive and finite".to_string());
    }
    if !o.window_seconds.is_finite() || o.window_seconds < MIN_WINDOW_SECONDS {
        return Err(format!(
            "--window-seconds must be finite and at least {MIN_WINDOW_SECONDS}"
        ));
    }
    if let Some(d) = o.duration {
        if !d.is_finite() || d <= 0.0 {
            return Err("--duration must be positive and finite".to_string());
        }
    }
    Ok(o)
}

fn absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    }
}

fn file_nonempty(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|m| m.len() > 0)
        .unwrap_or(false)
}

/// Max bytes we will stream from a captured frame for hashing (64 MiB).
/// Real screendumps are ~1-8 MiB; a malformed/hostile QMP reply that writes
/// a huge file is rejected instead of being copied fully into memory.
pub const MAX_FRAME_HASH_BYTES: u64 = 64 * 1024 * 1024;

/// Bounded streaming SHA-256 of `path`. Reads in 64 KiB chunks (never
/// holding the whole frame in memory) and rejects files larger than
/// `max_bytes` with a descriptive error. Returns lowercase hex, matching
/// the existing frame-digest contract (F-14).
pub fn hash_file_bounded(path: &Path, max_bytes: u64) -> Result<String, String> {
    let mut file = std::fs::File::open(path)
        .map_err(|e| format!("could not read captured frame {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("could not read captured frame {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > max_bytes {
            return Err(format!(
                "captured frame {} exceeds {max_bytes} byte hash cap",
                path.display()
            ));
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    Ok(out)
}

/// One captured frame.
#[derive(Debug)]
pub struct Sample {
    pub digest: String,
    pub status: String,
    pub dump_duration: f64,
    pub fmt: FrameFormat,
}

/// Capture one frame to `png_path` (PPM fallback), hash it, and read guest
/// status. Uses a fresh QMP connection that is released on return.
pub fn sample_once(port: u16, png_path: &Path) -> Result<Sample, String> {
    let mut client =
        QmpClient::connect_port(port).map_err(|e| format!("QMP connect failed: {e}"))?;
    // The Python overlay's command timeout is 30 s (a screendump on a busy
    // guest can exceed the supervisor's 10 s default).
    client.set_read_timeout(Duration::from_secs(30));
    client
        .execute("qmp_capabilities")
        .map_err(|e| format!("QMP capabilities failed: {e}"))?;
    let dump_start = Instant::now();
    let (path, fmt) = screendump_frame(&mut client, png_path)?;
    let digest = hash_file_bounded(&path, MAX_FRAME_HASH_BYTES)?;
    let status = client
        .execute("query-status")
        .ok()
        .and_then(|v| v.get("status").and_then(|s| s.as_str()).map(str::to_string))
        .unwrap_or_else(|| "?".to_string());
    Ok(Sample {
        digest,
        status,
        dump_duration: dump_start.elapsed().as_secs_f64(),
        fmt,
    })
}

/// QMP screendump: PNG first, PPM fallback (same shape as the supervisor's
/// `AndroidSession::screendump`), returning the written path and format.
pub fn screendump_frame(
    client: &mut QmpClient,
    png_path: &Path,
) -> Result<(PathBuf, FrameFormat), String> {
    let mut errors: Vec<String> = Vec::new();
    let png = absolute(png_path);
    match client.execute_with_args(
        "screendump",
        serde_json::json!({"filename": png.display().to_string(), "format": "png"}),
    ) {
        Ok(_) if file_nonempty(&png) => return Ok((png, FrameFormat::Png)),
        Ok(_) => errors.push("png: QMP returned OK but no file was written".to_string()),
        Err(e) => errors.push(format!("png: {e}")),
    }
    let ppm = png.with_extension("ppm");
    match client.execute_with_args(
        "screendump",
        serde_json::json!({"filename": ppm.display().to_string(), "format": "ppm"}),
    ) {
        Ok(_) if file_nonempty(&ppm) => return Ok((ppm, FrameFormat::Ppm)),
        Ok(_) => errors.push("ppm: QMP returned OK but no file was written".to_string()),
        Err(e) => errors.push(format!("ppm: {e}")),
    }
    Err(format!("screendump failed ({})", errors.join("; ")))
}

/// Sampling loop: one dump per interval, sliding-window stats after each
/// dump (and after transient failures), exponential backoff on failure.
pub fn run_sampler(opts: &OverlayOptions) -> ExitCode {
    if let Err(e) = std::fs::create_dir_all(&opts.out) {
        eprintln!("cannot create output dir {}: {e}", opts.out.display());
        return ExitCode::FAILURE;
    }
    let out_dir = absolute(&opts.out);
    let paths = [out_dir.join("overlay-a.png"), out_dir.join("overlay-b.png")];
    println!(
        "Zero Sail FPS overlay (console): sampled frame-change estimate, cap {:.2}/s. Ctrl-C to stop.",
        1.0 / opts.interval
    );
    let start = Instant::now();
    let elapsed = || start.elapsed().as_secs_f64();
    let mut planned = 0.0f64;
    let mut events: VecDeque<FrameEvent> = VecDeque::new();
    let mut previous: Option<String> = None;
    let mut counters = Counters::new();
    let mut consecutive_failures = 0u32;
    let mut index = 0usize;
    loop {
        if opts.duration.is_some_and(|d| elapsed() >= d) {
            break;
        }
        let now = elapsed();
        if planned > now {
            std::thread::sleep(Duration::from_secs_f64((planned - now).min(0.25)));
            continue;
        }
        match sample_once(opts.port, &paths[index % 2]) {
            Ok(sample) => {
                consecutive_failures = 0;
                counters.frames_total += 1;
                counters.status = sample.status;
                match sample.fmt {
                    FrameFormat::Png => counters.png_count += 1,
                    FrameFormat::Ppm => counters.ppm_count += 1,
                }
                let changed = previous.as_ref().is_some_and(|p| *p != sample.digest);
                previous = Some(sample.digest.clone());
                let ts = elapsed();
                events.push_back(FrameEvent {
                    ts,
                    digest: sample.digest,
                    changed,
                    dump_duration: sample.dump_duration,
                    fmt: sample.fmt,
                });
                prune(&mut events, ts, opts.window_seconds);
                index += 1;
                println!(
                    "{}",
                    format_stats(&estimate(&events, ts, &counters), opts.interval)
                );
                planned += opts.interval;
                let now = elapsed();
                if planned < now {
                    planned = now;
                }
            }
            Err(e) => {
                counters.failures += 1;
                consecutive_failures += 1;
                if consecutive_failures >= FATAL_CONSECUTIVE_FAILURES {
                    eprintln!("screendump failed ({consecutive_failures}x): {e}");
                    return ExitCode::FAILURE;
                }
                let now = elapsed();
                println!(
                    "{}",
                    format_stats(&estimate(&events, now, &counters), opts.interval)
                );
                let delay = (0.5 * 2f64.powi(consecutive_failures as i32 - 1)).min(4.0);
                planned = elapsed() + delay;
            }
        }
    }
    ExitCode::SUCCESS
}

/// Entry point for `zero-sail fps-overlay`.
pub fn run(args: &[String]) -> ExitCode {
    match parse_options(args) {
        Ok(opts) => run_sampler(&opts),
        Err(e) => {
            eprintln!("fps-overlay: {e}");
            eprintln!(
                "usage: zero-sail fps-overlay [--port N] [--interval SECS] \
                 [--window-seconds SECS] [--out DIR] [--duration SECS]"
            );
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(ts: f64, digest: &str, changed: bool, dump: f64) -> FrameEvent {
        FrameEvent {
            ts,
            digest: digest.to_string(),
            changed,
            dump_duration: dump,
            fmt: FrameFormat::Png,
        }
    }

    /// Recorded sample shape: six dumps 0.25 s apart, four distinct frames.
    fn sample_events() -> VecDeque<FrameEvent> {
        VecDeque::from(vec![
            ev(0.0, "a", false, 0.05),
            ev(0.25, "b", true, 0.06),
            ev(0.50, "b", false, 0.04),
            ev(0.75, "c", true, 0.08),
            ev(1.00, "a", true, 0.05),
            ev(1.25, "d", true, 0.07),
        ])
    }

    /// Write bytes to a uniquely named temp file and return its path.
    fn temp_frame(name: &str, bytes: &[u8]) -> PathBuf {
        let p = std::env::temp_dir().join(format!("zs-fps-hash-{}-{name}", std::process::id()));
        std::fs::write(&p, bytes).unwrap();
        p
    }

    #[test]
    fn hash_file_bounded_matches_sha256_and_streams_chunks() {
        let p = temp_frame("abc", b"abc");
        assert_eq!(
            hash_file_bounded(&p, 1024).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let _ = std::fs::remove_file(&p);

        // Larger than one 64 KiB chunk: streams across chunks and still
        // matches the one-shot digest.
        let bytes: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let p = temp_frame("chunks", &bytes);
        let mut h = Sha256::new();
        h.update(&bytes);
        let d = h.finalize();
        let mut expected = String::with_capacity(64);
        for b in d {
            expected.push_str(&format!("{b:02x}"));
        }
        assert_eq!(hash_file_bounded(&p, 1_000_000).unwrap(), expected);
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn hash_file_bounded_rejects_oversized_and_missing_files() {
        let p = temp_frame("small", b"0123456789");
        let err = hash_file_bounded(&p, 5).unwrap_err();
        assert!(err.contains("exceeds 5 byte hash cap"), "err: {err}");
        // Exactly at the cap is accepted; one byte over is not.
        assert_eq!(hash_file_bounded(&p, 10).unwrap().len(), 64);
        let err = hash_file_bounded(&p, 9).unwrap_err();
        assert!(err.contains("exceeds 9 byte hash cap"), "err: {err}");
        let _ = std::fs::remove_file(&p);

        let missing =
            std::env::temp_dir().join(format!("zs-fps-hash-{}-missing", std::process::id()));
        assert!(hash_file_bounded(&missing, 1024).is_err());
    }

    #[test]
    fn prune_drops_old_events_but_keeps_two() {
        let mut events = sample_events();
        prune(&mut events, 10.0, 2.0);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].digest, "a");
        assert_eq!(events[1].digest, "d");
    }

    #[test]
    fn estimate_empty_is_not_ready() {
        let e = estimate(&VecDeque::new(), 0.0, &Counters::new());
        assert!(!e.ready);
        assert_eq!(e.samples, 0);
        assert_eq!(e.status, "?");
        assert_eq!(e.distinct_ratio, 0.0);
    }

    #[test]
    fn estimate_rates_from_recorded_sample() {
        let events = sample_events();
        let mut c = Counters::new();
        c.status = "running".into();
        c.frames_total = 6;
        c.png_count = 6;
        let e = estimate(&events, 1.25, &c);
        assert!(e.ready);
        assert_eq!(e.status, "running");
        assert_eq!(e.samples, 6);
        assert_eq!(e.distinct, 4); // a, b, c, d
        assert_eq!(e.changed, 4);
        assert_eq!(e.span, 1.25);
        assert!((e.sample_rate - 4.8).abs() < 1e-9);
        assert!((e.distinct_rate - 3.2).abs() < 1e-9);
        assert!((e.changed_rate - 3.2).abs() < 1e-9);
        assert!((e.distinct_ratio - 4.0 / 6.0).abs() < 1e-9);
        assert!((e.dump_mean_ms - 58.333_333).abs() < 1e-3);
        assert!((e.dump_max_ms - 80.0).abs() < 1e-9);
        assert!(!e.saturated);
    }

    #[test]
    fn estimate_ready_needs_a_second_of_span() {
        let events = VecDeque::from(vec![ev(0.0, "a", false, 0.1), ev(0.5, "b", true, 0.1)]);
        let e = estimate(&events, 0.5, &Counters::new());
        assert!(!e.ready); // span 0.5 < 1.0
        assert!(e.sample_rate > 0.0);
        let e = estimate(&events, 1.0, &Counters::new());
        assert!(e.ready);
    }

    #[test]
    fn saturation_flags_sampling_limited() {
        // >3 samples and >= 90% distinct -> saturated.
        let events: VecDeque<FrameEvent> = (0..5)
            .map(|i| ev(i as f64 * 0.25, &format!("d{i}"), i > 0, 0.05))
            .collect();
        assert!(estimate(&events, 1.0, &Counters::new()).saturated);
        // Repeated frames -> not saturated.
        let events: VecDeque<FrameEvent> = (0..5)
            .map(|i| ev(i as f64 * 0.25, "same", i > 0, 0.05))
            .collect();
        assert!(!estimate(&events, 1.0, &Counters::new()).saturated);
    }

    /// Recorded sample: the first ten frame timestamps (ns) from
    /// `target/sf-latency-battle1.txt` (read-only reference in the main
    /// repo). The overlay doesn't parse SurfaceFlinger dumps, but these are
    /// real frame-cadence data, so they pin the span/rate math against
    /// recorded jitter instead of a uniform synthetic grid.
    const SF_SAMPLE_NS: [u64; 15] = [
        334457587700,
        334558947500,
        334649336400,
        334800787200,
        334870331200,
        334924491600,
        334984162800,
        335031285700,
        335119397100,
        335168295100,
        335212756000,
        335258891500,
        335314077000,
        335527759900,
        335616137900,
    ];

    #[test]
    fn estimate_on_recorded_sf_frame_timestamps() {
        let base = SF_SAMPLE_NS[0] as f64 / 1e9;
        let events: VecDeque<FrameEvent> = SF_SAMPLE_NS
            .iter()
            .enumerate()
            .map(|(i, ns)| ev(*ns as f64 / 1e9 - base, &format!("f{i}"), i > 0, 0.05))
            .collect();
        let last = events.back().unwrap().ts;
        let e = estimate(&events, last, &Counters::new());
        let n = SF_SAMPLE_NS.len();
        let expected_span = (SF_SAMPLE_NS[n - 1] - SF_SAMPLE_NS[0]) as f64 / 1e9;
        assert!((e.span - expected_span).abs() < 1e-6, "{e:?}");
        assert_eq!(e.samples, n);
        assert_eq!(e.distinct, n);
        assert!(e.ready, "span {expected_span}s should exceed 1s");
        assert!((e.sample_rate - n as f64 / expected_span).abs() < 1e-9);
        // Every event except the first counts as a change.
        assert_eq!(e.changed, n - 1);
    }

    #[test]
    fn format_stats_carries_the_python_fields() {
        let events = sample_events();
        let text = format_stats(&estimate(&events, 1.25, &Counters::new()), 0.25);
        assert!(text.contains("FPS~3.20/s changes"), "{text}");
        assert!(text.contains("distinct~3.20/s"), "{text}");
        assert!(text.contains("cap 4.00/s"), "{text}");
        assert!(text.contains("PNG 0 PPM 0"), "{text}");
    }

    #[test]
    fn options_validate_like_the_python_parser() {
        let ok = parse_options(&[
            "fps-overlay".to_string(),
            "--port".to_string(),
            "4445".to_string(),
            "--interval".to_string(),
            "0.5".to_string(),
            "--duration".to_string(),
            "3".to_string(),
        ])
        .unwrap();
        assert_eq!(ok.port, 4445);
        assert_eq!(ok.interval, 0.5);
        assert_eq!(ok.duration, Some(3.0));
        assert!(parse_options(&["fps-overlay".into(), "--port".into(), "0".into()]).is_err());
        assert!(parse_options(&["fps-overlay".into(), "--interval".into(), "0".into()]).is_err());
        assert!(
            parse_options(&["fps-overlay".into(), "--window-seconds".into(), "1".into()]).is_err()
        );
        assert!(parse_options(&["fps-overlay".into(), "--duration".into(), "-1".into()]).is_err());
    }
}
