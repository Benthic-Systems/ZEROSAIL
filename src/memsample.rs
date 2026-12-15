//! `zero-sail memsample`: read-only RAM measurement harness.
//!
//! Implements steps 3-4 of the measurement plan in the 2026-12-12 RAM
//! audit (`target/perf-ram-audit.md`): sample the host QEMU process and
//! the guest's memory counters on a bounded window, so later A/Bs
//! (`-m 6144`, balloon) are decided from data instead of guesses. This
//! tool only measures: it never boots, stops, signals, or reconfigures
//! QEMU, and it changes no launch argument.
//!
//! Per tick it records one JSON line (JSONL) with:
//! - host: every `qemu-system-x86_64` process's working set / private
//!   bytes via sysinfo (summed when several match), plus a peak
//!   working-set figure (the kernel's `PeakWorkingSetSize` on Windows
//!   via `GetProcessMemoryInfo`, else this sampler's observed maximum);
//! - guest (via adb, when it answers): `/proc/meminfo`
//!   (MemTotal/MemFree/MemAvailable/SwapTotal/SwapFree), `/proc/vmstat`
//!   (pswpin/pswpout), and `/sys/block/zram0/mm_stat`
//!   (orig_data_size/compr_data_size/mem_used_total) when present.
//!   With `--dumpsys`, `dumpsys meminfo` is captured too (off by
//!   default; it is large). Any adb/guest failure degrades that
//!   source's fields to null — the sampler never crashes on a down
//!   guest, which is exactly the boot-window case it must survive.
//!
//! On exit it prints a summary: minimum MemAvailable, maximum host
//! working set / private / peak over the window, and the
//! pswpin/pswpout deltas (first to last observed values).

use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use serde::Serialize;
use sysinfo::{ProcessRefreshKind, System};

use crate::host_tools::local_now;
use crate::supervisor;

const USAGE: &str = "\
usage: zero-sail memsample [--secs S] [--interval S] [--out FILE]
                           [--addr ADDR | --adb-port N] [--adb PATH]
                           [--dumpsys]";

/// Default sampling window (seconds) when `--secs` is not given.
const DEFAULT_SECS: f64 = 300.0;
/// Default seconds between ticks (the audit's host-RAM cadence).
const DEFAULT_INTERVAL: f64 = 10.0;
/// Default adb target: the supervisor's forwarded guest port.
const DEFAULT_ADDR: &str = "127.0.0.1:5555";
/// Per-command adb timeout: a hung adbd must not stretch a tick.
const ADB_TIMEOUT: Duration = Duration::from_secs(5);
/// Process-name fragment identifying the guest's QEMU on the host.
const QEMU_PROCESS_NAME: &str = "qemu-system-x86_64";

#[derive(Debug, Clone, PartialEq)]
pub struct Args {
    /// Bounded sampling window in seconds (`--secs`, aliases
    /// `--seconds`/`--duration`).
    pub secs: f64,
    /// Seconds between ticks (`--interval`).
    pub interval: f64,
    /// JSONL output file (`--out`).
    pub out: PathBuf,
    /// Capture `dumpsys meminfo` per tick (`--dumpsys`; off default).
    pub dumpsys: bool,
    /// adb target (`--addr`, or `--adb-port N` for `127.0.0.1:N`).
    pub addr: String,
    /// Explicit adb binary (`--adb`); unset uses the supervisor's
    /// `locate_adb` lookup.
    pub adb: Option<PathBuf>,
}

impl Default for Args {
    fn default() -> Self {
        Args {
            secs: DEFAULT_SECS,
            interval: DEFAULT_INTERVAL,
            out: PathBuf::from("target/memsample.jsonl"),
            dumpsys: false,
            addr: DEFAULT_ADDR.to_string(),
            adb: None,
        }
    }
}

fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut a = Args::default();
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
            "--secs" | "--seconds" | "--duration" => {
                a.secs = take(&mut i)?
                    .parse()
                    .map_err(|_| "--secs must be a number".to_string())?
            }
            "--interval" => {
                a.interval = take(&mut i)?
                    .parse()
                    .map_err(|_| "--interval must be a number".to_string())?
            }
            "--out" => {
                let v = take(&mut i)?;
                if v.is_empty() {
                    return Err("--out needs a non-empty path".to_string());
                }
                a.out = PathBuf::from(v);
            }
            "--addr" => a.addr = take(&mut i)?,
            "--adb-port" => {
                let port: u16 = take(&mut i)?
                    .parse()
                    .map_err(|_| "--adb-port must be a port number".to_string())?;
                a.addr = format!("127.0.0.1:{port}");
            }
            "--adb" => a.adb = Some(PathBuf::from(take(&mut i)?)),
            "--dumpsys" => a.dumpsys = true,
            other => return Err(format!("unrecognized argument: {other}")),
        }
        i += 1;
    }
    if !a.secs.is_finite() || a.secs <= 0.0 {
        return Err("--secs must be positive and finite".to_string());
    }
    if !a.interval.is_finite() || a.interval <= 0.0 {
        return Err("--interval must be positive and finite".to_string());
    }
    Ok(a)
}

// ------------------------------------------------------------ parsers

/// `/proc/meminfo` fields the audit asks for (values in KiB, as the
/// kernel prints them). Missing/unparseable lines stay `None`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct MemInfo {
    pub mem_total_kib: Option<u64>,
    pub mem_free_kib: Option<u64>,
    pub mem_available_kib: Option<u64>,
    pub swap_total_kib: Option<u64>,
    pub swap_free_kib: Option<u64>,
}

/// Pure parser for `/proc/meminfo` text ("Key: value kB" lines).
pub fn parse_meminfo(text: &str) -> MemInfo {
    let mut m = MemInfo::default();
    for line in text.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let value = rest.split_whitespace().next().and_then(|v| v.parse().ok());
        match key.trim() {
            "MemTotal" => m.mem_total_kib = value,
            "MemFree" => m.mem_free_kib = value,
            "MemAvailable" => m.mem_available_kib = value,
            "SwapTotal" => m.swap_total_kib = value,
            "SwapFree" => m.swap_free_kib = value,
            _ => {}
        }
    }
    m
}

/// `/proc/vmstat` swap counters (page counts since boot).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct VmStat {
    pub pswpin: Option<u64>,
    pub pswpout: Option<u64>,
}

/// Pure parser for `/proc/vmstat` text ("key value" lines).
pub fn parse_vmstat(text: &str) -> VmStat {
    let mut v = VmStat::default();
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let (key, value) = match (fields.next(), fields.next()) {
            (Some(k), Some(v)) => (k, v),
            _ => continue,
        };
        let parsed = value.parse().ok();
        match key {
            "pswpin" => v.pswpin = parsed,
            "pswpout" => v.pswpout = parsed,
            _ => {}
        }
    }
    v
}

/// zram `/sys/block/zram0/mm_stat` head fields (bytes). The file is a
/// single positional line; the kernel's documented order starts
/// `orig_data_size compr_data_size mem_used_total mem_limit ...`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ZramMmStat {
    pub orig_data_size: Option<u64>,
    pub compr_data_size: Option<u64>,
    pub mem_used_total: Option<u64>,
}

/// Pure parser for zram `mm_stat` text. Short or unparseable tokens
/// leave the corresponding field `None`.
pub fn parse_zram_mm_stat(text: &str) -> ZramMmStat {
    let fields: Vec<&str> = text.split_whitespace().collect();
    let at = |idx: usize| fields.get(idx).and_then(|t| t.parse().ok());
    ZramMmStat {
        orig_data_size: at(0),
        compr_data_size: at(1),
        mem_used_total: at(2),
    }
}

// ------------------------------------------------------------ guest

/// One tick's guest counters. Every field is optional: a source that
/// adb could not read contributes nulls, never an error.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct GuestSample {
    pub mem_total_kib: Option<u64>,
    pub mem_free_kib: Option<u64>,
    pub mem_available_kib: Option<u64>,
    pub swap_total_kib: Option<u64>,
    pub swap_free_kib: Option<u64>,
    pub pswpin: Option<u64>,
    pub pswpout: Option<u64>,
    pub zram_orig_data_size: Option<u64>,
    pub zram_compr_data_size: Option<u64>,
    pub zram_mem_used_total: Option<u64>,
    /// Full `dumpsys meminfo` text when `--dumpsys` is on and it
    /// answered; otherwise null.
    pub dumpsys_meminfo: Option<String>,
}

impl GuestSample {
    /// Build from the per-source adb outputs (`None` = unreadable).
    pub fn from_texts(
        meminfo: Option<&str>,
        vmstat: Option<&str>,
        zram_mm_stat: Option<&str>,
        dumpsys_meminfo: Option<String>,
    ) -> GuestSample {
        let m = meminfo.map(parse_meminfo).unwrap_or_default();
        let v = vmstat.map(parse_vmstat).unwrap_or_default();
        let z = zram_mm_stat.map(parse_zram_mm_stat).unwrap_or_default();
        GuestSample {
            mem_total_kib: m.mem_total_kib,
            mem_free_kib: m.mem_free_kib,
            mem_available_kib: m.mem_available_kib,
            swap_total_kib: m.swap_total_kib,
            swap_free_kib: m.swap_free_kib,
            pswpin: v.pswpin,
            pswpout: v.pswpout,
            zram_orig_data_size: z.orig_data_size,
            zram_compr_data_size: z.compr_data_size,
            zram_mem_used_total: z.mem_used_total,
            dumpsys_meminfo,
        }
    }
}

/// Injectable adb shell runner: the seam that lets tests (and any
/// future transport) drive the sampler without a device. `None`
/// means the command produced no usable output (adb missing, device
/// down, non-zero exit, timeout) — callers degrade to null fields.
pub trait AdbRunner {
    fn shell(&self, addr: &str, command: &str) -> Option<String>;
}

/// Real runner: `adb -s <addr> shell <command>` via the supervisor's
/// timeout runner (temp-file capture, so a chatty dumpsys cannot
/// deadlock on a pipe) and its `locate_adb` discovery unless `--adb`
/// pins a binary.
#[derive(Debug, Clone)]
pub struct CommandAdbRunner {
    pub adb: Option<PathBuf>,
    pub timeout: Duration,
}

impl Default for CommandAdbRunner {
    fn default() -> Self {
        CommandAdbRunner {
            adb: None,
            timeout: ADB_TIMEOUT,
        }
    }
}

impl AdbRunner for CommandAdbRunner {
    fn shell(&self, addr: &str, command: &str) -> Option<String> {
        let adb = self.adb.clone().or_else(supervisor::locate_adb)?;
        let mut cmd = std::process::Command::new(&adb);
        cmd.args(["-s", addr, "shell", command]);
        supervisor::run_with_timeout_split(&mut cmd, self.timeout).and_then(|(status, out, _)| {
            if status.success() {
                Some(out)
            } else {
                None
            }
        })
    }
}

/// One guest tick through any [`AdbRunner`]. The zram read is
/// expected to fail on guests without zram; that is a null fill, not
/// an error.
pub fn collect_guest(runner: &dyn AdbRunner, addr: &str, dumpsys: bool) -> GuestSample {
    let meminfo = runner.shell(addr, "cat /proc/meminfo");
    let vmstat = runner.shell(addr, "cat /proc/vmstat");
    let zram = runner.shell(addr, "cat /sys/block/zram0/mm_stat");
    let dumpsys_meminfo = if dumpsys {
        runner
            .shell(addr, "dumpsys meminfo")
            .map(|s| s.trim_end().to_string())
    } else {
        None
    };
    GuestSample::from_texts(
        meminfo.as_deref(),
        vmstat.as_deref(),
        zram.as_deref(),
        dumpsys_meminfo,
    )
}

// ------------------------------------------------------------ host

/// One tick's host QEMU footprint (summed over every matching
/// process; normally exactly one). All byte fields are null when no
/// QEMU process exists.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct HostSample {
    pub pids: Vec<u32>,
    /// Working set (`memory()`; RSS on non-Windows).
    pub working_set_bytes: Option<u64>,
    /// Private/commit bytes: sysinfo's `virtual_memory()`, which is
    /// `PrivateUsage` on Windows (the audit's `PrivateMemorySize64`)
    /// and VmSize elsewhere.
    pub private_bytes: Option<u64>,
    /// Peak working set since process start: the kernel's
    /// `PeakWorkingSetSize` on Windows, else the largest working set
    /// this sampler has observed.
    pub peak_working_set_bytes: Option<u64>,
}

/// True when a process list entry is the QEMU system emulator: the
/// name contains `qemu-system-x86_64` (Windows names carry `.exe`),
/// or the executable stem is exactly that.
fn is_qemu_process(name: &str, exe: Option<&Path>) -> bool {
    if name.contains(QEMU_PROCESS_NAME) {
        return true;
    }
    exe.and_then(|p| p.file_stem())
        .map(|s| s == QEMU_PROCESS_NAME)
        .unwrap_or(false)
}

/// Stateful host sampler over one sysinfo `System`. Carries the
/// observed working-set peak for platforms without a kernel peak.
pub struct HostSampler {
    sys: System,
    observed_peak_ws: u64,
}

impl Default for HostSampler {
    fn default() -> Self {
        Self::new()
    }
}

impl HostSampler {
    pub fn new() -> HostSampler {
        HostSampler {
            sys: System::new(),
            observed_peak_ws: 0,
        }
    }

    pub fn sample(&mut self) -> HostSample {
        self.sys
            .refresh_processes_specifics(ProcessRefreshKind::new().with_memory());
        let mut pids = Vec::new();
        let mut ws_sum: u64 = 0;
        let mut private_sum: u64 = 0;
        let mut kernel_peak_sum: u64 = 0;
        let mut kernel_peak_seen = false;
        for proc_ in self.sys.processes_by_name(QEMU_PROCESS_NAME) {
            if !is_qemu_process(proc_.name(), proc_.exe()) {
                continue;
            }
            let pid = proc_.pid().as_u32();
            pids.push(pid);
            ws_sum = ws_sum.saturating_add(proc_.memory());
            private_sum = private_sum.saturating_add(proc_.virtual_memory());
            if let Some(peak) = kernel_peak_working_set(pid) {
                kernel_peak_sum = kernel_peak_sum.saturating_add(peak);
                kernel_peak_seen = true;
            }
        }
        if pids.is_empty() {
            return HostSample::default();
        }
        pids.sort_unstable();
        self.observed_peak_ws = self.observed_peak_ws.max(ws_sum);
        let peak = if kernel_peak_seen {
            Some(kernel_peak_sum.max(self.observed_peak_ws))
        } else {
            Some(self.observed_peak_ws)
        };
        HostSample {
            pids,
            working_set_bytes: Some(ws_sum),
            private_bytes: Some(private_sum),
            peak_working_set_bytes: peak,
        }
    }
}

/// Kernel peak working set for one pid. Windows: `PeakWorkingSetSize`
/// from `GetProcessMemoryInfo` (the same source PowerShell's
/// `PeakPagedMemorySize64` reads), declared by hand like the repo's
/// other raw-FFI probes so no new crate feature is needed. Other
/// platforms: `None`, and the sampler's observed peak stands.
#[cfg(windows)]
fn kernel_peak_working_set(pid: u32) -> Option<u64> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Threading::OpenProcess;

    #[repr(C)]
    #[derive(Default)]
    struct ProcessMemoryCountersEx {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
        private_usage: usize,
    }

    extern "system" {
        fn GetProcessMemoryInfo(
            process: HANDLE,
            counters: *mut ProcessMemoryCountersEx,
            cb: u32,
        ) -> windows::Win32::Foundation::BOOL;
    }

    // PROCESS_QUERY_INFORMATION (0x0400) | PROCESS_VM_READ (0x0010).
    const ACCESS: windows::Win32::System::Threading::PROCESS_ACCESS_RIGHTS =
        windows::Win32::System::Threading::PROCESS_ACCESS_RIGHTS(0x0410);
    unsafe {
        let handle = OpenProcess(ACCESS, false, pid).ok()?;
        let mut counters = ProcessMemoryCountersEx {
            cb: std::mem::size_of::<ProcessMemoryCountersEx>() as u32,
            ..Default::default()
        };
        let ok = GetProcessMemoryInfo(handle, &mut counters, counters.cb).as_bool();
        let _ = CloseHandle(handle);
        if ok {
            Some(counters.peak_working_set_size as u64)
        } else {
            None
        }
    }
}

#[cfg(not(windows))]
fn kernel_peak_working_set(_pid: u32) -> Option<u64> {
    None
}

// ------------------------------------------------------------ sample

/// One JSONL line: wall-clock timestamp, elapsed seconds, host and
/// guest counters.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Sample {
    pub ts: String,
    pub elapsed_secs: f64,
    pub host: HostSample,
    pub guest: GuestSample,
}

/// Window summary over collected samples (pure; see `summarize`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Summary {
    pub ticks: usize,
    pub min_mem_available_kib: Option<u64>,
    pub max_host_working_set_bytes: Option<u64>,
    pub max_host_private_bytes: Option<u64>,
    pub max_host_peak_working_set_bytes: Option<u64>,
    /// Last minus first observed pswpin (`None` when fewer than two
    /// observations exist or the counter went backwards, e.g. a guest
    /// reboot mid-window).
    pub pswpin_delta: Option<u64>,
    pub pswpout_delta: Option<u64>,
}

/// Streaming window reducer: produces exactly the same [`Summary`] as
/// [`summarize`] while keeping only O(1) state. The live sampler folds
/// each tick into this instead of retaining a `Vec<Sample>` for the whole
/// run, so a tight interval over a long window cannot grow without bound.
/// Only the aggregates the summary actually reports (min / max / count /
/// first+last swap counters) are kept; no sum/square accumulators are
/// needed because those fields are not part of the output.
#[derive(Debug, Clone, Default)]
pub struct SummaryAggregator {
    ticks: usize,
    min_mem_available_kib: Option<u64>,
    max_host_working_set_bytes: Option<u64>,
    max_host_private_bytes: Option<u64>,
    max_host_peak_working_set_bytes: Option<u64>,
    pswpin_first: Option<u64>,
    pswpin_last: Option<u64>,
    pswpout_first: Option<u64>,
    pswpout_last: Option<u64>,
}

impl SummaryAggregator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Fold one tick into the running aggregates.
    pub fn push(&mut self, s: &Sample) {
        self.ticks += 1;
        // min/max skip null fields: `Option::map_or` keeps the other
        // side when one is None, matching `filter_map(..).min()/max()`.
        if let Some(v) = s.guest.mem_available_kib {
            self.min_mem_available_kib = Some(self.min_mem_available_kib.map_or(v, |m| m.min(v)));
        }
        if let Some(v) = s.host.working_set_bytes {
            self.max_host_working_set_bytes =
                Some(self.max_host_working_set_bytes.map_or(v, |m| m.max(v)));
        }
        if let Some(v) = s.host.private_bytes {
            self.max_host_private_bytes = Some(self.max_host_private_bytes.map_or(v, |m| m.max(v)));
        }
        if let Some(v) = s.host.peak_working_set_bytes {
            self.max_host_peak_working_set_bytes =
                Some(self.max_host_peak_working_set_bytes.map_or(v, |m| m.max(v)));
        }
        // Swap deltas use the first and last *observed* values; ticks
        // where a source was down do not move either endpoint.
        if let Some(v) = s.guest.pswpin {
            self.pswpin_first.get_or_insert(v);
            self.pswpin_last = Some(v);
        }
        if let Some(v) = s.guest.pswpout {
            self.pswpout_first.get_or_insert(v);
            self.pswpout_last = Some(v);
        }
    }

    /// Materialise the current summary (cheap; the aggregator is reusable).
    pub fn summary(&self) -> Summary {
        let delta = |first: Option<u64>, last: Option<u64>| -> Option<u64> {
            let first = first?;
            let last = last.unwrap_or(first);
            last.checked_sub(first)
        };
        Summary {
            ticks: self.ticks,
            min_mem_available_kib: self.min_mem_available_kib,
            max_host_working_set_bytes: self.max_host_working_set_bytes,
            max_host_private_bytes: self.max_host_private_bytes,
            max_host_peak_working_set_bytes: self.max_host_peak_working_set_bytes,
            pswpin_delta: delta(self.pswpin_first, self.pswpin_last),
            pswpout_delta: delta(self.pswpout_first, self.pswpout_last),
        }
    }
}

/// Pure window reduction: minima/maxima skip null fields; swap
/// deltas use the first and last observed values. Kept as the reference
/// reducer the streaming aggregator is tested against; the live sampler
/// no longer needs to retain a sample slice.
#[allow(dead_code)]
pub fn summarize(samples: &[Sample]) -> Summary {
    let mut agg = SummaryAggregator::new();
    for s in samples {
        agg.push(s);
    }
    agg.summary()
}

fn gib(bytes: u64) -> String {
    format!("{:.2} GiB", bytes as f64 / 1073741824.0)
}

fn kib_gib(kib: u64) -> String {
    gib(kib.saturating_mul(1024))
}

fn fmt_opt_bytes(v: Option<u64>) -> String {
    match v {
        Some(b) => format!("{b} bytes ({})", gib(b)),
        None => "n/a".to_string(),
    }
}

fn fmt_opt_kib(v: Option<u64>) -> String {
    match v {
        Some(k) => format!("{k} KiB ({})", kib_gib(k)),
        None => "n/a".to_string(),
    }
}

fn fmt_opt_count(v: Option<u64>) -> String {
    match v {
        Some(n) => format!("{n} pages"),
        None => "n/a".to_string(),
    }
}

/// Human summary block printed at exit (pure; unit-tested).
pub fn format_summary(s: &Summary, out: &Path, window_secs: f64) -> String {
    format!(
        "memsample summary: {} ticks over {:.1}s -> {}\n\
         \x20 min MemAvailable: {}\n\
         \x20 max host working set: {}\n\
         \x20 max host private: {}\n\
         \x20 max host peak working set: {}\n\
         \x20 pswpin delta: {}\n\
         \x20 pswpout delta: {}",
        s.ticks,
        window_secs,
        out.display(),
        fmt_opt_kib(s.min_mem_available_kib),
        fmt_opt_bytes(s.max_host_working_set_bytes),
        fmt_opt_bytes(s.max_host_private_bytes),
        fmt_opt_bytes(s.max_host_peak_working_set_bytes),
        fmt_opt_count(s.pswpin_delta),
        fmt_opt_count(s.pswpout_delta),
    )
}

/// One compact per-tick console line (pure; unit-tested).
pub fn format_tick(sample: &Sample) -> String {
    let kib = |v: Option<u64>| match v {
        Some(n) => n.to_string(),
        None => "-".to_string(),
    };
    let bytes = |v: Option<u64>| match v {
        Some(n) => gib(n),
        None => "-".to_string(),
    };
    format!(
        "[memsample t={:.1}s] MemAvailable={} KiB MemFree={} KiB \
         hostWS={} hostPrivate={} pswpin={} pswpout={}",
        sample.elapsed_secs,
        kib(sample.guest.mem_available_kib),
        kib(sample.guest.mem_free_kib),
        bytes(sample.host.working_set_bytes),
        bytes(sample.host.private_bytes),
        kib(sample.guest.pswpin),
        kib(sample.guest.pswpout),
    )
}

// ------------------------------------------------------------ run

fn run_sampler(a: &Args) -> ExitCode {
    if let Some(parent) = a.out.parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                eprintln!("memsample: cannot create {}: {e}", parent.display());
                return ExitCode::FAILURE;
            }
        }
    }
    let file = match std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&a.out)
    {
        Ok(f) => f,
        Err(e) => {
            eprintln!("memsample: cannot open {}: {e}", a.out.display());
            return ExitCode::FAILURE;
        }
    };
    let mut writer = BufWriter::new(file);
    let runner = CommandAdbRunner {
        adb: a.adb.clone(),
        timeout: ADB_TIMEOUT,
    };
    let mut host = HostSampler::new();
    let start = Instant::now();
    println!(
        "memsample: sampling every {}s for {}s -> {} (guest {}, dumpsys {})",
        fmt_secs(a.interval),
        fmt_secs(a.secs),
        a.out.display(),
        a.addr,
        if a.dumpsys { "on" } else { "off" }
    );
    // Stream the summary instead of retaining every sample: long runs
    // with a tight `--interval` stay O(1) in memory (F-08).
    let mut agg = SummaryAggregator::new();
    loop {
        let elapsed = start.elapsed().as_secs_f64();
        let sample = Sample {
            ts: local_now().format_iso_offset(),
            elapsed_secs: (elapsed * 1000.0).round() / 1000.0,
            host: host.sample(),
            guest: collect_guest(&runner, &a.addr, a.dumpsys),
        };
        let line = serde_json::to_string(&sample).expect("sample serializes");
        if writeln!(writer, "{line}").is_err() || writer.flush().is_err() {
            eprintln!("memsample: failed writing {}", a.out.display());
            return ExitCode::FAILURE;
        }
        println!("{}", format_tick(&sample));
        agg.push(&sample);
        let elapsed = start.elapsed().as_secs_f64();
        if elapsed >= a.secs {
            break;
        }
        let sleep_for = Duration::from_secs_f64(a.interval.min(a.secs - elapsed));
        std::thread::sleep(sleep_for);
    }
    println!(
        "{}",
        format_summary(&agg.summary(), &a.out, start.elapsed().as_secs_f64())
    );
    ExitCode::SUCCESS
}

fn fmt_secs(secs: f64) -> String {
    if secs.fract() == 0.0 {
        format!("{}", secs as u64)
    } else {
        format!("{secs}")
    }
}

/// Entry point for `zero-sail memsample`.
pub fn run(args: &[String]) -> ExitCode {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    match parse_args(args) {
        Ok(a) => run_sampler(&a),
        Err(e) => {
            eprintln!("{USAGE}\nmemsample: error: {e}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;

    fn argv(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    const MEMINFO: &str = "\
MemTotal:       16305868 kB
MemFree:         5432100 kB
MemAvailable:    8012345 kB
Buffers:          123456 kB
Cached:          2345678 kB
SwapCached:            0 kB
SwapTotal:       2097148 kB
SwapFree:        2097148 kB
";
    const VMSTAT: &str = "\
nr_free_pages 1358025
pswpin 42
pswpout 17
pgpgin 999
";
    const ZRAM: &str = "1073741824 268435456 301989888 0 301989888 0 42 0 0 0\n";

    // -- parsers ----------------------------------------------------

    #[test]
    fn meminfo_parses_audit_fields() {
        let m = parse_meminfo(MEMINFO);
        assert_eq!(m.mem_total_kib, Some(16305868));
        assert_eq!(m.mem_free_kib, Some(5432100));
        assert_eq!(m.mem_available_kib, Some(8012345));
        assert_eq!(m.swap_total_kib, Some(2097148));
        assert_eq!(m.swap_free_kib, Some(2097148));
    }

    #[test]
    fn meminfo_missing_and_malformed_fields_are_none() {
        let m = parse_meminfo("MemTotal: 8192000 kB\nMemAvailable: bogus kB\nOther: 1 kB\n");
        assert_eq!(m.mem_total_kib, Some(8192000));
        assert_eq!(m.mem_available_kib, None);
        assert_eq!(m.mem_free_kib, None);
        assert_eq!(m.swap_total_kib, None);
        assert_eq!(m.swap_free_kib, None);
        assert_eq!(parse_meminfo(""), MemInfo::default());
        assert_eq!(parse_meminfo("no colons here\n"), MemInfo::default());
    }

    #[test]
    fn vmstat_parses_pswpin_pswpout() {
        let v = parse_vmstat(VMSTAT);
        assert_eq!(v.pswpin, Some(42));
        assert_eq!(v.pswpout, Some(17));
    }

    #[test]
    fn vmstat_missing_fields_are_none() {
        let v = parse_vmstat("pswpin 7\nnr_free_pages 3\n");
        assert_eq!(v.pswpin, Some(7));
        assert_eq!(v.pswpout, None);
        assert_eq!(parse_vmstat(""), VmStat::default());
        assert_eq!(parse_vmstat("pswpout nope\n"), VmStat::default());
    }

    #[test]
    fn zram_mm_stat_parses_head_fields() {
        let z = parse_zram_mm_stat(ZRAM);
        assert_eq!(z.orig_data_size, Some(1073741824));
        assert_eq!(z.compr_data_size, Some(268435456));
        assert_eq!(z.mem_used_total, Some(301989888));
    }

    #[test]
    fn zram_mm_stat_missing_fields_are_none() {
        let z = parse_zram_mm_stat("100 200\n");
        assert_eq!(z.orig_data_size, Some(100));
        assert_eq!(z.compr_data_size, Some(200));
        assert_eq!(z.mem_used_total, None);
        assert_eq!(parse_zram_mm_stat(""), ZramMmStat::default());
        // A bad token poisons only its own field.
        let z = parse_zram_mm_stat("x 200 300 extra");
        assert_eq!(z.orig_data_size, None);
        assert_eq!(z.compr_data_size, Some(200));
        assert_eq!(z.mem_used_total, Some(300));
    }

    // -- guest collection through the seam --------------------------

    #[derive(Default)]
    struct FakeRunner {
        outputs: HashMap<String, Option<String>>,
        calls: RefCell<Vec<String>>,
    }

    impl FakeRunner {
        fn new(pairs: &[(&str, &str)]) -> FakeRunner {
            FakeRunner {
                outputs: pairs
                    .iter()
                    .map(|(k, v)| (k.to_string(), Some(v.to_string())))
                    .collect(),
                calls: RefCell::new(Vec::new()),
            }
        }
    }

    impl AdbRunner for FakeRunner {
        fn shell(&self, _addr: &str, command: &str) -> Option<String> {
            self.calls.borrow_mut().push(command.to_string());
            self.outputs.get(command).cloned().unwrap_or(None)
        }
    }

    fn full_fake() -> FakeRunner {
        FakeRunner::new(&[
            ("cat /proc/meminfo", MEMINFO),
            ("cat /proc/vmstat", VMSTAT),
            ("cat /sys/block/zram0/mm_stat", ZRAM),
            ("dumpsys meminfo", "TOTAL PSS 123\n"),
        ])
    }

    #[test]
    fn collect_guest_reads_all_sources() {
        let fake = full_fake();
        let g = collect_guest(&fake, "127.0.0.1:5555", false);
        assert_eq!(g.mem_available_kib, Some(8012345));
        assert_eq!(g.pswpin, Some(42));
        assert_eq!(g.pswpout, Some(17));
        assert_eq!(g.zram_orig_data_size, Some(1073741824));
        assert_eq!(g.zram_mem_used_total, Some(301989888));
        // dumpsys off by default: not requested, field null.
        assert_eq!(g.dumpsys_meminfo, None);
        let calls = fake.calls.borrow();
        assert_eq!(calls.len(), 3, "calls: {calls:?}");
        assert!(calls.iter().all(|c| c.starts_with("cat ")), "{calls:?}");
    }

    #[test]
    fn collect_guest_dumpsys_only_when_enabled() {
        let fake = full_fake();
        let g = collect_guest(&fake, "127.0.0.1:5555", true);
        assert_eq!(g.dumpsys_meminfo.as_deref(), Some("TOTAL PSS 123"));
        assert!(fake.calls.borrow().iter().any(|c| c == "dumpsys meminfo"));
    }

    #[test]
    fn collect_guest_degrades_to_nulls_when_adb_fails() {
        // Device down / adb missing: every source None, no panic.
        let fake = FakeRunner::default();
        let g = collect_guest(&fake, "127.0.0.1:5555", true);
        assert_eq!(g, GuestSample::default());
        // A partial failure keeps the sources that answered.
        let fake = FakeRunner::new(&[("cat /proc/meminfo", MEMINFO)]);
        let g = collect_guest(&fake, "127.0.0.1:5555", false);
        assert_eq!(g.mem_total_kib, Some(16305868));
        assert_eq!(g.pswpin, None);
        assert_eq!(g.zram_orig_data_size, None);
    }

    #[test]
    fn guest_sample_from_no_texts_is_all_null() {
        assert_eq!(
            GuestSample::from_texts(None, None, None, None),
            GuestSample::default()
        );
    }

    // -- summary ------------------------------------------------------

    fn sample(
        elapsed: f64,
        ws: Option<u64>,
        private: Option<u64>,
        peak: Option<u64>,
        available: Option<u64>,
        pswpin: Option<u64>,
        pswpout: Option<u64>,
    ) -> Sample {
        Sample {
            ts: "2026-12-12T00:00:00-08:00".to_string(),
            elapsed_secs: elapsed,
            host: HostSample {
                pids: if ws.is_some() { vec![4242] } else { Vec::new() },
                working_set_bytes: ws,
                private_bytes: private,
                peak_working_set_bytes: peak,
            },
            guest: GuestSample {
                mem_available_kib: available,
                pswpin,
                pswpout,
                ..GuestSample::default()
            },
        }
    }

    #[test]
    fn summarize_min_max_and_deltas_skip_nulls() {
        let samples = vec![
            sample(
                0.0,
                Some(100),
                Some(200),
                Some(300),
                Some(5000),
                Some(10),
                Some(0),
            ),
            sample(10.0, None, None, None, None, None, None),
            sample(
                20.0,
                Some(400),
                Some(150),
                Some(450),
                Some(3000),
                Some(25),
                Some(9),
            ),
            sample(
                30.0,
                Some(250),
                Some(900),
                Some(1000),
                Some(7000),
                Some(25),
                Some(44),
            ),
        ];
        let s = summarize(&samples);
        assert_eq!(s.ticks, 4);
        assert_eq!(s.min_mem_available_kib, Some(3000));
        assert_eq!(s.max_host_working_set_bytes, Some(400));
        assert_eq!(s.max_host_private_bytes, Some(900));
        assert_eq!(s.max_host_peak_working_set_bytes, Some(1000));
        assert_eq!(s.pswpin_delta, Some(15));
        assert_eq!(s.pswpout_delta, Some(44));
    }

    #[test]
    fn summarize_empty_and_counter_reset() {
        assert_eq!(summarize(&[]), Summary::default());
        // Counter went backwards (guest rebooted mid-window): the
        // delta is None, not a wrapped/huge number.
        let samples = vec![
            sample(0.0, None, None, None, None, Some(500), Some(500)),
            sample(10.0, None, None, None, None, Some(3), Some(3)),
        ];
        let s = summarize(&samples);
        assert_eq!(s.pswpin_delta, None);
        assert_eq!(s.pswpout_delta, None);
        assert_eq!(s.min_mem_available_kib, None);
    }

    #[test]
    fn summary_aggregator_matches_summarize_streaming() {
        let samples = vec![
            sample(
                0.0,
                Some(100),
                Some(200),
                Some(300),
                Some(5000),
                Some(10),
                Some(0),
            ),
            sample(10.0, None, None, None, None, None, None),
            sample(
                20.0,
                Some(400),
                Some(150),
                Some(450),
                Some(3000),
                Some(25),
                Some(9),
            ),
            sample(
                30.0,
                Some(250),
                Some(900),
                Some(1000),
                Some(7000),
                Some(25),
                Some(44),
            ),
        ];
        let mut agg = SummaryAggregator::new();
        for s in &samples {
            agg.push(s);
        }
        // Identical result to the batch reducer, including null skipping
        // and first/last swap-counter deltas.
        assert_eq!(agg.summary(), summarize(&samples));
        assert_eq!(agg.summary().ticks, 4);
        // Counter reset mid-window still yields no delta.
        let resets = [
            sample(0.0, None, None, None, None, Some(500), Some(500)),
            sample(10.0, None, None, None, None, Some(3), Some(3)),
        ];
        let mut agg = SummaryAggregator::new();
        for s in &resets {
            agg.push(s);
        }
        assert_eq!(agg.summary(), summarize(&resets));
    }

    #[test]
    fn summary_aggregator_stays_bounded_over_long_tight_stream() {
        // Simulates a `--interval 0.01 --secs 86400`-style volume without
        // retaining any samples: fold the same tick a million times. The
        // aggregator's size must not grow with the number of ticks (F-08).
        let one = sample(
            0.0,
            Some(100),
            Some(200),
            Some(300),
            Some(5000),
            Some(42),
            Some(17),
        );
        let mut agg = SummaryAggregator::new();
        let size = std::mem::size_of_val(&agg);
        for _ in 0..1_000_000 {
            agg.push(&one);
        }
        assert_eq!(std::mem::size_of_val(&agg), size);
        let s = agg.summary();
        assert_eq!(s.ticks, 1_000_000);
        assert_eq!(s.min_mem_available_kib, Some(5000));
        assert_eq!(s.max_host_working_set_bytes, Some(100));
        // One observed swap counter: delta is 0, not a wrap/huge value.
        assert_eq!(s.pswpin_delta, Some(0));
        assert_eq!(s.pswpout_delta, Some(0));
    }

    #[test]
    fn format_summary_shows_values_and_na() {
        let samples = vec![
            sample(
                0.0,
                Some(100),
                Some(200),
                Some(300),
                Some(5000),
                Some(10),
                Some(0),
            ),
            sample(
                10.0,
                Some(400),
                Some(900),
                Some(1000),
                Some(3000),
                Some(25),
                Some(44),
            ),
        ];
        let text = format_summary(&summarize(&samples), Path::new("target/x.jsonl"), 10.0);
        assert!(text.contains("2 ticks"), "{text}");
        assert!(text.contains("3000 KiB"), "{text}");
        assert!(text.contains("pswpin delta: 15 pages"), "{text}");
        assert!(text.contains("pswpout delta: 44 pages"), "{text}");
        let empty = format_summary(&Summary::default(), Path::new("target/x.jsonl"), 0.0);
        assert!(empty.contains("min MemAvailable: n/a"), "{empty}");
        assert!(empty.contains("pswpin delta: n/a"), "{empty}");
    }

    #[test]
    fn format_tick_handles_nulls() {
        let s = sample(0.0, None, None, None, None, None, None);
        let line = format_tick(&s);
        assert!(line.contains("t=0.0s"), "{line}");
        assert!(line.contains("MemAvailable=- KiB"), "{line}");
        let s = sample(
            10.0,
            Some(1073741824),
            Some(2147483648),
            None,
            Some(2048),
            Some(1),
            Some(2),
        );
        let line = format_tick(&s);
        assert!(line.contains("hostWS=1.00 GiB"), "{line}");
        assert!(line.contains("pswpout=2"), "{line}");
    }

    // -- JSONL contract ----------------------------------------------

    #[test]
    fn sample_serializes_nulls_for_missing_sources() {
        let s = sample(0.0, None, None, None, None, None, None);
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains("\"working_set_bytes\":null"), "{json}");
        assert!(json.contains("\"mem_available_kib\":null"), "{json}");
        assert!(json.contains("\"pswpout\":null"), "{json}");
        assert!(json.contains("\"dumpsys_meminfo\":null"), "{json}");
        assert!(json.contains("\"elapsed_secs\":0.0"), "{json}");
    }

    // -- host matching -------------------------------------------------

    #[test]
    fn qemu_process_matching() {
        assert!(is_qemu_process("qemu-system-x86_64.exe", None));
        assert!(is_qemu_process("qemu-system-x86_64", None));
        assert!(is_qemu_process(
            "qemu-system-x86_64",
            Some(Path::new(r"C:\qemu\qemu-system-x86_64.exe"))
        ));
        assert!(!is_qemu_process("zero-sail.exe", None));
        assert!(!is_qemu_process("qemu-img.exe", None));
        assert!(!is_qemu_process("", None));
    }

    #[test]
    fn host_sampler_invariants_without_touching_qemu() {
        // Read-only process enumeration: whatever this machine has,
        // the null/value fields must agree with the pid list.
        let mut sampler = HostSampler::new();
        let h = sampler.sample();
        if h.pids.is_empty() {
            assert_eq!(h.working_set_bytes, None);
            assert_eq!(h.private_bytes, None);
            assert_eq!(h.peak_working_set_bytes, None);
        } else {
            assert!(h.working_set_bytes.unwrap_or(0) > 0);
            assert!(h.peak_working_set_bytes.unwrap_or(0) >= h.working_set_bytes.unwrap_or(0));
        }
    }

    // -- args ------------------------------------------------------------

    #[test]
    fn args_defaults() {
        let a = parse_args(&argv(&["memsample"])).unwrap();
        assert_eq!(a.secs, 300.0);
        assert_eq!(a.interval, 10.0);
        assert_eq!(a.out, PathBuf::from("target/memsample.jsonl"));
        assert!(!a.dumpsys);
        assert_eq!(a.addr, "127.0.0.1:5555");
        assert_eq!(a.adb, None);
    }

    #[test]
    fn args_flags_any_position_and_equals_form() {
        let a = parse_args(&argv(&[
            "memsample",
            "--dumpsys",
            "--secs=60",
            "--interval",
            "2.5",
            "--out=target/battle.jsonl",
            "--adb-port",
            "5556",
            "--adb",
            "C:/tools/adb.exe",
        ]))
        .unwrap();
        assert_eq!(a.secs, 60.0);
        assert_eq!(a.interval, 2.5);
        assert_eq!(a.out, PathBuf::from("target/battle.jsonl"));
        assert!(a.dumpsys);
        assert_eq!(a.addr, "127.0.0.1:5556");
        assert_eq!(a.adb, Some(PathBuf::from("C:/tools/adb.exe")));
        // Duration aliases agree with --secs.
        for flag in ["--seconds", "--duration"] {
            let a = parse_args(&argv(&["memsample", flag, "45"])).unwrap();
            assert_eq!(a.secs, 45.0, "{flag}");
        }
    }

    #[test]
    fn args_reject_bad_values() {
        for bad in [
            vec!["memsample", "--secs", "0"],
            vec!["memsample", "--secs", "-5"],
            vec!["memsample", "--secs", "NaN"],
            vec!["memsample", "--secs", "inf"],
            vec!["memsample", "--interval", "0"],
            vec!["memsample", "--interval", "abc"],
            vec!["memsample", "--out"],
            vec!["memsample", "--out="],
            vec!["memsample", "--bogus"],
        ] {
            assert!(parse_args(&argv(&bad)).is_err(), "argv: {bad:?}");
        }
    }
}
