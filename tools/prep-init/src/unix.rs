//! The real [`System`] for the initramfs: BusyBox/mke2fs child processes
//! for mount/insmod/blockdev/format, Rust for the MBR, sleeps, sync and
//! `reboot(2)` poweroff. Linux only (the initramfs target).

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::Duration;

use crate::System;

/// `RB_POWER_OFF` from linux/reboot.h.
const RB_POWER_OFF: i32 = 0x4321_fedc;

mod raw {
    extern "C" {
        pub fn reboot(cmd: i32) -> i32;
        pub fn sync();
    }
}

/// Real-world side effects of `/init` (PID 1 in the tiny initramfs).
pub struct UnixSystem;

impl UnixSystem {
    pub fn new() -> Self {
        Self
    }
}

impl Default for UnixSystem {
    fn default() -> Self {
        Self::new()
    }
}

impl System for UnixSystem {
    fn println(&mut self, line: &str) {
        println!("{line}");
    }

    fn print(&mut self, text: &str) {
        print!("{text}");
    }

    fn run(&mut self, program: &str, args: &[&str]) -> bool {
        Command::new(program)
            .args(args)
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }

    fn run_silent(&mut self, program: &str, args: &[&str]) -> bool {
        Command::new(program)
            .args(args)
            .stderr(Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }

    fn is_block_device(&mut self, path: &str) -> bool {
        std::fs::metadata(path)
            .map(|meta| meta.file_type().is_block_device())
            .unwrap_or(false)
    }

    fn is_executable(&mut self, path: &str) -> bool {
        std::fs::metadata(path)
            .map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }

    fn read_file(&mut self, path: &str) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }

    fn write_mbr(&mut self, disk: &str, sector: &[u8; 512]) -> Result<(), String> {
        let mut file = OpenOptions::new()
            .write(true)
            .open(disk)
            .map_err(|e| format!("open {disk}: {e}"))?;
        file.seek(SeekFrom::Start(0))
            .map_err(|e| format!("seek {disk}: {e}"))?;
        file.write_all(sector)
            .map_err(|e| format!("write {disk}: {e}"))?;
        file.flush().map_err(|e| format!("flush {disk}: {e}"))
    }

    fn read_at(&mut self, disk: &str, offset: u64, len: usize) -> Result<Vec<u8>, String> {
        let mut file = File::open(disk).map_err(|e| format!("open {disk}: {e}"))?;
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| format!("seek {disk}: {e}"))?;
        let mut buf = vec![0u8; len];
        file.read_exact(&mut buf)
            .map_err(|e| format!("read {disk}: {e}"))?;
        Ok(buf)
    }

    fn sync(&mut self) {
        unsafe { raw::sync() }
    }

    fn sleep_secs(&mut self, secs: u64) {
        sleep(Duration::from_secs(secs));
    }

    fn poweroff(&mut self) -> bool {
        // Success never returns; any return means the reboot failed.
        unsafe {
            raw::reboot(RB_POWER_OFF);
        }
        false
    }

    fn halt_forever(&mut self) {
        loop {
            sleep(Duration::from_secs(60));
        }
    }
}
