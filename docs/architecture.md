# Architecture

Rust supervisor/launcher. `src/main.rs`: CLI parsing and `QemuConfig`. `src/supervisor.rs`: locates QEMU/`adb`, spawns QEMU, drives the guest via QMP, serial socket, and adb. `src/probe.rs`: default accel in the run path, plus the `probe` subcommand (OS/arch, CPU, memory, disks). Results: [README](../README.md) and [results.md](results.md). This page covers code, not guest outcomes.

> [!WARNING]
> Project work is paused as of 2026-12-13. This page documents the code as built, not planned or in-progress work.

```text
CLI (src/main.rs)
  -> probe::recommended_accel_only()   (default --accel, overridable)
  -> QemuConfig { .. } + parse_config_args()
  -> supervisor::AndroidSession / run_*()
       -> spawn_qemu()        QEMU process (stdio inherited, or piped+forwarded on Windows)
       -> QmpClient           QMP over TCP 127.0.0.1:4444 (screendump, savevm, quit)
       -> SerialLink          guest console over TCP socket (default 7777)
       -> adb (-s 127.0.0.1:<adb-port>)   shell, install, logcat, push/pull
```

## CLI (`src/main.rs`)

- No subcommand runs `probe`.
- Subcommands: `probe [--json]`, `check-qemu`, `plan`, `smoke`, `boot-linux`, `boot-android`, `fgo-test`, `prep`, `setup`, `checkpoint`, `disk`, `play`, `gui`, `update`, `bridge`, `input-probe`, `fps-overlay`, `measure-fps`, `watch-boot`, `parse-anim`, `attribute-pcdump`, `memsample`, `image`, `help`.
- Shared flags (`parse_config_args`): `--accel`, `--memory`, `--smp`, `--cpu`, `--machine`, `--audio-device`, `--audio-backend`, `--window`, `--no-grab` (deprecated no-op), `--bridge`/`--no-bridge`, `--vga-device`, `--virgl`, `--qmp-port`, `--vnc-port`, `--loadvm`, `--snapshot-after-boot`, `--snapshot-before-shutdown`, `--skip-install`, `--no-reinstall`, `--setprop`, `--launch-unity-extra`, `--no-drive-taps`, `--hold-open`, `--usb-tablet` (experimental touch, windowed only, see below), `--ram-guard-gb` (strict host-RAM guard, see the RAM guard note under [Data flow: `boot-android`](#data-flow-boot-android)).
- `boot-android`/`fgo-test` add `--guest` and path/port overrides: `--kernel`, `--initrd`, `--cdrom`, `--disk`, `--serial-log`, `--serial-port`, `--adb-port`, `--net-device`, `--append`, `--timeout`, `--screendump` / `--apk-dir`, `--screendump-dir`, `--rounds`.
- Defaults [guests.md](guests.md); cookbook [usage.md](usage.md); patched-BlissOS image, codename `vinci`, [vincios.md](vincios.md).

## Accelerators (`src/probe.rs`)

`probe::run()`: OS/arch, CPU brand, hypervisor-present, hardware virtualization (CPUID or inferred from a running hypervisor), memory, disks (SSDs first). Pure, unit-tested `recommend_accel(os, arch, has_virt)`: `whpx` for Windows x86_64 with virt, `kvm` for Linux x86_64/aarch64 with virt, `hvf` for macOS aarch64 or macOS x86_64 with virt, otherwise `tcg`. Run subcommands default to this; `--accel` overrides, which is how the Bliss 16 TCG form is spelled ([guests.md](guests.md)).

<a id="qemu-command-line-qemuconfigbuild_args"></a>

## QEMU command line (`QemuConfig::build_args`)

`-accel`, `-m`, `-smp`, display, QMP `tcp:127.0.0.1:4444,server=on,wait=off` (port from `qmp_port`, default 4444). Display `-display sdl` with `--window`, else `-display none`; headless with GL-capable `--vga-device`: `-display egl-headless,gl=on` (a GL device cannot realize under `-display none`) plus `-vnc 127.0.0.1:<qmp+1>` (`--vnc-port`, `0` disables) for screendumps.

Optional pieces by `QemuConfig` field:

- Boot: `-kernel` / `-initrd` / `-append`; `-no-reboot` where set.
- Serial: `socket,id=ser0,host=127.0.0.1,port=<p>,server=on,wait=off` plus `-serial chardev:ser0` when `serial_socket_port` is set (supersedes file serial in Android runs), else `-serial file:<path>`.
- Machine/CPU: `-M <machine>`, `-cpu <cpu>` when set.
- CD-ROM: `-drive file=<iso>,media=cdrom,if=ide,index=2,readonly=on`.
- Data disk: `-drive file=<qcow2>,if=ide,index=0,format=qcow2`.
- Network: `-netdev user,id=n0,hostfwd=tcp::<port>-10.0.2.15:5555` plus NIC (default `virtio-net-pci`). QEMU user-mode networking; guest statically addressed 10.0.2.15 by the serial setup below (gateway 10.0.2.2, DNS 10.0.2.3 in that same code).
- Audio: `-audiodev <backend>,id=snd0` plus `intel-hda` and `hda-duplex`, or `AC97`, or named `--audio-device`. Backend probe-picked, host platform static default preferred (`dsound` on Windows when present; real host audio; 2026-12-12 probe: present in the local Windows build, which offers `none`/`dbus`/`dsound`/`jack`/`sdl`/`spice`/`wav`). Explicit `--audio-backend` wins verbatim; `--audio-backend none` restores the old silent backend.
- Experimental touch: `-device qemu-xhci` plus `-device usb-tablet` when `usb_tablet` is set (`--usb-tablet`) and the display is windowed (headless ignores). Bliss maps the tablet to `touch.deviceType = touchScreen` (shipped `.idc`) so clicks arrive as TouchEvents. Default off. Caveats: README Status/Phase 3, [user-guide](user-guide.md#driving-the-window-by-hand).
- `-loadvm <tag>` when restoring. The two snapshot-capture hooks are supervisor-side, emit no QEMU argument (unit-tested).

> [!NOTE]
> `--usb-tablet` is experimental and windowed-only. Headless runs ignore the flag.

`locate_qemu()`: `$ZERO_SAIL_QEMU`, `$FGO_EMU_QEMU` (legacy), PATH, common install dirs. `locate_adb()`: `$ZERO_SAIL_ADB`, `$FGO_EMU_ADB` (legacy), PATH, WinGet Platform-Tools on Windows. See [development.md](development.md#environment-variables).

## Driving the guest

Three channels in `supervisor.rs`:

- **QMP** (`QmpClient`): greeting, `qmp_capabilities`, then `query-status`/`query-version` (smoke), `screendump` (PNG, PPM fallback), `human-monitor-command` with `savevm <tag>`, `system_powerdown`, `quit`. Shutdown: powerdown, QMP quit, kill.
- **Serial** (`SerialLink`, Android default port 7777): bidirectional, mirrored to the serial log, scanned for `console:/ #`. On prompt, and every 60 s after unless suppressed, types `SERIAL_DIAG_COMMANDS` into the guest root shell: NIC to `eth0`, static 10.0.2.15/24 plus routes in Android netd tables, DNS, native bridge enabled, adbd on TCP 5555 (`service.adb.tcp.port` plus restart). Only where the guest has a console shell; serial-root diagnostics exist only on Android-x86 9 ([troubleshooting.md](troubleshooting.md#diagnostic-tooling-pointers)).
- **adb**: `AndroidSession` wraps each call as `adb -s 127.0.0.1:<port>` (shell, push/pull, install-multiple, logcat, screendump-adjacent `input` taps). `run_with_timeout` captures output via temp files, so a chatty child cannot deadlock on a full pipe.

## Data flow: `boot-android`

The diagram below covers spawn, loadvm check, formatter decision, wait loop, and shutdown. Prose-only details:

1. `guest_profile()` picks kernel/initrd/ISO/data-disk paths ([guests.md](guests.md)).
2. `ram_guard_check` runs before any side effect on every spawning path (`smoke`, `boot-linux`, `boot-android`, `fgo-test`); `plan` never spawns, so never refuses. Default warn-only (guest plus 4 GiB margin); `--ram-guard-gb N` makes it strict (refusal creates no disk, spawns no QEMU). Windows verdict uses commit headroom (`GlobalMemoryStatusEx` `ullAvailPageFile`, the pool QEMU's `-m` draws from and the ceiling `cannot set up guest memory 'pc.ram'` hits). Physical-RAM pressure alone is an advisory NOTE (guest RAM pagefile-backed, paging slowdown, spawn still fine).
3. `AndroidSession::spawn` validates kernel/initrd/CD-ROM exist, creates the 16G qcow2 data disk if absent (`ensure_qcow2` via `qemu-img`), and for `--loadvm` fails fast unless `qemu-img snapshot -l` lists the tag on that disk.
4. On success: optional `--snapshot-after-boot` (20 s settle), QMP screendump (default `images/android-boot.png`), `/data` mount check, optional `--snapshot-before-shutdown`, then shutdown. PASS is exactly `sys.boot_completed=1` (Rank S in README).

## Data flow: `fgo-test`

Same spine plus the diagram below. Prose-only details:

- Keyguard dismiss including swipe-up ([troubleshooting.md](troubleshooting.md)), best-effort `adb root` plus reconnect, optional after-boot snapshot before install.
- `push_houdini_if_present`, guest-audio checks, `adb install-multiple -r <splits>` (one reconnect retry), native-bridge readiness poll, immersive-mode pre-seeding, `monkey` launch.
- Timed screendumps (6/12/20/45 s), smaps capture, taps to later screens, `late_rounds` observation rounds. Taps alternate centre / data-update START so late dialogs still get tapped on slow guests.
- End: logcat and tombstone if present, classification from foreground activity plus logcat signatures (not launched / blocked-at-init / blocked-at-render / launched), optional before-shutdown snapshot, shutdown.
- Android-x86 only: serial-gated diagnostics (PC sampler, stall snapshot, network strace) between launch and driving.
- `--hold-open` parks the session (stop via `STOP` file, stdin `quit`, or QMP); a game-presence tracker ends drive/late phases early if the game main pid disappears; `--no-drive-taps` / `--setprop` / `--launch-unity-extra` alter driving and launch as documented in CLI help. Evidence: [results.md](results.md).

```mermaid
flowchart TD
    A["CLI subcommand: boot-android or fgo-test"] --> B["main builds QemuConfig<br/>accel from the probe recommendation unless --accel overrides it"]
    B --> C["AndroidSession::spawn<br/>validate kernel, initrd and CD-ROM exist<br/>ensure the 16G qcow2 data disk exists"]
    C --> D{"Loadvm tag configured?"}
    D -- "yes" --> E["Fail fast unless qemu-img snapshot -l<br/>lists the tag on the data disk"]
    D -- "no" --> F["Data-disk format check"]
    E --> F
    F --> G{"DATA= append and disk_needs_format?"}
    G -- "yes" --> H["format_data_disk boots the Alpine formatter<br/>ext superblock checked at sector 2050"]
    G -- "no" --> I["Reuse the disk without formatting<br/>already formatted, no DATA= append, or a read failure"]
    H --> J["spawn_qemu with QemuConfig::build_args<br/>-accel, -m and -smp, plus -cpu and -M when set<br/>-drive with format=qcow2, -loadvm only when set"]
    I --> J
    J --> K["AndroidSession::wait_boot_completed<br/>pump serial and poll adb getprop sys.boot_completed<br/>first attempt at +5 s, 5 s cadence until adbd answers, then 2 s"]
    K --> L{"Root serial prompt seen?"}
    L -- "yes, Android-x86 only" --> M["Type the SERIAL_DIAG_COMMANDS batch<br/>rename the NIC to eth0, static 10.0.2.15, DNS, adbd on TCP 5555"]
    L -- "no" --> N["Skip the serial diag batch"]
    M --> O{"Boot completed equals 1?"}
    N --> O
    O -- "no" --> P["Capture screendump evidence where the run path provides it<br/>Shutdown ladder: grace, system_powerdown, QMP quit, kill"]
    O -- "yes" --> Q{"Subcommand?"}
    Q -- "boot-android" --> R["Optional snapshot-after-boot after the 20 s settle<br/>QMP screendump and /data mount check"]
    R --> R2["Optional snapshot-before-shutdown savevm"]
    R2 --> S1["Shutdown ladder<br/>system_powerdown, then QMP quit, then kill"]
    S1 --> T1["boot-android PASS only when boot_completed is 1"]
    Q -- "fgo-test" --> U["Dismiss keyguard including a swipe-up<br/>best-effort adb root, then reconnect"]
    U --> V["Optional snapshot-after-boot<br/>after boot and adb root, before install"]
    V --> W{"Skip-install set?"}
    W -- "no" --> X["push_houdini_if_present and guest-audio checks<br/>adb install-multiple -r with one reconnect retry<br/>pm path verify, native-bridge poll, logcat clear, immersive seed"]
    X --> Y["Unlock keyguard again, then launch via monkey"]
    W -- "yes, resume restored snapshot" --> Z["Skip install, Houdini push, after-boot snapshot and monkey launch<br/>restored logcat is preserved to a file then cleared<br/>pm path still verifies the package is present<br/>shepherd the restored running app instead"]
    Y --> AA["Timed screendumps and smaps capture<br/>serial-gated diagnostics on Android-x86 only"]
    Z --> AA
    AA --> AB["Drive taps, then late observation rounds<br/>screendumps and smaps during driving and late rounds"]
    AB --> AC["Capture logcat and a tombstone if present<br/>classify from foreground activity and logcat signatures"]
    AC --> AD["Optional snapshot-before-shutdown savevm"]
    AD --> S2["Shutdown ladder<br/>system_powerdown, then QMP quit, then kill"]
```

The flow follows `AndroidSession::spawn` and `wait_boot_completed` in `supervisor.rs`: serial diagnostics only when the guest root prompt appears, and only `fgo-test` drives taps and late rounds after launch.

## First-run UX and checkpoints (`src/launcher.rs`)

`setup` (prerequisite checks, guest-prep offer, FGO splits check, next command) and `checkpoint save|list|restore|delete` in `launcher.rs`, from `main.rs`. Checkpoints are host-side copies of the profile data disk under `images/checkpoints/`, disk files not internal snapshots (`savevm` blocked on the WHPX path), with a sha256 record and metadata text file. `list` shows the recorded sha256 (`--verify` re-hashes); `restore` keeps a `.bak` of the current disk and re-checks. See [packaging.md](packaging.md) and [user-guide.md](user-guide.md).

## Interactive launchers (`src/tui.rs`, `src/gui.rs`)

`zero-sail play`: ratatui/crossterm TUI. `zero-sail gui`: egui/eframe window. Both front `AndroidSession::spawn`/`shutdown` (worker threads, UI keeps rendering); the TUI also has `launcher` checkpoint functions (the GUI has no checkpoint or FGO-launch action). TUI state machine: pure key handling (`App::handle_key` returns `Effect`), background results over channels (`VmEvent`/`JobEvent`), runtime half executes effects. Per-profile settings (memory, SMP, CPU, renderer, video mode, append override, audio backend, machine, VGA device, audio device, USB tablet, RAM guard, plus an accelerator override the GUI edits and the TUI round-trips) persist in shared `images/launcher-settings.json`, layered onto shared `profile_base_config` by `tui::apply_settings`. `QemuConfig::quiet_stdio` keeps QEMU output off the TUI terminal (GUI captures to `target/qemu-gui.log`). Screens, keys, format: [launcher.md](launcher.md).

## Screendumps under headless GL (`src/vnc_client.rs`)

GL scanout with no QMP surface (`no surface`): capture through the loopback VNC/RFB listener started with `-vnc 127.0.0.1:<qmp+1>`. `vnc_client.rs` is an RFB 3.8 client requesting a raw framebuffer update. `--vnc-port` forces the port, `0` disables; QMP screendump stays the fallback.

## Persistent `DATA=` disk and the formatter

Android guests boot `DATA=/dev/sda1` on the kernel append ([guests.md](guests.md)). The initrd mounts it verbatim and never formats, so a blank disk must arrive partitioned and ext4-formatted. Conservative detection: `disk_needs_format` reads sector 2050 (the superblock sector for the partition written at sector 2048) via `qemu-img dd` and checks ext magic `0xEF53`.

> [!CAUTION]
> A read failure counts as "already formatted". Never wipe a disk on a guess.

Formatting: one-shot Alpine guest (`format_data_disk`), same tiny kernel/initramfs as `boot-linux` (`images/vmlinuz-virt`, `images/initramfs-busybox.cpio.gz`, prepared by `zero-sail prep linux-smoke`), booted with the data disk attached and `zero-sail-format-data` on its cmdline. `/init` hand-writes a single-partition MBR, then on a later boot, once the kernel sees `/dev/sda1`, runs `mke2fs` ext4 and prints the `ZERO-SAIL-DATA-FORMATTED` sentinel; `images/format-data.log` captures serial output. Up to three boots because the first powers off after the MBR write.

## Snapshots

Internal qcow2 `savevm` snapshots on the data disk, via HMP-over-QMP, restored with `-loadvm`. Mechanics, tag-tuple naming, measured numbers: [snapshots.md](snapshots.md).

> [!IMPORTANT]
> A later restore run must match the capture tuple: accel, cpu, smp, memory, and machine. QEMU requires this; the harness does not check it.

```mermaid
flowchart TD
    A["Capture run: cold boot<br/>encode accel, cpu, smp, memory and machine in the tag<br/>(naming convention; the harness checks only that the tag exists)"] --> B["sys.boot_completed equals 1<br/>with the 20 s settle before capture"]
    B --> C{"Snapshot-after-boot set?"}
    C -- "yes" --> D["savevm the tag via HMP over QMP<br/>RAM, device and disk state on the data qcow2"]
    C -- "no" --> E["Continue without an after-boot snapshot"]
    D --> F["Live guest continues<br/>disk writes after capture: installs and downloads"]
    E --> F
    F --> G{"Snapshot-before-shutdown set?"}
    G -- "yes" --> H["savevm the tag just before shutdown<br/>end-of-run checkpoint with no settle wait"]
    G -- "no" --> I["Shutdown ladder"]
    H --> I
    I --> J["Later restore run<br/>same accel, cpu, smp, memory and machine tuple required<br/>(a QEMU requirement; the harness does not check it)"]
    J --> K{"Tag listed by qemu-img snapshot -l?"}
    K -- "no" --> L["Fail fast in AndroidSession::spawn<br/>before any QEMU spawn"]
    K -- "yes" --> M["QEMU -loadvm restores the tag<br/>RAM and disk revert to the snapshot point"]
    M --> N["Work after the snapshot point is discarded<br/>an after-boot restore saves boot time, not game progress"]
    N --> O{"Skip-install resume of a mid-download checkpoint?"}
    O -- "yes" --> P["Skip install, Houdini push and wait, restored-logcat preserve + clear, monkey launch<br/>pm path still verifies the package<br/>drive and late phases shepherd the restored app"]
    O -- "no" --> Q["Proceed with the normal run path<br/>for example reinstall after an after-boot restore"]
```

Supervisor-side view from `save_snapshot` and the `--loadvm` spawn check in `supervisor.rs`; see [snapshots.md](snapshots.md) for capture mechanics, tag discipline, and restore numbers.

## Where outputs land

All under `images/` (gitignored, see [development.md](development.md#images-policy)): guest kernels/initrds/ISOs, per-guest `*-data.qcow2`, `images/houdini9_y.sfs`, `images/android-boot.log`, `images/android-boot.png`, `images/linux-boot.log`, `images/format-data.log`, user splits in `images/fgo/`, `fgo-test` evidence in `images/fgo-test/` (screendump PNGs, `fgo-logcat.txt`, `fgo-smaps-<label>.txt` / `fgo-maps-<label>.txt`, `fgo-pc.txt`, `fgo-stall-snapshot*.txt`, `fgo-strace.txt`, `tombstone_00.txt`), disk-file checkpoints in `images/checkpoints/` (`<name>.qcow2` plus `.sha256` plus `.txt` metadata, from `checkpoint save`).
