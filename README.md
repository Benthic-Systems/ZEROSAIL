# Zero Sail

[![CI](https://github.com/redivonaut/zero-sail/actions/workflows/ci.yml/badge.svg)](https://github.com/redivonaut/zero-sail/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/rust-2021-orange)](https://www.rust-lang.org/)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](#license)

**Run Fate/Grand Order's Android APK under QEMU on a PC, and record
exactly how far it gets.**

Zero Sail (`zero-sail`) is a Rust supervisor and launcher that boots
Android guests in QEMU, drives them over QMP, a serial socket and adb,
and captures the evidence (screendumps, logcat, memory maps, PC samples,
strace) that shows where the game blocks and why. It is a research
prototype, not a product: it does not bypass integrity checks or modify
the game, and you supply your own FGO APK splits and Android guest
images.

It is Windows-first (QEMU's `whpx` accelerator; `kvm` on Linux and `hvf`
on macOS are selected by the probe but untested). It is aimed at people
studying FGO-on-emulator behaviour, Android-on-x86 ARM translation
layers (Houdini, `ndk_translation`), or QEMU-based Android bring-up on
Windows.

## Highlights

- **Three guest profiles** boot from one CLI: Android-x86 9, BlissOS 15
  and BlissOS 16, each with its own data disk and ARM bridge.
- **Hands-off evidence capture**: timed screendumps, full logcat,
  `smaps`/`maps`, in-guest PC sampling, stall snapshots and network
  strace where the guest allows it.
- **Snapshot and resume**: capture QEMU VM state after boot, restore it
  instead of cold-booting, checkpoint at the end of a run.
- **Interactive launcher** (`zero-sail play`): pick a profile, start and
  stop the VM, launch FGO, edit settings, manage checkpoints, tail the
  serial log.
- **First-run wizard** (`zero-sail setup`) and disk-file checkpoints
  (`zero-sail checkpoint`).
- **Mouse-to-touch bridge** for the SDL window, plus host-side FPS and
  boot-timing tools.
- **All Rust**: prep, diagnostics and analysis are subcommands of the
  same binary (no Python).

## Status

Status (December 2026) — a research-prototype milestone tracker, not a
product claim:

| Area | Status | Notes |
|---|---|---|
| FGO runs under QEMU/WHPX | Done | Boots on all three guest profiles (Rank S) and reaches gameplay in the Android guest. Bliss 16 arm64 needs TCG on the tested host. |
| Game progress | Partial | Bliss 16/TCG: title + login, tutorial to `BattleScene` setup (Rank B + D). Bliss 15 arm64/WHPX: tutorial battle fought and resolved (Rank EX). Bliss 15 ARM32: 1.37 GB download done, title-load crash (Rank C+). Android-x86 9: disclaimer, then a stall (Rank A). |
| Storage | Done | ISO volume-label bug fixed (`tools/iso-label`); `/sdcard` mounts reliably. Persistent `DATA=` disk per profile plus disk-file checkpoints. |
| Input | Nearly done | Mouse-to-touch bridge working (`bridge`, auto-spawned for `--window`); the experimental `--usb-tablet` path also exists. |
| Audio | Working | Host audio by default (`intel-hda`/`hda-duplex`, `dsound` on Windows); only mutes/stutters while dragging the QEMU window. |
| 30 FPS stable | Partial | Menus 30–34 FPS; battle median ~33 FPS but ~9.5% of frames >50 ms (stutter tail). |
| FPS unlock / 60 FPS | Not done | The display path cannot reach 60; a game-side hook would be needed and carries ban/ToS risk. |
| Launcher TUI (`play`) | Done | Profile picker, VM start/stop, FGO launch, per-profile settings, checkpoints, serial-log tail. |
| Release packaging | Not done | No tagged release, icon or installer yet; first-run UX (`setup`) and the `play` TUI exist. |

Overall: ~70/100 toward the playable milestone (30 FPS stable + audio +
seamless input) — an informal tracker estimate, not a product claim.

Rank definitions are [below](#rank-scale-what-done-means-for-research);
the evidence is in [Phase 4 results](#phase-4-results-so-far) and
[results.md](docs/results.md).

## Install and build

### Prerequisites (Phase 1+)

- **QEMU** — `qemu-system-x86_64` on PATH, or set `ZERO_SAIL_QEMU`.
- **Android platform-tools** — `adb`, or set `ZERO_SAIL_ADB`.
- **Windows only:** the `HypervisorPlatform` optional feature for WHPX.
  Check it in an elevated PowerShell:

```powershell
Get-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform
```

TCG (software emulation) does not need the feature. Step-by-step install
help: [user guide](docs/user-guide.md#1-install-prerequisites).

### Build and test

```bash
cargo build --release   # target/release/zero-sail.exe
cargo test              # unit tests (no QEMU or adb needed)
```

## Usage

Quick start:

```bash
cargo run -- prep --guest bliss              # download/extract a guest into images/
cargo run -- boot-android --guest bliss      # prove it boots (Rank S)
cargo run -- fgo-test --guest bliss --window # install/launch/drive FGO
cargo run -- play                           # interactive launcher (TUI)
```

- Put your own FGO splits under `images/fgo/<abi>/` first (`fgo-test`
  defaults to `images/fgo/armeabi_v7a`).
- `--window` opens the SDL window and auto-spawns the Rust input bridge.
  The first click grabs the pointer; Ctrl+Alt+G releases it.
- Bliss 16's arm64 bundle needs `--accel tcg --cpu max` on the tested host
  and is slow — allow many `--rounds`.
- `zero-sail setup` checks prerequisites, guest files and splits, then
  prints the exact next command.

More examples:

```bash
cargo run -- probe --json                    # machine-readable hardware report
cargo run -- boot-android --guest bliss16 --accel tcg --cpu max --rounds 30
cargo run -- boot-android --guest bliss16 --accel tcg --cpu max \
    --snapshot-after-boot bliss16-tcg-max-smp4-8192
cargo run -- checkpoint save --profile bliss --name post-download
```

Every subcommand, with examples and the shared flags, is in
[docs/usage.md](docs/usage.md); `zero-sail help` prints the built-in
text.

## Rank scale (what "done" means for research)

Formerly called tiers; the letters are retained.

Listed in the order the game flow reaches them (download before title,
despite the B/C lettering). Modifiers: `+` = milestone fully completed
(exceeds the minimum definition); `−` = milestone entered but not achieved
(e.g. its loading screen/dialog reached, the milestone itself not rendered).

- **S** — Android boots under this launcher
- **A** — FGO installs/launches (splash screen)
- **C** — Asset download progresses
- **B** — Title screen renders, touch input works
- **D** — Login reached (integrity/emulator checks may block here; a clean,
      documented rejection is a valid result)
- **EX** — beyond the standard scale: reserved for results past Rank D
      (e.g. sustained tutorial/gameplay). Unquantifiable/outside this
      ladder; reached on Bliss 15 arm64 WHPX (2026-12-11 r4).

### Quick glossary

- **WHPX** — Windows Hypervisor Platform, QEMU's hardware accelerator on
  Windows (fast; uses real CPU virtualization).
- **TCG** — QEMU's software CPU emulation (Tiny Code Generator): works
  without hardware virtualization, but much slower.
- **VA** — virtual address space, the memory a process can address;
  32-bit processes cap at 4 GiB.
- **Houdini / `ndk_translation`** — ARM-to-x86 translation layers inside
  some Android guests that let ARM apps run (Houdini on Android-x86 and
  Bliss 15; `ndk_translation` on Bliss 16).
- **smaps / RSS** — `/proc/<pid>/smaps` reports a process's memory
  mappings; RSS (resident set size) is the RAM actually held for it.
- **Rank modifiers** — `+` = milestone completed beyond the minimum;
  `−` = milestone entered but not achieved.
- **Run IDs** — `rN` = an FPS measurement round; `RN` = a bring-up
  experiment run (e.g. R4c). Results carry their date.

## Phase 4 results so far

FGO v2.141.1, from user-supplied splits in `images/fgo/` (never
committed). Normal flow: Type-Moon logo → fiction disclaimer → CONNECTING
→ data-update dialog (1.37 GB) → title → login/tutorial.

| Guest | Bundle | Accelerator | Furthest reached | First blocker |
|---|---|---|---|---|
| Android-x86 9.0-r2 | armeabi-v7a | WHPX | Disclaimer (Rank A) | Post-disclaimer stall |
| Bliss 15.9.2 (Android 12) | armeabi-v7a | WHPX | Download complete (Rank C+) | Title-load crash: 32-bit VA exhaustion |
| Bliss 15.9.2 | arm64-v8a | WHPX, enriched default `-cpu` | Battle entered + combat resolved (Rank EX, 2026-12-11 r4); VirGL combat measured 2026-12-12 | Bare `qemu64` dies instantly (`0xdead0000`); VirGL arm64 r1 never launched (superseded — the `_arcvm`/1024×768 shape works) |
| Bliss 16.9.7 (Android 13) | arm64-v8a | WHPX | Installs only | `ndk_translation` F16C check; SIGILL if VEX exposed |
| Bliss 16.9.7 | arm64-v8a | TCG, `-cpu max` | Login reached — tutorial flow to `BattleScene` setup (Rank B + Rank D) | TCG load times (~15 min title LOADING); WHPX arm64 blocked upstream |

Rank D was reached on Bliss 16/TCG (2026-12-11, fresh install) and Rank EX
on Bliss 15 arm64/WHPX (2026-12-11 r4: tutorial battle entered and combat
resolved, tutorial only). Rank EX is **not** claimed for Bliss 16: its
endpoint was still TIPS LOADING into battle. Existing-save transfer
(引継ぎ) was not tested on either run.

Full evidence, caveats and per-guest narratives:
[results.md](docs/results.md).

## Documentation

| Doc | What it covers |
|---|---|
| [Usage](docs/usage.md) | Subcommands with examples, plus the shared flags |
| [User guide](docs/user-guide.md) | Clean-Windows first run: prerequisites, guest prep, first boot, your own splits, screens and timings |
| [Launcher](docs/launcher.md) | `zero-sail play`: TUI screens, keybindings, settings JSON |
| [Architecture](docs/architecture.md) | CLI, supervisor, QEMU/QMP/serial/adb driving, the `DATA=` disk, and run outputs |
| [Guests](docs/guests.md) | Guest profiles, kernel append lines, ARM bridges, accel/CPU constraints, prep commands |
| [Image tools](docs/image-tools.md) | `zero-sail image`: inspect/unpack/apply/pack/tree-diff for the Bliss ISO → system.sfs → system.img stack |
| [Snapshots](docs/snapshots.md) | Snapshot capture/restore flags, tag rules, and restore trade-offs |
| [Results](docs/results.md) | The detailed Phase 4 evidence behind the table above |
| [Troubleshooting](docs/troubleshooting.md) | Recorded failure signatures: symptom → cause → fix/diagnostic |
| [Diagnostics](docs/diagnostics.md) | Automatic and manual captures, in-guest tool builds, frame naming, QMP notes |
| [Optimization](docs/optimization.md) | Single-variable boot/load experiments, measured baselines, lever table |
| [FAQ](docs/faq.md) | Honest answers and known limitations |
| [Compatibility](docs/compatibility.md) | Tested QEMU/adb/guest versions, host caveats, per-guest Ranks, untested combinations |
| [Platforms](docs/platforms.md) | Windows/Linux/macOS support matrix and platform-assumption audit |
| [Development](docs/development.md) | Build/test commands, repo layout, environment variables, `images/` policy |
| [Packaging](docs/packaging.md) | First-run UX (implemented) and release-packaging analysis |
| [Changelog](CHANGELOG.md) | Milestone log grouped by theme; no tagged releases yet |

## Packaging

Goal: a double-clickable `zero-sail.exe` whose first run takes a user
from a clean checkout to a bootable FGO guest, without bundling anyone
else's game data. The **first-run UX half is implemented** (`zero-sail
setup`, `checkpoint`, and the `play` TUI); **release packaging** (icon,
portable zip vs installer, signing) is planned/undecided — see
[docs/packaging.md](docs/packaging.md).

## Contributing

Issues and pull requests are welcome. Start with
[CONTRIBUTING.md](CONTRIBUTING.md) (build/test commands, repo layout,
`images/` policy, Rank terminology, PR expectations) and
[SECURITY.md](SECURITY.md) for the local threat model and vulnerability
reporting.

Release build: `cargo build --release` → `zero-sail.exe`. First-run UX is
`zero-sail setup` plus the `play` TUI and the `gui` launcher; `zero-sail help`
lists them. `zero-sail update` self-updates the exe from the repo's GitHub
releases (checksum-verified zip swap; see
[docs/packaging.md](docs/packaging.md#6-self-update-mvp-implemented-2026-12-12)).

## Non-goals

No bypassing Play Integrity / anti-tamper, no redistributing FGO or
Android images, no modifying the game. Use only with your own account/APK
at your own risk — emulators are unsupported by the publisher.

## License

Dual-licensed under MIT OR Apache-2.0 (`LICENSE-MIT` / `LICENSE-APACHE`;
`Cargo.toml` declares the same). This covers the Zero Sail code only: QEMU
is an external process we launch (its own GPL terms apply to it), guest
images are downloaded under their own licenses, and FGO itself is
user-supplied and not covered — see Non-goals above.
