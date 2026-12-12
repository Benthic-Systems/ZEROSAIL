//! Host-side guest preparation (`zero-sail prep ...`), the Rust ports of
//! `scripts/prepare-linux-smoke.py` and `scripts/prepare-strace-guest.py`
//! (both kept in the tree until live verification).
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
//! Downloads shell out to `curl` (no HTTP crate is in this branch's
//! dependency graph); everything else - gzip member iteration, tar parsing,
//! APK member extraction, cpio newc generation, gzip compression, SHA-256 -
//! is Rust. Caching matches the Python scripts: `images/cache/` is reused
//! unless `--force` (linux-smoke only; the strace script had no --force).

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use crate::hashing::sha256_short;

pub const ALPINE_REPO: &str = "https://dl-cdn.alpinelinux.org/alpine/v3.21/main/x86_64";
pub const BUSYBOX_URL: &str =
    "https://busybox.net/downloads/binaries/1.35.0-x86_64-linux-musl/busybox";
pub const MARKER: &str = "ZERO-SAIL-GUEST-MARKER-OK";

/// /init of the tiny initramfs: serial-console sentinel for `boot-linux`,
/// plus the one-shot data-disk formatter branch (see the script's comments).
pub const INIT_SCRIPT: &[u8] = include_bytes!("prep-init.sh");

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

// ------------------------------------------------------- pure parsing/math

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
pub fn gzip_members(data: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut rest = data;
    while !rest.is_empty() {
        let mut decoder = flate2::bufread::GzDecoder::new(rest);
        let mut chunk = Vec::new();
        if decoder.read_to_end(&mut chunk).is_err() {
            break;
        }
        let leftover = decoder.into_inner();
        if leftover.len() >= rest.len() {
            break; // no progress: malformed data
        }
        out.push(chunk);
        rest = leftover;
    }
    out
}

/// Every regular-file/symlink member of an .apk, across all gzip members.
pub fn apk_members(data: &[u8]) -> Vec<TarMember> {
    let mut out = Vec::new();
    for chunk in gzip_members(data) {
        out.extend(tar_members(&chunk));
    }
    out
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
    add("init", 0o100755, INIT_SCRIPT, 1, 0, 0);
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
    std::fs::write(out, gz).map_err(|e| format!("write {}: {e}", out.display()))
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
            let target = if target.starts_with('/') {
                target
            } else if parent.is_empty() {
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
    let data = std::fs::read(apk).map_err(|e| format!("read {}: {e}", apk.display()))?;
    let mut found_kernel = false;
    let mut found_config = false;
    let mut sd_mod: Option<Vec<u8>> = None;
    for m in apk_members(&data) {
        if m.symlink {
            continue;
        }
        if m.name == "boot/vmlinuz-virt" {
            std::fs::write(kernel_out, &m.data)
                .map_err(|e| format!("write {}: {e}", kernel_out.display()))?;
            found_kernel = true;
        } else if m.name.starts_with("boot/config-") {
            std::fs::write(config_out, &m.data)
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
    let mut decoder = flate2::read::GzDecoder::new(data);
    let mut out = Vec::new();
    decoder
        .read_to_end(&mut out)
        .map_err(|e| format!("gunzip: {e}"))?;
    Ok(out)
}

// ------------------------------------------------------------- downloads

static TEMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn curl(url: &str, dest: &Path) -> Result<(), String> {
    // TODO(merge): main's prep branch uses reqwest; consolidate this
    // downloader onto it when rust-port is merged (no HTTP crate exists on
    // this branch). Until then curl is the transport, but the transfer is
    // staged and bounded so an interrupted/stalled download can never be
    // mistaken for a cache hit:
    //  - write to <dest>.part and rename only after a non-empty transfer,
    //  - abort after 60 s below 1 KiB/s (a stalled mirror cannot hang prep).
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let mut part_os = dest.as_os_str().to_os_string();
    part_os.push(".part");
    let part = PathBuf::from(part_os);
    let _ = std::fs::remove_file(&part);
    let status = Command::new("curl")
        .args([
            "-fsSL",
            "--retry",
            "3",
            "--connect-timeout",
            "30",
            "--speed-limit",
            "1024",
            "--speed-time",
            "60",
            "-o",
        ])
        .arg(&part)
        .arg(url)
        .status()
        .map_err(|e| format!("cannot run curl ({e}); install curl to fetch guest images"))?;
    if !status.success() {
        let _ = std::fs::remove_file(&part);
        return Err(format!("curl failed for {url} ({status})"));
    }
    let len = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    if len == 0 {
        let _ = std::fs::remove_file(&part);
        return Err(format!("curl wrote no data for {url}"));
    }
    // Windows rename does not replace an existing file.
    let _ = std::fs::remove_file(dest);
    std::fs::rename(&part, dest)
        .map_err(|e| format!("rename {} -> {}: {e}", part.display(), dest.display()))
}

/// Download to `dest` unless it is already a non-empty cache file
/// (`force` re-downloads), mirroring the Python `download()`.
pub fn download_cached(url: &str, dest: &Path, force: bool) -> Result<PathBuf, String> {
    if !force {
        if let Ok(meta) = std::fs::metadata(dest) {
            if meta.len() > 0 {
                println!("cache hit: {} ({} bytes)", dest.display(), meta.len());
                return Ok(dest.to_path_buf());
            }
        }
    }
    if force && dest.exists() {
        let _ = std::fs::remove_file(dest);
    }
    println!("downloading {url} -> {}", dest.display());
    curl(url, dest)?;
    let len = std::fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
    println!("  {len} bytes");
    Ok(dest.to_path_buf())
}

/// Fresh download into a temp file, read into memory, temp removed.
fn fetch_bytes(url: &str) -> Result<Vec<u8>, String> {
    let seq = TEMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let tmp =
        std::env::temp_dir().join(format!("zero-sail-fetch-{}-{seq}.tmp", std::process::id()));
    let result = curl(url, &tmp)
        .and_then(|()| std::fs::read(&tmp).map_err(|e| format!("read {}: {e}", tmp.display())));
    let _ = std::fs::remove_file(&tmp);
    result
}

/// Fetch and parse `APKINDEX.tar.gz` from an Alpine repo into index text.
pub fn fetch_apkindex(repo: &str) -> Result<String, String> {
    let url = format!("{repo}/APKINDEX.tar.gz");
    println!("fetching Alpine APKINDEX from {url} ...");
    let data = fetch_bytes(&url)?;
    for chunk in gzip_members(&data) {
        for m in tar_members(&chunk) {
            if m.name == "APKINDEX" && !m.symlink {
                return Ok(String::from_utf8_lossy(&m.data).into_owned());
            }
        }
    }
    Err("APKINDEX not found in APKINDEX.tar.gz".to_string())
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
        let actual = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if size > 0 && actual != size {
            println!("WARNING: apk size {actual} != APKINDEX size {size}");
        }
        Ok(path)
    }
}

// -------------------------------------------------------------- commands

/// `prep linux-smoke [--force]`: full parity with prepare-linux-smoke.py.
pub fn run_linux_smoke(force: bool) -> Result<(), String> {
    std::fs::create_dir_all("images/cache").map_err(|e| format!("create images/cache: {e}"))?;
    let mut ctx = PrepCtx::new(force);

    let apk = ctx.fetch_apk("linux-virt")?;
    let kernel = PathBuf::from("images/vmlinuz-virt");
    let config_path = PathBuf::from("images/config-virt");
    let sd_mod = extract_apk(&apk, &kernel, &config_path)?;
    let kernel_len = std::fs::metadata(&kernel).map(|m| m.len()).unwrap_or(0);
    let kernel_sha = std::fs::read(&kernel)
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
        let data = std::fs::read(&apk).map_err(|e| format!("read {}: {e}", apk.display()))?;
        collect_extras(&apk_members(&data), wanted, &mut extras);
    }
    println!("formatter extras: {:?}", extras.keys().collect::<Vec<_>>());

    println!("checking kernel config ...");
    let config_bytes =
        std::fs::read(&config_path).map_err(|e| format!("read {}: {e}", config_path.display()))?;
    let config = String::from_utf8_lossy(&config_bytes);
    let checks = check_kernel_config(&config);
    for (what, ok) in &checks {
        println!("  {} {what}", if *ok { "ok " } else { "MISS" });
    }
    if !checks.iter().all(|(_, ok)| *ok) {
        return Err("kernel lacks required built-in options; boot test would not work".to_string());
    }

    let busybox_path = download_cached(BUSYBOX_URL, &ctx.cache.join("busybox"), force)?;
    let busybox = std::fs::read(&busybox_path)
        .map_err(|e| format!("read {}: {e}", busybox_path.display()))?;
    if busybox.get(..4) != Some(b"\x7fELF") {
        return Err("busybox download is not an ELF binary".to_string());
    }

    let initrd = PathBuf::from("images/initramfs-busybox.cpio.gz");
    build_initramfs(&busybox, &sd_mod, &extras, &initrd)?;
    let initrd_len = std::fs::metadata(&initrd).map(|m| m.len()).unwrap_or(0);
    let initrd_sha = std::fs::read(&initrd)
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

/// `prep strace-guest`: full parity with prepare-strace-guest.py.
pub fn run_strace_guest() -> Result<(), String> {
    let cache = PathBuf::from("images/cache");
    let outdir = PathBuf::from("images/strace-guest");
    std::fs::create_dir_all(&cache).map_err(|e| format!("create {}: {e}", cache.display()))?;
    std::fs::create_dir_all(&outdir).map_err(|e| format!("create {}: {e}", outdir.display()))?;
    let mut ctx = PrepCtx::new(false);
    let mut collected: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for (pkg, prefixes) in STRACE_PLAN {
        let apk = ctx.fetch_apk(pkg)?;
        let data = std::fs::read(&apk).map_err(|e| format!("read {}: {e}", apk.display()))?;
        let members = apk_members(&data);
        for (base, bytes) in collect_members(&members, prefixes) {
            println!("{pkg}: {base} ({} bytes)", bytes.len());
            collected.insert(base, bytes);
        }
    }
    for (base, data) in &collected {
        std::fs::write(outdir.join(base), data)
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

/// Entry point for `zero-sail prep <linux-smoke|strace-guest> [--force]`.
pub fn run(args: &[String]) -> ExitCode {
    let force = args.iter().any(|a| a == "--force");
    let result = match args.get(1).map(String::as_str) {
        Some("linux-smoke") => run_linux_smoke(force),
        Some("strace-guest") => run_strace_guest(),
        _ => {
            eprintln!("usage: zero-sail prep <linux-smoke|strace-guest> [--force]");
            return ExitCode::FAILURE;
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("prep FAILED: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hashing::sha256_hex;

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
        let members = gzip_members(&apk);
        assert_eq!(members.len(), 2);
        assert_eq!(members[0], t1);
        assert_eq!(members[1], t2);
        // And the combined APK view sees both files.
        let names: Vec<String> = apk_members(&apk).into_iter().map(|m| m.name).collect();
        assert_eq!(names, vec!["a".to_string(), "b".to_string()]);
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
        let mode = std::str::from_utf8(&entry[6 + 1 * 8..6 + 2 * 8]).unwrap();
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
    fn sha256_short_matches_the_full_digest_prefix() {
        let index = "P:linux-virt\nV:6.12.13-r0\nS:123456\nA:x86_64\n";
        let full = sha256_hex(index.as_bytes());
        assert_eq!(full.len(), 64);
        assert_eq!(sha256_short(index.as_bytes()), full[..16]);
    }
}
