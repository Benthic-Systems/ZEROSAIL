//! Minimal ext4 reader and a conservative in-place file writer.
//!
//! The reader is a Rust port of the Python `ext4walk.py` that was used in
//! the LDPlayer teardown (extent trees, legacy indirect block maps,
//! directory records, fast/slow symlinks), extended with a full tree
//! extractor that records guest metadata in a [`TreeEntry`] manifest.
//!
//! Writing is split in two honest halves:
//!
//! * **in place** ([`Ext4Reader::apply_in_place`]): replaces the content of
//!   *existing* regular files / symlinks when the new bytes fit the blocks
//!   already allocated to them (same or smaller size, no holes in the
//!   written range), and updates mode/owner when a manifest is present.
//!   It never touches bitmaps, group descriptors or extent trees, so it
//!   cannot add, remove or grow files - but it preserves everything else
//!   (SELinux xattrs, timestamps of untouched files, inode numbers). It
//!   restamps inode checksums on `metadata_csum` images (the only
//!   checksummed structure it modifies) and warns before touching a
//!   journaled image.
//! * **rebuild** (`image apply` without `--in-place`, via `fstool`'s ext4
//!   writer): a fresh ext4 from the tree, supporting add/remove/rename.
//!   It does not preserve xattrs, timestamps, inode numbers or the
//!   original feature set/UUID.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use sha2::{Digest, Sha256};

use super::manifest::{checked_tree_join, long_path, unique_host_names, EntryKind, TreeEntry};

const EXT4_MAGIC: u16 = 0xEF53;
const ROOT_INO: u32 = 2;
const EXTENTS_FL: u32 = 0x80000;
const MAX_EXTENT_DEPTH: u16 = 5;
const MAX_ENTRIES: u64 = 5_000_000;
/// Cap on extent-tree / indirect blocks visited for one inode (one
/// `extents()` call). A legit tree needs far fewer (each node covers
/// dozens-to-hundreds of extents/block pointers); the cap only bounds
/// work on a malformed image whose nodes form a long distinct chain.
const MAX_EXTENT_NODES: usize = 100_000;

/// Per-`extents()` traversal budget: every extent-tree child block and
/// every indirect pointer block is recorded before it is read, so a
/// block pointing at itself (or at an ancestor) errors instead of
/// recursing forever, and a long chain of distinct blocks errors once
/// the node cap is exceeded.
#[derive(Default)]
struct ExtentBudget {
    visited: HashSet<u64>,
    nodes: usize,
}

impl ExtentBudget {
    fn visit(&mut self, block: u64) -> Result<(), String> {
        if !self.visited.insert(block) {
            return Err(format!(
                "extent/indirect block {block} visited twice (cycle in block map)"
            ));
        }
        self.nodes += 1;
        if self.nodes > MAX_EXTENT_NODES {
            return Err(format!(
                "extent/indirect block budget exceeded ({MAX_EXTENT_NODES} nodes for one inode)"
            ));
        }
        Ok(())
    }
}

fn le16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

fn le32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn put16(b: &mut [u8], off: usize, v: u16) {
    b[off..off + 2].copy_from_slice(&v.to_le_bytes());
}

fn put32(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

// ---------------------------------------------------------------------
// Superblock info
// ---------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(crate) struct Ext4Info {
    pub block_size: u32,
    pub inodes_count: u32,
    pub blocks_count: u64,
    pub free_blocks: u64,
    pub free_inodes: u32,
    pub inodes_per_group: u32,
    pub blocks_per_group: u32,
    pub inode_size: u16,
    pub desc_size: u16,
    pub first_data_block: u32,
    pub feature_compat: u32,
    pub feature_incompat: u32,
    pub feature_ro_compat: u32,
    pub uuid: [u8; 16],
    pub volume_name: String,
    pub mkfs_time: u32,
    pub has_journal: bool,
    pub has_metadata_csum: bool,
    pub has_64bit: bool,
}

impl Ext4Info {
    /// Parse the 1024-byte superblock located at image offset 1024.
    pub(crate) fn parse(sb: &[u8]) -> Result<Self, String> {
        if sb.len() < 1024 {
            return Err("ext4 superblock shorter than 1024 bytes".to_string());
        }
        let magic = le16(sb, 56);
        if magic != EXT4_MAGIC {
            return Err(format!(
                "not an ext4 filesystem (magic {magic:#06x}, expected {EXT4_MAGIC:#06x})"
            ));
        }
        let feature_compat = le32(sb, 92);
        let feature_incompat = le32(sb, 96);
        let feature_ro_compat = le32(sb, 100);
        let has_64bit = feature_incompat & 0x80 != 0;
        let desc_size = if has_64bit { le16(sb, 254).max(32) } else { 32 };
        let blocks_lo = le32(sb, 4) as u64;
        let blocks_hi = if has_64bit { le32(sb, 0x150) as u64 } else { 0 };
        let free_lo = le32(sb, 12) as u64;
        let free_hi = if has_64bit { le32(sb, 0x158) as u64 } else { 0 };
        let mut uuid = [0u8; 16];
        uuid.copy_from_slice(&sb[104..120]);
        Ok(Self {
            block_size: 1024u32
                .checked_shl(le32(sb, 24))
                .filter(|_| le32(sb, 24) <= 6)
                .ok_or_else(|| format!("implausible ext4 block size shift {}", le32(sb, 24)))?,
            inodes_count: le32(sb, 0),
            blocks_count: blocks_lo | (blocks_hi << 32),
            free_blocks: free_lo | (free_hi << 32),
            free_inodes: le32(sb, 16),
            inodes_per_group: le32(sb, 40),
            blocks_per_group: le32(sb, 32),
            inode_size: le16(sb, 88),
            desc_size,
            first_data_block: le32(sb, 20),
            feature_compat,
            feature_incompat,
            feature_ro_compat,
            uuid,
            volume_name: String::from_utf8_lossy(&sb[120..136])
                .trim_matches('\0')
                .to_string(),
            mkfs_time: le32(sb, 108),
            has_journal: feature_compat & 0x4 != 0,
            has_metadata_csum: feature_ro_compat & 0x400 != 0,
            has_64bit,
        })
    }

    /// Features this reader/writer does not implement. They are refused
    /// instead of being parsed as if absent: inline_data keeps file data in
    /// `i_block`, meta_bg moves the group descriptor table, bigalloc changes
    /// the block unit, encrypt hides names and ea_inode moves xattrs.
    pub(crate) fn unsupported_features(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        let inc = self.feature_incompat;
        let ro = self.feature_ro_compat;
        if inc & 0x1 != 0 {
            out.push("compression");
        }
        if inc & 0x10 != 0 {
            out.push("meta_bg");
        }
        if inc & 0x400 != 0 {
            out.push("ea_inode");
        }
        if inc & 0x8000 != 0 {
            out.push("inline_data");
        }
        if inc & 0x10000 != 0 {
            out.push("encrypt");
        }
        if ro & 0x200 != 0 {
            out.push("bigalloc");
        }
        out
    }

    pub(crate) fn uuid_string(&self) -> String {
        let u = self.uuid;
        format!(
            "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            u[0], u[1], u[2], u[3], u[4], u[5], u[6], u[7], u[8], u[9], u[10], u[11], u[12], u[13], u[14], u[15]
        )
    }

    pub(crate) fn feature_names(&self) -> Vec<&'static str> {
        const COMPAT: &[(u32, &str)] = &[
            (0x1, "dir_prealloc"),
            (0x2, "imagic_inodes"),
            (0x4, "has_journal"),
            (0x8, "ext_attr"),
            (0x10, "resize_inode"),
            (0x20, "dir_index"),
            (0x40, "lazy_bg"),
            (0x80, "exclude_inode"),
            (0x100, "exclude_bitmap"),
            (0x200, "sparse_super2"),
        ];
        const INCOMPAT: &[(u32, &str)] = &[
            (0x1, "compression"),
            (0x2, "filetype"),
            (0x4, "recover"),
            (0x8, "journal_dev"),
            (0x10, "meta_bg"),
            (0x40, "extents"),
            (0x80, "64bit"),
            (0x100, "mmp"),
            (0x200, "flex_bg"),
            (0x400, "ea_inode"),
            (0x1000, "dirdata"),
            (0x2000, "csum_seed"),
            (0x4000, "largedir"),
            (0x8000, "inline_data"),
            (0x10000, "encrypt"),
        ];
        const RO_COMPAT: &[(u32, &str)] = &[
            (0x1, "sparse_super"),
            (0x2, "large_file"),
            (0x4, "btree_dir"),
            (0x8, "huge_file"),
            (0x10, "gdt_csum"),
            (0x20, "dir_nlink"),
            (0x40, "extra_isize"),
            (0x100, "quota"),
            (0x200, "bigalloc"),
            (0x400, "metadata_csum"),
            (0x800, "replica"),
            (0x1000, "readonly"),
            (0x2000, "project"),
        ];
        let mut out = Vec::new();
        for (bit, name) in COMPAT {
            if self.feature_compat & bit != 0 {
                out.push(*name);
            }
        }
        for (bit, name) in INCOMPAT {
            if self.feature_incompat & bit != 0 {
                out.push(*name);
            }
        }
        for (bit, name) in RO_COMPAT {
            if self.feature_ro_compat & bit != 0 {
                out.push(*name);
            }
        }
        out
    }

    pub(crate) fn summary(&self) -> String {
        format!(
            "ext4: block_size={} blocks={} free_blocks={} inodes={} free_inodes={} \
             inode_size={} inodes_per_group={} blocks_per_group={} desc_size={} \
             label={:?} uuid={} mkfs_time={} journal={} features=[{}]",
            self.block_size,
            self.blocks_count,
            self.free_blocks,
            self.inodes_count,
            self.free_inodes,
            self.inode_size,
            self.inodes_per_group,
            self.blocks_per_group,
            self.desc_size,
            self.volume_name,
            self.uuid_string(),
            self.mkfs_time,
            self.has_journal,
            self.feature_names().join(",")
        )
    }
}

// ---------------------------------------------------------------------
// Inodes
// ---------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(crate) struct Ext4Inode {
    pub ino: u32,
    pub mode: u16,
    pub uid: u32,
    pub gid: u32,
    pub size: u64,
    pub links: u16,
    pub flags: u32,
    /// i_blocks (in 512-byte units, or fs blocks with huge_file) - a fast
    /// symlink has none.
    pub blocks: u32,
    pub block: [u8; 60],
    /// Byte offset of this inode on disk (for in-place field updates).
    pub inode_off: u64,
}

impl Ext4Inode {
    pub(crate) fn kind(&self) -> EntryKind {
        match self.mode & 0xF000 {
            0x4000 => EntryKind::Dir,
            0x8000 => EntryKind::File,
            0xA000 => EntryKind::Symlink,
            0x2000 => EntryKind::Char,
            0x6000 => EntryKind::Block,
            0x1000 => EntryKind::Fifo,
            0xC000 => EntryKind::Socket,
            _ => EntryKind::File,
        }
    }

    pub(crate) fn is_dir(&self) -> bool {
        self.mode & 0xF000 == 0x4000
    }
}

#[derive(Debug, Clone, Copy)]
struct Extent {
    logical: u32,
    phys: u64,
    len: u16,
    initialized: bool,
}

#[derive(Debug, Clone)]
struct DirEntry {
    name: String,
    ino: u32,
}

// ---------------------------------------------------------------------
// Reader
// ---------------------------------------------------------------------

pub(crate) struct Ext4Reader {
    file: File,
    pub info: Ext4Info,
    gdt_off: u64,
    filetype: bool,
    inode_table_cache: HashMap<u32, u64>,
    /// CRC32C seed for inode checksums (`metadata_csum` images only).
    csum_seed: Option<u32>,
}

impl Ext4Reader {
    pub(crate) fn open(path: &Path) -> Result<Self, String> {
        let file = File::open(long_path(path))
            .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
        Self::from_file(file, path)
    }

    pub(crate) fn open_rw(path: &Path) -> Result<Self, String> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(long_path(path))
            .map_err(|e| format!("cannot open {} read-write: {e}", path.display()))?;
        Self::from_file(file, path)
    }

    fn from_file(mut file: File, path: &Path) -> Result<Self, String> {
        if file.metadata().map(|m| m.len()).unwrap_or(0) < 2048 {
            return Err(format!(
                "{} is too small to hold an ext4 superblock",
                path.display()
            ));
        }
        let mut sb = [0u8; 1024];
        file.seek(SeekFrom::Start(1024))
            .and_then(|_| file.read_exact(&mut sb))
            .map_err(|e| format!("cannot read ext4 superblock from {}: {e}", path.display()))?;
        let info = Ext4Info::parse(&sb)?;
        if info.inode_size < 128 {
            return Err(format!("implausible ext4 inode size {}", info.inode_size));
        }
        if info.inodes_per_group == 0 || info.blocks_per_group == 0 {
            return Err("ext4 superblock has zero inodes/blocks per group".to_string());
        }
        let unsupported = info.unsupported_features();
        if !unsupported.is_empty() {
            return Err(format!(
                "{}: unsupported ext4 feature(s): {} - refusing to read or write this image \
                 (inline_data/meta_bg/bigalloc/encrypt/ea_inode/compression are not implemented; \
                 parsing them as a plain image would silently misread or corrupt it)",
                path.display(),
                unsupported.join(", ")
            ));
        }
        let gdt_off = (info.first_data_block as u64 + 1) * info.block_size as u64;
        let csum_seed = if info.has_metadata_csum {
            let seed_field = le32(&sb, 0x270);
            if info.feature_incompat & 0x2000 != 0 {
                Some(seed_field)
            } else {
                Some(fstool::fs::ext::csum::fs_seed(&info.uuid, None))
            }
        } else {
            None
        };
        Ok(Self {
            file,
            filetype: info.feature_incompat & 0x2 != 0,
            gdt_off,
            inode_table_cache: HashMap::new(),
            csum_seed,
            info,
        })
    }

    pub(crate) fn block_size(&self) -> u64 {
        self.info.block_size as u64
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), String> {
        self.file
            .seek(SeekFrom::Start(offset))
            .map_err(|e| format!("ext4 seek to {offset} failed: {e}"))?;
        self.file
            .read_exact(buf)
            .map_err(|e| format!("ext4 read at {offset} failed: {e}"))
    }

    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<(), String> {
        self.file
            .seek(SeekFrom::Start(offset))
            .map_err(|e| format!("ext4 seek to {offset} failed: {e}"))?;
        self.file
            .write_all(buf)
            .map_err(|e| format!("ext4 write at {offset} failed: {e}"))
    }

    fn inode_table_block(&mut self, group: u32) -> Result<u64, String> {
        if let Some(b) = self.inode_table_cache.get(&group) {
            return Ok(*b);
        }
        let desc_size = self.info.desc_size as u64;
        let mut desc = vec![0u8; desc_size as usize];
        self.read_at(self.gdt_off + group as u64 * desc_size, &mut desc)?;
        let mut table = le32(&desc, 8) as u64;
        if self.info.has_64bit && desc.len() >= 44 {
            table |= (le32(&desc, 40) as u64) << 32;
        }
        self.inode_table_cache.insert(group, table);
        Ok(table)
    }

    pub(crate) fn read_inode(&mut self, ino: u32) -> Result<Ext4Inode, String> {
        if ino == 0 || ino > self.info.inodes_count {
            return Err(format!(
                "inode {ino} out of range (1..={})",
                self.info.inodes_count
            ));
        }
        let group = (ino - 1) / self.info.inodes_per_group;
        let index = (ino - 1) % self.info.inodes_per_group;
        let table = self.inode_table_block(group)?;
        let off = table * self.block_size() + index as u64 * self.info.inode_size as u64;
        let mut raw = vec![0u8; self.info.inode_size as usize];
        self.read_at(off, &mut raw)?;
        let mode = le16(&raw, 0);
        let uid = le16(&raw, 2) as u32 | ((le16(&raw, 120) as u32) << 16);
        let gid = le16(&raw, 24) as u32 | ((le16(&raw, 122) as u32) << 16);
        let size_lo = le32(&raw, 4) as u64;
        let size_hi = le32(&raw, 108) as u64;
        let mut block = [0u8; 60];
        block.copy_from_slice(&raw[40..100]);
        Ok(Ext4Inode {
            ino,
            mode,
            uid,
            gid,
            size: size_lo | (size_hi << 32),
            links: le16(&raw, 26),
            flags: le32(&raw, 32),
            blocks: le32(&raw, 28),
            block,
            inode_off: off,
        })
    }

    // -- extent / block maps -------------------------------------------

    fn extent_node(
        &mut self,
        node: &[u8],
        out: &mut Vec<Extent>,
        budget: &mut ExtentBudget,
        depth_seen: u16,
    ) -> Result<(), String> {
        if depth_seen > MAX_EXTENT_DEPTH {
            return Err(format!(
                "extent tree traversal depth {depth_seen} exceeds {MAX_EXTENT_DEPTH}"
            ));
        }
        if node.len() < 12 {
            return Err("extent node shorter than 12 bytes".to_string());
        }
        if le16(node, 0) != 0xF30A {
            return Err(format!("bad extent magic {:#06x}", le16(node, 0)));
        }
        let entries = le16(node, 2) as usize;
        let max = le16(node, 4) as usize;
        let depth = le16(node, 6);
        if depth > MAX_EXTENT_DEPTH {
            return Err(format!(
                "extent tree depth {depth} exceeds {MAX_EXTENT_DEPTH}"
            ));
        }
        let cap = 12;
        if entries > max || 12 + entries.saturating_mul(cap) > node.len() {
            return Err(format!(
                "malformed extent node (entries {entries}, max {max}, depth {depth}, {} bytes)",
                node.len()
            ));
        }
        if depth == 0 {
            for i in 0..entries {
                let e = &node[12 + i * 12..];
                let raw_len = le16(e, 4);
                let initialized = raw_len <= 32768;
                let len = if initialized {
                    raw_len
                } else {
                    raw_len - 32768
                };
                if len == 0 {
                    continue;
                }
                out.push(Extent {
                    logical: le32(e, 0),
                    phys: ((le16(e, 6) as u64) << 32) | le32(e, 8) as u64,
                    len,
                    initialized,
                });
            }
        } else {
            for i in 0..entries {
                let e = &node[12 + i * 12..];
                let child = ((le16(e, 8) as u64) << 32) | le32(e, 4) as u64;
                budget.visit(child)?;
                let mut buf = vec![0u8; self.block_size() as usize];
                self.read_at(child * self.block_size(), &mut buf)?;
                self.extent_node(&buf, out, budget, depth_seen + 1)?;
            }
        }
        Ok(())
    }

    fn legacy_extents(
        &mut self,
        inode: &Ext4Inode,
        out: &mut Vec<Extent>,
        budget: &mut ExtentBudget,
    ) -> Result<(), String> {
        let mut ptrs = [0u32; 15];
        for (i, p) in ptrs.iter_mut().enumerate() {
            *p = le32(&inode.block, i * 4);
        }
        for (i, p) in ptrs[..12].iter().enumerate() {
            if *p != 0 {
                out.push(Extent {
                    logical: i as u32,
                    phys: *p as u64,
                    len: 1,
                    initialized: true,
                });
            }
        }
        let per_block = self.block_size() / 4;
        let mut base = 12u64;
        for (idx, level) in [(12usize, 1u8), (13, 2), (14, 3)] {
            if ptrs[idx] != 0 {
                self.walk_indirect(ptrs[idx], level, base, per_block, out, budget)?;
            }
            base += per_block.pow(level as u32);
        }
        Ok(())
    }

    fn walk_indirect(
        &mut self,
        block: u32,
        level: u8,
        base: u64,
        per_block: u64,
        out: &mut Vec<Extent>,
        budget: &mut ExtentBudget,
    ) -> Result<(), String> {
        if block == 0 {
            return Ok(());
        }
        budget.visit(block as u64)?;
        let mut buf = vec![0u8; self.block_size() as usize];
        self.read_at(block as u64 * self.block_size(), &mut buf)?;
        for i in 0..per_block {
            let p = le32(&buf, i as usize * 4);
            if p == 0 {
                continue;
            }
            if level == 1 {
                out.push(Extent {
                    logical: (base + i) as u32,
                    phys: p as u64,
                    len: 1,
                    initialized: true,
                });
            } else {
                let child_base = base + i * per_block.pow(level as u32 - 1);
                self.walk_indirect(p, level - 1, child_base, per_block, out, budget)?;
            }
        }
        Ok(())
    }

    fn extents(&mut self, inode: &Ext4Inode) -> Result<Vec<Extent>, String> {
        let mut out = Vec::new();
        let mut budget = ExtentBudget::default();
        if inode.flags & EXTENTS_FL != 0 {
            self.extent_node(&inode.block, &mut out, &mut budget, 0)?;
        } else {
            self.legacy_extents(inode, &mut out, &mut budget)?;
        }
        out.sort_by_key(|e| e.logical);
        Ok(out)
    }

    /// Stream the file's bytes (holes and uninitialized extents read as
    /// zeros, clamped to the inode size) into `out`. Returns bytes written.
    pub(crate) fn stream_data(
        &mut self,
        inode: &Ext4Inode,
        out: &mut dyn Write,
    ) -> Result<u64, String> {
        let bs = self.block_size();
        let size = inode.size;
        let extents = self.extents(inode)?;
        let mut logical_pos: u64 = 0;
        let mut written: u64 = 0;
        let zero = vec![0u8; 1024 * 1024];
        let write_zeros = |out: &mut dyn Write, n: u64, written: &mut u64| -> Result<(), String> {
            let mut left = n;
            while left > 0 {
                let take = left.min(zero.len() as u64) as usize;
                out.write_all(&zero[..take])
                    .map_err(|e| format!("write failed: {e}"))?;
                left -= take as u64;
                *written += take as u64;
            }
            Ok(())
        };
        for e in &extents {
            let start = e.logical as u64 * bs;
            if start >= size {
                break;
            }
            if start > logical_pos {
                let gap = (start - logical_pos).min(size - logical_pos);
                write_zeros(out, gap, &mut written)?;
                logical_pos += gap;
            }
            let span = e.len as u64 * bs;
            let len = span.min(size - logical_pos);
            if e.initialized {
                let mut remaining = len;
                let mut off = e.phys * bs;
                let mut buf = vec![0u8; 1024 * 1024];
                while remaining > 0 {
                    let take = remaining.min(buf.len() as u64) as usize;
                    self.read_at(off, &mut buf[..take])?;
                    out.write_all(&buf[..take])
                        .map_err(|e| format!("write failed: {e}"))?;
                    off += take as u64;
                    remaining -= take as u64;
                    written += take as u64;
                }
            } else {
                write_zeros(out, len, &mut written)?;
            }
            logical_pos += len;
            if logical_pos >= size {
                break;
            }
        }
        if logical_pos < size {
            write_zeros(out, size - logical_pos, &mut written)?;
        }
        Ok(written)
    }

    pub(crate) fn read_small(&mut self, inode: &Ext4Inode, cap: u64) -> Result<Vec<u8>, String> {
        if inode.size > cap {
            return Err(format!(
                "inode {} is {} bytes, over the {cap}-byte in-memory cap",
                inode.ino, inode.size
            ));
        }
        let mut buf = Vec::with_capacity(inode.size as usize);
        self.stream_data(inode, &mut buf)?;
        Ok(buf)
    }

    pub(crate) fn symlink_target(&mut self, inode: &Ext4Inode) -> Result<Vec<u8>, String> {
        if inode.size < 60 && inode.blocks == 0 {
            Ok(inode.block[..inode.size as usize].to_vec())
        } else {
            self.read_small(inode, 4096)
        }
    }

    fn dir_entries(&mut self, inode: &Ext4Inode) -> Result<Vec<DirEntry>, String> {
        let data = self.read_small(inode, 256 * 1024 * 1024)?;
        let mut out = Vec::new();
        let mut off = 0usize;
        while off + 8 <= data.len() {
            let ino = le32(&data, off);
            let rec_len = le16(&data, off + 4) as usize;
            if rec_len < 8 || off + rec_len > data.len() {
                break;
            }
            if ino != 0 {
                let name_len = if self.filetype {
                    data[off + 6] as usize
                } else {
                    le16(&data, off + 6) as usize
                };
                if off + 8 + name_len <= data.len() && name_len > 0 {
                    let name =
                        String::from_utf8_lossy(&data[off + 8..off + 8 + name_len]).into_owned();
                    if name != "." && name != ".." {
                        out.push(DirEntry { name, ino });
                    }
                }
            }
            off += rec_len;
        }
        Ok(out)
    }

    /// Resolve a guest path to an inode, without following the final
    /// symlink. Returns `None` when a component is missing.
    pub(crate) fn lookup(&mut self, path: &str) -> Result<Option<u32>, String> {
        let mut cur = ROOT_INO;
        for part in path.split('/').filter(|p| !p.is_empty() && *p != ".") {
            let inode = self.read_inode(cur)?;
            if !inode.is_dir() {
                return Ok(None);
            }
            let entries = self.dir_entries(&inode)?;
            match entries.into_iter().find(|e| e.name == part) {
                Some(e) => cur = e.ino,
                None => return Ok(None),
            }
        }
        Ok(Some(cur))
    }

    pub(crate) fn child_count(&mut self, path: &str) -> Result<usize, String> {
        let ino = self
            .lookup(path)?
            .ok_or_else(|| format!("{path} not found in image"))?;
        let inode = self.read_inode(ino)?;
        Ok(self.dir_entries(&inode)?.len())
    }

    /// Read one file by guest path into memory (capped: directory images are
    /// not meant to be slurped, but a props/config file is). Used by the
    /// in-place tests today and handy for future single-file commands.
    #[allow(dead_code)]
    pub(crate) fn read_file_path(&mut self, path: &str) -> Result<Vec<u8>, String> {
        let ino = self
            .lookup(path)?
            .ok_or_else(|| format!("{path} not found in image"))?;
        let inode = self.read_inode(ino)?;
        self.read_small(&inode, 256 * 1024 * 1024)
    }

    // -- tree walk / extraction ----------------------------------------

    /// Walk the whole filesystem. With `dest` set, files are written into
    /// the host tree; without it only the manifest is produced (used for
    /// verification). Every entry's metadata and content digest lands in
    /// `manifest`.
    pub(crate) fn walk_tree(
        &mut self,
        dest: Option<&Path>,
        manifest: &mut Vec<TreeEntry>,
    ) -> Result<WalkStats, String> {
        let mut stats = WalkStats::default();
        let root = self.read_inode(ROOT_INO)?;
        manifest.push(TreeEntry {
            path: String::new(),
            host: String::new(),
            kind: EntryKind::Dir,
            mode: root.mode as u32,
            uid: root.uid,
            gid: root.gid,
            size: 0,
            ino: ROOT_INO,
            extra: "-".to_string(),
        });
        if let Some(d) = dest {
            fs::create_dir_all(long_path(d))
                .map_err(|e| format!("cannot create {}: {e}", d.display()))?;
        }
        let mut queue: VecDeque<(u32, String, String)> = VecDeque::new();
        queue.push_back((ROOT_INO, String::new(), String::new()));
        let mut visited_dirs: HashSet<u32> = HashSet::new();
        visited_dirs.insert(ROOT_INO);
        while let Some((dir_ino, orig_dir, host_dir)) = queue.pop_front() {
            if stats.entries > MAX_ENTRIES {
                return Err(format!(
                    "more than {MAX_ENTRIES} entries - refusing to walk"
                ));
            }
            let dir = self.read_inode(dir_ino)?;
            let entries = self.dir_entries(&dir)?;
            let names: Vec<String> = entries.iter().map(|e| e.name.clone()).collect();
            let host_names = unique_host_names(&names);
            for (e, host_name) in entries.iter().zip(host_names.iter()) {
                stats.entries += 1;
                let inode = match self.read_inode(e.ino) {
                    Ok(i) => i,
                    Err(err) => {
                        stats.skipped += 1;
                        eprintln!("warning: skipping {}/{}: {err}", orig_dir, e.name);
                        continue;
                    }
                };
                let orig = if orig_dir.is_empty() {
                    e.name.clone()
                } else {
                    format!("{orig_dir}/{}", e.name)
                };
                let host_rel = if host_dir.is_empty() {
                    host_name.clone()
                } else {
                    format!("{host_dir}/{host_name}")
                };
                let host_abs =
                    dest.map(|d| d.join(host_rel.replace('/', std::path::MAIN_SEPARATOR_STR)));
                let kind = inode.kind();
                let (size, extra) = match kind {
                    EntryKind::Dir => {
                        if let Some(p) = &host_abs {
                            fs::create_dir_all(long_path(p))
                                .map_err(|e| format!("cannot create {}: {e}", p.display()))?;
                        }
                        stats.dirs += 1;
                        if visited_dirs.insert(e.ino) {
                            queue.push_back((e.ino, orig.clone(), host_rel.clone()));
                        }
                        (0, "-".to_string())
                    }
                    EntryKind::File => {
                        let mut hash = Sha256::new();
                        let mut sink = HashSink {
                            hasher: &mut hash,
                            len: 0,
                        };
                        let bytes = if let Some(p) = &host_abs {
                            if let Some(parent) = p.parent() {
                                fs::create_dir_all(long_path(parent)).map_err(|err| {
                                    format!("cannot create {}: {err}", parent.display())
                                })?;
                            }
                            let mut out = File::create(long_path(p))
                                .map_err(|err| format!("cannot create {}: {err}", p.display()))?;
                            let mut w = TeeWriter {
                                file: &mut out,
                                sink: &mut sink,
                            };
                            self.stream_data(&inode, &mut w)?
                        } else {
                            self.stream_data(&inode, &mut sink)?
                        };
                        stats.files += 1;
                        stats.bytes += bytes;
                        if inode.links > 1 {
                            stats.hardlinks += 1;
                        }
                        (bytes, hex_lower(&hash.finalize()))
                    }
                    EntryKind::Symlink => {
                        let target = self.symlink_target(&inode)?;
                        let text = String::from_utf8_lossy(&target).into_owned();
                        if let Some(p) = &host_abs {
                            if let Some(parent) = p.parent() {
                                fs::create_dir_all(long_path(parent)).map_err(|err| {
                                    format!("cannot create {}: {err}", parent.display())
                                })?;
                            }
                            write_host_symlink(p, &target)?;
                        }
                        stats.symlinks += 1;
                        (target.len() as u64, text)
                    }
                    EntryKind::Char | EntryKind::Block | EntryKind::Fifo | EntryKind::Socket => {
                        stats.special += 1;
                        let dev = le32(&inode.block, 0);
                        let major = (dev & 0xfff00) >> 8;
                        let minor = (dev & 0xff) | ((dev >> 12) & 0xfff00);
                        let extra = if matches!(kind, EntryKind::Char | EntryKind::Block) {
                            format!("{major},{minor}")
                        } else {
                            "-".to_string()
                        };
                        (0, extra)
                    }
                    EntryKind::Hardlink => (0, "-".to_string()),
                };
                manifest.push(TreeEntry {
                    path: orig,
                    host: host_rel,
                    kind,
                    mode: inode.mode as u32,
                    uid: inode.uid,
                    gid: inode.gid,
                    size,
                    ino: inode.ino,
                    extra,
                });
            }
        }
        manifest.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(stats)
    }

    // -- in-place writer ----------------------------------------------

    /// Conservative in-place apply: overwrite existing files/symlinks
    /// whose new content fits already-allocated blocks. See the module
    /// docs for exactly what is and is not supported.
    pub(crate) fn apply_in_place(
        &mut self,
        tree: &Path,
        manifest: &[TreeEntry],
        allow_partial: bool,
    ) -> Result<InPlaceStats, String> {
        if self.info.has_journal {
            eprintln!(
                "warning: image has a journal; in-place writes bypass it (unmount the image cleanly first)"
            );
        }
        let mut stats = InPlaceStats::default();

        // ---- pass 1: classify (no writes yet) ----
        enum Plan {
            Dir {
                ino: u32,
            },
            Data {
                ino: u32,
                new_size: u64,
                fast_symlink: bool,
            },
            Unsupported(String),
        }
        let mut plans: Vec<(TreeEntry, Plan)> = Vec::new();
        for e in manifest {
            if e.path.is_empty() {
                plans.push((e.clone(), Plan::Dir { ino: ROOT_INO }));
                continue;
            }
            if e.kind == EntryKind::Dir {
                match self.lookup(&e.path)? {
                    Some(ino) => plans.push((e.clone(), Plan::Dir { ino })),
                    None => plans.push((e.clone(), Plan::Unsupported("directory missing".into()))),
                }
                continue;
            }
            if !matches!(
                e.kind,
                EntryKind::File | EntryKind::Symlink | EntryKind::Hardlink
            ) {
                plans.push((e.clone(), Plan::Unsupported("special file".into())));
                continue;
            }
            let host = match checked_tree_join(tree, &e.host) {
                Ok(h) => h,
                Err(err) => {
                    plans.push((e.clone(), Plan::Unsupported(err)));
                    continue;
                }
            };
            // symlink_metadata, not metadata: on Unix the extracted symlink is
            // a real link and metadata() would report the target's size.
            let new_size = match fs::symlink_metadata(long_path(&host)) {
                Ok(m) => m.len(),
                Err(err) => {
                    plans.push((e.clone(), Plan::Unsupported(format!("host file: {err}"))));
                    continue;
                }
            };
            let Some(ino) = self.lookup(&e.path)? else {
                plans.push((e.clone(), Plan::Unsupported("added file".into())));
                continue;
            };
            let inode = self.read_inode(ino)?;
            match (e.kind, inode.kind()) {
                (EntryKind::Symlink, EntryKind::Symlink) => {
                    if new_size < 60 && inode.blocks == 0 {
                        // A fast symlink lives entirely in i_block (< 60 bytes;
                        // 60 does not fit - the kernel and fstool agree).
                        plans.push((
                            e.clone(),
                            Plan::Data {
                                ino,
                                new_size,
                                fast_symlink: true,
                            },
                        ));
                    } else if new_size >= 60 && inode.blocks == 0 {
                        plans.push((
                            e.clone(),
                            Plan::Unsupported(
                                "symlink target needs a data block (grow not supported in place)"
                                    .into(),
                            ),
                        ));
                    } else if self.fits(&inode, new_size)? {
                        plans.push((
                            e.clone(),
                            Plan::Data {
                                ino,
                                new_size,
                                fast_symlink: false,
                            },
                        ));
                    } else {
                        plans.push((e.clone(), Plan::Unsupported("symlink does not fit".into())));
                    }
                }
                (EntryKind::File | EntryKind::Hardlink, EntryKind::File) => {
                    if new_size == 0 || self.fits(&inode, new_size)? {
                        plans.push((
                            e.clone(),
                            Plan::Data {
                                ino,
                                new_size,
                                fast_symlink: false,
                            },
                        ));
                    } else {
                        plans.push((e.clone(), Plan::Unsupported("file does not fit".into())));
                    }
                }
                (EntryKind::Dir, EntryKind::Dir) => plans.push((e.clone(), Plan::Dir { ino })),
                (want, got) => plans.push((
                    e.clone(),
                    Plan::Unsupported(format!(
                        "type mismatch: tree {} vs image {}",
                        want.as_str(),
                        got.as_str()
                    )),
                )),
            }
        }
        let unsupported = plans
            .iter()
            .filter(|(_, p)| matches!(p, Plan::Unsupported(_)))
            .count();
        if unsupported > 0 {
            let mut reasons: std::collections::BTreeMap<String, u64> =
                std::collections::BTreeMap::new();
            for (_, p) in &plans {
                if let Plan::Unsupported(why) = p {
                    *reasons.entry(why.clone()).or_insert(0) += 1;
                }
            }
            for (why, n) in reasons {
                eprintln!("  in-place unsupported x{n}: {why}");
            }
        }
        if unsupported > 0 && !allow_partial {
            let lines: Vec<String> = plans
                .iter()
                .filter_map(|(e, p)| match p {
                    Plan::Unsupported(why) => Some(format!("  {}: {why}", e.path)),
                    _ => None,
                })
                .take(20)
                .collect();
            return Err(format!(
                "{unsupported} entries cannot be applied in place (re-run with --allow-partial \
                 to apply the rest, or use the rebuild path):\n{}",
                lines.join("\n")
            ));
        }
        stats.unsupported = unsupported as u64;

        // ---- pass 2: write ----
        for (e, plan) in plans {
            match plan {
                Plan::Unsupported(_) => {}
                Plan::Dir { ino } => {
                    if self.update_meta(ino, Some(e.mode as u16), Some((e.uid, e.gid)))? {
                        stats.metadata_updated += 1;
                    } else {
                        stats.unchanged += 1;
                    }
                }
                Plan::Data {
                    ino,
                    new_size,
                    fast_symlink,
                } => {
                    let inode = self.read_inode(ino)?;
                    let host = checked_tree_join(tree, &e.host)
                        .map_err(|err| format!("{}: {err}", e.path))?;
                    if fast_symlink {
                        let target = read_host_entry(&host)?;
                        // The tree can change between pass 1 and pass 2:
                        // re-check the fast-symlink limit before packing
                        // bytes into i_block.
                        if target.len() >= 60 {
                            return Err(format!(
                                "{}: symlink target grew to {} bytes after classification \
                                 (fast symlinks hold < 60); re-run apply",
                                e.path,
                                target.len()
                            ));
                        }
                        let same = inode.size == target.len() as u64
                            && inode.block[..target.len()] == target[..];
                        if same {
                            stats.unchanged += 1;
                        } else {
                            let now = now_secs();
                            self.mutate_inode(&inode, |raw| {
                                raw[40..100].fill(0);
                                raw[40..40 + target.len()].copy_from_slice(&target);
                                put32(raw, 4, target.len() as u32);
                                put32(raw, 108, 0);
                                put32(raw, 16, now);
                                put32(raw, 12, now);
                            })?;
                            stats.replaced += 1;
                        }
                        continue;
                    }
                    let mut host_file = File::open(long_path(&host))
                        .map_err(|err| format!("cannot open {}: {err}", host.display()))?;
                    if self.same_content(&inode, &mut host_file, new_size)? {
                        stats.unchanged += 1;
                    } else {
                        host_file
                            .seek(SeekFrom::Start(0))
                            .map_err(|err| format!("seek {}: {err}", host.display()))?;
                        let written = self.overwrite_data(&inode, &mut host_file, new_size)?;
                        self.set_size_and_time(ino, new_size)?;
                        stats.replaced += 1;
                        stats.bytes_written += written;
                    }
                    // Metadata from the manifest (mode/owner), when the
                    // tree carries it.
                    if self.update_meta(ino, Some(e.mode as u16), Some((e.uid, e.gid)))? {
                        stats.metadata_updated += 1;
                    }
                }
            }
        }
        self.file
            .sync_all()
            .map_err(|e| format!("sync failed: {e}"))?;
        Ok(stats)
    }

    /// Can `size` bytes be written without allocating? Requires every
    /// logical block in `0..ceil(size/bs)` to map to an initialized extent.
    fn fits(&mut self, inode: &Ext4Inode, size: u64) -> Result<bool, String> {
        if size == 0 {
            return Ok(true);
        }
        let bs = self.block_size();
        let extents = self.extents(inode)?;
        let need_blocks = size.div_ceil(bs);
        let mut covered = 0u64;
        for e in extents.iter().filter(|e| e.initialized) {
            let start = e.logical as u64;
            let end = start + e.len as u64;
            if start > covered {
                return Ok(false); // hole before this extent
            }
            if end > covered {
                covered = end;
            }
            if covered >= need_blocks {
                return Ok(true);
            }
        }
        Ok(covered >= need_blocks)
    }

    fn same_content(
        &mut self,
        inode: &Ext4Inode,
        host: &mut File,
        host_size: u64,
    ) -> Result<bool, String> {
        if inode.size != host_size {
            return Ok(false);
        }
        // stream_data feeds the image bytes (holes as zeros) into a
        // comparator that reads the same amount from the host file.
        struct Compare<'a> {
            host: &'a mut File,
            ok: bool,
        }
        impl Write for Compare<'_> {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                let mut host_buf = vec![0u8; buf.len()];
                self.host.read_exact(&mut host_buf)?;
                if host_buf != buf {
                    self.ok = false;
                }
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut cmp = Compare { host, ok: true };
        self.stream_data(inode, &mut cmp)?;
        Ok(cmp.ok)
    }

    fn overwrite_data(
        &mut self,
        inode: &Ext4Inode,
        src: &mut File,
        new_size: u64,
    ) -> Result<u64, String> {
        let bs = self.block_size();
        let extents = self.extents(inode)?;
        let mut written = 0u64;
        let mut buf = vec![0u8; 1024 * 1024];
        for e in extents.iter().filter(|e| e.initialized) {
            let logical_start = e.logical as u64 * bs;
            if logical_start >= new_size {
                break;
            }
            let span = e.len as u64 * bs;
            let take = span.min(new_size - logical_start);
            src.seek(SeekFrom::Start(logical_start))
                .map_err(|e| format!("seek host file: {e}"))?;
            let mut off = e.phys * bs;
            let mut remaining = take;
            while remaining > 0 {
                let n = remaining.min(buf.len() as u64) as usize;
                src.read_exact(&mut buf[..n])
                    .map_err(|e| format!("read host file: {e}"))?;
                self.write_at(off, &buf[..n])?;
                off += n as u64;
                remaining -= n as u64;
                written += n as u64;
            }
        }
        // Zero the tail of the final block so stale bytes cannot leak
        // past EOF within the last allocated block.
        if !new_size.is_multiple_of(bs) && new_size > 0 {
            let last_block = new_size / bs;
            if let Some(e) = extents.iter().filter(|e| e.initialized).find(|e| {
                (e.logical as u64) <= last_block && last_block < e.logical as u64 + e.len as u64
            }) {
                let within = (new_size % bs) as usize;
                let phys = e.phys * bs + (last_block - e.logical as u64) * bs;
                let zeros = vec![0u8; bs as usize - within];
                self.write_at(phys + within as u64, &zeros)?;
            }
        }
        Ok(written)
    }

    fn set_size_and_time(&mut self, ino: u32, size: u64) -> Result<(), String> {
        let inode = self.read_inode(ino)?;
        let now = now_secs();
        self.mutate_inode(&inode, |raw| {
            put32(raw, 4, size as u32);
            put32(raw, 108, (size >> 32) as u32);
            put32(raw, 16, now);
            put32(raw, 12, now);
        })
    }

    /// Apply `f` to the raw inode slot, restamp the `metadata_csum` inode
    /// checksum when the image uses one, and write it back.
    fn mutate_inode(
        &mut self,
        inode: &Ext4Inode,
        f: impl FnOnce(&mut Vec<u8>),
    ) -> Result<(), String> {
        let mut raw = vec![0u8; self.info.inode_size as usize];
        self.read_at(inode.inode_off, &mut raw)?;
        f(&mut raw);
        if let Some(seed) = self.csum_seed {
            let generation = le32(&raw, 100);
            let has_hi = raw.len() > 128 && le16(&raw, 128) >= 4;
            raw[124..126].fill(0);
            if has_hi {
                raw[130..132].fill(0);
            }
            let c = fstool::fs::ext::csum::inode(seed, inode.ino, generation, &raw);
            raw[124..126].copy_from_slice(&(c as u16).to_le_bytes());
            if has_hi {
                raw[130..132].copy_from_slice(&((c >> 16) as u16).to_le_bytes());
            }
        }
        self.write_at(inode.inode_off, &raw)
    }

    /// Update mode and owner when they differ. Returns whether anything
    /// was written.
    fn update_meta(
        &mut self,
        ino: u32,
        mode: Option<u16>,
        owner: Option<(u32, u32)>,
    ) -> Result<bool, String> {
        let inode = self.read_inode(ino)?;
        let new_mode = match mode {
            Some(m) => (inode.mode & 0xF000) | (m & 0x0FFF),
            None => inode.mode,
        };
        let (new_uid, new_gid) = owner.unwrap_or((inode.uid, inode.gid));
        if new_mode == inode.mode && new_uid == inode.uid && new_gid == inode.gid {
            return Ok(false);
        }
        self.mutate_inode(&inode, |raw| {
            put16(raw, 0, new_mode);
            put16(raw, 2, new_uid as u16);
            put16(raw, 120, (new_uid >> 16) as u16);
            put16(raw, 24, new_gid as u16);
            put16(raw, 122, (new_gid >> 16) as u16);
        })?;
        Ok(true)
    }
}

fn now_secs() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as u32)
        .unwrap_or(0)
}

/// Read a host tree entry's bytes: for a real symlink that is its target,
/// for the Windows placeholder file it is the file content.
pub(crate) fn read_host_entry(path: &Path) -> Result<Vec<u8>, String> {
    let p = long_path(path);
    match fs::read_link(&p) {
        Ok(target) => Ok(target.to_string_lossy().into_owned().into_bytes()),
        Err(_) => fs::read(&p).map_err(|e| format!("cannot read {}: {e}", path.display())),
    }
}

/// Hash-only sink for scan mode.
struct HashSink<'a> {
    hasher: &'a mut Sha256,
    len: u64,
}

impl Write for HashSink<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.hasher.update(buf);
        self.len += buf.len() as u64;
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// File + hash tee for extraction mode.
struct TeeWriter<'a, 'b> {
    file: &'a mut File,
    sink: &'b mut HashSink<'a>,
}

impl Write for TeeWriter<'_, '_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.file.write_all(buf)?;
        self.sink.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()?;
        self.sink.flush()
    }
}

/// Write a symlink to the host tree: a real symlink where the platform
/// allows it, otherwise a regular file holding the target (the manifest
/// still records kind=symlink, so apply rebuilds the real link).
fn write_host_symlink(path: &Path, target: &[u8]) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        std::os::unix::fs::symlink(std::ffi::OsStr::from_bytes(target), long_path(path))
            .map_err(|e| format!("cannot create symlink {}: {e}", path.display()))?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        fs::write(long_path(path), target)
            .map_err(|e| format!("cannot write symlink placeholder {}: {e}", path.display()))?;
        Ok(())
    }
}

#[derive(Debug, Default, Clone)]
pub(crate) struct WalkStats {
    pub entries: u64,
    pub files: u64,
    pub dirs: u64,
    pub symlinks: u64,
    pub hardlinks: u64,
    pub special: u64,
    pub skipped: u64,
    pub bytes: u64,
}

#[derive(Debug, Default, Clone)]
pub(crate) struct InPlaceStats {
    pub replaced: u64,
    pub unchanged: u64,
    pub metadata_updated: u64,
    pub unsupported: u64,
    pub bytes_written: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Seek, SeekFrom, Write};
    use std::path::PathBuf;

    const BS: u64 = 1024;

    fn index_node(child: u64, depth: u16) -> Vec<u8> {
        let mut buf = vec![0u8; BS as usize];
        put16(&mut buf, 0, 0xF30A);
        put16(&mut buf, 2, 1); // entries
        put16(&mut buf, 4, 84); // max for a 1 KiB block
        put16(&mut buf, 6, depth);
        put32(&mut buf, 12 + 4, child as u32); // leaf lo
        put16(&mut buf, 12 + 8, (child >> 32) as u16); // leaf hi
        buf
    }

    fn root_node(child: u64) -> [u8; 60] {
        let mut buf = [0u8; 60];
        put16(&mut buf, 0, 0xF30A);
        put16(&mut buf, 2, 1);
        put16(&mut buf, 4, 4); // max entries in i_block
        put16(&mut buf, 6, 1);
        put32(&mut buf, 12 + 4, child as u32);
        put16(&mut buf, 12 + 8, (child >> 32) as u16);
        buf
    }

    fn scratch_reader(tag: &str, blocks: &[(u64, &[u8])]) -> (Ext4Reader, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "zero-sail-ext4-test-{}-{tag}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("img.ext4");
        let mut f = File::create(&path).unwrap();
        f.set_len(64 * BS).unwrap();
        for (blk, data) in blocks {
            f.seek(SeekFrom::Start(blk * BS)).unwrap();
            f.write_all(data).unwrap();
        }
        drop(f);
        let file = File::open(&path).unwrap();
        let info = Ext4Info {
            block_size: BS as u32,
            inodes_count: 100,
            blocks_count: 64,
            free_blocks: 0,
            free_inodes: 0,
            inodes_per_group: 100,
            blocks_per_group: 64,
            inode_size: 256,
            desc_size: 32,
            first_data_block: 0,
            feature_compat: 0,
            feature_incompat: 0,
            feature_ro_compat: 0,
            uuid: [0u8; 16],
            volume_name: String::new(),
            mkfs_time: 0,
            has_journal: false,
            has_metadata_csum: false,
            has_64bit: false,
        };
        (
            Ext4Reader {
                file,
                info,
                gdt_off: 0,
                filetype: false,
                inode_table_cache: HashMap::new(),
                csum_seed: None,
            },
            dir,
        )
    }

    #[test]
    fn self_pointing_extent_child_errors_instead_of_hanging() {
        // Block 10 is an index node (depth 1 <= MAX) pointing at itself.
        let node = index_node(10, 1);
        let (mut r, dir) = scratch_reader("selfptr", &[(10, &node[..])]);
        let mut out = Vec::new();
        let mut budget = ExtentBudget::default();
        let err = r
            .extent_node(&root_node(10), &mut out, &mut budget, 0)
            .unwrap_err();
        assert!(err.contains("visited twice"), "{err}");
        drop(r);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn extent_chain_deeper_than_max_errors_even_if_headers_lie() {
        // Distinct blocks 10..15, each claiming depth 1, chained in a
        // line: traversal depth (not the header claim) must bound it.
        let blocks: Vec<(u64, Vec<u8>)> = (10..=15u64).map(|b| (b, index_node(b + 1, 1))).collect();
        let refs: Vec<(u64, &[u8])> = blocks.iter().map(|(b, d)| (*b, &d[..])).collect();
        let (mut r, dir) = scratch_reader("deepchain", &refs);
        let mut out = Vec::new();
        let mut budget = ExtentBudget::default();
        let err = r
            .extent_node(&root_node(10), &mut out, &mut budget, 0)
            .unwrap_err();
        assert!(err.contains("traversal depth"), "{err}");
        drop(r);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn legit_extent_leaf_still_reads() {
        let mut leaf = vec![0u8; BS as usize];
        put16(&mut leaf, 0, 0xF30A);
        put16(&mut leaf, 2, 1);
        put16(&mut leaf, 4, 84);
        put16(&mut leaf, 6, 0); // leaf
        put32(&mut leaf, 12, 0); // logical block
        put16(&mut leaf, 12 + 4, 1); // len
        put32(&mut leaf, 12 + 8, 99); // phys lo
        let (mut r, dir) = scratch_reader("leaf", &[(10, &leaf[..])]);
        let mut out = Vec::new();
        let mut budget = ExtentBudget::default();
        r.extent_node(&root_node(10), &mut out, &mut budget, 0)
            .unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].phys, 99);
        drop(r);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn indirect_self_pointer_errors_instead_of_hanging() {
        let mut blk = vec![0u8; BS as usize];
        put32(&mut blk, 0, 20); // first pointer points at this block itself
        let (mut r, dir) = scratch_reader("indirect", &[(20, &blk[..])]);
        let mut out = Vec::new();
        let mut budget = ExtentBudget::default();
        let err = r
            .walk_indirect(20, 2, 0, 4, &mut out, &mut budget)
            .unwrap_err();
        assert!(err.contains("visited twice"), "{err}");
        drop(r);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
