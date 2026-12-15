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

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use ext4::{Ext4Info, Ext4Reader};
use manifest::{
    checked_tree_join, default_manifest_path, diff_manifests, encode_component, load_manifest,
    long_path, manifest_to_string, EntryKind, TreeEntry,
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
                          [--add-file <host>=<guest>]...
  zero-sail image pack --img <path> --out <path.sfs|path.iso> [--iso-template <iso>]
                          [--kernel <path>] [--initrd <path>] [--volume-id ID] [--force]
  zero-sail image cat --img <path> --path <guest path> [--out <file>]
  zero-sail image tree-diff --a <tree dir> --b <tree dir>
  zero-sail image vinci-assemble --stock-iso <path> --out <dir>
                          [--guest-tools <path>] [--label VINCI_OS] [--force]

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
          --add-file <host>=<guest> (repeatable, rebuild path only; refused
          with --in-place) copies a host file into the unpacked tree at
          <guest> (mode 0100755, uid/gid 0) and generates its manifest
          entry from the host file (size + sha256 computed here, never
          taken from a hand-edited manifest). <guest> is a path inside
          system/: `bin/tool`, `system/bin/tool` and `/system/bin/tool`
          all mean the manifest path `bin/tool`; absolute paths outside
          /system/, `..` escapes and collisions/duplicates are refused.
          The file and the updated manifest are written into the tree, so
          the rebuild verify and a later tree-diff both see the addition.
          Missing parent directories are created (mode 040755, uid/gid 0).
pack    : rebuild system.sfs (zstd, 128 KiB blocks) from an ext4 image; for
          a .iso output also write a plain ISO9660 with system.sfs plus the
          kernel/initrd from --iso-template (or --kernel/--initrd).
cat     : stream one file out of an ext4 image (stdout, or --out <file>).
tree-diff: compare two unpacked trees via their manifests; exit failure on
          any difference.
vinci-assemble: VinciOS v0 (Proto Border) build orchestration. Asserts
          the stock Bliss 15.9.2 ISO size+sha256 pin from prep BEFORE
          patching, takes a prebuilt `--guest-tools <path>` or cross-builds
          it (x86_64-unknown-linux-musl), then shells out to this binary's
          image subcommands: unpack --keep-images -> apply --add-file
          system/bin/zero-sail-guest-tools (verify on, never --no-verify)
          -> pack .sfs + .iso --volume-id <label> (default VINCI_OS;
          fallback BLISSOS_15) -> unpack the packed ISO -> tree-diff
          (hard fail if dirty) -> provenance .txt sidecar next to
          zero-sail-vinci-v0.iso in the out dir. No guest branding, no
          build.prop changes, no added translator blobs.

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
    if !n.is_multiple_of(4096) {
        return Err(format!(
            "--size {n} is not a multiple of 4096 (ext4 block size)"
        ));
    }
    let blocks = n / 4096;
    if !blocks.is_multiple_of(8) {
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
    // Unique per-invocation staging dir: never reuse a fixed suffix that
    // could hold a user's pre-existing files or another unpack's state.
    // `create_dir` (not `create_dir_all`) fails closed if the path already
    // exists so cleanup below can only ever remove a dir we created here.
    let tmp = staging_path(&out, "unpack");
    fs::create_dir(&tmp).map_err(|e| format!("cannot create {}: {e}", tmp.display()))?;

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
    }
    // Remove only the unique staging dir this call created; any unrelated
    // files (including a pre-existing `<out>/.zero-sail-tmp`) are untouched.
    let _ = fs::remove_dir_all(&tmp);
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

    let meta_for = |e: &TreeEntry| FileMeta {
        mode: (e.mode & 0o7777) as u16,
        uid: e.uid,
        gid: e.gid,
        mtime: 0,
        atime: 0,
        ctime: 0,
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
                let host =
                    checked_tree_join(tree, &e.host).map_err(|err| format!("{}: {err}", e.path))?;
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

/// Parse repeatable `--add-file <host>=<guest>` occurrences.
fn parse_add_file_args(args: &[String]) -> Result<Vec<(PathBuf, String)>, String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--add-file" {
            let spec = args
                .get(i + 1)
                .ok_or_else(|| "--add-file needs a <host>=<guest> value".to_string())?;
            let (host, guest) = spec
                .split_once('=')
                .ok_or_else(|| format!("--add-file {spec:?} must be <host>=<guest>"))?;
            if host.is_empty() || guest.is_empty() {
                return Err(format!("--add-file {spec:?} must be <host>=<guest>"));
            }
            out.push((PathBuf::from(host), guest.to_string()));
            i += 2;
        } else {
            i += 1;
        }
    }
    Ok(out)
}

/// Normalize an `--add-file` guest path to a manifest (tree-relative)
/// path. Accepted forms all name a file inside the `system/` partition
/// (the unpacked tree root *is* `/system`): `bin/tool`,
/// `system/bin/tool` and `/system/bin/tool` all normalize to
/// `bin/tool`. Absolute paths outside `/system/`, a bare `system`
/// (no file below it), empty/`/`.`/`..` components and control
/// characters / backslashes are refused.
fn normalize_add_guest_path(raw: &str) -> Result<String, String> {
    if raw.is_empty() || raw.contains('\\') || raw.chars().any(|c| (c as u32) < 0x20) {
        return Err(format!(
            "--add-file guest path {raw:?} is invalid (empty, backslash or control character); \
             it must name a file inside system/"
        ));
    }
    let rel: &str = if let Some(rest) = raw.strip_prefix("/system/") {
        rest
    } else if raw.strip_suffix('/').unwrap_or(raw) == "/system" {
        return Err(format!(
            "--add-file guest path {raw:?} names system/ itself, not a file inside system/"
        ));
    } else if raw.starts_with('/') {
        return Err(format!(
            "--add-file guest path {raw:?} is outside system/ (absolute paths must start with /system/)"
        ));
    } else if let Some(rest) = raw.strip_prefix("system/") {
        rest
    } else if raw == "system" {
        return Err(format!(
            "--add-file guest path {raw:?} names system/ itself, not a file inside system/"
        ));
    } else {
        raw
    };
    if rel.is_empty() || rel.ends_with('/') {
        return Err(format!(
            "--add-file guest path {raw:?} does not name a file inside system/"
        ));
    }
    for comp in rel.split('/') {
        if comp.is_empty() || comp == "." || comp == ".." {
            return Err(format!(
                "--add-file guest path {raw:?} escapes system/ or is invalid (bad component {comp:?})"
            ));
        }
    }
    Ok(rel.to_string())
}

/// Host-tree relative path (`/`-joined encoded components) for a
/// manifest guest path, matching `unpack`'s Windows-safe encoding.
fn host_rel_for_guest(guest: &str) -> String {
    guest
        .split('/')
        .map(encode_component)
        .collect::<Vec<_>>()
        .join("/")
}

fn host_path_for_guest(tree: &Path, guest: &str) -> PathBuf {
    let mut p = tree.to_path_buf();
    for comp in guest.split('/') {
        p.push(encode_component(comp));
    }
    p
}

/// Stage `--add-file` additions: validate every addition first
/// (guest-path normalization, duplicates/collisions against the
/// existing manifest and against each other, host file present),
/// then copy the host files into the tree, append the generated
/// manifest entries (mode 0100755, uid/gid 0, size and sha256
/// computed from the host file -- never trusted from a hand-edited
/// manifest) plus any missing parent directory entries, and rewrite
/// the manifest sidecar. Because both the tree and its manifest are
/// updated on disk, the in-`apply` rebuild verify and a later
/// `tree-diff` against a repacked tree both see the added files.
fn stage_add_files(
    tree: &Path,
    manifest_path: &Path,
    entries: &mut Vec<TreeEntry>,
    adds: &[(PathBuf, String)],
) -> Result<(), String> {
    let mut known: HashMap<String, EntryKind> =
        entries.iter().map(|e| (e.path.clone(), e.kind)).collect();
    let mut known_lower: HashSet<String> = entries.iter().map(|e| e.path.to_lowercase()).collect();
    let mut planned_dirs: Vec<TreeEntry> = Vec::new();
    let mut planned_files: Vec<(TreeEntry, PathBuf)> = Vec::new();

    for (host_src, guest_raw) in adds {
        let guest = normalize_add_guest_path(guest_raw)?;
        let meta = fs::metadata(long_path(host_src))
            .map_err(|e| format!("--add-file host {}: cannot stat: {e}", host_src.display()))?;
        if !meta.is_file() {
            return Err(format!(
                "--add-file host {} is not a regular file",
                host_src.display()
            ));
        }
        if known.contains_key(&guest) {
            return Err(format!(
                "--add-file guest path {guest:?} already exists in the tree/manifest (duplicate/collision refused)"
            ));
        }
        if known_lower.contains(&guest.to_lowercase()) {
            return Err(format!(
                "--add-file guest path {guest:?} collides case-insensitively with an existing entry (duplicate/collision refused)"
            ));
        }
        let dest = host_path_for_guest(tree, &guest);
        if fs::symlink_metadata(long_path(&dest)).is_ok() {
            return Err(format!(
                "--add-file guest path {guest:?} already exists in the tree at {} (duplicate/collision refused)",
                dest.display()
            ));
        }
        // Parent chain: existing dirs are fine, a non-dir parent is a
        // collision, missing parents are planned as fresh root-owned dirs.
        let comps: Vec<&str> = guest.split('/').collect();
        let mut prefix = String::new();
        for comp in &comps[..comps.len() - 1] {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(comp);
            match known.get(&prefix) {
                Some(EntryKind::Dir) => {}
                Some(other) => {
                    return Err(format!(
                        "--add-file guest path {guest:?} collides: parent {prefix:?} is a {}",
                        other.as_str()
                    ));
                }
                None => {
                    if known_lower.contains(&prefix.to_lowercase()) {
                        return Err(format!(
                            "--add-file guest path {guest:?} collides case-insensitively at parent {prefix:?} (duplicate/collision refused)"
                        ));
                    }
                    known.insert(prefix.clone(), EntryKind::Dir);
                    known_lower.insert(prefix.to_lowercase());
                    planned_dirs.push(TreeEntry {
                        path: prefix.clone(),
                        host: host_rel_for_guest(&prefix),
                        kind: EntryKind::Dir,
                        mode: 0o40755,
                        uid: 0,
                        gid: 0,
                        size: 0,
                        ino: 0,
                        extra: "-".to_string(),
                    });
                }
            }
        }
        let sha = crate::prep::sha256_file(&long_path(host_src))
            .map_err(|e| format!("--add-file host {}: cannot hash: {e}", host_src.display()))?;
        known.insert(guest.clone(), EntryKind::File);
        known_lower.insert(guest.to_lowercase());
        planned_files.push((
            TreeEntry {
                path: guest.clone(),
                host: host_rel_for_guest(&guest),
                kind: EntryKind::File,
                mode: 0o100755,
                uid: 0,
                gid: 0,
                size: meta.len(),
                ino: 0,
                extra: sha,
            },
            host_src.clone(),
        ));
    }

    for dir in &planned_dirs {
        let dest = host_path_for_guest(tree, &dir.path);
        fs::create_dir_all(long_path(&dest))
            .map_err(|e| format!("cannot create {}: {e}", dest.display()))?;
    }
    for (entry, host_src) in &planned_files {
        let dest = host_path_for_guest(tree, &entry.path);
        let n = copy_stream(host_src, &dest)?;
        if n != entry.size {
            return Err(format!(
                "--add-file host {} changed while copying ({n} != {} bytes)",
                host_src.display(),
                entry.size
            ));
        }
        println!(
            "  add-file: {} -> system/{} (mode 0100755, uid/gid 0, {} bytes, sha256:{})",
            host_src.display(),
            entry.path,
            entry.size,
            entry.extra
        );
    }
    entries.extend(planned_dirs);
    entries.extend(planned_files.into_iter().map(|(e, _)| e));
    fs::write(long_path(manifest_path), manifest_to_string(entries))
        .map_err(|e| format!("cannot write {}: {e}", manifest_path.display()))?;
    Ok(())
}

fn cmd_apply(args: &[String]) -> Result<(), String> {
    let tree = path_arg(args, "--tree")?;
    let img = path_arg(args, "--img")?;
    let force = has_flag(args, "--force");
    let manifest_arg = flag_value(args, "--manifest").map(PathBuf::from);
    let add_files = parse_add_file_args(args)?;
    if !add_files.is_empty() && has_flag(args, "--in-place") {
        return Err(
            "--add-file cannot be used with --in-place: in-place patching cannot add files \
             (it only overwrites existing entries that fit); use the rebuild path"
                .to_string(),
        );
    }
    let loaded = load_manifest(&tree, manifest_arg.as_deref())?;
    let mut entries = loaded.ok_or_else(|| {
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
        if !add_files.is_empty() {
            // Stage after the output-alias/exists guards above have
            // passed, so a refused output never mutates the tree.
            let manifest_path = manifest_arg
                .clone()
                .unwrap_or_else(|| default_manifest_path(&tree));
            stage_add_files(&tree, &manifest_path, &mut entries, &add_files)?;
        }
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
// vinci-assemble: VinciOS v0 build orchestration (P3)
// ---------------------------------------------------------------------

/// Default VinciOS v0 ISO volume label (fallback if a mount regression
/// appears: the proven `BLISSOS_15`).
const VINCI_DEFAULT_LABEL: &str = "VINCI_OS";
/// Artifact stem for every VinciOS v0 output (`<stem>.img/.sfs/.iso`).
const VINCI_ARTIFACT_STEM: &str = "zero-sail-vinci-v0";
/// Guest argument baked by `--add-file` (normalized to the manifest
/// path `bin/zero-sail-guest-tools`, mode 0100755, uid/gid 0).
const VINCI_GUEST_ARG: &str = "system/bin/zero-sail-guest-tools";
const VINCI_MANIFEST_PATH: &str = "bin/zero-sail-guest-tools";

fn validate_volume_label(label: &str) -> Result<(), String> {
    if label.is_empty()
        || label.chars().count() > 16
        || !label
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(format!(
            "--label {label:?} must match [A-Za-z0-9_-]{{1,16}} (Android-valid volume name)"
        ));
    }
    Ok(())
}

/// Assert a stock ISO matches its pinned size+sha256 (the Bliss 15 pin
/// from `crate::prep::bliss_variant`). Returns the actual sha256.
/// Called before any patching so a label-patched or wrong ISO can
/// never silently become provenance.
fn assert_stock_pin(path: &Path, expected_size: u64, expected_sha: &str) -> Result<String, String> {
    let actual_size = fs::metadata(long_path(path))
        .map_err(|e| format!("cannot stat stock ISO {}: {e}", path.display()))?
        .len();
    if actual_size != expected_size {
        return Err(format!(
            "stock ISO {} size mismatch: got {actual_size} bytes, pinned {expected_size} \
             (src/prep.rs Bliss 15) - refusing to patch",
            path.display()
        ));
    }
    let actual_sha = crate::prep::sha256_file(&long_path(path))
        .map_err(|e| format!("cannot hash stock ISO {}: {e}", path.display()))?;
    if !actual_sha.eq_ignore_ascii_case(expected_sha) {
        return Err(format!(
            "stock ISO {} sha256 mismatch: got {actual_sha}, pinned {expected_sha} \
             (src/prep.rs Bliss 15) - refusing to patch",
            path.display()
        ));
    }
    Ok(actual_sha)
}

/// Cargo arguments for cross-building the guest-tools musl binary.
fn guest_tools_cargo_args(manifest_path: &Path) -> Vec<String> {
    vec![
        "build".to_string(),
        "--release".to_string(),
        "--target".to_string(),
        "x86_64-unknown-linux-musl".to_string(),
        "--manifest-path".to_string(),
        manifest_path.to_string_lossy().into_owned(),
    ]
}

/// Run one `zero-sail image <args>` step (this same executable);
/// a non-zero exit is a hard failure of the whole assembly.
fn run_image_step(exe: &Path, step_args: &[String], what: &str) -> Result<(), String> {
    let status = Command::new(exe)
        .arg("image")
        .args(step_args)
        .status()
        .map_err(|e| format!("cannot run {} for {what}: {e}", exe.display()))?;
    if !status.success() {
        return Err(format!(
            "step failed ({what}): zero-sail image {} exited {status}",
            step_args.join(" ")
        ));
    }
    Ok(())
}

fn artifact_size_sha(path: &Path) -> Result<(u64, String), String> {
    let len = fs::metadata(long_path(path))
        .map_err(|e| format!("cannot stat {}: {e}", path.display()))?
        .len();
    let sha = crate::prep::sha256_file(&long_path(path))
        .map_err(|e| format!("cannot hash {}: {e}", path.display()))?;
    Ok((len, sha))
}

struct VinciProvenance {
    stock_iso: PathBuf,
    stock_size: u64,
    stock_sha: String,
    label: String,
    guest_tools: PathBuf,
    guest_tools_size: u64,
    guest_tools_sha: String,
    img: (PathBuf, u64, String),
    sfs: (PathBuf, u64, String),
    iso: (PathBuf, u64, String),
    steps: Vec<String>,
}

fn provenance_text(p: &VinciProvenance) -> String {
    let mut s = String::new();
    s.push_str("VinciOS v0 build provenance\n");
    s.push_str(&format!("artifact: {VINCI_ARTIFACT_STEM}.iso\n"));
    s.push_str(&format!("volume-id (label): {}\n", p.label));
    s.push_str("label fallback (if mount regression): BLISSOS_15\n");
    s.push_str(&format!("stock iso: {}\n", p.stock_iso.display()));
    s.push_str(&format!("stock iso size: {}\n", p.stock_size));
    s.push_str(&format!("stock iso sha256: {}\n", p.stock_sha));
    s.push_str(&format!("guest-tools: {}\n", p.guest_tools.display()));
    s.push_str(&format!("guest-tools size: {}\n", p.guest_tools_size));
    s.push_str(&format!("guest-tools sha256: {}\n", p.guest_tools_sha));
    s.push_str(&format!(
        "guest-tools guest path: {VINCI_GUEST_ARG} (manifest path {VINCI_MANIFEST_PATH}, mode 0100755, uid/gid 0)\n"
    ));
    for (name, a) in [("img", &p.img), ("sfs", &p.sfs), ("iso", &p.iso)] {
        s.push_str(&format!(
            "{name}: {} ({} bytes, sha256:{})\n",
            a.0.display(),
            a.1,
            a.2
        ));
    }
    s.push_str("steps (exact flags used):\n");
    for step in &p.steps {
        s.push_str(&format!("  {step}\n"));
    }
    s.push_str(
        "apply verify: on (never --no-verify); tree-diff clean is required before this file is written\n",
    );
    s
}

fn cmd_vinci_assemble(args: &[String]) -> Result<(), String> {
    let stock_iso = path_arg(args, "--stock-iso")?;
    let out_dir = path_arg(args, "--out")?;
    let force = has_flag(args, "--force");
    let force_suffix = if force { " --force" } else { "" };
    let label = flag_value(args, "--label").unwrap_or(VINCI_DEFAULT_LABEL);
    validate_volume_label(label)?;
    let spec = crate::prep::bliss_variant("15")
        .ok_or_else(|| "Bliss 15 pin missing from src/prep.rs".to_string())?;
    let pin_sha = spec
        .sha256
        .ok_or_else(|| "Bliss 15 sha256 pin missing from src/prep.rs".to_string())?;

    let work = out_dir.join("work");
    let tree = work.join("system");
    let verify = out_dir.join("verify");
    let verify_tree = verify.join("system");
    let img_out = out_dir.join(format!("{VINCI_ARTIFACT_STEM}.img"));
    let sfs_out = out_dir.join(format!("{VINCI_ARTIFACT_STEM}.sfs"));
    let iso_out = out_dir.join(format!("{VINCI_ARTIFACT_STEM}.iso"));
    let prov_out = out_dir.join(format!("{VINCI_ARTIFACT_STEM}.provenance.txt"));
    // Fail cheaply before hashing a multi-GB ISO or building anything.
    refuse_existing(&tree, force)?;
    refuse_existing(&verify_tree, force)?;
    refuse_existing(&img_out, force)?;
    refuse_existing(&sfs_out, force)?;
    refuse_existing(&iso_out, force)?;
    refuse_existing(&prov_out, force)?;

    // P3 gate: the stock pin (size+sha256 from src/prep.rs) is asserted
    // BEFORE any patching step runs.
    let stock_sha = assert_stock_pin(&stock_iso, spec.size, pin_sha)?;
    println!(
        "  stock ISO pin OK: {} bytes, sha256:{stock_sha}",
        spec.size
    );

    let mut steps: Vec<String> = vec![format!(
        "assert stock pin: size={} sha256={pin_sha} ({})",
        spec.size,
        stock_iso.display()
    )];

    // Resolve the guest-tools binary: prebuilt, or cross-built musl.
    let guest_tools: PathBuf = if let Some(p) = flag_value(args, "--guest-tools") {
        PathBuf::from(p)
    } else {
        let manifest = PathBuf::from("tools/guest-tools/Cargo.toml");
        if !manifest.exists() {
            return Err(
                "--guest-tools was not given and tools/guest-tools/Cargo.toml \
                        was not found (run from the repo root or pass --guest-tools <path>)"
                    .to_string(),
            );
        }
        let cargo_args = guest_tools_cargo_args(&manifest);
        steps.push(format!("cargo {}", cargo_args.join(" ")));
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let status = Command::new(&cargo)
            .args(&cargo_args)
            .status()
            .map_err(|e| format!("cannot run cargo for guest-tools cross-build: {e}"))?;
        if !status.success() {
            return Err(format!(
                "guest-tools cross-build failed: cargo {} exited {status}",
                cargo_args.join(" ")
            ));
        }
        let target_dir = std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("tools/guest-tools/target"));
        target_dir.join("x86_64-unknown-linux-musl/release/zero-sail-guest-tools")
    };
    if !fs::metadata(long_path(&guest_tools))
        .map(|m| m.is_file())
        .unwrap_or(false)
    {
        return Err(format!(
            "guest-tools binary {} not found (pass --guest-tools <path> to a prebuilt binary)",
            guest_tools.display()
        ));
    }
    if guest_tools.to_string_lossy().contains('=') {
        return Err(format!(
            "guest-tools path {} contains '=' which --add-file <host>=<guest> cannot parse; \
             move or rename the binary",
            guest_tools.display()
        ));
    }
    let (guest_tools_size, guest_tools_sha) = artifact_size_sha(&guest_tools)?;

    let exe = std::env::current_exe()
        .map_err(|e| format!("cannot locate the running zero-sail executable: {e}"))?;
    fs::create_dir_all(&out_dir)
        .map_err(|e| format!("cannot create {}: {e}", out_dir.display()))?;

    // unpack (keep images) -> apply --add-file (verify on) -> pack -> verify.
    let mut step: Vec<String> = vec![
        "unpack".into(),
        "--iso".into(),
        stock_iso.to_string_lossy().into_owned(),
        "--out".into(),
        work.to_string_lossy().into_owned(),
        "--keep-images".into(),
    ];
    if force {
        step.push("--force".into());
    }
    steps.push(format!(
        "image unpack --iso {} --out {} --keep-images{force_suffix}",
        stock_iso.display(),
        work.display()
    ));
    run_image_step(&exe, &step, "unpack stock ISO")?;

    let kept_img = work.join("system.img");
    let add_arg = format!("{}={VINCI_GUEST_ARG}", guest_tools.display());
    let mut step: Vec<String> = vec![
        "apply".into(),
        "--tree".into(),
        tree.to_string_lossy().into_owned(),
        "--img".into(),
        kept_img.to_string_lossy().into_owned(),
        "--out".into(),
        img_out.to_string_lossy().into_owned(),
        "--add-file".into(),
        add_arg.clone(),
    ];
    if force {
        step.push("--force".into());
    }
    steps.push(format!(
        "image apply --tree {} --img {} --out {} --add-file {add_arg} \
         (verify on; --no-verify not passed){force_suffix}",
        tree.display(),
        kept_img.display(),
        img_out.display()
    ));
    run_image_step(&exe, &step, "apply --add-file (rebuild, verify on)")?;

    let mut step: Vec<String> = vec![
        "pack".into(),
        "--img".into(),
        img_out.to_string_lossy().into_owned(),
        "--out".into(),
        sfs_out.to_string_lossy().into_owned(),
    ];
    if force {
        step.push("--force".into());
    }
    steps.push(format!(
        "image pack --img {} --out {}{force_suffix}",
        img_out.display(),
        sfs_out.display()
    ));
    run_image_step(&exe, &step, "pack .sfs")?;

    let mut step: Vec<String> = vec![
        "pack".into(),
        "--img".into(),
        img_out.to_string_lossy().into_owned(),
        "--out".into(),
        iso_out.to_string_lossy().into_owned(),
        "--iso-template".into(),
        stock_iso.to_string_lossy().into_owned(),
        "--volume-id".into(),
        label.to_string(),
    ];
    if force {
        step.push("--force".into());
    }
    steps.push(format!(
        "image pack --img {} --out {} --iso-template {} --volume-id {label}{force_suffix}",
        img_out.display(),
        iso_out.display(),
        stock_iso.display()
    ));
    run_image_step(&exe, &step, "pack .iso")?;

    let mut step: Vec<String> = vec![
        "unpack".into(),
        "--iso".into(),
        iso_out.to_string_lossy().into_owned(),
        "--out".into(),
        verify.to_string_lossy().into_owned(),
    ];
    if force {
        step.push("--force".into());
    }
    steps.push(format!(
        "image unpack --iso {} --out {}{force_suffix}",
        iso_out.display(),
        verify.display()
    ));
    run_image_step(&exe, &step, "unpack packed ISO")?;

    steps.push(format!(
        "image tree-diff --a {} --b {} (hard fail if dirty)",
        tree.display(),
        verify_tree.display()
    ));
    run_image_step(
        &exe,
        &[
            "tree-diff".into(),
            "--a".into(),
            tree.to_string_lossy().into_owned(),
            "--b".into(),
            verify_tree.to_string_lossy().into_owned(),
        ],
        "tree-diff packed vs staged tree",
    )?;

    let (img_size, img_sha) = artifact_size_sha(&img_out)?;
    let (sfs_size, sfs_sha) = artifact_size_sha(&sfs_out)?;
    let (iso_size, iso_sha) = artifact_size_sha(&iso_out)?;
    let prov = VinciProvenance {
        stock_iso: stock_iso.clone(),
        stock_size: spec.size,
        stock_sha,
        label: label.to_string(),
        guest_tools,
        guest_tools_size,
        guest_tools_sha,
        img: (img_out, img_size, img_sha),
        sfs: (sfs_out, sfs_size, sfs_sha),
        iso: (iso_out.clone(), iso_size, iso_sha),
        steps,
    };
    let text = provenance_text(&prov);
    fs::write(long_path(&prov_out), &text)
        .map_err(|e| format!("cannot write {}: {e}", prov_out.display()))?;
    let iso_size = prov.iso.1;
    println!("  wrote {} ({} bytes)", prov_out.display(), text.len());
    println!("  wrote {} ({} bytes)", iso_out.display(), iso_size);
    Ok(())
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
        "vinci-assemble" => cmd_vinci_assemble(rest),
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

    #[allow(clippy::too_many_arguments)]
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

    #[test]
    fn unpack_preserves_preexisting_zero_sail_tmp() {
        let dir = scratch("unpack-staging");
        let tree = dir.join("tree");
        let entries = make_tree(&tree);
        let img = dir.join("system.img");
        build_ext4(&tree, &entries, &img, 8 * 1024 * 1024, false, "test").unwrap();
        let sfs = dir.join("system.sfs");
        squash::write_sfs(&sfs, &img).unwrap();

        let out = dir.join("unpack");
        fs::create_dir_all(&out).unwrap();
        // A fixed staging dir with user data must survive an unrelated unpack.
        let old_tmp = out.join(".zero-sail-tmp");
        fs::create_dir_all(&old_tmp).unwrap();
        let keep_file = old_tmp.join("keep-me.txt");
        fs::write(&keep_file, b"do not delete").unwrap();

        cmd_unpack(&args(&[
            "--sfs",
            sfs.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ]))
        .unwrap();

        assert_eq!(fs::read(&keep_file).unwrap(), b"do not delete");
        // The unpack's own unique staging tree is cleaned up after use.
        let leaked: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains("unpack.tmp"))
            .collect();
        assert!(leaked.is_empty(), "staging dir leaked: {leaked:?}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn staging_path_is_unique_per_invocation_and_not_fixed() {
        let out = PathBuf::from("dir/out.img");
        let a = staging_path(&out, "unpack");
        let b = staging_path(&out, "unpack");
        let name = a.file_name().unwrap().to_string_lossy().into_owned();
        assert_ne!(a, b, "each call must get its own staging path");
        assert!(name.contains("unpack"), "name: {name}");
        assert!(
            name.contains(&std::process::id().to_string()),
            "name: {name}"
        );
        assert_ne!(name, ".zero-sail-tmp", "name: {name}");
        assert_eq!(a.parent().unwrap(), Path::new("dir"));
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

    // -- --add-file (VinciOS v0 P2) --------------------------------------

    #[test]
    fn add_file_happy_path_stages_verifies_and_persists_manifest() {
        let dir = scratch("addfile");
        let tree = dir.join("tree");
        let entries = make_tree(&tree);
        write_manifest(&tree, &entries);
        let tool = b"guest-tools-binary\n".to_vec();
        let tool_src = dir.join("zero-sail-guest-tools");
        fs::write(&tool_src, &tool).unwrap();
        let helper = b"helper\n".to_vec();
        let helper_src = dir.join("helper.bin");
        fs::write(&helper_src, &helper).unwrap();
        let img = dir.join("system.img");
        // Verify stays ON (no --no-verify): apply must pass its own
        // rebuild check with the generated entries included.
        cmd_apply(&args(&[
            "--tree",
            tree.to_str().unwrap(),
            "--img",
            img.to_str().unwrap(),
            "--size",
            "8388608",
            "--add-file",
            &format!("{}=system/bin/zero-sail-guest-tools", tool_src.display()),
            "--add-file",
            &format!("{}=bin/sub/helper", helper_src.display()),
        ]))
        .unwrap();

        // Copied into the unpacked tree at the guest path.
        assert_eq!(
            fs::read(tree.join("bin/zero-sail-guest-tools")).unwrap(),
            tool
        );
        assert_eq!(fs::read(tree.join("bin/sub/helper")).unwrap(), helper);
        // Manifest entry generated by the pipeline: mode 0100755,
        // uid/gid 0, sha256 computed from the host file.
        let loaded = load_manifest(&tree, None).unwrap().unwrap();
        let e = loaded
            .iter()
            .find(|e| e.path == "bin/zero-sail-guest-tools")
            .expect("manifest entry for the added file");
        assert_eq!(e.kind, EntryKind::File);
        assert_eq!(e.mode, 0o100755);
        assert_eq!((e.uid, e.gid), (0, 0));
        assert_eq!(e.size, tool.len() as u64);
        assert_eq!(e.extra, sha256_hex(&tool));
        // Missing parent dir was generated root-owned 040755.
        let d = loaded
            .iter()
            .find(|e| e.path == "bin/sub")
            .expect("generated parent dir entry");
        assert_eq!(d.kind, EntryKind::Dir);
        assert_eq!(d.mode, 0o40755);
        assert_eq!((d.uid, d.gid), (0, 0));

        // The rebuilt image carries the files, and a manifest diff
        // (what tree-diff compares after a repack) is clean.
        let out = with_suffix(&img, ".new");
        let mut r = Ext4Reader::open(&out).unwrap();
        assert_eq!(r.read_file_path("bin/zero-sail-guest-tools").unwrap(), tool);
        assert_eq!(r.read_file_path("bin/sub/helper").unwrap(), helper);
        let mut got = Vec::new();
        r.walk_tree(None, &mut got).unwrap();
        let diff = diff_manifests(&loaded, &got);
        assert!(diff.is_empty(), "{diff:#?}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn add_file_duplicate_and_collision_are_refused() {
        let dir = scratch("adddup");
        let tree = dir.join("tree");
        let entries = make_tree(&tree);
        write_manifest(&tree, &entries);
        let manifest_before = fs::read(default_manifest_path(&tree)).unwrap();
        let src = dir.join("tool.bin");
        fs::write(&src, b"tool\n").unwrap();
        let src2 = dir.join("tool2.bin");
        fs::write(&src2, b"tool2\n").unwrap();
        let img = dir.join("system.img");
        let apply = |spec: &str| {
            cmd_apply(&args(&[
                "--tree",
                tree.to_str().unwrap(),
                "--img",
                img.to_str().unwrap(),
                "--size",
                "8388608",
                "--add-file",
                spec,
            ]))
        };
        // Collides with the existing bin/app manifest entry.
        let err = apply(&format!("{}=system/bin/app", src.display())).unwrap_err();
        assert!(err.contains("already exists"), "{err}");
        assert_eq!(
            fs::read(tree.join("bin/app")).unwrap(),
            b"#!/bin/sh\necho app\n"
        );
        // Case-insensitive collision with an existing entry.
        let err = apply(&format!("{}=BIN/APP", src.display())).unwrap_err();
        assert!(err.contains("collision"), "{err}");
        // Duplicate guest path among the additions themselves.
        let err = cmd_apply(&args(&[
            "--tree",
            tree.to_str().unwrap(),
            "--img",
            img.to_str().unwrap(),
            "--size",
            "8388608",
            "--add-file",
            &format!("{}=bin/new-tool", src.display()),
            "--add-file",
            &format!("{}=bin/new-tool", src2.display()),
        ]))
        .unwrap_err();
        assert!(err.contains("duplicate"), "{err}");
        // Refusals happen before any staging: nothing copied, manifest
        // on disk untouched.
        assert!(!tree.join("bin/new-tool").exists());
        assert_eq!(
            fs::read(default_manifest_path(&tree)).unwrap(),
            manifest_before
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn add_file_guest_path_escape_is_refused() {
        for ok in ["bin/x", "system/bin/x", "/system/bin/x"] {
            assert_eq!(normalize_add_guest_path(ok).unwrap(), "bin/x", "{ok}");
        }
        for bad in [
            "../evil",
            "bin/../../evil",
            "system/../evil",
            "/data/local/tmp/evil",
            "/etc/passwd",
            "system",
            "/system",
            "bin/",
            "",
        ] {
            let err = normalize_add_guest_path(bad).unwrap_err();
            assert!(err.contains("system/"), "{bad:?} -> {err}");
        }
        // Integration: cmd_apply refuses the escape before building.
        let dir = scratch("addescape");
        let tree = dir.join("tree");
        let entries = make_tree(&tree);
        write_manifest(&tree, &entries);
        let src = dir.join("evil.bin");
        fs::write(&src, b"evil\n").unwrap();
        let err = cmd_apply(&args(&[
            "--tree",
            tree.to_str().unwrap(),
            "--img",
            dir.join("system.img").to_str().unwrap(),
            "--size",
            "8388608",
            "--add-file",
            &format!("{}=../evil", src.display()),
        ]))
        .unwrap_err();
        assert!(err.contains("system/"), "{err}");
        assert!(!dir.join("evil").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn add_file_with_in_place_is_refused() {
        let dir = scratch("addinplace");
        let tree = dir.join("tree");
        let entries = make_tree(&tree);
        write_manifest(&tree, &entries);
        let img = dir.join("system.img");
        build_ext4(&tree, &entries, &img, 8 * 1024 * 1024, false, "t").unwrap();
        let src = dir.join("tool.bin");
        fs::write(&src, b"tool\n").unwrap();
        let err = cmd_apply(&args(&[
            "--tree",
            tree.to_str().unwrap(),
            "--img",
            img.to_str().unwrap(),
            "--in-place",
            "--add-file",
            &format!("{}=system/bin/new-tool", src.display()),
        ]))
        .unwrap_err();
        assert!(err.contains("--add-file"), "{err}");
        assert!(err.contains("--in-place"), "{err}");
        assert!(!with_suffix(&img, ".custom").exists());
        assert!(!tree.join("bin/new-tool").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn vinci_assemble_pin_label_and_provenance_helpers() {
        let dir = scratch("vincihelpers");
        let content = b"stock iso bytes\n";
        let iso = dir.join("bliss-v15.9.2.iso");
        fs::write(&iso, content).unwrap();
        let sha = sha256_hex(content);
        assert_eq!(
            assert_stock_pin(&iso, content.len() as u64, &sha).unwrap(),
            sha
        );
        let err = assert_stock_pin(&iso, content.len() as u64 + 1, &sha).unwrap_err();
        assert!(err.contains("size mismatch"), "{err}");
        let err = assert_stock_pin(&iso, content.len() as u64, &"0".repeat(64)).unwrap_err();
        assert!(err.contains("sha256 mismatch"), "{err}");

        assert!(validate_volume_label("VINCI_OS").is_ok());
        assert!(validate_volume_label("BLISSOS_15").is_ok());
        assert!(validate_volume_label("").is_err());
        assert!(validate_volume_label("bad label!").is_err());
        assert!(validate_volume_label("0123456789abcdefg").is_err()); // 17 chars

        let joined = guest_tools_cargo_args(Path::new("tools/guest-tools/Cargo.toml")).join(" ");
        assert!(
            joined.contains("--target x86_64-unknown-linux-musl"),
            "{joined}"
        );
        assert!(joined.contains("--release"), "{joined}");
        assert!(joined.contains("tools/guest-tools/Cargo.toml"), "{joined}");

        let prov = VinciProvenance {
            stock_iso: iso.clone(),
            stock_size: content.len() as u64,
            stock_sha: sha.clone(),
            label: "VINCI_OS".to_string(),
            guest_tools: PathBuf::from("guest-tools"),
            guest_tools_size: 3,
            guest_tools_sha: "a".repeat(64),
            img: (PathBuf::from("zero-sail-vinci-v0.img"), 10, "b".repeat(64)),
            sfs: (PathBuf::from("zero-sail-vinci-v0.sfs"), 20, "c".repeat(64)),
            iso: (PathBuf::from("zero-sail-vinci-v0.iso"), 30, "d".repeat(64)),
            steps: vec![
                "image apply --add-file guest-tools=system/bin/zero-sail-guest-tools \
                 (verify on; --no-verify not passed)"
                    .to_string(),
                "image pack --img zero-sail-vinci-v0.img --out zero-sail-vinci-v0.iso \
                 --iso-template bliss-v15.9.2.iso --volume-id VINCI_OS"
                    .to_string(),
            ],
        };
        let text = provenance_text(&prov);
        for needle in [
            "zero-sail-vinci-v0.iso",
            "volume-id (label): VINCI_OS",
            &sha,
            &"a".repeat(64),
            &"d".repeat(64),
            "bin/zero-sail-guest-tools",
            "--volume-id VINCI_OS",
            "--no-verify not passed",
        ] {
            assert!(
                text.contains(needle),
                "provenance missing {needle:?}:\n{text}"
            );
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
