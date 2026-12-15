//! `zero-sail disk` storage maintenance: qemu-img inspection and offline
//! qcow2 compaction (see docs/usage.md § Storage).
//!
//! Compaction rewrites an image with `qemu-img convert -O qcow2` into a
//! temp file beside it, then atomically replaces the original. It is
//! deliberately conservative:
//! - refuses while ANY qemu-system process is running (sysinfo process
//!   scan, the same crate the hardware probe uses) — a live guest may be
//!   writing the image;
//! - refuses images outside the repo `images/` dir unless `--force`;
//! - refuses images with internal snapshots unless `--force`, because
//!   convert only carries the active layer (snapshots are dropped);
//! - re-scans for qemu-system immediately before the atomic replace and
//!   aborts (temp removed, original untouched) if one started during
//!   the ≤6 h convert — Phase A TOCTOU mitigation. A deny-write handle
//!   on the image is held across that re-scan (Phase B, decision D5), so
//!   a guest that starts mid-scan cannot open the image for writing and
//!   write to the old inode; on Unix it stays held through the replace,
//!   while on Windows it must be dropped just before the atomic swap
//!   because the same share restriction blocks the swap, leaving only a
//!   few instructions of residual exposure. If the handle cannot be
//!   acquired, a guest may already have it open and we refuse to replace;
//! - on any error removes only the temp file it generated, never the
//!   original image.
//!
//! qemu-img output parsing (`info`, `snapshot -l`) is pure and unit-tested
//! against fixtures; compaction tests inject a fake [`QemuImgRunner`], so
//! the real qemu-img is never required by `cargo test`.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::supervisor;

/// qemu-img info is quick even for multi-GB images (metadata only).
const INFO_TIMEOUT: Duration = Duration::from_secs(60);
/// Snapshot listing is metadata-only too.
const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(60);
/// Convert copies the whole allocated image; a 40+ GiB disk on a slow
/// host can take a while, so keep a generous bound (the caller can kill
/// the process; nothing is replaced until convert exits).
const CONVERT_TIMEOUT: Duration = Duration::from_secs(6 * 3600);

// ---------------------------------------------------------------------
// Paths
// ---------------------------------------------------------------------

/// Repo convention for guest images: `images/` relative to the cwd, like
/// every other `images/...` path in the codebase (docs/packaging.md §2).
/// `disk compact` only touches files under it unless `--force`.
pub(crate) fn images_dir() -> PathBuf {
    PathBuf::from("images")
}

/// qemu-img binary: `$ZERO_SAIL_QEMU_IMG` wins (tests / non-standard
/// installs), then the sibling of the located QEMU binary, then the bare
/// name resolved through PATH.
pub(crate) fn locate_qemu_img() -> PathBuf {
    let qemu = supervisor::locate_qemu().map(|info| info.path);
    resolve_qemu_img(
        std::env::var("ZERO_SAIL_QEMU_IMG").ok().as_deref(),
        qemu.as_deref(),
    )
}

/// Pure precedence rule behind [`locate_qemu_img`], unit-tested without
/// touching the environment.
pub(crate) fn resolve_qemu_img(env_override: Option<&str>, qemu: Option<&Path>) -> PathBuf {
    if let Some(p) = env_override.filter(|p| !p.is_empty()) {
        return PathBuf::from(p);
    }
    let name = if cfg!(windows) {
        "qemu-img.exe"
    } else {
        "qemu-img"
    };
    qemu.and_then(|q| q.parent())
        .map(|dir| dir.join(name))
        .filter(|p| p.exists())
        .unwrap_or_else(|| PathBuf::from(name))
}

// ---------------------------------------------------------------------
// qemu-img output parsing
// ---------------------------------------------------------------------

/// Parsed `qemu-img info` output (only the fields the CLI reports).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ImgInfo {
    pub(crate) image: Option<String>,
    pub(crate) format: Option<String>,
    /// Virtual (guest-visible) size in bytes.
    pub(crate) virtual_size: Option<u64>,
    /// Host-allocated size in bytes.
    pub(crate) disk_size: Option<u64>,
    /// Internal snapshot tags from the `Snapshot list:` section.
    pub(crate) snapshots: Vec<String>,
}

/// One row of `qemu-img snapshot -l` (or of info's snapshot list).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SnapshotRow {
    pub(crate) id: u32,
    pub(crate) tag: String,
    pub(crate) vm_size: String,
    pub(crate) date: String,
}

/// Parse `qemu-img info` text. Handles the classic human format:
/// `image:`, `file format:`, `virtual size: 16 GiB (17179869184 bytes)`,
/// `disk size: 7.82 GiB`, and the optional `Snapshot list:` table.
pub(crate) fn parse_info(text: &str) -> ImgInfo {
    let mut info = ImgInfo::default();
    let mut in_snapshots = false;
    for line in text.lines() {
        let trimmed = line.trim_end();
        if trimmed.starts_with("Snapshot list:") {
            in_snapshots = true;
            continue;
        }
        if in_snapshots {
            if trimmed.trim().is_empty() {
                continue;
            }
            if let Some(row) = parse_snapshot_row(trimmed) {
                info.snapshots.push(row.tag);
                continue;
            }
            // The table header is not a row but does not end the table.
            if trimmed.trim_start().starts_with("ID") {
                continue;
            }
            // Anything else ends the snapshot table.
            in_snapshots = false;
        }
        if let Some(v) = trimmed.strip_prefix("image:") {
            info.image = Some(v.trim().to_string());
        } else if let Some(v) = trimmed.strip_prefix("file format:") {
            info.format = Some(v.trim().to_string());
        } else if let Some(v) = trimmed.strip_prefix("virtual size:") {
            info.virtual_size = parse_size(v);
        } else if let Some(v) = trimmed.strip_prefix("disk size:") {
            info.disk_size = parse_size(v);
        }
    }
    info
}

/// Parse a human size as qemu-img prints it: `16 GiB (17179869184 bytes)`,
/// `7.82 GiB`, `512 MiB`, `0 B`. The exact parenthesized byte count wins;
/// otherwise the number is scaled by the (binary) unit.
pub(crate) fn parse_size(value: &str) -> Option<u64> {
    let value = value.trim();
    if let (Some(open), Some(close)) = (value.find('('), value.find(" bytes)")) {
        if open < close {
            if let Ok(n) = value[open + 1..close].trim().parse::<u64>() {
                return Some(n);
            }
        }
    }
    let mut it = value.split_whitespace();
    let num: f64 = it.next()?.parse().ok()?;
    let mult = match it.next().unwrap_or("B") {
        "B" | "bytes" => 1.0,
        "KiB" | "K" | "KB" => 1024.0,
        "MiB" | "M" | "MB" => 1024.0 * 1024.0,
        "GiB" | "G" | "GB" => 1024.0 * 1024.0 * 1024.0,
        "TiB" | "T" | "TB" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        "PiB" | "P" | "PB" => 1024.0 * 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((num * mult) as u64)
}

/// `YYYY-MM-DD` token: the date column starts here (VM_SIZE is
/// `<number> <unit>` before it).
fn looks_like_date(token: &str) -> bool {
    let b = token.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[..4].iter().all(|c| c.is_ascii_digit())
        && b[5..7].iter().all(|c| c.is_ascii_digit())
        && b[8..].iter().all(|c| c.is_ascii_digit())
}

/// Parse one `qemu-img snapshot -l` data row:
/// `1  post-download  5.81 GiB  2026-12-11 19:12:58 00:00:00.000  0`.
fn parse_snapshot_row(line: &str) -> Option<SnapshotRow> {
    let mut it = line.split_whitespace();
    let id = it.next()?.parse::<u32>().ok()?;
    let tag = it.next()?.to_string();
    let rest: Vec<&str> = it.collect();
    if rest.is_empty() {
        return None;
    }
    let date_idx = rest.iter().position(|t| looks_like_date(t));
    let (vm_size, date) = match date_idx {
        Some(i) => {
            let date = if i + 1 < rest.len() {
                format!("{} {}", rest[i], rest[i + 1])
            } else {
                rest[i].to_string()
            };
            (rest[..i].join(" "), date)
        }
        None => (rest.join(" "), String::new()),
    };
    Some(SnapshotRow {
        id,
        tag,
        vm_size,
        date,
    })
}

/// Internal snapshot tags from `qemu-img snapshot -l` output.
#[cfg(test)]
pub(crate) fn parse_snapshot_tags(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(parse_snapshot_row)
        .map(|r| r.tag)
        .collect()
}

/// Human-readable size (`7.82 GiB`); exact bytes for sub-KiB values.
pub(crate) fn format_bytes(n: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{n} B")
    } else {
        format!("{value:.2} {}", UNITS[unit])
    }
}

// ---------------------------------------------------------------------
// qemu-img runner
// ---------------------------------------------------------------------

/// The one qemu-img capability this module needs: run it, get its
/// combined output on success. Tests inject a fake implementation.
pub(crate) trait QemuImgRunner {
    fn run(&self, args: &[&str], timeout: Duration) -> Result<String, String>;
}

/// Real qemu-img at `path`.
pub(crate) struct QemuImg {
    pub(crate) path: PathBuf,
}

impl QemuImgRunner for QemuImg {
    fn run(&self, args: &[&str], timeout: Duration) -> Result<String, String> {
        let mut cmd = Command::new(&self.path);
        cmd.args(args);
        match supervisor::run_with_timeout(&mut cmd, timeout) {
            Some((status, out)) if status.success() => Ok(out),
            Some((status, out)) => Err(format!(
                "{} {} failed ({status}): {}",
                self.path.display(),
                args.join(" "),
                out.trim()
            )),
            None => Err(format!(
                "{} {} could not be run (failed to start / timed out)",
                self.path.display(),
                args.join(" ")
            )),
        }
    }
}

/// `qemu-img info <img>`, parsed.
pub(crate) fn image_info(runner: &dyn QemuImgRunner, img: &Path) -> Result<ImgInfo, String> {
    let path = img.to_string_lossy().into_owned();
    let text = runner.run(&["info", path.as_str()], INFO_TIMEOUT)?;
    Ok(parse_info(&text))
}

/// `qemu-img snapshot -l <img>`, parsed into rows.
pub(crate) fn snapshot_rows(
    runner: &dyn QemuImgRunner,
    img: &Path,
) -> Result<Vec<SnapshotRow>, String> {
    let path = img.to_string_lossy().into_owned();
    let text = runner.run(&["snapshot", "-l", path.as_str()], SNAPSHOT_TIMEOUT)?;
    Ok(text.lines().filter_map(parse_snapshot_row).collect())
}

// ---------------------------------------------------------------------
// Process scan (sysinfo, same crate as probe) and path safety
// ---------------------------------------------------------------------

/// True for a process name/exe path that is a QEMU system emulator:
/// `qemu-system-x86_64.exe`, `qemu-system-aarch64`, ...
pub(crate) fn is_qemu_system(name: &str) -> bool {
    name.to_ascii_lowercase().contains("qemu-system")
}

/// Names (and exe paths, when known) of every running qemu-system
/// process. Compaction refuses while this is non-empty: unlike the
/// per-disk checkpoint lock, a rewrite of the image could race ANY guest
/// that has it open, so the conservative global scan is deliberate.
pub(crate) fn running_qemu_processes() -> Vec<String> {
    let mut sys = sysinfo::System::new_all();
    sys.refresh_processes();
    let mut found = Vec::new();
    for p in sys.processes().values() {
        let name = p.name().to_string();
        let exe = p
            .exe()
            .map(|e| e.to_string_lossy().into_owned())
            .unwrap_or_default();
        if is_qemu_system(&name) || is_qemu_system(&exe) {
            found.push(if exe.is_empty() {
                name
            } else {
                format!("{name} ({exe})")
            });
        }
    }
    found.sort();
    found.dedup();
    found
}

/// True iff `path` canonically lives inside `dir` (not equal to it).
/// Both must exist; a path that cannot be resolved is not "inside".
pub(crate) fn path_within(path: &Path, dir: &Path) -> bool {
    let (Ok(path), Ok(dir)) = (path.canonicalize(), dir.canonicalize()) else {
        return false;
    };
    path.starts_with(&dir) && path != dir
}

// ---------------------------------------------------------------------
// Atomic replace
// ---------------------------------------------------------------------

/// Replace `dst` with `src` in one step. On Windows `std::fs::rename`
/// refuses an existing destination, so use MoveFileExW with
/// REPLACE_EXISTING; on Unix rename(2) is already atomic.
#[cfg(windows)]
fn replace_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };
    let src: Vec<u16> = src.as_os_str().encode_wide().chain(Some(0)).collect();
    let dst: Vec<u16> = dst.as_os_str().encode_wide().chain(Some(0)).collect();
    unsafe {
        MoveFileExW(
            PCWSTR(src.as_ptr()),
            PCWSTR(dst.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    }
    .map_err(|e| std::io::Error::from_raw_os_error(e.code().0))
}

#[cfg(not(windows))]
fn replace_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::rename(src, dst)
}

// ---------------------------------------------------------------------
// Exclusive image lease (F-05 compaction / F-07 checkpoint)
// ---------------------------------------------------------------------

/// A live deny-write handle on an image. The field is deliberately never
/// read: the handle's lifetime *is* the lock — dropping the lease closes
/// the handle (which also releases the flock on Unix).
pub(crate) struct DiskLease {
    _file: std::fs::File,
}

impl DiskLease {
    /// Acquire exclusive access to `path`, kept for as long as the lease
    /// is alive. Used by compaction across its final rescan (and the
    /// replace where the OS permits), and by checkpoint save/restore
    /// across the copy (and swap on Unix).
    ///
    /// Windows: the file is opened write-only with
    /// `FILE_SHARE_READ | FILE_SHARE_DELETE` (no `FILE_SHARE_WRITE`).
    /// That denies *write* access to every other handle — including a
    /// guest that starts while we rescan — while still allowing our own
    /// reads (`fs::copy`, `qemu-img check`) and the atomic
    /// `MoveFileExW(MOVEFILE_REPLACE_EXISTING)` / `rename` of that path.
    /// A literal `share_mode(0)` would also deny our own reads and the
    /// rename/replace, so it cannot guard an operation that still has
    /// to touch the file. A guest already holding the image open makes
    /// this open fail with Windows error 32.
    ///
    /// Unix: std offers no mandatory share modes, so use the stable
    /// `File::try_lock` (an advisory `flock`) as a best-effort guard.
    /// Caveat: it only excludes other flock users; a QEMU that uses
    /// fcntl record locks (a different Linux lock namespace) is not
    /// excluded, so the checkpoint hash checks remain the backstop.
    pub(crate) fn acquire(path: &Path) -> std::io::Result<Self> {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_SHARE_READ: u32 = 1;
            const FILE_SHARE_DELETE: u32 = 4;
            opts.share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE);
        }
        let file = opts.open(path)?;
        #[cfg(unix)]
        file.try_lock()?;
        Ok(Self { _file: file })
    }
}

// ---------------------------------------------------------------------
// Compaction
// ---------------------------------------------------------------------

/// What [`compact_image`] did (or, for a dry run, would do).
#[derive(Debug)]
pub(crate) struct CompactOutcome {
    pub(crate) before: ImgInfo,
    /// Post-compaction info; `None` when conversion did not run or the
    /// follow-up info failed (compaction itself still succeeded).
    pub(crate) after: Option<ImgInfo>,
    /// Internal snapshot tags that a real run drops (convert keeps only
    /// the active layer).
    pub(crate) snapshots_dropped: Vec<String>,
    /// False for a dry run.
    pub(crate) converted: bool,
    /// Temp path used (or that would be used) beside the image.
    pub(crate) temp: PathBuf,
}

/// Unique temp file beside `img` (same directory, so the final rename is
/// atomic). `.`-prefixed with the pid + nanos so it can never collide
/// with a real image and a stale one is recognizable.
fn compact_temp_path(img: &Path) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let name = img
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "image".to_string());
    img.with_file_name(format!(
        ".{name}.compact-{}-{stamp}.tmp",
        std::process::id()
    ))
}

/// Remove only the temp file this run generated (never anything else).
fn remove_own_temp(temp: &Path) {
    if temp.is_file() {
        let _ = std::fs::remove_file(temp);
    }
}

/// Compact `img` in place (or plan it with `dry_run`): safety checks,
/// `qemu-img convert -O qcow2` to a temp beside it, atomic replace.
/// `running_qemu` and `images_dir` are injected so the policy is
/// unit-testable without spawning QEMU or touching the real images dir.
/// `rescan` (Phase A, P2-08) re-checks for running QEMU immediately
/// before the replace — a guest started during the long convert must
/// not be clobbered; dry runs return before it is ever called. The
/// re-scan runs under a [`DiskLease`] on the image (Phase B, F-05): a
/// guest starting in that window cannot open it for writing. The lease
/// stays through the replace on Unix; on Windows it is released right
/// before the swap (MoveFileExW cannot replace a file our own share
/// mask denies DELETE access to). If the lease cannot be acquired,
/// compaction refuses.
pub(crate) fn compact_image(
    img: &Path,
    runner: &dyn QemuImgRunner,
    images_dir: &Path,
    force: bool,
    running_qemu: &[String],
    rescan: &dyn Fn() -> Vec<String>,
    dry_run: bool,
) -> Result<CompactOutcome, String> {
    if !img.is_file() {
        return Err(format!(
            "{} does not exist (or is not a file)",
            img.display()
        ));
    }
    if !running_qemu.is_empty() {
        return Err(format!(
            "refusing to compact while QEMU is running ({}); shut every guest down first",
            running_qemu.join(", ")
        ));
    }
    if !force && !path_within(img, images_dir) {
        return Err(format!(
            "{} is outside the images dir {}; pass --force to compact it anyway",
            img.display(),
            images_dir.display()
        ));
    }
    let rows = snapshot_rows(runner, img)?;
    let tags: Vec<String> = rows.into_iter().map(|r| r.tag).collect();
    if !tags.is_empty() && !force {
        return Err(format!(
            "{} has {} internal snapshot(s) [{}]; `qemu-img convert` DROPS them — \
             rerun with --force if that is intended",
            img.display(),
            tags.len(),
            tags.join(", ")
        ));
    }
    let before = image_info(runner, img)?;
    let temp = compact_temp_path(img);
    if dry_run {
        return Ok(CompactOutcome {
            before,
            after: None,
            snapshots_dropped: tags,
            converted: false,
            temp,
        });
    }
    if temp.exists() {
        // Practically impossible (pid + nanos), but never overwrite or
        // delete a file this run did not create.
        return Err(format!(
            "temp path {} already exists; not touching it",
            temp.display()
        ));
    }
    let img_s = img.to_string_lossy().into_owned();
    let tmp_s = temp.to_string_lossy().into_owned();
    if let Err(e) = runner.run(
        &["convert", "-O", "qcow2", img_s.as_str(), tmp_s.as_str()],
        CONVERT_TIMEOUT,
    ) {
        remove_own_temp(&temp);
        return Err(format!("{e}\n{img_s} was left untouched"));
    }
    if !temp.is_file() {
        return Err(format!(
            "qemu-img convert reported success but produced no {}",
            temp.display()
        ));
    }
    // Phase A re-validation (P2-08): the convert above can run for up
    // to CONVERT_TIMEOUT, so the entry scan alone is stale by now.
    // Re-scan immediately before replacing; abort with the original
    // untouched (and our temp removed) if a guest started meanwhile.
    // Dry runs returned earlier, so this never rescans for them.
    //
    // Phase B (F-05): hold a deny-write lease across this re-scan (and
    // the replace on Unix). A guest that starts during the scan cannot
    // open the image for writing, so no writer can be stranded on the
    // old inode by the swap. If the lease cannot be acquired, a guest
    // may already have the image open — refuse instead of replacing.
    let _lease = match DiskLease::acquire(img) {
        Ok(lease) => lease,
        Err(e) => {
            remove_own_temp(&temp);
            return Err(format!(
                "cannot acquire exclusive handle on {} ({e}); a guest may have it open — \
                 shut every guest down before compacting; image untouched",
                img.display()
            ));
        }
    };
    let now_running = rescan();
    if !now_running.is_empty() {
        remove_own_temp(&temp);
        return Err(format!(
            "QEMU started during convert; image untouched — refusing to replace {} \
             while QEMU is running ({})",
            img.display(),
            now_running.join(", ")
        ));
    }
    // Windows: MoveFileExW(MOVEFILE_REPLACE_EXISTING) needs DELETE/WRITE
    // access to the destination, which our own deny-write share mask
    // refuses (even to ourselves). Release immediately before the swap:
    // the rescan ran under the lease, so no guest could open the image
    // for writing during it, and the residual exposure is only the few
    // instructions between here and the OS replace. On Unix flock does
    // not block rename, so the lease stays held through the replace.
    #[cfg(windows)]
    drop(_lease);
    if let Err(e) = replace_file(&temp, img) {
        remove_own_temp(&temp);
        return Err(format!(
            "could not replace {} with the compacted image ({e}); original left untouched",
            img.display()
        ));
    }
    let after = image_info(runner, img).ok();
    Ok(CompactOutcome {
        before,
        after,
        snapshots_dropped: tags,
        converted: true,
        temp,
    })
}

// ---------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------

const DISK_USAGE: &str = "\
zero-sail disk — qcow2 image inspection and offline compaction

USAGE:
  zero-sail disk info <img>
                             qemu-img info wrapped in Rust: virtual
                             size, host disk size, internal snapshots.
  zero-sail disk snapshots <img>
                             List internal snapshot tags
                             (qemu-img snapshot -l).
  zero-sail disk compact <img> [--force] [--dry-run]
                             Reclaim space: qemu-img convert -O qcow2
                             into a temp file beside the image, then
                             atomically replace it. Refuses while any
                             qemu-system process is running; --force
                             is needed outside images/ and to drop
                             internal snapshots (convert discards
                             them). --dry-run only checks + reports.

qemu-img comes from $ZERO_SAIL_QEMU_IMG, else the QEMU binary's sibling,
else PATH.
";

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

/// First non-flag argument after the action (`args[0]` is `disk`,
/// `args[1]` the action); the image path.
fn image_arg(args: &[String]) -> Option<&Path> {
    args.iter()
        .skip(2)
        .find(|a| !a.starts_with("--"))
        .map(Path::new)
}

fn print_sizes(label: &str, info: &ImgInfo) {
    let size = |v: Option<u64>| match v {
        Some(n) => format!("{} ({n} bytes)", format_bytes(n)),
        None => "unknown".to_string(),
    };
    println!(
        "  {label:<7} virtual {}  disk {}",
        size(info.virtual_size),
        size(info.disk_size)
    );
}

fn cmd_info(args: &[String]) -> ExitCode {
    let Some(img) = image_arg(args) else {
        eprintln!("disk info: image path required (`disk info <img>`)");
        return ExitCode::FAILURE;
    };
    let runner = QemuImg {
        path: locate_qemu_img(),
    };
    match image_info(&runner, img) {
        Ok(info) => {
            println!(
                "image:        {}",
                info.image.as_deref().unwrap_or(&img.display().to_string())
            );
            if let Some(format) = &info.format {
                println!("format:       {format}");
            }
            print_sizes("sizes", &info);
            println!(
                "snapshots:    {}",
                if info.snapshots.is_empty() {
                    "none".to_string()
                } else {
                    format!("{} ({})", info.snapshots.len(), info.snapshots.join(", "))
                }
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("disk info FAILED: {e}");
            ExitCode::FAILURE
        }
    }
}

fn cmd_snapshots(args: &[String]) -> ExitCode {
    let Some(img) = image_arg(args) else {
        eprintln!("disk snapshots: image path required (`disk snapshots <img>`)");
        return ExitCode::FAILURE;
    };
    let runner = QemuImg {
        path: locate_qemu_img(),
    };
    match snapshot_rows(&runner, img) {
        Ok(rows) if rows.is_empty() => {
            println!("{}: no internal snapshots", img.display());
            ExitCode::SUCCESS
        }
        Ok(rows) => {
            println!("internal snapshots of {}:", img.display());
            for row in rows {
                println!(
                    "  {:>3}  {:<24} {:>10}  {}",
                    row.id, row.tag, row.vm_size, row.date
                );
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("disk snapshots FAILED: {e}");
            ExitCode::FAILURE
        }
    }
}

fn cmd_compact(args: &[String]) -> ExitCode {
    let Some(img) = image_arg(args) else {
        eprintln!("disk compact: image path required (`disk compact <img> [--force] [--dry-run]`)");
        return ExitCode::FAILURE;
    };
    let force = has_flag(args, "--force");
    let dry_run = has_flag(args, "--dry-run");
    let running = running_qemu_processes();
    let runner = QemuImg {
        path: locate_qemu_img(),
    };
    match compact_image(
        img,
        &runner,
        &images_dir(),
        force,
        &running,
        &running_qemu_processes,
        dry_run,
    ) {
        Ok(outcome) => {
            println!(
                "{} {}",
                if dry_run {
                    "would compact"
                } else {
                    "compacted"
                },
                img.display()
            );
            print_sizes("before", &outcome.before);
            if let Some(after) = &outcome.after {
                print_sizes("after", after);
                if let (Some(before), Some(after)) = (outcome.before.disk_size, after.disk_size) {
                    if before > after {
                        println!(
                            "  reclaimed {} ({})",
                            format_bytes(before - after),
                            before - after
                        );
                    }
                }
            }
            if !outcome.snapshots_dropped.is_empty() {
                eprintln!(
                    "warning: dropping {} internal snapshot(s): {}",
                    outcome.snapshots_dropped.len(),
                    outcome.snapshots_dropped.join(", ")
                );
            }
            if dry_run {
                println!("  temp would be {}", outcome.temp.display());
                if let (Some(virtual_size), Some(disk_size)) =
                    (outcome.before.virtual_size, outcome.before.disk_size)
                {
                    if virtual_size > disk_size {
                        println!(
                            "  upper bound {} (virtual - allocated; real saving is smaller)",
                            format_bytes(virtual_size - disk_size)
                        );
                    }
                }
                println!("dry run: no changes written (rerun without --dry-run to compact)");
            } else if outcome.converted {
                println!("done: original replaced atomically, temp file renamed");
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("disk compact FAILED: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The `disk` subcommand: info | snapshots | compact
/// (`--help`/`-h`/`help` print the usage and succeed).
pub fn run_disk(args: &[String]) -> ExitCode {
    if has_flag(args, "--help") || has_flag(args, "-h") {
        print!("{DISK_USAGE}");
        return ExitCode::SUCCESS;
    }
    match args.get(1).map(|s| s.as_str()) {
        Some("info") => cmd_info(args),
        Some("snapshots") => cmd_snapshots(args),
        Some("compact") => cmd_compact(args),
        Some("help") => {
            print!("{DISK_USAGE}");
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!(
                "disk: unknown action {other:?} (expected info | snapshots | compact; \
                 `disk --help` for usage)"
            );
            ExitCode::FAILURE
        }
        None => {
            eprintln!(
                "disk: action required (info | snapshots | compact); \
                 `zero-sail help` for the full usage"
            );
            ExitCode::FAILURE
        }
    }
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;

    // -- fixtures -------------------------------------------------------

    const INFO_FIXTURE: &str = "\
image: images/bliss-data.qcow2
file format: qcow2
virtual size: 16 GiB (17179869184 bytes)
disk size: 512 MiB
cluster_size: 65536
Format specific information:
    compat: 1.1
    refcount bits: 16
    corrupt: false
";

    const INFO_WITH_SNAPSHOTS: &str = "\
image: images/bliss16-data.qcow2
file format: qcow2
virtual size: 16 GiB (17179869184 bytes)
disk size: 7.58 GiB (8139165696 bytes)
Snapshot list:
ID        TAG                     VM_SIZE    DATE       VM_CLOCK     ICOUNT
1         post-download           5.81 GiB   2026-12-11 19:12:58 00:00:00.000  0
2         login                   0 B        2026-12-12 10:00:00 00:00:00.000  0
";

    const SNAPSHOT_L_FIXTURE: &str = "\
Snapshot list:
ID        TAG                     VM_SIZE    DATE       VM_CLOCK     ICOUNT
1         post-download           5.81 GiB   2026-12-11 19:12:58 00:00:00.000  0
2         login                   0 B        2026-12-12 10:00:00 00:00:00.000  0
";

    // -- parsing --------------------------------------------------------

    #[test]
    fn parse_info_reads_sizes_and_format() {
        let info = parse_info(INFO_FIXTURE);
        assert_eq!(info.format.as_deref(), Some("qcow2"));
        assert_eq!(info.virtual_size, Some(17179869184));
        assert_eq!(info.disk_size, Some(512 * 1024 * 1024));
        assert!(info.snapshots.is_empty());
    }

    #[test]
    fn parse_info_reads_snapshot_section_and_exact_bytes() {
        let info = parse_info(INFO_WITH_SNAPSHOTS);
        assert_eq!(info.disk_size, Some(8139165696));
        assert_eq!(info.snapshots, vec!["post-download", "login"]);
    }

    #[test]
    fn parse_size_units_and_parenthesized_bytes() {
        assert_eq!(parse_size("0 B"), Some(0));
        assert_eq!(parse_size("512 MiB"), Some(512 * 1024 * 1024));
        assert_eq!(parse_size("16 GiB (17179869184 bytes)"), Some(17179869184));
        assert_eq!(
            parse_size("1.5 GiB"),
            Some((1.5 * 1024.0 * 1024.0 * 1024.0) as u64)
        );
        assert_eq!(parse_size("nonsense"), None);
        assert_eq!(parse_size("12 XB"), None);
    }

    #[test]
    fn parse_snapshot_list_rows() {
        let rows: Vec<SnapshotRow> = SNAPSHOT_L_FIXTURE
            .lines()
            .filter_map(parse_snapshot_row)
            .collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, 1);
        assert_eq!(rows[0].tag, "post-download");
        assert_eq!(rows[0].vm_size, "5.81 GiB");
        assert_eq!(rows[0].date, "2026-12-11 19:12:58");
        assert_eq!(rows[1].tag, "login");
        assert_eq!(rows[1].vm_size, "0 B");
        assert_eq!(
            parse_snapshot_tags(SNAPSHOT_L_FIXTURE),
            vec!["post-download", "login"]
        );
        assert!(parse_snapshot_tags("").is_empty());
        // Header rows and garbage are not snapshots.
        assert_eq!(parse_snapshot_row("ID  TAG  VM_SIZE  DATE"), None);
        assert_eq!(parse_snapshot_row("not a row"), None);
    }

    #[test]
    fn format_bytes_units() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1024), "1.00 KiB");
        assert_eq!(format_bytes(16 * 1024 * 1024 * 1024), "16.00 GiB");
    }

    // -- process / path / qemu-img resolution ---------------------------

    #[test]
    fn qemu_system_name_matching() {
        for name in [
            "qemu-system-x86_64.exe",
            "qemu-system-x86_64",
            "QEMU-SYSTEM-AARCH64",
            "C:\\qemu\\qemu-system-x86_64.exe",
        ] {
            assert!(is_qemu_system(name), "{name}");
        }
        for name in ["qemu-img.exe", "qemu-ga.exe", "notepad.exe", ""] {
            assert!(!is_qemu_system(name), "{name}");
        }
    }

    #[test]
    fn path_within_only_accepts_paths_inside_dir() {
        let dir = scratch_dir("within");
        let sub = dir.join("images");
        std::fs::create_dir_all(&sub).unwrap();
        let inside = sub.join("disk.qcow2");
        std::fs::write(&inside, b"x").unwrap();
        let outside = dir.join("other.qcow2");
        std::fs::write(&outside, b"x").unwrap();
        assert!(path_within(&inside, &sub));
        assert!(!path_within(&outside, &sub));
        assert!(!path_within(&sub, &sub), "the dir itself is not inside");
        assert!(!path_within(&inside.join("missing"), &sub));
        remove_scratch(&dir);
    }

    #[test]
    fn resolve_qemu_img_precedence() {
        // Explicit override wins over everything.
        assert_eq!(
            resolve_qemu_img(
                Some("C:/custom/qemu-img.exe"),
                Some(Path::new("C:/qemu/qemu-system-x86_64.exe"))
            ),
            PathBuf::from("C:/custom/qemu-img.exe")
        );
        // Empty override is ignored.
        let dir = scratch_dir("qemu-img-resolve");
        let qemu = dir.join("qemu-system-x86_64.exe");
        std::fs::write(&qemu, b"").unwrap();
        let img_name = if cfg!(windows) {
            "qemu-img.exe"
        } else {
            "qemu-img"
        };
        // No sibling: bare name (PATH).
        assert_eq!(resolve_qemu_img(None, Some(&qemu)), PathBuf::from(img_name));
        // Sibling present: it wins over PATH.
        let sibling = dir.join(img_name);
        std::fs::write(&sibling, b"").unwrap();
        assert_eq!(resolve_qemu_img(None, Some(&qemu)), sibling);
        remove_scratch(&dir);
    }

    // -- compaction -----------------------------------------------------

    struct FakeQemuImg {
        calls: RefCell<Vec<String>>,
        /// Successive `info` outputs (last one repeats).
        info: RefCell<VecDeque<String>>,
        snapshots: String,
        /// Convert result; on Err the fake leaves a partial temp behind.
        convert: Result<(), String>,
        write_temp: bool,
    }

    impl FakeQemuImg {
        fn new(info: &[&str], snapshots: &str) -> Self {
            Self {
                calls: RefCell::new(Vec::new()),
                info: RefCell::new(info.iter().map(|s| s.to_string()).collect()),
                snapshots: snapshots.to_string(),
                convert: Ok(()),
                write_temp: true,
            }
        }

        fn calls(&self) -> Vec<String> {
            self.calls.borrow().clone()
        }
    }

    impl QemuImgRunner for FakeQemuImg {
        fn run(&self, args: &[&str], _timeout: Duration) -> Result<String, String> {
            self.calls.borrow_mut().push(args.join(" "));
            match args[0] {
                "info" => {
                    let mut info = self.info.borrow_mut();
                    if info.len() > 1 {
                        Ok(info.pop_front().unwrap())
                    } else {
                        Ok(info.front().cloned().unwrap_or_default())
                    }
                }
                "snapshot" => Ok(self.snapshots.clone()),
                "convert" => {
                    // convert -O qcow2 <img> <tmp>
                    let temp = PathBuf::from(args[4]);
                    if self.write_temp {
                        std::fs::write(&temp, b"compacted").unwrap();
                    }
                    match &self.convert {
                        Ok(()) => Ok(String::new()),
                        Err(e) => Err(e.clone()),
                    }
                }
                other => Err(format!("unexpected qemu-img action {other}")),
            }
        }
    }

    /// images/<name> with the given content; returns (scratch root, image).
    fn scratch_image(tag: &str, name: &str, content: &[u8]) -> (PathBuf, PathBuf) {
        let root = scratch_dir(tag);
        let images = root.join("images");
        std::fs::create_dir_all(&images).unwrap();
        let img = images.join(name);
        std::fs::write(&img, content).unwrap();
        (root, img)
    }

    fn temp_leftovers(dir: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .map(|n| n.to_string_lossy().contains(".compact-"))
                    .unwrap_or(false)
            })
            .collect()
    }

    #[test]
    fn compact_refuses_missing_image() {
        let dir = scratch_dir("missing");
        let fake = FakeQemuImg::new(&[INFO_FIXTURE], "");
        let err = compact_image(
            &dir.join("nope.qcow2"),
            &fake,
            &dir,
            false,
            &[],
            &|| vec![],
            false,
        )
        .unwrap_err();
        assert!(err.contains("does not exist"), "{err}");
        assert!(fake.calls().is_empty());
        remove_scratch(&dir);
    }

    #[test]
    fn compact_refuses_while_qemu_running() {
        let (root, img) = scratch_image("running", "disk.qcow2", b"original");
        let fake = FakeQemuImg::new(&[INFO_FIXTURE], "");
        let err = compact_image(
            &img,
            &fake,
            &root.join("images"),
            false,
            &["qemu-system-x86_64.exe".to_string()],
            &|| vec!["must not be consulted".to_string()],
            false,
        )
        .unwrap_err();
        assert!(err.contains("QEMU is running"), "{err}");
        assert!(
            fake.calls().is_empty(),
            "no qemu-img call before the refusal"
        );
        assert_eq!(std::fs::read(&img).unwrap(), b"original");
        remove_scratch(&root);
    }

    #[test]
    fn compact_refuses_outside_images_dir_without_force() {
        let root = scratch_dir("outside");
        let images = root.join("images");
        std::fs::create_dir_all(&images).unwrap();
        let img = root.join("elsewhere.qcow2");
        std::fs::write(&img, b"original").unwrap();
        let fake = FakeQemuImg::new(&[INFO_FIXTURE, INFO_FIXTURE], "");
        let err = compact_image(&img, &fake, &images, false, &[], &|| vec![], false).unwrap_err();
        assert!(err.contains("outside the images dir"), "{err}");
        assert!(fake.calls().is_empty());
        // --force bypasses the location check (fake convert succeeds).
        let outcome = compact_image(&img, &fake, &images, true, &[], &|| vec![], false).unwrap();
        assert!(outcome.converted);
        assert_eq!(std::fs::read(&img).unwrap(), b"compacted");
        remove_scratch(&root);
    }

    #[test]
    fn compact_refuses_snapshots_without_force() {
        let (root, img) = scratch_image("snapshots", "disk.qcow2", b"original");
        let fake = FakeQemuImg::new(&[INFO_FIXTURE, INFO_FIXTURE], SNAPSHOT_L_FIXTURE);
        let err = compact_image(
            &img,
            &fake,
            &root.join("images"),
            false,
            &[],
            &|| vec![],
            false,
        )
        .unwrap_err();
        assert!(err.contains("internal snapshot"), "{err}");
        assert!(err.contains("DROPS"), "{err}");
        // Only the snapshot listing ran; no convert, no info, no temp.
        assert_eq!(fake.calls().len(), 1, "calls: {:?}", fake.calls());
        assert_eq!(std::fs::read(&img).unwrap(), b"original");
        assert!(temp_leftovers(img.parent().unwrap()).is_empty());

        // --force proceeds and reports the dropped tags.
        let outcome = compact_image(
            &img,
            &fake,
            &root.join("images"),
            true,
            &[],
            &|| vec![],
            false,
        )
        .unwrap();
        assert_eq!(outcome.snapshots_dropped, vec!["post-download", "login"]);
        assert_eq!(std::fs::read(&img).unwrap(), b"compacted");
        assert!(temp_leftovers(img.parent().unwrap()).is_empty());
        remove_scratch(&root);
    }

    #[test]
    fn compact_cleans_temp_on_convert_failure() {
        let (root, img) = scratch_image("convert-fail", "disk.qcow2", b"original");
        let mut fake = FakeQemuImg::new(&[INFO_FIXTURE], "");
        fake.convert = Err("qemu-img convert failed (simulated)".to_string());
        fake.write_temp = true; // leaves a partial temp behind
        let err = compact_image(
            &img,
            &fake,
            &root.join("images"),
            false,
            &[],
            &|| vec![],
            false,
        )
        .unwrap_err();
        assert!(err.contains("left untouched"), "{err}");
        assert_eq!(
            std::fs::read(&img).unwrap(),
            b"original",
            "original never touched"
        );
        assert!(
            temp_leftovers(img.parent().unwrap()).is_empty(),
            "temp cleaned up: {:?}",
            temp_leftovers(img.parent().unwrap())
        );
        remove_scratch(&root);
    }

    #[test]
    fn compact_success_replaces_image_and_reports_sizes() {
        let (root, img) = scratch_image("success", "disk.qcow2", b"original");
        let after = "\
image: images/disk.qcow2
file format: qcow2
virtual size: 16 GiB (17179869184 bytes)
disk size: 128 MiB
";
        let fake = FakeQemuImg::new(&[INFO_FIXTURE, after], "");
        let outcome = compact_image(
            &img,
            &fake,
            &root.join("images"),
            false,
            &[],
            &|| vec![],
            false,
        )
        .unwrap();
        assert!(outcome.converted);
        assert_eq!(outcome.before.disk_size, Some(512 * 1024 * 1024));
        assert_eq!(
            outcome.after.as_ref().unwrap().disk_size,
            Some(128 * 1024 * 1024)
        );
        let calls = fake.calls();
        assert!(
            calls.iter().any(|c| c.starts_with("convert -O qcow2 ")),
            "calls: {calls:?}"
        );
        assert_eq!(std::fs::read(&img).unwrap(), b"compacted");
        assert!(temp_leftovers(img.parent().unwrap()).is_empty());
        remove_scratch(&root);
    }

    #[test]
    fn compact_aborts_when_qemu_starts_during_convert() {
        // P2-08 Phase A: the entry scan saw no QEMU (`&[]` below) but a
        // guest started during the (fake) convert. The pre-replace
        // rescan must abort, name the process, leave the original bytes
        // intact, and clean the temp — modeled on the convert-failure
        // cleanup test above. Stateful rescan: [] at entry (the injected
        // running_qemu), ["qemu-system…"] when re-scanned after convert.
        let (root, img) = scratch_image("rescan", "disk.qcow2", b"original");
        let fake = FakeQemuImg::new(&[INFO_FIXTURE], "");
        let rescans = RefCell::new(0usize);
        let rescan = || {
            *rescans.borrow_mut() += 1;
            vec!["qemu-system-x86_64.exe".to_string()]
        };
        let err = compact_image(
            &img,
            &fake,
            &root.join("images"),
            false,
            &[],
            &rescan,
            false,
        )
        .unwrap_err();
        assert!(err.contains("started during convert"), "{err}");
        assert!(err.contains("qemu-system-x86_64.exe"), "{err}");
        assert_eq!(*rescans.borrow(), 1, "rescanned exactly once, pre-replace");
        assert!(
            fake.calls()
                .iter()
                .any(|c| c.starts_with("convert -O qcow2 ")),
            "convert ran before the abort: {:?}",
            fake.calls()
        );
        assert_eq!(
            std::fs::read(&img).unwrap(),
            b"original",
            "original never touched"
        );
        assert!(
            temp_leftovers(img.parent().unwrap()).is_empty(),
            "temp cleaned up: {:?}",
            temp_leftovers(img.parent().unwrap())
        );
        remove_scratch(&root);
    }

    #[test]
    fn compact_refuses_when_image_is_exclusively_leased() {
        // F-05: if another holder already owns the deny-write lease
        // (a guest that got there first), compaction must refuse and
        // leave the original image untouched. Works on both platforms:
        // the lease uses Windows share modes / Unix flock respectively.
        let (root, img) = scratch_image("leased", "disk.qcow2", b"original");
        let held = DiskLease::acquire(&img).unwrap();
        let fake = FakeQemuImg::new(&[INFO_FIXTURE], "");
        let err = compact_image(
            &img,
            &fake,
            &root.join("images"),
            false,
            &[],
            &|| vec![],
            false,
        )
        .unwrap_err();
        drop(held);
        assert!(err.contains("exclusive handle"), "{err}");
        assert_eq!(std::fs::read(&img).unwrap(), b"original");
        assert!(temp_leftovers(img.parent().unwrap()).is_empty());
        remove_scratch(&root);
    }

    #[cfg(windows)]
    #[test]
    fn compact_refuses_when_plain_write_handle_is_held() {
        // A normal Rust write handle carries FILE_SHARE_READ|WRITE|DELETE;
        // our FILE_SHARE_DELETE lease cannot coexist with it on Windows
        // (error 32), so a guest holding the image is detected directly.
        let (root, img) = scratch_image("write-held", "disk.qcow2", b"original");
        let held = std::fs::OpenOptions::new().write(true).open(&img).unwrap();
        let fake = FakeQemuImg::new(&[INFO_FIXTURE], "");
        let err = compact_image(
            &img,
            &fake,
            &root.join("images"),
            false,
            &[],
            &|| vec![],
            false,
        )
        .unwrap_err();
        drop(held);
        assert!(err.contains("exclusive handle"), "{err}");
        assert_eq!(std::fs::read(&img).unwrap(), b"original");
        remove_scratch(&root);
    }

    #[test]
    fn compact_dry_run_writes_nothing() {
        let (root, img) = scratch_image("dry-run", "disk.qcow2", b"original");
        let fake = FakeQemuImg::new(&[INFO_FIXTURE], "");
        let rescans = RefCell::new(0usize);
        let rescan = || {
            *rescans.borrow_mut() += 1;
            vec!["qemu-system-x86_64.exe".to_string()]
        };
        let outcome =
            compact_image(&img, &fake, &root.join("images"), false, &[], &rescan, true).unwrap();
        assert_eq!(
            *rescans.borrow(),
            0,
            "dry run returns before convert, so it never rescans"
        );
        assert!(!outcome.converted);
        assert!(outcome.after.is_none());
        assert!(
            fake.calls().iter().all(|c| !c.starts_with("convert")),
            "calls: {:?}",
            fake.calls()
        );
        assert_eq!(std::fs::read(&img).unwrap(), b"original");
        assert!(!outcome.temp.exists());
        remove_scratch(&root);
    }

    #[test]
    fn replace_file_overwrites_existing_destination() {
        let dir = scratch_dir("replace");
        let src = dir.join("src.tmp");
        let dst = dir.join("dst.qcow2");
        std::fs::write(&src, b"new").unwrap();
        std::fs::write(&dst, b"old").unwrap();
        replace_file(&src, &dst).unwrap();
        assert_eq!(std::fs::read(&dst).unwrap(), b"new");
        assert!(!src.exists());
        remove_scratch(&dir);
    }

    // -- scratch dirs (target/, gitignored, same convention as launcher) --

    fn scratch_dir(tag: &str) -> PathBuf {
        let dir =
            PathBuf::from("target").join(format!("disk-scratch-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn remove_scratch(dir: &Path) {
        let _ = std::fs::remove_dir_all(dir);
    }
}
