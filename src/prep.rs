//! Guest-image preparation, ported from `scripts/prepare-android.py` and
//! `scripts/prepare-bliss.py` so first-run prep no longer needs Python.
//!
//! What the scripts did, kept identical here:
//! - download the guest ISO into `images/` (SourceForge; Houdini 9 sfs
//!   for Android-x86),
//! - reuse an already-downloaded file when its size matches, re-download
//!   on `--force` or a size mismatch (idempotent re-runs),
//! - verify the Bliss ISO's pinned SHA-256 (Android-x86 9.0-r2 pins only
//!   the size, exactly like the script),
//! - extract `kernel` + `initrd.img` from the ISO root into
//!   `images/<guest>/` for the direct-kernel boot layout.
//!
//! The one implementation change: the Python scripts shelled out to
//! `tar` for ISO9660 extraction; here a minimal ISO9660 reader does it
//! in-process (no external tar, no Python). Only the primary volume
//! descriptor is read (no Joliet/Rock Ridge): the root entries are
//! matched case-insensitively after stripping the `;1` version suffix,
//! which covers the Android-x86/Bliss root names (`kernel`,
//! `initrd.img`).

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use sha2::{Digest, Sha256};

// ---------------------------------------------------------------------
// Pinned specs (mirrors the two scripts)
// ---------------------------------------------------------------------

/// Android-x86 9.0-r2 ISO (SourceForge), same URL as
/// `scripts/prepare-android.py`.
pub(crate) const ANDROID_ISO_URL: &str =
    "https://downloads.sourceforge.net/project/android-x86/Release%209.0/android-x86_64-9.0-r2.iso";
pub(crate) const ANDROID_ISO_NAME: &str = "android-x86_64-9.0-r2.iso";
/// Bytes, per SourceForge Content-Length.
pub(crate) const ANDROID_ISO_SIZE: u64 = 965_738_496;

/// Intel Houdini 9 translator squashfs for ARM32 apps on x86. The
/// 9.0-r2 ISO does not bundle it (0-byte placeholder + a guest service
/// looping on houdini9_y.sfs), so the prep script fetches it separately
/// and the harness pushes it into the guest.
pub(crate) const HOUDINI_URL: &str = "http://dl.android-x86.org/houdini.php?v=9_y";
pub(crate) const HOUDINI_NAME: &str = "houdini9_y.sfs";
pub(crate) const HOUDINI_SIZE: u64 = 42_778_624;

/// One ISO variant: where it downloads from, what it is called, its
/// pinned size/sha256, and the `images/<subdir>/` the kernel+initrd land
/// in. Mirrors `VARIANTS` in `scripts/prepare-bliss.py` and the Android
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
/// `VARIANTS` in `scripts/prepare-bliss.py`.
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

/// How a post-download size mismatch is treated: ISOs fail (their size is
/// the integrity check), the Houdini sfs only warns like the script did.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SizeCheck {
    Strict,
    Warn,
}

/// `<dest>.part` staging path: downloads land here and are renamed into
/// place only after size/checksum verification, so a failed transfer can
/// never clobber an existing good file.
fn part_path(dest: &Path) -> PathBuf {
    let mut os = dest.as_os_str().to_owned();
    os.push(".part");
    PathBuf::from(os)
}

/// Idempotent cache rule shared by the ISO and the Houdini sfs: reuse
/// `dest` when it already has `expected_size` bytes; `--force` or a size
/// mismatch re-downloads. The new bytes go to `dest.part`; after the size
/// check (and the optional `verify` checksum closure) pass, the part file
/// is renamed over `dest`. The old file is kept on any failure. Returns
/// `true` when the existing file was reused. The downloader and verifier
/// are injected so unit tests never touch the network.
pub(crate) fn reuse_or_download<F>(
    dest: &Path,
    expected_size: u64,
    force: bool,
    size_check: SizeCheck,
    mut download: F,
    verify: Option<&dyn Fn(&Path) -> Result<(), String>>,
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
            match size_check {
                SizeCheck::Strict => {
                    return Err(format!(
                        "downloaded size {len} != expected {expected_size} ({})",
                        dest.display()
                    ))
                }
                SizeCheck::Warn => println!(
                    "WARNING: downloaded size {len} != expected {expected_size} (continuing; guest will tell us)"
                ),
            }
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
    fs::rename(&part, dest).map_err(|e| {
        let _ = fs::remove_file(&part);
        format!(
            "cannot move {} -> {}: {e} (is the ISO in use by QEMU?)",
            part.display(),
            dest.display()
        )
    })?;
    Ok(false)
}

/// HTTP client for prep downloads: user agent like the scripts, a connect
/// timeout, and a per-read (idle) timeout so a stalled mirror cannot hang a
/// multi-GB download forever. No total timeout: a slow but healthy
/// download must be allowed to finish.
fn http_client(user_agent: &str) -> Result<reqwest::blocking::Client, String> {
    // `read_timeout` is only exposed on the async builder; the blocking
    // builder is constructed from it (reqwest 0.12 `From` impl).
    let builder = reqwest::Client::builder()
        .user_agent(user_agent)
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(120));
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
        out.write_all(&buf[..n])
            .map_err(|e| format!("cannot write {}: {e}", dest.display()))?;
        done += n as u64;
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
        f.seek(SeekFrom::Start(entry.extent * ISO_SECTOR))
            .map_err(|e| format!("ISO seek failed: {e}"))?;
        let mut out =
            File::create(&dest).map_err(|e| format!("cannot create {}: {e}", dest.display()))?;
        let mut remaining = entry.size;
        let mut buf = vec![0u8; 1024 * 1024];
        while remaining > 0 {
            let take = remaining.min(buf.len() as u64) as usize;
            f.read_exact(&mut buf[..take])
                .map_err(|e| format!("cannot read {want} from ISO: {e}"))?;
            out.write_all(&buf[..take])
                .map_err(|e| format!("cannot write {}: {e}", dest.display()))?;
            remaining -= take as u64;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------
// Prep flows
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
    let verify_ref: Option<&dyn Fn(&Path) -> Result<(), String>> = if spec.sha256.is_some() {
        Some(&verify)
    } else {
        None
    };
    let reused = reuse_or_download(
        &paths.iso,
        spec.size,
        force,
        SizeCheck::Strict,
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

/// `scripts/prepare-android.py`: ISO by size, extract kernel/initrd, then
/// fetch the Houdini 9 sfs (size-checked with a warning, not fatal).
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
        SizeCheck::Warn,
        |dest| download(HOUDINI_URL, dest, &houdini, "fgo-emu-prep"),
        None,
    )?;
    let len = file_len(&houdini).unwrap_or(0);
    if reused {
        println!("Houdini cached: {} ({len} bytes)", houdini.display());
    }
    if len != HOUDINI_SIZE {
        println!(
            "WARNING: Houdini size {len} != expected {HOUDINI_SIZE} (continuing; guest will tell us)"
        );
    } else {
        let sha =
            sha256_file(&houdini).map_err(|e| format!("cannot hash {}: {e}", houdini.display()))?;
        println!(
            "Houdini ok: {} sha256:{}...",
            houdini.display(),
            short_sha(&sha)
        );
    }
    println!("\nReady. Boot it with:  zero-sail boot-android");
    Ok(())
}

/// `scripts/prepare-bliss.py`: ISO by size + pinned sha256, extract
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
/// (like `prepare-bliss.py --version`). `bliss16` defaults to version 16.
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

/// Usage text for `zero-sail prep --help`.
pub(crate) const PREP_USAGE: &str = "\
zero-sail prep — download/verify/extract guest images into images/

USAGE:
  zero-sail prep [--guest NAME] [--version 15|16] [--force]

Downloads the guest ISO (SourceForge), extracts kernel + initrd.img
into images/<guest>/, and for android-x86 also fetches the Houdini 9
sfs. Re-running reuses an already-downloaded file unless --force is
given (or its size does not match the pinned value). The Bliss ISOs are
also verified against their pinned SHA-256.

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

/// The `prep` subcommand: returns the process exit code.
pub(crate) fn run_prep(args: &[String]) -> ExitCode {
    if has_flag(args, "--help") || has_flag(args, "-h") {
        print!("{PREP_USAGE}");
        return ExitCode::SUCCESS;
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
    match prepare(guest, version, has_flag(args, "--force")) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("prep FAILED: {e}");
            ExitCode::FAILURE
        }
    }
}

// ---------------------------------------------------------------------
// Tests (no external network: the downloader is injected, HTTP is a
// loopback TcpListener, and the ISO is synthetic)
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(HOUDINI_URL, "http://dl.android-x86.org/houdini.php?v=9_y");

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
            SizeCheck::Strict,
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
            SizeCheck::Strict,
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
            SizeCheck::Strict,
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
            SizeCheck::Strict,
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
            SizeCheck::Strict,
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
            SizeCheck::Strict,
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
    fn warn_size_check_installs_short_file() {
        // Houdini parity: a size mismatch warns but still lands the file
        // (the next run re-downloads it).
        let dir = scratch_dir("warn-size");
        let dest = dir.join("houdini.sfs");
        let reused = reuse_or_download(
            &dest,
            8,
            false,
            SizeCheck::Warn,
            |p| {
                fs::write(p, vec![5u8; 4]).unwrap();
                Ok(())
            },
            None,
        )
        .unwrap();
        assert!(!reused);
        assert_eq!(fs::read(&dest).unwrap(), vec![5u8; 4]);
        remove_scratch(&dir);
    }

    #[test]
    fn downloader_error_propagates() {
        let dir = scratch_dir("dl-err");
        let dest = dir.join("nope.bin");
        let err = reuse_or_download(
            &dest,
            8,
            false,
            SizeCheck::Strict,
            |_| Err("network down".to_string()),
            None,
        )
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
    fn non_iso_input_fails_cleanly() {
        let dir = scratch_dir("not-iso");
        let bogus = dir.join("bogus.iso");
        fs::write(&bogus, vec![0u8; 4096]).unwrap();
        let err = extract_iso_files(&bogus, &dir.join("out"), &["kernel"]).unwrap_err();
        assert!(err.contains("not an ISO9660 image"), "{err}");
        remove_scratch(&dir);
    }
}
