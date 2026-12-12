//! `census-cap` — in-guest port of `scripts/census-cap.sh`.
//!
//! Pre/post screencaps, a head-ordered `top -H` thread census, N
//! SurfaceFlinger `--latency` ring captures of the FGO BLAST layer, and
//! the guest-state footer (meminfo / vmstat paging / HWC prop). The
//! shell original wrapped every command in `adb shell`; running inside
//! the guest those become plain child processes.
//!
//! Deviations from the shell original: output defaults to the writable
//! in-guest [`crate::GUEST_OUT_DIR`] instead of the cwd (`adb shell`
//! starts in read-only `/`), and the absolute path is printed; ring
//! files are stamped in UTC (see [`crate::hms`]); with no FGO layer in
//! the SurfaceFlinger list the ring loop is skipped and the tool exits 1
//! (the script captured N error-text files and exited 0); and the final
//! sleep after the last ring is dropped.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;

use crate::{ensure_dir, hms, unix_secs, GUEST_OUT_DIR};

const USAGE: &str = "\
usage: zero-sail-guest-tools census-cap [prefix] [n]
       [--out-dir DIR] [--interval SECS] [--layer LAYER] [--no-screencap]

Captures the FGO BLAST layer's SurfaceFlinger --latency ring n times
(default 15, 6 s apart) into <out-dir>/<prefix>-<HHMMSS>.txt, with
pre/post screencaps and thread censuses. Runs inside the guest; the
default out-dir is /data/local/tmp/sf-loop (the cwd under adb shell is
read-only /).";

#[derive(Debug, PartialEq)]
struct Args {
    prefix: String,
    n: u32,
    out_dir: PathBuf,
    interval_secs: u64,
    layer: Option<String>,
    screencap: bool,
}

fn parse_args(args: &[String]) -> Result<Args, String> {
    use crate::pcattr::split_flag;
    let mut a = Args {
        prefix: "e5".to_string(),
        n: 15,
        out_dir: PathBuf::from(GUEST_OUT_DIR),
        interval_secs: 6,
        layer: None,
        screencap: true,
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
            "--out-dir" => a.out_dir = PathBuf::from(take(&mut i)?),
            "--interval" => {
                a.interval_secs = take(&mut i)?
                    .parse()
                    .map_err(|_| "--interval must be an integer".to_string())?
            }
            "--layer" => a.layer = Some(take(&mut i)?),
            "--no-screencap" => a.screencap = false,
            f if f.starts_with("--") => return Err(format!("unrecognized argument: {f}")),
            _ => match positional {
                0 => a.prefix = args[i].clone(),
                1 => {
                    a.n = args[i]
                        .parse()
                        .map_err(|_| "n must be an integer".to_string())?
                }
                _ => return Err(format!("unexpected extra argument: {}", args[i])),
            },
        }
        positional += usize::from(!flag.starts_with("--"));
        i += 1;
    }
    Ok(a)
}

/// The census tail the shell's `awk '/^Threads|^ *TID/{blank++} blank>=2'`
/// prints: everything from the second `Threads`/`TID` header match
/// onward, capped at `limit` lines. Kept exactly as the shell does it:
/// each `top -b` batch has both headers, so printing starts at the first
/// batch's `TID` column line.
fn census_tail(text: &str, limit: usize) -> Vec<String> {
    let mut headers = 0;
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim_start();
        if line.starts_with("Threads") || trimmed.starts_with("TID") {
            headers += 1;
        }
        if headers >= 2 {
            out.push(line.to_string());
            if out.len() == limit {
                break;
            }
        }
    }
    out
}

/// True when `parts` occur in `s` in order (the shell's
/// `grep -E 'SurfaceView.*fategrandorder.*BLAST'`).
fn contains_in_order(s: &str, parts: &[&str]) -> bool {
    let mut rest = s;
    for p in parts {
        match rest.find(p) {
            Some(i) => rest = &rest[i + p.len()..],
            None => return false,
        }
    }
    true
}

/// FGO layer from `dumpsys SurfaceFlinger --list`: the BLAST
/// SurfaceView first, else the first non-input-sink `fate` line.
fn pick_layer(list: &str) -> Option<String> {
    let lines: Vec<&str> = list
        .lines()
        .map(|l| l.trim_end_matches('\r'))
        .filter(|l| !l.is_empty())
        .collect();
    if let Some(l) = lines
        .iter()
        .find(|l| contains_in_order(l, &["SurfaceView", "fategrandorder", "BLAST"]))
    {
        return Some((*l).to_string());
    }
    lines
        .iter()
        .find(|l| {
            let low = l.to_ascii_lowercase();
            low.contains("fate") && !low.contains("inputsink")
        })
        .map(|l| (*l).to_string())
}

/// `<prefix>-*.txt` ring files (the shell's `rm -f target/sf-loop/${PFX}-*.txt`).
fn remove_old_rings(dir: &Path, prefix: &str) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with(&format!("{prefix}-")) && name.ends_with(".txt") {
            let _ = fs::remove_file(e.path());
        }
    }
}

fn run_capture(program: &str, args: &[&str]) -> std::io::Result<std::process::Output> {
    Command::new(program).args(args).output()
}

fn print_census(label: &str) {
    println!("=== census {label} (system-wide, busiest first) ===");
    // The shell sent top's stderr to /dev/null; `output()` captures it,
    // but null it explicitly so nothing can leak to the console.
    match Command::new("top")
        .args(["-H", "-b", "-n", "2", "-d", "3"])
        .stderr(Stdio::null())
        .output()
    {
        Ok(o) => {
            let text = String::from_utf8_lossy(&o.stdout);
            for line in census_tail(&text, 40) {
                println!("{line}");
            }
        }
        Err(e) => eprintln!("census {label}: top failed: {e}"),
    }
}

fn screencap(a: &Args, tag: &str) {
    if !a.screencap {
        return;
    }
    let path = a.out_dir.join(format!("{}-{tag}.png", a.prefix));
    match run_capture("screencap", &["-p"]) {
        Ok(o) if o.status.success() => match fs::write(&path, &o.stdout) {
            Ok(()) => println!("{tag}: {} bytes", o.stdout.len()),
            Err(e) => eprintln!("{tag}: cannot write {}: {e}", path.display()),
        },
        Ok(o) => eprintln!(
            "{tag}: screencap failed ({}): {}",
            o.status,
            String::from_utf8_lossy(&o.stderr).trim()
        ),
        Err(e) => eprintln!("{tag}: screencap failed: {e}"),
    }
}

/// `dumpsys SurfaceFlinger --latency <layer> > file 2>&1`.
fn capture_latency(layer: &str, file: &Path) {
    let result = fs::File::create(file).and_then(|f| {
        let err = f.try_clone()?;
        Command::new("dumpsys")
            .args(["SurfaceFlinger", "--latency", layer])
            .stdout(Stdio::from(f))
            .stderr(Stdio::from(err))
            .status()
    });
    match result {
        Ok(st) if st.success() => {}
        Ok(st) => eprintln!("ring {}: dumpsys exited {st}", file.display()),
        Err(e) => eprintln!("ring {}: {e}", file.display()),
    }
}

fn print_guest_state() {
    println!("GUEST-STATE");
    let meminfo = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let vmstat = fs::read_to_string("/proc/vmstat").unwrap_or_default();
    let hwc = Command::new("getprop")
        .arg("debug.sf.disable_hwc")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    print!("{}", guest_state_text(&meminfo, &vmstat, &hwc));
}

/// First three meminfo lines + paging counters + HWC prop, as the shell
/// footer prints them.
fn guest_state_text(meminfo: &str, vmstat: &str, hwc: &str) -> String {
    let mut out = String::new();
    for line in meminfo.lines().take(3) {
        out.push_str(line);
        out.push('\n');
    }
    for line in vmstat.lines() {
        if line.starts_with("pswpin") || line.starts_with("pswpout") {
            out.push_str(line);
            out.push('\n');
        }
    }
    out.push_str(hwc);
    out.push('\n');
    out
}

pub fn run(args: &[String]) -> ExitCode {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let mut a = match parse_args(args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("census-cap: {e}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    a.out_dir = match ensure_dir(&a.out_dir) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("census-cap: cannot create {}: {e}", a.out_dir.display());
            return ExitCode::FAILURE;
        }
    };
    println!("census-cap: out-dir={}", a.out_dir.display());
    let mut ok = true;

    println!("=== pre-screencap ===");
    screencap(&a, "pre");
    print_census("start");

    let layer = a.layer.clone().or_else(|| {
        run_capture("dumpsys", &["SurfaceFlinger", "--list"])
            .ok()
            .and_then(|o| pick_layer(&String::from_utf8_lossy(&o.stdout)))
    });
    let layer = layer.unwrap_or_default();
    println!("LAYER={layer}");
    // Unconditional, like the shell's `rm -f` before the loop: a failed
    // layer lookup must not leave stale rings behind.
    remove_old_rings(&a.out_dir, &a.prefix);
    if layer.is_empty() {
        eprintln!("census-cap: no FGO layer in dumpsys SurfaceFlinger --list (rings skipped)");
        ok = false;
    } else {
        for i in 1..=a.n {
            let file = a
                .out_dir
                .join(format!("{}-{}.txt", a.prefix, hms(unix_secs())));
            capture_latency(&layer, &file);
            if i < a.n {
                std::thread::sleep(Duration::from_secs(a.interval_secs));
            }
        }
    }

    print_census("end");
    println!("=== post-screencap ===");
    screencap(&a, "post");
    print_guest_state();
    println!("CENSUS-CAP-DONE");
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOP_TWO_BATCHES: &str = "\
Tasks: 100 total
Threads: 200 total, 1 running
  TID USER PR NI VIRT RES SHR S %CPU %MEM TIME+ COMMAND
  100 root 20 0 1G 1M 1M R 50.0 0.1 0:01.00 first
Threads: 201 total, 1 running
  TID USER PR NI VIRT RES SHR S %CPU %MEM TIME+ COMMAND
  200 root 20 0 2G 2M 2M R 99.0 0.2 0:02.00 second
  201 root 20 0 2G 2M 2M S 1.0 0.2 0:00.10 third
";

    #[test]
    fn census_tail_matches_awk_header_count_and_caps() {
        // Second header match is the first batch's TID column line, so
        // the first batch's rows are included (faithful to the awk).
        let tail = census_tail(TOP_TWO_BATCHES, 40);
        assert_eq!(tail[0], "  TID USER PR NI VIRT RES SHR S %CPU %MEM TIME+ COMMAND");
        assert!(tail.iter().any(|l| l.contains("first")));
        assert!(tail.iter().any(|l| l.contains("second")));
        assert_eq!(census_tail(TOP_TWO_BATCHES, 2).len(), 2);
        assert!(census_tail("no headers here", 40).is_empty());
    }

    #[test]
    fn layer_prefers_blast_surfaceview_then_fate_fallback() {
        let list = "\
SurfaceView[com.aniplex.fategrandorder/com.aniplex.fategrandorder.FateGrandOrderActivity]#1
SurfaceView[com.aniplex.fategrandorder/com.aniplex.fategrandorder.FateGrandOrderActivity](BLAST)#2
InputSink[FateGrandOrder]/1
OtherSurface/0
";
        assert_eq!(
            pick_layer(list).unwrap(),
            "SurfaceView[com.aniplex.fategrandorder/com.aniplex.fategrandorder.FateGrandOrderActivity](BLAST)#2"
        );
        // No BLAST: first fate line that is not an input sink.
        let fallback = "InputSink[FateGrandOrder]/1\nFateGrandOrder/0\n";
        assert_eq!(pick_layer(fallback).unwrap(), "FateGrandOrder/0");
        // CRLF output from adb-era captures is trimmed.
        assert_eq!(pick_layer("Fate/0\r\n").unwrap(), "Fate/0");
        assert_eq!(pick_layer("InputSink[FateGrandOrder]/1\n"), None);
        assert_eq!(pick_layer(""), None);
    }

    #[test]
    fn contains_in_order_is_ordered() {
        assert!(contains_in_order("a-b-c", &["a", "b", "c"]));
        assert!(!contains_in_order("c-b-a", &["a", "b", "c"]));
        assert!(contains_in_order("x", &[]));
    }

    #[test]
    fn args_defaults_and_flags() {
        let argv: Vec<String> = ["census-cap"].iter().map(|s| s.to_string()).collect();
        let a = parse_args(&argv).unwrap();
        assert_eq!(a.prefix, "e5");
        assert_eq!(a.n, 15);
        assert_eq!(a.out_dir, PathBuf::from(GUEST_OUT_DIR));
        assert_eq!(a.interval_secs, 6);
        assert!(a.layer.is_none());
        assert!(a.screencap);

        let argv: Vec<String> = [
            "census-cap",
            "e7",
            "3",
            "--out-dir",
            "rings",
            "--interval=2",
            "--layer",
            "L",
            "--no-screencap",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let a = parse_args(&argv).unwrap();
        assert_eq!(
            a,
            Args {
                prefix: "e7".into(),
                n: 3,
                out_dir: PathBuf::from("rings"),
                interval_secs: 2,
                layer: Some("L".into()),
                screencap: false,
            }
        );
        let bad: Vec<String> = ["census-cap", "e5", "x"].iter().map(|s| s.to_string()).collect();
        assert!(parse_args(&bad).is_err());
        let extra: Vec<String> = ["census-cap", "e5", "1", "boom"].iter().map(|s| s.to_string()).collect();
        assert!(parse_args(&extra).is_err());
    }

    #[test]
    fn guest_state_text_formats_footer() {
        let meminfo = "MemTotal: 1 kB\nMemFree: 2 kB\nMemAvailable: 3 kB\nBuffers: 4 kB\n";
        let vmstat = "nr_free_pages 1\npswpin 7\npswpout 9\n";
        assert_eq!(
            guest_state_text(meminfo, vmstat, "0"),
            "MemTotal: 1 kB\nMemFree: 2 kB\nMemAvailable: 3 kB\npswpin 7\npswpout 9\n0\n"
        );
    }

    #[test]
    fn remove_old_rings_only_matches_prefix_txt() {
        let dir = std::env::temp_dir().join(format!("zs-census-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        for f in ["e5-101010.txt", "e5-202020.txt", "e5-pre.png", "e5d-1.txt", "other.txt"] {
            fs::write(dir.join(f), "x").unwrap();
        }
        remove_old_rings(&dir, "e5");
        let mut left: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, vec!["e5-pre.png", "e5d-1.txt", "other.txt"]);
        fs::remove_dir_all(&dir).unwrap();
    }
}
