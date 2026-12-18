# Changelog

> [!NOTE]
> Part 1 FGO investigation paused 2026-12-13. The latest tag is `v0.1.0-pre.4`.

All notable changes to Zero Sail are recorded here, in
[Keep a Changelog](https://keepachangelog.com/) style, grouped by
theme under a single Unreleased section, plus version sections
for tagged pre-releases. Pre-releases `v0.1.0-pre.1` through
`v0.1.0-pre.4` are tagged and shipped automatically on tags
(`v0.1.0-pre.4` is dated 2026-12-13; see its version section
below); there is no tagged stable release yet, so only the stable
release process itself is still TBD - Phase 5 first-run UX (setup
wizard, checkpoint commands, the interactive `play` launcher) is
implemented; stable release packaging (icon, installer) is planned
but undecided; see [README Packaging](docs/packaging.md).

## [Unreleased]

### Added

- **Supervisor / QEMU boot path**
  - Hardware probe (`src/probe.rs`, Phase 0): OS/arch, virtualization
    detection, memory/disks, recommended QEMU accelerator (`whpx` /
    `kvm` / `hvf` / `tcg`). Disk-kind enrichment is native on Windows:
    drive letter -> `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` -> per-disk
    seek-penalty (`IOCTL_STORAGE_QUERY_PROPERTY`;
    `IncursSeekPenalty` distinguishes HDD from SSD), replacing the old
    PowerShell/CIM (`Win32_DiskDrive`/`Get-PhysicalDisk`) lookup. Pure
    parsers are unit-tested; every failure (open/ioctl/parse/disagree/
    timeout) leaves sysinfo's disk kind untouched.
  - QEMU supervisor (`src/supervisor.rs`, Phase 1): locate
    `qemu-system-x86_64`, build launch args, dry-run `plan`, and
    `smoke` (QMP check, clean quit).
  - Tiny Linux boot (`boot-linux`; guest prep via `zero-sail prep linux-smoke`):
    PASS is the sentinel marker in the serial log (Phase 2a).
  - Android boot (`boot-android`; guest prep via `zero-sail prep --guest android-x86`):
    Android-x86 9.0-r2 reaches `sys.boot_completed=1` over adb.
    Rank S (Phase 2b). Recorded findings kept as design constraints:
    `-cpu` stays `qemu64` (`host`/`max` trip a WHPX XSAVE bug), and
    the serial-console socket + static 10.0.2.15 + adbd-on-TCP-5555
    workaround for the guest NIC/policy routing.

- **Guest profiles**
  - Android-x86 9.0-r2, Bliss 15.9.2 (Android 12, Houdini in-system)
    and Bliss 16.9.7 (Android 13, `ndk_translation`) as built-in
    `--guest` profiles with per-guest kernel/initrd/ISO/data-disk
    paths (see [docs/guests.md](docs/guests.md)).
  - Host-side prep is Rust (`zero-sail prep`, `src/prep.rs`):
    downloads/caches each guest ISO, sha256-verifies the Bliss pins,
    and extracts kernel/initrd with an in-process ISO9660 reader
    (no tar, no Python); `zero-sail setup` runs it in-process. The
    legacy Python prep scripts were removed once the Rust path was
    verified live.
  - Houdini 9 sideload for Android-x86 9 (the ISO ships a 0-byte
    `/system/lib/libhoudini.so` placeholder): the harness fetches
    `houdini9_y.sfs` and pushes it into the guest before launching
    ARM apps.

- **Persistent DATA disk**
  - One-shot Alpine formatter guest creates MBR + ext4 on the
    per-guest qcow2 data disk on first use (`DATA=/dev/sda1`); later
    boots reuse the disk untouched, so apps, settings and completed
    downloads persist (Phase 2c). Formatting detection is
    conservative (ext superblock magic; never wipe on a guess).
  - Data-disk drives now pass `discard=unmap,detect-zeroes=unmap`
    (writable disk only; the CD-ROM stays readonly), so guest
    TRIM/discard and zero writes release host clusters instead of
    growing the qcow2 forever.
  - `zero-sail disk info|snapshots|compact <img>`: qemu-img
    inspection (virtual/disk size, internal snapshot tags) and
    offline compaction (`qemu-img convert -O qcow2` to a temp file
    beside the image, then an atomic replace; before/after sizes).
    `compact` refuses while any qemu-system process runs, outside
    `images/` without `--force`, and with internal snapshots without
    `--force` (convert drops them); `--dry-run` only checks and
    reports. On error only its own temp file is removed.

- **Display**
  - SDL `--window` display plus headless QMP screendumps and adb
    `input` taps (Phase 3). Interactive VNC display is not implemented;
    a loopback VNC/RFB listener supplies screendumps under headless GL
    (disable with `--vnc-port 0`).
  - Headless GL devices (`--vga-device` with a GL device, e.g.
    `virtio-vga-gl`) use `-display egl-headless,gl=on` automatically
    instead of `-display none`, which would fail to realize; windowed
    GL keeps `-display sdl,gl=on`.
  - VNC/RFB screendump fallback when `egl-headless` has no QMP
    surface: `src/vnc_client.rs` is an RFB 3.8 screendump client and
    the supervisor starts a loopback `-vnc 127.0.0.1:<port>` listener
    (default QMP port + 1; `--vnc-port N` forces a port, `0` disables).
  - Window input (2026-12-12): the classic `-display sdl`
    click-to-grab shape with QEMU's default relative PS/2 mouse:
    the first click inside the window grabs the pointer, Ctrl+Alt+G
    releases, and Android classifies the mouse as a mouse, so
    clicks are taps (live-verified on Bliss 15: guest `BTN_MOUSE`
    - UI reaction). The original PowerShell probe synthesized
    clicks/drags/keys at the SDL window with before/after
    pixel-diff verification.
  - Experimental `--usb-tablet` flag (windowed only, default off;
    2026-12-12): attaches `-device qemu-xhci -device usb-tablet` so
    guest clicks arrive as real TouchEvents. Bliss maps the tablet
    to `touch.deviceType = touchScreen` via its shipped `.idc`, and
    FGO's battle UI ignores mouse-source input (live-proven
    2026-12-12: a delivered BTN_MOUSE click on a dialog button did
    nothing while an adb touch tap at the same coordinates worked).
    Exists to test the classic `-display sdl` + tablet combination;
    caveats recorded in README Phase 3 / user-guide (the
    seamless-cursor-era tablet diagnostics dropped button events.
    The upstream `grab-on-tablet` fix is not in QEMU 11.1.0. Live
    Bliss 15 testing with the tablet shape booted slowly
    (~11 min vs ~5) and crashed in the drive phase). Unit-tested
    (`args_usb_tablet_flag_adds_xhci_and_tablet_windowed_only`).
  - Seamless mouse input (the original PowerShell bridge, 2026-12-12,
    user-verified): the working input path for FGO's touch-only UI
    (Unity reads `Input.touches`, ignores mouse-source `BTN_MOUSE`).
    A `WH_MOUSE_LL` hook swallows in-window button events (QEMU
    never grabs, cursor never warps), passes motion through, maps
    client→guest px via `wm size`, and injects `adb input tap`; a
    synthetic Alt keypress + `SetForegroundWindow` re-creates
    click-to-focus (in-window clicks only, skipped when already
    focused). No Ctrl+Alt+G, no title-bar clicking. Verdict +
    usage: [user-guide](docs/user-guide.md), troubleshooting.
  - Rust input stack (2026-12-12): the PowerShell bridge and probe were
    ported to Rust as `zero-sail bridge`
    (`src/bridge.rs`) and `zero-sail input-probe`
    (`src/input_probe.rs`) per the "everything in Rust" directive.
    The bridge keeps the fixed semantics (WH_MOUSE_LL swallow,
    override-aware `wm size` mapping, tap / drag / hold ≥ 400 ms /
    wheel-fling scroll, click-to-focus, patient adb startup,
    heartbeat + hook watchdog, window-relative coordinates); the
    supervisor now spawns `zero-sail bridge` for `--window` runs.
    The probe keeps full-frame RGB pixel diffing plus
    click/drag/key synthesis. The `.ps1` originals were removed once
    the Rust paths were verified.
    The 13 wheel-math checks are mirrored as Rust unit tests, plus
    tap/hold/drag/scroll threshold cases.
  - Remaining host-side scripts in Rust (2026-12-12): `zero-sail
    fps-overlay` (`src/fps_overlay.rs`) folds in the non-GUI core of
    the original Python overlay - short-lived QMP session per screendump
    (PNG, PPM fallback), SHA-256 frame digests, sliding-window
    changed/distinct/sample rates, dump timings, saturation warning and
    transient-failure backoff. The Tk overlay window, `--integrate`
    click-through panel and `--title-only` title-bar mode are dropped
    (dev-only presentation; the estimate is the useful part).
    `zero-sail prep linux-smoke|strace-guest` (`src/prep.rs`) ports
    the original prep scripts (APKINDEX/APK fetch + cache, multi-member
    gzip/tar extraction, kernel/config/sd_mod.ko, formatter extras,
    deterministic cpio.gz initramfs) and strace/eu-stack collection
    with in-package symlink resolution.
    Adds `flate2` + `sha2`; downloads shell out to `curl`. The Python
    originals were removed once the Rust paths were verified.
  - `parse-anim`: SurfaceFlinger `--latency` ring →
    attack-animation frame intervals + FPS; the metric behind the
    combat-animation finding (attack-animation period-avg 8.83 FPS on
    r5 vs 7.34 FPS same-session baseline r6; tail-medians 13.10 /
    11.46).

- **Host-side analysis tools in Rust (`src/host_tools/`, 2026-12-12)**
  - The user directive "everything needs to be in Rust": the four
    host-side Python analysis tools are now subcommands of the one
    binary, with the same flags and output formats:
    `zero-sail measure-fps`, `zero-sail watch-boot`,
    `zero-sail parse-anim` and `zero-sail attribute-pcdump`.
    The Python originals were removed once verified.
  - Parity checked against the originals on recorded captures:
    `parse-anim` output is byte-identical for the `sf-loop/a1` and
    `a1b` prefixes; `attribute-pcdump` text and CSV are identical on
    `synthetic-pcdump.txt` across default, `--hist`, `--comm`,
    `--bin`/`--sub-bin`/`--top`/`--min-cum` and `--csv`; the
    `measure-fps` summary block is pinned to a Python-generated
    reference in a unit test (only the header names the subcommand).
  - `scripts/census-cap.sh` and `scripts/dso-attr.sh` stayed shell at
    this point (they run inside Android); both are now ported to the
    in-guest Rust `tools/guest-tools` crate (see below).
  - Review follow-up: `--bin 0`/`--sub-bin 0` are rejected instead of
    dividing by zero; `measure-fps` installs a Ctrl-C handler (first
    event finishes the partial summary and exits 130, second
    terminates); an empty `--comm` means "all"; `watch-boot` judges
    adbd answers from stdout/stderr separately (not the merged text),
    like the script; module-offset arithmetic is overflow-checked;
    `--flag=value` and `-h/--help` work on the new subcommands; and
    the burst/screendump-fallback and watch-boot poll loop are tested
    against a fake QMP server / fake adb (no QEMU or adb spawned).

- **In-guest Rust tools (`tools/guest-tools`, 2026-12-12)**
  - The last two shell helpers are ported to one Rust binary that runs
    *inside* Android: `zero-sail-guest-tools census-cap` (was
    `scripts/census-cap.sh`) and `zero-sail-guest-tools dso-attr` (was
    `scripts/dso-attr.sh`). No adb wrapper and no `cargo run` on the
    device: `census-cap` captures the BLAST `--latency` ring, pre/post
    screencaps, the head-ordered `top -H` census and the
    meminfo/vmstat/HWC footer; `dso-attr` drives
    `/data/local/tmp/stc/pcdump` and attributes the dump with the same
    `pcattr` core as `zero-sail attribute-pcdump` (shared by path, not
    duplicated).
  - Cross-built as a static x86_64 Linux musl binary from Windows
    (`rustup target add x86_64-unknown-linux-musl`; `rust-lld` linker)
    and pushed to `/data/local/tmp/`. The `.sh` originals stay until
    the guest binaries are verified on-device.
- **Guest-image pipeline (`zero-sail image`, `src/image.rs`)**
  - Tier 1 of the "own Bliss OS" plan: unpack/modify/repack the Bliss
    guest image without an AOSP build. `inspect` prints the ISO layout,
    the `system.sfs` SquashFS (version/compression/layout) and the
    `system.img` ext4 superblock; `unpack` streams ISO9660 ->
    `system.sfs` (zstd SquashFS) -> `system.img` (ext4) and extracts the
    tree with a sidecar manifest (guest path, host path, kind, mode,
    uid/gid, size, inode, sha256/target); `apply` rebuilds the ext4 from
    the tree (fstool's ext backend) or patches existing files in place
    (same-or-smaller content only, preserving SELinux xattrs);
    `pack` rebuilds the zstd SquashFS and a plain ISO9660 with the
    original kernel/initrd; `cat`/`tree-diff` help verify.
  - Pure Rust end to end: hand-written ISO9660 reader/writer and ext4
    reader (a port of the LDPlayer-teardown `ext4walk.py`), SquashFS via
    `backhand`, ext4 rebuild via `fstool`. Adds those two dependencies.
  - Verified round trip on the real Bliss 15.9.2 ISO: unpack (16,568
    tree entries) -> pack -> unpack -> `tree-diff` identical; the
    generated ISO re-unpacks to the same tree. Windows-host tree names
    are `%XX`-encoded where NTFS forbids them and mapped back through
    the manifest.

- **Snapshot flags**
  - `--snapshot-after-boot <tag>` and `--loadvm <tag>`: internal
    qcow2 `savevm` capture after boot, restore instead of
    cold-booting. Measured on Bliss 16/TCG: restore waited 26 s to
    `boot_completed=1` vs ~3 min cold (adbd at 2m10s; VM state
    5.81 GiB on the data qcow2). Restore requires the same
    accel/cpu/smp/memory tuple and reverts the disk to the snapshot
    point.
  - `--snapshot-before-shutdown <tag>`: end-of-run checkpoint hook
    (e.g. post-download state), implemented and unit-tested; first
    full classification-run use completed 2026-12-11 (the `downloaded`
    snapshot, 7.58 GiB on `bliss16-data.qcow2`, host 19:12:58,
    VM_CLOCK 01:23:22, at the end of the Bliss 16/TCG classification
    run). The run's `login` snapshot (tag `bliss16-login`) is
    restore-verified: `--loadvm bliss16-login` waited 27 s and its
    screendump matched the capture-time TIPS LOADING frame.
  - `--skip-install` (`fgo-test` only): resume mode for `--loadvm`,
    first fully exercised 2026-12-11. Restored the 77.4% download
    checkpoint (`bliss16-download-tcg-max-smp4-8192`, saved 18:18:47)
    and the download resumed to completion in the restored session
    (restored connections recovered, per-file retry).
  - Swipe-up lock-screen unlock appended to both unlock sequences
    (snapshot-restored Bliss 16 guests need it; dismiss without the
    swipe did not unlock).
  - Mechanism, tag-tuple discipline and trade-offs:
    [docs/snapshots.md](docs/snapshots.md).

- **Part 1 FGO investigation (`fgo-test`, Phase 4, paused 2026-12-13)**
  - Install user-supplied splits, launch, drive the opening screens
    with taps, and classify from screendumps + logcat. No proprietary
    data is bundled or downloaded.
  - Results so far, recorded once in
    [README Phase 4 results](README.md#results-at-a-glance):
    Rank A (launch) reached wherever the bundle launches; the
    1.37 GB download completes on Bliss 15 ARM32 (Rank C+; Rank B−
    attempted: title loading reached, title never rendered), followed
    by a deterministic title-load crash attributed to 32-bit
    virtual-address exhaustion; Bliss 16 arm64 under TCG reached
    Rank B (title rendered, touch verified) and Rank D (login reached
    on a fresh install) on 2026-12-11. See the next entry.
  - **Bliss 16/TCG classification run completed (2026-12-11):**
    restored from the 77.4% download checkpoint via
    `fgo-test --skip-install`; the download resumed to completion,
    the ~15 min title LOADING rendered the title screen (Rank B,
    touch verified), `TopLogin` completed and the tutorial flow
    reached `BattleScene` setup (Rank D), ending on a TIPS LOADING
    frame into battle with no crash/tombstone lines. Rank EX was not
    assessed/claimed (battle's first frame not framed). Caveat: the
    Terminal home UI sat behind identical white transition frames, so
    progression rests on the logcat scene chain + story/TIPS frames.
    A Play Integrity `requestIntegrityToken` ran during the download;
    no rejection dialog was observed and `TopLogin` still completed
    (no token success/failure claim beyond that). Existing-save
    transfer (引継ぎ) was not tested. A fresh install's first login.
  - Blockers fixed or characterised along the way: silent-backend
    `intel-hda` audio device (fixes the CRIWARE null-sample-rate
    crash), immersive-mode confirmation pre-seeding plus a reactive
    GOT IT tap, and the Android-x86 9 post-disclaimer stall
    characterised as a translator (Houdini 9) incompatibility
    rather than a network problem. Bliss 16 under WHPX is blocked
    by the `ndk_translation` F16C check / broken VEX execution; the
    known-working form is TCG with `-cpu max`.
  - In-harness diagnostics: automatic screendumps, full logcat dump
    to file, root `/proc` smaps captures (45 s / drive / late
    labels), and (on Android-x86 only, where the serial shell
    answers) network strace and the `tools/pcdump` SEIZE-based
    PC/stack sampler. An external Python overlay added a
    live always-on-top sampled frame-change/FPS analytics overlay
    (distinct-hash rate, dump durations, QMP status) for watching a
    running guest, plus a transparent click-through `--integrate`
    mode aligned to the QEMU window (live graph panel, QEMU-title
    FPS~, optional hidden console). See
    [docs/diagnostics.md](docs/diagnostics.md).

- **`fgo-test` driving / launch flags**
  - `--no-drive-taps` (hands-off/user-drive): skip every post-launch
    supervisor tap (toast dismiss, drive taps, late taps) and the
    serial diagnostics; the 45 s capture + final classification still
    run.
  - `--hold-open`: after classification evidence, keep QEMU open
    instead of shutting down; touch `<screendump-dir>/STOP` or type
    `quit` on stdin to stop (then graceful shutdown + verdict).
  - `--setprop KEY=VALUE` (repeatable): apply late-bound Android props
    via `adb shell setprop` after boot/bridge-ready, just before
    launch (supervisor-side, no QEMU arg).
  - `--launch-unity-extra ARGS`: replace the monkey launch with
    `am start ... -e unity "ARGS"` (ignored with `--skip-install`,
    which never relaunches).
  - `--no-reinstall`: skip only `install-multiple` on a cold/restored
    boot whose persistent disk already has the splits (`pm path` +
    package version still verified; Houdini push, bridge wait and
    monkey launch still run; default off).

- **Phase 5 first-run UX (packaging)**
  - `zero-sail setup` (`src/launcher.rs`): console first-run wizard:
    prerequisite checks (QEMU via `locate_qemu`, adb via
    `locate_adb`, and on Windows the `HypervisorPlatform` feature via
    a read-only CPUID hypervisor probe; with no hypervisor running the
    authoritative check needs elevation, so the wizard prints the
    elevated check/enable commands + user-guide pointer), the chosen
    guest profile's kernel/initrd/ISO with the profile-correct
    `zero-sail prep --guest …` command and an offer to run it
    in-process (Rust; no Python), the user-supplied FGO splits dir
    (base + ABI config split; `.xapk` extraction guidance), and the
    exact `fgo-test` command to run next. Non-interactive via
    `--guest`/`--apk-dir`/`--yes` (or a non-terminal stdin) for CI;
    `--memory` does not suppress prompts.
  - `zero-sail checkpoint save|list|restore|delete`: wraps the repo's
    disk-file checkpoint convention (`images/checkpoints/<name>.qcow2`
    - `.sha256` + `.txt` record, the layout the 2026-12-11
    post-download checkpoints established; `savevm` is
    migration-blocked on the WHPX path, so checkpoints are disk
    files, not internal snapshots). `save` copies the profile data
    disk (per-disk in-use probe; source hashed before AND after the
    copy; `qemu-img check`), `list` tabulates with sha256
    re-verification (record-only by default; `--verify` re-hashes — see
    Changed below), `restore` re-verifies
    sha256, keeps a `.bak` of the current disk, copies back, and
    re-checks (interactive confirmation unless `--yes`). Verified
    live 2026-12-12: both existing checkpoints listed with sha256
    ok (~12 GiB re-hashed), and a save/list/restore round-trip on a
    small synthetic qcow2.
  - Unit tests: SHA-256 (standard vectors + streaming equivalence),
    checkpoint name/profile/path validation, record parsing, UTC
    timestamp formatting, flag parsing, and a qemu-img scratch-disk
    round-trip under `target/`. See
    [docs/packaging.md](docs/packaging.md) §3.
  - `zero-sail play` (interactive launcher, `src/tui.rs`): ratatui +
    crossterm TUI over the existing paths. Home lists the three guest
    profiles with file/FGO readiness plus Start VM, Stop VM, Launch
    FGO, Settings, Checkpoints, Logs and Quit; the header shows VM
    state (stopped/starting/running/stopping), profile, adb address and
    uptime. Start runs `AndroidSession::spawn` on a worker thread (the
    same launch path as `boot-android`/`fgo-test`), Stop runs the
    existing `AndroidSession::shutdown` ladder. Settings edits memory/
    SMP/CPU/renderer (software vs VirGL)/video mode/append override/
    audio backend per profile and persists to
    `images/launcher-settings.json` (`--config` overrides), loaded on
    the next start. Checkpoints wrap the disk-file
    save/list/restore/delete functions; Logs tails
    `images/android-boot.log`. Resize is handled per frame; raw mode +
    alternate screen are restored on exit and via a panic hook.
    QEMU's own stdio is discarded in TUI mode (`QemuConfig::quiet_stdio`)
    so it cannot corrupt the screen. Keys, screens and the config format:
    [docs/launcher.md](docs/launcher.md).
    Review hardening: quitting now waits for an in-flight VM start/stop or
    checkpoint job (never leaving QEMU or a half-copied data disk behind);
    Start is refused while a checkpoint job runs; the TUI pumps the serial
    link every tick (log actually written, console kept flowing); QEMU
    stdio is captured to `target/qemu-play.log` and its tail shown on VM
    failures; VirGL is restricted to the Bliss profiles; hand-edited
    settings are clamped; the panic hook only restores the terminal on the
    main thread.
  - Dependencies: `ratatui 0.29.0` + `crossterm 0.28.1` (pinned,
    known-compatible pair).
  - Launcher unit tests: key-driven state-machine tests (navigation,
    settings editing + JSON round-trip, VirGL shape, checkpoint
    confirm/prompt flow, log scrolling, VM start-failure event,
    deferred FGO rule) and ratatui `TestBackend` render/resize tests.
    No test spawns QEMU.

- **Self-update (`src/update.rs`)**
  - `zero-sail update` pulls the newest GitHub release
    (`redivonaut/zero-sail`; pre-releases included by default,
    `--skip-prerelease` opts out), semver-ish compares tags
    (`0.1.0-pre.1` < `0.1.0-pre.2` < `0.1.0`), downloads
    `zero-sail-<ver>-windows-x86_64.zip` + `SHA256SUMS.txt`, verifies
    SHA-256, extracts `zero-sail.exe` with an in-process zip reader, and
    swaps it in (running exe -> `zero-sail.exe.old`, new exe at the
    original path; relaunch after - the command never spawns the new
    exe). `--check` prints current/latest + assets and exits 0 (up to
    date) or 1 (update available); the swap is Windows-only.
  - `zero-sail gui` checks on startup in the background and shows an
    "Update available: vX -> vY" banner with an Update button.
  - Network is behind a `ReleaseSource` trait: tests inject releases,
    build zip/sums fixtures in memory, check pre-release ordering,
    asset selection, checksum mismatch abort, and the swap plan on
    fake exes in a temp directory (never the real exe, never GitHub).

- **RAM measurement harness (`zero-sail memsample`, `src/memsample.rs`):**
  read-only sampler for the RAM audit: host QEMU working set/private/
  peak via sysinfo (kernel peak on Windows) plus guest `/proc/meminfo`,
  `/proc/vmstat` pswpin/pswpout and zram `mm_stat` over adb, one JSONL
  line per tick (`--secs`/`--interval`/`--out`, `--dumpsys` off by
  default), failures degrade to null fields, exit summary gives min
  MemAvailable, max host WS/private and swap deltas. No launch-arg
  changes; the `-m 6144`/balloon A/B decisions come from its data.

- **GUI launcher + settings plumbing (`zero-sail gui`, `src/gui.rs`):**
  additive egui window over the same settings/launch path as `play`
  (shared `images/launcher-settings.json`, worker-thread start/stop,
  serial-log tail, background update check with banner). Parity added
  the CPU-model and kernel-append-override editors; plumbing then
  added the `machine` / `vga_device` / `audio_device` / `usb_tablet` /
  `ram_guard_gb` fields to both launchers (explicit VGA device wins
  over the renderer-derived device only; `audio_device: "none"`
  clears the profile device; `ram_guard_gb: None` stays warn-only,
  `Some(0)` is strict; old settings JSON without the fields still
  loads via serde defaults). Deferred knobs (loadvm/snapshot tags,
  ports, and a bridge tri-state) are deliberately not persisted
  settings (see the `ProfileSettings` doc comment in `src/tui.rs`).

### Removed

- **Superseded host scripts (Rust ports are the only path):** the
  Python/PowerShell originals were deleted now that their Rust ports
  are merged and verified: guest prep (Android-x86, Bliss, linux-smoke,
  strace-guest), the host-side analysis tools (measure-fps, watch-boot,
  parse-anim, attribute-pcdump, fps-overlay), and the Windows input
  bridge/probe. `scripts/` keeps only the guest-side shell helpers
  (`census-cap.sh`, `dso-attr.sh`).

### Changed

- **Rank terminology**: the milestone scale is named Rank
  (S / A / C / B / D, plus EX for results past Rank D) with `+`/`−`
  modifiers (milestone fully completed / entered but not achieved);
  the letters and the order the game flow reaches them are retained
  from the earlier scale name noted in the README, and claims were
  only applied where the evidence supports them (e.g. Bliss 15
  download as Rank C+; Bliss 16 download as plain Rank C).
- **Late-phase driving for slow guests**: late observation rounds
  alternate centre taps with the data-update START button position,
  so dialogs appearing well into the late phase on TCG guests still
  get tapped.
- **Boot optimization Phase 1 completed (2026-12-11):** same-session
  cold-boot matrix on Bliss 16/TCG recorded in
  [docs/optimization.md](docs/optimization.md): no winner. Baseline
  E0 (`tcg, max, smp4, 8192`) remained fastest (watcher
  `boot_completed` 125.6 s, supervisor `waited 121s`); `--smp 8`,
  minimal-CPU ±AVX, `tb-size=2048`, and `--memory 6144` were all
  slower or no better, so the baseline tuple is retained and no
  changed-tuple Phase 2 run/snapshots were triggered.
- **P8 WHPX `ssd=off` test (2026-12-12):** `-accel whpx,ssd=off` on
  the Bliss 15 WHPX route gave battle-dwell parity at 30.57 FPS
  (animation-FPS measurement pending). Disabling WHPX's separate
  security domain is a research-VM-only tradeoff, never a shipped
  default.
- **Helper-script hardening:** `watch-boot` now rejects `adb:`-
  prefixed stderr as an adbd answer, validates finite
  `--interval`/`--timeout`, and documents exit codes (130 Ctrl-C,
  argparse 2); `measure-fps` marks the
  excluding-screendump-time FPS "not meaningful" when dump time
  collapses its denominator, warns on mixed PNG/PPM bursts, and
  the distinct-frame figure is described as an optimistic
  sampled-frame rate rather than a strict upper bound.
- **`attribute-pcdump` lookup speedup (2026-12-12):** maps are
  sorted once with bisect lookup (first-containing-range semantics
  kept via max-hi prefix maxima), per-module indexes are cached,
  hist tables return their page Counter, and offsets are bucketed
  by page; the linux-smoke prep downloads APKINDEX once per run.
  ~3x faster on real captures (2.9 s → 1.0 s for two histograms)
  with byte-identical output on all three captures across default,
  `--hist` and custom flags.
- **Bliss 16/WHPX retest (2026-12-11):** with
  `-cpu qemu64,+ssse3,+sse4.1,+sse4.2,+popcnt,+aes,+pclmulqdq,+f16c,+xsave`
  (XSAVE exposed, no AVX) under WHPX, Bliss 16 still fails:
  `ndk_translation` reports "Cannot process signal 4" (SIGILL) at
  `ConvertF16F32+15`, followed by SIGABRT in the Unity Job.Worker
  thread ~3 s after Unity init (logcat backtrace). Install succeeded;
  FGO was not launched/foregrounded. Legacy-XSAVE-only does not rescue
  VEX F16C under WHPX on this host; Bliss 16 arm64 remains TCG-only
  here.
- **`--no-grab` flag (`boot-android`/`fgo-test`, shared parser):
  deprecated no-op (2026-12-12):** originally emitted
  `-display sdl,show-cursor=on` plus `-device qemu-xhci` and
  `-device usb-tablet` (absolute pointer; no Ctrl+Alt+G needed).
  Live testing on Bliss 15 (2026-12-12) showed QEMU 11.1/11.2
  Windows SDL builds drop mouse *button* events in both
  seamless-cursor modes: the usb-tablet soft-grab loses buttons
  for absolute devices (motion reached the guest, `EV_KEY` never
  did. The SDL #5301 family plus a static button-state latch in
  `ui/sdl2.c` that swallows later clicks once desynced), and
  `show-cursor=on` + click-to-grab kills button delivery too. The
  classic plain `-display sdl` shape delivers buttons correctly
  (click 1 grabs, click 2+ arrive as taps), so every windowed run
  now uses that shape; `--no-grab` is still accepted but prints a
  deprecation note and changes nothing. Unit-tested
  (`args_respect_sdl_grab_off`,
  `args_vga_gl_windowed_no_grab_is_plain_gl_shape`),
  `plan --window --no-grab` verified.
- **input-probe coordinate + window-match fix (2026-12-12):**
  mouse moves now use `SetCursorPos` (raw screen coordinates)
  instead of SendInput ABSOLUTE normalization. On multi-monitor
  hosts the 0-65535 range maps to the primary monitor, not the
  virtual screen, so every click landed at the wrong screen
  position (live-verified: target (896,492) hit (1264,478));
  window matching is now `StartsWith` (title prefix), not
  substring.
- **`input-probe` pixel diff in C# (2026-12-12):** the
  PowerShell loop copied only one row into each buffer but indexed
  every row, so only row 0 could ever count as changed (out-of-range
  `byte[]` reads return null; `null -ne null` is false). A
  pre-existing bug. The C# helper compares the full frame with the
  same R/G/B-only, alpha-ignored, 3-decimal rounding semantics:
  720p drops from 30.2 s to 105 ms.
- **Mouse-bridge wheel decode + fling tuning (2026-12-12):**
  `WM_MOUSEWHEEL`'s signed notch delta is the HIGH word of
  `mouseData` (the low word is key state), so the old
  `mouseData & 0xFFFF` decode always produced 0: every fling carried
  delta 0, the 120-unit accumulator never crossed its flush
  threshold, and in-guest scroll never moved, with a clean log,
  because nothing threw. Flings now move 240 px per notch over
  250 ms (250–600 ms clamp) with a 100 ms idle debounce, so a fast
  spin coalesces into one swipe instead of overlapping ones; the old
  120 px / 100 ms swipe was too fast and short for FGO's list
  physics. Built 2026-12-13 (parser clean, 48 tests PASS, wheel-math-check
  12/12), deployed to `target/debug/zero-sail.exe`; live test next launch.
- **Mouse-bridge persistent tap shell + pump latency
  (2026-12-12):** taps go through one persistent `adb shell` fed
  `input tap` lines (reconnect on exit, detached-process fallback)
  instead of a per-tap `CreateProcess`; writes are bounded
  (`WriteLineAsync`, 50 ms after the latency pass) so an
  alive-but-hung adb shell cannot stall the LL-hook pump (on timeout
  it is killed and recycled, and the tap falls back to a detached
  process); the watchdog counts cursor movement only over the QEMU
  client area; window re-find is throttled to 1/s while QEMU is
  absent (was `EnumWindows` every 5 ms tick, starving hook
  callbacks); click-to-focus runs only on press; `POINT`/`RECT` are
  reused in `Convert-ScreenToGuest`; adb connect retries every 10 s
  instead of every 2 s; and the startup banner logs
  `GetDpiForWindow`.
- **Mouse-bridge `Start-AdbShell` call-before-definition crash
  (2026-12-12):** PowerShell runs top-to-bottom and the startup call
  sat ~50 lines before the definition, so the persistent tap shell
  never opened (`CommandNotFoundException` in `mouse-bridge.log`)
  and every tap fell back to the slow detached path; the call now
  sits right after the `Send-Tap` definition.
- **Mouse-bridge monotonic clock on Windows PowerShell 5.1
  (2026-12-12):** the supervisor spawns the bridge with `powershell`
  (5.1), where `[Environment]::TickCount64` does not exist and
  silently yields NULL (wheel debounce never flushed, heartbeat
  never fired, re-find throttle always on); all five call sites now
  use a Stopwatch-based `Get-NowMs`. The arithmetic is written
  `((Get-NowMs) - $x)` because PS parses `(Get-NowMs - $x)` as a
  command call with stray arguments (observed live: ~40
  heartbeats/s, dead debounce and throttle).
- **Launcher/supervisor probes + checkpoint verification
  (2026-12-12):** `locate_qemu`/`locate_adb` probe at most once per
  process (`OnceLock`); `checkpoint list` no longer re-hashes every
  multi-GB qcow2 by default (`--verify` restores it, `--no-verify`
  still wins); `save_checkpoint` keeps source-before + copy hash +
  `qemu-img check` but drops the post-copy source re-read
  (source-before vs copy already detects a torn copy).
- **RAM guardrail commit-aware (Windows, 2026-12-12):** the
  guard's warn/refuse verdict now runs on commit headroom
  (`GlobalMemoryStatusEx` `ullAvailPageFile` via raw FFI, no new
  crate deps): the ceiling `cannot set up guest memory 'pc.ram'`
  actually hits (reproduced live: 2.6 GiB physical free vs 1.6
  GiB commit free killed a 2048 MiB guest at spawn while the
  physical-only guard merely warned). Physical-RAM pressure alone
  is now a pagefile-backed paging NOTE instead of a warning or
  refusal, so a large pagefile (e.g. 32 GiB on E:) lets guests
  spawn beside RAM-heavy host processes. Off Windows the behavior
  is bit-identical (commit `None` → physical drives the verdict).
  Tests: `ram_guard_commit_bound_reproduces_pc_ram_failure`,
  `ram_guard_physical_tight_commit_ample_is_advisory_not_refusal`.
- **CI / formatting hygiene (2026-12-12):** `actions/checkout` bumped
  to v5 (Node 24); `rustfmt` cleanup applied to `gui.rs`
  (fmt-cleanup merge). A `cargo fmt --check` gate for the Windows CI
  job has since merged. The Windows job in `.github/workflows/ci.yml`
  runs it, so it is no longer pending on a branch.
- **Local workspace cleanup (2026-12-12):** ~14 GiB of stale guest
  images removed from the development machine (local cleanup only; no
  code change and no current profile data disk touched).
- Completed Phase 0–3 and 2c entries in the README Status list
  compressed, keeping the load-bearing findings inline.

### Documentation

- **Docs set**: architecture, guests, snapshots, troubleshooting and
  development pages under `docs/`, indexed from the README
  Documentation list, holding the supervisor/QEMU/QMP/serial/adb
  flow, guest profiles and prep scripts, snapshot mechanics and
  measured numbers, recorded failure signatures
  (symptom → cause → fix/diagnostic), and build/test/run commands
  with the `images/` policy.
- **User-facing guides**: user guide (clean-Windows prerequisites,
  first boot, your own splits, screens and measured timings),
  diagnostics runbook (automatic and manual captures, in-guest
  tool builds, frame-file naming, QMP notes), and FAQ with known
  limitations.
- **README readability pass**: TL;DR and quick glossary at the top,
  tightened Phase 4 prose, diagnostics tooling in a collapsible
  section with its heading preserved for anchors; Usage commands
  unchanged.
- **Storage troubleshooting entry (2026-12-12):** MediaProvider
  crash-loop on the boot ISO volume label
  (`Invalid volume name: blissos-15.9.2_(x86_64)`) kills the FUSE
  `/sdcard` mount and triggers FGO's redownload prompt; symptoms,
  workaround and the PVD/Joliet label-rename fix are recorded in
  [docs/troubleshooting.md](docs/troubleshooting.md).
- This changelog, grouped by theme under Unreleased, plus version
  sections for tagged pre-releases; stable release process TBD
  (see the note at the top of this file).

## [0.1.0-pre.3] - 2026-12-13

Early pre-release build. Security hardening, storage tooling and
VinciOS v0 build automation, on top of the pre.2 Rust ports.

### Added

- **Storage (`zero-sail disk`):** data-disk drives pass
  `discard=unmap,detect-zeroes=unmap` (writable disk only), so
  guest TRIM/discard and zero writes can release host clusters.
  New `disk info|snapshots|compact` subcommands inspect qemu-img
  data and compact offline, with before/after sizes. `compact`
  refuses while QEMU runs, outside `images/` without `--force`,
  and with internal snapshots without `--force`.
- **RAM sampler (`zero-sail memsample`):** read-only host/guest
  memory sampler emitting one JSONL line per tick. The exit
  summary reports the MemAvailable minimum and host peaks.
  It changes no launch args.
- **VinciOS v0 build automation:** `apply --add-file`,
  `vinci-build` and provenance output, plus guest-tools appliance
  subcommands for the VinciOS Tier-1 boot path.
- **GUI settings plumbing:** `machine`, `vga_device`,
  `audio_device`, `usb_tablet` and `ram_guard_gb` fields reach
  both launchers, plus CPU-model and kernel-append editors.
- **Rust prep-init:** `prep-init.sh` is ported to a Rust initramfs
  `/init` (`tools/prep-init`). The release workflow builds and
  pins it, so releases do not embed a stale or shell fallback.

### Changed

- **Security review batches B1-B3:** adb status gating and shell
  quoting, VNC allocation bound and loopback preflight, RAII temp
  capture and incremental log scan, prep replace bounds, download
  caps and swap recovery (P2-01 to P2-16 subset; see commits).
  Houdini fetching now uses HTTPS with a hard size check, the
  size pin is updated, and guest `pidof` output is validated
  before root-shell use.
- **Platform probe:** Windows disk-kind enrichment is native
  (IOCTL volume extents plus the storage seek-penalty property),
  replacing the PowerShell/CIM lookup. Failures leave the
  sysinfo disk kind untouched.
- **QEMU `audiodev` parsing:** a parser and backend fallback
  selector land on the platform path. Wiring into supervisor
  launch follows in pre.4.
- **Guest RAM default:** `fgo-test` and the launchers default
  to 6144 MB of guest RAM.
- **Input (I-01):** the mouse hook installs before the
  guest-size wait, and the grab state is rechecked periodically.
- **CI:** cargo test legs on Linux and macOS (runtime still
  untested), experimental Linux/macOS release assets, guest-tools
  built in CI, a `cargo fmt --check` gate on the Windows job,
  and `actions/checkout` v5.

### Documentation

- **VinciOS page** and a README landing refresh. Stale defaults,
  discard and release claims are corrected.

## [0.1.0-pre.2] - 2026-12-12

Early pre-release build. The host tooling moves to Rust, the
interactive launchers land, and tag-driven release packaging
arrives.

### Added

- **Rust host tooling:** guest prep (`zero-sail prep`, including
  linux-smoke and strace-guest), the mouse bridge and input probe
  (`zero-sail bridge`, `zero-sail input-probe`), and the analysis
  subcommands `measure-fps`, `watch-boot`, `parse-anim`,
  `attribute-pcdump` and `fps-overlay` are Rust subcommands of
  the one binary.
- **Interactive launchers:** `zero-sail play`, a terminal UI over
  the existing launch paths, and `zero-sail gui`, an egui launcher
  with layout, theme and log-console polish. Checkpoint commands
  gain `delete`.
- **Bliss image pipeline (`zero-sail image`):** pure-Rust
  `inspect`/`unpack`/`apply`/`pack` for Bliss guest images
  (ISO9660, SquashFS, ext4), plus `cat`, `tree-diff` and the
  `iso-label` tool.
- **In-guest Rust tools:** `census-cap` and `dso-attr` are ported
  to the in-guest `guest-tools` binary.
- **Self-update:** `zero-sail update` downloads the newest GitHub
  release Windows zip plus `SHA256SUMS.txt`, verifies the
  checksum and swaps the executable in. The swap is Windows-only.
  Pre-releases are included by default; `--skip-prerelease` opts
  out. The GUI checks on startup and shows an update banner.
- **Release CI:** a tag-driven release workflow publishes the
  Windows zip and `SHA256SUMS.txt`. Windows CI runs cargo test
  and a release build.

### Changed

- **Platform defaults:** per-OS accelerator/audio defaults and
  Linux/macOS compile CI are added.
- **Checkpoint restore:** restores are staged and swapped
  atomically with fsync, and interrupted restores recover.
- **`parse-anim`:** reports the true median and p90 and labels
  the tail statistic.
- **Input:** bridge-injected gestures use the touchscreen source.

### Removed

- **Superseded host scripts:** the Python/PowerShell guest-prep,
  analysis, fps-overlay and input originals are deleted once the
  Rust ports are verified. `scripts/` keeps the guest-side shell
  helpers at this tag.

### Documentation

- **README and docs overhaul** and normalization, an image-tools
  guide, and a storage troubleshooting entry for the
  MediaProvider ISO volume-label crash loop.

## [0.1.0-pre.1] - 2026-12-12

First pre-release (portable zip). Core supervisor, guest boot,
launcher and input work through Phase 5 first-run UX.

### Added

- **Supervisor / QEMU boot path:** hardware probe, QEMU supervisor
  (`plan`/`smoke` over QMP), a tiny Linux boot verified by its
  serial-log sentinel, and Android-x86 9.0-r2 reaching
  `sys.boot_completed=1` over adb.
- **Guest profiles:** Android-x86 9.0-r2, Bliss 15.9.2 and Bliss
  16.9.7 as built-in `--guest` profiles, with Python prep scripts
  at this tag and a Houdini 9 sideload for Android-x86 9.
- **Persistent DATA disk:** a one-shot Alpine formatter guest
  creates MBR + ext4 on the per-guest qcow2 data disk; later
  boots reuse it untouched.
- **Display and input:** SDL `--window` display, headless QMP
  screendumps with a VNC/RFB fallback, click-to-grab window
  input, the experimental `--usb-tablet` flag, the PowerShell
  seamless mouse bridge, and `parse-anim.py` over the
  SurfaceFlinger `--latency` ring.
- **Snapshots and first-run UX:** `--snapshot-after-boot`,
  `--loadvm` and `--snapshot-before-shutdown` flags, the
  `zero-sail setup` wizard, and `checkpoint save|list|restore`.
- **FGO harness (`fgo-test`):** installs user-supplied splits,
  launches the game and drives the opening screens. No
  proprietary game data is bundled or downloaded.

### Changed

- **Mouse-bridge hardening:** persistent tap shell with bounded
  writes, wheel decode from the high word, a PowerShell 5.1
  monotonic clock, and a pump-thread latency pass.
- **Probes and checkpoints:** tool probes run at most once per
  process, and `checkpoint list` hash verification is opt-in.

### Documentation

- **Docs set and guides:** architecture, guests, snapshots,
  troubleshooting and development pages, plus a user guide,
  diagnostics runbook and FAQ.

## [0.1.0-pre.4] - 2026-12-13

Security, input and audio release - **no FPS/performance change**
in this one (battle-frame production work continues separately).

### Added

- **Updater signing machinery:** detached Ed25519/minisign
  verification over `SHA256SUMS.txt` is built and tested, but
  publisher keys are not pinned yet - verification stays in
  checksum-only placeholder mode until the maintainer key ceremony
  at the transition release.
- **CI legs:** arm64-Linux (code-health) and Intel-Mac CI legs
  added. Experimental Linux/macOS release archives continue
  (self-update swap still Windows-only).

### Changed

- **Completed the P2 review set:** bridge resource reaper/`Drop`
  guards (P2-13), checkpoint staging + compact TOCTOU rescan
  Phase A (P2-08/P2-10), parser budgets and manifest host
  validation (P2-06/P2-07).
- **QEMU `-audiodev` detection wired into supervisor launch:**
  the backend is chosen from the binary's own probed list (static
  platform default when the probe yields nothing), and an explicit
  `--audio-backend` still wins verbatim.
- **Input fixes:** guest-size refresh moved off the pump thread;
  capture-time coordinates for press/scroll origins; ordered adb
  executor for taps and swipes; dangling-press and
  horizontal-wheel batch fixes.
- **Release assets:** Windows zip (authoritative), Linux tar.gz
  and macOS tar.gz (experimental); `SHA256SUMS.txt` regenerated by
  the final CI job.
