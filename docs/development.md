# Development

## Build, test, run

```bash
cargo test                    # unit tests (accel selection, QEMU args)
cargo build --release         # release exe
cargo run -- probe            # human-readable hardware probe
cargo run -- probe --json     # machine-readable report
cargo run -- check-qemu       # locate QEMU + version
cargo run -- plan             # dry-run: print the QEMU command line
cargo run -- smoke            # spawn QEMU (no guest), QMP check, clean quit
cargo run -- smoke --window   # same, with an SDL window
cargo run -- parse-anim a1    # host-side analysis tools, ported from scripts/*.py:
                             # measure-fps / watch-boot / parse-anim / attribute-pcdump
                             # (src/host_tools/; see the table below)
cargo run -- help             # full CLI usage text
```

README records the release build as `zero-sail.exe` (~1.2 MB, measured
2026-12-12) - see
[Packaging](../README.md#packaging), which covers what is implemented
(first-run UX: `zero-sail setup` + `zero-sail checkpoint`, in
`src/launcher.rs`) and what is *not* built yet (icon, installer,
release process; still planned).

Guest runs follow the prep-then-run pattern; the full command list
(Bliss variants, snapshot examples, `--rounds`) is in
[README Usage](../README.md#usage). In short: run
`cargo run -- prep --guest <profile>` once (see
[guests.md](guests.md#prep-host-side-into-images)), then
`cargo run -- boot-android [--guest ...]` or
`cargo run -- fgo-test [--guest ... --apk-dir DIR]`.

> **Tip — isolated target dir:** if a live `cargo run` guest session
> is in progress, point concurrent test/build commands at a separate
> target directory (e.g. set `CARGO_TARGET_DIR` to a scratch dir) so
> they do not contend with the running build's `target/`.

## Repo layout

| Path | What it is |
|---|---|
| `src/main.rs` | CLI: subcommand dispatch, flag parsing, per-subcommand `QemuConfig` defaults, `--guest` profiles. |
| `src/probe.rs` | Phase 0 hardware/OS probe and the pure, unit-tested `recommend_accel()`. |
| `src/supervisor.rs` | QEMU location/args (`QemuConfig::build_args`), QMP client, serial socket, adb driving (`AndroidSession`), `boot-linux`/`boot-android`/`fgo-test` flows, data-disk formatter trigger, snapshot hooks, in-harness diagnostics. |
| `src/launcher.rs` | Phase 5 first-run UX: the `setup` prereq/guest-prep/splits wizard and `checkpoint save/list/restore` (disk-file checkpoints with sha256 records; see [packaging.md](packaging.md)). |
| `src/host_tools/` | Host-side analysis tools (all Rust): `measure-fps` (QMP screendump burst → SHA-256 frame hashes → sampled-FPS summary), `watch-boot` (adb `sys.boot_completed` poller), `parse-anim` (SurfaceFlinger `--latency` → frame-interval/FPS stats), `attribute-pcdump` (RIP → DSO attribution + hot-region histograms). |
| `src/bridge.rs` | Rust mouse→touch bridge (`zero-sail bridge`): `WH_MOUSE_LL` hook swallows in-window clicks/wheel (QEMU never grabs/warps), client→guest mapping via `wm size` (override-aware), adb tap/swipe injection (tap, drag, hold ≥400 ms, wheel fling), click-to-focus, heartbeat/hook watchdog, patient startup. Auto-spawned for `--window` runs. Pure gesture/wheel/mapping math is unit-tested; the Win32 hook/pump is `cfg(windows)`. |
| `src/input_probe.rs` | Rust window-input probe (`zero-sail input-probe`): finds/focuses the QEMU window, synthesizes `click`/`drag`/`key` via `SendInput` at fractional or `px:` client coordinates, captures client-area BMPs and reports full-frame pixel diffs. Pure coordinate/diff/VK helpers are unit-tested; Win32 capture/injection is `cfg(windows)`. |
| `src/fps_overlay.rs` | Rust sampled-FPS overlay (`zero-sail fps-overlay`): short-lived QMP session per screendump (PNG, PPM fallback), SHA-256 frame digests, sliding-window changed/distinct/sample rates + dump timings + saturation warning, transient-failure backoff. Console only (the Python Tk panel/integrate/title-only modes are dropped); the estimate math is unit-tested. |
| `src/prep.rs` | Rust host-side guest prep (`zero-sail prep`): Android-x86/Bliss ISO download/cache, sha256 verification, in-process ISO9660 kernel/initrd extraction, Houdini 9 sfs fetch; plus `prep linux-smoke` / `prep strace-guest`: APKINDEX lookup, APK download/cache, multi-member gzip + tar extraction, kernel/config/sd_mod.ko and formatter extras, deterministic cpio.gz initramfs, strace/eu-stack collection with in-package symlink resolution. Parsing/archive/compression logic is pure and unit-tested. |
| `src/hashing.rs` | SHA-256 helpers shared by prep (file fingerprints) and fps-overlay (frame digests). |
| `tools/pcdump/` | Separate small Rust crate: SEIZE-based PC/stack sampler that runs *in the guest* (static musl build; see [troubleshooting.md](troubleshooting.md#diagnostic-tooling-pointers)). Not part of the main binary. |
| `tools/guest-tools/` | Separate small Rust crate: the in-guest ports of the last shell helpers — `zero-sail-guest-tools census-cap` / `dso-attr` — cross-built as a static x86_64 musl binary. `dso-attr` includes `src/host_tools/pcattr.rs` by path, so host and guest attribution are one implementation (see [diagnostics.md](diagnostics.md#build-guest-tools)). |
| `scripts/census-cap.sh`, `scripts/dso-attr.sh` | Legacy guest-side shell helpers, kept only until the `tools/guest-tools` binaries are verified on-device. New work uses `zero-sail-guest-tools census-cap\|dso-attr`. |
| `images/` | All generated/downloaded/user-supplied runtime files (gitignored, below). |
| `target/` | Cargo build output (gitignored). |

> **Clock convention (`src/bridge.rs`):** the Rust bridge uses
> `std::time::Instant`, which is monotonic and wrap-free on every
> host. (The original PowerShell bridge had to work around
> `[Environment]::TickCount64` being absent on PowerShell 5.1 /
> .NET Framework; that class of bug cannot exist in the Rust code.)

The prep commands are **host-side prep only**: `zero-sail prep` runs
before a guest boot and writes into `images/` only. It is embedded in
`zero-sail.exe`; `zero-sail setup` offers to run the profile's prep
in-process (2026-12-12), and the planned packaging flow would automate
prep further (README, [Packaging](../README.md#packaging)). All prep
(Android / Bliss profiles, linux-smoke, strace-guest) is Rust.

## `images/` policy

`.gitignore` excludes `/images/` (plus `*.qcow2`, `*.img`, `*.iso`,
`*.log`, `target/`). Concretely:

- Guest ISOs, extracted kernels/initrds, data disks, the Houdini sfs,
  and all run outputs (serial logs, screendumps, logcat/smaps/PC/
  strace captures) live under `images/` and are **never committed**.
- FGO splits are **user-supplied only**: Zero Sail never downloads or
  bundles them ("nothing proprietary is bundled or downloaded" —
  README). They sit under `images/fgo/` locally.
- The prep commands *do* download official guest/tool images (guest
  ISOs, Alpine packages, BusyBox, Houdini sfs) — into `images/`
  only, following the pinned URLs/sizes in `src/prep.rs`.

## Environment variables

| Variable | Meaning | Fallback |
|---|---|---|
| `ZERO_SAIL_QEMU` | Path to `qemu-system-x86_64(.exe)` | Legacy `FGO_EMU_QEMU`, then PATH, then common install dirs (`locate_qemu`) |
| `ZERO_SAIL_ADB` | Path to `adb(.exe)` | Legacy `FGO_EMU_ADB`, then PATH, then the WinGet Platform-Tools install on Windows (`locate_adb`) |

Legacy `FGO_EMU_*` names are honoured for compatibility. `check-qemu`
prints the same install hints when QEMU is not found.

## Code-style notes (evident from the tree)

- Rust edition 2021; the host binary depends only on `serde`,
  `serde_json`, and `sysinfo` (`Cargo.toml`).
- Pure-function cores with inline `#[cfg(test)]` unit tests beside
  them: `recommend_accel` in `probe.rs`, and `build_args` substring
  assertions (accel/memory/QMP, guest boot args, Android devices,
  `-loadvm` emission — and that the snapshot hooks emit *no* QEMU
  arg) plus ext-superblock magic detection in `supervisor.rs`.
- Comments record *why*, especially hard-won quirks: the WHPX XSAVE
  note on `qemu64`, the `qemu-img dd skip=` silent-empty-output
  workaround, the HMP-over-QMP `savevm` rationale, and why session
  shutdown walks powerdown → quit → kill.
- Supervisor flows accumulate a human-readable `steps` log and put
  evidence (serial-log tail, logcat highlights, screendump paths) in
  error messages rather than failing bare.
- Windows-first, portable accel names: `cfg!(windows)` branches pick
  `.exe` names and install paths, while accelerator selection stays
  `whpx`/`kvm`/`hvf`/`tcg` via `probe.rs`.
- Prep scripts share a shape: `argparse` with `--force` to re-download,
  reuse-if-present caching under `images/`, and pinned sizes/SHA-256
  where the upstream provides them.
