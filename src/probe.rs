//! Phase 0: hardware / OS probe.
//!
//! Answers, on the host machine: OS + arch, CPU virtualization capability
//! (via CPUID directly — WMI's SLAT fields are unreliable on AMD once a
//! hypervisor is present), memory, disks, and which QEMU accelerator to use.

use serde::Serialize;
use sysinfo::{Disks, System};

/// One host disk/volume as reported by sysinfo (kind may be enriched on
/// Windows; see `enrich_disk_kinds`).
#[derive(Debug, Serialize)]
pub struct DiskInfo {
    /// Mount point (e.g. drive letter / path) as sysinfo reports it.
    pub mount: String,
    /// Volume/device name as sysinfo reports it.
    pub name: String,
    /// sysinfo DiskKind: "SSD", "HDD", or "Unknown". A big HDD must not win
    /// over a smaller SSD for VM image placement — builds and guest I/O
    /// are far too latency-sensitive for spinning disks.
    pub kind: String,
    /// Total capacity in bytes (sysinfo total space).
    pub total_bytes: u64,
    /// Free space in bytes (sysinfo available space).
    pub free_bytes: u64,
}

/// Full host probe result: OS/CPU/virtualization facts, memory, ranked
/// disks, the recommended QEMU accelerator, and human-readable notes.
/// Serialized as-is by `probe --json`.
#[derive(Debug, Serialize)]
pub struct ProbeReport {
    /// `std::env::consts::OS` ("windows" / "linux" / "macos" / ...).
    pub os: String,
    /// sysinfo OS name; empty if unavailable.
    pub os_name: String,
    /// sysinfo OS version; empty if unavailable.
    pub os_version: String,
    /// `std::env::consts::ARCH` (e.g. "x86_64" / "aarch64").
    pub arch: String,
    /// Brand string of the first logical CPU (trimmed); empty if none.
    pub cpu_brand: String,
    /// Number of logical CPUs sysinfo enumerated.
    pub logical_cpus: usize,
    /// CPUID.01H:ECX[31] — a hypervisor is already running (e.g. VBS/Hyper-V on Windows).
    pub hypervisor_present_cpuid: bool,
    /// AMD SVM (CPUID Fn8000_0001_ECX[2]) or Intel VMX (CPUID.01H:ECX[5]);
    /// the value is whether either bit is set. Always `Some` on x86_64;
    /// `None` only on non-x86_64 builds, where CPUID is not probed at all.
    pub hardware_virtualization: Option<bool>,
    /// AMD nested paging (CPUID Fn8000_000A_EDX[0]). Intel EPT is not probed here.
    pub nested_paging_amd: Option<bool>,
    /// Where the virt/SLAT values came from: "cpuid", or
    /// "inferred-running-hypervisor" when a hypervisor is masking CPUID
    /// (a running Windows hypervisor/VBS itself requires hardware virt + SLAT).
    pub hardware_virtualization_source: String,
    /// Total physical RAM in bytes (sysinfo).
    pub total_memory_bytes: u64,
    /// Currently available RAM in bytes (sysinfo); drives the low-RAM note.
    pub available_memory_bytes: u64,
    /// Disks ranked best-first for VM images: SSDs before HDDs before
    /// unknown kind, then most free space first (see `run`).
    pub disks: Vec<DiskInfo>,
    /// Output of `recommend_accel` for this host (e.g. "whpx" / "kvm" /
    /// "hvf" / "tcg").
    pub recommended_accel: String,
    /// Human-readable warnings/observations (hypervisor present, virt
    /// inferred, low RAM, preferred disk, TCG fallback). May be empty.
    pub notes: Vec<String>,
}

#[cfg(target_arch = "x86_64")]
fn cpuid(leaf: u32, subleaf: u32) -> (u32, u32, u32, u32) {
    // __cpuid_count is safe to call with any leaf/subleaf values;
    // unsupported leaves return zeros on real hardware.
    let r = core::arch::x86_64::__cpuid_count(leaf, subleaf);
    (r.eax, r.ebx, r.ecx, r.edx)
}

#[cfg(target_arch = "x86_64")]
fn cpu_virtualization() -> (bool, Option<bool>, Option<bool>) {
    let (_eax, _ebx, ecx1, _edx1) = cpuid(1, 0);
    let hypervisor_present = ecx1 & (1 << 31) != 0;
    let vmx = ecx1 & (1 << 5) != 0;

    let (max_ext, _b, _c, _d) = cpuid(0x8000_0000, 0);
    let mut svm = None;
    let mut nested_paging = None;
    if max_ext >= 0x8000_0001 {
        let (_a, _b, ecx_ext, _d) = cpuid(0x8000_0001, 0);
        svm = Some(ecx_ext & (1 << 2) != 0);
    }
    if max_ext >= 0x8000_000A {
        let (_a, _b, _c, edx_svm) = cpuid(0x8000_000A, 0);
        nested_paging = Some(edx_svm & 1 != 0);
    }
    (
        hypervisor_present,
        Some(vmx || svm.unwrap_or(false)),
        nested_paging.or(svm),
    )
}

#[cfg(not(target_arch = "x86_64"))]
fn cpu_virtualization() -> (bool, Option<bool>, Option<bool>) {
    (false, None, None)
}

/// Drive letter from a sysinfo mount point (`C:\`, `c:`, `D:/data`, an
/// extended-length `\\?\E:\`): the uppercase ASCII letter, or `None` when
/// the mount does not start with `<letter>:`. Pure — unit-tested.
#[cfg_attr(not(windows), allow(dead_code))]
fn drive_letter_from_mount(mount: &str) -> Option<char> {
    let s = mount.trim();
    let s = s
        .strip_prefix("\\\\?\\")
        .or_else(|| s.strip_prefix("//?/"))
        .unwrap_or(s);
    let b = s.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        Some((b[0] as char).to_ascii_uppercase())
    } else {
        None
    }
}

/// Parse a `DEVICE_SEEK_PENALTY_DESCRIPTOR` (the reply to
/// `IOCTL_STORAGE_QUERY_PROPERTY` / `StorageDeviceSeekPenaltyProperty`):
/// `Version` u32 @0 (ignored — observed values are not assumed to be 1),
/// `Size` u32 @4, `IncursSeekPenalty` BOOLEAN @8. Returns `"HDD"` when the
/// seek-penalty byte is non-zero (a spinning disk seeks), else `"SSD"`.
/// The size field must lie in `9..=bytes.len()`; anything else is `None`.
/// Pure — unit-tested.
#[cfg_attr(not(windows), allow(dead_code))]
fn parse_seek_penalty(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() < 9 {
        return None;
    }
    let size = u32::from_le_bytes(bytes[4..8].try_into().ok()?) as usize;
    if !(9..=bytes.len()).contains(&size) {
        return None;
    }
    Some(if bytes[8] != 0 { "HDD" } else { "SSD" })
}

/// Parse a `VOLUME_DISK_EXTENTS` reply
/// (`IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS`): `NumberOfDiskExtents` u32 @0,
/// then `DISK_EXTENT`s of 24 bytes each starting at offset 8 (header
/// padding + `DiskNumber` u32 at the head of each extent). Bounds-checked
/// with checked arithmetic before any allocation; a count of 0 or a
/// buffer too short for the claimed extents is `None`. Disk numbers are
/// returned in extent order, duplicates retained (callers dedupe). Pure —
/// unit-tested.
#[cfg_attr(not(windows), allow(dead_code))]
fn parse_volume_disk_extents(bytes: &[u8]) -> Option<Vec<u32>> {
    if bytes.len() < 8 {
        return None;
    }
    let count = u32::from_le_bytes(bytes[0..4].try_into().ok()?) as usize;
    if count == 0 {
        return None;
    }
    let need = 8usize.checked_add(count.checked_mul(24)?)?;
    if need > bytes.len() {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let off = 8 + i * 24;
        out.push(u32::from_le_bytes(bytes[off..off + 4].try_into().ok()?));
    }
    Some(out)
}

/// The one kind every entry agrees on: `Some` only for a non-empty list of
/// identical `Some`s. A spanned volume over mixed media, or any disk that
/// failed to answer, yields `None` (caller leaves sysinfo's kind
/// untouched rather than guessing). Pure — unit-tested.
#[cfg_attr(not(windows), allow(dead_code))]
fn unanimous_kind(kinds: &[Option<&'static str>]) -> Option<&'static str> {
    let first = kinds.first().copied().flatten()?;
    if kinds.iter().all(|k| *k == Some(first)) {
        Some(first)
    } else {
        None
    }
}

/// sysinfo's disk kind is often "Unknown" on Windows. Enrich it natively:
/// drive letter -> `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` -> distinct
/// `\\.\PhysicalDriveN` seek-penalty per physical disk (all must agree),
/// falling back to the seek-penalty query on the volume handle itself
/// when the extents path is unavailable. The whole lookup runs on a
/// worker thread bounded by a 10 s `recv_timeout` (the bound the old
/// PowerShell/CIM enrichment used via `run_with_timeout`), and **every**
/// failure — open, ioctl, parse, disagreement, timeout — leaves the
/// sysinfo value untouched. On this host the spike verified this agrees
/// with the `Get-PhysicalDisk` CIM ground truth (PD0=HDD, PD1/PD2=SSD)
/// from a non-admin access-0 open.
#[cfg(windows)]
fn enrich_disk_kinds(disks: &mut [DiskInfo]) {
    use std::collections::HashMap;
    let mounts: Vec<String> = disks.iter().map(|d| d.mount.clone()).collect();
    let (tx, rx) = std::sync::mpsc::channel::<HashMap<char, &'static str>>();
    std::thread::spawn(move || {
        let _ = tx.send(native_disk_kinds(&mounts));
    });
    let Ok(by_letter) = rx.recv_timeout(std::time::Duration::from_secs(10)) else {
        return;
    };
    for d in disks.iter_mut() {
        if let Some(letter) = drive_letter_from_mount(&d.mount) {
            if let Some(kind) = by_letter.get(&letter) {
                d.kind = (*kind).to_string();
            }
        }
    }
}

#[cfg(not(windows))]
fn enrich_disk_kinds(_disks: &mut [DiskInfo]) {}

/// RAII wrapper for a raw Win32 handle: closed on drop, so every early
/// return in the IOCTL path releases it.
#[cfg(windows)]
struct ClosedHandle(windows::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Drop for ClosedHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

/// Open a device path (`\\.\C:`, `\\.\PhysicalDriveN`) with access 0 —
/// enough for the storage/volume IOCTLs below and usable non-admin (the
/// seek-penalty spike opened physical drives this way). Shared read/write
/// so an in-use volume/disk does not refuse the open.
#[cfg(windows)]
fn open_device(path: &str) -> Option<ClosedHandle> {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    let wide: Vec<u16> = path
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let handle = unsafe {
        CreateFileW(
            windows::core::PCWSTR(wide.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            HANDLE(0),
        )
    }
    .ok()?;
    Some(ClosedHandle(handle))
}

/// One synchronous `DeviceIoControl`; returns the byte count reported in
/// `lpBytesReturned` (validated against the output buffer), `None` on any
/// failure.
#[cfg(windows)]
fn device_ioctl(
    handle: windows::Win32::Foundation::HANDLE,
    code: u32,
    input: Option<&[u8]>,
    out: &mut [u8],
) -> Option<usize> {
    use std::ffi::c_void;
    let mut returned: u32 = 0;
    let (in_ptr, in_len): (Option<*const c_void>, u32) = match input {
        Some(bytes) if !bytes.is_empty() => {
            (Some(bytes.as_ptr().cast::<c_void>()), bytes.len() as u32)
        }
        _ => (None, 0),
    };
    unsafe {
        windows::Win32::System::IO::DeviceIoControl(
            handle,
            code,
            in_ptr,
            in_len,
            Some(out.as_mut_ptr().cast::<c_void>()),
            out.len() as u32,
            Some(&mut returned),
            None,
        )
    }
    .ok()?;
    let n = returned as usize;
    if n > out.len() {
        return None;
    }
    Some(n)
}

/// Seek-penalty kind for an open volume/physical-drive handle, via
/// `IOCTL_STORAGE_QUERY_PROPERTY` with `StorageDeviceSeekPenaltyProperty`.
#[cfg(windows)]
fn seek_penalty_kind(handle: windows::Win32::Foundation::HANDLE) -> Option<&'static str> {
    use windows::Win32::System::Ioctl::{
        IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery, StorageDeviceSeekPenaltyProperty,
        STORAGE_PROPERTY_QUERY,
    };
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceSeekPenaltyProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    let input = unsafe {
        std::slice::from_raw_parts(
            std::ptr::addr_of!(query).cast::<u8>(),
            std::mem::size_of::<STORAGE_PROPERTY_QUERY>(),
        )
    };
    let mut out = [0u8; 64];
    let n = device_ioctl(handle, IOCTL_STORAGE_QUERY_PROPERTY, Some(input), &mut out)?;
    parse_seek_penalty(&out[..n])
}

/// Seek-penalty kind for `\\.\PhysicalDrive{index}`.
#[cfg(windows)]
fn physical_drive_kind(index: u32) -> Option<&'static str> {
    let handle = open_device(&format!(r"\\.\PhysicalDrive{index}"))?;
    seek_penalty_kind(handle.0)
}

/// Kind for one drive letter: volume extents -> distinct physical drives
/// (unanimous agreement required; a spanned/mixed or unanswerable extent
/// set yields `None`, never a guess), else the volume-handle fallback
/// seek-penalty query (on the spike host this answered reliably only for
/// `C:`, hence fallback-only).
#[cfg(windows)]
fn disk_kind_for_letter(letter: char) -> Option<&'static str> {
    use windows::Win32::Storage::FileSystem::IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS;
    let volume = open_device(&format!(r"\\.\{letter}:"))?;
    let mut buf = [0u8; 1024];
    if let Some(n) = device_ioctl(
        volume.0,
        IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
        None,
        &mut buf,
    ) {
        if let Some(extents) = parse_volume_disk_extents(&buf[..n]) {
            // Distinct physical disks, first-seen order.
            let mut distinct: Vec<u32> = Vec::new();
            for disk in extents {
                if !distinct.contains(&disk) {
                    distinct.push(disk);
                }
            }
            let kinds: Vec<Option<&'static str>> =
                distinct.iter().map(|&d| physical_drive_kind(d)).collect();
            return unanimous_kind(&kinds);
        }
    }
    seek_penalty_kind(volume.0)
}

/// Letter -> kind for every mount that carries a drive letter and
/// answers. Runs on the bounded worker thread (see `enrich_disk_kinds`).
#[cfg(windows)]
fn native_disk_kinds(
    mounts: &[String],
) -> std::collections::HashMap<char, &'static str> {
    let mut letters: Vec<char> = Vec::new();
    for mount in mounts {
        if let Some(letter) = drive_letter_from_mount(mount) {
            if !letters.contains(&letter) {
                letters.push(letter);
            }
        }
    }
    let mut out = std::collections::HashMap::new();
    for letter in letters {
        if let Some(kind) = disk_kind_for_letter(letter) {
            out.insert(letter, kind);
        }
    }
    out
}

/// Pick the QEMU accelerator for this host. Pure function — unit-tested.
///
/// Mapping: Windows x86_64 with hardware virt -> "whpx"; Linux
/// x86_64/aarch64 with hardware virt -> "kvm"; macOS aarch64 -> "hvf"
/// (native ARM64 guest via Hypervisor.framework, virt flag not checked);
/// macOS x86_64 with hardware virt -> "hvf". Everything else (including
/// any host without a detected hardware-virt path) falls back to "tcg"
/// (software emulation).
pub fn recommend_accel(os: &str, arch: &str, has_hardware_virt: bool) -> &'static str {
    match (os, arch) {
        ("windows", "x86_64") if has_hardware_virt => "whpx",
        ("linux", "x86_64") | ("linux", "aarch64") if has_hardware_virt => "kvm",
        // Apple Silicon hosts an ARM64 guest natively via Hypervisor.framework.
        ("macos", "aarch64") => "hvf",
        ("macos", "x86_64") if has_hardware_virt => "hvf",
        _ => "tcg",
    }
}

/// Whether hardware virtualization counts as present for `recommend_accel`:
/// a running hypervisor proves it (the CPUID virt bits are masked while one
/// runs; see `run`), otherwise the raw CPUID virt bit decides. Shared by
/// `run` and `recommended_accel_only` so the two derivations cannot drift.
fn has_hardware_virt(hypervisor_present: bool, cpuid_virt: Option<bool>) -> bool {
    hypervisor_present || cpuid_virt.unwrap_or(false)
}

/// Recommended accelerator without the full probe: compile-time OS/arch plus
/// the CPUID virtualization check only — no `System::new_all`, no disk
/// enumeration, and no Windows PowerShell/CIM enrichment (`enrich_disk_kinds`
/// stays exclusive to `run`, i.e. the `probe` subcommand). Every other
/// subcommand needs only this string for its default `--accel`.
///
/// Replicates `run`'s derivation exactly: `cpu_virtualization` reports a
/// running hypervisor as present, which `has_hardware_virt` counts as
/// hardware virtualization available; on non-x86_64 the CPUID helper
/// returns `None`, so the result falls back per `recommend_accel` (e.g.
/// macOS aarch64 still yields "hvf", linux aarch64 yields "tcg").
pub fn recommended_accel_only() -> String {
    let (hypervisor_present, cpuid_virt, _cpuid_nested) = cpu_virtualization();
    recommend_accel(
        std::env::consts::OS,
        std::env::consts::ARCH,
        has_hardware_virt(hypervisor_present, cpuid_virt),
    )
    .to_string()
}

/// Collect the full probe report: sysinfo OS/CPU/memory/disks, direct
/// CPUID virtualization bits, the hypervisor-present inference, Windows
/// disk-kind enrichment, disk ranking (SSD, then HDD, then unknown;
/// most free space first within a kind), the recommended accelerator,
/// and advisory notes. On non-x86_64 builds CPUID is not probed, so the
/// virt fields are `false`/`None` with source "cpuid".
pub fn run() -> ProbeReport {
    let sys = System::new_all();
    let os = std::env::consts::OS.to_string();
    let arch = std::env::consts::ARCH.to_string();

    let (hypervisor_present, cpuid_virt, cpuid_nested) = cpu_virtualization();
    // A running hypervisor masks the virt-extension bits in CPUID (observed
    // on Windows/VBS: SVM reads false on a Ryzen while VBS is up). Presence
    // of the hypervisor itself proves hardware virtualization + SLAT, since
    // it could not be running otherwise — report that honestly as inferred.
    let (hardware_virt, nested_paging, virt_source) = if hypervisor_present {
        (Some(true), Some(true), "inferred-running-hypervisor")
    } else {
        (cpuid_virt, cpuid_nested, "cpuid")
    };
    let has_virt = has_hardware_virt(hypervisor_present, cpuid_virt);

    let mut disks: Vec<DiskInfo> = Disks::new_with_refreshed_list()
        .iter()
        .map(|d| DiskInfo {
            mount: d.mount_point().to_string_lossy().into_owned(),
            name: d.name().to_string_lossy().into_owned(),
            kind: format!("{:?}", d.kind()),
            total_bytes: d.total_space(),
            free_bytes: d.available_space(),
        })
        .collect();
    enrich_disk_kinds(&mut disks);
    // Prefer SSDs over HDDs, then most free space.
    let kind_rank = |kind: &str| match kind {
        "SSD" => 0,
        "HDD" => 1,
        _ => 2,
    };
    disks.sort_by(|a, b| {
        kind_rank(&a.kind)
            .cmp(&kind_rank(&b.kind))
            .then_with(|| b.free_bytes.cmp(&a.free_bytes))
    });

    let total_memory_bytes = sys.total_memory();
    let available_memory_bytes = sys.available_memory();
    let recommended_accel = recommend_accel(&os, &arch, has_virt).to_string();

    let mut notes = Vec::new();
    if os == "windows" && hypervisor_present {
        notes.push(
            "Windows hypervisor already present (VBS/Hyper-V). Verify the WHP feature \
             elevated: Get-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform"
                .to_string(),
        );
    }
    if virt_source == "inferred-running-hypervisor" {
        notes.push(
            "CPUID virt bits are masked while a hypervisor runs; hardware virtualization \
             and SLAT (nested paging) inferred from the running hypervisor, not CPUID."
                .to_string(),
        );
    }
    if available_memory_bytes < 4 * 1024 * 1024 * 1024 {
        notes.push(
            "Free RAM is low (<4 GiB): free memory or reboot before allocating a guest."
                .to_string(),
        );
    }
    if let Some(preferred) = disks.first() {
        notes.push(format!(
            "Preferred disk for VM images: {} ({}, {:.1} GiB free) — SSDs rank before HDDs.",
            preferred.mount,
            preferred.kind,
            preferred.free_bytes as f64 / 1073741824.0
        ));
    }
    if recommended_accel == "tcg" {
        notes.push(
            "No hardware virtualization path detected; QEMU will fall back to slow TCG emulation."
                .to_string(),
        );
    }

    ProbeReport {
        os,
        // sysinfo 0.30 exposes these as associated functions, not methods.
        os_name: System::name().unwrap_or_default(),
        os_version: System::os_version().unwrap_or_default(),
        arch,
        cpu_brand: sys
            .cpus()
            .first()
            .map(|c| c.brand().trim().to_string())
            .unwrap_or_default(),
        logical_cpus: sys.cpus().len(),
        hypervisor_present_cpuid: hypervisor_present,
        hardware_virtualization: hardware_virt,
        nested_paging_amd: nested_paging,
        hardware_virtualization_source: virt_source.to_string(),
        total_memory_bytes,
        available_memory_bytes,
        disks,
        recommended_accel,
        notes,
    }
}

/// Print a probe report in the human-readable format used by the
/// `probe` subcommand (without `--json`): OS/CPU/virt/RAM lines, the
/// recommended accelerator, the ranked disk list, and any notes.
pub fn print_human(r: &ProbeReport) {
    println!("== zero-sail hardware probe ==");
    println!("OS:            {} {} ({})", r.os_name, r.os_version, r.os);
    println!("Arch:          {}", r.arch);
    println!(
        "CPU:           {} ({} logical)",
        r.cpu_brand, r.logical_cpus
    );
    println!(
        "Hypervisor already present (CPUID): {}",
        r.hypervisor_present_cpuid
    );
    println!(
        "Hardware virtualization (SVM/VMX): {:?} (via {})",
        r.hardware_virtualization, r.hardware_virtualization_source
    );
    println!(
        "SLAT / AMD nested paging:          {:?}",
        r.nested_paging_amd
    );
    println!(
        "RAM:           {:.1} GiB total, {:.1} GiB available",
        r.total_memory_bytes as f64 / 1073741824.0,
        r.available_memory_bytes as f64 / 1073741824.0
    );
    println!("Recommended QEMU accel: {}", r.recommended_accel);
    println!("Disks (SSDs first, then by free space):");
    for d in &r.disks {
        println!(
            "  {:<6} {:<8} {:<24} {:.1} GiB free / {:.1} GiB total",
            d.mount,
            d.kind,
            d.name,
            d.free_bytes as f64 / 1073741824.0,
            d.total_bytes as f64 / 1073741824.0
        );
    }
    if !r.notes.is_empty() {
        println!("Notes:");
        for n in &r.notes {
            println!("  - {n}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        drive_letter_from_mount, has_hardware_virt, parse_seek_penalty,
        parse_volume_disk_extents, recommend_accel, unanimous_kind,
    };

    #[test]
    fn accel_selection() {
        assert_eq!(recommend_accel("windows", "x86_64", true), "whpx");
        assert_eq!(recommend_accel("windows", "x86_64", false), "tcg");
        assert_eq!(recommend_accel("linux", "x86_64", true), "kvm");
        assert_eq!(recommend_accel("linux", "aarch64", true), "kvm");
        assert_eq!(recommend_accel("macos", "aarch64", false), "hvf");
        assert_eq!(recommend_accel("macos", "x86_64", true), "hvf");
        assert_eq!(recommend_accel("macos", "x86_64", false), "tcg");
        assert_eq!(recommend_accel("freebsd", "x86_64", true), "tcg");
    }

    #[test]
    fn hardware_virt_inference() {
        // A running hypervisor proves hardware virt even when the CPUID
        // virt bits are masked (None) or read false.
        assert!(has_hardware_virt(true, Some(false)));
        assert!(has_hardware_virt(true, None));
        assert!(has_hardware_virt(false, Some(true)));
        assert!(!has_hardware_virt(false, Some(false)));
        assert!(!has_hardware_virt(false, None));
    }

    #[test]
    fn drive_letter_from_mount_cases() {
        assert_eq!(drive_letter_from_mount("C:\\"), Some('C'));
        assert_eq!(drive_letter_from_mount("c:"), Some('C'));
        assert_eq!(drive_letter_from_mount("D:/data"), Some('D'));
        assert_eq!(drive_letter_from_mount("  E:\\"), Some('E'));
        assert_eq!(drive_letter_from_mount("\\\\?\\F:\\"), Some('F'));
        assert_eq!(drive_letter_from_mount("//?/G:/"), Some('G'));
        assert_eq!(drive_letter_from_mount(""), None);
        assert_eq!(drive_letter_from_mount("CC:\\"), None);
        assert_eq!(drive_letter_from_mount("1:\\"), None);
        assert_eq!(drive_letter_from_mount("\\\\server\\share"), None);
        assert_eq!(drive_letter_from_mount("/"), None);
    }

    #[test]
    fn seek_penalty_parser_cases() {
        // DEVICE_SEEK_PENALTY_DESCRIPTOR: Version u32 @0, Size u32 @4,
        // IncursSeekPenalty @8; rest reserved.
        let buf = |version: u32, size: u32, penalty: u8, len: usize| {
            let mut b = vec![0u8; len];
            if len >= 4 {
                b[0..4].copy_from_slice(&version.to_le_bytes());
            }
            if len >= 8 {
                b[4..8].copy_from_slice(&size.to_le_bytes());
            }
            if len > 8 {
                b[8] = penalty;
            }
            b
        };
        assert_eq!(parse_seek_penalty(&buf(1, 12, 0, 12)), Some("SSD"));
        assert_eq!(parse_seek_penalty(&buf(1, 12, 1, 12)), Some("HDD"));
        assert_eq!(parse_seek_penalty(&buf(1, 12, 0xFF, 12)), Some("HDD"));
        // Version is NOT assumed to be 1.
        assert_eq!(parse_seek_penalty(&buf(999, 9, 0, 9)), Some("SSD"));
        assert_eq!(parse_seek_penalty(&buf(0, 12, 1, 64)), Some("HDD"));
        // Size must lie in 9..=len.
        assert_eq!(parse_seek_penalty(&buf(1, 8, 0, 12)), None);
        assert_eq!(parse_seek_penalty(&buf(1, 0, 0, 12)), None);
        assert_eq!(parse_seek_penalty(&buf(1, 13, 0, 12)), None);
        // Too short to even hold the penalty byte.
        assert_eq!(parse_seek_penalty(&buf(1, 12, 0, 8)), None);
        assert_eq!(parse_seek_penalty(&[]), None);
    }

    #[test]
    fn volume_disk_extents_parser_cases() {
        // VOLUME_DISK_EXTENTS: count u32 @0, extents of 24 B from offset 8,
        // DiskNumber u32 at the head of each extent (padding/other fields
        // after it are intentionally junk here to prove we only read @8+24i).
        let buf = |disks: &[u32], claimed: u32, len: usize| {
            let mut b = vec![0xAAu8; len];
            if len >= 4 {
                b[0..4].copy_from_slice(&claimed.to_le_bytes());
            }
            for (i, d) in disks.iter().enumerate() {
                let off = 8 + i * 24;
                if off + 4 <= len {
                    b[off..off + 4].copy_from_slice(&d.to_le_bytes());
                }
            }
            b
        };
        assert_eq!(parse_volume_disk_extents(&buf(&[1], 1, 1024)), Some(vec![1]));
        assert_eq!(
            parse_volume_disk_extents(&buf(&[2, 0], 2, 1024)),
            Some(vec![2, 0])
        );
        // Exactly-sized buffer: 8 + 2*24.
        assert_eq!(
            parse_volume_disk_extents(&buf(&[5, 5], 2, 56)),
            Some(vec![5, 5])
        );
        // Count 0, truncated header, count beyond the buffer, absurd count.
        assert_eq!(parse_volume_disk_extents(&buf(&[], 0, 1024)), None);
        assert_eq!(parse_volume_disk_extents(&buf(&[1], 1, 4)), None);
        assert_eq!(parse_volume_disk_extents(&buf(&[1], 2, 32)), None);
        assert_eq!(parse_volume_disk_extents(&buf(&[], u32::MAX, 1024)), None);
        assert_eq!(parse_volume_disk_extents(&[]), None);
    }

    #[test]
    fn unanimous_kind_cases() {
        assert_eq!(unanimous_kind(&[]), None);
        assert_eq!(unanimous_kind(&[Some("SSD")]), Some("SSD"));
        assert_eq!(unanimous_kind(&[Some("SSD"), Some("SSD")]), Some("SSD"));
        assert_eq!(unanimous_kind(&[Some("HDD"), Some("HDD")]), Some("HDD"));
        assert_eq!(unanimous_kind(&[Some("SSD"), Some("HDD")]), None);
        assert_eq!(unanimous_kind(&[Some("SSD"), None]), None);
        assert_eq!(unanimous_kind(&[None]), None);
    }
}
