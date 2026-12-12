//! zero-sail-guest-tools: in-guest (Android x86_64) Rust ports of the
//! last shell helpers, `scripts/census-cap.sh` and `scripts/dso-attr.sh`.
//!
//! Runs *inside* the guest: no adb, no host toolchain, no `cargo run`.
//! Cross-build as a static musl binary (from this directory):
//!
//! ```text
//! rustup target add x86_64-unknown-linux-musl
//! cargo build --release --target x86_64-unknown-linux-musl
//! adb push target/x86_64-unknown-linux-musl/release/zero-sail-guest-tools /data/local/tmp/
//! adb shell /data/local/tmp/zero-sail-guest-tools census-cap e5 15
//! adb shell /data/local/tmp/zero-sail-guest-tools dso-attr
//! ```
//!
//! `pcattr` is the very same file the host `attribute-pcdump` uses
//! (`src/host_tools/pcattr.rs`), included by path, so `dso-attr`
//! attributes samples with identical code instead of shelling out.

#[path = "../../../src/host_tools/pcattr.rs"]
mod pcattr;

mod census_cap;
mod dso_attr;

use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

const USAGE: &str = "\
zero-sail-guest-tools — in-guest Android helpers (static musl build)

USAGE:
  zero-sail-guest-tools census-cap [prefix] [n] [--out-dir DIR]
                              [--interval SECS] [--layer LAYER] [--no-screencap]
                              Capture SurfaceFlinger latency rings, pre/post
                              screencaps and a head-ordered thread census
  zero-sail-guest-tools dso-attr [pid] [samples] [delay_ms]
                              [--pcdump PATH] [--out FILE] [--no-attribute]
                              Sample RIPs with pcdump and attribute them to DSOs
  zero-sail-guest-tools help  This text

Defaults: census-cap prefix=e5 n=15 interval=6s out-dir=target/sf-loop;
dso-attr pid from `pidof com.aniplex.fategrandorder`, 400 samples,
25 ms delay, pcdump=/data/local/tmp/stc/pcdump.";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("census-cap") => census_cap::run(&args),
        Some("dso-attr") => dso_attr::run(&args),
        Some("help" | "-h" | "--help") | None => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("zero-sail-guest-tools: unknown subcommand {other:?}\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

/// Seconds since the UNIX epoch (file-name stamps use UTC, so no
/// timezone database is needed in the guest).
pub(crate) fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// `%H%M%S` in UTC (the shell originals used `date +%H%M%S`, local
/// time; the stamp only orders captures, and UTC avoids needing a
/// timezone database in a static musl binary).
pub(crate) fn hms(secs: u64) -> String {
    let s = secs % 86_400;
    format!("{:02}{:02}{:02}", s / 3600, (s % 3600) / 60, s % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hms_is_utc_hhmmss() {
        assert_eq!(hms(0), "000000");
        assert_eq!(hms(3661), "010101");
        assert_eq!(hms(23 * 3600 + 59 * 60 + 59), "235959");
        assert_eq!(hms(86_400 + 5), "000005");
    }
}
