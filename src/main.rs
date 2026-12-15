//! zero-sail CLI entry point: parse a subcommand, build a `QemuConfig`
//! (default accelerator comes from `probe::recommended_accel_only()`), layer the
//! shared flags (`parse_config_args`) and the subcommand's own flags on
//! top, then delegate to `supervisor::run_*`. Each `run_*` returns either
//! a joined step summary (printed to stdout, exit success) or an error
//! carrying the same evidence (printed to stderr, exit failure).
//! The `setup` first-run wizard and the `checkpoint` disk-file
//! checkpoint commands live in `launcher` (Phase 5 first-run UX): they
//! drive the same lookups (`supervisor::locate_qemu`/`locate_adb`,
//! `guest_profile`) and return exit codes directly.
//! `probe` / `check-qemu` / `plan` never spawn QEMU; with no subcommand,
//! `probe` runs.

mod bridge;
mod disk;
mod fps_overlay;
mod gui;
mod hashing;
mod host_tools;
mod image;
mod input_probe;
mod launcher;
mod memsample;
mod platform;
mod prep;
mod probe;
mod signing;
mod supervisor;
mod tui;
mod update;
mod vnc_client;

use std::path::PathBuf;
use std::process::ExitCode;
use supervisor::QemuConfig;

const USAGE: &str = "\
zero-sail — research prototype: run FGO under QEMU from Rust

USAGE:
  zero-sail probe [--json]     Hardware/OS probe; recommends a QEMU accelerator
  zero-sail check-qemu         Locate qemu-system-x86_64 and print its version
  zero-sail plan [--accel A] [--memory MB] [--smp N] [--window] [--vga-device D] [--virgl]
                             [--qmp-port N] [--vnc-port N]
                             Print the QEMU command line that would be run (dry run)
  zero-sail smoke [--accel A] [--memory MB] [--smp N]
                             Spawn QEMU (no guest), QMP status check, clean quit
  zero-sail boot-linux [--kernel P] [--initrd P] [--serial-log P] [--append S]
                             [--timeout SECS] [--accel A] [--memory MB] [--smp N]
                             Boot tiny Linux guest; PASS iff its init prints
                             the success marker to the serial log (Phase 2a).
                             Defaults: images/vmlinuz-virt,
                             images/initramfs-busybox.cpio.gz (prepare with
                             `zero-sail prep linux-smoke`)
  zero-sail boot-android [--timeout SECS] [--kernel P] [--initrd P]
                             [--cdrom P] [--disk P] [--serial-log P]
                             [--screendump P] [--serial-port N] [--append S] [--adb-port N] [--qmp-port N]
                             [--net-device D] [--accel A] [--memory MB]
                             [--smp N] [--cpu C] [--machine M] [--window] [--vga-device D] [--virgl]
                             [--audio-device D] [--audio-backend B] [--usb-tablet] [--no-grab]
                             [--loadvm TAG] [--snapshot-after-boot TAG] [--snapshot-before-shutdown TAG]
                             Boot Android-x86 9 live image headlessly;
                             PASS iff adb reports sys.boot_completed=1
                             (QMP screendump captured either way).
                             Defaults: images/android-x86/{kernel,initrd.img},
                             images/android-x86_64-9.0-r2.iso (prepare with
                             `zero-sail prep --guest android-x86`).
                             `--guest bliss` boots BlissOS 15 (prepare with
                             `zero-sail prep --guest bliss`); its default
                             `-cpu` is the enriched SSE4/POPCNT/AES/PCLMULQDQ
                             `qemu64` string Bliss 15's Houdini64 requires
                             (bare `qemu64` dies instantly in its CPU-feature
                             gate), still with no XSAVE/AVX/F16C exposure.
                             `--cpu C` overrides that default wholesale.
                             Other guests keep the bare `qemu64` default;
                             `bliss16` still needs `--accel tcg --cpu max`.
  zero-sail fgo-test [--apk-dir DIR] [--timeout SECS] [--screendump-dir DIR]
                             [--kernel P] [--initrd P] [--cdrom P] [--disk P]
                             [--serial-log P] [--serial-port N] [--append S]
                             [--adb-port N] [--qmp-port N] [--net-device D] [--accel A]
                             [--memory MB] [--smp N] [--cpu C] [--machine M] [--window] [--vga-device D] [--no-grab]
                             [--audio-device D] [--audio-backend B] [--usb-tablet]
                             [--loadvm TAG] [--snapshot-after-boot TAG] [--snapshot-before-shutdown TAG]
                             [--skip-install] [--no-reinstall] [--setprop KEY=VALUE]...
                             [--launch-unity-extra ARGS] [--no-drive-taps] [--hold-open]
                             [--bridge] [--no-bridge]
                             Phase 4 discrimination test: install the APK
                             splits in DIR (extracted from the user's .xapk)
                             with adb install-multiple, launch FGO, capture
                             screendumps + logcat, classify the rank.
                             Default apk-dir: images/fgo/armeabi_v7a.
                             `--guest bliss` uses the BlissOS 15 profile
                             (separate data disk; in-system ARM bridge;
                             enriched default `-cpu` as under `boot-android`)
                             `--window` shows an interactive SDL window: the first click inside
                              grabs the pointer (Ctrl+Alt+G releases); `--no-grab` is a deprecated no-op
                             (default is headless + QMP screendumps).
                             `--vga-device <D>` with a GL device (e.g.
                             virtio-vga-gl) is automatic: windowed uses
                             `-display sdl,gl=on`; headless (no `--window`)
                             uses `-display egl-headless,gl=on` instead of
                             `-display none`, which would fail to realize.
                             `--virgl` bundles the verified VirGL combat shape
                             (Bliss 15 arm64, 2026-12-12): sets
                             `--vga-device virtio-vga-gl` unless given
                             explicitly and swaps the software-rendering
                             append extra for `video=1024x768
                             HWC=drm_minigbm GRALLOC=minigbm_arcvm`; an
                             explicit `--append` still overrides.
                             Headless GL also starts a loopback VNC
                             listener for screendumps (`--vnc-port N` to
                             force a port, `0` to disable; automatic
                             default is the QMP port + 1).
                             `--snapshot-after-boot TAG` captures an internal
                             VM snapshot once booted+settled; `--loadvm TAG`
                             restores it (RAM+disk) instead of cold-booting.
                             Both require the same accel/cpu/smp/memory as
                             the capture run; restore reverts the disk to the
                             snapshot point (installs/downloads are redone).
                             `--snapshot-before-shutdown TAG` captures an
                             internal VM snapshot just before shutdown
                             (end-of-run checkpoint, e.g. post-download);
                             restoring it reverts the disk to that checkpoint
                             and requires the same accel/cpu/smp/memory.
                             `--skip-install` resumes a `--loadvm` session
                             without reinstalling or relaunching (FGO already
                             installed/running in the snapshot; skips
                             install-multiple, the Houdini push/wait, the
                             snapshot-after-boot capture, restored-logcat preserve+clear, and the monkey launch).
                             `--no-reinstall` skips only install-multiple on
                             a cold/restored boot whose persistent disk the
                             operator asserts already has the splits (pm
                             path + package version are still verified; the
                             Houdini push, bridge wait, and monkey launch
                             still run; default off — see QemuConfig::no_reinstall).
                             `--setprop KEY=VALUE` (repeatable) applies props via adb shell
                             after boot/bridge-ready, just before launch (late-bound props
                             only; supervisor-side, no QEMU arg). `--launch-unity-extra ARGS`
                             replaces the monkey launch with `am start ... -e unity \"ARGS\"`
                             (ignored with `--skip-install`, which never relaunches).
                             `--no-drive-taps` (hands-off/user-drive): skip every post-launch
                             supervisor tap (toast dismiss, drive taps, late taps) and the
                             serial diagnostics; 45s capture + final classification still run.
                             `--hold-open`: after classification evidence, keep QEMU open
                             instead of shutting down; touch `<screendump-dir>/STOP` or type
                             `quit` on stdin to stop (then graceful shutdown + verdict).
                             `--bridge` / `--no-bridge` (all spawning subcommands):
                             auto-spawn `zero-sail bridge` (guest touch gestures:
                             tap/drag/hold/scroll) with QEMU. Default is auto — on for
                             `--window` runs, off headless; `--bridge` forces it on,
                             `--no-bridge` suppresses it. Killed on shutdown, re-spawned
                             on the next launch.
                             `--ram-guard-gb N` (all spawning subcommands; supervisor-side):
                             refuse to spawn when host available RAM < guest `--memory` + N GiB.
                             Default off: warn-only when available < guest + 4 GiB (spawn
                             continues). `plan` never spawns, so it never refuses.
  zero-sail play [--guest NAME] [--config PATH]
                             Interactive launcher (TUI, docs/launcher.md):
                             pick a guest profile, start/stop the VM,
                             launch FGO, edit per-profile QEMU settings,
                             save/list/restore/delete disk checkpoints,
                             and tail the serial log. --config defaults
                             to images/launcher-settings.json.
  zero-sail gui [--guest NAME] [--config PATH]
                             Graphical launcher (egui window): the same
                             profiles/settings/start-stop path as `play`
                             (accel, audio backend, vCPUs, RAM,
                             window/headless, VirGL) plus a live serial
                             log tail. Shares the `play` settings file.
  zero-sail update [--check] [--skip-prerelease]
                             Self-update from the project's GitHub
                             releases (Windows): download the newest
                             zerosail-<ver>-windows-x86_64.zip (or legacy
                             zero-sail-<ver>-windows-x86_64.zip), verify
                             it against SHA256SUMS.txt, and swap
                             zerosail.exe in place (relaunch after).
                             --check prints current/latest + assets and
                             exits 0 when up to date, 1 when an update
                             is available. Pre-releases are included
                             unless --skip-prerelease.
  zero-sail prep [--guest NAME] [--version 15|16] [--force]
                             Download/verify/extract guest images into
                             images/ (Rust prep; no Python needed).
                             Guests: android-x86 (default) | bliss | bliss16.
                             Reuses an existing ISO unless --force (or a
                             size mismatch); Bliss ISOs are sha256-verified.
  zero-sail setup [--guest NAME] [--apk-dir DIR] [--memory MB] [--yes]
                             First-run wizard (Phase 5): check QEMU, adb and
                             the HypervisorPlatform feature (each missing
                             item prints its install pointer), the chosen
                             guest profile's kernel/initrd/ISO (offering to
                             run `zero-sail prep` in-process), and the FGO
                             splits dir, then print the exact fgo-test
                             command to run next. Guests:
                             android-x86 (default) | bliss | bliss16;
                             default apk-dir images/fgo/arm64_v8a.
                             Non-interactive for CI: --guest/--apk-dir/
                             --yes (or a non-terminal stdin) suppress all
                             prompts; --yes also accepts running the prep
                             when guest files are missing.
  zero-sail checkpoint save --profile P --name N
                             Disk-file checkpoint under images/checkpoints/
                             (savevm is WHPX-blocked, so checkpoints are
                             disk files, not internal snapshots): copy the
                             profile's data disk (QEMU off for it) to
                             <name>.qcow2, verify with qemu-img check +
                             sha256, and record the sha256 + metadata
                             beside it.
  zero-sail checkpoint list [--verify]
                             Table of checkpoints (name, profile, size,
                             created, sha256 ok?); --verify re-hashes each
                             disk (slow for multi-GB); default is record-only;
                             --no-verify is an accepted no-op.
  zero-sail checkpoint restore --profile P --name N [--yes]
                             Stage a checkpoint beside the profile's data
                             disk, verify it, then swap it in atomically
                             (keeps a .bak of the current disk; re-verifies
                             sha256 + qemu-img check). Cold boot: RAM state
                             is not carried. Interactive confirmation
                             unless --yes.
  zero-sail checkpoint delete --name N [--yes]
                             Remove a checkpoint (qcow2 + sha256 + txt
                             records) from images/checkpoints/. Names are
                             unique and save refuses to overwrite, so
                             delete is how a stale checkpoint is cleared.
                             Interactive confirmation unless --yes.
  zero-sail checkpoint --help  Usage for the checkpoint actions.
  zero-sail disk <info|snapshots|compact> <img> [--force] [--dry-run]
                             qcow2 storage maintenance (docs/usage.md):
                             info prints virtual/disk size + internal
                             snapshots; snapshots lists internal tags;
                             compact rewrites the image with
                             qemu-img convert and atomically replaces
                             it. Refuses while any qemu-system runs;
                             --force is needed outside images/ and to
                             drop internal snapshots. --dry-run only
                             checks and reports.
  zero-sail bridge [--title-pattern P] [--adb P] [--adb-serial S] [--dry-run]
                             Seamless mouse->touch bridge for the QEMU window
                             (Rust bridge; Windows
                             only): a WH_MOUSE_LL hook swallows in-window
                             clicks/wheel, maps client->guest pixels via
                             `wm size`, and injects adb tap/swipe gestures
                             plus click-to-focus. Auto-spawned for --window
                             runs unless --no-bridge.
  zero-sail input-probe [--title-pattern P] [--timeout SECS] [--actions A]
                             [--out-dir D] [--list-windows] [--no-screenshots]
                             Host-side window input probe (Rust; Windows only): finds and
                             focuses the QEMU window, synthesizes
                             click/drag/key at client coordinates, and reports
                             full-frame pixel diffs for each action.
  zero-sail fps-overlay [--port N] [--interval SECS] [--window-seconds SECS]
                             [--out DIR] [--duration SECS]
                             Sampled frame-change FPS estimate for a running
                             guest over QMP (Rust; short-lived QMP session
                             per screendump (PNG, PPM fallback), SHA-256 frame
                             digests, sliding-window changed/distinct/sample
                             rates, dump timings and saturation warning.
  zero-sail prep <linux-smoke|strace-guest> [--force]
                             Host-side guest preparation (Rust): linux-smoke
                             fetches the Alpine linux-virt kernel APK + BusyBox
                             and builds images/initramfs-busybox.cpio.gz (also
                             the one-shot data-disk formatter); strace-guest
                             fetches the in-guest strace/eu-stack tools into
                             images/strace-guest/. Downloads use curl.
  zero-sail image <subcommand>  Guest-image pipeline (docs/image-tools.md):
                             inspect/unpack/apply/pack/tree-diff for the
                             Bliss ISO -> system.sfs (SquashFS/zstd) ->
                             system.img (ext4) stack, pure Rust.
                             `zero-sail image --help` for the flags.
  zero-sail setup --help       Usage for the first-run wizard.
  zero-sail measure-fps [--port N] [--seconds S] [--interval S] [--out DIR]
                             Estimate animated FPS from a burst of QMP
                             screendumps: SHA-256 each frame and report
                             distinct hashes / elapsed time. Attaches to a
                             running guest's QMP (default 127.0.0.1:4444) and
                             never shuts it down. Optimistic sampled-frame
                             estimate, not renderer-reported FPS.
  zero-sail watch-boot [--addr A] [--interval S] [--adb PATH] [--timeout S]
                             Poll adb until the guest reports
                             sys.boot_completed=1 (exit 0; exit 2 on timeout,
                             exit 1 when adb is not found). Start it just
                             before launching QEMU: elapsed time is measured
                             from this command's start.
  zero-sail parse-anim [PREFIX]
                             Parse SurfaceFlinger --latency ring captures
                             (target/sf-loop/<prefix>-*.txt, default prefix
                             sf3) into dwell and animation-window FPS stats.
  zero-sail memsample [--secs S] [--interval S] [--out FILE]
                              [--addr A] [--adb-port N] [--adb PATH]
                              [--dumpsys]
                              Read-only RAM sampler for a running
                              guest: every --interval seconds for
                              --secs seconds (defaults 10/300) append
                              one JSONL line with the host
                              qemu-system-x86_64 working set/private/
                              peak (sysinfo) and the guest's
                              /proc/meminfo, vmstat pswpin/pswpout and
                              zram mm_stat over adb --out defaults to
                              target/memsample.jsonl; adb/guest
                              failures degrade to null fields. Prints
                              min MemAvailable, max host WS/private/
                              peak and pswp deltas at exit. Never
                              boots or touches QEMU; --dumpsys also
                              captures dumpsys meminfo per tick.
  zero-sail attribute-pcdump <FILE> [--hist MODULE]... [--comm NAME]
                             [--bin N] [--sub-bin N] [--top N]
                             [--min-cum F] [--csv FILE]
                             Attribute pcdump RIP samples to DSOs/VMA buckets;
                             optional per-module hot-region histograms at
                             --bin/--sub-bin granularity and CSV export.
  zero-sail help               This text

With no subcommand, `probe` runs.

Loopback ports (QMP default 4444, VNC default QMP+1, serial socket
default 7777) are unauthenticated TCP on 127.0.0.1 at fixed ports:
any local process may drive QMP/serial. Do not expose them beyond
loopback; spawn refuses a squatted port up front.
";

/// Apply the shared `QemuConfig` flags to `cfg` and return it: `--accel`,
/// `--memory` (MB), `--smp`, `--cpu`, `--machine`, `--audio-device`
/// (`none` clears it), `--audio-backend` (QEMU `-audiodev` backend;
/// default is the host platform's, `none` = silent), `--window` (clears `headless`
/// for an SDL window),
/// `--vga-device` (device model replacing QEMU's default VGA, e.g.
/// `virtio-vga-gl` for VirGL; see `QemuConfig::vga_device`), `--virgl`
/// (bundles the verified VirGL shape: GL VGA device + minigbm/arcvm
/// append, replacing the software-rendering extra),
/// `--no-grab` (deprecated no-op — seamless-cursor modes are blocked
/// by QEMU 11.1/11.2 Windows SDL button-event bugs),
/// `--qmp-port` (QMP TCP port on 127.0.0.1, 1..=65535; default 4444 —
/// give each parallel guest its own port),
/// `--vnc-port` (VNC screendump listener port on 127.0.0.1; only
/// emitted for headless GL — see `QemuConfig::vnc_port`; 0 disables,
/// unset is automatic `qmp_port + 1`),
/// Loopback trust boundary (P2-16): the QMP/VNC/serial-socket
/// listeners are unauthenticated TCP on 127.0.0.1 at fixed ports —
/// any local process may drive QMP or type into the guest serial
/// console. Do not expose them beyond loopback; spawn refuses a
/// squatted port up front (bind-probe preflight, not auth),
/// `--loadvm`, `--snapshot-after-boot`, `--snapshot-before-shutdown`,
/// `--skip-install` (`fgo-test` resume mode; see
/// `QemuConfig::skip_install`), and `--no-reinstall` (`fgo-test` install
/// skip on an operator-asserted persistent disk; see
/// `QemuConfig::no_reinstall`), `--setprop KEY=VALUE` (repeatable;
/// `fgo-test` pre-launch props; see `QemuConfig::setprops`), and
/// `--launch-unity-extra ARGS` (`fgo-test` launch replacement; see
/// `QemuConfig::launch_unity_extra`), and `--ram-guard-gb N` (GiB;
/// strict host-RAM guard — refuse spawn below guest `--memory` + N GiB;
/// unset stays warn-only with a 4 GiB margin; see
/// `QemuConfig::ram_guard_gb`), and `--no-drive-taps` / `--hold-open`
/// (`fgo-test` hands-off taps / park-after-classification; see the
/// `QemuConfig` field docs).
/// Scanning starts at `args[1]` (`args[0]` is the subcommand); value flags
/// consume the following arg, and a missing or unparseable numeric value
/// leaves the current setting unchanged. Unknown flags are ignored
/// here — each subcommand parses its own additional flags afterwards.
fn parse_config_args(args: &[String], mut cfg: QemuConfig) -> QemuConfig {
    let mut i = 1;
    while i < args.len() {
        let next = args.get(i + 1);
        match args[i].as_str() {
            "--accel" => {
                if let Some(v) = next {
                    cfg.accel = v.clone();
                }
                i += 1;
            }
            "--cpu" => {
                if let Some(v) = next {
                    cfg.cpu = Some(v.clone());
                }
                i += 1;
            }
            "--machine" => {
                if let Some(v) = next {
                    cfg.machine = Some(v.clone());
                }
                i += 1;
            }
            "--memory" => {
                if let Some(v) = next {
                    cfg.memory_mb = v.parse().unwrap_or(cfg.memory_mb);
                }
                i += 1;
            }
            "--smp" => {
                if let Some(v) = next {
                    cfg.smp = v.parse().unwrap_or(cfg.smp);
                }
                i += 1;
            }
            "--qmp-port" => {
                if let Some(v) = next {
                    cfg.qmp_port = v.parse().ok().filter(|p| *p != 0).unwrap_or(cfg.qmp_port);
                }
                i += 1;
            }
            "--vnc-port" => {
                // Unlike --qmp-port, 0 is meaningful (disable the
                // automatic VNC listener; see QemuConfig::vnc_port),
                // so an explicit 0 parses to Some(0); a missing or
                // unparseable value leaves the setting unchanged.
                if let Some(v) = next {
                    if let Ok(p) = v.parse::<u16>() {
                        cfg.vnc_port = Some(p);
                    }
                }
                i += 1;
            }
            "--audio-device" => {
                if let Some(v) = next {
                    cfg.audio_device = if v == "none" { None } else { Some(v.clone()) };
                }
                i += 1;
            }
            "--audio-backend" => {
                if let Some(v) = next {
                    cfg.audio_backend = Some(v.clone());
                }
                i += 1;
            }
            "--window" => {
                // SDL window instead of headless display (interactive use;
                // screendump-driven runs stay the default).
                cfg.headless = false;
            }
            "--bridge" => {
                // Force-spawn the Rust mouse bridge (`zero-sail
                // bridge`, guest touch gestures) alongside QEMU.
                // Default is auto: windowed runs spawn it, headless
                // runs skip it (see QemuConfig::bridge / bridge_wanted).
                cfg.bridge = Some(true);
            }
            "--no-bridge" => {
                cfg.bridge = Some(false);
            }
            "--vga-device" => {
                if let Some(v) = next {
                    cfg.vga_device = Some(v.clone());
                }
                i += 1;
            }
            "--virgl" => {
                // Verified VirGL combat shape (Bliss 15 arm64, 2026-12-12
                // field log): GL VGA device + the minigbm/arcvm append
                // fragment, replacing the software-rendering extra. An
                // explicit --vga-device already on the line wins; a later
                // explicit --append (subcommand loop) replaces the whole
                // string as usual.
                if cfg.vga_device.is_none() {
                    cfg.vga_device = Some("virtio-vga-gl".to_string());
                }
                if let Some(a) = cfg.append.take() {
                    cfg.append = Some(a.replace(SW_RENDER_APPEND_EXTRA, VIRGL_APPEND_EXTRA));
                }
            }
            "--no-grab" => {
                // Deprecated no-op: the seamless-cursor shapes this
                // flag used to select (usb-tablet soft-grab;
                // show-cursor=on + click-to-grab) both drop mouse
                // button events in QEMU 11.1/11.2 Windows builds
                // (live-proven 2026-12-12), so the standard
                // `-display sdl` click-to-grab shape is always used.
                eprintln!(
                    "note: --no-grab is a deprecated no-op (QEMU 11.1/11.2 Windows SDL drops button events in seamless-cursor modes); using click-to-grab shape, Ctrl+Alt+G releases"
                );
                cfg.sdl_grab = false;
            }
            "--usb-tablet" => {
                // Experimental touch path: attach qemu-xhci +
                // usb-tablet (windowed only) so guest clicks arrive
                // as TouchEvents - FGO's battle UI ignores
                // mouse-source input. See QemuConfig::usb_tablet.
                cfg.usb_tablet = true;
            }
            "--loadvm" => {
                if let Some(v) = next {
                    cfg.loadvm = Some(v.clone());
                }
                i += 1;
            }
            "--snapshot-after-boot" => {
                if let Some(v) = next {
                    cfg.snapshot_after_boot = Some(v.clone());
                }
                i += 1;
            }
            "--snapshot-before-shutdown" => {
                if let Some(v) = next {
                    cfg.snapshot_before_shutdown = Some(v.clone());
                }
                i += 1;
            }
            "--skip-install" => {
                // fgo-test resume mode (see QemuConfig::skip_install):
                // supervisor-side only, takes no value, emits no QEMU arg.
                cfg.skip_install = true;
            }
            "--no-reinstall" => {
                // fgo-test install skip (see QemuConfig::no_reinstall):
                // supervisor-side only, takes no value, emits no QEMU arg.
                cfg.no_reinstall = true;
            }
            "--setprop" => {
                // fgo-test pre-launch props (see QemuConfig::setprops):
                // repeatable, supervisor-side only, emits no QEMU arg.
                // A malformed value (no `=` / empty key) is ignored
                // with a note, like a missing/unparseable numeric
                // above leaves its setting unchanged.
                if let Some(v) = next {
                    if v.split_once('=').is_some_and(|(k, _)| !k.is_empty()) {
                        cfg.setprops.push(v.clone());
                    } else {
                        eprintln!("note: ignoring malformed --setprop {v:?} (expected KEY=VALUE)");
                    }
                }
                i += 1;
            }
            "--launch-unity-extra" => {
                // fgo-test launch replacement (see
                // QemuConfig::launch_unity_extra): supervisor-side
                // only, emits no QEMU arg.
                if let Some(v) = next {
                    cfg.launch_unity_extra = Some(v.clone());
                }
                i += 1;
            }
            "--ram-guard-gb" => {
                // Strict host-RAM guard margin in GiB (see
                // QemuConfig::ram_guard_gb): supervisor-side only, emits
                // no QEMU arg. Unparseable/missing leaves it unchanged
                // (warn-only default), like --memory/--smp above. `0` is
                // meaningful: refuse when available RAM < guest alone.
                if let Some(v) = next {
                    if let Ok(n) = v.parse::<u64>() {
                        cfg.ram_guard_gb = Some(n);
                    }
                }
                i += 1;
            }
            "--no-drive-taps" => {
                // Hands-off user-drive mode (see QemuConfig::no_drive_taps):
                // supervisor-side only, takes no value, emits no QEMU arg.
                cfg.no_drive_taps = true;
            }
            "--hold-open" => {
                // Park after classification instead of shutting down (see
                // QemuConfig::hold_open): supervisor-side only, no value.
                cfg.hold_open = true;
            }
            _ => {}
        }
        i += 1;
    }
    cfg
}

/// Android guest profile selected by `--guest <name>`: `android-x86`
/// (default, also for any unrecognized name), `bliss` (BlissOS 15), or
/// `bliss16` (BlissOS 16). All share the direct-kernel boot layout with
/// their own `images/...` kernel/initrd/ISO/data-disk paths. The Bliss
/// profiles add the software-rendering `nomodeset HWACCEL=0` append extra
/// since the default HWC wants a real GPU; `bliss` additionally has an
/// in-system ARM bridge (no Houdini sideload needed). Prep per the usage
/// text: `zero-sail prep --guest android-x86` for android-x86,
/// `zero-sail prep --guest bliss|bliss16` for Bliss. `bliss` additionally
/// defaults `-cpu` to the enriched SSE
/// `qemu64` string in `BLISS_CPU_DEFAULT` (its in-system Houdini64 CPU-
/// feature gate); the other profiles keep the bare `qemu64` seed.
/// The `setup` wizard (`launcher`) reuses this profile for its file
/// checks, echoing `name` in the next-command line and offering
/// `prepare_command` when files are missing.
pub(crate) struct GuestProfile {
    /// Profile name as typed on `--guest` ("android-x86"/"bliss"/"bliss16").
    pub(crate) name: &'static str,
    /// Rust prep command that fetches this profile's kernel/initrd/ISO
    /// into `images/` (what `zero-sail setup` offers to run in-process;
    /// see docs/guests.md prep). Rust-only; no Python scripts
    /// remain.
    pub(crate) prepare_command: &'static str,
    /// Direct-boot kernel path (`-kernel`).
    pub(crate) kernel: PathBuf,
    /// Direct-boot initrd path (`-initrd`).
    pub(crate) initrd: PathBuf,
    /// Live ISO attached as IDE CD-ROM (`-drive ...,media=cdrom`).
    pub(crate) cdrom: PathBuf,
    /// Persistent qcow2 DATA disk (`-drive ...,if=ide,index=0`).
    pub(crate) disk: PathBuf,
    /// Extra kernel-cmdline fragment appended to the shared `append`
    /// string (empty for android-x86; software-rendering flags for Bliss).
    append_extra: &'static str,
    /// Default `-cpu` seeded into `QemuConfig` before `parse_config_args`
    /// runs (so an explicit `--cpu` overrides it wholesale): enriched SSE
    /// features for `bliss` (see `BLISS_CPU_DEFAULT`); bare `qemu64` for
    /// `android-x86` and `bliss16`, unchanged. Bliss 16's known-working
    /// TCG form passes `--accel tcg --cpu max` explicitly and its snapshot
    /// tags encode that accel/cpu tuple, so no coded default there may
    /// preempt or alter the explicit form.
    pub(crate) cpu_default: &'static str,
}

/// The Bliss profiles' software-rendering append extra, hoisted to a
/// constant so `--virgl` can replace it (see `parse_config_args`).
pub(crate) const SW_RENDER_APPEND_EXTRA: &str = " nomodeset HWACCEL=0";

/// Append fragment of the verified VirGL combat shape (Bliss 15 arm64,
/// 2026-12-12 field log in docs/optimization.md): modeset + virtio-gpu
/// DRM stack with the arcvm gralloc. `--virgl` swaps this in for
/// `SW_RENDER_APPEND_EXTRA` and defaults `-device virtio-vga-gl`.
pub(crate) const VIRGL_APPEND_EXTRA: &str = " video=1024x768 HWC=drm_minigbm GRALLOC=minigbm_arcvm";

/// Enriched default `-cpu` for `--guest bliss` (BlissOS 15): bare `qemu64`
/// lacks SSE4.1/SSE4.2/POPCNT/AES/PCLMULQDQ, and Bliss 15's in-system
/// Houdini64 dies instantly (`0xdead0000` in its translator `die()` CPU-
/// feature gate) on the first gated SIMD variant — these features are
/// load-bearing, not tuning (the arm64 bundle only reaches the download
/// with them present; bare `qemu64` never gets past UnityMain startup).
/// Deliberately no `+avx`/`+f16c`/`+xsave` (XSAVE/VEX exposure trips the
/// WHPX bug behind the `host`/`max` failures) and no `+x2apic`. Pass
/// `--cpu qemu64` explicitly to restore the bare model (e.g. for A/B
/// against the historical bare-default ARM32 experiments).
const BLISS_CPU_DEFAULT: &str = "qemu64,+ssse3,+sse4.1,+sse4.2,+popcnt,+aes,+pclmulqdq";

/// Guest names accepted by the CLI `--guest` flag (byte-identical to the
/// `GuestProfile::name` values below). Kept as one list so the rejection
/// message and the profile match can never drift.
pub(crate) const CLI_GUEST_NAMES: &[&str] = &["android-x86", "bliss", "bliss16"];

/// CLI-side validation for the first `--guest` flag: reject an unrecognized
/// name with a clear error listing the valid names instead of silently
/// booting the `android-x86` data disk on a typo (F-15). A missing `--guest`
/// is fine (the default profile applies). `guest_profile` keeps its
/// programmatic fallback for internal callers/tests; this check is the
/// fail-closed gate used by the boot subcommands.
pub(crate) fn check_guest_arg(args: &[String]) -> Result<(), String> {
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--guest" {
            if let Some(v) = args.get(i + 1) {
                if !CLI_GUEST_NAMES.contains(&v.as_str()) {
                    return Err(format!(
                        "unknown --guest value '{v}' (valid names: {})",
                        CLI_GUEST_NAMES.join(", ")
                    ));
                }
            }
            break;
        }
        i += 1;
    }
    Ok(())
}

/// Resolve the `--guest` profile: the first `--guest` flag wins; missing
/// or unrecognized values fall back to the `android-x86` profile (the
/// programmatic fallback; the CLI rejects unknown names via
/// `check_guest_arg` before reaching here).
pub(crate) fn guest_profile(args: &[String]) -> GuestProfile {
    let mut name = "android-x86";
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--guest" {
            if let Some(v) = args.get(i + 1) {
                name = match v.as_str() {
                    "bliss" => "bliss",
                    "bliss16" => "bliss16",
                    _ => "android-x86",
                };
            }
            break;
        }
        i += 1;
    }
    match name {
        "bliss16" => GuestProfile {
            name: "bliss16",
            prepare_command: "zero-sail prep --guest bliss16",
            kernel: PathBuf::from("images/bliss16/kernel"),
            initrd: PathBuf::from("images/bliss16/initrd.img"),
            cdrom: PathBuf::from("images/bliss16-v16.9.7.iso"),
            disk: PathBuf::from("images/bliss16-data.qcow2"),
            append_extra: SW_RENDER_APPEND_EXTRA,
            cpu_default: "qemu64",
        },
        "bliss" => GuestProfile {
            name: "bliss",
            prepare_command: "zero-sail prep --guest bliss",
            kernel: PathBuf::from("images/bliss/kernel"),
            initrd: PathBuf::from("images/bliss/initrd.img"),
            cdrom: PathBuf::from("images/bliss-v15.9.2.iso"),
            disk: PathBuf::from("images/bliss-data.qcow2"),
            append_extra: SW_RENDER_APPEND_EXTRA,
            cpu_default: BLISS_CPU_DEFAULT,
        },
        _ => GuestProfile {
            name: "android-x86",
            prepare_command: "zero-sail prep --guest android-x86",
            kernel: PathBuf::from("images/android-x86/kernel"),
            initrd: PathBuf::from("images/android-x86/initrd.img"),
            cdrom: PathBuf::from("images/android-x86_64-9.0-r2.iso"),
            disk: PathBuf::from("images/android-data.qcow2"),
            append_extra: "",
            cpu_default: "qemu64",
        },
    }
}

/// Default guest RAM for `fgo-test` (MB): lowered from 8192 on
/// `memsample` battle evidence (two attack-driven battle windows at
/// 6144 MB: min MemAvailable 3.30 GiB, zero swap-out/LMK; see
/// `docs/guests.md`). `--memory` still overrides it wholesale.
const FGO_TEST_DEFAULT_MEMORY_MB: u32 = 6144;

/// The per-profile base `QemuConfig` shared by the Android boot paths
/// (`boot-android`, `fgo-test`) and the interactive launcher: direct
/// kernel boot of the profile's kernel/initrd with the ISO as CD-ROM
/// and the profile data disk, a bidirectional serial socket on 7777
/// (guest serial mirrored to `images/android-boot.log`), adb hostfwd
/// on 5555, virtio-net, and the intel-hda sound device Android's audio
/// HAL needs (see `QemuConfig::audio_device`). `memory_mb` is the one
/// field the callers differ on (`boot-android` 4096, `fgo-test`
/// [`FGO_TEST_DEFAULT_MEMORY_MB`]; the launcher takes it from the
/// persisted settings).
pub(crate) fn profile_base_config(prof: &GuestProfile, memory_mb: u32) -> QemuConfig {
    QemuConfig {
        accel: probe::recommended_accel_only(),
        memory_mb,
        smp: 4,
        machine: Some("q35".to_string()),
        // Profile default cpu: bare qemu64, or the enriched SSE qemu64
        // for bliss (see boot-android / BLISS_CPU_DEFAULT); host/max
        // trip the WHPX XSAVE bug there. --cpu overrides.
        cpu: Some(prof.cpu_default.to_string()),
        kernel: Some(prof.kernel.clone()),
        initrd: Some(prof.initrd.clone()),
        append: Some(format!(
            "root=/dev/ram0 console=ttyS0,115200 loglevel=7 SETUPWIZARD=0 DATA=/dev/sda1{}",
            prof.append_extra
        )),
        serial_log: Some(PathBuf::from("images/android-boot.log")),
        serial_socket_port: Some(7777),
        cdrom: Some(prof.cdrom.clone()),
        disk: Some(prof.disk.clone()),
        adb_hostfwd_port: Some(5555),
        net_device: Some("virtio-net-pci".to_string()),
        // Guest audio output: without a sound device the Android audio
        // HAL has no output and AudioManager's
        // PROPERTY_OUTPUT_SAMPLE_RATE is null (crashes FGO/CRIWARE).
        audio_device: Some("intel-hda".to_string()),
        ..QemuConfig::default()
    }
}

/// Visibility note for an enriched profile cpu default: `Some(_)` iff
/// the resolved config still carries the profile default and that
/// default deviates from the legacy bare `qemu64` seed (today: only
/// `bliss`). The supervisor's launching step already prints the
/// resolved cpu verbatim in the run summary; this names *why* it is
/// enriched before spawn, and stays silent when `--cpu` overrode it
/// wholesale (or for the bare-default profiles). Pure (returns the
/// note) so tests can pin both directions.
fn enriched_cpu_default_note(cfg: &QemuConfig, prof: &GuestProfile) -> Option<String> {
    if prof.cpu_default == "qemu64" {
        return None;
    }
    if cfg.cpu.as_deref() != Some(prof.cpu_default) {
        return None;
    }
    Some(format!(
        "note: guest profile default cpu {} applies (enriched qemu64 for \
         Bliss 15 Houdini64; pass --cpu C to override wholesale)",
        prof.cpu_default
    ))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(|s| s.as_str()).unwrap_or("probe");

    match cmd {
        "probe" => {
            let report = probe::run();
            if args.iter().any(|a| a == "--json") {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).expect("report serializes")
                );
            } else {
                probe::print_human(&report);
            }
            ExitCode::SUCCESS
        }
        "check-qemu" => match supervisor::locate_qemu() {
            Some(info) => {
                println!("Found QEMU: {}", info.path.display());
                println!("{}", info.version_line);
                ExitCode::SUCCESS
            }
            None => {
                eprintln!("qemu-system-x86_64 not found.");
                eprintln!("Install QEMU:");
                eprintln!("  Windows : https://www.qemu.org/download/#windows (add C:\\Program Files\\qemu to PATH, or set ZERO_SAIL_QEMU)");
                eprintln!("  Linux   : apt install qemu-system-x86");
                eprintln!("  macOS   : brew install qemu");
                ExitCode::FAILURE
            }
        },
        "plan" => {
            let cfg = parse_config_args(
                &args,
                QemuConfig {
                    accel: probe::recommended_accel_only(),
                    ..QemuConfig::default()
                },
            );
            let binary = supervisor::locate_qemu()
                .map(|info| info.path)
                .unwrap_or_else(|| PathBuf::from("qemu-system-x86_64"));
            println!(
                "{}",
                supervisor::render_command_line(&binary, &cfg.build_args())
            );
            println!(
                "(dry run — nothing was started; use `smoke` or `boot-linux` to actually run QEMU)"
            );
            ExitCode::SUCCESS
        }
        "smoke" => {
            let cfg = parse_config_args(
                &args,
                QemuConfig {
                    accel: probe::recommended_accel_only(),
                    ..QemuConfig::default()
                },
            );
            match supervisor::run_smoke(&cfg) {
                Ok(summary) => {
                    println!("{summary}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("smoke FAILED: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        "boot-linux" => {
            let mut cfg = QemuConfig {
                accel: probe::recommended_accel_only(),
                memory_mb: 1024,
                smp: 1,
                no_reboot: true,
                kernel: Some(PathBuf::from("images/vmlinuz-virt")),
                initrd: Some(PathBuf::from("images/initramfs-busybox.cpio.gz")),
                append: Some(
                    "console=ttyS0,115200 earlyprintk=serial,ttyS0,115200 panic=-1 loglevel=7"
                        .to_string(),
                ),
                serial_log: Some(PathBuf::from("images/linux-boot.log")),
                ..QemuConfig::default()
            };
            cfg = parse_config_args(&args, cfg);
            let mut timeout_secs: u64 = 60;
            let mut i = 1;
            while i < args.len() {
                let next = args.get(i + 1);
                match args[i].as_str() {
                    "--timeout" => {
                        if let Some(v) = next {
                            timeout_secs = v.parse().unwrap_or(timeout_secs);
                        }
                        i += 1;
                    }
                    "--kernel" => {
                        if let Some(v) = next {
                            cfg.kernel = Some(PathBuf::from(v));
                        }
                        i += 1;
                    }
                    "--initrd" => {
                        if let Some(v) = next {
                            cfg.initrd = Some(PathBuf::from(v));
                        }
                        i += 1;
                    }
                    "--serial-log" => {
                        if let Some(v) = next {
                            cfg.serial_log = Some(PathBuf::from(v));
                        }
                        i += 1;
                    }
                    "--append" => {
                        if let Some(v) = next {
                            cfg.append = Some(v.clone());
                        }
                        i += 1;
                    }
                    _ => {}
                }
                i += 1;
            }
            match supervisor::run_linux_boot(&cfg, std::time::Duration::from_secs(timeout_secs)) {
                Ok(summary) => {
                    println!("{summary}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("boot-linux FAILED: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        "boot-android" => {
            if let Err(e) = check_guest_arg(&args) {
                eprintln!("{e}");
                return ExitCode::FAILURE;
            }
            let prof = guest_profile(&args);
            let mut cfg = profile_base_config(&prof, 4096);
            cfg = parse_config_args(&args, cfg);
            if let Some(note) = enriched_cpu_default_note(&cfg, &prof) {
                eprintln!("{note}");
            }
            let mut timeout_secs: u64 = 180;
            let mut screendump = PathBuf::from("images/android-boot.png");
            let mut i = 1;
            while i < args.len() {
                let next = args.get(i + 1);
                match args[i].as_str() {
                    "--timeout" => {
                        if let Some(v) = next {
                            timeout_secs = v.parse().unwrap_or(timeout_secs);
                        }
                        i += 1;
                    }
                    "--kernel" => {
                        if let Some(v) = next {
                            cfg.kernel = Some(PathBuf::from(v));
                        }
                        i += 1;
                    }
                    "--initrd" => {
                        if let Some(v) = next {
                            cfg.initrd = Some(PathBuf::from(v));
                        }
                        i += 1;
                    }
                    "--cdrom" => {
                        if let Some(v) = next {
                            cfg.cdrom = Some(PathBuf::from(v));
                        }
                        i += 1;
                    }
                    "--disk" => {
                        if let Some(v) = next {
                            cfg.disk = Some(PathBuf::from(v));
                        }
                        i += 1;
                    }
                    "--serial-log" => {
                        if let Some(v) = next {
                            cfg.serial_log = Some(PathBuf::from(v));
                        }
                        i += 1;
                    }
                    "--serial-port" => {
                        if let Some(v) = next {
                            cfg.serial_socket_port = v.parse().ok().filter(|p| *p != 0);
                        }
                        i += 1;
                    }
                    "--screendump" => {
                        if let Some(v) = next {
                            screendump = PathBuf::from(v);
                        }
                        i += 1;
                    }
                    "--append" => {
                        if let Some(v) = next {
                            cfg.append = Some(v.clone());
                        }
                        i += 1;
                    }
                    "--adb-port" => {
                        if let Some(v) = next {
                            cfg.adb_hostfwd_port = v.parse().ok();
                        }
                        i += 1;
                    }
                    "--net-device" => {
                        if let Some(v) = next {
                            cfg.net_device = Some(v.clone());
                        }
                        i += 1;
                    }
                    _ => {}
                }
                i += 1;
            }
            match supervisor::run_android_boot(
                &cfg,
                std::time::Duration::from_secs(timeout_secs),
                &screendump,
            ) {
                Ok(summary) => {
                    println!("{summary}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("boot-android FAILED: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        "fgo-test" => {
            if let Err(e) = check_guest_arg(&args) {
                eprintln!("{e}");
                return ExitCode::FAILURE;
            }
            let prof = guest_profile(&args);
            let mut cfg = profile_base_config(&prof, FGO_TEST_DEFAULT_MEMORY_MB);
            cfg = parse_config_args(&args, cfg);
            if let Some(note) = enriched_cpu_default_note(&cfg, &prof) {
                eprintln!("{note}");
            }
            let mut timeout_secs: u64 = 180;
            let mut late_rounds: u32 = 8;
            let mut apk_dir = PathBuf::from("images/fgo/armeabi_v7a");
            let mut screendump_dir = PathBuf::from("images/fgo-test");
            let mut i = 1;
            while i < args.len() {
                let next = args.get(i + 1);
                match args[i].as_str() {
                    "--timeout" => {
                        if let Some(v) = next {
                            timeout_secs = v.parse().unwrap_or(timeout_secs);
                        }
                        i += 1;
                    }
                    "--apk-dir" => {
                        if let Some(v) = next {
                            apk_dir = PathBuf::from(v);
                        }
                        i += 1;
                    }
                    "--screendump-dir" => {
                        if let Some(v) = next {
                            screendump_dir = PathBuf::from(v);
                        }
                        i += 1;
                    }
                    "--rounds" => {
                        if let Some(v) = next {
                            late_rounds = v.parse().unwrap_or(late_rounds);
                        }
                        i += 1;
                    }
                    "--kernel" => {
                        if let Some(v) = next {
                            cfg.kernel = Some(PathBuf::from(v));
                        }
                        i += 1;
                    }
                    "--initrd" => {
                        if let Some(v) = next {
                            cfg.initrd = Some(PathBuf::from(v));
                        }
                        i += 1;
                    }
                    "--cdrom" => {
                        if let Some(v) = next {
                            cfg.cdrom = Some(PathBuf::from(v));
                        }
                        i += 1;
                    }
                    "--disk" => {
                        if let Some(v) = next {
                            cfg.disk = Some(PathBuf::from(v));
                        }
                        i += 1;
                    }
                    "--serial-log" => {
                        if let Some(v) = next {
                            cfg.serial_log = Some(PathBuf::from(v));
                        }
                        i += 1;
                    }
                    "--serial-port" => {
                        if let Some(v) = next {
                            cfg.serial_socket_port = v.parse().ok().filter(|p| *p != 0);
                        }
                        i += 1;
                    }
                    "--append" => {
                        if let Some(v) = next {
                            cfg.append = Some(v.clone());
                        }
                        i += 1;
                    }
                    "--adb-port" => {
                        if let Some(v) = next {
                            cfg.adb_hostfwd_port = v.parse().ok();
                        }
                        i += 1;
                    }
                    "--net-device" => {
                        if let Some(v) = next {
                            cfg.net_device = Some(v.clone());
                        }
                        i += 1;
                    }
                    _ => {}
                }
                i += 1;
            }
            // Gather split APKs: base APK first, then config splits by name.
            let mut apk_paths: Vec<PathBuf> = Vec::new();
            match std::fs::read_dir(&apk_dir) {
                Ok(entries) => {
                    for e in entries.flatten() {
                        let p = e.path();
                        if p.extension().map(|x| x == "apk").unwrap_or(false) {
                            apk_paths.push(p);
                        }
                    }
                }
                Err(e) => {
                    if cfg.skip_install || cfg.no_reinstall {
                        // Resume/no-reinstall modes never install from the
                        // APKs; a missing/unreadable apk-dir must not fail
                        // the run pre-spawn.
                        eprintln!(
                            "note: --skip-install/--no-reinstall ignores apk dir {} ({e})",
                            apk_dir.display()
                        );
                    } else {
                        eprintln!(
                            "fgo-test FAILED: cannot read apk dir {}: {e}",
                            apk_dir.display()
                        );
                        return ExitCode::FAILURE;
                    }
                }
            }
            apk_paths.sort_by(|a, b| {
                let rank = |p: &PathBuf| {
                    if p.file_name()
                        .map(|n| n == "com.aniplex.fategrandorder.apk")
                        .unwrap_or(false)
                    {
                        0
                    } else {
                        1
                    }
                };
                rank(a).cmp(&rank(b)).then_with(|| a.cmp(b))
            });
            match supervisor::run_fgo_test(
                &cfg,
                std::time::Duration::from_secs(timeout_secs),
                &apk_paths,
                &screendump_dir,
                late_rounds,
            ) {
                Ok(summary) => {
                    println!("{summary}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("fgo-test FAILED: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        "bridge" => bridge::run(&args),
        "input-probe" => input_probe::run(&args),
        "fps-overlay" => fps_overlay::run(&args),
        "prep" => prep::run_prep(&args),
        "image" => image::run_image(&args[1..]),
        "setup" => launcher::run_setup(&args),
        "checkpoint" => launcher::run_checkpoint(&args),
        "disk" => disk::run_disk(&args),
        "play" => tui::run_play(&args),
        "gui" => gui::run_gui(&args),
        "update" => update::run_update(&args),
        "measure-fps" => host_tools::measure_fps::run(&args),
        "watch-boot" => host_tools::watch_boot::run(&args),
        "parse-anim" => host_tools::parse_anim::run(&args),
        "attribute-pcdump" => host_tools::attribute_pcdump::run(&args),
        "memsample" => memsample::run(&args),
        "help" | "-h" | "--help" => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("unknown subcommand: {other}\n\n{USAGE}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn audio_backend_parses() {
        let cfg = parse_config_args(
            &argv(&["boot-android", "--audio-backend", "none"]),
            QemuConfig::default(),
        );
        assert_eq!(cfg.audio_backend.as_deref(), Some("none"));
        let cfg = parse_config_args(&argv(&["boot-android"]), QemuConfig::default());
        assert_eq!(cfg.audio_backend, None);
    }

    #[test]
    fn virgl_flag_sets_shape_and_respects_overrides() {
        // Bliss-style base: software-rendering extra in the append.
        let base = || {
            QemuConfig {
                append: Some(format!(
                    "root=/dev/ram0 console=ttyS0,115200 loglevel=7 SETUPWIZARD=0 DATA=/dev/sda1{SW_RENDER_APPEND_EXTRA}"
                )),
                ..QemuConfig::default()
            }
        };
        let cfg = parse_config_args(&argv(&["fgo-test", "--virgl"]), base());
        assert_eq!(cfg.vga_device.as_deref(), Some("virtio-vga-gl"));
        let a = cfg.append.unwrap();
        assert!(
            a.contains("video=1024x768 HWC=drm_minigbm GRALLOC=minigbm_arcvm"),
            "{a}"
        );
        assert!(!a.contains("nomodeset"), "{a}");
        // An explicit --vga-device already on the line wins.
        let cfg = parse_config_args(
            &argv(&["fgo-test", "--vga-device", "virtio-vga", "--virgl"]),
            base(),
        );
        assert_eq!(cfg.vga_device.as_deref(), Some("virtio-vga"));
        // No software-rendering extra to replace (android-x86 shape): the
        // append stays untouched and the device is still set.
        let plain = QemuConfig {
            append: Some("root=/dev/ram0 DATA=/dev/sda1".to_string()),
            ..QemuConfig::default()
        };
        let cfg = parse_config_args(&argv(&["boot-android", "--virgl"]), plain);
        assert_eq!(cfg.vga_device.as_deref(), Some("virtio-vga-gl"));
        assert_eq!(cfg.append.as_deref(), Some("root=/dev/ram0 DATA=/dev/sda1"));
    }

    #[test]
    fn skip_install_parses_in_any_position() {
        for a in [
            vec!["fgo-test", "--skip-install", "--loadvm", "tag1"],
            vec!["fgo-test", "--loadvm", "tag1", "--skip-install"],
            vec!["fgo-test", "--guest", "bliss16", "--skip-install"],
        ] {
            let cfg = parse_config_args(&argv(&a), QemuConfig::default());
            assert!(cfg.skip_install, "argv: {a:?}");
        }
        let cfg = parse_config_args(
            &argv(&["fgo-test", "--loadvm", "tag1"]),
            QemuConfig::default(),
        );
        assert!(!cfg.skip_install);
        assert_eq!(cfg.loadvm.as_deref(), Some("tag1"));
    }

    #[test]
    fn no_reinstall_parses_in_any_position() {
        for a in [
            vec!["fgo-test", "--no-reinstall"],
            vec!["fgo-test", "--guest", "bliss", "--no-reinstall"],
            vec!["fgo-test", "--no-reinstall", "--loadvm", "tag1"],
        ] {
            let cfg = parse_config_args(&argv(&a), QemuConfig::default());
            assert!(cfg.no_reinstall, "argv: {a:?}");
            assert!(!cfg.skip_install, "argv: {a:?}");
        }
        let cfg = parse_config_args(&argv(&["fgo-test"]), QemuConfig::default());
        assert!(!cfg.no_reinstall);
    }

    #[test]
    fn no_drive_taps_and_hold_open_parse_in_any_position() {
        for a in [
            vec!["fgo-test", "--no-drive-taps", "--hold-open"],
            vec!["fgo-test", "--hold-open", "--window", "--no-drive-taps"],
            vec![
                "fgo-test",
                "--guest",
                "bliss",
                "--hold-open",
                "--no-drive-taps",
            ],
        ] {
            let cfg = parse_config_args(&argv(&a), QemuConfig::default());
            assert!(cfg.no_drive_taps, "argv: {a:?}");
            assert!(cfg.hold_open, "argv: {a:?}");
        }
        let cfg = parse_config_args(&argv(&["fgo-test"]), QemuConfig::default());
        assert!(!cfg.no_drive_taps);
        assert!(!cfg.hold_open);
    }

    #[test]
    fn bridge_flags_parse_in_any_position() {
        for a in [
            vec!["fgo-test", "--bridge"],
            vec!["fgo-test", "--window", "--bridge"],
            vec!["fgo-test", "--hold-open", "--bridge", "--window"],
        ] {
            let cfg = parse_config_args(&argv(&a), QemuConfig::default());
            assert_eq!(cfg.bridge, Some(true), "argv: {a:?}");
        }
        for a in [
            vec!["fgo-test", "--no-bridge"],
            vec!["fgo-test", "--window", "--no-bridge"],
        ] {
            let cfg = parse_config_args(&argv(&a), QemuConfig::default());
            assert_eq!(cfg.bridge, Some(false), "argv: {a:?}");
        }
        let cfg = parse_config_args(&argv(&["fgo-test", "--window"]), QemuConfig::default());
        assert_eq!(cfg.bridge, None, "default is auto (windowed => on)");
    }

    #[test]
    fn setprop_and_launch_unity_extra_parse() {
        let cfg = parse_config_args(
            &argv(&[
                "fgo-test",
                "--setprop",
                "debug.example=1",
                "--launch-unity-extra",
                "-foo bar",
                "--setprop",
                "debug.other=two",
            ]),
            QemuConfig::default(),
        );
        assert_eq!(
            cfg.setprops,
            vec!["debug.example=1".to_string(), "debug.other=two".to_string()]
        );
        assert_eq!(cfg.launch_unity_extra.as_deref(), Some("-foo bar"));
        // Malformed (no `=` / empty key) and missing values are ignored,
        // leaving the settings unchanged (no exit).
        let cfg = parse_config_args(
            &argv(&[
                "fgo-test",
                "--setprop",
                "no-equals",
                "--setprop",
                "=value",
                "--setprop",
            ]),
            QemuConfig::default(),
        );
        assert!(cfg.setprops.is_empty());
        assert_eq!(cfg.launch_unity_extra, None);
        let cfg = parse_config_args(
            &argv(&["fgo-test", "--launch-unity-extra"]),
            QemuConfig::default(),
        );
        assert_eq!(cfg.launch_unity_extra, None);
    }

    #[test]
    fn qmp_port_parses_and_defaults() {
        let cfg = parse_config_args(
            &argv(&["plan", "--qmp-port", "4445"]),
            QemuConfig::default(),
        );
        assert_eq!(cfg.qmp_port, 4445);
        for a in [
            argv(&["plan"]),
            argv(&["plan", "--qmp-port"]),
            argv(&["plan", "--qmp-port", "0"]),
            argv(&["plan", "--qmp-port", "70000"]),
            argv(&["plan", "--qmp-port", "abc"]),
        ] {
            let cfg = parse_config_args(&a, QemuConfig::default());
            assert_eq!(cfg.qmp_port, 4444, "argv: {a:?}");
        }
    }

    #[test]
    fn vnc_port_parses_and_defaults() {
        // Unset: automatic derivation (None in the config).
        let cfg = parse_config_args(&argv(&["plan"]), QemuConfig::default());
        assert_eq!(cfg.vnc_port, None);
        // Explicit port, and explicit 0 = disable (Some(0) != None).
        let cfg = parse_config_args(
            &argv(&["plan", "--vnc-port", "5901"]),
            QemuConfig::default(),
        );
        assert_eq!(cfg.vnc_port, Some(5901));
        let cfg = parse_config_args(&argv(&["plan", "--vnc-port", "0"]), QemuConfig::default());
        assert_eq!(cfg.vnc_port, Some(0));
        // Missing/unparseable values leave the setting unchanged.
        for a in [
            argv(&["plan", "--vnc-port"]),
            argv(&["plan", "--vnc-port", "70000"]),
            argv(&["plan", "--vnc-port", "abc"]),
        ] {
            let cfg = parse_config_args(&a, QemuConfig::default());
            assert_eq!(cfg.vnc_port, None, "argv: {a:?}");
        }
    }

    #[test]
    fn ram_guard_gb_parses_and_defaults() {
        // Default off (warn-only).
        let cfg = parse_config_args(&argv(&["smoke"]), QemuConfig::default());
        assert_eq!(cfg.ram_guard_gb, None);
        // Valid values, including 0 (strict: available must cover guest alone).
        for (v, expected) in [("4", Some(4)), ("0", Some(0)), ("1000000", Some(1000000))] {
            let cfg = parse_config_args(
                &argv(&["smoke", "--ram-guard-gb", v]),
                QemuConfig::default(),
            );
            assert_eq!(cfg.ram_guard_gb, expected, "--ram-guard-gb {v}");
        }
        // Missing/unparseable/negative values leave it unset (no exit),
        // like the other numeric value flags.
        for a in [
            argv(&["smoke", "--ram-guard-gb"]),
            argv(&["smoke", "--ram-guard-gb", "abc"]),
            argv(&["smoke", "--ram-guard-gb", "-1"]),
            argv(&["smoke", "--ram-guard-gb", "4.5"]),
        ] {
            let cfg = parse_config_args(&a, QemuConfig::default());
            assert_eq!(cfg.ram_guard_gb, None, "argv: {a:?}");
        }
        // Position-independent and shared across subcommands (plan parses
        // it too, but never spawns so it never refuses).
        let cfg = parse_config_args(
            &argv(&["plan", "--memory", "8192", "--ram-guard-gb", "8"]),
            QemuConfig::default(),
        );
        assert_eq!(cfg.ram_guard_gb, Some(8));
        assert_eq!(cfg.memory_mb, 8192);
    }

    #[test]
    fn fgo_test_default_memory_is_6144_and_memory_flag_wins() {
        // Pinned default (lowered from 8192 on memsample battle
        // evidence): replicate the fgo-test seeding, then confirm
        // parse_config_args keeps it bare and --memory overrides.
        assert_eq!(FGO_TEST_DEFAULT_MEMORY_MB, 6144);
        let prof = guest_profile(&argv(&["fgo-test", "--guest", "bliss16"]));
        let seeded = || profile_base_config(&prof, FGO_TEST_DEFAULT_MEMORY_MB);
        assert_eq!(seeded().memory_mb, 6144);
        let cfg = parse_config_args(&argv(&["fgo-test"]), seeded());
        assert_eq!(cfg.memory_mb, 6144);
        let cfg = parse_config_args(&argv(&["fgo-test", "--memory", "8192"]), seeded());
        assert_eq!(cfg.memory_mb, 8192);
        // boot-android keeps its own 4096 seed (unchanged).
        let prof = guest_profile(&argv(&["boot-android"]));
        assert_eq!(profile_base_config(&prof, 4096).memory_mb, 4096);
    }

    #[test]
    fn guest_cpu_defaults_are_bliss_scoped() {
        // Bliss (15) is the only profile whose default deviates from the
        // legacy bare qemu64 seed, and it carries exactly the enriched
        // Houdini64-required features — no XSAVE/VEX exposure.
        let bliss = guest_profile(&argv(&["boot-android", "--guest", "bliss"]));
        assert_eq!(
            bliss.cpu_default,
            "qemu64,+ssse3,+sse4.1,+sse4.2,+popcnt,+aes,+pclmulqdq"
        );
        assert_eq!(bliss.cpu_default, BLISS_CPU_DEFAULT);
        for feat in [
            "+ssse3",
            "+sse4.1",
            "+sse4.2",
            "+popcnt",
            "+aes",
            "+pclmulqdq",
        ] {
            assert!(bliss.cpu_default.contains(feat), "missing {feat}");
        }
        for feat in ["+avx", "+f16c", "+xsave", "+xsaveopt", "+x2apic"] {
            assert!(!bliss.cpu_default.contains(feat), "unexpected {feat}");
        }
        // bliss16 and android-x86 (incl. unrecognized/missing --guest)
        // keep the bare qemu64 seed byte-identically: bliss16 snapshot
        // runs pass --accel tcg --cpu max explicitly (see override case).
        for a in [
            vec!["boot-android", "--guest", "bliss16"],
            vec!["fgo-test", "--guest", "bliss16", "--accel", "tcg"],
            vec!["boot-android"],
            vec!["boot-android", "--guest", "bogus"],
        ] {
            assert_eq!(
                guest_profile(&argv(&a)).cpu_default,
                "qemu64",
                "argv: {a:?}"
            );
        }
    }

    #[test]
    fn guest_cpu_default_seeds_and_cpu_override_wins() {
        // Replicate the boot-android/fgo-test seeding: profile default
        // first, then parse_config_args (--cpu replaces it wholesale).
        let seeded = |a: &[&str]| {
            let prof = guest_profile(&argv(a));
            let cfg = QemuConfig {
                cpu: Some(prof.cpu_default.to_string()),
                ..QemuConfig::default()
            };
            parse_config_args(&argv(a), cfg)
        };
        // Bliss, no --cpu: enriched default reaches the QEMU args.
        let cfg = seeded(&["fgo-test", "--guest", "bliss"]);
        assert_eq!(cfg.cpu.as_deref(), Some(BLISS_CPU_DEFAULT));
        assert!(
            cfg.build_args()
                .join(" ")
                .contains(&format!("-cpu {}", BLISS_CPU_DEFAULT)),
            "args: {}",
            cfg.build_args().join(" ")
        );
        // Bliss, explicit --cpu: wholesale override, bare included (the
        // historical ARM32/VA experiments remain reproducible this way).
        for v in ["qemu64", "max"] {
            let cfg = seeded(&["fgo-test", "--guest", "bliss", "--cpu", v]);
            assert_eq!(cfg.cpu.as_deref(), Some(v), "--cpu {v}");
        }
        // bliss16 TCG snapshot tuple: explicit max preserved untouched.
        let cfg = seeded(&[
            "boot-android",
            "--guest",
            "bliss16",
            "--accel",
            "tcg",
            "--cpu",
            "max",
        ]);
        assert_eq!(cfg.cpu.as_deref(), Some("max"));
        assert_eq!(cfg.accel, "tcg");
        // bliss16/android-x86, no --cpu: legacy bare seed unchanged.
        for a in [
            vec!["boot-android", "--guest", "bliss16"],
            vec!["boot-android"],
            vec!["fgo-test"],
        ] {
            assert_eq!(seeded(&a).cpu.as_deref(), Some("qemu64"), "argv: {a:?}");
        }
    }

    #[test]
    fn usage_lists_setup_and_checkpoint() {
        // Phase 5 first-run UX: the usage text must carry both new
        // subcommands (setup wizard + checkpoint save/list/restore/delete)
        // and their --help entries.
        assert!(USAGE.contains("zero-sail setup"));
        assert!(USAGE.contains("zero-sail checkpoint save"));
        assert!(USAGE.contains("zero-sail checkpoint list"));
        assert!(USAGE.contains("zero-sail checkpoint restore"));
        assert!(USAGE.contains("zero-sail checkpoint delete"));
        assert!(USAGE.contains("zero-sail checkpoint --help"));
        assert!(USAGE.contains("zero-sail setup --help"));
    }

    #[test]
    fn usage_lists_gui_launcher() {
        // The additive GUI subcommand must stay discoverable in `help`
        // alongside `play` (the TUI it shares its settings with).
        assert!(USAGE.contains("zero-sail gui"));
        assert!(USAGE.contains("zero-sail play"));
    }

    #[test]
    fn usage_lists_self_update() {
        // `update` is a top-level subcommand with its own documented
        // --check exit codes; `--skip-prerelease` is the opt-out flag.
        assert!(USAGE.contains("zero-sail update [--check] [--skip-prerelease]"));
        assert!(USAGE.contains("exits 0 when up to date, 1 when an update"));
    }

    #[test]
    fn usage_lists_memsample() {
        // The read-only RAM sampler must stay discoverable in `help`
        // with its JSONL default and bounded-window flags.
        assert!(USAGE.contains("zero-sail memsample [--secs S] [--interval S]"));
        assert!(USAGE.contains("target/memsample.jsonl"));
        assert!(USAGE.contains("--dumpsys"));
    }

    #[test]
    fn guest_profile_names_match_profile_flags() {
        // launcher's setup/checkpoint layers validate against these
        // exact names; keep them byte-identical to the --guest values.
        let names = |g: &str| guest_profile(&argv(&["setup", "--guest", g])).name;
        assert_eq!(names("android-x86"), "android-x86");
        assert_eq!(names("bliss"), "bliss");
        assert_eq!(names("bliss16"), "bliss16");
        // Unrecognized still resolves (fallback) to the android-x86 name.
        assert_eq!(names("bogus"), "android-x86");
    }

    #[test]
    fn cli_guest_check_rejects_unknown_names_and_lists_valid_ones() {
        // The CLI gate fails closed on a typo; the profile helper above keeps
        // its programmatic fallback for internal callers.
        for bad in ["bogus", "blis", "android", ""] {
            let err = check_guest_arg(&argv(&["boot-android", "--guest", bad])).unwrap_err();
            assert!(err.contains(bad), "bad: {bad:?}, err: {err}");
            assert!(err.contains("unknown --guest"), "bad: {bad:?}, err: {err}");
            for name in CLI_GUEST_NAMES {
                assert!(err.contains(name), "err must list {name}: {err}");
            }
        }
        for good in CLI_GUEST_NAMES {
            check_guest_arg(&argv(&["fgo-test", "--guest", good])).unwrap();
            check_guest_arg(&argv(&["boot-android", "--guest", good])).unwrap();
        }
        // Missing --guest and a first valid --guest (later ones ignored).
        check_guest_arg(&argv(&["boot-android"])).unwrap();
        check_guest_arg(&argv(&["fgo-test", "--guest", "bliss", "--guest", "bogus"])).unwrap();
    }

    #[test]
    fn enriched_cpu_note_only_when_bliss_default_applies() {
        let seeded = |a: &[&str]| {
            let prof = guest_profile(&argv(a));
            let cfg = QemuConfig {
                cpu: Some(prof.cpu_default.to_string()),
                ..QemuConfig::default()
            };
            let cfg = parse_config_args(&argv(a), cfg);
            (cfg, prof)
        };
        // Bliss default applies: note names the enriched cpu.
        let (cfg, prof) = seeded(&["boot-android", "--guest", "bliss"]);
        let note = enriched_cpu_default_note(&cfg, &prof).expect("bliss default note");
        assert!(note.contains(BLISS_CPU_DEFAULT), "note: {note}");
        // Explicit --cpu on bliss: override wins, note silent.
        let (cfg, prof) = seeded(&["fgo-test", "--guest", "bliss", "--cpu", "qemu64"]);
        assert_eq!(enriched_cpu_default_note(&cfg, &prof), None);
        // Other profiles never note (bare default, incl. bliss16/max).
        for a in [
            vec!["boot-android", "--guest", "bliss16", "--cpu", "max"],
            vec!["boot-android"],
        ] {
            let (cfg, prof) = seeded(&a);
            assert_eq!(enriched_cpu_default_note(&cfg, &prof), None, "argv: {a:?}");
        }
    }
}
