# Image tools (`zero-sail image`)

`zero-sail image` is a pure-Rust pipeline for unpacking, modifying, and
repacking the Bliss guest image. It is Tier 1 of the "own Bliss OS" plan
(a plan stage, not a Rank), and it avoids a full AOSP build.

The Bliss stack is three nested containers:

```text
bliss-v15.9.2.iso  (ISO9660)
└── /system.sfs    (SquashFS 4.0, zstd, 128 KiB blocks)
    └── /system.img (ext4, 4 KiB blocks)
        └── the Android /system tree
```

> [!WARNING]
> Project work is paused as of 2026-12-13. This page documents the code as
> built, not planned or in-progress work.

Everything here is implemented in `src/image.rs` and
`src/image/{iso,squash,ext4,manifest}.rs`. Key properties:

- Images are streamed, so no full image is ever held in memory.
- Input files are opened read-only; every command writes to a new path.
- Output paths are checked against the inputs first (canonical path *and*
  file identity). A `--force` overwrite can never truncate the source
  through a case, relative-path, symlink, or hardlink alias.

## Commands

```text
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

zero-sail image tree-diff --a <tree dir> --b <tree dir>
```

### inspect

`inspect` prints:

- The ISO directory layout: volume id, entries with extents and sizes.
- The `system.sfs` summary: SquashFS version, compression, block size,
  inode count, bytes used, layout offsets, and contained files.
- The `system.img` ext4 superblock summary: block/inode counts, features,
  label, and UUID.

`--depth 0` walks the ISO tree fully. With `--sfs` or `--img`, those files
are inspected directly, without an ISO.

### unpack

`unpack` streams `/system.sfs` out of the ISO (or reads an sfs directly),
decompresses `system.img` out of the SquashFS, and extracts the ext4 tree
into `<out>/system/`.

It also writes `<out>/system.manifest.tsv`, the source of truth for the
tree. Each row records:

- Guest path, host path, and entry kind.
- Mode, uid, gid, size, and inode.
- A content digest: sha256 for files, the target for symlinks.

`--keep-images` also keeps `<out>/system.sfs` and `<out>/system.img`.
Without it, the two images are extracted to a temporary directory and
removed after the tree is written.

**Host-tree encoding.** Android names that Windows cannot store (`:`, `?`,
`*`, quotes, trailing dots/spaces, reserved device names, ...) are
`%XX`-encoded in the host tree. Case-colliding siblings get `~N` suffixes.
The manifest maps every encoded name back to its real guest path, so a
round trip is lossless even on NTFS. Symlinks are written as real links on
Unix and as small target-holding files on Windows.

### apply

`apply` has two modes, with different guarantees:

- **rebuild** (default): builds a fresh ext4 image from the tree with
  `fstool`'s ext4 writer.
  - Fully supported: added, removed, and renamed entries; modes, owners,
    symlinks, and hardlinks. Hardlinks are restored when two entries still
    share the original inode number and content digest.
  - Not preserved: xattrs (including SELinux labels), file timestamps,
    inode numbers, the original ext4 feature set and UUID, and device
    nodes (recorded in the manifest, skipped with a note).
  - Output defaults to `<img>.new`. `--size` pins the exact image size;
    the writer fails cleanly if the tree does not fit. Otherwise, the size
    is the larger of the input image and fstool's conservative plan.
  - Every rebuild is verified by re-reading it and diffing the manifest.
    `--no-verify` skips that, at the cost of the guarantee.
- **in place** (`--in-place`): copies the image to `<img>.custom` (or
  `--out`) and overwrites only *existing* regular files and symlinks whose
  new content fits the blocks already allocated to them (same or smaller
  size, no holes in the written range). It also applies mode and owner
  updates from the manifest.
  - Everything else is preserved byte for byte: SELinux xattrs, timestamps
    of untouched files, inode numbers, and extent layout.
  - It cannot add, remove, rename, or grow entries; those are reported.
  - `--allow-partial` applies what it can instead of aborting when some
    entries are unsupported.

Both modes refuse to write over the input image path.

### pack

`pack` takes an ext4 `system.img` and writes one of two outputs:

- `--out foo.sfs`: a SquashFS 4.0 image (zstd, 128 KiB blocks,
  deterministic timestamps) containing `/system.img`.
- `--out foo.iso`: the same sfs plus a plain ISO9660 image. The kernel and
  initrd come from `--kernel`/`--initrd`, or are copied from
  `--iso-template` (usually the original Bliss ISO).

> [!IMPORTANT]
> The generated ISO is a data ISO: no El Torito, Rock Ridge, or Joliet.
> Boot it with `-kernel`/`-initrd`, as zero-sail already does; the ISO only
> carries `system.sfs`.

### tree-diff

`tree-diff` compares two unpacked trees through their manifests: kind,
mode, owner, size, content digest, and host mapping. It exits with failure
when anything differs, so it doubles as a round-trip gate:

```powershell
zero-sail image tree-diff --a work1\system --b work2\system
```

## Round-trip check

```powershell
zero-sail image unpack --iso images\bliss-v15.9.2.iso --out work1 --keep-images
zero-sail image pack --img work1\system.img --out work1\repacked.sfs
zero-sail image unpack --sfs work1\repacked.sfs --out work2
zero-sail image tree-diff --a work1\system --b work2\system
```

Check the generated ISO the same way:
`image unpack --iso work\repacked.iso --out work3`.

## Limits / known gaps

- xattrs (SELinux labels, capabilities) are not extracted or restored.
  Only `--in-place` keeps them, by not touching the inode's xattr area.
  A rebuilt image may need permissive SELinux or a first-boot relabel.
- Extended attributes (xattrs), timestamps, and inode numbers are not
  preserved by a rebuild.
- Device nodes, FIFOs, and sockets are recorded in the manifest but not
  recreated by the rebuild writer.
- The in-place writer never allocates blocks. Growing a file or adding one
  requires the rebuild path. It warns on journaled images, since writes
  bypass the journal; unmount cleanly first. On `metadata_csum` images it
  restamps the inode checksums it changes.
- Images using `inline_data`, `meta_bg`, `bigalloc`, `encrypt`,
  `ea_inode`, or `compression` are refused with a clear error instead of
  being misread.
- The ISO writer emits single-extent files (the 4 GiB ISO9660 limit).
  Multi-extent files in existing ISOs are read in full, but range reads
  refuse them.
- The generated ISO is not bootable by itself (see `pack`).

## Where the pieces came from

- The ext4 reader is a Rust port of the Python `ext4walk.py` from the
  LDPlayer teardown (`target/ldplayer-teardown/scratch/`), extended with
  full extent-tree and legacy indirect-block support.
- SquashFS I/O uses [backhand](https://crates.io/crates/backhand).
- ext4 rebuilding uses [fstool](https://crates.io/crates/fstool)'s ext
  backend.
- The ISO9660 reader and writer are hand-written here. The prep ISO reader
  in `src/prep.rs` uses the same minimal primary-descriptor approach.
