//! `zero-sail image`: unpack, modify and repack the Bliss guest image
//! (ISO9660 -> system.sfs (SquashFS/zstd) -> system.img (ext4)).
//!
//! Pipeline pieces live in submodules: [`iso`] (ISO9660 reader/writer),
//! [`squash`] (SquashFS via backhand), [`ext4`] (ext4 reader plus a
//! conservative in-place writer) and [`manifest`] (the sidecar manifest
//! that carries Unix metadata across a Windows host tree).
//!
//! Typical flow:
//! ```text
//! zero-sail image unpack --iso images/bliss-v15.9.2.iso --out work --keep-images
//! # edit work/system/... (manifest maps guest paths to host names)
//! zero-sail image apply --tree work/system --img work/system.img --out work/system-new.img
//! zero-sail image pack --img work/system-new.img --out work/Bliss-custom.sfs
//! ```

mod ext4;
mod iso;
mod manifest;
mod squash;

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use ext4::{Ext4Info, Ext4Reader};
use manifest::{
    default_manifest_path, diff_manifests, load_manifest, long_path, manifest_to_string, EntryKind,
    TreeEntry,
};

const USAGE: &str = "\
zero-sail image - unpack/modify/repack the Bliss guest image

USAGE:
  zero-sail image inspect --iso <path> [--depth N]
  zero-sail image inspect --sfs <path>
  zero-sail image inspect --img <path>
  zero-sail image unpack --iso <path> --out <dir> [--keep-images] [--force]
  zero-sail image unpack --sfs <path> --out <dir> [--keep-images] [--force]
  zero-sail image unpack --img <path> --out <dir> [--force]
  zero-sail image apply --tree <dir> --img <path> [--out <path>] [--in-place]
                          [--allow-partial] [--no-verify] [--size BYTES] [--force]
  zero-sail image pack --img <path> --out <path.sfs|path.iso> [--iso-template <iso>]
                          [--kernel <path>] [--initrd <path>] [--volume-id ID] [--force]
  zero-sail image cat --img <path> --path <guest path> [--out <file>]
  zero-sail image tree-diff --a <tree dir> --b <tree dir>

inspect : print the ISO layout, the system.sfs compression/version and the
          system.img ext4 superblock summary.
unpack  : stream system.img out of the ISO/SquashFS, then extract the ext4
          tree into <dir>/system/ plus <dir>/system.manifest.tsv (modes,
          owners, symlink targets and content digests preserved across the
          Windows host). --keep-images also keeps system.sfs/system.img.
apply   : rebuild the ext4 image from the tree (add/remove/rename fully
          supported; xattrs/timestamps/inode numbers are not preserved), or
          with --in-place patch only existing files whose new content fits
          their allocated blocks (preserves SELinux labels and metadata;
          no add/remove/grow).
          Default output is <img>.new (in-place: <img>.custom); the input
          image is never overwritten unless --out points at it with --force.
pack    : rebuild system.sfs (zstd, 128 KiB blocks) from an ext4 image; for
          a .iso output also write a plain ISO9660 with system.sfs plus the
          kernel/initrd from --iso-template (or --kernel/--initrd).
cat     : stream one file out of an ext4 image (stdout, or --out <file>).
tree-diff: compare two unpacked trees via their manifests; exit failure on
          any difference.

Limits: the generated ISO has no El Torito/Rock Ridge/Joliet (boot with
-kernel/-initrd, the ISO only carries system.sfs); xattrs (SELinux labels)
survive only the --in-place path; device nodes are recorded but not
recreated by a rebuild. Never writes to the input images.";

fn flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let mut i = 0;
    while i + 1 < args.len() {
        if args[i] == flag {
            return Some(args[i + 1].as_str());
        }
        i += 1;
    }
    None
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn path_arg(args: &[String], flag: &str) -> Result<PathBuf, String> {
    flag_value(args, flag)
        .map(PathBuf::from)
        .ok_or_else(|| format!("missing required {flag} <path>"))
}

/// Refuse to clobber an existing output unless `--force`.
fn refuse_existing(p: &Path, force: bool) -> Result<(), String> {
    if fs::metadata(long_path(p)).is_ok() && !force {
        Err(format!(
            "{} already exists (pass --force to overwrite)",
            p.display()
        ))
    } else {
        Ok(())
    }
}

// ---------------------------------------------------------------------
// Output aliasing guards
// ---------------------------------------------------------------------

/// File identity: (device, inode) on Unix, (volume serial, file index) on
/// Windows via `GetFileInformationByHandle` (the stable-API equivalent is
/// still unstable as of Rust 1.100).
#[cfg(unix)]
fn file_identity(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let m = fs::metadata(long_path(path)).ok()?;
    Some((m.dev(), m.ino()))
}

#[cfg(windows)]
fn file_identity(path: &Path) -> Option<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };
    let f = File::open(long_path(path)).ok()?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let handle = HANDLE(f.as_raw_handle() as isize);
    unsafe { GetFileInformationByHandle(handle, &mut info) }.ok()?;
    Some((
        info.dwVolumeSerialNumber as u64,
        ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64,
    ))
}

#[cfg(not(any(unix, windows)))]
fn file_identity(path: &Path) -> Option<(u64, u64)> {
    let _ = path;
    None
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (file_identity(a), file_identity(b)) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

/// Canonical form of a path that may not exist yet: canonicalize the
/// parent and append the file name.
fn canonical_target(p: &Path) -> Option<PathBuf> {
    if let Ok(c) = fs::canonicalize(long_path(p)) {
        return Some(c);
    }
    let name = p.file_name()?;
    let parent = p
        .parent()
        .filter(|q| !q.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::canonicalize(long_path(parent))
        .ok()
        .map(|c| c.join(name))
}

/// Comparison key for a canonical path: case-folded on Windows.
fn path_key(p: &Path) -> String {
    let s = p
        .to_string_lossy()
        .replace('/', std::path::MAIN_SEPARATOR_STR);
    if cfg!(windows) {
        s.to_lowercase()
    } else {
        s
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    match (canonical_target(a), canonical_target(b)) {
        (Some(x), Some(y)) => path_key(&x) == path_key(&y),
        _ => false,
    }
}

/// Refuse an output path that resolves to any input (exact, relative vs
/// absolute, case variant, symlink or hardlink alias). Must be called
/// before the output is created or truncated.
fn ensure_distinct_output(inputs: &[&Path], out: &Path) -> Result<(), String> {
    for input in inputs {
        if same_file(input, out) || same_path(input, out) {
            return Err(format!(
                "refusing to write {}: it resolves to the input {} \
                 (choose an output outside the input)",
                out.display(),
                input.display()
            ));
        }
    }
    Ok(())
}

/// Refuse an output that lives inside the input tree directory.
fn ensure_outside_dir(dir: &Path, out: &Path) -> Result<(), String> {
    if let (Some(d), Some(o)) = (canonical_target(dir), canonical_target(out)) {
        let dk = path_key(&d);
        let ok = path_key(&o);
        if ok == dk || ok.starts_with(&format!("{dk}{}", std::path::MAIN_SEPARATOR)) {
            return Err(format!(
                "refusing to write {}: it is inside the input tree {}",
                out.display(),
                dir.display()
            ));
        }
    }
    Ok(())
}

/// Validate an explicit `--size`: byte count, 4 KiB aligned, an 8-block
/// multiple (the ext writer's bitmap alignment) and within the 32-bit
/// block limit. An unparsable value is an error, never a silent fallback.
fn parse_size_arg(args: &[String]) -> Result<Option<u64>, String> {
    let Some(v) = flag_value(args, "--size") else {
        return Ok(None);
    };
    let n: u64 = v
        .parse()
        .map_err(|_| format!("--size {v:?} is not a byte count"))?;
    if n == 0 {
        return Err("--size must be greater than zero".to_string());
    }
    if n % 4096 != 0 {
        return Err(format!(
            "--size {n} is not a multiple of 4096 (ext4 block size)"
        ));
    }
    let blocks = n / 4096;
    if blocks % 8 != 0 {
        return Err(format!(
            "--size {n} is not a multiple of 32768 bytes (8 ext4 blocks; {} blocks)",
            blocks
        ));
    }
    if blocks > u32::MAX as u64 {
        return Err(format!(
            "--size {n} exceeds the 32-bit ext4 block limit ({} blocks > {})",
            blocks,
            u32::MAX
        ));
    }
    Ok(Some(n))
}

/// `<path><suffix>` (`img` + `.new` -> `img.new`).
fn with_suffix(p: &Path, suffix: &str) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// Unique staging path next to `out`: never a fixed suffix that could
/// collide with an input or with a previous run's leftover.
fn staging_path(out: &Path, tag: &str) -> PathBuf {
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stem = out
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "image".to_string());
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    parent.join(format!(".{stem}.{}.{nanos}.{tag}.tmp", std::process::id()))
}

fn report_file(p: &Path) -> Result<(), String> {
    let long = long_path(p);
    let len = fs::metadata(&long)
        .map_err(|e| format!("cannot stat {}: {e}", p.display()))?
        .len();
    let sha =
        crate::prep::sha256_file(&long).map_err(|e| format!("cannot hash {}: {e}", p.display()))?;
    println!("  {} ({len} bytes, sha256:{sha})", p.display());
    Ok(())
}

fn copy_stream(src: &Path, dst: &Path) -> Result<u64, String> {
    let mut r =
        File::open(long_path(src)).map_err(|e| format!("cannot open {}: {e}", src.display()))?;
    let mut w = File::create(long_path(dst))
        .map_err(|e| format!("cannot create {}: {e}", dst.display()))?;
    let n = std::io::copy(&mut r, &mut w).map_err(|e| format!("copy failed: {e}"))?;
    w.flush()
        .map_err(|e| format!("flush {}: {e}", dst.display()))?;
    Ok(n)
}

// ---------------------------------------------------------------------
// inspect
// ---------------------------------------------------------------------

fn inspect_sfs_at(path: &Path, offset: u64, label: &str) -> Result<(), String> {
    let sb = squash::read_super(path, offset)?;
    println!("{label}: {}", sb.summary());
    println!(
        "  layout: root_inode={} inode_table={} dir_table={} fragment_table={} export_table={} block_log={} flags={:#x}",
        sb.root_inode,
        sb.inode_table_start,
        sb.directory_table_start,
        sb.fragment_table_start,
        sb.export_table_start,
        sb.block_log,
        sb.flags
    );
    let fs = squash::open_at(path, offset)?;
    for e in squash::list(&fs) {
        println!("  {:7} {:>12}  {}", e.kind, e.size, e.path);
    }
    if let Some(node) = squash::find(&fs, "system.img") {
        let prefix = squash::read_prefix(&fs, node, 2048)?;
        if prefix.len() >= 2048 {
            match Ext4Info::parse(&prefix[1024..]) {
                Ok(info) => {
                    println!("  system.img: {}", info.summary());
                    let unsupported = info.unsupported_features();
                    if !unsupported.is_empty() {
                        println!(
                            "  system.img: UNSUPPORTED ext4 features: {} - unpack/apply will refuse",
                            unsupported.join(", ")
                        );
                    }
                }
                Err(e) => println!("  system.img: no ext4 superblock ({e})"),
            }
        }
    }
    Ok(())
}

fn cmd_inspect(args: &[String]) -> Result<(), String> {
    if let Some(iso) = flag_value(args, "--iso") {
        let iso = Path::new(iso);
        let mut r = iso::IsoReader::open(iso)?;
        println!(
            "ISO: {} ({} bytes, {} sectors)",
            iso.display(),
            r.len,
            r.len / iso::ISO_SECTOR
        );
        println!("  volume id: {:?}", r.volume_id);
        let depth = flag_value(args, "--depth")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(2);
        let max = if depth == 0 { usize::MAX } else { depth };
        let mut sfs_entry = None;
        r.walk(max, &mut |path, e| {
            println!(
                "  {}{}  {} bytes  extent {}",
                path,
                if e.is_dir { "/" } else { "" },
                e.size,
                e.extent
            );
            if path
                .trim_start_matches('/')
                .eq_ignore_ascii_case("system.sfs")
            {
                sfs_entry = Some(e.clone());
            }
            Ok(())
        })?;
        if let Some(e) = sfs_entry {
            inspect_sfs_at(iso, e.extent * iso::ISO_SECTOR, "system.sfs")?;
        } else {
            println!("  (no system.sfs in the ISO root)");
        }
        return Ok(());
    }
    if let Some(sfs) = flag_value(args, "--sfs") {
        return inspect_sfs_at(Path::new(sfs), 0, "squashfs");
    }
    if let Some(img) = flag_value(args, "--img") {
        let mut r = Ext4Reader::open(Path::new(img))?;
        println!("{}", r.info.summary());
        let top = r.child_count("")?;
        println!("  root directory entries: {top}");
        return Ok(());
    }
    Err("inspect needs --iso, --sfs or --img".to_string())
}

// ---------------------------------------------------------------------
// unpack
// ---------------------------------------------------------------------

fn cmd_unpack(args: &[String]) -> Result<(), String> {
    let out = path_arg(args, "--out")?;
    let force = has_flag(args, "--force");
    let keep = has_flag(args, "--keep-images");
    let inputs = ["--iso", "--sfs", "--img"]
        .iter()
        .filter(|f| flag_value(args, f).is_some())
        .count();
    if inputs != 1 {
        return Err("unpack needs exactly one of --iso, --sfs or --img".to_string());
    }
    let tree = out.join("system");
    if tree.exists() && !force {
        return Err(format!(
            "{} already exists (pass --force to overwrite)",
            tree.display()
        ));
    }
    // Refuse outputs aliasing the input before creating or truncating
    // anything (a case/relative/symlink/hardlink alias must not destroy it).
    let source = match (
        flag_value(args, "--iso"),
        flag_value(args, "--sfs"),
        flag_value(args, "--img"),
    ) {
        (Some(p), _, _) | (_, Some(p), _) | (_, _, Some(p)) => PathBuf::from(p),
        _ => unreachable!("exactly one input was checked above"),
    };
    let mut outputs = vec![tree.clone(), default_manifest_path(&tree)];
    if keep && flag_value(args, "--img").is_none() {
        outputs.push(out.join("system.sfs"));
        outputs.push(out.join("system.img"));
    }
    for p in &outputs {
        ensure_distinct_output(&[&source], p)?;
    }
    ensure_outside_dir(&tree, &source)?;
    fs::create_dir_all(&out).map_err(|e| format!("cannot create {}: {e}", out.display()))?;
    let tmp = out.join(".zero-sail-tmp");
    fs::create_dir_all(&tmp).map_err(|e| format!("cannot create {}: {e}", tmp.display()))?;

    let img_path: PathBuf;
    if let Some(img) = flag_value(args, "--img") {
        img_path = PathBuf::from(img);
    } else {
        let (sfs_path, offset): (PathBuf, u64) = if let Some(iso) = flag_value(args, "--iso") {
            let iso = PathBuf::from(iso);
            let mut r = iso::IsoReader::open(&iso)?;
            let e = r.lookup("system.sfs")?;
            if e.is_dir {
                return Err(format!("/system.sfs is a directory in {}", iso.display()));
            }
            if keep {
                let p = out.join("system.sfs");
                refuse_existing(&p, force)?;
                let mut w = File::create(&p)
                    .map_err(|err| format!("cannot create {}: {err}", p.display()))?;
                r.copy_file(&e, &mut w)?;
                println!("  wrote {} ({} bytes)", p.display(), e.size);
            }
            (iso, e.extent * iso::ISO_SECTOR)
        } else {
            let sfs = PathBuf::from(flag_value(args, "--sfs").unwrap());
            if keep {
                let p = out.join("system.sfs");
                refuse_existing(&p, force)?;
                copy_stream(&sfs, &p)?;
                println!(
                    "  wrote {} ({} bytes)",
                    p.display(),
                    fs::metadata(&p).map(|m| m.len()).unwrap_or(0)
                );
            }
            (sfs, 0)
        };
        let fs_reader = squash::open_at(&sfs_path, offset)?;
        let node = squash::find(&fs_reader, "system.img").ok_or_else(|| {
            format!(
                "no system.img inside the SquashFS of {}",
                sfs_path.display()
            )
        })?;
        let size = match &node.inner {
            backhand::InnerNode::File(f) => f.file_len() as u64,
            _ => 0,
        };
        img_path = if keep {
            out.join("system.img")
        } else {
            tmp.join("system.img")
        };
        refuse_existing(&img_path, force)?;
        let mut w = File::create(&img_path)
            .map_err(|e| format!("cannot create {}: {e}", img_path.display()))?;
        squash::copy_file(&fs_reader, node, &mut w)?;
        w.flush()
            .map_err(|e| format!("flush {}: {e}", img_path.display()))?;
        println!("  extracted system.img ({size} bytes)");
    }

    let mut r = Ext4Reader::open(&img_path)?;
    println!("{}", r.info.summary());
    let mut entries = Vec::new();
    let stats = r.walk_tree(Some(&tree), &mut entries)?;
    let manifest_path = default_manifest_path(&tree);
    fs::write(&manifest_path, manifest_to_string(&entries))
        .map_err(|e| format!("cannot write {}: {e}", manifest_path.display()))?;
    println!(
        "  tree: {} entries ({} dirs, {} files, {} symlinks, {} special, {} skipped), {} bytes",
        stats.entries,
        stats.dirs,
        stats.files,
        stats.symlinks,
        stats.special,
        stats.skipped,
        stats.bytes
    );
    println!(
        "  manifest: {} ({} entries)",
        manifest_path.display(),
        entries.len()
    );
    if keep {
        if img_path.exists() {
            report_file(&img_path)?;
        }
        let sfs = out.join("system.sfs");
        if sfs.exists() {
            report_file(&sfs)?;
        }
    } else {
        let _ = fs::remove_dir_all(&tmp);
    }
    Ok(())
}

// ---------------------------------------------------------------------
// apply (rebuild via arcbox-ext4, or conservative in-place patch)
// ---------------------------------------------------------------------

/// Whether the rebuild writer can represent this entry kind.
fn rebuildable(e: &TreeEntry) -> bool {
    matches!(
        e.kind,
        EntryKind::Dir | EntryKind::File | EntryKind::Symlink | EntryKind::Hardlink
    )
}

fn build_ext4(
    tree: &Path,
    entries: &[TreeEntry],
    out: &Path,
    min_size: u64,
    exact_size: bool,
    label: &str,
) -> Result<u64, String> {
    use fstool::block::FileBackend;
    use fstool::fs::ext::{BuildPlan, Ext, FsKind};
    use fstool::fs::FileMeta;

    let block_size = 4096u32;

    // Size the image from the tree: fstool's planner sums file blocks,
    // inodes, journal and metadata, then adds 10% slack.
    let mut plan = BuildPlan::new(block_size, FsKind::Ext4);
    // /lost+found is part of the manifest when the source image has it;
    // letting fstool create its own would duplicate that path.
    plan.create_lost_found = false;
    for e in entries {
        match e.kind {
            EntryKind::Dir => plan.add_dir(),
            EntryKind::File | EntryKind::Hardlink => plan.add_file(e.size),
            EntryKind::Symlink => plan.add_symlink(e.extra.len()),
            _ => plan.add_device(),
        }
    }
    let mut opts = plan.to_format_opts();
    let min_blocks = u32::try_from(min_size.div_ceil(block_size as u64)).map_err(|_| {
        format!(
            "image size {min_size} exceeds the 32-bit ext4 block limit \
             ({} bytes at {block_size}-byte blocks)",
            u32::MAX as u64 * block_size as u64
        )
    })?;
    if exact_size {
        // An explicit --size is the contract: write exactly that geometry
        // (the ext writer fails cleanly if the tree does not fit).
        opts.blocks_count = min_blocks;
    } else if opts.blocks_count < min_blocks {
        opts.blocks_count = min_blocks;
    }
    opts.mtime = 0;
    let mut label_bytes = [0u8; 16];
    let lb = label.as_bytes();
    let take = lb.len().min(16);
    label_bytes[..take].copy_from_slice(&lb[..take]);
    opts.volume_label = label_bytes;
    let image_size = opts.blocks_count as u64 * block_size as u64;
    println!(
        "  layout: {} blocks x {} = {} bytes ({} inodes)",
        opts.blocks_count, block_size, image_size, opts.inodes_count
    );

    let mut dev = FileBackend::create(long_path(out), image_size)
        .map_err(|e| format!("cannot create {}: {e}", out.display()))?;
    let mut ext =
        Ext::format_with(&mut dev, &opts).map_err(|e| format!("ext4 format failed: {e}"))?;

    let meta_for = |e: &TreeEntry| {
        let mut meta = FileMeta::default();
        meta.mode = (e.mode & 0o7777) as u16;
        meta.uid = e.uid;
        meta.gid = e.gid;
        meta.mtime = 0;
        meta.atime = 0;
        meta.ctime = 0;
        meta
    };

    let root = entries.iter().find(|e| e.path.is_empty());
    if let Some(root) = root {
        ext.chmod(&mut dev, 2u32, (root.mode & 0o7777) as u16)
            .map_err(|e| format!("ext4 root chmod: {e}"))?;
        ext.chown(&mut dev, 2u32, root.uid, root.gid)
            .map_err(|e| format!("ext4 root chown: {e}"))?;
    }

    let mut sorted: Vec<&TreeEntry> = entries.iter().filter(|e| !e.path.is_empty()).collect();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));
    let mut inos: HashMap<String, u32> = HashMap::new();
    let mut links: HashMap<(u32, String), u32> = HashMap::new();
    let mut skipped = 0u64;
    for e in sorted {
        // Unrepresentable kinds are skipped before parent resolution: they
        // have no host file and their parent may not exist in the tree.
        if !rebuildable(e) {
            skipped += 1;
            continue;
        }
        let (parent_path, name) = match e.path.rsplit_once('/') {
            Some((p, n)) => (p, n),
            None => ("", e.path.as_str()),
        };
        let parent_ino = if parent_path.is_empty() {
            2u32
        } else {
            *inos.get(parent_path).ok_or_else(|| {
                format!(
                    "internal error: parent {parent_path:?} of {:?} not written",
                    e.path
                )
            })?
        };
        let meta = meta_for(e);
        match e.kind {
            EntryKind::Dir => {
                let ino = ext
                    .add_dir_to(&mut dev, parent_ino, name.as_bytes(), meta)
                    .map_err(|err| format!("ext4 add dir {}: {err}", e.path))?;
                inos.insert(e.path.clone(), ino);
            }
            EntryKind::File => {
                if e.ino != 0 {
                    if let Some(target) = links.get(&(e.ino, e.extra.clone())) {
                        ext.add_link_to(&mut dev, parent_ino, name.as_bytes(), *target)
                            .map_err(|err| format!("ext4 link {}: {err}", e.path))?;
                        continue;
                    }
                }
                let host = tree.join(e.host.replace('/', std::path::MAIN_SEPARATOR_STR));
                let mut f = File::open(long_path(&host))
                    .map_err(|err| format!("cannot open {}: {err}", host.display()))?;
                let len = f
                    .metadata()
                    .map_err(|err| format!("stat {}: {err}", host.display()))?
                    .len();
                let ino = ext
                    .add_file_to_streaming(&mut dev, parent_ino, name.as_bytes(), &mut f, len, meta)
                    .map_err(|err| format!("ext4 add file {}: {err}", e.path))?;
                inos.insert(e.path.clone(), ino);
                if e.ino != 0 {
                    links.insert((e.ino, e.extra.clone()), ino);
                }
            }
            EntryKind::Symlink => {
                let ino = ext
                    .add_symlink_to(
                        &mut dev,
                        parent_ino,
                        name.as_bytes(),
                        e.extra.as_bytes(),
                        meta,
                    )
                    .map_err(|err| format!("ext4 add symlink {}: {err}", e.path))?;
                inos.insert(e.path.clone(), ino);
            }
            EntryKind::Hardlink => {
                let target = *inos
                    .get(&e.extra)
                    .ok_or_else(|| format!("hardlink target {:?} not written", e.extra))?;
                ext.add_link_to(&mut dev, parent_ino, name.as_bytes(), target)
                    .map_err(|err| format!("ext4 link {}: {err}", e.path))?;
            }
            _ => skipped += 1,
        }
    }
    ext.flush(&mut dev)
        .map_err(|e| format!("ext4 flush failed: {e}"))?;
    drop(dev);
    if skipped > 0 {
        println!(
            "note: {skipped} special entries (device/fifo/socket) cannot be represented by the \
             rebuild writer and were skipped"
        );
    }
    fs::metadata(long_path(out))
        .map(|m| m.len())
        .map_err(|e| format!("cannot stat {}: {e}", out.display()))
}

fn cmd_apply(args: &[String]) -> Result<(), String> {
    let tree = path_arg(args, "--tree")?;
    let img = path_arg(args, "--img")?;
    let force = has_flag(args, "--force");
    let manifest_arg = flag_value(args, "--manifest").map(PathBuf::from);
    let loaded = load_manifest(&tree, manifest_arg.as_deref())?;
    let entries = loaded.ok_or_else(|| {
        format!(
            "no manifest for {} - unpack a tree first or pass --manifest",
            tree.display()
        )
    })?;

    if has_flag(args, "--in-place") {
        let out = flag_value(args, "--out")
            .map(PathBuf::from)
            .unwrap_or_else(|| with_suffix(&img, ".custom"));
        ensure_distinct_output(&[&img], &out)?;
        ensure_outside_dir(&tree, &out)?;
        refuse_existing(&out, force)?;
        let copied = copy_stream(&img, &out)?;
        println!(
            "  copied {} -> {} ({copied} bytes)",
            img.display(),
            out.display()
        );
        let mut r = Ext4Reader::open_rw(&out)?;
        let stats = r.apply_in_place(&tree, &entries, has_flag(args, "--allow-partial"))?;
        println!(
            "in-place apply: {} replaced ({} bytes), {} unchanged, {} metadata updated, \
             {} unsupported",
            stats.replaced,
            stats.bytes_written,
            stats.unchanged,
            stats.metadata_updated,
            stats.unsupported
        );
        report_file(&out)?;
    } else {
        let out = flag_value(args, "--out")
            .map(PathBuf::from)
            .unwrap_or_else(|| with_suffix(&img, ".new"));
        ensure_distinct_output(&[&img], &out)?;
        ensure_outside_dir(&tree, &out)?;
        refuse_existing(&out, force)?;
        let size_arg = parse_size_arg(args)?;
        let min_size = match size_arg {
            Some(n) => n,
            None => fs::metadata(long_path(&img))
                .map(|m| m.len())
                .map_err(|e| format!("cannot stat {}: {e} (pass --size)", img.display()))?,
        };
        let label = flag_value(args, "--label").unwrap_or("system");
        println!(
            "  rebuilding ext4 from {} ({} entries, {} bytes) -> {}",
            tree.display(),
            entries.len(),
            if size_arg.is_some() {
                format!("exact size {min_size}")
            } else {
                format!("min size {min_size}")
            },
            out.display()
        );
        let size = build_ext4(&tree, &entries, &out, min_size, size_arg.is_some(), label)?;
        println!("  wrote {} ({size} bytes)", out.display());
        if !has_flag(args, "--no-verify") {
            // The rebuild writer cannot represent device/fifo/socket
            // entries; drop them from the expectation so verification
            // agrees with what was written.
            let expected: Vec<TreeEntry> =
                entries.iter().filter(|e| rebuildable(e)).cloned().collect();
            let mut r = Ext4Reader::open(&out)?;
            let mut got = Vec::new();
            let stats = r.walk_tree(None, &mut got)?;
            let diff = diff_manifests(&expected, &got);
            if diff.is_empty() {
                println!(
                    "  verify: rebuilt image matches the tree ({} entries)",
                    stats.entries
                );
            } else {
                for line in diff.iter().take(50) {
                    println!("  {line}");
                }
                return Err(format!(
                    "verify: rebuilt image differs from the tree in {} entries (see above)",
                    diff.len()
                ));
            }
        }
        report_file(&out)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------
// pack
// ---------------------------------------------------------------------

fn cmd_pack(args: &[String]) -> Result<(), String> {
    let img = path_arg(args, "--img")?;
    let out = path_arg(args, "--out")?;
    let force = has_flag(args, "--force");
    // Every input this command reads: an aliased --out must never
    // truncate one of them (write_sfs/write_iso create the output before
    // reading the source).
    let mut inputs: Vec<&Path> = vec![img.as_path()];
    for flag in ["--iso-template", "--kernel", "--initrd"] {
        if let Some(p) = flag_value(args, flag) {
            inputs.push(Path::new(p));
        }
    }
    ensure_distinct_output(&inputs, &out)?;
    refuse_existing(&out, force)?;
    let is_iso = out
        .extension()
        .map(|e| e.to_string_lossy().eq_ignore_ascii_case("iso"))
        .unwrap_or(false);
    if !is_iso {
        let size = squash::write_sfs(&out, &img)?;
        println!("  wrote {} ({size} bytes)", out.display());
        report_file(&out)?;
        return Ok(());
    }

    // ISO: build the sfs next to the output, embed it plus kernel/initrd.
    let tmp_sfs = staging_path(&out, "sfs");
    let mut temps: Vec<PathBuf> = vec![tmp_sfs.clone()];
    let mut files: Vec<iso::IsoFile> = Vec::new();
    /// Stage `src` next to `out` and add it to the ISO.
    fn add_staged(
        out: &Path,
        temps: &mut Vec<PathBuf>,
        files: &mut Vec<iso::IsoFile>,
        name: &str,
        src: &Path,
    ) -> Result<u64, String> {
        let tmp = staging_path(out, name);
        let n = copy_stream(src, &tmp)?;
        temps.push(tmp.clone());
        files.push(iso::IsoFile {
            name: name.to_string(),
            source: iso::IsoSource::Path(tmp),
        });
        Ok(n)
    }
    let result = (|| -> Result<u64, String> {
        let sfs_size = squash::write_sfs(&tmp_sfs, &img)?;
        println!("  system.sfs: {sfs_size} bytes");
        files.push(iso::IsoFile {
            name: "system.sfs".to_string(),
            source: iso::IsoSource::Path(tmp_sfs.clone()),
        });
        if let Some(template) = flag_value(args, "--iso-template") {
            let template = PathBuf::from(template);
            let mut r = iso::IsoReader::open(&template)?;
            for name in ["kernel", "initrd.img"] {
                match r.lookup(name) {
                    Ok(e) if !e.is_dir => {
                        let tmp = staging_path(&out, name);
                        let mut w = File::create(long_path(&tmp))
                            .map_err(|err| format!("cannot create {}: {err}", tmp.display()))?;
                        r.copy_file(&e, &mut w)?;
                        temps.push(tmp.clone());
                        files.push(iso::IsoFile {
                            name: name.to_string(),
                            source: iso::IsoSource::Path(tmp),
                        });
                        println!("  {name}: {} bytes (from template)", e.size);
                    }
                    Ok(_) => {}
                    Err(_) => println!("  note: template has no {name}"),
                }
            }
        }
        if let Some(k) = flag_value(args, "--kernel") {
            let n = add_staged(&out, &mut temps, &mut files, "kernel", Path::new(k))?;
            println!("  kernel: {n} bytes");
        }
        if let Some(i) = flag_value(args, "--initrd") {
            let n = add_staged(&out, &mut temps, &mut files, "initrd.img", Path::new(i))?;
            println!("  initrd.img: {n} bytes");
        }
        let volume = flag_value(args, "--volume-id").unwrap_or("BLISS-CUSTOM");
        iso::write_iso(&out, volume, &files)
    })();
    for t in temps {
        let _ = fs::remove_file(&t);
    }
    let size = result?;
    println!("  wrote {} ({size} bytes)", out.display());
    report_file(&out)?;
    Ok(())
}

// ---------------------------------------------------------------------
// cat
// ---------------------------------------------------------------------

fn cmd_cat(args: &[String]) -> Result<(), String> {
    let img = path_arg(args, "--img")?;
    let path = flag_value(args, "--path")
        .ok_or_else(|| "missing required --path <guest path>".to_string())?;
    let mut r = Ext4Reader::open(&img)?;
    let ino = r
        .lookup(path)?
        .ok_or_else(|| format!("{path} not found in {}", img.display()))?;
    let inode = r.read_inode(ino)?;
    match flag_value(args, "--out") {
        Some(out) => {
            let out = PathBuf::from(out);
            ensure_distinct_output(&[&img], &out)?;
            refuse_existing(&out, has_flag(args, "--force"))?;
            let mut f = File::create(long_path(&out))
                .map_err(|e| format!("cannot create {}: {e}", out.display()))?;
            let n = r.stream_data(&inode, &mut f)?;
            println!("  wrote {} ({n} bytes)", out.display());
        }
        None => {
            let stdout = std::io::stdout();
            let mut lock = stdout.lock();
            r.stream_data(&inode, &mut lock)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------
// tree-diff
// ---------------------------------------------------------------------

fn cmd_tree_diff(args: &[String]) -> Result<(), String> {
    let a = path_arg(args, "--a")?;
    let b = path_arg(args, "--b")?;
    let ma = load_manifest(&a, None)?.ok_or_else(|| {
        format!(
            "no manifest for {} (expected {})",
            a.display(),
            default_manifest_path(&a).display()
        )
    })?;
    let mb = load_manifest(&b, None)?.ok_or_else(|| {
        format!(
            "no manifest for {} (expected {})",
            b.display(),
            default_manifest_path(&b).display()
        )
    })?;
    let diff = diff_manifests(&ma, &mb);
    if diff.is_empty() {
        println!("tree diff: identical ({} entries)", ma.len());
        Ok(())
    } else {
        for line in diff.iter().take(200) {
            println!("{line}");
        }
        Err(format!("tree diff: {} difference(s)", diff.len()))
    }
}

// ---------------------------------------------------------------------
// dispatch
// ---------------------------------------------------------------------

/// `zero-sail image <subcommand>`: returns the process exit code.
pub(crate) fn run_image(args: &[String]) -> ExitCode {
    if args.iter().any(|a| a == "--help" || a == "-h") || args.is_empty() {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let sub = args[0].as_str();
    let rest = &args[1..];
    let result = match sub {
        "inspect" => cmd_inspect(rest),
        "unpack" => cmd_unpack(rest),
        "apply" => cmd_apply(rest),
        "pack" => cmd_pack(rest),
        "cat" => cmd_cat(rest),
        "tree-diff" => cmd_tree_diff(rest),
        other => Err(format!(
            "unknown image subcommand {other:?} (try `zero-sail image --help`)"
        )),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("image FAILED: {e}");
            ExitCode::FAILURE
        }
    }
}

// ---------------------------------------------------------------------
// Tests: the whole pipeline on small synthetic images (no Bliss ISO, no
// QEMU). The real 4.7 GB round trip is documented in the deliverable.
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hashing::sha256_hex;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "zero-sail-image-test-{}-{}-{}",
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

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn entry(
        path: &str,
        host: &str,
        kind: EntryKind,
        mode: u32,
        uid: u32,
        gid: u32,
        size: u64,
        extra: &str,
    ) -> TreeEntry {
        TreeEntry {
            path: path.into(),
            host: host.into(),
            kind,
            mode,
            uid,
            gid,
            size,
            ino: 0,
            extra: extra.into(),
        }
    }

    /// Persist a manifest next to its tree (what `unpack` writes and
    /// `apply` auto-detects).
    fn write_manifest(tree: &Path, entries: &[TreeEntry]) {
        fs::write(default_manifest_path(tree), manifest_to_string(entries)).unwrap();
    }

    /// Small host tree + manifest: dirs (incl. empty), files, a symlink.
    fn make_tree(root: &Path) -> Vec<TreeEntry> {
        fs::create_dir_all(root.join("bin")).unwrap();
        fs::create_dir_all(root.join("etc")).unwrap();
        fs::create_dir_all(root.join("empty")).unwrap();
        let app = b"#!/bin/sh\necho app\n".to_vec();
        fs::write(root.join("bin/app"), &app).unwrap();
        let prop = b"ro.foo=bar\n".to_vec();
        fs::write(root.join("etc/prop.txt"), &prop).unwrap();
        fs::write(root.join("bin/sh"), b"app").unwrap();
        vec![
            entry("", "", EntryKind::Dir, 0o40755, 0, 0, 0, "-"),
            entry("bin", "bin", EntryKind::Dir, 0o40755, 0, 0, 0, "-"),
            entry(
                "bin/app",
                "bin/app",
                EntryKind::File,
                0o100755,
                0,
                2000,
                app.len() as u64,
                &sha256_hex(&app),
            ),
            entry(
                "bin/sh",
                "bin/sh",
                EntryKind::Symlink,
                0o120777,
                0,
                2000,
                3,
                "app",
            ),
            entry("etc", "etc", EntryKind::Dir, 0o40750, 1000, 1000, 0, "-"),
            entry(
                "etc/prop.txt",
                "etc/prop.txt",
                EntryKind::File,
                0o100644,
                0,
                0,
                prop.len() as u64,
                &sha256_hex(&prop),
            ),
            entry("empty", "empty", EntryKind::Dir, 0o40700, 0, 0, 0, "-"),
        ]
    }

    #[test]
    fn ext4_rebuild_reads_back_identically() {
        let dir = scratch("ext4");
        let tree = dir.join("tree");
        let entries = make_tree(&tree);
        let img = dir.join("system.img");
        build_ext4(&tree, &entries, &img, 8 * 1024 * 1024, false, "test").unwrap();
        assert!(fs::metadata(&img).unwrap().len() >= 8 * 1024 * 1024);

        let mut r = Ext4Reader::open(&img).unwrap();
        assert_eq!(r.info.block_size, 4096);
        let mut got = Vec::new();
        let stats = r.walk_tree(None, &mut got).unwrap();
        assert_eq!(stats.dirs, 3, "bin + etc + empty (the root is not counted)");
        assert_eq!(stats.files, 2);
        assert_eq!(stats.symlinks, 1);
        let diff = diff_manifests(&entries, &got);
        assert!(diff.is_empty(), "{diff:#?}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn in_place_replaces_fitting_files_and_refuses_otherwise() {
        let dir = scratch("inplace");
        let tree = dir.join("tree");
        let entries = make_tree(&tree);
        let img = dir.join("system.img");
        build_ext4(&tree, &entries, &img, 8 * 1024 * 1024, false, "test").unwrap();

        // Change one file (smaller), one file (same size), add one file.
        let app2 = b"#!/bin/sh\necho v2\n".to_vec();
        fs::write(tree.join("bin/app"), &app2).unwrap();
        let prop2 = b"ro.foo=baz\n".to_vec();
        fs::write(tree.join("etc/prop.txt"), &prop2).unwrap();
        fs::write(tree.join("new.txt"), b"new\n").unwrap();
        let mut entries2 = entries.clone();
        for e in &mut entries2 {
            match e.path.as_str() {
                "bin/app" => {
                    e.size = app2.len() as u64;
                    e.extra = sha256_hex(&app2);
                }
                "etc/prop.txt" => {
                    e.size = prop2.len() as u64;
                    e.extra = sha256_hex(&prop2);
                }
                _ => {}
            }
        }
        entries2.push(entry(
            "new.txt",
            "new.txt",
            EntryKind::File,
            0o100644,
            0,
            0,
            4,
            &sha256_hex(b"new\n"),
        ));

        let out = dir.join("patched.img");
        copy_stream(&img, &out).unwrap();
        let mut r = Ext4Reader::open_rw(&out).unwrap();
        let stats = r.apply_in_place(&tree, &entries2, true).unwrap();
        assert_eq!(stats.replaced, 2, "{stats:?}");
        assert_eq!(stats.unsupported, 1, "{stats:?}");
        assert_eq!(r.read_file_path("bin/app").unwrap(), app2);
        assert_eq!(r.read_file_path("etc/prop.txt").unwrap(), prop2);
        assert!(r.lookup("new.txt").unwrap().is_none());
        drop(r);

        // Without --allow-partial the whole apply is refused before writing.
        let out2 = dir.join("refused.img");
        copy_stream(&img, &out2).unwrap();
        let mut r2 = Ext4Reader::open_rw(&out2).unwrap();
        let err = r2.apply_in_place(&tree, &entries2, false).unwrap_err();
        assert!(err.contains("cannot be applied in place"), "{err}");
        // The refused run must not have written anything.
        assert_eq!(
            r2.read_file_path("bin/app").unwrap(),
            b"#!/bin/sh\necho app\n".to_vec()
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn iso_sfs_ext4_pipeline_round_trips() {
        let dir = scratch("pipeline");
        let tree = dir.join("tree");
        let entries = make_tree(&tree);
        let img = dir.join("system.img");
        build_ext4(&tree, &entries, &img, 8 * 1024 * 1024, false, "test").unwrap();

        let sfs = dir.join("system.sfs");
        squash::write_sfs(&sfs, &img).unwrap();
        let iso = dir.join("test.iso");
        iso::write_iso(
            &iso,
            "ZERO-SAIL-TEST",
            &[iso::IsoFile {
                name: "system.sfs".into(),
                source: iso::IsoSource::Path(sfs),
            }],
        )
        .unwrap();

        let out = dir.join("unpack");
        cmd_unpack(&args(&[
            "--iso",
            iso.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--keep-images",
        ]))
        .unwrap();
        assert!(out.join("system.img").exists());
        assert!(out.join("system.sfs").exists());
        let ma = load_manifest(&out.join("system"), None).unwrap().unwrap();
        assert_eq!(diff_manifests(&entries, &ma), Vec::<String>::new());

        // Repack the extracted system.img into a new sfs and unpack again.
        let repacked = dir.join("repacked.sfs");
        squash::write_sfs(&repacked, &out.join("system.img")).unwrap();
        let out2 = dir.join("unpack2");
        cmd_unpack(&args(&[
            "--sfs",
            repacked.to_str().unwrap(),
            "--out",
            out2.to_str().unwrap(),
        ]))
        .unwrap();
        let mb = load_manifest(&out2.join("system"), None).unwrap().unwrap();
        let diff = diff_manifests(&ma, &mb);
        assert!(diff.is_empty(), "{diff:#?}");

        // tree-diff via the CLI helper compares the two manifests.
        cmd_tree_diff(&args(&[
            "--a",
            out.join("system").to_str().unwrap(),
            "--b",
            out2.join("system").to_str().unwrap(),
        ]))
        .unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    // -- regressions from the image-pipeline review ---------------------

    /// Overwrite a u32 field of the ext4 superblock on disk.
    fn patch_superblock(img: &Path, off: usize, mask: u32) {
        let mut bytes = fs::read(img).unwrap();
        let at = 1024 + off;
        let v = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        bytes[at..at + 4].copy_from_slice(&(v | mask).to_le_bytes());
        fs::write(img, &bytes).unwrap();
    }

    #[test]
    fn aliased_outputs_are_refused() {
        let dir = scratch("alias");
        let tree = dir.join("tree");
        let entries = make_tree(&tree);
        write_manifest(&tree, &entries);
        let img = dir.join("system.img");
        build_ext4(&tree, &entries, &img, 8 * 1024 * 1024, false, "t").unwrap();
        let img_s = img.to_str().unwrap().to_string();
        let tree_s = tree.to_str().unwrap().to_string();

        let apply = |out: &str| {
            cmd_apply(&args(&[
                "--tree", &tree_s, "--img", &img_s, "--out", out, "--force",
            ]))
        };
        // Exact alias.
        let err = apply(&img_s).unwrap_err();
        assert!(err.contains("refusing to write"), "{err}");
        // Path-normalization alias (`dir\.\system.img`).
        let dotted = dir.join(".").join("system.img");
        let err = apply(dotted.to_str().unwrap()).unwrap_err();
        assert!(err.contains("refusing to write"), "{err}");
        // pack --out == --img (no guard existed at all before).
        let err = cmd_pack(&args(&["--img", &img_s, "--out", &img_s, "--force"])).unwrap_err();
        assert!(err.contains("refusing to write"), "{err}");
        // cat --out == --img.
        let err = cmd_cat(&args(&[
            "--img", &img_s, "--path", "bin/app", "--out", &img_s, "--force",
        ]))
        .unwrap_err();
        assert!(err.contains("refusing to write"), "{err}");
        // unpack --keep-images where <out>/system.sfs is the input sfs.
        let sfs = dir.join("system.sfs");
        squash::write_sfs(&sfs, &img).unwrap();
        let err = cmd_unpack(&args(&[
            "--sfs",
            sfs.to_str().unwrap(),
            "--out",
            dir.to_str().unwrap(),
            "--keep-images",
            "--force",
        ]))
        .unwrap_err();
        assert!(err.contains("refusing to write"), "{err}");
        // Hardlink alias (file identity, not just path text).
        let link = dir.join("alias.img");
        if fs::hard_link(&img, &link).is_ok() {
            let err = cmd_pack(&args(&[
                "--img",
                &img_s,
                "--out",
                link.to_str().unwrap(),
                "--force",
            ]))
            .unwrap_err();
            assert!(err.contains("refusing to write"), "{err}");
        }
        // The input is untouched.
        assert_eq!(fs::metadata(&img).unwrap().len(), 8 * 1024 * 1024);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unsupported_ext4_features_are_refused() {
        let dir = scratch("feat");
        let tree = dir.join("tree");
        let entries = make_tree(&tree);
        let img = dir.join("base.img");
        build_ext4(&tree, &entries, &img, 8 * 1024 * 1024, false, "t").unwrap();
        // (superblock offset, incompat/ro-compat bit, feature name)
        let cases: [(usize, u32, &str); 5] = [
            (96, 0x8000, "inline_data"),
            (96, 0x10, "meta_bg"),
            (96, 0x10000, "encrypt"),
            (96, 0x400, "ea_inode"),
            (100, 0x200, "bigalloc"),
        ];
        for (off, bit, name) in cases {
            let copy = dir.join(format!("{name}.img"));
            fs::copy(&img, &copy).unwrap();
            patch_superblock(&copy, off, bit);
            let err = match Ext4Reader::open(&copy) {
                Ok(_) => panic!("{name} image was accepted"),
                Err(e) => e,
            };
            assert!(err.contains(name), "{err}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn fast_symlink_boundary_is_consistent() {
        let dir = scratch("symlink");
        let tree = dir.join("tree");
        let entries = make_tree(&tree);
        let img = dir.join("system.img");
        build_ext4(&tree, &entries, &img, 8 * 1024 * 1024, false, "t").unwrap();

        // A 60-byte target cannot be a fast symlink: the rebuild must store
        // it as a data block and the reader must read it back.
        let target60 = "x".repeat(60);
        fs::write(tree.join("bin/sh"), &target60).unwrap();
        let mut entries60 = entries.clone();
        for e in &mut entries60 {
            if e.path == "bin/sh" {
                e.size = 60;
                e.extra = target60.clone();
            }
        }
        let img60 = dir.join("system60.img");
        build_ext4(&tree, &entries60, &img60, 8 * 1024 * 1024, false, "t").unwrap();
        let mut r = Ext4Reader::open(&img60).unwrap();
        let mut got = Vec::new();
        r.walk_tree(None, &mut got).unwrap();
        assert_eq!(
            got.iter().find(|e| e.path == "bin/sh").unwrap().extra,
            target60
        );

        // Growing a *fast* symlink to 60 bytes is classified unsupported
        // (no panic, no write into i_block past its 60-byte field).
        let target_new = "y".repeat(60);
        fs::write(tree.join("bin/sh"), &target_new).unwrap();
        let out = dir.join("patched.img");
        copy_stream(&img, &out).unwrap();
        let mut rw = Ext4Reader::open_rw(&out).unwrap();
        let stats = rw.apply_in_place(&tree, &entries, true).unwrap();
        assert!(stats.unsupported >= 1, "{stats:?}");
        let mut got = Vec::new();
        rw.walk_tree(None, &mut got).unwrap();
        assert_eq!(
            got.iter().find(|e| e.path == "bin/sh").unwrap().extra,
            "app"
        );

        // Refused outright without --allow-partial, still leaving it alone.
        let out2 = dir.join("patched2.img");
        copy_stream(&img, &out2).unwrap();
        let mut rw2 = Ext4Reader::open_rw(&out2).unwrap();
        let err = rw2.apply_in_place(&tree, &entries, false).unwrap_err();
        assert!(err.contains("cannot be applied in place"), "{err}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rebuild_verify_agrees_on_unrepresentable_entries() {
        let dir = scratch("special");
        let tree = dir.join("tree");
        let mut entries = make_tree(&tree);
        entries.push(entry(
            "dev/console",
            "dev/console",
            EntryKind::Char,
            0o20600,
            0,
            0,
            0,
            "5,1",
        ));
        write_manifest(&tree, &entries);
        let img = dir.join("system.img");
        // With --size no existing image is needed for sizing; verification
        // runs and must accept the skipped device node.
        cmd_apply(&args(&[
            "--tree",
            tree.to_str().unwrap(),
            "--img",
            img.to_str().unwrap(),
            "--size",
            "8388608",
        ]))
        .unwrap();
        let out = with_suffix(&img, ".new");
        let mut r = Ext4Reader::open(&out).unwrap();
        assert!(r.lookup("dev/console").unwrap().is_none());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn apply_handles_host_paths_over_max_path() {
        let dir = scratch("longpath");
        let tree = dir.join("tree");
        let mut entries = make_tree(&tree);
        // > MAX_PATH (260) on Windows.
        let mut guest = String::from("very");
        let mut host = tree.join("very");
        entries.push(entry("very", "very", EntryKind::Dir, 0o40755, 0, 0, 0, "-"));
        for i in 0..12 {
            let comp = format!("dir{i:02}_{}", "x".repeat(25));
            guest.push('/');
            guest.push_str(&comp);
            host.push(&comp);
            // Manifests list every directory, like a real unpack.
            entries.push(entry(&guest, &guest, EntryKind::Dir, 0o40755, 0, 0, 0, "-"));
        }
        let deep = format!("{guest}/payload.bin");
        fs::create_dir_all(long_path(&host)).unwrap();
        fs::write(long_path(&host.join("payload.bin")), b"long path payload").unwrap();
        entries.push(entry(
            &deep,
            &deep,
            EntryKind::File,
            0o100644,
            0,
            0,
            17,
            &sha256_hex(b"long path payload"),
        ));
        write_manifest(&tree, &entries);

        let img = dir.join("system.img");
        build_ext4(&tree, &entries, &img, 8 * 1024 * 1024, false, "t").unwrap();
        let mut r = Ext4Reader::open(&img).unwrap();
        assert_eq!(r.read_file_path(&deep).unwrap(), b"long path payload");

        // In-place also opens the deep host file (same size, new content).
        fs::write(long_path(&host.join("payload.bin")), b"LONG PATH PAYLOAD").unwrap();
        let out = dir.join("patched.img");
        copy_stream(&img, &out).unwrap();
        let mut rw = Ext4Reader::open_rw(&out).unwrap();
        let stats = rw.apply_in_place(&tree, &entries, true).unwrap();
        assert_eq!(stats.replaced, 1, "{stats:?}");
        assert_eq!(rw.read_file_path(&deep).unwrap(), b"LONG PATH PAYLOAD");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn in_place_symlink_size_uses_lstat() {
        let dir = scratch("lstat");
        let tree = dir.join("tree");
        let entries = make_tree(&tree);
        let img = dir.join("system.img");
        build_ext4(&tree, &entries, &img, 8 * 1024 * 1024, false, "t").unwrap();
        // A real symlink to a 200-byte file: following it would report 200
        // bytes and classify the (fast) symlink as unsupported; lstat
        // reports the 7-byte link text and the inline target is patched.
        fs::remove_file(tree.join("bin/sh")).unwrap();
        fs::write(tree.join("bin/target"), vec![b'z'; 200]).unwrap();
        std::os::unix::fs::symlink("target", tree.join("bin/sh")).unwrap();
        let out = dir.join("patched.img");
        copy_stream(&img, &out).unwrap();
        let mut rw = Ext4Reader::open_rw(&out).unwrap();
        let stats = rw.apply_in_place(&tree, &entries, false).unwrap();
        assert_eq!(stats.replaced, 1, "{stats:?}");
        let mut got = Vec::new();
        rw.walk_tree(None, &mut got).unwrap();
        assert_eq!(
            got.iter().find(|e| e.path == "bin/sh").unwrap().extra,
            "target"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn size_argument_is_validated() {
        let ok = |v: &[&str]| parse_size_arg(&args(v));
        assert_eq!(ok(&[]).unwrap(), None);
        assert_eq!(ok(&["--size", "4718592000"]).unwrap(), Some(4718592000));
        assert!(ok(&["--size", "lots"])
            .unwrap_err()
            .contains("not a byte count"));
        assert!(ok(&["--size", "0"])
            .unwrap_err()
            .contains("greater than zero"));
        assert!(ok(&["--size", "4097"])
            .unwrap_err()
            .contains("multiple of 4096"));
        assert!(ok(&["--size", "4096"])
            .unwrap_err()
            .contains("multiple of 32768"));
        // 2^44 bytes = 2^32 blocks: one past the 32-bit block limit.
        let too_big = format!("{}", 1u64 << 44);
        assert!(ok(&["--size", &too_big])
            .unwrap_err()
            .contains("32-bit ext4 block limit"));
        // An explicit bad value must fail, never fall back to the image size.
        let dir = scratch("size");
        let tree = dir.join("tree");
        let entries = make_tree(&tree);
        write_manifest(&tree, &entries);
        let err = cmd_apply(&args(&[
            "--tree",
            tree.to_str().unwrap(),
            "--img",
            dir.join("nope.img").to_str().unwrap(),
            "--size",
            "nope",
        ]))
        .unwrap_err();
        assert!(err.contains("not a byte count"), "{err}");
        fs::remove_dir_all(&dir).unwrap();
    }
}
