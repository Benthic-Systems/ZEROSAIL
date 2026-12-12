//! Host-side analysis tools, ported from `scripts/*.py` so the whole
//! host workflow is one Rust binary (the user directive: "everything
//! needs to be in Rust").
//!
//! | Subcommand | Python original | What it does |
//! |---|---|---|
//! | `measure-fps` | `scripts/measure-fps.py` | QMP screendump burst, SHA-256 frame hashes, sampled-FPS summary |
//! | `watch-boot` | `scripts/watch-boot.py` | poll adb `getprop sys.boot_completed` until boot or timeout |
//! | `parse-anim` | `scripts/parse-anim.py` | SurfaceFlinger `--latency` ring captures → frame-interval/FPS stats |
//! | `attribute-pcdump` | `scripts/attribute-pcdump.py` | pcdump RIP attribution to DSOs + hot-region histograms |
//!
//! The guest-side shell helpers (`scripts/census-cap.sh`,
//! `scripts/dso-attr.sh`) stay shell: they run inside Android, where no
//! Rust toolchain exists.
//!
//! The `.py` originals stay in the tree until the ports are verified
//! against recorded captures (parity checked on the sample data in the
//! main repo's `target/`).

pub mod attribute_pcdump;
pub mod measure_fps;
pub mod parse_anim;
pub mod watch_boot;

use std::time::{SystemTime, UNIX_EPOCH};

/// A local wall-clock timestamp with the fields the Python tools
/// format (`datetime.now()` / `.astimezone().isoformat()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WallClock {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    /// Minutes east of UTC (e.g. -480 for US Pacific). Always 0 on
    /// non-Windows hosts, where local-time lookup is not implemented
    /// (the project is Windows-first).
    pub utc_offset_minutes: i32,
}

impl WallClock {
    /// `%Y-%m-%d %H:%M:%S` (the measure-fps summary's `started` line).
    pub fn format_naive(&self) -> String {
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }

    /// `%Y%m%dT%H%M%S` (measure-fps frame-file stems).
    pub fn format_compact(&self) -> String {
        format!(
            "{:04}{:02}{:02}T{:02}{:02}{:02}",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }

    /// `datetime.now().astimezone().isoformat(timespec="seconds")`
    /// (watch-boot log prefixes), e.g. `2026-12-12T14:03:05-08:00`.
    pub fn format_iso_offset(&self) -> String {
        let sign = if self.utc_offset_minutes < 0 { '-' } else { '+' };
        let abs = self.utc_offset_minutes.abs();
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{}{:02}:{:02}",
            self.year,
            self.month,
            self.day,
            self.hour,
            self.minute,
            self.second,
            sign,
            abs / 60,
            abs % 60
        )
    }
}

/// Local wall clock now. On Windows this is `GetLocalTime` plus an
/// offset derived from `GetLocalTime - GetSystemTime` (which handles
/// DST without a timezone database); elsewhere UTC with offset 0.
pub fn local_now() -> WallClock {
    #[cfg(windows)]
    {
        let (local, utc) = win_time::now_pair();
        let offset = ((local.seconds_since_epoch() - utc.seconds_since_epoch()) as f64 / 60.0)
            .round() as i32;
        let (year, month, day) = civil_from_days(local.days);
        let secs = local.secs_of_day;
        return WallClock {
            year,
            month,
            day,
            hour: (secs / 3600) as u32,
            minute: ((secs % 3600) / 60) as u32,
            second: (secs % 60) as u32,
            utc_offset_minutes: offset,
        };
    }
    #[cfg(not(windows))]
    {
        utc_now()
    }
}

/// UTC now, computed from the UNIX epoch (no timezone database needed).
/// Unused on Windows (where `local_now` uses the OS), kept for the
/// non-Windows fallback and tests.
#[cfg_attr(windows, allow(dead_code))]
pub fn utc_now() -> WallClock {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400) as u64;
    let (year, month, day) = civil_from_days(days);
    WallClock {
        year,
        month,
        day,
        hour: (sod / 3600) as u32,
        minute: ((sod % 3600) / 60) as u32,
        second: (sod % 60) as u32,
        utc_offset_minutes: 0,
    }
}

/// Days since 1970-01-01 → (year, month, day). Howard Hinnant's
/// `civil_from_days` algorithm (proleptic Gregorian, exact).
pub fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    ((if m <= 2 { y + 1 } else { y }) as i32, m, d)
}

/// Inverse of `civil_from_days` (for the Windows local/UTC offset).
pub fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = y as i64;
    let m = m as i64;
    let d = d as i64;
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Split an argparse-style `--flag=value` argument into
/// `("--flag", Some("value"))`; anything else (including a bare
/// `--flag`) is returned unchanged with `None`. Positional arguments
/// containing `=` are left alone (only `--` flags split).
pub fn split_flag(arg: &str) -> (&str, Option<&str>) {
    match arg.split_once('=') {
        Some((flag, value)) if flag.starts_with("--") => (flag, Some(value)),
        _ => (arg, None),
    }
}

/// Lowercase hex of a byte slice (measure-fps hashes print lowercase,
/// unlike the uppercase checkpoint records).
pub fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Python `repr(str)` for the simple ASCII values the tools log
/// (`'1'`, `''`): single quotes with backslash escaping.
pub fn py_str_repr(s: &str) -> String {
    let mut out = String::from("'");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// Python `repr(float)` shape for CSV cells: shortest round-trip
/// digits, but integral values keep a `.0` (`50.0`, not `50`).
pub fn py_float_repr(x: f64) -> String {
    if x.is_finite() && x == x.trunc() {
        format!("{x:.1}")
    } else {
        format!("{x}")
    }
}

#[cfg(windows)]
mod win_time {
    //! Minimal kernel32 time FFI: the repo keeps dependencies minimal
    //! (serde/serde_json/sysinfo), so local time comes from the OS.

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct SystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }

    unsafe extern "system" {
        fn GetLocalTime(lp_system_time: *mut SystemTime);
        fn GetSystemTime(lp_system_time: *mut SystemTime);
    }

    pub(super) struct Parts {
        pub days: i64,
        pub secs_of_day: u64,
    }

    impl Parts {
        pub fn seconds_since_epoch(&self) -> i64 {
            self.days * 86_400 + self.secs_of_day as i64
        }
    }

    fn parts(st: &SystemTime) -> Parts {
        Parts {
            days: super::days_from_civil(st.year as i32, st.month as u32, st.day as u32),
            secs_of_day: st.hour as u64 * 3600 + st.minute as u64 * 60 + st.second as u64,
        }
    }

    pub(super) fn now_pair() -> (Parts, Parts) {
        let mut local = SystemTime::default();
        let mut utc = SystemTime::default();
        // Sequential calls may straddle a second boundary; the offset
        // is rounded to whole minutes by the caller, so it is exact.
        unsafe {
            GetLocalTime(&mut local);
            GetSystemTime(&mut utc);
        }
        (parts(&local), parts(&utc))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_days_round_trip() {
        for (y, m, d) in [(1970, 1, 1), (2000, 2, 29), (2026, 12, 12), (1969, 12, 31)] {
            let days = days_from_civil(y, m, d);
            assert_eq!(civil_from_days(days), (y, m, d));
        }
        assert_eq!(days_from_civil(1970, 1, 1), 0);
    }

    #[test]
    fn wall_clock_formats() {
        let w = WallClock {
            year: 2026,
            month: 12,
            day: 12,
            hour: 14,
            minute: 3,
            second: 5,
            utc_offset_minutes: -480,
        };
        assert_eq!(w.format_naive(), "2026-12-12 14:03:05");
        assert_eq!(w.format_compact(), "20261212T140305");
        assert_eq!(w.format_iso_offset(), "2026-12-12T14:03:05-08:00");
        let east = WallClock {
            utc_offset_minutes: 330,
            ..w
        };
        assert_eq!(east.format_iso_offset(), "2026-12-12T14:03:05+05:30");
    }

    #[test]
    fn py_repr_and_float_shapes() {
        assert_eq!(py_str_repr("1"), "'1'");
        assert_eq!(py_str_repr(""), "''");
        assert_eq!(py_str_repr("a'b"), "'a\\'b'");
        assert_eq!(py_float_repr(50.0), "50.0");
        assert_eq!(py_float_repr(33.33), "33.33");
    }

    #[test]
    fn hex_lower_matches_sha256_style() {
        assert_eq!(hex_lower(&[0x00, 0xab, 0xff]), "00abff");
    }

    #[test]
    fn split_flag_only_splits_long_flags() {
        assert_eq!(split_flag("--port=4444"), ("--port", Some("4444")));
        assert_eq!(split_flag("--port"), ("--port", None));
        assert_eq!(split_flag("a=b.txt"), ("a=b.txt", None));
        assert_eq!(split_flag("-x=1"), ("-x=1", None));
        assert_eq!(split_flag("--out="), ("--out", Some("")));
    }
}
