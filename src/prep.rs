//! Guest-image preparation so first-run prep no longer needs Python.
//!
//! ISO flows (`prep [--guest ...]`), what the original host scripts did,
//! kept identical:
//! - download the guest ISO into `images/` (SourceForge; Houdini 9 sfs
//!   for Android-x86),
//! - reuse an already-downloaded file when its size matches, re-download
//!   on `--force` or a size mismatch (idempotent re-runs),
//! - verify the Bliss ISO's pinned SHA-256 (Android-x86 9.0-r2 pins only
//!   the size, exactly like the script),
//! - extract `kernel` + `initrd.img` from the ISO root into
//!   `images/<guest>/` for the direct-kernel boot layout.
//!
//! The one implementation change: the original scripts shelled out to
//! `tar` for ISO9660 extraction; here a minimal ISO9660 reader does it
//! in-process (no external tar, no Python). Only the primary volume
//! descriptor is read (no Joliet/Rock Ridge): the root entries are
//! matched case-insensitively after stripping the `;1` version suffix,
//! which covers the Android-x86/Bliss root names (`kernel`,
//! `initrd.img`).
//!
//! `prep linux-smoke` fetches the Alpine `linux-virt` kernel APK and a static
//! BusyBox, extracts kernel/config/sd_mod.ko plus the formatter's e2fsprogs
//! payload, checks the kernel config, and builds the deterministic
//! `images/initramfs-busybox.cpio.gz` used by `boot-linux` AND the one-shot
//! Android data-disk formatter (`zero-sail-format-data` on the cmdline).
//!
//! `prep strace-guest` fetches the in-guest diagnostic tools (strace,
//! eu-stack and their shared libraries) into `images/strace-guest/`.
//!
//! Downloads go through the reqwest client below (no external downloader);
//! everything else - gzip member iteration, tar parsing, APK member
//! extraction, cpio newc generation, gzip compression, SHA-256 - is Rust.
//! Caching matches the originals: `images/cache/` is reused unless
//! `--force` (linux-smoke only; the strace flow had no --force).

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use crate::hashing::sha256_short;

// ---------------------------------------------------------------------
// Pinned specs (mirrors the two ISO scripts)
// ---------------------------------------------------------------------

/// Android-x86 9.0-r2 ISO (SourceForge), the same pinned URL as before.
pub(crate) const ANDROID_ISO_URL: &str =
    "https://downloads.sourceforge.net/project/android-x86/Release%209.0/android-x86_64-9.0-r2.iso";
pub(crate) const ANDROID_ISO_NAME: &str = "android-x86_64-9.0-r2.iso";
/// Bytes, per SourceForge Content-Length.
pub(crate) const ANDROID_ISO_SIZE: u64 = 965_738_496;

/// Intel Houdini 9 translator squashfs for ARM32 apps on x86. The
/// 9.0-r2 ISO does not bundle it (0-byte placeholder + a guest service
/// looping on houdini9_y.sfs), so the prep script fetches it separately
/// and the harness pushes it into the guest, where it is loaded as the
/// ARM native-bridge translator.
///
/// Fetched over HTTPS, never plain HTTP: a network MITM must not be
/// able to substitute the file that gets loaded in the guest. The
/// upstream host's certificate does not currently name
/// dl.android-x86.org (its SANs are dl.ddscentral.org et al.) and its
/// redirect downgrades to HTTP, so a verified fetch may fail closed
/// until upstream fixes its certificate — that is deliberate; do not
/// fall back to HTTP. Follow-up: pin a known-good SHA-256 for this
/// artifact from a trusted out-of-band copy (none exists in this
/// repo/docs today) and verify it like the Bliss ISOs; until then
/// HTTPS plus the exact-size hard check in `verify_houdini_len` are
/// the integrity controls. The prep client sets `https_only(true)`, so
/// this documented no-HTTP-downgrade policy is enforced at the redirect
/// layer: an HTTPS->HTTP redirect fails closed instead of being followed.
pub(crate) const HOUDINI_URL: &str = "https://dl.android-x86.org/houdini.php?v=9_y";
pub(crate) const HOUDINI_NAME: &str = "houdini9_y.sfs";
pub(crate) const HOUDINI_SIZE: u64 = 48_119_808;

/// One ISO variant: where it downloads from, what it is called, its
/// pinned size/sha256, and the `images/<subdir>/` the kernel+initrd land
/// in. Mirrors the Bliss `VARIANTS` table and the Android
/// constants above.
#[derive(Debug, Clone, Copy)]
pub(crate) struct IsoSpec {
    /// Guest profile this variant prepares ("android-x86"/"bliss"/"bliss16").
    pub(crate) guest: &'static str,
    pub(crate) url: &'static str,
    pub(crate) iso_name: &'static str,
    pub(crate) size: u64,
    /// Pinned full sha256, when the script pins one (Bliss only).
    pub(crate) sha256: Option<&'static str>,
    /// `images/<out_subdir>/` for kernel + initrd.img.
    pub(crate) out_subdir: &'static str,
}

pub(crate) fn android_spec() -> IsoSpec {
    IsoSpec {
        guest: "android-x86",
        url: ANDROID_ISO_URL,
        iso_name: ANDROID_ISO_NAME,
        size: ANDROID_ISO_SIZE,
        sha256: None,
        out_subdir: "android-x86",
    }
}

/// BlissOS variant by major version ("15" default, "16"), same table as
/// the original `VARIANTS`.
pub(crate) fn bliss_variant(version: &str) -> Option<IsoSpec> {
    match version {
        "15" => Some(IsoSpec {
            guest: "bliss",
            url: "https://sourceforge.net/projects/blissos-x86/files/Official/BlissOS15/Gapps/Generic/Bliss-v15.9.2-x86_64-OFFICIAL-gapps-20241012.iso/download",
            iso_name: "bliss-v15.9.2.iso",
            size: 2_078_277_632,
            sha256: Some("0d95b2d15a2c5e24b5fb21d068780ee6061213b45dd7dd8550f6bafc096ec713"),
            out_subdir: "bliss",
        }),
        "16" => Some(IsoSpec {
            guest: "bliss16",
            url: "https://sourceforge.net/projects/blissos-x86/files/Official/BlissOS16/Gapps/Generic/Bliss-v16.9.7-x86_64-OFFICIAL-gapps-20241011.iso/download",
            iso_name: "bliss16-v16.9.7.iso",
            size: 2_429_550_592,
            sha256: Some("17137711fb42236640ac6fe4421fcb3bd15710065fcf75c20807c018f42e3751"),
            out_subdir: "bliss16",
        }),
        _ => None,
    }
}

/// Paths a spec prepares under `images/` (cwd-relative like every other
/// `images/...` path in the repo; see docs/packaging.md §2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GuestPaths {
    pub(crate) iso: PathBuf,
    pub(crate) out_dir: PathBuf,
    pub(crate) kernel: PathBuf,
    pub(crate) initrd: PathBuf,
}

pub(crate) fn guest_paths(spec: &IsoSpec) -> GuestPaths {
    let images = PathBuf::from("images");
    let out_dir = images.join(spec.out_subdir);
    GuestPaths {
        iso: images.join(spec.iso_name),
        kernel: out_dir.join("kernel"),
        initrd: out_dir.join("initrd.img"),
        out_dir,
    }
}

// ---------------------------------------------------------------------
// linux-smoke / strace-guest pinned specs (mirrors the originals)
// ---------------------------------------------------------------------

pub const ALPINE_REPO: &str = "https://dl-cdn.alpinelinux.org/alpine/v3.21/main/x86_64";
pub const BUSYBOX_URL: &str =
    "https://busybox.net/downloads/binaries/1.35.0-x86_64-linux-musl/busybox";
pub const MARKER: &str = "ZERO-SAIL-GUEST-MARKER-OK";

/// Shell /init of the tiny initramfs: serial-console sentinel for
/// `boot-linux`, plus the one-shot data-disk formatter branch. Kept as the
/// fallback until a boot test proves the Rust port (`tools/prep-init`).
pub const INIT_SCRIPT: &[u8] = include_bytes!("prep-init.sh");

/// The Rust PID-1 port of the same /init, embedded when `build.rs` found
/// the cross-built guest binary (`$ZERO_SAIL_PREP_INIT` or
/// `tools/prep-init/target/x86_64-unknown-linux-musl/release/prep-init`).
#[cfg(prep_init_rust)]
pub const INIT_BINARY: Option<&[u8]> = Some(include_bytes!(env!("ZERO_SAIL_PREP_INIT_BIN")));
#[cfg(not(prep_init_rust))]
pub const INIT_BINARY: Option<&[u8]> = None;

/// What lands in the initramfs as /init: the Rust port when it was built,
/// else the shell script.
pub fn init_image() -> &'static [u8] {
    match INIT_BINARY {
        Some(binary) => binary,
        None => INIT_SCRIPT,
    }
}

/// Kernel config options the boot/format initramfs requires (built in).
pub const REQUIRED_KERNEL_CONFIG: &[&str] = &[
    "CONFIG_SERIAL_8250=y",
    "CONFIG_SERIAL_8250_CONSOLE=y",
    "CONFIG_BLK_DEV_INITRD=y",
    "CONFIG_RD_GZIP=y",
    "CONFIG_ACPI=y",
];

/// Formatter payload packages: (apk, member prefixes) - mke2fs + its libs.
pub const FORMATTER_PLAN: &[(&str, &[&str])] = &[
    ("e2fsprogs", &["sbin/mke2fs", "usr/sbin/mke2fs"]),
    (
        "e2fsprogs-libs",
        &[
            "usr/lib/libext2fs.so",
            "usr/lib/libe2p.so",
            "usr/lib/libss.so",
        ],
    ),
    ("libblkid", &["usr/lib/libblkid.so.1"]),
    (
        "libmount",
        &["usr/lib/libmount.so.1", "usr/lib/libsmartcols.so.1"],
    ),
    ("libuuid", &["usr/lib/libuuid.so.1"]),
    ("libcom_err", &["usr/lib/libcom_err.so.2"]),
    ("libeconf", &["usr/lib/libeconf.so.0"]),
    (
        "musl",
        &["lib/ld-musl-x86_64.so.1", "lib/libc.musl-x86_64.so.1"],
    ),
];

/// In-guest diagnostic tools: (apk, member prefixes), same as the Python PLAN.
pub const STRACE_PLAN: &[(&str, &[&str])] = &[
    ("strace", &["usr/bin/strace"]),
    ("elfutils", &["usr/bin/eu-stack"]),
    ("musl", &["lib/ld-musl", "lib/libc.musl"]),
    ("libdw", &["usr/lib/libdw.so.1"]),
    ("libelf", &["usr/lib/libelf.so.1"]),
    ("libasm", &["usr/lib/libasm.so.1"]),
    ("libstdc++", &["usr/lib/libstdc++.so.6"]),
    ("libgcc", &["usr/lib/libgcc_s.so.1"]),
    ("musl-fts", &["usr/lib/libfts.so.0"]),
    ("zlib", &["usr/lib/libz.so.1"]),
    ("xz-libs", &["usr/lib/liblzma.so.5"]),
    ("libbz2", &["usr/lib/libbz2.so.1"]),
    ("zstd-libs", &["usr/lib/libzstd.so.1"]),
];

// ---------------------------------------------------------------------
// Hashing / checksum helpers
// ---------------------------------------------------------------------

/// Lowercase hex of a digest (matching Python's `hashlib.hexdigest()`).
fn hex_lower(digest: &[u8]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Streaming sha256 of a file (ISOs are multi-GB).
pub(crate) fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex_lower(&h.finalize()))
}

/// Normalize a pinned sha256 string: trimmed, lowercase, 64 hex chars.
/// `Err` on anything malformed (a pinned constant that is not a sha256
/// must fail loudly, not silently skip verification).
pub(crate) fn normalize_sha256(s: &str) -> Result<String, String> {
    let t = s.trim().to_ascii_lowercase();
    if t.len() != 64 || !t.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("not a sha256 hex digest: {s:?}"));
    }
    Ok(t)
}

/// Compare an already-computed digest against a pinned sha256 (hex is
/// case-insensitive); `Err` names both values on mismatch.
pub(crate) fn check_sha256(actual: &str, expected: &str) -> Result<(), String> {
    let want = normalize_sha256(expected)?;
    let got = actual.trim().to_ascii_lowercase();
    if got != want {
        return Err(format!(
            "sha256 mismatch:\n  got      {got}\n  expected {want}"
        ));
    }
    Ok(())
}

fn short_sha(sha: &str) -> &str {
    &sha[..sha.len().min(16)]
}

// ---------------------------------------------------------------------
// Download / cache
// ---------------------------------------------------------------------

fn file_len(path: &Path) -> Option<u64> {
    fs::metadata(path).ok().map(|m| m.len())
}

type VerifyFn<'a> = dyn Fn(&Path) -> Result<(), String> + 'a;

/// `<dest>.part` staging path: downloads land here and are renamed into
/// place only after size/checksum verification, so a failed transfer can
/// never clobber an existing good file.
fn part_path(dest: &Path) -> PathBuf {
    let mut os = dest.as_os_str().to_owned();
    os.push(".part");
    PathBuf::from(os)
}

/// Hard caps for prep transfers and decompression (P2-02): a hostile or
/// broken server/mirror must never be able to fill the disk or memory
/// without bound. The download cap sits above the largest pinned ISO
/// (2.43 GB); the gzip caps bound APK/APKINDEX decompression while it
/// streams, before the bytes are trusted.
const MAX_PREP_DOWNLOAD_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const MAX_FETCH_BYTES: u64 = 8 * 1024 * 1024;
const MAX_GZIP_MEMBER_BYTES: u64 = 128 * 1024 * 1024;
const MAX_GZIP_TOTAL_BYTES: u64 = 512 * 1024 * 1024;

fn backup_path(dest: &Path) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut os = dest.as_os_str().to_owned();
    os.push(format!(".bak-{}-{nanos}", std::process::id()));
    PathBuf::from(os)
}

/// Replace `dest` with the staged file `part` without ever deleting a
/// good `dest` first (P2-11): when `dest` exists it is renamed aside to
/// a unique backup name, `part` takes its place, and the backup is
/// removed only after the new file is in place. If placing `part`
/// fails, the backup is renamed back and the error says so only when
/// that restore actually succeeded.
fn replace_via_backup(part: &Path, dest: &Path) -> Result<(), String> {
    if !dest.exists() {
        return fs::rename(part, dest)
            .map_err(|e| format!("cannot move {} -> {}: {e}", part.display(), dest.display()));
    }
    let backup = backup_path(dest);
    fs::rename(dest, &backup).map_err(|e| {
        format!(
            "cannot set aside {} -> {}: {e}",
            dest.display(),
            backup.display()
        )
    })?;
    match fs::rename(part, dest) {
        Ok(()) => {
            let _ = fs::remove_file(&backup);
            Ok(())
        }
        Err(e) => match fs::rename(&backup, dest) {
            Ok(()) => Err(format!(
                "cannot move {} -> {}: {e}; the original {} was restored \
                 (its backup was renamed back)",
                part.display(),
                dest.display(),
                dest.display()
            )),
            Err(restore_e) => Err(format!(
                "cannot move {} -> {}: {e}; restoring the original from {} \
                 also failed ({restore_e}); rename {} to {} manually",
                part.display(),
                dest.display(),
                backup.display(),
                backup.display(),
                dest.display()
            )),
        },
    }
}

fn ensure_within_cap(len: u64, cap: u64, what: &str) -> Result<(), String> {
    if len > cap {
        Err(format!(
            "{what} exceeds the {cap}-byte limit ({len} bytes read); \
             refusing to continue"
        ))
    } else {
        Ok(())
    }
}

/// Read `reader` to the end, hard-failing as soon as more than `cap`
/// bytes arrive (reads at most `cap + 1`, so the cap breach itself is
/// detected without ever buffering an unbounded stream).
fn read_capped<R: Read>(mut reader: R, cap: u64, what: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    reader
        .by_ref()
        .take(cap.saturating_add(1))
        .read_to_end(&mut out)
        .map_err(|e| format!("{what}: read failed: {e}"))?;
    ensure_within_cap(out.len() as u64, cap, what)?;
    Ok(out)
}

/// Idempotent cache rule shared by the ISO and the Houdini sfs: reuse
/// `dest` when it already has `expected_size` bytes; `--force` or a size
/// mismatch re-downloads. The new bytes go to `dest.part`; after the
/// exact-size check (and the optional `verify` checksum closure) pass,
/// the part file is renamed over `dest`. A size mismatch — an empty
/// download included — is always a hard error, never a warning. The old
/// file is kept on any failure. Returns `true` when the existing file
/// was reused. The downloader and verifier are injected so unit tests
/// never touch the network.
pub(crate) fn reuse_or_download<F>(
    dest: &Path,
    expected_size: u64,
    force: bool,
    mut download: F,
    verify: Option<&VerifyFn<'_>>,
) -> Result<bool, String>
where
    F: FnMut(&Path) -> Result<(), String>,
{
    if dest.exists() {
        let len = file_len(dest).unwrap_or(0);
        if !force && len == expected_size {
            return Ok(true);
        }
        if force {
            println!("--force: re-downloading {}", dest.display());
        } else {
            println!(
                "size mismatch for {} ({len} != {expected_size}); re-downloading",
                dest.display()
            );
        }
    }
    let part = part_path(dest);
    if part.exists() {
        fs::remove_file(&part)
            .map_err(|e| format!("cannot remove stale {}: {e}", part.display()))?;
    }
    let result = (|| -> Result<(), String> {
        download(&part)?;
        let len = file_len(&part).unwrap_or(0);
        if len != expected_size {
            return Err(format!(
                "downloaded size {len} != expected {expected_size} ({})",
                dest.display()
            ));
        }
        if let Some(v) = verify {
            v(&part)?;
        }
        Ok(())
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(&part);
        return Err(e);
    }
    replace_via_backup(&part, dest).map_err(|e| {
        let _ = fs::remove_file(&part);
        format!("{e} (is the ISO in use by QEMU?)")
    })?;
    Ok(false)
}

/// HTTP client for prep downloads: user agent like the scripts, a connect
/// timeout, and a per-read (idle) timeout so a stalled mirror cannot hang a
/// multi-GB download forever. No total timeout: a slow but healthy
/// download must be allowed to finish. `https_only(true)` enforces the
/// documented HTTPS-only policy (see `HOUDINI_URL`): redirects to plain
/// `http://` fail closed rather than being followed.
fn http_client(user_agent: &str) -> Result<reqwest::blocking::Client, String> {
    // `read_timeout` is only exposed on the async builder; the blocking
    // builder is constructed from it (reqwest 0.12 `From` impl), which
    // carries `https_only` through as well.
    let builder = reqwest::Client::builder()
        .user_agent(user_agent)
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(120))
        // Fail closed on HTTPS->HTTP downgrade redirects (documented policy).
        .https_only(true);
    reqwest::blocking::ClientBuilder::from(builder)
        .build()
        .map_err(|e| format!("cannot build HTTP client: {e}"))
}

/// Download `url` to `dest` (displaying `display`, the final path) with
/// the scripts' user agent. Streams to disk and prints a progress line
/// every ~100 MB.
fn download(url: &str, dest: &Path, display: &Path, user_agent: &str) -> Result<(), String> {
    let client = http_client(user_agent)?;
    download_with(&client, url, dest, display)
}

/// The HTTP part of `download`, split out so tests can drive it against a
/// localhost `TcpListener` with a no-proxy client.
fn download_with(
    client: &reqwest::blocking::Client,
    url: &str,
    dest: &Path,
    display: &Path,
) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    println!(
        "downloading {url}\n  -> {} (via reqwest)",
        display.display()
    );
    let mut resp = client
        .get(url)
        .send()
        .map_err(|e| format!("download {url} failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("download {url} failed: HTTP {}", resp.status()));
    }
    let mut out =
        File::create(dest).map_err(|e| format!("cannot create {}: {e}", dest.display()))?;
    let mut buf = vec![0u8; 1024 * 1024];
    let mut done: u64 = 0;
    let mut next_report: u64 = 100 * 1000 * 1000;
    loop {
        let n = resp
            .read(&mut buf)
            .map_err(|e| format!("download {url} read failed: {e}"))?;
        if n == 0 {
            break;
        }
        done += n as u64;
        ensure_within_cap(done, MAX_PREP_DOWNLOAD_BYTES, &format!("download {url}"))?;
        out.write_all(&buf[..n])
            .map_err(|e| format!("cannot write {}: {e}", dest.display()))?;
        if done >= next_report {
            println!("  {} MB", done / 1_000_000);
            next_report += 100 * 1000 * 1000;
        }
    }
    out.flush()
        .map_err(|e| format!("cannot write {}: {e}", dest.display()))?;
    println!("  {} bytes", done);
    Ok(())
}

/// Download `url` to `dest` through the shared reqwest client, staging in
/// `<dest>.part` and renaming only after a non-empty transfer: an
/// interrupted/stalled download can never be mistaken for a cache hit.
fn download_staged(url: &str, dest: &Path) -> Result<(), String> {
    let part = part_path(dest);
    let _ = fs::remove_file(&part);
    download(url, &part, dest, "zero-sail-prep")?;
    let len = file_len(&part).unwrap_or(0);
    if len == 0 {
        let _ = fs::remove_file(&part);
        return Err(format!("download wrote no data for {url}"));
    }
    // Swap via backup-rename, never delete-then-rename: a failed
    // rename restores the previously-good dest (P2-11).
    replace_via_backup(&part, dest).inspect_err(|_| {
        let _ = fs::remove_file(&part);
    })
}

/// Download to `dest` unless it is already a non-empty cache file
/// (`force` re-downloads), mirroring the Python `download()`.
pub fn download_cached(url: &str, dest: &Path, force: bool) -> Result<PathBuf, String> {
    if !force {
        if let Ok(meta) = fs::metadata(dest) {
            if meta.len() > 0 {
                println!("cache hit: {} ({} bytes)", dest.display(), meta.len());
                return Ok(dest.to_path_buf());
            }
        }
    }
    // `--force` re-downloads into the .part stage; the good cache file
    // is only replaced once the new download verifies non-empty
    // (`download_staged` swaps via backup-rename, P2-11).
    println!("downloading {url} -> {}", dest.display());
    download_staged(url, dest)?;
    let len = file_len(dest).unwrap_or(0);
    println!("  {len} bytes");
    Ok(dest.to_path_buf())
}

/// Fresh download read into memory (APKINDEX and other small metadata).
fn fetch_bytes(url: &str) -> Result<Vec<u8>, String> {
    let client = http_client("zero-sail-prep")?;
    let mut resp = client
        .get(url)
        .send()
        .map_err(|e| format!("fetch {url} failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("fetch {url} failed: HTTP {}", resp.status()));
    }
    read_capped(&mut resp, MAX_FETCH_BYTES, &format!("fetch {url}"))
}

/// Fetch and parse `APKINDEX.tar.gz` from an Alpine repo into index text.
pub fn fetch_apkindex(repo: &str) -> Result<String, String> {
    let url = format!("{repo}/APKINDEX.tar.gz");
    println!("fetching Alpine APKINDEX from {url} ...");
    let data = fetch_bytes(&url)?;
    for chunk in gzip_members(&data)? {
        for m in tar_members(&chunk) {
            if m.name == "APKINDEX" && !m.symlink {
                return Ok(String::from_utf8_lossy(&m.data).into_owned());
            }
        }
    }
    Err("APKINDEX not found in APKINDEX.tar.gz".to_string())
}

/// Hard integrity check for a fetched APK against its APKINDEX size
/// (P2-02): when the index pins a size, a mismatch is fatal — the same
/// strict contract as `reuse_or_download` — never a warning. A size of
/// 0 means the index did not pin one and the check is skipped.
fn check_apk_len(name: &str, actual: u64, expected: u64) -> Result<(), String> {
    if expected > 0 && actual != expected {
        return Err(format!(
            "apk size {actual} != APKINDEX size {expected} for {name}; \
             refusing to continue (re-run with --force to re-download)"
        ));
    }
    Ok(())
}

/// Per-run prep context: cache dir, force flag, memoized APKINDEX (the
/// Python's module-level `_APKINDEX_CACHE`).
struct PrepCtx {
    cache: PathBuf,
    force: bool,
    apkindex: Option<String>,
}

impl PrepCtx {
    fn new(force: bool) -> Self {
        Self {
            cache: PathBuf::from("images/cache"),
            force,
            apkindex: None,
        }
    }

    fn apkindex(&mut self) -> Result<String, String> {
        if self.apkindex.is_none() {
            self.apkindex = Some(fetch_apkindex(ALPINE_REPO)?);
        }
        Ok(self.apkindex.clone().unwrap_or_default())
    }

    fn fetch_apk(&mut self, name: &str) -> Result<PathBuf, String> {
        let index = self.apkindex()?;
        let (version, size) =
            parse_apkindex(&index, name).ok_or_else(|| format!("{name} not found in APKINDEX"))?;
        println!("alpine {name} {version} ({size} bytes)");
        let apk = self.cache.join(format!("{name}-{version}.apk"));
        let path = download_cached(
            &format!("{ALPINE_REPO}/{name}-{version}.apk"),
            &apk,
            self.force,
        )?;
        let actual = file_len(&path).unwrap_or(0);
        check_apk_len(name, actual, size)?;
        Ok(path)
    }
}

// ---------------------------------------------------------------------
// Minimal ISO9660 reader (the `tar -xf <iso>` step)
// ---------------------------------------------------------------------

const ISO_SECTOR: u64 = 2048;
const ISO_PVD_SECTOR: u64 = 16;
/// Sanity cap for the root directory before allocating it: the PVD size
/// field is attacker/corruption controlled (the Android ISO is only
/// size-checked, not hashed) and must never drive a multi-GB allocation.
const ISO_MAX_ROOT_DIR: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
struct IsoEntry {
    name: String,
    extent: u64,
    size: u64,
    is_dir: bool,
}

fn both_u32(rec: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([rec[off], rec[off + 1], rec[off + 2], rec[off + 3]])
}

/// Normalized entry name: strip the `;1` version suffix and a trailing
/// `.` (ISO9660 writes `KERNEL.;1` for `kernel`). `.`/`..` are skipped.
fn iso_name(raw: &[u8]) -> Option<String> {
    match raw {
        [0] | [1] => return None,
        _ => {}
    }
    let s = String::from_utf8_lossy(raw);
    let s = s.split(';').next().unwrap_or("");
    let s = s.trim_end_matches('.');
    if s.is_empty() {
        None
    } else {
        Some(s.to_string())
    }
}

fn parse_dir_record(rec: &[u8]) -> Option<IsoEntry> {
    if rec.len() < 34 {
        return None;
    }
    let name_len = rec[32] as usize;
    if 33 + name_len > rec.len() {
        return None;
    }
    let name = iso_name(&rec[33..33 + name_len])?;
    Some(IsoEntry {
        name,
        extent: both_u32(rec, 2) as u64,
        size: both_u32(rec, 10) as u64,
        is_dir: rec[25] & 0x02 != 0,
    })
}

fn parse_dir(data: &[u8]) -> Vec<IsoEntry> {
    let mut out = Vec::new();
    let mut off = 0usize;
    while off < data.len() {
        let len = data[off] as usize;
        if len == 0 {
            // Padding to the next sector boundary.
            off = (off / ISO_SECTOR as usize + 1) * ISO_SECTOR as usize;
            continue;
        }
        if off + len > data.len() {
            break;
        }
        if let Some(e) = parse_dir_record(&data[off..off + len]) {
            out.push(e);
        }
        off += len;
    }
    out
}

fn read_sector(f: &mut File, sector: u64, buf: &mut [u8]) -> Result<(), String> {
    f.seek(SeekFrom::Start(sector * ISO_SECTOR))
        .map_err(|e| format!("ISO seek failed: {e}"))?;
    f.read_exact(buf)
        .map_err(|e| format!("ISO read failed: {e}"))?;
    Ok(())
}

/// Root directory entry from the Primary Volume Descriptor.
fn iso_root(iso: &Path) -> Result<IsoEntry, String> {
    let mut f = File::open(iso).map_err(|e| format!("cannot open {}: {e}", iso.display()))?;
    let mut sector = [0u8; ISO_SECTOR as usize];
    let mut pvd: Option<[u8; ISO_SECTOR as usize]> = None;
    for n in 0..16u64 {
        read_sector(&mut f, ISO_PVD_SECTOR + n, &mut sector).map_err(|_| {
            format!(
                "{} is not an ISO9660 image (shorter than the volume descriptors)",
                iso.display()
            )
        })?;
        if &sector[1..6] != b"CD001" {
            return Err(format!(
                "{} is not an ISO9660 image (bad descriptor at sector {})",
                iso.display(),
                ISO_PVD_SECTOR + n
            ));
        }
        match sector[0] {
            1 => pvd = Some(sector),
            255 => break,
            _ => {}
        }
    }
    let pvd = pvd.ok_or_else(|| format!("{} has no primary volume descriptor", iso.display()))?;
    // Root directory record lives at offset 156 of the PVD; its name is
    // the 0x00 self entry, so read the extent/size fields directly.
    let rec = &pvd[156..];
    if rec.len() < 34 {
        return Err(format!(
            "{}: truncated root directory record",
            iso.display()
        ));
    }
    Ok(IsoEntry {
        name: "/".to_string(),
        extent: both_u32(rec, 2) as u64,
        size: both_u32(rec, 10) as u64,
        is_dir: true,
    })
}

/// Checked `[start, end)` byte range of one ISO file extent against
/// the ISO length (P2-12): both the sector multiply and the end offset
/// are overflow-checked, and any range reaching past the end of the
/// image is refused before anything is read or written.
fn iso_extent_range(extent: u64, size: u64, iso_len: u64) -> Result<(u64, u64), String> {
    let start = extent.checked_mul(ISO_SECTOR).ok_or_else(|| {
        format!("ISO extent {extent} sectors overflows (sector size {ISO_SECTOR})")
    })?;
    let end = start
        .checked_add(size)
        .ok_or_else(|| format!("ISO extent at byte {start} with size {size} overflows"))?;
    if end > iso_len {
        return Err(format!(
            "ISO extent {start}..{end} (extent {extent} sectors, size {size}) \
             lies outside the ISO ({iso_len} bytes)"
        ));
    }
    Ok((start, end))
}

/// Extract `names` (matched case-insensitively) from the ISO root into
/// `out_dir`, using the requested spelling for the destination file
/// (`kernel`, `initrd.img`) like the `tar -xf <iso> kernel initrd.img`
/// invocation did.
pub(crate) fn extract_iso_files(iso: &Path, out_dir: &Path, names: &[&str]) -> Result<(), String> {
    let root = iso_root(iso)?;
    let mut f = File::open(iso).map_err(|e| format!("cannot open {}: {e}", iso.display()))?;
    let iso_len = f
        .metadata()
        .map(|m| m.len())
        .map_err(|e| format!("cannot stat {}: {e}", iso.display()))?;
    let root_off = root
        .extent
        .checked_mul(ISO_SECTOR)
        .ok_or_else(|| format!("{}: root directory offset overflows", iso.display()))?;
    let max_dir = ISO_MAX_ROOT_DIR.min(iso_len.saturating_sub(root_off));
    if root.size == 0 || root.size > max_dir {
        return Err(format!(
            "{}: implausible root directory size {} (ISO is {iso_len} bytes at offset {root_off}; cap {ISO_MAX_ROOT_DIR} bytes) — refusing to allocate",
            iso.display(),
            root.size
        ));
    }
    let mut dir = vec![0u8; root.size as usize];
    f.seek(SeekFrom::Start(root_off))
        .map_err(|e| format!("ISO seek failed: {e}"))?;
    f.read_exact(&mut dir)
        .map_err(|e| format!("cannot read ISO root directory: {e}"))?;
    let entries = parse_dir(&dir);
    fs::create_dir_all(out_dir).map_err(|e| format!("cannot create {}: {e}", out_dir.display()))?;
    for want in names {
        let entry = entries
            .iter()
            .find(|e| !e.is_dir && e.name.eq_ignore_ascii_case(want))
            .ok_or_else(|| {
                let available: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
                format!(
                    "{} not found in ISO root (available: {})",
                    want,
                    available.join(", ")
                )
            })?;
        let dest = out_dir.join(want);
        // Bounds-check the extent against the ISO length before
        // touching dest (P2-12), then stage into `<dest>.part` and swap
        // in via backup-rename so a failed extraction never truncates
        // a good kernel/initrd already in place.
        let (start, _end) = iso_extent_range(entry.extent, entry.size, iso_len)
            .map_err(|e| format!("{want}: {e}"))?;
        let part = part_path(&dest);
        let extracted = (|| -> Result<(), String> {
            f.seek(SeekFrom::Start(start))
                .map_err(|e| format!("ISO seek failed: {e}"))?;
            let mut out = File::create(&part)
                .map_err(|e| format!("cannot create {}: {e}", part.display()))?;
            let mut remaining = entry.size;
            let mut buf = vec![0u8; 1024 * 1024];
            while remaining > 0 {
                let take = remaining.min(buf.len() as u64) as usize;
                f.read_exact(&mut buf[..take])
                    .map_err(|e| format!("cannot read {want} from ISO: {e}"))?;
                out.write_all(&buf[..take])
                    .map_err(|e| format!("cannot write {}: {e}", part.display()))?;
                remaining -= take as u64;
            }
            out.flush()
                .map_err(|e| format!("cannot write {}: {e}", part.display()))?;
            Ok(())
        })();
        if let Err(e) = extracted {
            let _ = fs::remove_file(&part);
            return Err(e);
        }
        replace_via_backup(&part, &dest).inspect_err(|_| {
            let _ = fs::remove_file(&part);
        })?;
    }
    Ok(())
}

// ---------------------------------------------------------------------
// APK / tar / cpio helpers (pure: no I/O)
// ---------------------------------------------------------------------

/// One tar member: regular file bytes or a symlink target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TarMember {
    pub name: String,
    pub mode: u32,
    pub data: Vec<u8>,
    pub symlink: bool,
}

fn cstr(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn parse_octal(bytes: &[u8]) -> Option<u64> {
    let s = std::str::from_utf8(bytes).ok()?;
    let s = s.trim_matches(|c| c == '\0' || c == ' ');
    if s.is_empty() {
        return Some(0);
    }
    u64::from_str_radix(s, 8).ok()
}

/// Minimal ustar reader: regular files ('0'/NUL) and symlinks ('2'), GNU
/// long names ('L'), ustar prefix field. Other member types are skipped,
/// matching the Python's `member.isfile()` / `member.issym()` filters.
pub fn tar_members(data: &[u8]) -> Vec<TarMember> {
    let mut out = Vec::new();
    let mut off = 0usize;
    let mut long_name: Option<String> = None;
    while off + 512 <= data.len() {
        let hdr = &data[off..off + 512];
        if hdr.iter().all(|b| *b == 0) {
            break;
        }
        let mut name = cstr(&hdr[0..100]);
        if hdr[257..262] == *b"ustar" {
            let prefix = cstr(&hdr[345..500]);
            if !prefix.is_empty() {
                name = format!("{prefix}/{name}");
            }
        }
        let mode = parse_octal(&hdr[100..108]).unwrap_or(0) as u32;
        let size = parse_octal(&hdr[124..136]).unwrap_or(0) as usize;
        let typeflag = hdr[156];
        let linkname = cstr(&hdr[157..257]);
        let start = off + 512;
        let end = start.saturating_add(size);
        if end > data.len() {
            break;
        }
        let payload = &data[start..end];
        match typeflag {
            b'L' => {
                long_name = Some(cstr(payload));
            }
            b'0' | 0 => out.push(TarMember {
                name: long_name.take().unwrap_or(name),
                mode,
                data: payload.to_vec(),
                symlink: false,
            }),
            b'2' => out.push(TarMember {
                name: long_name.take().unwrap_or(name),
                mode,
                data: linkname.into_bytes(),
                symlink: true,
            }),
            _ => long_name = None,
        }
        off = start + size.div_ceil(512) * 512;
    }
    out
}

/// Decompress every concatenated gzip member (an .apk is signature +
/// control + data gzip'd tars back to back, so a plain single-member
/// decoder only sees the first).
///
/// Hard caps (P2-02): decoding stops with an error the moment a member
/// exceeds `MAX_GZIP_MEMBER_BYTES` or the running total exceeds
/// `MAX_GZIP_TOTAL_BYTES`, and a decode error or malformed trailing
/// data is a hard error — partial results are never silently returned.
pub fn gzip_members(data: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    gzip_members_capped(data, MAX_GZIP_MEMBER_BYTES, MAX_GZIP_TOTAL_BYTES)
}

fn gzip_members_capped(
    data: &[u8],
    per_member_cap: u64,
    total_cap: u64,
) -> Result<Vec<Vec<u8>>, String> {
    let mut out = Vec::new();
    let mut total: u64 = 0;
    let mut rest = data;
    while !rest.is_empty() {
        let mut decoder = flate2::bufread::GzDecoder::new(rest);
        // Bytes this member may still produce under both caps; counted
        // as the decoder streams, before the data is trusted.
        let allowance = per_member_cap.min(total_cap.saturating_sub(total));
        let mut chunk = Vec::new();
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = decoder
                .read(&mut buf)
                .map_err(|e| format!("gzip decompression failed: {e}"))?;
            if n == 0 {
                break;
            }
            chunk.extend_from_slice(&buf[..n]);
            if chunk.len() as u64 > allowance {
                return Err(format!(
                    "gzip member exceeds the size caps \
                     (per-member cap {per_member_cap} bytes, total cap {total_cap} bytes)"
                ));
            }
        }
        let leftover = decoder.into_inner();
        if leftover.len() >= rest.len() {
            return Err("gzip: malformed data (decoder made no progress)".to_string());
        }
        total += chunk.len() as u64;
        out.push(chunk);
        rest = leftover;
    }
    Ok(out)
}

/// Every regular-file/symlink member of an .apk, across all gzip members.
pub fn apk_members(data: &[u8]) -> Result<Vec<TarMember>, String> {
    let mut out = Vec::new();
    for chunk in gzip_members(data)? {
        out.extend(tar_members(&chunk));
    }
    Ok(out)
}

/// One newc ('070701') cpio entry, mtime=0, uid/gid=0 (deterministic
/// initramfs; field order and 4-byte padding match the Python).
pub fn cpio_newc_entry(
    name: &str,
    mode: u32,
    data: &[u8],
    ino: u32,
    nlink: u32,
    rdevmajor: u32,
    rdevminor: u32,
) -> Vec<u8> {
    let namesize = name.len() as u32 + 1;
    let fields = [
        ino,
        mode,
        0,
        0,
        nlink,
        0,
        data.len() as u32,
        0,
        0,
        rdevmajor,
        rdevminor,
        namesize,
        0,
    ];
    let mut header = String::from("070701");
    for v in fields {
        header.push_str(&format!("{v:08x}"));
    }
    let mut out = header.into_bytes();
    out.extend_from_slice(name.as_bytes());
    out.push(0);
    while out.len() % 4 != 0 {
        out.push(0);
    }
    out.extend_from_slice(data);
    while out.len() % 4 != 0 {
        out.push(0);
    }
    out
}

/// Build the deterministic initramfs (gzip, mtime 0, no filename) exactly
/// like the Python: dirs, console/null device nodes, busybox + applet
/// symlinks, sd_mod.ko, formatter extras, /init, trailer.
pub fn build_initramfs(
    busybox: &[u8],
    sd_mod: &[u8],
    extras: &BTreeMap<String, (u32, Vec<u8>)>,
    out: &Path,
) -> Result<(), String> {
    let mut entries: Vec<Vec<u8>> = Vec::new();
    let mut ino = 0u32;
    let mut add =
        |name: &str, mode: u32, data: &[u8], nlink: u32, rdevmajor: u32, rdevminor: u32| {
            ino += 1;
            entries.push(cpio_newc_entry(
                name, mode, data, ino, nlink, rdevmajor, rdevminor,
            ));
        };
    for d in ["bin", "proc", "sys", "dev", "lib", "sbin"] {
        add(d, 0o40755, b"", 2, 0, 0);
    }
    // Device nodes the kernel needs before devtmpfs is mounted.
    add("dev/console", 0o020600, b"", 1, 5, 1);
    add("dev/null", 0o020666, b"", 1, 1, 3);
    add("bin/busybox", 0o100755, busybox, 1, 0, 0);
    for applet in ["sh", "mount", "uname", "poweroff", "sleep", "sync", "cat"] {
        add(&format!("bin/{applet}"), 0o120777, b"busybox", 1, 0, 0);
    }
    add("sd_mod.ko", 0o100644, sd_mod, 1, 0, 0);
    for (name, (mode, data)) in extras {
        add(name, *mode, data, 1, 0, 0);
    }
    add("init", 0o100755, init_image(), 1, 0, 0);
    add("TRAILER!!!", 0, b"", 1, 0, 0);
    let cpio: Vec<u8> = entries.concat();

    let mut encoder = flate2::GzBuilder::new()
        .mtime(0)
        .write(Vec::new(), flate2::Compression::best());
    encoder
        .write_all(&cpio)
        .map_err(|e| format!("gzip initramfs: {e}"))?;
    let gz = encoder
        .finish()
        .map_err(|e| format!("gzip initramfs: {e}"))?;
    fs::write(out, gz).map_err(|e| format!("write {}: {e}", out.display()))
}

/// Check the kernel config for the required built-in options.
pub fn check_kernel_config(text: &str) -> Vec<(&'static str, bool)> {
    REQUIRED_KERNEL_CONFIG
        .iter()
        .map(|w| (*w, text.contains(w)))
        .collect()
}

/// APKINDEX entry for `name`: (version, size). Blocks are separated by a
/// blank line and fields are `K:V`.
pub fn parse_apkindex(index: &str, name: &str) -> Option<(String, u64)> {
    for block in index.split("\n\n") {
        let mut fields: HashMap<&str, &str> = HashMap::new();
        for line in block.lines() {
            if let Some((k, v)) = line.split_once(':') {
                fields.insert(k, v);
            }
        }
        if fields.get("P") == Some(&name) {
            let version = fields.get("V")?.to_string();
            let size = fields.get("S").and_then(|s| s.parse().ok()).unwrap_or(0);
            return Some((version, size));
        }
    }
    None
}

/// Merge apk members matching `wanted` into `extras` as (cpio mode,
/// payload): `usr/` is stripped (Alpine libs live in usr/lib, the
/// initramfs loader path is /lib) and symlinks become 0o120777 entries.
pub fn collect_extras(
    members: &[TarMember],
    wanted: &[&str],
    extras: &mut BTreeMap<String, (u32, Vec<u8>)>,
) {
    for m in members {
        if !wanted.iter().any(|w| m.name == *w || m.name.starts_with(w)) {
            continue;
        }
        let cpio_mode = if m.symlink {
            0o120777
        } else {
            0o100000 | (m.mode & 0o7777)
        };
        let dest = m
            .name
            .strip_prefix("usr/")
            .map(str::to_string)
            .unwrap_or_else(|| m.name.clone());
        extras.insert(dest, (cpio_mode, m.data.clone()));
    }
}

/// Resolve in-package symlinks and collect matched members by basename
/// (the strace-guest flow: binaries under usr/bin, libs under usr/lib).
pub fn collect_members(members: &[TarMember], prefixes: &[&str]) -> BTreeMap<String, Vec<u8>> {
    let by_name: HashMap<&str, &TarMember> = members.iter().map(|m| (m.name.as_str(), m)).collect();
    let mut collected = BTreeMap::new();
    for m in members {
        if !prefixes.iter().any(|p| m.name.starts_with(p)) {
            continue;
        }
        let base = m.name.rsplit('/').next().unwrap_or(&m.name).to_string();
        if m.symlink {
            let target = String::from_utf8_lossy(&m.data).into_owned();
            let parent = m.name.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
            let target = if target.starts_with('/') || parent.is_empty() {
                target
            } else {
                format!("{parent}/{target}")
            };
            if let Some(t) = by_name.get(target.as_str()) {
                collected.insert(base, t.data.clone());
            } else {
                println!(
                    "WARNING: unresolved symlink {} -> {}",
                    m.name,
                    String::from_utf8_lossy(&m.data)
                );
            }
        } else {
            collected.insert(base, m.data.clone());
        }
    }
    collected
}

/// Extract kernel + config from the linux-virt apk; returns the
/// decompressed sd_mod.ko.
pub fn extract_apk(apk: &Path, kernel_out: &Path, config_out: &Path) -> Result<Vec<u8>, String> {
    let data = fs::read(apk).map_err(|e| format!("read {}: {e}", apk.display()))?;
    // apk_members owns a decompressed copy of every member; drop the
    // compressed APK buffer before processing them (peak = 2x APK, not 3x).
    let members = apk_members(&data)?;
    drop(data);
    let mut found_kernel = false;
    let mut found_config = false;
    let mut sd_mod: Option<Vec<u8>> = None;
    for m in members {
        if m.symlink {
            continue;
        }
        if m.name == "boot/vmlinuz-virt" {
            fs::write(kernel_out, &m.data)
                .map_err(|e| format!("write {}: {e}", kernel_out.display()))?;
            found_kernel = true;
        } else if m.name.starts_with("boot/config-") {
            fs::write(config_out, &m.data)
                .map_err(|e| format!("write {}: {e}", config_out.display()))?;
            found_config = true;
        } else if m.name.ends_with("/drivers/scsi/sd_mod.ko.gz") {
            sd_mod = Some(gunzip(&m.data)?);
        } else if m.name.ends_with("/drivers/scsi/sd_mod.ko") {
            sd_mod = Some(m.data);
        }
    }
    if !found_kernel {
        return Err("boot/vmlinuz-virt not found in apk".to_string());
    }
    if !found_config {
        return Err("boot/config-* not found in apk".to_string());
    }
    sd_mod.ok_or_else(|| "drivers/scsi/sd_mod.ko not found in apk".to_string())
}

fn gunzip(data: &[u8]) -> Result<Vec<u8>, String> {
    gunzip_capped(data, MAX_GZIP_MEMBER_BYTES)
}

fn gunzip_capped(data: &[u8], cap: u64) -> Result<Vec<u8>, String> {
    let decoder = flate2::read::GzDecoder::new(data);
    read_capped(decoder, cap, "gunzip")
}

// ---------------------------------------------------------------------
// ISO prep flows
// ---------------------------------------------------------------------

fn ensure_iso(spec: &IsoSpec, force: bool) -> Result<PathBuf, String> {
    let paths = guest_paths(spec);
    if let Some(parent) = paths.iso.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let verify = |p: &Path| -> Result<(), String> {
        if let Some(want) = spec.sha256 {
            let got = sha256_file(p).map_err(|e| format!("cannot hash {}: {e}", p.display()))?;
            check_sha256(&got, want)?;
        }
        Ok(())
    };
    let verify_ref: Option<&VerifyFn<'_>> = if spec.sha256.is_some() {
        Some(&verify)
    } else {
        None
    };
    let reused = reuse_or_download(
        &paths.iso,
        spec.size,
        force,
        |dest| download(spec.url, dest, &paths.iso, "zero-sail-prep"),
        verify_ref,
    )?;
    let len = file_len(&paths.iso).unwrap_or(0);
    if reused {
        println!("ISO cached: {} ({len} bytes)", paths.iso.display());
    }
    if len != spec.size {
        return Err(format!(
            "ISO size {len} != expected {} ({})",
            spec.size,
            paths.iso.display()
        ));
    }
    match (spec.sha256, reused) {
        // A fresh download was already checksum-verified on the .part file.
        (Some(want), false) => println!(
            "ISO ok: {} sha256:{}... (verified)",
            paths.iso.display(),
            short_sha(want)
        ),
        // Cached/reused (or unpinned): hash the final file for the log;
        // pinned specs are re-verified like the Python script did.
        _ => {
            let sha = sha256_file(&paths.iso)
                .map_err(|e| format!("cannot hash {}: {e}", paths.iso.display()))?;
            println!(
                "ISO ok: {} sha256:{}...",
                paths.iso.display(),
                short_sha(&sha)
            );
            if let Some(want) = spec.sha256 {
                check_sha256(&sha, want)?;
            }
        }
    }
    Ok(paths.iso)
}

fn ensure_kernel_initrd(spec: &IsoSpec, iso: &Path) -> Result<GuestPaths, String> {
    let paths = guest_paths(spec);
    println!("extracting kernel + initrd.img from {} ...", iso.display());
    extract_iso_files(iso, &paths.out_dir, &["kernel", "initrd.img"])?;
    for name in ["kernel", "initrd.img"] {
        let p = paths.out_dir.join(name);
        let len = file_len(&p).unwrap_or(0);
        if len == 0 {
            return Err(format!("extraction did not produce {}", p.display()));
        }
        let sha = sha256_file(&p).map_err(|e| format!("cannot hash {}: {e}", p.display()))?;
        println!(
            "  {} ({len} bytes, sha256:{})",
            p.display(),
            short_sha(&sha)
        );
    }
    Ok(paths)
}

/// Pure hard integrity check for the Houdini sfs: the file must be
/// non-empty and exactly the pinned size. Any mismatch — an empty
/// download included — is a fatal error aborting prep, never a
/// warning: this file is pushed into the guest and loaded as the ARM
/// native-bridge translator, so accepting a substituted/truncated
/// download would hand the guest to whoever served it. (No SHA-256 is
/// pinned for this artifact yet; see `HOUDINI_URL`.)
fn verify_houdini_len(len: u64) -> Result<(), String> {
    if len == 0 {
        return Err("Houdini download is empty (0 bytes); refusing to continue".to_string());
    }
    if len != HOUDINI_SIZE {
        return Err(format!(
            "Houdini size {len} != expected {HOUDINI_SIZE}; refusing to continue"
        ));
    }
    Ok(())
}

/// Android prep: ISO by size, extract kernel/initrd, then fetch the
/// Houdini 9 sfs over HTTPS with a hard (fatal on mismatch/empty)
/// exact-size check.
pub(crate) fn prepare_android(force: bool) -> Result<(), String> {
    println!("preparing Android-x86 9.0-r2 guest ...");
    let spec = android_spec();
    let iso = ensure_iso(&spec, force)?;
    ensure_kernel_initrd(&spec, &iso)?;

    let houdini = PathBuf::from("images").join(HOUDINI_NAME);
    let reused = reuse_or_download(
        &houdini,
        HOUDINI_SIZE,
        false,
        |dest| download(HOUDINI_URL, dest, &houdini, "fgo-emu-prep"),
        None,
    )?;
    let len = file_len(&houdini).unwrap_or(0);
    verify_houdini_len(len)?;
    if reused {
        println!("Houdini cached: {} ({len} bytes)", houdini.display());
    }
    let sha =
        sha256_file(&houdini).map_err(|e| format!("cannot hash {}: {e}", houdini.display()))?;
    println!(
        "Houdini ok: {} sha256:{}...",
        houdini.display(),
        short_sha(&sha)
    );
    println!("\nReady. Boot it with:  zero-sail boot-android");
    Ok(())
}

/// Bliss prep: ISO by size + pinned sha256, extract
/// kernel/initrd into the variant's `images/<subdir>/`.
pub(crate) fn prepare_bliss(spec: &IsoSpec, force: bool) -> Result<(), String> {
    println!("preparing BlissOS ({}) guest ...", spec.guest);
    let iso = ensure_iso(spec, force)?;
    ensure_kernel_initrd(spec, &iso)?;
    println!(
        "\nReady. Boot it with:  zero-sail boot-android --guest {}",
        spec.guest
    );
    println!(
        "or for Phase 4:       zero-sail fgo-test --guest {}",
        spec.guest
    );
    Ok(())
}

/// Dispatch by guest profile; `version` only applies to the Bliss family
/// (like the old `--version` flag). `bliss16` defaults to version 16.
pub(crate) fn prepare(guest: &str, version: Option<&str>, force: bool) -> Result<(), String> {
    match guest {
        "android-x86" => prepare_android(force),
        "bliss" | "bliss16" => {
            let v = version.unwrap_or(if guest == "bliss16" { "16" } else { "15" });
            let spec = bliss_variant(v)
                .ok_or_else(|| format!("unknown Bliss version {v:?} (expected 15 or 16)"))?;
            prepare_bliss(&spec, force)
        }
        other => Err(format!(
            "unknown guest {other:?} (expected android-x86, bliss or bliss16)"
        )),
    }
}

// ---------------------------------------------------------------------
// linux-smoke / strace-guest flows
// ---------------------------------------------------------------------

/// `prep linux-smoke [--force]`: the only linux-smoke prep path.
pub fn run_linux_smoke(force: bool) -> Result<(), String> {
    fs::create_dir_all("images/cache").map_err(|e| format!("create images/cache: {e}"))?;
    let mut ctx = PrepCtx::new(force);

    let apk = ctx.fetch_apk("linux-virt")?;
    let kernel = PathBuf::from("images/vmlinuz-virt");
    let config_path = PathBuf::from("images/config-virt");
    let sd_mod = extract_apk(&apk, &kernel, &config_path)?;
    let kernel_len = file_len(&kernel).unwrap_or(0);
    let kernel_sha = fs::read(&kernel)
        .map(|b| sha256_short(&b))
        .unwrap_or_default();
    println!(
        "kernel: {} ({kernel_len} bytes, sha256:{kernel_sha})",
        kernel.display()
    );
    println!("sd_mod.ko: {} bytes (decompressed)", sd_mod.len());

    let mut extras: BTreeMap<String, (u32, Vec<u8>)> = BTreeMap::new();
    for (pkg, wanted) in FORMATTER_PLAN {
        let apk = ctx.fetch_apk(pkg)?;
        let data = fs::read(&apk).map_err(|e| format!("read {}: {e}", apk.display()))?;
        collect_extras(&apk_members(&data)?, wanted, &mut extras);
    }
    println!("formatter extras: {:?}", extras.keys().collect::<Vec<_>>());

    println!("checking kernel config ...");
    let config_bytes =
        fs::read(&config_path).map_err(|e| format!("read {}: {e}", config_path.display()))?;
    let config = String::from_utf8_lossy(&config_bytes);
    let checks = check_kernel_config(&config);
    for (what, ok) in &checks {
        println!("  {} {what}", if *ok { "ok " } else { "MISS" });
    }
    if !checks.iter().all(|(_, ok)| *ok) {
        return Err("kernel lacks required built-in options; boot test would not work".to_string());
    }

    let busybox_path = download_cached(BUSYBOX_URL, &ctx.cache.join("busybox"), force)?;
    let busybox =
        fs::read(&busybox_path).map_err(|e| format!("read {}: {e}", busybox_path.display()))?;
    if busybox.get(..4) != Some(b"\x7fELF") {
        return Err("busybox download is not an ELF binary".to_string());
    }

    let initrd = PathBuf::from("images/initramfs-busybox.cpio.gz");
    build_initramfs(&busybox, &sd_mod, &extras, &initrd)?;
    let initrd_len = file_len(&initrd).unwrap_or(0);
    let initrd_sha = fs::read(&initrd)
        .map(|b| sha256_short(&b))
        .unwrap_or_default();
    println!(
        "initrd: {} ({initrd_len} bytes, sha256:{initrd_sha})",
        initrd.display()
    );
    println!("initramfs /init prints sentinel: {MARKER}");
    println!("\nReady. Boot it with:  cargo run -- boot-linux");
    Ok(())
}

/// `prep strace-guest`: the only strace-guest prep path.
pub fn run_strace_guest() -> Result<(), String> {
    let cache = PathBuf::from("images/cache");
    let outdir = PathBuf::from("images/strace-guest");
    fs::create_dir_all(&cache).map_err(|e| format!("create {}: {e}", cache.display()))?;
    fs::create_dir_all(&outdir).map_err(|e| format!("create {}: {e}", outdir.display()))?;
    let mut ctx = PrepCtx::new(false);
    let mut collected: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for (pkg, prefixes) in STRACE_PLAN {
        let apk = ctx.fetch_apk(pkg)?;
        let data = fs::read(&apk).map_err(|e| format!("read {}: {e}", apk.display()))?;
        let members = apk_members(&data)?;
        for (base, bytes) in collect_members(&members, prefixes) {
            println!("{pkg}: {base} ({} bytes)", bytes.len());
            collected.insert(base, bytes);
        }
    }
    for (base, data) in &collected {
        fs::write(outdir.join(base), data)
            .map_err(|e| format!("write {}: {e}", outdir.join(base).display()))?;
    }
    println!(
        "wrote {} files to {}: {:?}",
        collected.len(),
        outdir.display(),
        collected.keys().collect::<Vec<_>>()
    );
    println!("also build pcdump from tools/pcdump (see docs/development.md) into the same dir");
    Ok(())
}

// ---------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------

/// Usage text for `zero-sail prep --help`.
pub(crate) const PREP_USAGE: &str = "\
zero-sail prep — download/verify/extract guest images into images/

USAGE:
  zero-sail prep [--guest NAME] [--version 15|16] [--force]
  zero-sail prep linux-smoke [--force]
  zero-sail prep strace-guest

Downloads the guest ISO (SourceForge), extracts kernel + initrd.img
into images/<guest>/, and for android-x86 also fetches the Houdini 9
sfs. Re-running reuses an already-downloaded file unless --force is
given (or its size does not match the pinned value). The Bliss ISOs are
also verified against their pinned SHA-256.

linux-smoke: fetches the Alpine linux-virt kernel APK + static BusyBox,
extracts kernel/config/sd_mod.ko plus the formatter's e2fsprogs payload,
checks the kernel config, and builds the deterministic
images/initramfs-busybox.cpio.gz used by boot-linux and the one-shot
Android data-disk formatter. strace-guest: fetches strace/eu-stack and
their shared libraries into images/strace-guest/. Downloads are cached
in images/cache/ and reused unless --force.

Guests:    android-x86 (default) | bliss | bliss16
--version: BlissOS major version for bliss/bliss16 (default 15; 16 for bliss16)
";

fn flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let mut i = 1;
    while i + 1 < args.len() {
        if args[i] == flag {
            return Some(args[i + 1].as_str());
        }
        i += 1;
    }
    None
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().skip(1).any(|a| a == flag)
}

fn print_result(result: Result<(), String>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("prep FAILED: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The `prep` subcommand: returns the process exit code.
///
/// Two shapes share the command: `prep linux-smoke [--force]` /
/// `prep strace-guest` prepare the tiny Linux boot/format guest and the
/// in-guest strace tool set; anything else is the ISO flow
/// (`prep [--guest NAME] [--version 15|16] [--force]`).
pub(crate) fn run_prep(args: &[String]) -> ExitCode {
    if has_flag(args, "--help") || has_flag(args, "-h") {
        print!("{PREP_USAGE}");
        return ExitCode::SUCCESS;
    }
    match args.get(1).map(String::as_str) {
        Some("linux-smoke") => return print_result(run_linux_smoke(has_flag(args, "--force"))),
        Some("strace-guest") => return print_result(run_strace_guest()),
        _ => {}
    }
    let guest = flag_value(args, "--guest").unwrap_or("android-x86");
    if !matches!(guest, "android-x86" | "bliss" | "bliss16") {
        eprintln!("prep: unknown --guest {guest:?} (valid: android-x86, bliss, bliss16)");
        return ExitCode::FAILURE;
    }
    let version = flag_value(args, "--version");
    if let Some(v) = version {
        if !matches!(v, "15" | "16") {
            eprintln!("prep: --version must be 15 or 16, got {v:?}");
            return ExitCode::FAILURE;
        }
    }
    print_result(prepare(guest, version, has_flag(args, "--force")))
}

// ---------------------------------------------------------------------
// Tests (no external network: the downloader is injected, HTTP is a
// loopback TcpListener, the ISO and APK/tar inputs are synthetic)
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hashing::sha256_hex;

    fn scratch_dir(tag: &str) -> PathBuf {
        let dir =
            PathBuf::from("target").join(format!("prep-scratch-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn remove_scratch(dir: &Path) {
        let _ = fs::remove_dir_all(dir);
    }

    // -- URLs / specs / paths -------------------------------------------

    #[test]
    fn pinned_specs_match_the_scripts() {
        let a = android_spec();
        assert_eq!(a.url, ANDROID_ISO_URL);
        assert!(a
            .url
            .starts_with("https://downloads.sourceforge.net/project/android-x86/"));
        assert!(a.url.ends_with("/android-x86_64-9.0-r2.iso"));
        assert_eq!(a.iso_name, "android-x86_64-9.0-r2.iso");
        assert_eq!(a.size, 965_738_496);
        assert_eq!(a.sha256, None);
        assert_eq!(HOUDINI_URL, "https://dl.android-x86.org/houdini.php?v=9_y");

        let b15 = bliss_variant("15").unwrap();
        assert_eq!(b15.iso_name, "bliss-v15.9.2.iso");
        assert_eq!(b15.size, 2_078_277_632);
        assert_eq!(b15.out_subdir, "bliss");
        assert!(b15
            .url
            .contains("Bliss-v15.9.2-x86_64-OFFICIAL-gapps-20241012.iso/download"));
        assert_eq!(
            b15.sha256.unwrap(),
            "0d95b2d15a2c5e24b5fb21d068780ee6061213b45dd7dd8550f6bafc096ec713"
        );

        let b16 = bliss_variant("16").unwrap();
        assert_eq!(b16.iso_name, "bliss16-v16.9.7.iso");
        assert_eq!(b16.size, 2_429_550_592);
        assert_eq!(b16.out_subdir, "bliss16");
        assert!(b16
            .url
            .contains("Bliss-v16.9.7-x86_64-OFFICIAL-gapps-20241011.iso/download"));
        assert!(bliss_variant("17").is_none());
    }

    #[test]
    fn guest_paths_place_files_under_images() {
        let a = guest_paths(&android_spec());
        assert_eq!(a.iso, PathBuf::from("images/android-x86_64-9.0-r2.iso"));
        assert_eq!(a.out_dir, PathBuf::from("images/android-x86"));
        assert_eq!(a.kernel, PathBuf::from("images/android-x86/kernel"));
        assert_eq!(a.initrd, PathBuf::from("images/android-x86/initrd.img"));

        let b = guest_paths(&bliss_variant("15").unwrap());
        assert_eq!(b.iso, PathBuf::from("images/bliss-v15.9.2.iso"));
        assert_eq!(b.kernel, PathBuf::from("images/bliss/kernel"));

        let c = guest_paths(&bliss_variant("16").unwrap());
        assert_eq!(c.iso, PathBuf::from("images/bliss16-v16.9.7.iso"));
        assert_eq!(c.initrd, PathBuf::from("images/bliss16/initrd.img"));
    }

    #[test]
    fn prepare_dispatch_validates_guest_and_version() {
        // Unknown names never start a download.
        assert!(prepare("bogus", None, false)
            .unwrap_err()
            .contains("unknown guest"));
        assert!(prepare("bliss", Some("17"), false)
            .unwrap_err()
            .contains("unknown Bliss version"));
        // (Valid names would download; covered by the cache tests below.)
    }

    // -- sha256 parsing / verification ---------------------------------

    #[test]
    fn sha256_vectors_and_hex_case() {
        let dir = scratch_dir("sha");
        let p = dir.join("abc.txt");
        fs::write(&p, b"abc").unwrap();
        let got = sha256_file(&p).unwrap();
        assert_eq!(
            got,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        // Verification accepts the uppercase spelling (hex is case-insensitive).
        assert!(check_sha256(&got, &got.to_uppercase()).is_ok());
        assert!(check_sha256(&got, &"0".repeat(64))
            .unwrap_err()
            .contains("sha256 mismatch"));
        remove_scratch(&dir);
    }

    #[test]
    fn sha256_parsing_rejects_malformed_pins() {
        assert!(normalize_sha256("").is_err());
        assert!(normalize_sha256("zz").is_err());
        assert!(normalize_sha256(&"g".repeat(64)).is_err());
        assert!(normalize_sha256(&"A".repeat(63)).is_err());
        let ok = normalize_sha256(&format!(" {} ", "A".repeat(64))).unwrap();
        assert_eq!(ok, "a".repeat(64));
    }

    // -- reuse / force / part-file logic --------------------------------

    #[test]
    fn reuse_when_present_and_size_matches() {
        let dir = scratch_dir("reuse");
        let dest = dir.join("file.bin");
        fs::write(&dest, vec![7u8; 16]).unwrap();
        let mut calls = 0;
        let reused = reuse_or_download(
            &dest,
            16,
            false,
            |_| {
                calls += 1;
                Ok(())
            },
            None,
        )
        .unwrap();
        assert!(reused);
        assert_eq!(
            calls, 0,
            "an already-present matching file must not download"
        );
        remove_scratch(&dir);
    }

    #[test]
    fn size_mismatch_and_force_redownload() {
        let dir = scratch_dir("redownload");
        let dest = dir.join("file.bin");
        fs::write(&dest, vec![1u8; 4]).unwrap();
        let mut calls = 0;
        let reused = reuse_or_download(
            &dest,
            8,
            false,
            |p| {
                calls += 1;
                assert_eq!(p, part_path(&dest), "download must stage in .part");
                fs::write(p, vec![2u8; 8]).unwrap();
                Ok(())
            },
            None,
        )
        .unwrap();
        assert!(!reused);
        assert_eq!(calls, 1);
        assert_eq!(fs::metadata(&dest).unwrap().len(), 8);
        assert!(!part_path(&dest).exists());

        // --force re-downloads even when the size already matches.
        let reused = reuse_or_download(
            &dest,
            8,
            true,
            |p| {
                calls += 1;
                fs::write(p, vec![3u8; 8]).unwrap();
                Ok(())
            },
            None,
        )
        .unwrap();
        assert!(!reused);
        assert_eq!(calls, 2);
        assert_eq!(fs::read(&dest).unwrap(), vec![3u8; 8]);
        remove_scratch(&dir);
    }

    #[test]
    fn failed_redownload_keeps_existing_good_file() {
        let dir = scratch_dir("keep-good");
        let dest = dir.join("file.bin");
        let good = vec![9u8; 8];
        fs::write(&dest, &good).unwrap();

        // Download error after writing a partial .part.
        let err = reuse_or_download(
            &dest,
            8,
            true,
            |p| {
                fs::write(p, vec![1u8; 3]).unwrap();
                Err("connection reset".to_string())
            },
            None,
        )
        .unwrap_err();
        assert!(err.contains("connection reset"), "{err}");
        assert_eq!(fs::read(&dest).unwrap(), good);
        assert!(!part_path(&dest).exists());

        // Short download: the post-download size check fails.
        let err = reuse_or_download(
            &dest,
            8,
            true,
            |p| {
                fs::write(p, vec![2u8; 4]).unwrap();
                Ok(())
            },
            None,
        )
        .unwrap_err();
        assert!(err.contains("downloaded size 4 != expected 8"), "{err}");
        assert_eq!(fs::read(&dest).unwrap(), good);
        assert!(!part_path(&dest).exists());

        // Checksum verification fails.
        let verify = |p: &Path| -> Result<(), String> {
            assert_eq!(fs::metadata(p).unwrap().len(), 8);
            Err("sha256 mismatch".to_string())
        };
        let err = reuse_or_download(
            &dest,
            8,
            true,
            |p| {
                fs::write(p, vec![4u8; 8]).unwrap();
                Ok(())
            },
            Some(&verify),
        )
        .unwrap_err();
        assert!(err.contains("sha256 mismatch"), "{err}");
        assert_eq!(fs::read(&dest).unwrap(), good);
        assert!(!part_path(&dest).exists());
        remove_scratch(&dir);
    }

    #[test]
    fn replace_via_backup_swaps_and_restores_on_failure() {
        let dir = scratch_dir("replace-backup");
        let dest = dir.join("file.bin");
        let part = part_path(&dest);
        let bak_leftovers = |dir: &Path| -> Vec<String> {
            fs::read_dir(dir)
                .unwrap()
                .filter_map(|e| {
                    let name = e.unwrap().file_name().to_string_lossy().into_owned();
                    name.contains(".bak-").then_some(name)
                })
                .collect()
        };

        // No dest yet: plain rename into place.
        fs::write(&part, b"new").unwrap();
        replace_via_backup(&part, &dest).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"new");
        assert!(bak_leftovers(&dir).is_empty());

        // Existing dest: swapped, backup removed, no leftovers.
        fs::write(&part, b"newer").unwrap();
        replace_via_backup(&part, &dest).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"newer");
        assert!(!part.exists());
        assert!(bak_leftovers(&dir).is_empty(), "{:?}", bak_leftovers(&dir));

        // Placing the new file fails (missing part): the error claims a
        // restore, and the original really is byte-identical with no
        // backup left behind.
        let err = replace_via_backup(&part, &dest).unwrap_err();
        assert!(err.contains("was restored"), "{err}");
        assert_eq!(fs::read(&dest).unwrap(), b"newer");
        assert!(bak_leftovers(&dir).is_empty(), "{:?}", bak_leftovers(&dir));
        remove_scratch(&dir);
    }

    #[test]
    fn download_cached_force_against_dead_url_preserves_good_file() {
        let dir = scratch_dir("force-dead");
        let dest = dir.join("cached.bin");
        let good = b"previously-good-cache-bytes";
        fs::write(&dest, good).unwrap();
        // Bind then drop a listener to get a (very likely) closed port.
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let url = format!("http://127.0.0.1:{port}/file.bin");
        let err = download_cached(&url, &dest, true).unwrap_err();
        assert!(err.contains("download") || err.contains("fetch"), "{err}");
        assert_eq!(
            fs::read(&dest).unwrap(),
            good,
            "--force must not delete the good file before the download lands"
        );
        assert!(!part_path(&dest).exists());
        remove_scratch(&dir);
    }

    #[test]
    fn short_download_is_hard_error_and_installs_nothing() {
        // Houdini parity: a size mismatch is fatal and the short file
        // must not land in place (no warn-and-continue).
        let dir = scratch_dir("short-size");
        let dest = dir.join("houdini.sfs");
        let err = reuse_or_download(
            &dest,
            8,
            false,
            |p| {
                fs::write(p, vec![5u8; 4]).unwrap();
                Ok(())
            },
            None,
        )
        .unwrap_err();
        assert!(err.contains("downloaded size 4 != expected 8"), "{err}");
        assert!(!dest.exists());
        assert!(!part_path(&dest).exists());
        remove_scratch(&dir);
    }

    #[test]
    fn houdini_len_check_accepts_exact_size() {
        assert!(verify_houdini_len(HOUDINI_SIZE).is_ok());
    }

    #[test]
    fn houdini_len_check_rejects_size_mismatch() {
        let err = verify_houdini_len(HOUDINI_SIZE - 1).unwrap_err();
        assert!(
            err.contains(&format!(
                "Houdini size {} != expected {HOUDINI_SIZE}",
                HOUDINI_SIZE - 1
            )),
            "{err}"
        );
        assert!(err.contains("refusing to continue"), "{err}");
        let err = verify_houdini_len(HOUDINI_SIZE + 1).unwrap_err();
        assert!(err.contains("Houdini size"), "{err}");
    }

    #[test]
    fn houdini_len_check_rejects_empty() {
        let err = verify_houdini_len(0).unwrap_err();
        assert!(err.contains("empty"), "{err}");
        assert!(err.contains("refusing to continue"), "{err}");
    }

    #[test]
    fn downloader_error_propagates() {
        let dir = scratch_dir("dl-err");
        let dest = dir.join("nope.bin");
        let err = reuse_or_download(&dest, 8, false, |_| Err("network down".to_string()), None)
            .unwrap_err();
        assert!(err.contains("network down"));
        assert!(!dest.exists());
        remove_scratch(&dir);
    }

    // -- HTTP download path (localhost TcpListener, no external network) --

    fn http_response(status: &str, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
        let mut r = format!("HTTP/1.1 {status}\r\n").into_bytes();
        for (k, v) in headers {
            r.extend_from_slice(format!("{k}: {v}\r\n").as_bytes());
        }
        r.extend_from_slice(
            format!(
                "Content-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .as_bytes(),
        );
        r.extend_from_slice(body);
        r
    }

    /// Serve `responses` in order on a loopback listener; returns the URL
    /// and the server thread.
    fn serve_http(responses: Vec<Vec<u8>>) -> (String, std::thread::JoinHandle<()>) {
        use std::net::TcpListener;
        use std::time::Instant;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            for response in responses {
                let deadline = Instant::now() + Duration::from_secs(20);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((s, _)) => break s,
                        Err(e)
                            if e.kind() == std::io::ErrorKind::WouldBlock
                                && Instant::now() < deadline =>
                        {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        Err(e) => panic!("accept failed: {e}"),
                    }
                };
                stream.set_nonblocking(false).unwrap();
                let mut req = Vec::new();
                let mut buf = [0u8; 1024];
                loop {
                    let n = stream.read(&mut buf).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    req.extend_from_slice(&buf[..n]);
                    if req.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                stream.write_all(&response).unwrap();
                stream.flush().unwrap();
            }
        });
        (format!("http://{addr}/file.bin"), handle)
    }

    fn test_client() -> reqwest::blocking::Client {
        reqwest::blocking::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
    }

    #[test]
    fn http_download_writes_body() {
        let dir = scratch_dir("http-ok");
        let body = b"hello from a tiny localhost server";
        let (url, server) = serve_http(vec![http_response("200 OK", &[], body)]);
        let dest = dir.join("out.bin");
        download_with(&test_client(), &url, &dest, &dest).unwrap();
        server.join().unwrap();
        assert_eq!(fs::read(&dest).unwrap(), body);
        remove_scratch(&dir);
    }

    #[test]
    fn http_download_follows_redirect() {
        let dir = scratch_dir("http-redirect");
        let body = b"redirected body";
        let (url, server) = serve_http(vec![
            http_response("302 Found", &[("Location", "/file.bin")], b""),
            http_response("200 OK", &[], body),
        ]);
        let dest = dir.join("out.bin");
        download_with(&test_client(), &url, &dest, &dest).unwrap();
        server.join().unwrap();
        assert_eq!(fs::read(&dest).unwrap(), body);
        remove_scratch(&dir);
    }

    #[test]
    fn http_error_status_is_an_error() {
        let dir = scratch_dir("http-404");
        let (url, server) = serve_http(vec![http_response("404 Not Found", &[], b"")]);
        let dest = dir.join("out.bin");
        let err = download_with(&test_client(), &url, &dest, &dest).unwrap_err();
        server.join().unwrap();
        assert!(err.contains("HTTP 404"), "{err}");
        assert!(!dest.exists());
        remove_scratch(&dir);
    }

    #[test]
    fn http_truncated_body_is_an_error() {
        let dir = scratch_dir("http-truncated");
        // Content-Length promises more than the server sends.
        let response =
            b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\nshort".to_vec();
        let (url, server) = serve_http(vec![response]);
        let dest = dir.join("out.bin");
        let err = download_with(&test_client(), &url, &dest, &dest).unwrap_err();
        server.join().unwrap();
        assert!(err.contains("read failed"), "{err}");
        remove_scratch(&dir);
    }

    // -- synthetic ISO9660 extraction ----------------------------------

    fn dir_record(name: &[u8], extent: u32, size: u32, is_dir: bool) -> Vec<u8> {
        // Records are padded to an even length.
        let len = 33 + name.len() + (33 + name.len()) % 2;
        let mut rec = vec![0u8; len];
        rec[0] = len as u8;
        rec[2..6].copy_from_slice(&extent.to_le_bytes());
        rec[6..10].copy_from_slice(&extent.to_be_bytes());
        rec[10..14].copy_from_slice(&size.to_le_bytes());
        rec[14..18].copy_from_slice(&size.to_be_bytes());
        rec[25] = if is_dir { 0x02 } else { 0 };
        rec[28..30].copy_from_slice(&1u16.to_le_bytes());
        rec[30..32].copy_from_slice(&1u16.to_be_bytes());
        rec[32] = name.len() as u8;
        rec[33..33 + name.len()].copy_from_slice(name);
        rec
    }

    /// Build a minimal ISO with a PVD + root dir + two files.
    fn synthetic_iso(dir: &Path, files: &[(&str, u32, &[u8])]) -> PathBuf {
        let sectors = 32u64;
        let mut img = vec![0u8; (sectors * ISO_SECTOR) as usize];
        let put = |img: &mut Vec<u8>, sector: u64, off: usize, bytes: &[u8]| {
            let base = (sector * ISO_SECTOR) as usize + off;
            img[base..base + bytes.len()].copy_from_slice(bytes);
        };
        // PVD at sector 16.
        let mut pvd = [0u8; ISO_SECTOR as usize];
        pvd[0] = 1;
        pvd[1..6].copy_from_slice(b"CD001");
        pvd[6] = 1;
        pvd[128..130].copy_from_slice(&(ISO_SECTOR as u16).to_le_bytes());
        pvd[130..132].copy_from_slice(&(ISO_SECTOR as u16).to_be_bytes());
        let root = dir_record(&[0], 20, ISO_SECTOR as u32, true);
        pvd[156..156 + root.len()].copy_from_slice(&root);
        put(&mut img, 16, 0, &pvd);
        // Terminator at sector 17.
        let mut term = [0u8; ISO_SECTOR as usize];
        term[0] = 255;
        term[1..6].copy_from_slice(b"CD001");
        term[6] = 1;
        put(&mut img, 17, 0, &term);
        // Root directory at sector 20.
        let mut root_dir = Vec::new();
        root_dir.extend(dir_record(&[0], 20, ISO_SECTOR as u32, true));
        root_dir.extend(dir_record(&[1], 20, ISO_SECTOR as u32, true));
        for (name, extent, data) in files {
            let iso_name = format!("{};1", name.to_uppercase());
            root_dir.extend(dir_record(
                iso_name.as_bytes(),
                *extent,
                data.len() as u32,
                false,
            ));
            put(&mut img, *extent as u64, 0, data);
        }
        put(&mut img, 20, 0, &root_dir);
        let path = dir.join("synthetic.iso");
        fs::write(&path, img).unwrap();
        path
    }

    #[test]
    fn iso_names_normalize_version_and_case() {
        assert_eq!(iso_name(b"KERNEL.;1").as_deref(), Some("KERNEL"));
        assert_eq!(iso_name(b"INITRD.IMG;1").as_deref(), Some("INITRD.IMG"));
        assert_eq!(iso_name(b"kernel").as_deref(), Some("kernel"));
        assert_eq!(iso_name(&[0]), None);
        assert_eq!(iso_name(&[1]), None);
    }

    #[test]
    fn extracts_root_files_from_synthetic_iso() {
        let dir = scratch_dir("iso");
        let iso = synthetic_iso(
            &dir,
            &[
                ("KERNEL", 21, b"kernel-bytes"),
                ("INITRD.IMG", 22, b"initrd!"),
            ],
        );
        let out = dir.join("out");
        extract_iso_files(&iso, &out, &["kernel", "initrd.img"]).unwrap();
        assert_eq!(fs::read(out.join("kernel")).unwrap(), b"kernel-bytes");
        assert_eq!(fs::read(out.join("initrd.img")).unwrap(), b"initrd!");
        // Missing entry: error names what the ISO does have.
        let err = extract_iso_files(&iso, &out, &["system.sfs"]).unwrap_err();
        assert!(err.contains("system.sfs not found"), "{err}");
        assert!(err.contains("KERNEL"), "{err}");
        remove_scratch(&dir);
    }

    #[test]
    fn implausible_root_dir_size_is_rejected_before_allocating() {
        let dir = scratch_dir("iso-rootcap");
        let iso = synthetic_iso(&dir, &[("KERNEL", 21, b"x")]);
        let pvd = (ISO_PVD_SECTOR * ISO_SECTOR) as usize;
        let root_size = pvd + 156 + 10;
        let root_extent = pvd + 156 + 2;

        // ~4 GB claimed by the PVD: capped before any allocation.
        let mut img = fs::read(&iso).unwrap();
        img[root_size..root_size + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        fs::write(&iso, &img).unwrap();
        let err = extract_iso_files(&iso, &dir.join("out"), &["kernel"]).unwrap_err();
        assert!(err.contains("implausible root directory size"), "{err}");

        // Plausible size but past the end of the ISO: checked against
        // the file length too.
        img[root_extent..root_extent + 4].copy_from_slice(&31u32.to_le_bytes());
        img[root_size..root_size + 4].copy_from_slice(&4096u32.to_le_bytes());
        fs::write(&iso, &img).unwrap();
        let err = extract_iso_files(&iso, &dir.join("out"), &["kernel"]).unwrap_err();
        assert!(err.contains("implausible root directory size"), "{err}");
        remove_scratch(&dir);
    }

    #[test]
    fn iso_extent_range_checks_overflow_and_eof() {
        let iso_len = 32 * ISO_SECTOR;
        // Exact fit and interior ranges pass.
        assert_eq!(
            iso_extent_range(21, 12, iso_len),
            Ok((21 * ISO_SECTOR, 21 * ISO_SECTOR + 12))
        );
        assert_eq!(
            iso_extent_range(31, ISO_SECTOR, iso_len),
            Ok((31 * ISO_SECTOR, iso_len))
        );
        assert_eq!(iso_extent_range(32, 0, iso_len), Ok((iso_len, iso_len)));
        // Sector multiply overflow.
        let err = iso_extent_range(u64::MAX, 0, iso_len).unwrap_err();
        assert!(err.contains("overflows"), "{err}");
        // Start is representable but start+size wraps.
        let err = iso_extent_range(u64::MAX / ISO_SECTOR, u64::MAX, u64::MAX).unwrap_err();
        assert!(err.contains("overflows"), "{err}");
        // One byte past EOF, and an extent far beyond the image.
        let err = iso_extent_range(31, ISO_SECTOR + 1, iso_len).unwrap_err();
        assert!(err.contains("outside the ISO"), "{err}");
        let err = iso_extent_range(9999, 1, iso_len).unwrap_err();
        assert!(err.contains("outside the ISO"), "{err}");
        // Empty ISO: only the zero range at 0 fits.
        assert_eq!(iso_extent_range(0, 0, 0), Ok((0, 0)));
        assert!(iso_extent_range(0, 1, 0).is_err());
    }

    #[test]
    fn bogus_iso_extent_preserves_good_kernel() {
        let dir = scratch_dir("iso-bogus-extent");
        let iso = synthetic_iso(&dir, &[("KERNEL", 21, b"kernel-bytes")]);
        let out = dir.join("out");
        fs::create_dir_all(&out).unwrap();
        fs::write(out.join("kernel"), b"good kernel").unwrap();
        // Inflate the KERNEL record's size far past the end of the ISO.
        // Root dir at sector 20; records: self + parent (34 bytes each),
        // then KERNEL;1 (42 bytes) — size field at record offset +10.
        let mut img = fs::read(&iso).unwrap();
        let rec = (20 * ISO_SECTOR) as usize + 68;
        img[rec + 10..rec + 14].copy_from_slice(&1_000_000u32.to_le_bytes());
        fs::write(&iso, &img).unwrap();
        let err = extract_iso_files(&iso, &out, &["kernel"]).unwrap_err();
        assert!(err.contains("outside the ISO"), "{err}");
        assert_eq!(
            fs::read(out.join("kernel")).unwrap(),
            b"good kernel",
            "a bogus extent must never truncate the good dest"
        );
        assert!(!part_path(&out.join("kernel")).exists());
        remove_scratch(&dir);
    }

    #[test]
    fn non_iso_input_fails_cleanly() {
        let dir = scratch_dir("not-iso");
        let bogus = dir.join("bogus.iso");
        fs::write(&bogus, vec![0u8; 4096]).unwrap();
        let err = extract_iso_files(&bogus, &dir.join("out"), &["kernel"]).unwrap_err();
        assert!(err.contains("not an ISO9660 image"), "{err}");
        remove_scratch(&dir);
    }

    // -- APK / tar / cpio / initramfs helpers ---------------------------

    fn tar_header(name: &str, mode: u32, size: usize, typeflag: u8, linkname: &str) -> [u8; 512] {
        let mut h = [0u8; 512];
        h[..name.len()].copy_from_slice(name.as_bytes());
        let field = |v: u64, width: usize, out: &mut [u8]| {
            let s = format!("{:0width$o}", v, width = width - 1);
            out[..s.len()].copy_from_slice(s.as_bytes());
        };
        field(u64::from(mode), 8, &mut h[100..108]);
        field(size as u64, 12, &mut h[124..136]);
        h[156] = typeflag;
        if !linkname.is_empty() {
            h[157..157 + linkname.len()].copy_from_slice(linkname.as_bytes());
        }
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        h
    }

    /// Synthetic tar from (name, mode, data, symlink target).
    fn make_tar(entries: &[(&str, u32, &[u8], Option<&str>)]) -> Vec<u8> {
        let mut out = Vec::new();
        for (name, mode, data, link) in entries {
            let (typeflag, payload) = match link {
                Some(_) => (b'2', &[][..]),
                None => (b'0', *data),
            };
            out.extend_from_slice(&tar_header(
                name,
                *mode,
                payload.len(),
                typeflag,
                link.unwrap_or(""),
            ));
            out.extend_from_slice(payload);
            out.resize(out.len() + (512 - payload.len() % 512) % 512, 0);
        }
        out.extend_from_slice(&[0u8; 1024]);
        out
    }

    fn gzip(data: &[u8]) -> Vec<u8> {
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(data).unwrap();
        enc.finish().unwrap()
    }

    #[test]
    fn tar_reader_handles_files_symlinks_and_padding() {
        let tar = make_tar(&[
            ("usr/bin/tool", 0o755, b"binary", None),
            ("usr/lib/libtool.so.1", 0o644, b"lib", None),
            ("usr/bin/alias", 0o777, b"", Some("tool")),
        ]);
        let members = tar_members(&tar);
        assert_eq!(members.len(), 3);
        assert_eq!(members[0].name, "usr/bin/tool");
        assert_eq!(members[0].mode, 0o755);
        assert_eq!(members[0].data, b"binary");
        assert!(!members[0].symlink);
        assert!(members[2].symlink);
        assert_eq!(members[2].data, b"tool");
    }

    #[test]
    fn gzip_members_iterate_concatenated_apk_style_members() {
        let t1 = make_tar(&[("a", 0o644, b"first", None)]);
        let t2 = make_tar(&[("b", 0o644, b"second", None)]);
        let mut apk = gzip(&t1);
        apk.extend_from_slice(&gzip(&t2));
        let members = gzip_members(&apk).unwrap();
        assert_eq!(members.len(), 2);
        assert_eq!(members[0], t1);
        assert_eq!(members[1], t2);
        // And the combined APK view sees both files.
        let names: Vec<String> = apk_members(&apk)
            .unwrap()
            .into_iter()
            .map(|m| m.name)
            .collect();
        assert_eq!(names, vec!["a".to_string(), "b".to_string()]);
    }

    #[test]
    fn gzip_caps_reject_bombs_and_total_overflow() {
        // Highly repetitive payload: tiny compressed, ~1 MiB inflated.
        let bomb = gzip(&vec![0u8; 1_000_000]);
        assert!(
            bomb.len() < 10_000,
            "fixture must stay a bomb: {}",
            bomb.len()
        );
        let err = gzip_members_capped(&bomb, 1024, 4096).unwrap_err();
        assert!(err.contains("per-member cap 1024"), "{err}");
        // Under the real caps the same payload decompresses fine.
        let members = gzip_members(&bomb).unwrap();
        assert_eq!(members[0].len(), 1_000_000);

        // Two members that each fit the per-member cap but not the total.
        let mut two = gzip(&vec![b'a'; 600]);
        two.extend_from_slice(&gzip(&vec![b'b'; 600]));
        let err = gzip_members_capped(&two, 1024, 1024).unwrap_err();
        assert!(err.contains("total cap 1024"), "{err}");
        // ... and the same bytes pass with a sufficient total cap.
        assert_eq!(gzip_members_capped(&two, 1024, 4096).unwrap().len(), 2);

        // Malformed trailing data is a hard error, not a silent partial.
        let mut trailing = gzip(b"hello");
        trailing.extend_from_slice(b"not-a-gzip-member");
        assert!(gzip_members(&trailing).is_err());
        // Pure garbage and empty input.
        assert!(gzip_members(b"garbage").is_err());
        assert_eq!(gzip_members(b"").unwrap().len(), 0);
    }

    #[test]
    fn capped_readers_reject_oversized_streams() {
        use std::io::Cursor;
        // Exactly at the cap passes; one byte over fails naming the cap.
        assert_eq!(
            read_capped(Cursor::new(vec![1u8; 16]), 16, "t")
                .unwrap()
                .len(),
            16
        );
        let err = read_capped(Cursor::new(vec![1u8; 17]), 16, "t").unwrap_err();
        assert!(err.contains("16-byte limit"), "{err}");
        // Stream counter helper: boundary table.
        assert!(ensure_within_cap(16, 16, "t").is_ok());
        assert!(ensure_within_cap(17, 16, "t").is_err());
        assert!(ensure_within_cap(0, 0, "t").is_ok());
        // gunzip honours its cap the same way.
        let gz = gzip(&vec![7u8; 1000]);
        assert!(gunzip_capped(&gz, 16).is_err());
        assert_eq!(gunzip_capped(&gz, 1000).unwrap().len(), 1000);
    }

    #[test]
    fn apk_len_check_is_hard_on_mismatch() {
        assert!(check_apk_len("linux-virt", 100, 100).is_ok());
        assert!(
            check_apk_len("linux-virt", 100, 0).is_ok(),
            "unpinned size skips"
        );
        let err = check_apk_len("linux-virt", 99, 100).unwrap_err();
        assert!(err.contains("99 != APKINDEX size 100"), "{err}");
        assert!(err.contains("refusing to continue"), "{err}");
        assert!(check_apk_len("busybox", 101, 100).is_err());
    }

    #[test]
    fn apkindex_lookup_by_package_name() {
        let index = "\
P:linux-virt
V:6.12.13-r0
S:123456
A:x86_64

P:busybox
V:1.36.1-r0
S:99
";
        assert_eq!(
            parse_apkindex(index, "linux-virt"),
            Some(("6.12.13-r0".to_string(), 123456))
        );
        assert_eq!(
            parse_apkindex(index, "busybox"),
            Some(("1.36.1-r0".to_string(), 99))
        );
        assert_eq!(parse_apkindex(index, "missing"), None);
        // Missing size field defaults to 0.
        assert_eq!(
            parse_apkindex("P:x\nV:1\n", "x"),
            Some(("1".to_string(), 0))
        );
    }

    #[test]
    fn cpio_newc_entry_layout_and_trailer() {
        let entry = cpio_newc_entry("init", 0o100755, b"abc", 7, 1, 0, 0);
        assert!(entry.starts_with(b"070701"));
        // namesize is field 12 (0-based 11) after the 6-byte magic.
        let namesize = std::str::from_utf8(&entry[6 + 11 * 8..6 + 12 * 8]).unwrap();
        assert_eq!(namesize, "00000005"); // "init" + NUL
        let mode = std::str::from_utf8(&entry[6 + 8..6 + 2 * 8]).unwrap();
        assert_eq!(mode, "000081ed"); // 0o100755
                                      // 110-byte header + 5 name bytes padded to 116, then data + pad = 120.
        assert_eq!(entry.len(), 120);
        assert_eq!(&entry[116..119], b"abc");
        let trailer = cpio_newc_entry("TRAILER!!!", 0, b"", 1, 1, 0, 0);
        assert!(trailer.windows(10).any(|w| w == b"TRAILER!!!"));
    }

    #[test]
    fn kernel_config_check_reports_each_required_option() {
        let good = REQUIRED_KERNEL_CONFIG.join("\n");
        assert!(check_kernel_config(&good).iter().all(|(_, ok)| *ok));
        let missing = good.replace("CONFIG_ACPI=y", "# CONFIG_ACPI is not set");
        let checks = check_kernel_config(&missing);
        assert_eq!(checks.len(), REQUIRED_KERNEL_CONFIG.len());
        assert!(
            !checks
                .iter()
                .find(|(w, _)| *w == "CONFIG_ACPI=y")
                .unwrap()
                .1
        );
    }

    #[test]
    fn formatter_extras_strip_usr_and_set_cpio_modes() {
        let members = make_tar(&[
            ("usr/sbin/mke2fs", 0o755, b"mke2fs", None),
            ("usr/lib/libext2fs.so.2.4", 0o644, b"ext2", None),
            ("usr/lib/libe2p.so", 0o644, b"e2p", None),
            ("usr/share/unrelated", 0o644, b"no", None),
        ]);
        let mut extras = BTreeMap::new();
        collect_extras(
            &tar_members(&members),
            &[
                "sbin/mke2fs",
                "usr/sbin/mke2fs",
                "usr/lib/libext2fs.so",
                "usr/lib/libe2p.so",
            ],
            &mut extras,
        );
        assert_eq!(extras["sbin/mke2fs"].0, 0o100755);
        assert_eq!(extras["lib/libext2fs.so.2.4"].0, 0o100644);
        assert!(extras.contains_key("lib/libe2p.so"));
        assert!(!extras.contains_key("share/unrelated"));
    }

    #[test]
    fn strace_member_collection_resolves_in_package_symlinks() {
        let members = make_tar(&[
            ("usr/bin/strace", 0o755, b"strace-bin", None),
            (
                "lib/ld-musl-x86_64.so.1",
                0o777,
                b"",
                Some("libc.musl-x86_64.so.1"),
            ),
            ("lib/libc.musl-x86_64.so.1", 0o755, b"libc", None),
            ("usr/lib/libz.so.1.2.13", 0o755, b"zlib", None),
        ]);
        let members = tar_members(&members);
        let collected = collect_members(&members, &["usr/bin/strace", "lib/ld-musl"]);
        assert_eq!(collected["strace"], b"strace-bin");
        // The loader symlink resolves to the real libc in the same apk.
        assert_eq!(collected["ld-musl-x86_64.so.1"], b"libc");
    }

    #[test]
    fn init_script_keeps_the_formatter_semantics() {
        let s = String::from_utf8_lossy(INIT_SCRIPT);
        for needle in [
            "zero-sail-format-data",
            "ZERO-SAIL-DATA-FORMATTED",
            "/sbin/mke2fs -t ext4 -F /dev/sda1",
            "/bin/busybox mke2fs /dev/sda1",
            "ZERO-SAIL-MBR-WRITTEN",
            "ZERO-SAIL-GUEST-MARKER-OK",
        ] {
            assert!(s.contains(needle), "missing {needle}");
        }
    }

    #[test]
    fn init_image_prefers_the_rust_init_when_embedded() {
        assert!(!init_image().is_empty());
        #[cfg(prep_init_rust)]
        assert_eq!(
            &init_image()[..4],
            b"\x7fELF",
            "the embedded /init must be the static Linux ELF from tools/prep-init"
        );
        #[cfg(not(prep_init_rust))]
        assert_eq!(init_image(), INIT_SCRIPT);
    }

    #[test]
    fn sha256_short_matches_the_full_digest_prefix() {
        let index = "P:linux-virt\nV:6.12.13-r0\nS:123456\nA:x86_64\n";
        let full = sha256_hex(index.as_bytes());
        assert_eq!(full.len(), 64);
        assert_eq!(sha256_short(index.as_bytes()), full[..16]);
    }
}
