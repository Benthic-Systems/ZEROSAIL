# Platforms

Zero Sail is Windows-first. The Windows host is the only configuration
with recorded guest/game runs; Linux and macOS are kept compiling but are
**untested** at runtime. Silence in this document is not support.

## Support matrix

| Host | Status | Default accelerator | Default audio backend | Notes |
|---|---|---|---|---|
| Windows 10/11 x86_64 | **Supported, tested** | `whpx` | `dsound` | Reference host: AMD Ryzen 7 5700X3D + QEMU 11.1.0; see [compatibility.md](compatibility.md). WHPX has the XSAVE/`-cpu` caveat. |
| Linux x86_64 / aarch64 | **Compiles, untested** | `kvm` | `pa` | `cargo test` runs in CI on Linux; runtime remains untested (no recorded KVM guest runs). Needs `/dev/kvm` for KVM; QEMU/adb discovery is PATH/env-based. |
| macOS arm64 / x86_64 | **Compiles, untested** | `hvf` | `coreaudio` | `cargo test` runs in CI on macOS; runtime remains untested (no recorded HVF guest runs). Needs Hypervisor.framework (HVF); no recorded guest run. |
| Other (e.g. FreeBSD) | **Not supported** | `tcg` | `none` | Compiles as far as the OS mapping goes; no CI, no support. |

`src/platform.rs` owns the static accelerator/audio defaults above.
`probe::recommend_accel` additionally checks hardware virtualization and
falls back to `tcg`; explicit `--accel` / `--audio-backend` always win.
Windows behavior is unchanged by this mapping (`whpx` + `dsound`).

## Platform-assumption audit

Every `cfg(windows)` / `cfg(target_os)` / OS-specific command or default
in `src` (from `rg -n "whpx|dsound|cfg\(windows\)|cfg\(target_os|powershell|cmd\.exe|\\\\" src`):

| Location | Assumption | Non-Windows behavior |
|---|---|---|
| `src/probe.rs` | Disk-kind enrichment is native Windows IOCTL (volume extents -> per-disk seek-penalty query; no PowerShell/CIM) | `enrich_disk_kinds` is a no-op; sysinfo's disk kind is used as-is (ranking may be weaker). |
| `src/probe.rs` | CPUID virtualization probing is x86_64-only; `recommend_accel` maps Windows->`whpx`, Linux->`kvm`, macOS->`hvf`, else `tcg` | Non-x86_64 returns `None` virt flags; macOS aarch64 still selects `hvf`. |
| `src/supervisor.rs` | `QemuConfig::default()` seeded `accel: "whpx"`; `build_args` defaulted audio to `"dsound"` | Now routed through `src/platform.rs`; overrides unchanged. |
| `src/supervisor.rs` | `CREATE_NO_WINDOW` (`apply_no_window`), QEMU stdio plumbing (`configure_qemu_stdio`), commit-charge RAM guard (`commit_available_mb`) | No-ops / `None`; process creation and stdio stay inherited. |
| `src/supervisor.rs`, `src/launcher.rs`, `src/main.rs` | Windows install hints (`C:\Program Files\qemu`, WinGet platform-tools), `\` path normalization, sharing-violation errno 32 | Hints are Windows-specific text; path normalization and the lock hint are skipped. |
| `src/tui.rs` | Audio cycle/display label said `dsound` | Now shows/cycles the host platform default (`dsound` on Windows). |
| `src/bridge.rs` | Win32 low-level mouse hook + message pump in `mod win` (`cfg(windows)`); named mutex `Local\zero-sail-mouse-bridge` | CLI stub: the bridge is unavailable, so windowed mouse-to-touch gestures do not work. adb input is unaffected. |
| `src/input_probe.rs` | Win32 `SendInput` + GDI screen capture in `mod win` | CLI stub: no input probe. |
| `src/host_tools/mod.rs` | `GetLocalTime`/`GetSystemTime` FFI for local wall clock | UTC with offset 0 (no timezone database). |
| `src/host_tools/measure_fps.rs` | Ctrl-C handler via Win32 console API | Default terminate behavior (no partial summary). |
| `Cargo.toml` | `windows` crate only under `[target.'cfg(windows)'.dependencies]` | Not compiled; the platform-independent bridge/gesture math still builds. |

`src/prep-init.sh` is guest-side shell (runs inside the Android/Alpine
guest), not a host-platform assumption.

## Known gaps

- **Input bridge is Win32-only.** `zero-sail bridge` (mouse -> guest
  touch) and `zero-sail input-probe` only work on Windows. Headless runs
  can still use `adb shell input`; windowed interactive input on
  Linux/macOS has no bridge.
- **Audio backends are unverified.** `pa` (Linux) and `coreaudio`
  (macOS) are QEMU backend names, but the local QEMU build may not
  include them; nothing probes `-audiodev help`. On Windows `dsound` was
  verified on the reference build (the build's drivers are
  `none`/`dbus`/`dsound`/`jack`/`sdl`/`spice`/`wav`).
- **QEMU/adb packaging and discovery.** `locate_qemu`/`locate_adb`
  search Windows install locations first; Linux/macOS depend on
  `ZERO_SAIL_QEMU`/`ZERO_SAIL_ADB` or PATH. No Linux/macOS packages or
  installers exist.
- **Runtime behavior is unproven.** No Android guest has been booted
  under KVM or HVF. Display/GL (`sdl`, `egl-headless`, VirGL), snapshots,
  and the per-accelerator CPU/machine tuples are all validated only on
  Windows/WHPX.
- **Windows-only conveniences are absent**: no hidden-console process
  creation, commit-charge RAM guard, disk-kind enrichment, serial-port
  sharing-violation hint, or Ctrl-C partial summaries elsewhere.
- **`cargo test` runs on Linux/macOS in CI**, but that proves host-side
  unit logic only; runtime remains untested (no recorded KVM/HVF guest runs).

## What a future release would need

1. **Runtime test matrix**: boot each guest profile under KVM and HVF,
   verify adb, display/screendump, audio enumeration, snapshots, and
   record per-accelerator CPU/machine defaults.
2. **Runtime tests on Linux/macOS**: host-side `cargo test` now runs in
   CI; guest runs under KVM/HVF are still missing.
3. **Portable input bridge**: evdev/uinput or XTest on Linux, CGEvent on
   macOS, plus a documented adb-only fallback.
4. **Audio backend detection** (`-audiodev help`) with a safe `none`
   fallback instead of static per-OS names.
5. **Cross-platform QEMU/adb discovery and packaging** (deb/rpm/AppImage,
   Homebrew, signed macOS app), with per-platform install docs.
6. **Platform-specific documentation and troubleshooting**, including
   hypervisor setup (KVM groups/module, HVF entitlements) and known
   QEMU-build differences.
