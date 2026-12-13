//! Rust port of the initramfs `/init` (the last non-Rust source file,
//! `src/prep-init.sh`).
//!
//! This is a separate, dependency-free crate because `/init` must be a
//! static x86_64 Linux binary while the main `zero-sail` crate is a Windows
//! host application. The shell script's control flow lives here: mount
//! /proc + /sys, the `zero-sail-format-data` one-shot formatter (devtmpfs,
//! sd_mod, /dev/sda waits, MBR construction, partition reread, mke2fs
//! fallback, sentinels, poweroff retries) and the normal boot-linux marker
//! path. BusyBox/mke2fs are still executed for mount/insmod/blockdev/
//! mke2fs, exactly as the script did.
//!
//! Everything decision-shaped is pure and unit tested against a mock
//! [`System`]; [`unix`] is the thin real-world implementation (BusyBox
//! child processes, `File` MBR writes, `reboot(2)` poweroff).

use std::fmt::Write as _;

// ---------------------------------------------------------------------
// Sentinel strings (must stay byte-identical to the shell script)
// ---------------------------------------------------------------------

/// Kernel-cmdline token that selects the one-shot data-disk formatter.
pub const FORMAT_TOKEN: &str = "zero-sail-format-data";

pub const FORMAT_BEGIN: &str = "ZERO-SAIL-FORMAT-DATA-BEGIN";
pub const DATA_FORMATTED: &str = "ZERO-SAIL-DATA-FORMATTED";
pub const DATA_FORMAT_FAILED: &str = "ZERO-SAIL-DATA-FORMAT-FAILED";
pub const MBR_WRITTEN: &str = "ZERO-SAIL-MBR-WRITTEN";
pub const GUEST_MARKER_BEGIN: &str = "ZERO-SAIL-GUEST-MARKER-BEGIN";
pub const GUEST_MARKER_OK: &str = "ZERO-SAIL-GUEST-MARKER-OK";
pub const POWEROFF_FAILED: &str = "ZERO-SAIL-POWEROFF-FAILED retrying";

// ---------------------------------------------------------------------
// MBR construction (pure)
// ---------------------------------------------------------------------

/// Offset of the first partition entry in the MBR.
pub const MBR_PARTITION_OFFSET: usize = 446;
/// Offset of the 55 AA boot signature.
pub const MBR_SIGNATURE_OFFSET: usize = 510;
/// First sector of the single partition (1 MiB alignment).
pub const MBR_PARTITION_START_LBA: u32 = 2048;

/// CHS start for LBA 2048 (255 heads, 63 sectors): head 0, sector 2, cyl 0.
const CHS_START: [u8; 3] = [0x00, 0x02, 0x00];
/// CHS end used by the script (`\376\377\377`): the max triple.
const CHS_END: [u8; 3] = [0xFE, 0xFF, 0xFF];
/// Linux partition type.
const PARTITION_TYPE_LINUX: u8 = 0x83;
/// The script's fixed `disk sectors - 2048` offset.
const PARTITION_START_OFFSET: i64 = 2048;

/// True when the kernel cmdline selects the one-shot formatter.
pub fn cmdline_has_format_token(cmdline: &str) -> bool {
    cmdline.contains(FORMAT_TOKEN)
}

/// `/sys/block/sda/size` parsed like the shell's arithmetic: a missing or
/// malformed value behaves as 0 (`$((n - 2048))` with an empty `n`).
pub fn parse_disk_sectors(sysfs_size: &str) -> u64 {
    sysfs_size.trim().parse().unwrap_or(0)
}

/// Partition size in sectors as the shell computes it (`p=$((n - 2048))`).
/// Signed on purpose: a disk smaller than the offset reproduces the
/// script's negative value instead of saturating.
pub fn partition_sectors(disk_sectors: u64) -> i64 {
    disk_sectors as i64 - PARTITION_START_OFFSET
}

/// The 4-byte little-endian partition size field at MBR offset 458.
pub fn partition_size_le(disk_sectors: u64) -> [u8; 4] {
    (partition_sectors(disk_sectors) as u32).to_le_bytes()
}

/// The 16-byte MBR partition entry: status 0, CHS start 0/0/2, type 0x83,
/// CHS end FE FF FF, LBA start 2048, size = disk sectors - 2048.
pub fn mbr_partition_entry(disk_sectors: u64) -> [u8; 16] {
    let mut entry = [0u8; 16];
    entry[1..4].copy_from_slice(&CHS_START);
    entry[4] = PARTITION_TYPE_LINUX;
    entry[5..8].copy_from_slice(&CHS_END);
    entry[8..12].copy_from_slice(&MBR_PARTITION_START_LBA.to_le_bytes());
    entry[12..16].copy_from_slice(&partition_size_le(disk_sectors));
    entry
}

/// The full 512-byte MBR the script writes with dd: zero boot code, the
/// single partition entry at 446 and the 55 AA signature at 510.
pub fn mbr_sector(disk_sectors: u64) -> [u8; 512] {
    let mut sector = [0u8; 512];
    sector[MBR_PARTITION_OFFSET..MBR_PARTITION_OFFSET + 16]
        .copy_from_slice(&mbr_partition_entry(disk_sectors));
    sector[MBR_SIGNATURE_OFFSET] = 0x55;
    sector[MBR_SIGNATURE_OFFSET + 1] = 0xAA;
    sector
}

/// `od -An -tx1` formatting for the script's readback lines: 16 bytes per
/// line, one leading space, lowercase hex separated by single spaces.
pub fn od_hex_dump(bytes: &[u8]) -> String {
    let mut out = String::new();
    for chunk in bytes.chunks(16) {
        out.push(' ');
        for (i, b) in chunk.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            let _ = write!(out, "{b:02x}");
        }
        out.push('\n');
    }
    out
}

// ---------------------------------------------------------------------
// Control flow against an abstract system
// ---------------------------------------------------------------------

/// Everything `/init` does to the outside world. The real implementation
/// is [`unix::UnixSystem`]; unit tests use a recorded mock.
pub trait System {
    fn println(&mut self, line: &str);
    /// Raw output; the od-style hexdump already carries its newlines.
    fn print(&mut self, text: &str);
    fn run(&mut self, program: &str, args: &[&str]) -> bool;
    /// `run` with stderr discarded (the script's `2>/dev/null`).
    fn run_silent(&mut self, program: &str, args: &[&str]) -> bool;
    fn is_block_device(&mut self, path: &str) -> bool;
    fn is_executable(&mut self, path: &str) -> bool;
    fn read_file(&mut self, path: &str) -> Option<String>;
    /// Write the constructed 512-byte MBR at sector 0 of `disk`.
    fn write_mbr(&mut self, disk: &str, sector: &[u8; 512]) -> Result<(), String>;
    fn read_at(&mut self, disk: &str, offset: u64, len: usize) -> Result<Vec<u8>, String>;
    fn sync(&mut self);
    fn sleep_secs(&mut self, secs: u64);
    /// Try to power off. Returns true only when the call came back claiming
    /// success; a real `reboot(2)` never returns on success.
    fn poweroff(&mut self) -> bool;
    /// Last resort: the script's `while true; do sleep 60; done`.
    fn halt_forever(&mut self);
}

/// The whole `/init`: mount /proc + /sys, then either the one-shot
/// formatter or the normal boot-linux marker path.
pub fn run_init(sys: &mut dyn System) {
    sys.run("/bin/busybox", &["mount", "-t", "proc", "proc", "/proc"]);
    sys.run_silent("/bin/busybox", &["mount", "-t", "sysfs", "sysfs", "/sys"]);

    let cmdline = sys.read_file("/proc/cmdline").unwrap_or_default();
    if cmdline_has_format_token(&cmdline) {
        format_data_mode(sys);
    } else {
        boot_linux_mode(sys);
    }
}

/// `zero-sail-format-data` branch: make /dev/sda1 ext4, then power off.
fn format_data_mode(sys: &mut dyn System) {
    sys.println(FORMAT_BEGIN);
    sys.run(
        "/bin/busybox",
        &["mount", "-t", "devtmpfs", "devtmpfs", "/dev"],
    );
    sys.run("/bin/busybox", &["insmod", "/sd_mod.ko"]);
    wait_block_device(sys, "/dev/sda", 30);
    wait_block_device(sys, "/dev/sda1", 5);
    if sys.is_block_device("/dev/sda1") {
        do_format(sys);
    } else {
        write_mbr_and_reread(sys);
    }
    poweroff_with_retry(sys);
}

/// `while [ ! -b $path -a $i -lt $tries ]; do sleep 1; i=$((i + 1)); done`
fn wait_block_device(sys: &mut dyn System, path: &str, tries: u32) {
    let mut i = 0;
    while !sys.is_block_device(path) && i < tries {
        sys.sleep_secs(1);
        i += 1;
    }
}

/// Hand-write a single-partition MBR (BusyBox fdisk would be interactive),
/// then try to make the running kernel reread it.
fn write_mbr_and_reread(sys: &mut dyn System) {
    let size_text = sys.read_file("/sys/block/sda/size").unwrap_or_default();
    let disk_sectors = parse_disk_sectors(&size_text);
    sys.println(&format!(
        "disk sectors={} partition sectors={}",
        size_text.trim(),
        partition_sectors(disk_sectors)
    ));

    // The script zeroes sector 0 with dd, then writes the entry, the size
    // bytes and the signature separately; one full-sector write of the
    // Rust-built MBR leaves the identical 512 bytes on disk.
    let _ = sys.write_mbr("/dev/sda", &mbr_sector(disk_sectors));
    sys.sync();

    sys.println("READBACK-ENTRY");
    if let Ok(bytes) = sys.read_at("/dev/sda", MBR_PARTITION_OFFSET as u64, 66) {
        sys.print(&od_hex_dump(&bytes));
    }
    sys.println("READBACK-SIG");
    if let Ok(bytes) = sys.read_at("/dev/sda", MBR_SIGNATURE_OFFSET as u64, 2) {
        sys.print(&od_hex_dump(&bytes));
    }

    sys.println("MBR written; trying partition reread");
    sys.run("/bin/busybox", &["blockdev", "--rereadpt", "/dev/sda"]);
    sys.sleep_secs(1);
    if sys.is_block_device("/dev/sda1") {
        do_format(sys);
    } else {
        sys.println(MBR_WRITTEN);
        sys.sync();
    }
}

/// Format /dev/sda1 ext4: real e2fsprogs mke2fs first (BusyBox mke2fs is
/// the ext2-only fallback), then sync and print the result sentinel.
fn do_format(sys: &mut dyn System) {
    let mut ok = false;
    if sys.is_executable("/sbin/mke2fs") {
        ok = sys.run("/sbin/mke2fs", &["-t", "ext4", "-F", "/dev/sda1"]);
    }
    if !ok {
        ok = sys.run("/bin/busybox", &["mke2fs", "/dev/sda1"]);
    }
    if ok {
        sys.sync();
        sys.println(DATA_FORMATTED);
    } else {
        sys.println(DATA_FORMAT_FAILED);
    }
}

/// Normal boot-linux path: print the guest marker pair, sync, power off.
fn boot_linux_mode(sys: &mut dyn System) {
    sys.println(GUEST_MARKER_BEGIN);
    sys.run("/bin/busybox", &["uname", "-a"]);
    sys.println(GUEST_MARKER_OK);
    sys.sync();
    poweroff_with_retry(sys);
}

/// `poweroff -f` twice with a 5 s retry, then sleep forever.
fn poweroff_with_retry(sys: &mut dyn System) {
    if sys.poweroff() {
        return;
    }
    sys.println(POWEROFF_FAILED);
    sys.sleep_secs(5);
    if sys.poweroff() {
        return;
    }
    sys.halt_forever();
}

#[cfg(unix)]
pub mod unix;

// ---------------------------------------------------------------------
// Tests: pure MBR/partition math plus full runs against a mock System
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet, VecDeque};

    #[derive(Default)]
    struct MockSystem {
        lines: Vec<String>,
        raw: String,
        commands: Vec<String>,
        silent_commands: Vec<String>,
        /// Scripted is_block_device answers, consumed per check; a path
        /// with no script falls back to `block_devices`.
        block_sequence: HashMap<String, VecDeque<bool>>,
        block_devices: HashSet<String>,
        executable: HashSet<String>,
        files: HashMap<String, String>,
        /// Scripted run() exit statuses keyed by the full command line;
        /// unscripted commands succeed.
        run_results: HashMap<String, VecDeque<bool>>,
        disk: Vec<u8>,
        syncs: usize,
        sleeps: Vec<u64>,
        poweroffs: VecDeque<bool>,
        halted: bool,
    }

    impl MockSystem {
        fn with_cmdline(cmdline: &str) -> Self {
            let mut m = Self::default();
            m.files.insert("/proc/cmdline".into(), cmdline.into());
            m
        }

        fn script_block(&mut self, path: &str, answers: &[bool]) {
            self.block_sequence
                .insert(path.into(), answers.iter().copied().collect());
        }

        fn set_block(&mut self, path: &str, present: bool) {
            if present {
                self.block_devices.insert(path.into());
            } else {
                self.block_devices.remove(path);
            }
        }

        fn script_run(&mut self, command: &str, results: &[bool]) {
            self.run_results
                .insert(command.into(), results.iter().copied().collect());
        }

        /// Only the sentinel lines, in order.
        fn sentinels(&self) -> Vec<&str> {
            self.lines
                .iter()
                .map(String::as_str)
                .filter(|l| l.starts_with("ZERO-SAIL"))
                .collect()
        }

        fn command(&self, needle: &str) -> bool {
            self.commands.iter().any(|c| c.contains(needle))
        }
    }

    impl System for MockSystem {
        fn println(&mut self, line: &str) {
            self.lines.push(line.to_string());
        }

        fn print(&mut self, text: &str) {
            self.raw.push_str(text);
        }

        fn run(&mut self, program: &str, args: &[&str]) -> bool {
            let command = std::iter::once(program)
                .chain(args.iter().copied())
                .collect::<Vec<_>>()
                .join(" ");
            self.commands.push(command.clone());
            self.run_results
                .get_mut(&command)
                .and_then(VecDeque::pop_front)
                .unwrap_or(true)
        }

        fn run_silent(&mut self, program: &str, args: &[&str]) -> bool {
            let command = std::iter::once(program)
                .chain(args.iter().copied())
                .collect::<Vec<_>>()
                .join(" ");
            self.silent_commands.push(command.clone());
            self.run_results
                .get_mut(&command)
                .and_then(VecDeque::pop_front)
                .unwrap_or(true)
        }

        fn is_block_device(&mut self, path: &str) -> bool {
            match self.block_sequence.get_mut(path) {
                Some(answers) => answers.pop_front().unwrap_or(false),
                None => self.block_devices.contains(path),
            }
        }

        fn is_executable(&mut self, path: &str) -> bool {
            self.executable.contains(path)
        }

        fn read_file(&mut self, path: &str) -> Option<String> {
            self.files.get(path).cloned()
        }

        fn write_mbr(&mut self, disk: &str, sector: &[u8; 512]) -> Result<(), String> {
            assert_eq!(disk, "/dev/sda");
            self.disk = sector.to_vec();
            Ok(())
        }

        fn read_at(&mut self, disk: &str, offset: u64, len: usize) -> Result<Vec<u8>, String> {
            assert_eq!(disk, "/dev/sda");
            let start = offset as usize;
            if start + len > self.disk.len() {
                return Err("short read".into());
            }
            Ok(self.disk[start..start + len].to_vec())
        }

        fn sync(&mut self) {
            self.syncs += 1;
        }

        fn sleep_secs(&mut self, secs: u64) {
            self.sleeps.push(secs);
        }

        fn poweroff(&mut self) -> bool {
            self.poweroffs.pop_front().unwrap_or(true)
        }

        fn halt_forever(&mut self) {
            self.halted = true;
        }
    }

    // -- pure MBR / partition math -------------------------------------

    #[test]
    fn cmdline_token_matches_only_the_format_marker() {
        assert!(cmdline_has_format_token(
            "console=ttyS0 zero-sail-format-data quiet"
        ));
        assert!(cmdline_has_format_token("zero-sail-format-data"));
        assert!(!cmdline_has_format_token("console=ttyS0 root=/dev/ram0"));
        assert!(!cmdline_has_format_token("zero-sail-format"));
    }

    #[test]
    fn partition_size_is_disk_sectors_minus_2048() {
        assert_eq!(partition_sectors(2048), 0);
        assert_eq!(partition_sectors(4096), 2048);
        assert_eq!(partition_sectors(2_097_152), 2_095_104);
        assert_eq!(partition_size_le(4096), [0x00, 0x08, 0x00, 0x00]);
        assert_eq!(partition_size_le(2_097_152), 0x001f_f800u32.to_le_bytes());
    }

    #[test]
    fn disk_sectors_parse_and_underflow_like_shell_arithmetic() {
        assert_eq!(parse_disk_sectors("4096\n"), 4096);
        assert_eq!(parse_disk_sectors(" 123 \n"), 123);
        assert_eq!(parse_disk_sectors(""), 0);
        assert_eq!(parse_disk_sectors("garbage"), 0);
        // Smaller than the 2048-sector offset: the script's signed p is
        // negative and its low 32 bits are what lands in the MBR.
        assert_eq!(partition_sectors(0), -2048);
        assert_eq!(partition_size_le(0), [0x00, 0xf8, 0xff, 0xff]);
    }

    #[test]
    fn mbr_partition_entry_matches_the_script_bytes() {
        assert_eq!(
            mbr_partition_entry(4096),
            [
                0x00, 0x00, 0x02, 0x00, // status 0, CHS start 0/0/2
                0x83, 0xfe, 0xff, 0xff, // type 0x83, CHS end FE FF FF
                0x00, 0x08, 0x00, 0x00, // LBA start 2048
                0x00, 0x08, 0x00, 0x00, // size 2048 sectors, little-endian
            ]
        );
        // A different disk only moves the size field.
        assert_eq!(
            &mbr_partition_entry(2_097_152)[..12],
            &mbr_partition_entry(4096)[..12]
        );
        assert_eq!(
            &mbr_partition_entry(2_097_152)[12..],
            &[0x00, 0xf8, 0x1f, 0x00]
        );
    }

    #[test]
    fn mbr_sector_is_zero_padded_with_entry_and_signature() {
        let sector = mbr_sector(4096);
        assert_eq!(sector.len(), 512);
        assert_eq!(&sector[446..462], &mbr_partition_entry(4096));
        assert_eq!(&sector[510..512], &[0x55, 0xaa]);
        assert!(sector[..446].iter().all(|b| *b == 0));
        assert!(sector[462..510].iter().all(|b| *b == 0));
    }

    #[test]
    fn od_dump_matches_od_an_tx1_layout() {
        assert_eq!(od_hex_dump(&[]), "");
        assert_eq!(od_hex_dump(&[0x00, 0xaa]), " 00 aa\n");
        let sixteen: Vec<u8> = (0..16).collect();
        assert_eq!(
            od_hex_dump(&sixteen),
            " 00 01 02 03 04 05 06 07 08 09 0a 0b 0c 0d 0e 0f\n"
        );
        let seventeen = od_hex_dump(&(0..17).collect::<Vec<u8>>());
        assert_eq!(seventeen.lines().count(), 2);
        assert!(seventeen.ends_with(" 10\n"));
    }

    // -- normal boot-linux mode ----------------------------------------

    #[test]
    fn normal_boot_prints_marker_sentinels_and_powers_off() {
        let mut m = MockSystem::with_cmdline("console=ttyS0 root=/dev/ram0");
        run_init(&mut m);
        assert_eq!(m.sentinels(), [GUEST_MARKER_BEGIN, GUEST_MARKER_OK]);
        assert_eq!(
            m.commands,
            [
                "/bin/busybox mount -t proc proc /proc",
                "/bin/busybox uname -a",
            ]
        );
        assert_eq!(
            m.silent_commands,
            ["/bin/busybox mount -t sysfs sysfs /sys"]
        );
        assert_eq!(m.syncs, 1);
        assert!(!m.halted);
        assert!(m.sleeps.is_empty());
    }

    // -- formatter mode ------------------------------------------------

    #[test]
    fn format_mode_with_sda1_formats_and_powers_off() {
        let mut m = MockSystem::with_cmdline("zero-sail-format-data");
        m.set_block("/dev/sda", true);
        m.set_block("/dev/sda1", true);
        m.executable.insert("/sbin/mke2fs".into());
        run_init(&mut m);
        assert_eq!(m.sentinels(), [FORMAT_BEGIN, DATA_FORMATTED]);
        assert!(m.command("/bin/busybox mount -t devtmpfs devtmpfs /dev"));
        assert!(m.command("/bin/busybox insmod /sd_mod.ko"));
        assert!(m.command("/sbin/mke2fs -t ext4 -F /dev/sda1"));
        assert!(!m.command("busybox mke2fs"));
        assert_eq!(m.syncs, 1);
        assert!(m.sleeps.is_empty(), "both devices were already present");
    }

    #[test]
    fn format_falls_back_to_busybox_mke2fs() {
        // /sbin/mke2fs absent: BusyBox formats.
        let mut m = MockSystem::with_cmdline("zero-sail-format-data");
        m.set_block("/dev/sda1", true);
        run_init(&mut m);
        assert_eq!(m.sentinels(), [FORMAT_BEGIN, DATA_FORMATTED]);
        assert!(!m.command("/sbin/mke2fs"));
        assert!(m.command("/bin/busybox mke2fs /dev/sda1"));

        // /sbin/mke2fs present but failing: the fallback still runs.
        let mut m = MockSystem::with_cmdline("zero-sail-format-data");
        m.set_block("/dev/sda1", true);
        m.executable.insert("/sbin/mke2fs".into());
        m.script_run("/sbin/mke2fs -t ext4 -F /dev/sda1", &[false]);
        run_init(&mut m);
        assert!(m.command("/sbin/mke2fs -t ext4 -F /dev/sda1"));
        assert!(m.command("/bin/busybox mke2fs /dev/sda1"));
        assert_eq!(m.sentinels(), [FORMAT_BEGIN, DATA_FORMATTED]);
    }

    #[test]
    fn format_failure_prints_the_failure_sentinel() {
        let mut m = MockSystem::with_cmdline("zero-sail-format-data");
        m.set_block("/dev/sda1", true);
        m.script_run("/bin/busybox mke2fs /dev/sda1", &[false]);
        run_init(&mut m);
        assert_eq!(m.sentinels(), [FORMAT_BEGIN, DATA_FORMAT_FAILED]);
        assert_eq!(m.syncs, 0);
    }

    #[test]
    fn waits_for_sda_before_continuing() {
        let mut m = MockSystem::with_cmdline("zero-sail-format-data");
        // sda appears on the 4th check (3 one-second sleeps).
        m.script_block("/dev/sda", &[false, false, false, true]);
        m.set_block("/dev/sda1", true);
        run_init(&mut m);
        assert_eq!(m.sleeps, vec![1, 1, 1]);
        assert_eq!(m.sentinels(), [FORMAT_BEGIN, DATA_FORMATTED]);
    }

    #[test]
    fn gives_up_after_30_sda_waits() {
        let mut m = MockSystem::with_cmdline("zero-sail-format-data");
        m.script_block("/dev/sda", &[false; 30]);
        // 5 waits + the post-wait check + the post-reread check.
        m.script_block("/dev/sda1", &[false; 7]);
        m.files.insert("/sys/block/sda/size".into(), "4096".into());
        run_init(&mut m);
        // 30 waits for sda + 5 for sda1 + 1 after the partition reread.
        assert_eq!(m.sleeps.len(), 36);
        assert!(m.lines.iter().any(|l| l == MBR_WRITTEN));
    }

    #[test]
    fn mbr_path_writes_entry_and_reports_readback() {
        let mut m = MockSystem::with_cmdline("zero-sail-format-data");
        m.set_block("/dev/sda", true);
        m.files
            .insert("/sys/block/sda/size".into(), "4096\n".into());
        m.script_block("/dev/sda1", &[false; 7]);
        run_init(&mut m);

        assert_eq!(m.disk.len(), 512);
        assert_eq!(&m.disk[446..462], &mbr_partition_entry(4096));
        assert_eq!(&m.disk[510..512], &[0x55, 0xaa]);
        assert!(m
            .lines
            .iter()
            .any(|l| l == "disk sectors=4096 partition sectors=2048"));
        // The readback is the od dump of the 66 entry bytes and the 2
        // signature bytes, exactly like dd | od -An -tx1.
        let expected = format!(
            "{}{}",
            od_hex_dump(&m.disk[446..512]),
            od_hex_dump(&m.disk[510..512])
        );
        assert_eq!(m.raw, expected);
        let entry = m.lines.iter().position(|l| l == "READBACK-ENTRY").unwrap();
        assert_eq!(m.lines[entry + 1], "READBACK-SIG");
        assert!(m.command("/bin/busybox blockdev --rereadpt /dev/sda"));
        assert_eq!(m.sentinels(), [FORMAT_BEGIN, MBR_WRITTEN]);
        // 5 sda1 waits + 1 after the reread.
        assert_eq!(m.sleeps, vec![1, 1, 1, 1, 1, 1]);
    }

    #[test]
    fn mbr_reread_then_formats_when_sda1_appears() {
        let mut m = MockSystem::with_cmdline("zero-sail-format-data");
        m.set_block("/dev/sda", true);
        m.files.insert("/sys/block/sda/size".into(), "4096".into());
        // 5 waits + post-wait check false, then true after the reread
        // (the condition still probes -b once more when i reaches 5).
        m.script_block(
            "/dev/sda1",
            &[false, false, false, false, false, false, false, true],
        );
        run_init(&mut m);
        assert_eq!(m.sentinels(), [FORMAT_BEGIN, DATA_FORMATTED]);
        assert!(m.command("/bin/busybox blockdev --rereadpt /dev/sda"));
    }

    // -- poweroff retries ----------------------------------------------

    #[test]
    fn poweroff_retries_then_hangs_when_it_keeps_failing() {
        let mut m = MockSystem::with_cmdline("");
        m.poweroffs = VecDeque::from([false, false]);
        run_init(&mut m);
        assert!(m.lines.contains(&POWEROFF_FAILED.to_string()));
        assert_eq!(m.sleeps, vec![5]);
        assert!(m.halted);
    }

    #[test]
    fn poweroff_retry_can_succeed() {
        let mut m = MockSystem::with_cmdline("");
        m.poweroffs = VecDeque::from([false, true]);
        run_init(&mut m);
        assert!(m.lines.contains(&POWEROFF_FAILED.to_string()));
        assert!(!m.halted);
    }
}
