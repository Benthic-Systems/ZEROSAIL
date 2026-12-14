# Usage

Every command is a subcommand of the one binary:
`zero-sail <subcommand>` from an installed build, or
`cargo run -- <subcommand>` from a checkout. `zero-sail help` prints the
built-in text; this page is the longer cookbook with working examples.

Prerequisites and first-run steps are in the
[user guide](user-guide.md); guest profiles, kernel paths and ARM bridges
are in [guests.md](guests.md).

## Build and test

```bash
cargo build          # debug build (target/debug/zero-sail)
cargo build --release
cargo test           # unit tests: accel selection, QEMU args, parsing, launcher state machine
```

## Hardware and QEMU checks

```bash
cargo run -- probe            # human-readable hardware report
cargo run -- probe --json     # machine-readable report
cargo run -- check-qemu       # find QEMU and print its version
cargo run -- plan             # dry run: print the QEMU command line
cargo run -- smoke            # spawn QEMU with no guest, check QMP, quit cleanly
cargo run -- smoke --window   # same, with an SDL window
```

> [!TIP]
> `plan` is a dry run. It never spawns QEMU and never refuses for RAM.
> `smoke`, `boot-linux`, `boot-android` and `fgo-test` run the host-RAM
> guard before spawning (warn-only by default). `--ram-guard-gb N` makes
> it strict.

## Host-side analysis tools

All are Rust subcommands in the same binary:

```bash
cargo run -- measure-fps --seconds 30 --interval 0.25
#   QMP screendump burst -> SHA-256 frame hashes -> sampled FPS summary
cargo run -- watch-boot --addr 127.0.0.1:5555 --interval 5 --timeout 900
#   poll adb until sys.boot_completed=1; prints elapsed seconds
cargo run -- parse-anim a1
#   SurfaceFlinger --latency rings (target/sf-loop/<prefix>-*.txt) -> FPS stats
cargo run -- attribute-pcdump images/fgo-test/fgo-pc.txt --hist libhoudini.so
#   attribute pcdump RIP samples to DSOs; optional hot-region histograms + CSV
cargo run -- fps-overlay --interval 0.5
#   live sampled frame-change estimate for a running guest (console only)
cargo run -- memsample --secs 1800 --interval 10 --out target/memsample-battle.jsonl
#   read-only RAM sampler beside a run: host QEMU WS/private/peak + guest
#   meminfo/vmstat/zram, one JSONL line per tick (see diagnostics.md)
```

`measure-fps` and `fps-overlay` attach to a running guest's QMP
(default `127.0.0.1:4444`) and never shut it down. `watch-boot` timings
start when you start it, so launch it just before QEMU.

## Guest preparation

All prep is Rust (`src/prep.rs`) and writes only under `images/`
(gitignored). No Python is needed.

```bash
cargo run -- prep linux-smoke          # tiny Linux guest; also the DATA= disk formatter
cargo run -- prep --guest android-x86  # Android-x86 9.0-r2 ISO + kernel/initrd + Houdini 9 sfs
cargo run -- prep --guest bliss        # BlissOS 15.9.2
cargo run -- prep --guest bliss16      # BlissOS 16.9.7 (also: --version 16)
cargo run -- prep strace-guest         # in-guest strace/eu-stack tools
```

Re-running reuses an existing ISO unless `--force` is given (or its size
does not match). Bliss ISOs are SHA-256 pinned.

## Boot a guest

```bash
cargo run -- boot-linux                       # tiny Linux; PASS = serial marker
cargo run -- boot-android                     # default: Android-x86 9.0-r2
cargo run -- boot-android --guest bliss       # BlissOS 15
cargo run -- boot-android --guest bliss16 --accel tcg --cpu max \
    --memory 8192 --smp 4 --timeout 900       # Bliss 16 known-working form (slow)
```

PASS for Android is exactly `adb shell getprop sys.boot_completed` = `1`
(Rank S). A boot screendump is written to `images/android-boot.png` by
default.

## Run FGO

You must supply your own APK splits under `images/fgo/<abi>/`.

```bash
cargo run -- fgo-test
# default: images/fgo/armeabi_v7a, rounds 8
cargo run -- fgo-test --guest bliss --rounds 6 --window
# Bliss 15 with the SDL window; --window auto-spawns the input bridge
cargo run -- fgo-test --guest bliss16 --apk-dir images/fgo/arm64_v8a \
    --accel tcg --cpu max --rounds 30
# Bliss 16 arm64 on the tested host: TCG only, slow, allow many rounds
```

Useful `fgo-test` switches:

| Flag | Effect |
|---|---|
| `--apk-dir DIR` | Split directory (default `images/fgo/armeabi_v7a`) |
| `--rounds N` | Late-observation rounds (default 8) |
| `--screendump-dir DIR` | Where frames and captures land (default `images/fgo-test`) |
| `--window` | Show the SDL window instead of running headless |
| `--no-drive-taps` | Hands-off mode: skip the supervisor's post-launch taps and serial diagnostics |
| `--hold-open` | Park after classification instead of shutting down; stop with `<screendump-dir>/STOP` or `quit` on stdin |
| `--setprop KEY=VALUE` | Apply a late-bound Android prop just before launch (repeatable) |
| `--launch-unity-extra "ARGS"` | Launch via `am start -e unity "ARGS"` instead of `monkey` (ignored with `--skip-install`) |

## Snapshots and resume

Snapshots are internal qcow2 `savevm` state (RAM + device + disk) on the
profile's data disk. Restore needs the same accel/cpu/smp/memory/machine
tuple as the capture. See [snapshots.md](snapshots.md).

```bash
# Capture after boot (Bliss 16/TCG example; encode the tuple in the tag)
cargo run -- boot-android --guest bliss16 --accel tcg --cpu max \
    --memory 8192 --smp 4 --timeout 900 \
    --snapshot-after-boot bliss16-tcg-max-smp4-8192

# Restore instead of cold-booting
cargo run -- boot-android --guest bliss16 --accel tcg --cpu max \
    --memory 8192 --smp 4 --timeout 300 \
    --loadvm bliss16-tcg-max-smp4-8192

# Checkpoint at the end of a run (e.g. post-download)
cargo run -- fgo-test --guest bliss16 --accel tcg --cpu max --memory 8192 --smp 4 --rounds 30 \
    --snapshot-before-shutdown bliss16-download-tcg-max-smp4-8192

# Resume a restored mid-download session without reinstalling/relaunching
cargo run -- fgo-test --guest bliss16 --accel tcg --cpu max --memory 8192 --smp 4 --rounds 30 \
    --loadvm bliss16-download-tcg-max-smp4-8192 --skip-install
```

`--skip-install` resumes the app already running in the snapshot.
`--no-reinstall` skips only `install-multiple` on a disk you assert already
has the splits (`pm path` and the package version are still verified).

## Storage: discard and compaction

The writable data disk is attached with
`discard=unmap,detect-zeroes=unmap` (the CD-ROM stays readonly).
Attaching the args is not reclaim: on the tested Bliss IDE/sda image
the guest advertised discard but no tested guest path released host
clusters: sm fstrim left the qcow2 size unchanged (no fstrim binary
is installed; toybox blkdiscard on the mounted partition returns
EBUSY, and whole-disk blkdiscard -f exited 0 with no size change).
Reclaim space offline with disk compact below.

Inspect and reclaim an offline image with the `disk` subcommand:

```bash
cargo run -- disk info images/bliss-data.qcow2
# virtual size, host disk size and internal snapshots (qemu-img info)

cargo run -- disk snapshots images/bliss-data.qcow2
# internal snapshot tags (qemu-img snapshot -l)

cargo run -- disk compact images/bliss-data.qcow2 --dry-run
# safety checks + sizes only; no writes

cargo run -- disk compact images/bliss-data.qcow2
# qemu-img convert -O qcow2 into a temp file beside the image, then an
# atomic replace; prints before/after sizes
```

`compact` refuses while any `qemu-system` process is running, refuses
paths outside `images/` unless `--force`, and refuses images with internal
snapshots unless `--force`: `qemu-img convert` keeps only the active
layer and therefore **drops** every internal snapshot. On error only the
temp file it created is removed; the original image is never touched.
`qemu-img` is taken from `$ZERO_SAIL_QEMU_IMG`, else from the QEMU
binary's directory, else from `PATH`.

## Guest-image pipeline

`zero-sail image` unpacks/modifies/repacks the Bliss ISO ->
`system.sfs` -> `system.img` stack in pure Rust (see
[image-tools.md](image-tools.md) for the full command/flag list):

```bash
cargo run -- image inspect --iso images/bliss-v15.9.2.iso
cargo run -- image unpack --iso images/bliss-v15.9.2.iso --out work1
cargo run -- image tree-diff --a work1/system --b work2/system
```

## First-run wizard, checkpoints, launcher

```bash
cargo run -- setup --guest bliss --yes
# check QEMU/adb/HypervisorPlatform, guest files (offers in-process prep),
# FGO splits; prints the exact fgo-test command next

cargo run -- checkpoint save --profile bliss --name post-download
cargo run -- checkpoint list
cargo run -- checkpoint list --verify
# --verify re-hashes each checkpoint disk; the default only shows the
# recorded sha256 state (--no-verify forces hashing off)
cargo run -- checkpoint restore --profile bliss --name post-download
cargo run -- checkpoint delete --name post-download
# disk-file checkpoints under images/checkpoints/ (<name>.qcow2 +
# .sha256 + .txt). Not internal snapshots: savevm is WHPX-blocked.
# Shut the guest down first; restore/delete confirm interactively
# (--yes when stdin is not a terminal).

cargo run -- play
# interactive TUI: pick a profile, start/stop the VM, launch FGO, edit
# per-profile settings, manage checkpoints, tail the serial log
# (see launcher.md)

cargo run -- gui
# graphical launcher (egui): same profiles/settings/start-stop path as
# play, plus a live serial-log tail and a background update check.
# Shares images/launcher-settings.json with play (--config overrides).

cargo run -- update --check
# print current/latest release + assets; exit 0 = up to date,
# exit 1 = update available. Without --check: download, verify the
# SHA-256 against SHA256SUMS.txt, and swap zero-sail.exe in place
# (Windows; relaunch after). Pre-releases included unless
# --skip-prerelease (see packaging.md §6).
```

`setup` is non-interactive with `--guest`/`--apk-dir`/`--yes` (or a
non-terminal stdin). `play` needs an interactive terminal; `gui`
opens a window and shares `play`'s settings file.

## Input bridge and probe

Windowed runs spawn the mouse→touch bridge automatically. Attach one by
hand to an already-running VM:

```bash
cargo run -- bridge --title-pattern qemu --adb-serial 127.0.0.1:5555
cargo run -- input-probe --list-windows
cargo run -- input-probe --title-pattern qemu --actions 'click 0.5,0.5'
```

The bridge swallows clicks in the QEMU window, maps the cursor to guest
pixels via `wm size`, and injects real touch gestures over adb. The probe
does the same click/drag/key synthesis for testing and reports pixel
diffs. Both are Windows-only at the OS-hook level.

## Shared flags

These are the common flags across subcommands; each subcommand accepts
the subset that makes sense. `zero-sail help` is authoritative for the
exact per-command list.

| Flag | Meaning |
|---|---|
| `--guest NAME` | `android-x86` (default), `bliss`, `bliss16` |
| `--accel A` | QEMU accelerator; default is the `probe` recommendation (`whpx`/`kvm`/`hvf`/`tcg`) |
| `--cpu C`, `--machine M`, `--memory MB`, `--smp N` | QEMU CPU model, machine, guest RAM, vCPU count |
| `--window` | SDL window instead of headless |
| `--no-grab` | Deprecated no-op; windowed runs always use QEMU's click-to-grab shape |
| `--audio-device D`, `--audio-backend B` | Sound device model / `-audiodev` backend (`none` disables) |
| `--vga-device D`, `--virgl` | Explicit VGA device / the verified VirGL combat shape |
| `--bridge`, `--no-bridge` | Force or suppress the input bridge (auto: on for `--window`) |
| `--usb-tablet` | Experimental tablet touch path (windowed only) |
| `--ram-guard-gb N` | Strict host-RAM guard: refuse below guest RAM + N GiB |
| `--qmp-port`, `--vnc-port`, `--serial-port`, `--adb-port`, `--net-device` | Ports and NIC |
| `--kernel`, `--initrd`, `--cdrom`, `--disk`, `--append`, `--serial-log` | Guest paths and kernel cmdline overrides |
| `--screendump P` | Boot screendump path (`boot-android` only; default `images/android-boot.png`) |
| `--timeout SECS` | Boot/run timeout (default 180 s on the Android paths, 60 s for `boot-linux`) |
| `--loadvm TAG`, `--snapshot-after-boot TAG`, `--snapshot-before-shutdown TAG` | Snapshot restore/capture |
