//! `zero-sail watch-boot` — adb boot-completion watcher.
//!
//! Polls adb until the guest reports `sys.boot_completed=1` (stdlib
//! only). Used during the cold-boot experiments in
//! `docs/optimization.md`: start the watcher in one terminal *just
//! before launching QEMU*, because elapsed time is measured from this
//! command's start.
//!
//! Behaviour: one `adb connect <addr>` attempt at start (failure is
//! ignored — the guest is usually not up yet), then poll
//! `adb -s <addr> shell getprop sys.boot_completed` every `--interval`
//! seconds. A failed poll retries `adb connect` before the next poll.
//! Timestamped lines are printed for the first time adbd answers any
//! shell command (even while the property is empty) and for the first
//! `boot_completed=1`.
//!
//! Exit codes: 0 once `boot_completed=1` is observed; 2 when
//! `--timeout` (default 900 s) elapses first; 1 when adb cannot be
//! found; 2 on argument-validation errors. Ctrl-C terminates the
//! process directly (the Python original prints a final line and exits
//! 130; std has no portable keyboard-interrupt hook).

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use crate::host_tools::local_now;
use crate::supervisor;

#[derive(Debug, Clone, PartialEq)]
struct Args {
    addr: String,
    interval: f64,
    adb: Option<String>,
    timeout: f64,
}

const USAGE: &str = "\
usage: zero-sail watch-boot [--addr ADDR] [--interval SECS]
                            [--adb PATH] [--timeout SECS]";

fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut a = Args {
        addr: "127.0.0.1:5555".to_string(),
        interval: 5.0,
        adb: None,
        timeout: 900.0,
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
            "--addr" => a.addr = take(&mut i)?,
            "--interval" => {
                a.interval = take(&mut i)?
                    .parse()
                    .map_err(|_| "--interval must be a number".to_string())?
            }
            "--adb" => a.adb = Some(take(&mut i)?),
            "--timeout" => {
                a.timeout = take(&mut i)?
                    .parse()
                    .map_err(|_| "--timeout must be a number".to_string())?
            }
            other => return Err(format!("unrecognized argument: {other}")),
        }
        i += 1;
    }
    if !a.interval.is_finite() || a.interval <= 0.0 {
        return Err("--interval must be positive and finite".to_string());
    }
    if !a.timeout.is_finite() || a.timeout <= 0.0 {
        return Err("--timeout must be positive and finite".to_string());
    }
    Ok(a)
}

/// `shutil.which`: an explicit path is checked directly; a bare name
/// searches PATH honouring PATHEXT on Windows (.COM/.EXE/.BAT/.CMD).
fn which(name: &str) -> Option<PathBuf> {
    let p = Path::new(name);
    if p.is_absolute() || p.components().count() > 1 {
        return p.is_file().then(|| p.to_path_buf());
    }
    let path_var = std::env::var_os("PATH")?;
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string())
            .split(';')
            .filter(|e| !e.is_empty())
            .map(|e| e.to_string())
            .collect()
    } else {
        Vec::new()
    };
    for dir in std::env::split_paths(&path_var) {
        let direct = dir.join(name);
        if direct.is_file() {
            return Some(direct);
        }
        if cfg!(windows) && p.extension().is_none() {
            for ext in &exts {
                let cand = dir.join(format!("{name}{ext}"));
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    None
}

/// `_log`: local ISO timestamp, elapsed seconds, message.
fn log(start: Instant, message: &str) {
    println!(
        "{} elapsed={:.1}s {message}",
        local_now().format_iso_offset(),
        start.elapsed().as_secs_f64()
    );
}

/// Flatten whitespace like the script's `" ".join(text.split())`.
fn flatten(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// One adb command: `(exit code, flattened stdout, flattened stderr)`.
/// A timeout or spawn error yields `None` rather than raising, so
/// polling simply continues.
fn run_adb(adb: &Path, args: &[&str], timeout: Duration) -> Option<(Option<i32>, String, String)> {
    let mut cmd = std::process::Command::new(adb);
    cmd.args(args);
    supervisor::run_with_timeout_split(&mut cmd, timeout)
        .map(|(status, out, err)| (status.code(), flatten(&out), flatten(&err)))
}

fn rc_text(rc: Option<i32>) -> String {
    rc.map_or_else(|| "None".to_string(), |c| c.to_string())
}

/// What one `getprop` poll means: an adbd answer carrying the first
/// stdout token, or reconnect (adb itself failed / printed an error).
#[derive(Debug, PartialEq, Eq)]
enum Poll {
    Answered(String),
    Reconnect,
}

fn classify_poll(rc: Option<i32>, out: &str, err: &str) -> Poll {
    // adb prints its own errors ("error: device ... not found") to
    // stderr with a non-zero exit on most builds; guard the rc=0 case
    // too so an error string is never read as a shell answer. stdout
    // and stderr are checked separately, like the script.
    let answered = rc == Some(0)
        && !out.starts_with("error:")
        && !out.starts_with("adb:")
        && !err.starts_with("error:")
        && !err.starts_with("adb:");
    if answered {
        Poll::Answered(out.split_whitespace().next().unwrap_or("").to_string())
    } else {
        Poll::Reconnect
    }
}

#[derive(Debug, PartialEq, Eq)]
enum WatchOutcome {
    Booted,
    TimedOut,
}

/// The poll state machine, factored out of `run` so tests can drive it
/// with a fake adb and clock (never spawning adb). `elapsed` returns
/// seconds since start; `run_adb` returns `(exit, stdout, stderr)`;
/// `sleep` waits; `log_msg` records each timestamped message.
fn poll_loop<F, S, L, T>(
    a: &Args,
    mut elapsed: T,
    mut run_adb: F,
    mut sleep: S,
    mut log_msg: L,
) -> WatchOutcome
where
    T: FnMut() -> f64,
    F: FnMut(&[&str], Duration) -> Option<(Option<i32>, String, String)>,
    S: FnMut(f64),
    L: FnMut(&str),
{
    let mut adbd_seen = false;
    loop {
        if elapsed() >= a.timeout {
            log_msg(&format!(
                "timeout: no boot_completed=1 within {}s",
                fmt_g(a.timeout)
            ));
            return WatchOutcome::TimedOut;
        }

        let poll = run_adb(
            &["-s", &a.addr, "shell", "getprop", "sys.boot_completed"],
            Duration::from_secs(5),
        );
        let (rc, out, err) = match poll {
            Some(t) => t,
            None => (None, String::new(), "timed out".to_string()),
        };
        match classify_poll(rc, &out, &err) {
            Poll::Answered(value) => {
                if !adbd_seen {
                    adbd_seen = true;
                    log_msg(&format!(
                        "adbd answered shell command: getprop sys.boot_completed={} (first answer)",
                        crate::host_tools::py_str_repr(&value)
                    ));
                }
                if value == "1" {
                    log_msg("boot_completed=1");
                    return WatchOutcome::Booted;
                }
            }
            Poll::Reconnect => {
                // Reconnect before the next poll so a failed pre-boot
                // connect does not strand the watcher; ignore failure.
                let _ = run_adb(&["connect", &a.addr], Duration::from_secs(5));
            }
        }

        let remaining = a.timeout - elapsed();
        if remaining > 0.0 {
            sleep(a.interval.min(remaining));
        }
    }
}

pub fn run(args: &[String]) -> ExitCode {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let a = match parse_args(args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{USAGE}\nwatch-boot: error: {e}");
            return ExitCode::from(2);
        }
    };

    // Elapsed times below are measured from here, i.e. from command
    // start: start the watcher just before launching QEMU.
    let start = Instant::now();

    let adb = match &a.adb {
        Some(p) => which(p),
        None => supervisor::locate_adb(),
    };
    let Some(adb) = adb else {
        eprintln!("error: adb not found (put platform-tools on PATH or pass --adb PATH)");
        return ExitCode::FAILURE;
    };

    log(
        start,
        &format!(
            "watching {} every {}s, timeout {}s (elapsed measured from script start)",
            a.addr,
            fmt_g(a.interval),
            fmt_g(a.timeout)
        ),
    );

    // One connect attempt at start; ignore failure (guest not up yet).
    let init = run_adb(&adb, &["connect", &a.addr], Duration::from_secs(5));
    let (rc, out, err) = match init {
        Some((rc, out, err)) => (rc, out, err),
        None => (None, String::new(), "timed out".to_string()),
    };
    // Python logs `out or err`.
    let text = if out.is_empty() { &err } else { &out };
    log(
        start,
        format!(
            "adb connect {} at start: rc={} {}",
            a.addr,
            rc_text(rc),
            text
        )
        .trim_end(),
    );

    match poll_loop(
        &a,
        || start.elapsed().as_secs_f64(),
        |args, timeout| run_adb(&adb, args, timeout),
        |secs| std::thread::sleep(Duration::from_secs_f64(secs)),
        |message| log(start, message),
    ) {
        WatchOutcome::Booted => ExitCode::SUCCESS,
        WatchOutcome::TimedOut => ExitCode::from(2),
    }
}

/// Python `%g` (precision 6): fixed form for exponents in [-4, 6),
/// exponent form otherwise, up to 6 significant digits with trailing
/// zeros removed (`5`, `0.25`, `1e-05`, `1.23457e+06`).
fn fmt_g(x: f64) -> String {
    if x.is_nan() {
        return "nan".to_string();
    }
    if x.is_infinite() {
        return if x < 0.0 { "-inf" } else { "inf" }.to_string();
    }
    if x == 0.0 {
        return "0".to_string();
    }
    // Round to 6 significant digits first so 999999.9 carries to 1e+06.
    let rounded: f64 = format!("{x:.5e}").parse().unwrap_or(x);
    if rounded == 0.0 {
        return "0".to_string();
    }
    let exp = rounded.abs().log10().floor() as i32;
    if !(-4..6).contains(&exp) {
        let sci = format!("{rounded:.5e}"); // e.g. "1.23457e6"
        let (m, e) = sci.split_once('e').unwrap_or((&sci, "0"));
        let e: i32 = e.parse().unwrap_or(exp);
        format!(
            "{}e{}{:02}",
            trim_float(m),
            if e < 0 { '-' } else { '+' },
            e.abs()
        )
    } else {
        let decimals = (5 - exp).max(0) as usize;
        trim_float(&format!("{rounded:.decimals$}"))
    }
}

/// Drop trailing zeros (and a bare trailing dot) from a fixed float.
fn trim_float(s: &str) -> String {
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn defaults_match_the_script() {
        let a = parse_args(&argv(&["watch-boot"])).unwrap();
        assert_eq!(a.addr, "127.0.0.1:5555");
        assert_eq!(a.interval, 5.0);
        assert_eq!(a.adb, None);
        assert_eq!(a.timeout, 900.0);
    }

    #[test]
    fn flags_parse_in_any_position() {
        let a = parse_args(&argv(&[
            "watch-boot",
            "--timeout",
            "30",
            "--addr",
            "127.0.0.1:5556",
            "--adb",
            "C:/tools/adb.exe",
            "--interval",
            "0.25",
        ]))
        .unwrap();
        assert_eq!(a.addr, "127.0.0.1:5556");
        assert_eq!(a.timeout, 30.0);
        assert_eq!(a.interval, 0.25);
        assert_eq!(a.adb.as_deref(), Some("C:/tools/adb.exe"));
    }

    #[test]
    fn validates_finite_positive_interval_and_timeout() {
        for bad in ["0", "-1", "NaN", "inf"] {
            let v = argv(&["watch-boot", "--interval", bad]);
            assert!(parse_args(&v).is_err(), "--interval {bad}");
            let v = argv(&["watch-boot", "--timeout", bad]);
            assert!(parse_args(&v).is_err(), "--timeout {bad}");
        }
        assert!(parse_args(&argv(&["watch-boot", "--interval", "0.5"])).is_ok());
    }

    #[test]
    fn missing_value_is_an_error() {
        assert!(parse_args(&argv(&["watch-boot", "--addr"])).is_err());
        assert!(parse_args(&argv(&["watch-boot", "--bogus"])).is_err());
    }

    #[test]
    fn percent_g_shapes() {
        assert_eq!(fmt_g(5.0), "5");
        assert_eq!(fmt_g(900.0), "900");
        assert_eq!(fmt_g(0.25), "0.25");
        assert_eq!(fmt_g(2.5), "2.5");
        // Python %g switches to exponent form outside [-4, 6).
        assert_eq!(fmt_g(1e-5), "1e-05");
        assert_eq!(fmt_g(0.0001), "0.0001");
        assert_eq!(fmt_g(1e20), "1e+20");
        assert_eq!(fmt_g(1234567.0), "1.23457e+06");
        assert_eq!(fmt_g(999999.0), "999999");
    }

    #[test]
    fn flag_equals_value_form() {
        let a = parse_args(&argv(&[
            "watch-boot",
            "--addr=127.0.0.1:5556",
            "--interval=0.5",
            "--timeout=30",
        ]))
        .unwrap();
        assert_eq!(a.addr, "127.0.0.1:5556");
        assert_eq!(a.interval, 0.5);
        assert_eq!(a.timeout, 30.0);
    }

    // -- poll state machine (fake adb, fake clock; never spawns adb) ----

    fn watch_args() -> Args {
        parse_args(&argv(&["watch-boot", "--timeout", "10", "--interval", "1"])).unwrap()
    }

    #[test]
    fn classify_poll_rejects_adb_errors_on_either_stream() {
        assert_eq!(
            classify_poll(Some(0), "1\n", ""),
            Poll::Answered("1".into())
        );
        assert_eq!(
            classify_poll(Some(0), "", ""),
            Poll::Answered(String::new())
        );
        assert_eq!(
            classify_poll(Some(0), "1", "adb: device still connecting"),
            Poll::Reconnect
        );
        assert_eq!(classify_poll(Some(0), "error: closed", ""), Poll::Reconnect);
        assert_eq!(classify_poll(Some(1), "1", ""), Poll::Reconnect);
        assert_eq!(classify_poll(None, "", "timed out"), Poll::Reconnect);
    }

    #[test]
    fn poll_loop_reconnects_then_boots() {
        let a = watch_args();
        let clock = std::cell::Cell::new(0.0f64);
        let mut calls: Vec<Vec<String>> = Vec::new();
        let mut polls = 0;
        let mut logs: Vec<String> = Vec::new();
        let outcome = poll_loop(
            &a,
            || clock.get(),
            |args, _| {
                calls.push(args.iter().map(|s| s.to_string()).collect());
                if args[0] == "connect" {
                    return Some((Some(0), "connected".into(), String::new()));
                }
                polls += 1;
                if polls == 1 {
                    Some((Some(1), String::new(), "error: device offline".into()))
                } else {
                    Some((Some(0), "1".into(), String::new()))
                }
            },
            |secs| clock.set(clock.get() + secs),
            |m| logs.push(m.to_string()),
        );
        assert_eq!(outcome, WatchOutcome::Booted);
        // A failed poll triggers one reconnect before the next poll.
        assert!(calls.iter().any(|c| c[0] == "connect"), "{calls:?}");
        assert!(logs.iter().any(|l| l.contains(
            "adbd answered shell command: getprop sys.boot_completed='1' (first answer)"
        )));
        assert_eq!(logs.last().unwrap(), "boot_completed=1");
    }

    #[test]
    fn poll_loop_rejects_stderr_error_even_with_rc_zero() {
        // Regression for the merged-stream bug: stdout says "1" but adb's
        // stderr reports an error, so the poll must NOT count as an answer.
        let a = watch_args();
        let clock = std::cell::Cell::new(0.0f64);
        let mut connects = 0;
        let mut polls = 0;
        let outcome = poll_loop(
            &a,
            || clock.get(),
            |args, _| {
                if args[0] == "connect" {
                    connects += 1;
                    return Some((Some(0), String::new(), String::new()));
                }
                polls += 1;
                if polls == 1 {
                    Some((Some(0), "1".into(), "adb: device still connecting".into()))
                } else {
                    Some((Some(0), "1".into(), String::new()))
                }
            },
            |secs| clock.set(clock.get() + secs),
            |_| {},
        );
        assert_eq!(outcome, WatchOutcome::Booted);
        assert_eq!(connects, 1);
    }

    #[test]
    fn poll_loop_times_out() {
        let a = parse_args(&argv(&[
            "watch-boot",
            "--timeout",
            "0.5",
            "--interval",
            "1",
        ]))
        .unwrap();
        let clock = std::cell::Cell::new(0.0f64);
        let mut logs: Vec<String> = Vec::new();
        let outcome = poll_loop(
            &a,
            || clock.get(),
            |_, _| Some((Some(1), String::new(), "no device".into())),
            |secs| clock.set(clock.get() + secs),
            |m| logs.push(m.to_string()),
        );
        assert_eq!(outcome, WatchOutcome::TimedOut);
        assert_eq!(
            logs.last().unwrap(),
            "timeout: no boot_completed=1 within 0.5s"
        );
    }

    #[test]
    fn flatten_collapses_whitespace() {
        assert_eq!(flatten("  a\tb\r\n c "), "a b c");
        assert_eq!(flatten(""), "");
    }

    #[test]
    fn which_finds_an_explicit_existing_path() {
        let exe = std::env::current_exe().unwrap();
        assert_eq!(which(&exe.to_string_lossy()), Some(exe));
        assert_eq!(which("definitely-not-a-real-binary-xyz"), None);
    }
}
