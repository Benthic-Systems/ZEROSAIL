# Development

## Build, test, run

```bash
cargo test                    # unit tests (accel selection, QEMU args, parsing, launcher state)
cargo build --release         # release exe
cargo run -- probe            # human-readable hardware probe
cargo run -- probe --json     # machine-readable report
cargo run -- check-qemu       # locate QEMU + version
cargo run -- plan             # dry-run: print the QEMU command line
cargo run -- smoke            # spawn QEMU (no guest), QMP check, clean quit
cargo run -- smoke --window   # same, with an SDL window
cargo run -- parse-anim a1    # host-side analysis example (also measure-fps,
                             # watch-boot, attribute-pcdump, fps-overlay;
                             # see usage.md)
cargo run -- help             # full CLI usage text
```

The release build is `zero-sail.exe` (recorded as ~1.2 MB, measured
2026-12-12, in [packaging.md](packaging.md)). That page covers what is
implemented (first-run UX: `zero-sail setup` + `zero-sail checkpoint` +
the `play` TUI and `gui` window, in
`src/launcher.rs`/`src/tui.rs`/`src/gui.rs`) and what is *not* built
yet (icon, installer, stable release process, signing ceremony/key
pinning; still planned. The portable zip, experimental Linux/macOS
tarballs and `SHA256SUMS.txt` already publish automatically on
pre-release tags).

Guest runs follow the prep-then-run pattern; the full command cookbook
(Bliss variants, snapshot examples, `--rounds`) is in [usage.md](usage.md).
In short: run `cargo run -- prep --guest <profile>` once (see
[guests.md](guests.md#prep-host-side-into-images)), then
`cargo run -- boot-android [--guest ...]` or
`cargo run -- fgo-test [--guest ... --apk-dir DIR]`.

> [!TIP]
> **Isolated target dir.** If a live `cargo run` guest session is in progress,
> point concurrent test/build commands at a separate target directory (e.g. set
> `CARGO_TARGET_DIR` to a scratch dir). They then do not contend with the
> running build's `target/`.

## Repo layout

| Path | What it is |
|---|---|
| `src/main.rs` | CLI: subcommand dispatch, flag parsing, per-subcommand `QemuConfig` defaults, `--guest` profiles. |
| `src/probe.rs` | Phase 0 hardware/OS probe and the pure, unit-tested `recommend_accel()`. |
| `src/supervisor.rs` | QEMU location/args (`QemuConfig::build_args`), QMP client, serial socket, adb driving (`AndroidSession`), `boot-linux`/`boot-android`/`fgo-test` flows, data-disk formatter trigger, snapshot hooks, in-harness diagnostics. |
| `src/launcher.rs` | Phase 5 first-run UX: the `setup` prereq/guest-prep/splits wizard and `checkpoint save/list/restore/delete` (disk-file checkpoints with sha256 records; see [packaging.md](packaging.md)). |
| `src/tui.rs` | The `play` interactive launcher: ratatui/crossterm screens, pure `Effect`-returning key handling, worker-thread VM/checkpoint jobs (see [launcher.md](launcher.md)). Also owns the shared `ProfileSettings`/`LauncherSettings` model both launchers use. |
| `src/gui.rs` | The `gui` egui launcher: window over the same settings/launch path as `play`, serial-log tail, background update check/banner. No checkpoint/FGO-launch screens (see [launcher.md](launcher.md)). |
| `src/disk.rs` | `zero-sail disk info\|snapshots\|compact`: qemu-img inspection and offline compaction of qcow2 images (see [usage.md](usage.md#storage-discard-and-compaction)). |
| `src/memsample.rs` | `zero-sail memsample`: read-only host+guest RAM sampler (JSONL) for the RAM audit (see [diagnostics.md](diagnostics.md#ram-sampling-zero-sail-memsample)). |
| `src/update.rs` | `zero-sail update`: checksum-verified self-update from GitHub releases, also gated on detached minisign over `SHA256SUMS.txt`: both pins are empty placeholders today, so it warns `not-configured` and proceeds checksum-only (fail-closed once real keys are pinned; see [packaging.md](packaging.md#6-self-update-mvp-implemented-2026-12-12)). |
| `src/image.rs` + `src/image/` | `zero-sail image`: pure-Rust Bliss ISO/SquashFS/ext4 inspect/unpack/apply/pack/tree-diff pipeline (see [image-tools.md](image-tools.md)). |
| `src/host_tools/` | Host-side analysis tools (all Rust): `measure-fps` (QMP screendump burst → SHA-256 frame hashes → sampled-FPS summary), `watch-boot` (adb `sys.boot_completed` poller), `parse-anim` (SurfaceFlinger `--latency` → frame-interval/FPS stats), `attribute-pcdump` (RIP → DSO attribution + hot-region histograms). |
| `src/bridge.rs` | Rust mouse→touch bridge (`zero-sail bridge`): `WH_MOUSE_LL` hook swallows in-window clicks/wheel (QEMU never grabs/warps), client→guest mapping via `wm size` (override-aware), adb tap/swipe injection (tap, drag, hold ≥400 ms, wheel fling), click-to-focus, heartbeat/hook watchdog, patient startup. Auto-spawned for `--window` runs; the adb serial is picked by `platform::adb_serial` (host IPv4 preferred, loopback fallback) so a WSL-hosted adb server can reach QEMU's hostfwd. Pure gesture/wheel/mapping math is unit-tested; the Win32 hook/pump is `cfg(windows)`. |
| `src/input_probe.rs` | Rust window-input probe (`zero-sail input-probe`): finds/focuses the QEMU window, synthesizes `click`/`drag`/`key` via `SendInput` at fractional or `px:` client coordinates, captures client-area BMPs and reports full-frame pixel diffs. Pure coordinate/diff/VK helpers are unit-tested; Win32 capture/injection is `cfg(windows)`. |
| `src/fps_overlay.rs` | Rust sampled-FPS overlay (`zero-sail fps-overlay`): short-lived QMP session per screendump (PNG, PPM fallback), SHA-256 frame digests, sliding-window changed/distinct/sample rates + dump timings + saturation warning, transient-failure backoff. Console only (the Python Tk panel/integrate/title-only modes are dropped); the estimate math is unit-tested. |
| `src/prep.rs` | Rust host-side guest prep (`zero-sail prep`): Android-x86/Bliss ISO download/cache (Bliss SHA-256-pinned; Android-x86 size-pinned), in-process ISO9660 kernel/initrd extraction, Houdini 9 sfs fetch over HTTPS with an exact-size hard check (no SHA-256 pinned for that artifact); plus `prep linux-smoke` / `prep strace-guest`: APKINDEX lookup, APK download/cache, multi-member gzip + tar extraction, kernel/config/sd_mod.ko and formatter extras, deterministic cpio.gz initramfs, strace/eu-stack collection with in-package symlink resolution. Parsing/archive/compression logic is pure and unit-tested. |
| `src/hashing.rs` | SHA-256 helpers shared by prep (file fingerprints) and fps-overlay (frame digests). |
| `src/platform.rs` | Host-platform helpers (default audio backend, executable names, install paths). |
| `src/vnc_client.rs` | Minimal RFB 3.8 client used for screendumps when headless GL has no QMP surface. |
| `tools/pcdump/` | Separate small Rust crate: SEIZE-based PC/stack sampler that runs *in the guest* (static musl build; see [troubleshooting.md](troubleshooting.md#diagnostic-tooling-pointers)). Not part of the main binary. |
| `tools/guest-tools/` | Separate small Rust crate: the in-guest ports of the last shell helpers, `zero-sail-guest-tools census-cap` / `dso-attr`, cross-built as a static x86_64 musl binary. `dso-attr` includes `src/host_tools/pcattr.rs` by path, so host and guest attribution are one implementation (see [diagnostics.md](diagnostics.md#build-guest-tools)). |
| `tools/iso-label/` | Separate small Rust crate: read or rewrite the ISO9660 volume identifiers (PVD + Joliet) to an Android-safe name (see [its README](../tools/iso-label/README.md)). |
| `tools/prep-init/` | Separate small Rust crate: the initramfs `/init` (PID 1) ported from `src/prep-init.sh` - formatter, MBR construction, sentinels and poweroff. Cross-built as a static x86_64 musl binary; `build.rs` embeds it when present and `src/prep.rs` falls back to the shell script until a boot test proves it. |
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
prep further (README, [Packaging](../docs/packaging.md)). All prep
(Android / Bliss profiles, linux-smoke, strace-guest) is Rust.

## `images/` policy

`.gitignore` excludes `/images/` (plus `*.qcow2`, `*.img`, `*.iso`,
`*.log`, `target/`). Concretely:

- Guest ISOs, extracted kernels/initrds, data disks, the Houdini sfs,
  and all run outputs (serial logs, screendumps, logcat/smaps/PC/
  strace captures) live under `images/` and are **never committed**.
- FGO splits are **user-supplied only**: Zero Sail never downloads or
  bundles them ("nothing proprietary is bundled or downloaded", per
  the README). They sit under `images/fgo/` locally.
- The prep commands *do* download official guest/tool images (guest
  ISOs, Alpine packages, BusyBox, Houdini sfs), into `images/`
  only, following the pinned URLs/sizes in `src/prep.rs`.

## Environment variables

| Variable | Meaning | Fallback |
|---|---|---|
| `ZERO_SAIL_QEMU` | Path to `qemu-system-x86_64(.exe)` | Legacy `FGO_EMU_QEMU`, then PATH, then common install dirs (`locate_qemu`) |
| `ZERO_SAIL_ADB` | Path to `adb(.exe)` | Legacy `FGO_EMU_ADB`, then PATH, then the WinGet Platform-Tools install on Windows (`locate_adb`) |

Legacy `FGO_EMU_*` names are honoured for compatibility. `check-qemu`
prints the same install hints when QEMU is not found.

## Code-style notes (evident from the tree)

- Rust edition 2021. The host binary's direct dependencies
  (`Cargo.toml`, version `0.1.0-pre.4`): `crossterm` + `ratatui` (the
  `play` TUI), `eframe` (the `gui` launcher), `flate2` + `sha2` (prep
  archives and frame hashes), `backhand` + `fstool` (the `image`
  pipeline's SquashFS/ext4), `reqwest` (guest-image downloads),
  `minisign` (updater signature verification, `src/signing.rs`),
  `serde` + `serde_json` (launcher settings), `sysinfo`
  (probe/RAM guard/`memsample`), and the Windows-only `windows` crate
  (mouse bridge, input probe, native probe IOCTLs).
- Pure-function cores with inline `#[cfg(test)]` unit tests beside
  them: `recommend_accel` in `probe.rs`, and `build_args` substring
  assertions (accel/memory/QMP, guest boot args, Android devices,
  `-loadvm` emission, and that the snapshot hooks emit *no* QEMU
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
- Prep follows one shape: `zero-sail prep` parses its own flags
  (`--guest`, `--version`, `--force`), reuses cached files under
  `images/` by default, and pins sizes/SHA-256 where upstream provides
  them (`src/prep.rs`).

### Harness boot-speedup patch (in tree, `f1b8c12`)

- **Question:** Which harness changes are in tree, and are their savings
  measured?
- **Setup:** not a guest-tuple candidate; the P1-P9 entries below are unchanged.
- **Result:** **Harness boot-speedup patch: in tree (`f1b8c12`).** This is not a
  guest-tuple candidate (P1–P9 below are unchanged). It contains:

  - `--no-reinstall` install-skip on an operator-asserted persistent disk.
    `pm path`/package verify still runs, and `--skip-install` dominates.
  - Boot-poll tightening: first attempt 15 s → 5 s, then a 2 s cadence once
    adbd answers, with batched release/model.
  - Keyguard-dismiss poll replacing the fixed 3 s/2 s sleeps.
  - adb-root answer poll.
  - Batched `pm path`+`dumpsys` and immersive-seed shells.
  - Foreground poll inside the first 6 s launch window.

  Estimated savings (estimates, never measured; work paused 2026-12-13): WHPX
  spawn→monkey 59 s → ~47–53 s; TCG cold −12–25 s; plus install actuals when
  `--no-reinstall` is used.

  The headline item is an upstream QEMU fix merged after 11.1.0: commit
  [`3e985595ce`](https://gitlab.com/qemu-project/qemu/-/commit/3e985595ce6fb3b87021137aa49ea661f0c71eb8)
  (WHPX XSAVE-state error handling) and commit
  [`b63d6420ad`](https://gitlab.com/qemu-project/qemu/-/commit/b63d6420ad98510ff5bdb34ca0e83d7a29bb6719)
  (dynamic CPUID[0xD] EBX forwarding). Issue
  [#5031](https://gitlab.com/qemu-project/qemu/-/work_items/5031) reports that
  backporting both made `failed to get xsave state` disappear on an Intel host
  running 11.1.3; issue
  [#4196](https://gitlab.com/qemu-project/qemu/-/work_items/4196), filed against
  11.1.0, is the XSAVE buffer-length mismatch. Issue
  [#4385](https://gitlab.com/qemu-project/qemu/-/work_items/4385) (AMD
  VP-exit-4) reportedly persisted on `q35` machine type across upstream WHPX
  patches. These are upstream reports; P1 was tested locally 2026-12-11 and
  failed. This is not an established or locally verified fix.
- **Conclusion:** estimates only; P1 negative locally.
