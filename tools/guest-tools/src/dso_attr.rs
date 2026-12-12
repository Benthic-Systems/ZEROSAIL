//! `dso-attr` — in-guest port of `scripts/dso-attr.sh`.
//!
//! Runs the SEIZE sampler (`/data/local/tmp/stc/pcdump`) against the FGO
//! pid, saves its output, then attributes the RIP samples to DSOs with
//! [`crate::pcattr`] — the same code as the host
//! `zero-sail attribute-pcdump` — instead of shelling out to
//! `cargo run` on the device.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use crate::{ensure_file_path, hms, unix_secs, GUEST_OUT_DIR};

const DEFAULT_PCDUMP: &str = "/data/local/tmp/stc/pcdump";
const FGO_PACKAGE: &str = "com.aniplex.fategrandorder";

const USAGE: &str = "\
usage: zero-sail-guest-tools dso-attr [pid] [samples] [delay_ms]
       [--pcdump PATH] [--out FILE] [--input FILE] [--no-attribute]

Samples RIPs of the FGO process with pcdump (default /data/local/tmp/stc/pcdump,
400 samples, 25 ms apart), writes the capture to
/data/local/tmp/sf-loop/dso-<pid>-<HHMMSS>.txt (--out to change; the cwd
under adb shell is read-only /), and attributes it to DSOs. --input
attributes an existing capture instead of sampling. Runs inside the guest
(needs adb root).";

#[derive(Debug, PartialEq)]
struct Args {
    pid: Option<i32>,
    samples: u32,
    delay_ms: u64,
    pcdump: PathBuf,
    out: Option<PathBuf>,
    input: Option<PathBuf>,
    attribute: bool,
}

fn parse_args(args: &[String]) -> Result<Args, String> {
    use crate::pcattr::split_flag;
    let mut a = Args {
        pid: None,
        samples: 400,
        delay_ms: 25,
        pcdump: PathBuf::from(DEFAULT_PCDUMP),
        out: None,
        input: None,
        attribute: true,
    };
    let mut positional = 0;
    let mut i = 1;
    while i < args.len() {
        let (flag, inline) = split_flag(&args[i]);
        let take = |i: &mut usize| -> Result<String, String> {
            if let Some(v) = inline {
                return Ok(v.to_string());
            }
            let v = args
                .get(*i + 1)
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value"))?;
            *i += 1;
            Ok(v)
        };
        match flag {
            "--pcdump" => a.pcdump = PathBuf::from(take(&mut i)?),
            "--out" => a.out = Some(PathBuf::from(take(&mut i)?)),
            "--input" => a.input = Some(PathBuf::from(take(&mut i)?)),
            "--no-attribute" => a.attribute = false,
            f if f.starts_with("--") => return Err(format!("unrecognized argument: {f}")),
            _ => match positional {
                0 => {
                    a.pid = Some(
                        args[i]
                            .parse()
                            .map_err(|_| "pid must be an integer".to_string())?,
                    )
                }
                1 => {
                    a.samples = args[i]
                        .parse()
                        .map_err(|_| "samples must be an integer".to_string())?
                }
                2 => {
                    a.delay_ms = args[i]
                        .parse()
                        .map_err(|_| "delay_ms must be an integer".to_string())?
                }
                _ => return Err(format!("unexpected extra argument: {}", args[i])),
            },
        }
        positional += usize::from(!flag.starts_with("--"));
        i += 1;
    }
    Ok(a)
}

/// FGO pid via `pidof` (first pid when several processes match).
fn fgo_pid() -> Option<i32> {
    let o = Command::new("pidof").arg(FGO_PACKAGE).output().ok()?;
    String::from_utf8_lossy(&o.stdout)
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(p)
            .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

/// `^[0-9a-f]+-[0-9a-f]+ ` (the shell's map-line grep count).
fn is_map_line(line: &str) -> bool {
    let Some((range, _)) = line.split_once(' ') else {
        return false;
    };
    let Some((lo, hi)) = range.split_once('-') else {
        return false;
    };
    let hex = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    hex(lo) && hex(hi)
}

/// `(samples, map lines)` in a captured pcdump output, counted the way
/// the shell's `grep -c '^SAMPLE '` / `grep -cE '^[0-9a-f]+-[0-9a-f]+ '`
/// do it.
fn count_capture(text: &str) -> (usize, usize) {
    (
        text.lines().filter(|l| l.starts_with("SAMPLE ")).count(),
        text.lines().filter(|l| is_map_line(l)).count(),
    )
}

/// Default capture path under the writable in-guest output dir.
fn default_out_path(pid: i32, secs: u64) -> PathBuf {
    PathBuf::from(format!(
        "{GUEST_OUT_DIR}/dso-{pid}-{}.txt",
        hms(secs)
    ))
}

/// Run pcdump with stdout+stderr redirected to `out` (`> file 2>&1`)
/// and return its exit status for the caller to surface.
fn capture_pcdump(
    pcdump: &Path,
    pid: i32,
    samples: u32,
    delay: u64,
    out: &Path,
) -> std::io::Result<std::process::ExitStatus> {
    let f = fs::File::create(out)?;
    let err = f.try_clone()?;
    Command::new(pcdump)
        .args([pid.to_string(), samples.to_string(), delay.to_string()])
        .stdout(Stdio::from(f))
        .stderr(Stdio::from(err))
        .status()
}

pub fn run(args: &[String]) -> ExitCode {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let a = match parse_args(args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("dso-attr: {e}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let (out, pcdump_ok) = match &a.input {
        // Attribute an existing capture (no sampling).
        Some(p) => (p.clone(), true),
        None => {
            let pid = match a.pid.or_else(fgo_pid) {
                Some(p) => p,
                None => {
                    eprintln!("dso-attr: no FGO pid");
                    return ExitCode::FAILURE;
                }
            };
            if !is_executable(&a.pcdump) {
                eprintln!("dso-attr: {} missing on device", a.pcdump.display());
                return ExitCode::FAILURE;
            }
            let out = a.out.clone().unwrap_or_else(|| default_out_path(pid, unix_secs()));
            let out = match ensure_file_path(&out) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("dso-attr: cannot create {}: {e}", out.display());
                    return ExitCode::FAILURE;
                }
            };
            println!(
                "dso-attr: pid={pid} samples={} delay={}ms -> {}",
                a.samples,
                a.delay_ms,
                out.display()
            );
            let status = match capture_pcdump(&a.pcdump, pid, a.samples, a.delay_ms, &out) {
                Ok(st) => st,
                Err(e) => {
                    eprintln!("dso-attr: pcdump failed: {e}");
                    return ExitCode::FAILURE;
                }
            };
            if !status.success() {
                eprintln!(
                    "dso-attr: pcdump exited {status} (capture kept at {})",
                    out.display()
                );
            }
            (out, status.success())
        }
    };
    let text = match fs::read_to_string(&out) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("dso-attr: cannot read {}: {e}", out.display());
            return ExitCode::FAILURE;
        }
    };
    let (samples, maps) = count_capture(&text);
    println!("dso-attr: captured {samples} samples, {maps} map lines");
    if a.attribute {
        let code = crate::pcattr::run(&["attribute-pcdump".to_string(), out.display().to_string()]);
        return if pcdump_ok { code } else { ExitCode::FAILURE };
    }
    if pcdump_ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_line_matches_shell_regex() {
        assert!(is_map_line("7f0000000000-7f0000100000 r-xp 00000000 00:00 0 /x.so"));
        assert!(is_map_line("1000-2000 rw-p 0 0 0"));
        assert!(!is_map_line("SAMPLE 0 COMM UnityMain TID 100 STATE=R"));
        assert!(!is_map_line("7F00-8000 r-xp 0 0 0")); // uppercase hex
        assert!(!is_map_line("1000 rw-p"));
        assert!(!is_map_line(""));
    }

    #[test]
    fn default_out_path_is_under_guest_out_dir() {
        assert_eq!(
            default_out_path(1234, 3661),
            PathBuf::from("/data/local/tmp/sf-loop/dso-1234-010101.txt")
        );
    }

    #[test]
    fn count_capture_counts_samples_and_map_lines() {
        let text = "\
PCDUMP-BEGIN pid=1 samples=2 delay_ms=10
00400000-00420000 r-xp 00000000 fd:00 123 /system/lib64/libtest.so
7f0000000000-7f0000100000 r-xp 00000000 00:00 0 [anon:jit]
SAMPLE 0 COMM UnityMain TID 100 STATE=R
SAMPLE 1 COMM Other TID 101 STATE=S
PCDUMP-END
";
        assert_eq!(count_capture(text), (2, 2));
        assert_eq!(count_capture(""), (0, 0));
    }

    #[test]
    fn args_defaults_and_positionals() {
        let argv: Vec<String> = ["dso-attr"].iter().map(|s| s.to_string()).collect();
        let a = parse_args(&argv).unwrap();
        assert_eq!(a.pid, None);
        assert_eq!(a.samples, 400);
        assert_eq!(a.delay_ms, 25);
        assert_eq!(a.pcdump, PathBuf::from(DEFAULT_PCDUMP));
        assert!(a.attribute);

        let argv: Vec<String> = [
            "dso-attr",
            "123",
            "10",
            "5",
            "--pcdump",
            "/tmp/pc",
            "--out=o.txt",
            "--no-attribute",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let a = parse_args(&argv).unwrap();
        assert_eq!(
            a,
            Args {
                pid: Some(123),
                samples: 10,
                delay_ms: 5,
                pcdump: PathBuf::from("/tmp/pc"),
                out: Some(PathBuf::from("o.txt")),
                input: None,
                attribute: false,
            }
        );
        let argv: Vec<String> = ["dso-attr", "--input", "capture.txt"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let a = parse_args(&argv).unwrap();
        assert_eq!(a.input, Some(PathBuf::from("capture.txt")));
        assert_eq!(a.pid, None);
        let bad: Vec<String> = ["dso-attr", "notapid"].iter().map(|s| s.to_string()).collect();
        assert!(parse_args(&bad).is_err());
    }
}
