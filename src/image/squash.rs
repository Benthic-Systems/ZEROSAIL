//! SquashFS access for the guest-image pipeline, built on `backhand`.
//!
//! Reading works on a byte offset, so an ISO's `system.sfs` extent can be
//! read in place without extracting it first. Writing emits a v4
//! little-endian image with zstd compression and a 128 KiB block size
//! (the Bliss layout), containing a single `system.img` file.

use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

use super::manifest::long_path;
use backhand::compression::Compressor;
use backhand::{FilesystemCompressor, FilesystemReader, FilesystemWriter, InnerNode, NodeHeader};

/// Parsed SquashFS 4.0 superblock (the 96 bytes at the start).
#[derive(Debug, Clone)]
pub(crate) struct SfsSuper {
    pub inode_count: u32,
    pub mkfs_time: u32,
    pub block_size: u32,
    pub fragment_count: u32,
    pub compression: u16,
    pub block_log: u16,
    pub flags: u16,
    pub version_major: u16,
    pub version_minor: u16,
    pub root_inode: u64,
    pub bytes_used: u64,
    pub inode_table_start: u64,
    pub directory_table_start: u64,
    pub fragment_table_start: u64,
    pub export_table_start: u64,
}

impl SfsSuper {
    pub(crate) fn parse(buf: &[u8; 96]) -> Result<Self, String> {
        let magic = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
        if magic != 0x7371_7368 {
            return Err(format!(
                "not a SquashFS image (magic {magic:#010x}, expected 0x73717368)"
            ));
        }
        let u32at = |o: usize| u32::from_le_bytes([buf[o], buf[o + 1], buf[o + 2], buf[o + 3]]);
        let u16at = |o: usize| u16::from_le_bytes([buf[o], buf[o + 1]]);
        let u64at = |o: usize| {
            let mut b = [0u8; 8];
            b.copy_from_slice(&buf[o..o + 8]);
            u64::from_le_bytes(b)
        };
        Ok(Self {
            inode_count: u32at(4),
            mkfs_time: u32at(8),
            block_size: u32at(12),
            fragment_count: u32at(16),
            compression: u16at(20),
            block_log: u16at(22),
            flags: u16at(24),
            version_major: u16at(28),
            version_minor: u16at(30),
            root_inode: u64at(32),
            bytes_used: u64at(40),
            inode_table_start: u64at(56),
            directory_table_start: u64at(64),
            fragment_table_start: u64at(72),
            export_table_start: u64at(80),
        })
    }

    pub(crate) fn compression_name(&self) -> &'static str {
        match self.compression {
            1 => "gzip",
            2 => "lzma",
            3 => "lzo",
            4 => "xz",
            5 => "lz4",
            6 => "zstd",
            _ => "unknown",
        }
    }

    pub(crate) fn summary(&self) -> String {
        format!(
            "squashfs: version={}.{} compression={} block_size={} inodes={} fragments={} \
             bytes_used={} mkfs_time={}",
            self.version_major,
            self.version_minor,
            self.compression_name(),
            self.block_size,
            self.inode_count,
            self.fragment_count,
            self.bytes_used,
            self.mkfs_time
        )
    }
}

/// Read a SquashFS superblock from `path` at `offset`.
pub(crate) fn read_super(path: &Path, offset: u64) -> Result<SfsSuper, String> {
    let mut f =
        File::open(long_path(path)).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    f.seek(SeekFrom::Start(offset))
        .map_err(|e| format!("seek {}: {e}", path.display()))?;
    let mut buf = [0u8; 96];
    f.read_exact(&mut buf).map_err(|e| {
        format!(
            "cannot read squashfs superblock from {}: {e}",
            path.display()
        )
    })?;
    SfsSuper::parse(&buf)
}

/// Open a SquashFS filesystem that starts at `offset` in `path`.
pub(crate) fn open_at(path: &Path, offset: u64) -> Result<FilesystemReader<'static>, String> {
    let f =
        File::open(long_path(path)).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let reader = BufReader::new(f);
    FilesystemReader::from_reader_with_offset(reader, offset).map_err(|e| {
        format!(
            "cannot read squashfs at offset {offset} in {}: {e}",
            path.display()
        )
    })
}

/// One entry of a SquashFS image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SfsEntry {
    pub path: String,
    pub kind: &'static str,
    pub size: u64,
}

/// List every entry (path without leading `/`).
pub(crate) fn list(fs: &FilesystemReader<'static>) -> Vec<SfsEntry> {
    fs.files()
        .map(|n| {
            let path = n
                .fullpath
                .to_string_lossy()
                .trim_start_matches('/')
                .to_string();
            let (kind, size) = match &n.inner {
                InnerNode::File(f) => ("file", f.file_len() as u64),
                InnerNode::Dir(_) => ("dir", 0),
                InnerNode::Symlink(s) => {
                    ("symlink", s.link.as_os_str().to_string_lossy().len() as u64)
                }
                InnerNode::CharacterDevice(_) => ("char", 0),
                InnerNode::BlockDevice(_) => ("block", 0),
                InnerNode::NamedPipe => ("fifo", 0),
                InnerNode::Socket => ("socket", 0),
            };
            SfsEntry { path, kind, size }
        })
        .collect()
}

/// Find an entry by path (no leading `/`).
pub(crate) fn find<'a>(
    fs: &'a FilesystemReader<'static>,
    want: &str,
) -> Option<&'a backhand::Node<backhand::SquashfsFileReader>> {
    fs.files().find(|n| {
        n.fullpath
            .to_string_lossy()
            .trim_start_matches('/')
            .eq_ignore_ascii_case(want)
    })
}

/// Copy a file entry out of the SquashFS into `out` (streamed).
pub(crate) fn copy_file(
    fs: &FilesystemReader<'static>,
    node: &backhand::Node<backhand::SquashfsFileReader>,
    out: &mut dyn Write,
) -> Result<u64, String> {
    match &node.inner {
        InnerNode::File(f) => {
            let mut reader = fs.file(f).reader();
            std::io::copy(&mut reader, out).map_err(|e| format!("squashfs read failed: {e}"))
        }
        _ => Err(format!(
            "{} is not a regular file in the squashfs",
            node.fullpath.display()
        )),
    }
}

/// First `n` bytes of a file entry (for superblock probing without
/// extracting the whole file).
pub(crate) fn read_prefix(
    fs: &FilesystemReader<'static>,
    node: &backhand::Node<backhand::SquashfsFileReader>,
    n: usize,
) -> Result<Vec<u8>, String> {
    match &node.inner {
        InnerNode::File(f) => {
            let mut reader = fs.file(f).reader();
            let mut buf = vec![0u8; n];
            let mut got = 0;
            while got < n {
                let r = reader
                    .read(&mut buf[got..])
                    .map_err(|e| format!("squashfs read failed: {e}"))?;
                if r == 0 {
                    break;
                }
                got += r;
            }
            buf.truncate(got);
            Ok(buf)
        }
        _ => Err(format!(
            "{} is not a regular file in the squashfs",
            node.fullpath.display()
        )),
    }
}

/// Read-through wrapper that prints progress every 512 MiB.
struct ProgressReader<R> {
    inner: R,
    done: u64,
    next: u64,
}

impl<R: Read> Read for ProgressReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.done += n as u64;
        if self.done >= self.next {
            println!("  ... {} MiB", self.done / (1024 * 1024));
            self.next += 512 * 1024 * 1024;
        }
        Ok(n)
    }
}

/// Write a zstd SquashFS (128 KiB blocks) containing `img` as
/// `/system.img`. Returns the output size.
pub(crate) fn write_sfs(out: &Path, img: &Path) -> Result<u64, String> {
    let f =
        File::open(long_path(img)).map_err(|e| format!("cannot open {}: {e}", img.display()))?;
    let mut source = ProgressReader {
        inner: BufReader::new(f),
        done: 0,
        next: 512 * 1024 * 1024,
    };
    let mut writer = FilesystemWriter::default();
    writer.set_block_size(128 * 1024);
    let compressor = FilesystemCompressor::new(Compressor::Zstd, None)
        .map_err(|e| format!("zstd compressor unavailable: {e}"))?;
    writer.set_compressor(compressor);
    // Deterministic output: zero timestamps and root ids.
    writer.set_time(0);
    writer.set_only_root_id();
    writer.set_no_padding();
    writer
        .push_file(&mut source, "system.img", NodeHeader::new(0o644, 0, 0, 0))
        .map_err(|e| format!("cannot add {} to squashfs: {e}", img.display()))?;
    let f = File::create(out).map_err(|e| format!("cannot create {}: {e}", out.display()))?;
    let mut w = BufWriter::new(f);
    let (_, written) = writer
        .write(&mut w)
        .map_err(|e| format!("squashfs write failed: {e}"))?;
    w.flush()
        .map_err(|e| format!("flush {}: {e}", out.display()))?;
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "zero-sail-sfs-test-{}-{}-{}",
            std::process::id(),
            tag,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn superblock_rejects_garbage() {
        let buf = [0u8; 96];
        let err = SfsSuper::parse(&buf).unwrap_err();
        assert!(err.contains("not a SquashFS"), "{err}");
    }

    #[test]
    fn write_read_round_trip() {
        let dir = scratch("rt");
        let img = dir.join("system.img");
        let payload: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&img, &payload).unwrap();
        let sfs = dir.join("system.sfs");
        let size = write_sfs(&sfs, &img).unwrap();
        assert_eq!(size, std::fs::metadata(&sfs).unwrap().len());

        let sb = read_super(&sfs, 0).unwrap();
        assert_eq!(sb.compression_name(), "zstd");
        assert_eq!(sb.block_size, 128 * 1024);

        let fs = open_at(&sfs, 0).unwrap();
        let node = find(&fs, "system.img").expect("system.img present");
        let mut out = Vec::new();
        copy_file(&fs, node, &mut out).unwrap();
        assert_eq!(out, payload);

        let prefix = read_prefix(&fs, node, 16).unwrap();
        assert_eq!(prefix, payload[..16]);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn read_at_offset_skips_leading_bytes() {
        let dir = scratch("off");
        let img = dir.join("payload.bin");
        std::fs::write(&img, b"hello squashfs world").unwrap();
        let sfs = dir.join("x.sfs");
        write_sfs(&sfs, &img).unwrap();
        let raw = std::fs::read(&sfs).unwrap();
        let mut prefixed = vec![0xABu8; 4096];
        prefixed.extend_from_slice(&raw);
        let combined = dir.join("combined.bin");
        std::fs::write(&combined, &prefixed).unwrap();

        let sb = read_super(&combined, 4096).unwrap();
        assert_eq!(sb.version_major, 4);
        let fs = open_at(&combined, 4096).unwrap();
        let node = find(&fs, "system.img").unwrap();
        let mut out = Vec::new();
        copy_file(&fs, node, &mut out).unwrap();
        assert_eq!(out, b"hello squashfs world");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
