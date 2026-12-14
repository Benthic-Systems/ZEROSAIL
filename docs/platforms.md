# Platforms

> [!IMPORTANT]
> Zero Sail is Windows-first. The Windows host is the only configuration
> with recorded guest/game runs. Linux and macOS are kept compiling but
> are **untested** at runtime. Silence in this document is not support.

Release status: since v0.1.0-pre.3 (2026-12-13), and again in
v0.1.0-pre.4, **experimental**
prebuilt assets ship for Linux/macOS alongside the Windows zip
(`zero-sail-<ver>-linux-x86_64.tar.gz`,
`zero-sail-<ver>-macos-aarch64.tar.gz`; the macOS asset assumes the
arm64 `macos-latest` runner). CI `cargo test` now runs on a 4-leg
Linux/macOS matrix (`ubuntu-latest`, `ubuntu-24.04-arm`,
`macos-latest`, `macos-15-intel`) plus the Windows job. The first run
containing the arm/intel legs (49065834511, 2026-12-13, pushed as tip
20038fc including fb3e7cc) was green on all four legs (384 tests
passed per leg in that dated run, a snapshot figure, not a current
test count). That proves compilation
and host-side unit logic only: runtime remains untested. There are no
recorded KVM/HVF guest boots, no input bridge off-Windows (adb-only
fallback), and the experimental unix assets are built without the musl
prep-init artifact, so they embed the shell `/init` fallback instead.
These tarballs are a convenience for bringing up those platforms, not a
support claim.

## Support matrix

| Host | Status | Default accelerator | Default audio backend | Notes |
|---|---|---|---|---|
| Windows 10/11 x86_64 | **Supported, tested** | `whpx` | `dsound` | Reference host: AMD Ryzen 7 5700X3D + QEMU 11.1.0; see [compatibility.md](compatibility.md). WHPX has the XSAVE/`-cpu` caveat. |
| Linux x86_64 | **Compiles, CI-tested (host-side), runtime untested** | `kvm` | `pa` | Experimental prebuilt asset (`zero-sail-<ver>-linux-x86_64.tar.gz`, shipped since v0.1.0-pre.3); `cargo test` green in CI (`ubuntu-latest` leg, run 49065834511); runtime remains untested (no recorded KVM guest runs). Needs `/dev/kvm` for KVM; QEMU/adb discovery is PATH/env-based. |
| Linux aarch64 | **CI-tested (host-side, code-health only), runtime not supported** | `tcg` (x86 guests) | `pa` | `cargo test` green in CI (`ubuntu-24.04-arm` leg, run 49065834511), code-health/portability only: aarch64 hosts run our x86_64 guests only via TCG, so this is **NOT a supported runtime** (the static `kvm` OS default below does not make it one). No aarch64 Linux prebuilt asset (release ships linux-x86_64 only). |
| macOS arm64 | **Compiles, CI-tested (host-side), runtime untested** | `hvf` | `coreaudio` | Experimental prebuilt asset (`zero-sail-<ver>-macos-aarch64.tar.gz`, arm64, shipped since v0.1.0-pre.3); `cargo test` green in CI (`macos-latest` leg, run 49065834511); runtime remains untested (no recorded HVF guest runs). Needs Hypervisor.framework (HVF); no recorded guest run. |
| macOS x86_64 | **CI-tested (host-side), runtime untested** | `hvf` | `coreaudio` | `cargo test` green in CI (`macos-15-intel` leg, run 49065834511); HVF runtime still untested (no recorded HVF guest runs). No x86_64 macOS prebuilt asset (release ships macos-aarch64 only). Needs Hypervisor.framework (HVF). |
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
  include them; their presence on non-Windows QEMU builds is still
  unverified at runtime. Detection is wired into the supervisor since
  `f9601f6`: the `-audiodev help` parser/selector in
  `src/probe.rs` (`probe_audio_backends`) feeds `launch_audio_backend`
  in `src/supervisor.rs` (via `detect_launch_audio_config` at launch;
  an explicit `--audio-backend` wins verbatim, including `none`;
  otherwise the probe-picked backend is used with the static per-OS
  default preferred). On Windows `dsound` was verified on the reference
  build (the build's drivers are `none`/`dbus`/`dsound`/`jack`/`sdl`/`spice`/`wav`).
- **QEMU/adb packaging and discovery.** `locate_qemu`/`locate_adb`
  search Windows install locations first; Linux/macOS depend on
  `ZERO_SAIL_QEMU`/`ZERO_SAIL_ADB` or PATH. Experimental prebuilt
  tarballs have shipped since v0.1.0-pre.3, and again in
  v0.1.0-pre.4 (see above; asset packaging partially done), but
  there are still no Linux/macOS packages or
  installers (deb/rpm/AppImage, Homebrew, signed macOS app) and no
  code signing or signed releases yet. The minisign verifier shipped
  in placeholder mode (no pinned keys; the signing ceremony is still
  pending, see [packaging.md](packaging.md#6-self-update-mvp-implemented-2026-12-12));
  those packaging items remain open.
- **Runtime behavior is unproven.** No Android guest has been booted
  under KVM or HVF. Display/GL (`sdl`, `egl-headless`, VirGL), snapshots,
  and the per-accelerator CPU/machine tuples are all validated only on
  Windows/WHPX.
- **Windows-only conveniences are absent**: no hidden-console process
  creation, commit-charge RAM guard, disk-kind enrichment, serial-port
  sharing-violation hint, or Ctrl-C partial summaries elsewhere.
- **`cargo test` was green on Linux/macOS in CI on 4 legs in run
  49065834511** (384 tests passed per leg in that run, 2026-12-13,
  a dated snapshot, not a current test count; the first run
  containing the `ubuntu-24.04-arm`/`macos-15-intel` legs), but that
  proves host-side unit logic/code portability only. Aarch64 Linux is
  code-health only (TCG-only for x86 guests, not a supported runtime);
  runtime remains untested (no recorded KVM/HVF guest runs).

## What a future release would need

1. **Runtime test matrix**: boot each guest profile under KVM and HVF,
   verify adb, display/screendump, audio enumeration, snapshots, and
   record per-accelerator CPU/machine defaults.
2. **Runtime tests on Linux/macOS**: host-side `cargo test` now runs in
   CI on four legs (including aarch64 Linux code-health only and Intel
   macOS); guest runs under KVM/HVF are still missing.
3. **Portable input bridge**: evdev/uinput or XTest on Linux, CGEvent on
   macOS, plus a documented adb-only fallback.
4. **Audio backend detection** (wired in `f9601f6`): the `src/probe.rs`
   `-audiodev help` parser feeds `src/supervisor.rs`
   `launch_audio_backend` (explicit wins verbatim; otherwise probe-picked
   with the static per-OS default preferred). Remaining: verify at
   runtime that `pa`/`coreaudio` are present on non-Windows QEMU builds.
5. **Cross-platform QEMU/adb discovery and packaging** beyond the
   experimental tarballs (shipped since v0.1.0-pre.3, asset packaging
   partially done): deb/rpm/AppImage, Homebrew, and a signed macOS app
   are still open, with per-platform install docs.
6. **Platform-specific documentation and troubleshooting**, including
   hypervisor setup (KVM groups/module, HVF entitlements) and known
   QEMU-build differences.
