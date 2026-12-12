//! `zero-sail watch-boot` — port of `scripts/watch-boot.py`.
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
        let next = args.get(i + 1);
        let take = |i: &mut usize| -> Result<String, String> {
            let v = next
                .cloned()
                .ok_or_else(|| format!("{} needs a value", args[*i]))?;
            *i += 1;
            Ok(v)
        };
        match args[i].as_str() {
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
/// searches PATH (plus `.exe` on Windows).
fn which(name: &str) -> Option<PathBuf> {
    let p = Path::new(name);
    if p.is_absolute() || p.components().count() > 1 {
        return p.is_file().then(|| p.to_path_buf());
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let cand = dir.join(name);
        if cand.is_file() {
            return Some(cand);
        }
        if cfg!(windows) {
            let exe = dir.join(format!("{name}.exe"));
            if exe.is_file() {
                return Some(exe);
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

/// One adb command: `(exit code, flattened output)`. A timeout or
/// spawn error yields `None` rather than raising, so polling continues.
fn run_adb(adb: &Path, args: &[&str], timeout: Duration) -> Option<(Option<i32>, String)> {
    let mut cmd = std::process::Command::new(adb);
    cmd.args(args);
    supervisor::run_with_timeout(&mut cmd, timeout)
        .map(|(status, text)| (status.code(), flatten(&text)))
}

fn rc_text(rc: Option<i32>) -> String {
    rc.map_or_else(|| "None".to_string(), |c| c.to_string())
}

pub fn run(args: &[String]) -> ExitCode {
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
        eprintln!(
            "error: adb not found (put platform-tools on PATH or pass --adb PATH)"
        );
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
    let (rc, text) = match init {
        Some((rc, text)) => (rc, text),
        None => (None, "timed out".to_string()),
    };
    log(
        start,
        format!("adb connect {} at start: rc={} {}", a.addr, rc_text(rc), text).trim_end(),
    );

    let mut adbd_seen = false;
    loop {
        if start.elapsed().as_secs_f64() >= a.timeout {
            log(
                start,
                &format!("timeout: no boot_completed=1 within {}s", fmt_g(a.timeout)),
            );
            return ExitCode::from(2);
        }

        let poll = run_adb(
            &adb,
            &[
                "-s",
                &a.addr,
                "shell",
                "getprop",
                "sys.boot_completed",
            ],
            Duration::from_secs(5),
        );
        let (rc, text) = match poll {
            Some((rc, text)) => (rc, text),
            None => (None, "timed out".to_string()),
        };
        // adb prints its own errors ("error: device ... not found") with
        // a non-zero exit on most builds; guard the rc=0 case too so an
        // error string is never read as a shell answer.
        let answered = rc == Some(0)
            && !text.starts_with("error:")
            && !text.starts_with("adb:");
        if answered {
            let value = text.split_whitespace().next().unwrap_or("");
            if !adbd_seen {
                adbd_seen = true;
                log(
                    start,
                    &format!(
                        "adbd answered shell command: getprop sys.boot_completed={} (first answer)",
                        crate::host_tools::py_str_repr(value)
                    ),
                );
            }
            if value == "1" {
                log(start, "boot_completed=1");
                return ExitCode::SUCCESS;
            }
        } else {
            // Reconnect before the next poll so a failed pre-boot
            // connect does not strand the watcher; ignore failure.
            let _ = run_adb(&adb, &["connect", &a.addr], Duration::from_secs(5));
        }

        let remaining = a.timeout - start.elapsed().as_secs_f64();
        if remaining > 0.0 {
            std::thread::sleep(Duration::from_secs_f64(a.interval.min(remaining)));
        }
    }
}

/// Python `%g`: shortest of fixed/exponent form, trailing zeros gone
/// (`5` not `5.0`, `0.25` not `0.250000`).
fn fmt_g(x: f64) -> String {
    if x == x.trunc() && x.abs() < 1e16 {
        format!("{}", x as i64)
    } else {
        let s = format!("{x}");
        s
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
