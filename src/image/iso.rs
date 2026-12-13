//! Minimal ISO9660 (ECMA-119) reader and writer for the guest-image
//! pipeline.
//!
//! The reader walks the primary volume descriptor's directory tree
//! (no Joliet/Rock Ridge assumptions beyond what the ISO actually has -
//! names are taken from the primary records, `;1` versions stripped).
//! The writer emits a plain flat-root data ISO: PVD + terminator, both
//! path tables, one root directory and sector-aligned file extents. It
//! does not emit El Torito boot records, Rock Ridge or Joliet - the
//! zero-sail boot path passes `-kernel`/`-initrd` to QEMU and only needs
//! the ISO as a container for `system.sfs`.

use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use super::manifest::long_path;

pub(crate) const ISO_SECTOR: u64 = 2048;
const PVD_SECTOR: u64 = 16;
/// Sanity cap for a directory extent read into memory.
const MAX_DIR_BYTES: u64 = 64 * 1024 * 1024;
/// Cap on entries visited by one `walk` (mirrors the ext4 unpack cap's
/// spirit). Together with the visited-extent set this bounds a walk
/// with `max_depth == usize::MAX` (`--depth 0`): a directory cycle
/// errors on the repeat extent, and a fan-out of distinct directories
/// errors once the entry budget is exhausted.
const MAX_WALK_ENTRIES: u64 = 5_000_000;

// ---------------------------------------------------------------------
// Reader
// ---------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IsoEntry {
    pub name: String,
    pub extent: u64,
    pub size: u64,
    pub is_dir: bool,
    /// Multi-extent file (ISO9660 "not final record" flag): `extent`/
    /// `size` are the first extent / total size, `extents` every extent.
    pub multi_extent: bool,
    pub extents: Vec<(u64, u64)>,
}

impl IsoEntry {
    fn single(name: String, extent: u64, size: u64, is_dir: bool) -> Self {
        Self {
            name,
            extent,
            size,
            is_dir,
            multi_extent: false,
            extents: vec![(extent, size)],
        }
    }
}

fn le32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

/// Normalize an ISO directory-record name: drop the `;1` version suffix
/// and a trailing `.` (ISO9660 writes `KERNEL.;1` for `kernel`).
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

fn parse_dir_record(rec: &[u8]) -> Option<(IsoEntry, bool)> {
    if rec.len() < 34 {
        return None;
    }
    let name_len = rec[32] as usize;
    if 33 + name_len > rec.len() {
        return None;
    }
    let name = iso_name(&rec[33..33 + name_len])?;
    let more = rec[25] & 0x80 != 0; // "not final record" (multi-extent)
    Some((
        IsoEntry::single(
            name,
            le32(rec, 2) as u64,
            le32(rec, 10) as u64,
            rec[25] & 0x02 != 0,
        ),
        more,
    ))
}

fn parse_dir(data: &[u8]) -> Vec<IsoEntry> {
    let mut out = Vec::new();
    let mut pending: Option<IsoEntry> = None;
    let mut off = 0usize;
    while off < data.len() {
        let len = data[off] as usize;
        if len == 0 {
            off = (off / ISO_SECTOR as usize + 1) * ISO_SECTOR as usize;
            continue;
        }
        if off + len > data.len() {
            break;
        }
        if let Some((e, more)) = parse_dir_record(&data[off..off + len]) {
            if let Some(mut p) = pending.take() {
                if p.name == e.name {
                    // Continuation of a multi-extent file: one logical
                    // entry spanning several directory records.
                    p.size = p.size.saturating_add(e.size);
                    p.extents.push((e.extent, e.size));
                    p.multi_extent = true;
                    if more {
                        pending = Some(p);
                    } else {
                        out.push(p);
                    }
                    off += len;
                    continue;
                }
                out.push(p);
            }
            if more {
                pending = Some(e);
            } else {
                out.push(e);
            }
        }
        off += len;
    }
    if let Some(p) = pending {
        out.push(p);
    }
    out
}

/// Random-access reader over one ISO file.
pub(crate) struct IsoReader {
    file: File,
    pub volume_id: String,
    pub root: IsoEntry,
    pub len: u64,
}

impl IsoReader {
    pub(crate) fn open(path: &Path) -> Result<Self, String> {
        let mut file = File::open(long_path(path))
            .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
        let len = file
            .metadata()
            .map_err(|e| format!("cannot stat {}: {e}", path.display()))?
            .len();
        let mut sector = [0u8; ISO_SECTOR as usize];
        let mut pvd: Option<[u8; ISO_SECTOR as usize]> = None;
        for n in 0..16u64 {
            let at = PVD_SECTOR + n;
            if at * ISO_SECTOR + ISO_SECTOR > len {
                return Err(format!(
                    "{} is not an ISO9660 image (shorter than the volume descriptors)",
                    path.display()
                ));
            }
            file.seek(SeekFrom::Start(at * ISO_SECTOR))
                .map_err(|e| format!("ISO seek failed: {e}"))?;
            file.read_exact(&mut sector)
                .map_err(|e| format!("ISO read failed: {e}"))?;
            if &sector[1..6] != b"CD001" {
                return Err(format!(
                    "{} is not an ISO9660 image (bad descriptor at sector {at})",
                    path.display()
                ));
            }
            match sector[0] {
                1 => pvd = Some(sector),
                255 => break,
                _ => {}
            }
        }
        let pvd =
            pvd.ok_or_else(|| format!("{} has no primary volume descriptor", path.display()))?;
        let volume_id = String::from_utf8_lossy(&pvd[40..72]).trim().to_string();
        let rec = &pvd[156..];
        let root = IsoEntry::single(
            "/".to_string(),
            le32(rec, 2) as u64,
            le32(rec, 10) as u64,
            true,
        );
        Ok(Self {
            file,
            volume_id,
            root,
            len,
        })
    }

    pub(crate) fn read_dir(&mut self, dir: &IsoEntry) -> Result<Vec<IsoEntry>, String> {
        if !dir.is_dir {
            return Err(format!("{} is not a directory", dir.name));
        }
        let start = dir
            .extent
            .checked_mul(ISO_SECTOR)
            .ok_or_else(|| "ISO directory offset overflows".to_string())?;
        if dir.size == 0 || dir.size > MAX_DIR_BYTES || start + dir.size > self.len {
            return Err(format!(
                "implausible ISO directory {} (size {} at offset {start}, image {} bytes)",
                dir.name, dir.size, self.len
            ));
        }
        let mut data = vec![0u8; dir.size as usize];
        self.file
            .seek(SeekFrom::Start(start))
            .map_err(|e| format!("ISO seek failed: {e}"))?;
        self.file
            .read_exact(&mut data)
            .map_err(|e| format!("cannot read ISO directory {}: {e}", dir.name))?;
        Ok(parse_dir(&data))
    }

    /// Resolve a `/`-separated path (case-insensitive) from the root.
    pub(crate) fn lookup(&mut self, path: &str) -> Result<IsoEntry, String> {
        let mut cur = self.root.clone();
        for part in path.split('/').filter(|p| !p.is_empty()) {
            let entries = self.read_dir(&cur)?;
            cur = entries
                .into_iter()
                .find(|e| e.name.eq_ignore_ascii_case(part))
                .ok_or_else(|| format!("{part:?} not found in ISO directory {}", cur.name))?;
        }
        Ok(cur)
    }

    /// Read a byte range of a file entry (single-extent only).
    #[cfg(test)]
    pub(crate) fn read_range(
        &mut self,
        entry: &IsoEntry,
        offset: u64,
        buf: &mut [u8],
    ) -> Result<usize, String> {
        if entry.multi_extent {
            return Err(format!(
                "{} is a multi-extent ISO file; read_range handles a single extent only \
                 (use copy_file for the full content)",
                entry.name
            ));
        }
        if entry.is_dir {
            return Err(format!("{} is a directory", entry.name));
        }
        if offset >= entry.size {
            return Ok(0);
        }
        let want = (entry.size - offset).min(buf.len() as u64) as usize;
        self.file
            .seek(SeekFrom::Start(entry.extent * ISO_SECTOR + offset))
            .map_err(|e| format!("ISO seek failed: {e}"))?;
        self.file
            .read_exact(&mut buf[..want])
            .map_err(|e| format!("cannot read {} from ISO: {e}", entry.name))?;
        Ok(want)
    }

    /// Stream a file entry (all extents of a multi-extent file) to `out`
    /// in 1 MiB chunks.
    pub(crate) fn copy_file(
        &mut self,
        entry: &IsoEntry,
        out: &mut dyn Write,
    ) -> Result<u64, String> {
        if entry.is_dir {
            return Err(format!("{} is a directory", entry.name));
        }
        let mut buf = vec![0u8; 1024 * 1024];
        let mut done = 0u64;
        for (extent, size) in entry.extents.iter().copied() {
            let start = extent
                .checked_mul(ISO_SECTOR)
                .ok_or_else(|| format!("{}: extent offset overflows", entry.name))?;
            if start.saturating_add(size) > self.len {
                return Err(format!(
                    "{}: extent {}..{} lies outside the ISO ({} bytes)",
                    entry.name,
                    start,
                    start + size,
                    self.len
                ));
            }
            self.file
                .seek(SeekFrom::Start(start))
                .map_err(|e| format!("ISO seek failed: {e}"))?;
            let mut remaining = size;
            while remaining > 0 {
                let take = remaining.min(buf.len() as u64) as usize;
                self.file
                    .read_exact(&mut buf[..take])
                    .map_err(|e| format!("cannot read {} from ISO: {e}", entry.name))?;
                out.write_all(&buf[..take])
                    .map_err(|e| format!("write failed: {e}"))?;
                remaining -= take as u64;
                done += take as u64;
            }
        }
        Ok(done)
    }

    /// Depth-first walk (directories included). `path` starts with `/`.
    /// `max_depth` of 0 means only the root's children are visited at
    /// depth 1... a value of `usize::MAX` walks everything.
    ///
    /// Iterative (explicit stack, children pushed in reverse so visit
    /// order is the old recursive DFS order), bounded independently of
    /// `max_depth`: each directory extent is expanded at most once
    /// (a repeat is a cycle and errors), and at most
    /// [`MAX_WALK_ENTRIES`] entries are visited.
    pub(crate) fn walk(
        &mut self,
        max_depth: usize,
        f: &mut dyn FnMut(&str, &IsoEntry) -> Result<(), String>,
    ) -> Result<(), String> {
        enum Task {
            /// Expand a directory: read it and queue its entries at
            /// `child_depth` (root expansion queues depth 1).
            Expand(IsoEntry, String, usize),
            /// Visit one entry at `depth` (callback, then maybe expand).
            Visit(IsoEntry, String, usize),
        }
        let mut visited: HashSet<u64> = HashSet::new();
        visited.insert(self.root.extent);
        let mut stack = vec![Task::Expand(self.root.clone(), String::new(), 1)];
        let mut seen: u64 = 0;
        while let Some(task) = stack.pop() {
            match task {
                Task::Expand(dir, prefix, child_depth) => {
                    let entries = self.read_dir(&dir)?;
                    for e in entries.into_iter().rev() {
                        let path = format!("{prefix}/{}", e.name);
                        stack.push(Task::Visit(e, path, child_depth));
                    }
                }
                Task::Visit(e, path, depth) => {
                    seen += 1;
                    if seen > MAX_WALK_ENTRIES {
                        return Err(format!(
                            "ISO walk entry budget exceeded ({MAX_WALK_ENTRIES} entries)"
                        ));
                    }
                    f(&path, &e)?;
                    if e.is_dir && depth < max_depth {
                        if !visited.insert(e.extent) {
                            return Err(format!(
                                "ISO directory cycle: extent {} ({path}) already visited",
                                e.extent
                            ));
                        }
                        stack.push(Task::Expand(e, path, depth + 1));
                    }
                }
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------
// Writer
// ---------------------------------------------------------------------

/// Where an ISO file's bytes come from.
pub(crate) enum IsoSource {
    Path(PathBuf),
    /// Embedded sources (tests today; useful for small generated files).
    #[allow(dead_code)]
    Bytes(Vec<u8>),
}

pub(crate) struct IsoFile {
    pub name: String,
    pub source: IsoSource,
}

impl IsoFile {
    fn extent_bytes(&self) -> Result<u64, String> {
        match &self.source {
            IsoSource::Path(p) => std::fs::metadata(p)
                .map(|m| m.len())
                .map_err(|e| format!("cannot stat {}: {e}", p.display())),
            IsoSource::Bytes(b) => Ok(b.len() as u64),
        }
    }
}

fn both_u16(v: u16, out: &mut Vec<u8>) {
    out.extend_from_slice(&v.to_le_bytes());
    out.extend_from_slice(&v.to_be_bytes());
}

fn both_u32(v: u32, out: &mut Vec<u8>) {
    out.extend_from_slice(&v.to_le_bytes());
    out.extend_from_slice(&v.to_be_bytes());
}

/// 7-byte directory-record date: fixed 2024-01-01 00:00:00 UTC for
/// reproducible output (no clock input in generated ISOs).
const REC_DATE: [u8; 7] = [124, 1, 1, 0, 0, 0, 0];

fn dir_record(name: &[u8], extent: u32, size: u32, is_dir: bool) -> Vec<u8> {
    let mut rec = Vec::with_capacity(33 + name.len() + 1);
    rec.push(0); // length, filled below
    rec.push(0); // extended attribute length
    both_u32(extent, &mut rec);
    both_u32(size, &mut rec);
    rec.extend_from_slice(&REC_DATE);
    rec.push(if is_dir { 0x02 } else { 0x00 });
    rec.push(0); // file unit size
    rec.push(0); // interleave gap
    both_u16(1, &mut rec);
    rec.push(name.len() as u8);
    rec.extend_from_slice(name);
    if rec.len() % 2 == 1 {
        rec.push(0);
    }
    let len = rec.len() as u8;
    rec[0] = len;
    rec
}

/// ISO9660 file identifier: uppercase, `;1` version. A name without an
/// extension gets the conventional trailing dot (`KERNEL.;1`).
fn iso_identifier(name: &str) -> String {
    let up: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.' {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    if up.contains('.') {
        format!("{up};1")
    } else {
        format!("{up}.;1")
    }
}

/// Build the root directory records (with `extent` placeholders when
/// planning). Returns the raw bytes padded to a sector boundary.
fn build_root_dir(root_extent: u32, root_size: u32, files: &[(String, u32, u32)]) -> Vec<u8> {
    let mut data = Vec::new();
    let push = |rec: Vec<u8>, data: &mut Vec<u8>| {
        if (data.len() % ISO_SECTOR as usize) + rec.len() > ISO_SECTOR as usize {
            let pad = ISO_SECTOR as usize - data.len() % ISO_SECTOR as usize;
            data.extend(std::iter::repeat_n(0, pad));
        }
        data.extend_from_slice(&rec);
    };
    push(dir_record(&[0], root_extent, root_size, true), &mut data);
    push(dir_record(&[1], root_extent, root_size, true), &mut data);
    for (name, extent, size) in files {
        push(
            dir_record(name.as_bytes(), *extent, *size, false),
            &mut data,
        );
    }
    while data.len() % ISO_SECTOR as usize != 0 {
        data.push(0);
    }
    data
}

/// Write a flat-root ISO9660 image. Returns the total byte size.
pub(crate) fn write_iso(out: &Path, volume_id: &str, files: &[IsoFile]) -> Result<u64, String> {
    let plan: Vec<(String, u32, u64)> = files
        .iter()
        .map(|f| {
            let id = iso_identifier(&f.name);
            let size = f.extent_bytes()?;
            if size > u32::MAX as u64 {
                return Err(format!(
                    "{}: {size} bytes does not fit a single-extent ISO9660 file (4 GiB cap)",
                    f.name
                ));
            }
            Ok((id, 0u32, size))
        })
        .collect::<Result<_, String>>()?;

    // Two-pass: the root directory size does not depend on extent values.
    let root_sector: u64 = 20;
    let probe: Vec<(String, u32, u32)> = plan
        .iter()
        .map(|(n, _, s)| (n.clone(), 0, *s as u32))
        .collect();
    let root_dir = build_root_dir(root_sector as u32, 0, &probe);
    let root_size = root_dir.len() as u32;
    let root_dir = build_root_dir(root_sector as u32, root_size, &probe);
    let root_sectors = (root_dir.len() as u64) / ISO_SECTOR;

    let mut next = root_sector + root_sectors;
    let mut placed: Vec<(String, u32, u32)> = Vec::new();
    let mut extents: Vec<u64> = Vec::new();
    for (id, _, size) in &plan {
        extents.push(next);
        placed.push((id.clone(), next as u32, *size as u32));
        next += size.div_ceil(ISO_SECTOR);
    }
    let total_sectors = next;
    let root_dir = build_root_dir(root_sector as u32, root_size, &placed);

    let mut f = File::create(out).map_err(|e| format!("cannot create {}: {e}", out.display()))?;
    f.set_len(total_sectors * ISO_SECTOR)
        .map_err(|e| format!("cannot size {}: {e}", out.display()))?;

    // --- Path tables (flat root only): one record, padded to even size. ---
    let mut lpt = vec![1u8, 0];
    lpt.extend_from_slice(&(root_sector as u32).to_le_bytes());
    lpt.extend_from_slice(&1u16.to_le_bytes());
    lpt.push(0);
    if lpt.len() % 2 == 1 {
        lpt.push(0);
    }
    let mut mpt = vec![1u8, 0];
    mpt.extend_from_slice(&(root_sector as u32).to_be_bytes());
    mpt.extend_from_slice(&1u16.to_be_bytes());
    mpt.push(0);
    if mpt.len() % 2 == 1 {
        mpt.push(0);
    }

    // --- Primary volume descriptor. ---
    let mut pvd = vec![0u8; ISO_SECTOR as usize];
    pvd[0] = 1;
    pvd[1..6].copy_from_slice(b"CD001");
    pvd[6] = 1;
    pvd[8..40].fill(b' ');
    let vid = volume_id.as_bytes();
    let vid = &vid[..vid.len().min(32)];
    pvd[40..40 + vid.len()].copy_from_slice(vid);
    pvd[40 + vid.len()..72].fill(b' ');
    pvd[80..88].copy_from_slice(&{
        let mut b = Vec::new();
        both_u32(total_sectors as u32, &mut b);
        b
    });
    pvd[120..124].copy_from_slice(&{
        let mut b = Vec::new();
        both_u16(1, &mut b);
        b
    });
    pvd[124..128].copy_from_slice(&{
        let mut b = Vec::new();
        both_u16(1, &mut b);
        b
    });
    pvd[128..132].copy_from_slice(&{
        let mut b = Vec::new();
        both_u16(ISO_SECTOR as u16, &mut b);
        b
    });
    pvd[132..140].copy_from_slice(&{
        let mut b = Vec::new();
        both_u32(lpt.len() as u32, &mut b);
        b
    });
    pvd[140..144].copy_from_slice(&18u32.to_le_bytes());
    pvd[148..152].copy_from_slice(&19u32.to_be_bytes());
    let root_rec = dir_record(&[0], root_sector as u32, root_size, true);
    pvd[156..156 + root_rec.len()].copy_from_slice(&root_rec);
    for range in [190..318, 318..446, 446..574] {
        pvd[range].fill(b' ');
    }
    let app = b"ZERO-SAIL IMAGE PACKER";
    pvd[574..574 + app.len()].copy_from_slice(app);
    pvd[574 + app.len()..702].fill(b' ');
    for range in [702..739, 739..776, 776..813] {
        pvd[range].fill(b' ');
    }
    // Volume creation/modification dates: YYYYMMDDHHMMSScc + tz.
    for range in [813..830, 830..847, 847..864, 864..881] {
        pvd[range].copy_from_slice(b"2024010100000000\0");
    }
    pvd[881] = 1;

    // --- Terminator. ---
    let mut term = vec![0u8; ISO_SECTOR as usize];
    term[0] = 255;
    term[1..6].copy_from_slice(b"CD001");
    term[6] = 1;

    let write_at = |f: &mut File, sector: u64, data: &[u8]| -> Result<(), String> {
        f.seek(SeekFrom::Start(sector * ISO_SECTOR))
            .map_err(|e| format!("ISO seek failed: {e}"))?;
        f.write_all(data)
            .map_err(|e| format!("ISO write failed: {e}"))
    };
    write_at(&mut f, PVD_SECTOR, &pvd)?;
    write_at(&mut f, PVD_SECTOR + 1, &term)?;
    write_at(&mut f, 18, &lpt)?;
    write_at(&mut f, 19, &mpt)?;
    write_at(&mut f, root_sector, &root_dir)?;

    // --- File extents (streamed). ---
    for (file, extent) in files.iter().zip(extents.iter()) {
        f.seek(SeekFrom::Start(extent * ISO_SECTOR))
            .map_err(|e| format!("ISO seek failed: {e}"))?;
        match &file.source {
            IsoSource::Bytes(b) => f
                .write_all(b)
                .map_err(|e| format!("ISO write failed: {e}"))?,
            IsoSource::Path(p) => {
                let mut src =
                    File::open(p).map_err(|e| format!("cannot open {}: {e}", p.display()))?;
                std::io::copy(&mut src, &mut f).map_err(|e| format!("ISO write failed: {e}"))?;
            }
        }
    }
    f.flush().map_err(|e| format!("ISO flush failed: {e}"))?;
    Ok(total_sectors * ISO_SECTOR)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "zero-sail-iso-test-{}-{}-{}",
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
    fn iso_identifier_is_uppercase_with_version() {
        assert_eq!(iso_identifier("system.sfs"), "SYSTEM.SFS;1");
        assert_eq!(iso_identifier("kernel"), "KERNEL.;1");
        assert_eq!(iso_identifier("initrd.img"), "INITRD.IMG;1");
    }

    #[test]
    fn directory_record_parses_back() {
        let rec = dir_record(b"FOO.TXT;1", 42, 100, false);
        let (e, more) = parse_dir_record(&rec).unwrap();
        assert!(!more);
        assert_eq!(e.name, "FOO.TXT");
        assert_eq!(e.extent, 42);
        assert_eq!(e.size, 100);
        assert!(!e.is_dir);
    }

    #[test]
    fn write_then_read_round_trip() {
        let dir = scratch("rt");
        let iso = dir.join("t.iso");
        let files = vec![
            IsoFile {
                name: "system.sfs".into(),
                source: IsoSource::Bytes(vec![0xAA; 5000]),
            },
            IsoFile {
                name: "kernel".into(),
                source: IsoSource::Bytes(b"kernel-bytes".to_vec()),
            },
        ];
        let size = write_iso(&iso, "TESTVOL", &files).unwrap();
        assert_eq!(size, std::fs::metadata(&iso).unwrap().len());

        let mut r = IsoReader::open(&iso).unwrap();
        assert_eq!(r.volume_id, "TESTVOL");
        let entries = r.read_dir(&r.root.clone()).unwrap();
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert!(names.contains(&"SYSTEM.SFS"), "{names:?}");
        assert!(names.contains(&"KERNEL"), "{names:?}");

        let e = r.lookup("system.sfs").unwrap();
        assert_eq!(e.size, 5000);
        let mut data = Vec::new();
        r.copy_file(&e, &mut data).unwrap();
        assert_eq!(data, vec![0xAA; 5000]);

        let k = r.lookup("KERNEL").unwrap();
        let mut kb = vec![0u8; 64];
        let n = r.read_range(&k, 0, &mut kb).unwrap();
        assert_eq!(&kb[..n], b"kernel-bytes");

        // Walk visits both files at depth 1.
        let mut seen = Vec::new();
        r.walk(1, &mut |p, _e| {
            seen.push(p.to_string());
            Ok(())
        })
        .unwrap();
        assert_eq!(seen.len(), 2, "{seen:?}");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reject_non_iso() {
        let dir = scratch("bad");
        let p = dir.join("not.iso");
        std::fs::write(&p, vec![0u8; 4096]).unwrap();
        let err = match IsoReader::open(&p) {
            Ok(_) => panic!("garbage accepted as ISO"),
            Err(e) => e,
        };
        assert!(err.contains("not an ISO9660"), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn multi_extent_file_is_concatenated() {
        let dir = scratch("multi");
        let iso = dir.join("m.iso");
        let files = vec![
            IsoFile {
                name: "a".into(),
                source: IsoSource::Bytes(b"hello".to_vec()),
            },
            IsoFile {
                name: "b".into(),
                source: IsoSource::Bytes(b"world".to_vec()),
            },
        ];
        write_iso(&iso, "MULTI", &files).unwrap();
        let mut bytes = std::fs::read(&iso).unwrap();
        // Patch the two root records into one multi-extent file: both
        // named M.;1, the first marked "not final record" (0x80).
        let base = (20 * ISO_SECTOR) as usize;
        let mut off = base;
        let mut patched = 0;
        while off < base + ISO_SECTOR as usize {
            let len = bytes[off] as usize;
            if len == 0 {
                break;
            }
            let name_len = bytes[off + 32] as usize;
            let name = bytes[off + 33..off + 33 + name_len].to_vec();
            if name == b"A.;1" || name == b"B.;1" {
                bytes[off + 33..off + 33 + 4].copy_from_slice(b"M.;1");
                if name == b"A.;1" {
                    bytes[off + 25] |= 0x80;
                }
                patched += 1;
            }
            off += len;
        }
        assert_eq!(patched, 2);
        let patched_iso = dir.join("m2.iso");
        std::fs::write(&patched_iso, &bytes).unwrap();

        let mut r = IsoReader::open(&patched_iso).unwrap();
        let e = r.lookup("m").unwrap();
        assert!(e.multi_extent);
        assert_eq!(e.size, 10);
        assert_eq!(e.extents.len(), 2);
        let mut data = Vec::new();
        r.copy_file(&e, &mut data).unwrap();
        assert_eq!(data, b"helloworld");
        // Range reads cannot express a multi-extent file: refuse loudly.
        let mut one = [0u8; 4];
        let err = r.read_range(&e, 0, &mut one).unwrap_err();
        assert!(err.contains("multi-extent"), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn oversized_file_is_refused() {
        // A 4 GiB+ extent is rejected by the planner; use a sparse file.
        let dir = scratch("big");
        let big = dir.join("big.bin");
        let f = File::create(&big).unwrap();
        f.set_len(u32::MAX as u64 + 1).unwrap();
        drop(f);
        let iso = dir.join("big.iso");
        let err = write_iso(
            &iso,
            "BIG",
            &[IsoFile {
                name: "big.bin".into(),
                source: IsoSource::Path(big.clone()),
            }],
        )
        .unwrap_err();
        assert!(err.contains("4 GiB cap"), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn walk_dir_cycle_to_root_errors_instead_of_hanging() {
        let dir = scratch("cycle");
        let iso = dir.join("c.iso");
        let files = vec![
            IsoFile {
                name: "a".into(),
                source: IsoSource::Bytes(b"hello".to_vec()),
            },
            IsoFile {
                name: "b".into(),
                source: IsoSource::Bytes(b"world".to_vec()),
            },
        ];
        write_iso(&iso, "CYCLE", &files).unwrap();
        // Patch file A's root record into a directory pointing at the
        // root extent (sector 20, as written by write_iso): descending
        // into it would revisit the root forever without a visited set.
        let mut bytes = std::fs::read(&iso).unwrap();
        let base = (20 * ISO_SECTOR) as usize;
        let mut off = base;
        let mut patched = false;
        while off < base + ISO_SECTOR as usize {
            let len = bytes[off] as usize;
            if len == 0 {
                break;
            }
            let name_len = bytes[off + 32] as usize;
            let name = bytes[off + 33..off + 33 + name_len].to_vec();
            if name == b"A.;1" {
                bytes[off + 25] |= 0x02; // directory flag
                bytes[off + 2..off + 6].copy_from_slice(&20u32.to_le_bytes());
                bytes[off + 6..off + 10].copy_from_slice(&20u32.to_be_bytes());
                patched = true;
            }
            off += len;
        }
        assert!(patched);
        let cyc = dir.join("c2.iso");
        std::fs::write(&cyc, &bytes).unwrap();

        let mut r = IsoReader::open(&cyc).unwrap();
        // At depth 1 the cyclic directory is never expanded: no error.
        let mut seen = Vec::new();
        r.walk(1, &mut |p, _e| {
            seen.push(p.to_string());
            Ok(())
        })
        .unwrap();
        assert_eq!(seen.len(), 2, "{seen:?}");
        // Unbounded depth (--depth 0 -> usize::MAX) must error, not hang.
        let err = r.walk(usize::MAX, &mut |_p, _e| Ok(())).unwrap_err();
        assert!(err.contains("cycle"), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
