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

![Zero Sail GUI launcher: guest profiles on the left, per-profile
QEMU settings (accelerator, vCPUs, RAM, display, audio) on the right,
serial log at the bottom](docs/assets/gui-polish.png)

*The `zero-sail gui` launcher on an empty checkout — profiles read
"missing" until `zero-sail prep` (or `setup`) fetches the guest files.
The TUI twin (`zero-sail play`) shares the same settings file.*

## Highlights

- **Three guest profiles** boot from one CLI: Android-x86 9, BlissOS 15
  and BlissOS 16, each with its own data disk and ARM bridge.
- **Hands-off evidence capture**: timed screendumps, full logcat,
  `smaps`/`maps`, in-guest PC sampling, stall snapshots and network
  strace where the guest allows it.
- **Snapshot and resume**: capture QEMU VM state after boot, restore it
  instead of cold-booting, checkpoint at the end of a run.
- **Interactive launchers** (`zero-sail play` TUI and `zero-sail gui`
  egui window, sharing one settings file): pick a profile, start and
  stop the VM, edit settings and tail the serial log — plus FGO
  launch and checkpoint management in the TUI.
- **First-run wizard** (`zero-sail setup`), disk-file checkpoints
  (`zero-sail checkpoint`), and leaner disks: the data disk exposes
  discard to the guest, but scratch tests measured no host reclaim
  through guest TRIM paths; `zero-sail disk info|snapshots|compact`
  inspects the image and compact reclaims space offline.
- **RAM evidence** (`zero-sail memsample`): read-only host+guest RAM
  sampling to JSONL, so the `-m 6144` (6 GiB) guest-RAM A/B is decided
  from data, not guesses.
- **Mouse-to-touch bridge** for the SDL window, plus host-side FPS and
  boot-timing tools.
- **All Rust**: prep, diagnostics and analysis are subcommands of the
  same binary (no Python).

## What it does / doesn't do

**Does:**

- Boots Android-x86 9, BlissOS 15 and BlissOS 16 guests in QEMU and
  drives them over QMP/serial/adb, capturing screendumps, logcat,
  memory maps and PC samples as evidence.
- Launches either headless (screendump-driven) or windowed with the
  mouse-to-touch bridge, from the CLI, the `play` TUI or the `gui`
  window.
- Persists each guest on its own data disk (discard args attached;
  guest-TRIM reclaim not measured — offline compact is the measured
  reclaim path, see usage.md Storage), checkpoints it as a host-side
  file copy, and can restore internal snapshots instead of cold-booting.

**Doesn't:**

- Bundle anyone's FGO APK splits or Android guest images — you supply
  both, and prep downloads only the official guest/tool images.
- Bypass Play Integrity/anti-tamper, modify the game, or unlock its
  frame rate. There is no 60 FPS claim, and no claim that LDPlayer
  runs FGO battle at 144 FPS (retracted: battle presented at ~33 ms
  median in the user-driven capture; 144 unique frames were verified
  only at Name Entry idle — see [results.md](docs/results.md)).
- Promise a finished product: no tagged stable release, icon or
  installer yet (the first-run UX half is done; packaging is not).

## Status

Status (December 2026) — a research-prototype milestone tracker, not a
product claim. Headline numbers, recorded rather than promised:

| Headline | Recorded state |
|---|---|
| Battle presentation | Median 33.0 FPS, mean 27.3 FPS in the recorded battle capture (SF ring p50 30.3 ms) — but 30 FPS stable is not yet achieved (a stutter tail remains). E1/E5 title/map tests found production ≈ presents (~34-35 ms), invariant at 144 Hz |
| Audio | Working (host audio by default; mutes only while dragging the QEMU window) |
| Input | Working via the Rust mouse-to-touch bridge (taps/drags/scroll land as real touches); `--usb-tablet` remains experimental |
| Guest RAM | 6144 MiB (6 GiB) is the default for fgo-test and the launchers (since 69ae8f4); boot-android remains 4096 MiB; --memory overrides. Battle windows at 6144 MB: min MemAvailable 3.30 GiB, swap delta 0, no LMK |

| Area | Status | Notes |
|---|---|---|
| FGO runs under QEMU/WHPX | Done | Boots on all three guest profiles (Rank S) and reaches gameplay in the Android guest. Bliss 16 arm64 needs TCG on the tested host. |
| Game progress | Partial | Bliss 16/TCG: title + login, tutorial to `BattleScene` setup (Rank B + D). Bliss 15 arm64/WHPX: tutorial battle fought and resolved (Rank EX). Bliss 15 ARM32: 1.37 GB download done, title-load crash (Rank C+). Android-x86 9: disclaimer, then a stall (Rank A). |
| Storage | Done | ISO volume-label bug fixed (`tools/iso-label`); `/sdcard` mounts reliably. Persistent `DATA=` disk per profile (discard args attached, but guest-TRIM host reclaim was not measured on the tested IDE/sda image), disk-file checkpoints, and `zero-sail disk info\|snapshots\|compact` for offline inspection/reclaim. |
| Input | Working | Rust mouse-to-touch bridge (`bridge`, auto-spawned for `--window`) injects real touches FGO accepts; the experimental `--usb-tablet` path also exists (windowed only, not the shipped path). |
| Audio | Working | Host audio by default (`intel-hda`/`hda-duplex`, `dsound` on Windows); only mutes/stutters while dragging the QEMU window. |
| RAM measurement | Done | `zero-sail memsample` samples host QEMU working set/private/peak and guest meminfo/vmstat/zram to JSONL beside a run; it changes no launch argument. The `-m 6144` (6 GiB) A/B is decided from its data. |
| Hardware probe | Done | Native disk-kind enrichment (Windows `IOCTL` seek-penalty via `IOCTL_STORAGE_QUERY_PROPERTY`/`IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS`) replaces the old PowerShell/CIM lookup; every failure leaves sysinfo's value untouched. |
| 30 FPS stable | Partial (not yet stable) | Menus 30–34 FPS; battle median 33.0 FPS / mean 27.3 FPS today, but ~9.5% of frames >50 ms in the recorded capture (stutter tail) — the median sits at ~30 FPS (~33 ms), stability does not. |
| FPS unlock / 60 FPS | Not done | Presentation route closed by E1/E3/E5: production ≈ presents, no high-FPS option exposed, 144 Hz gave 28.7 FPS. >34 FPS needs faster frame production (translator/engine), not display pacing. No 144 FPS battle claim is made for any emulator (see "doesn't do" above). |
| Launchers (`play` + `gui`) | Done | TUI (`play`) and egui GUI (`gui`) share `images/launcher-settings.json`: profile picker, VM start/stop, per-profile settings and serial-log tail in both, plus FGO launch and checkpoints in the TUI and an update banner in the GUI. Settings now cover CPU model and kernel-append override (GUI/TUI parity) plus machine / VGA device / audio device / USB tablet / RAM guard; loadvm/snapshot tags, ports and the bridge toggle remain deferred knobs, not persisted settings. |
| CI | Done | Windows job runs cargo fmt --check, then cargo test + release build; Linux/macOS compile-only (cargo check --all-targets). actions/checkout is on v5 (Node 24). No clippy step runs in CI |
| Release packaging | Not done | No tagged stable release, icon or installer yet; first-run UX (`setup`), both launchers and `zero-sail update` (checksum-verified self-update from GitHub releases) exist. |

Overall: ~70/100 toward the playable milestone (30 FPS stable + audio +
seamless input) — an informal tracker estimate, not a product claim.
Audio and seamless input are in; 30 FPS *stable* is the remaining gap.

Local workspace note (2026-12-12): ~14 GiB of stale guest images was
deleted from the development machine during the storage cleanup. That
was a local-machine cleanup only — no code change, and no profile's
current data disk was touched.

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

Quick start (setup → launcher → run → housekeeping):

```bash
cargo run -- setup --guest bliss --yes       # check prereqs/files/splits; offers prep
cargo run -- prep --guest bliss              # download/extract a guest into images/
cargo run -- gui                             # graphical launcher (or: cargo run -- play)
cargo run -- fgo-test --guest bliss --window # install/launch/drive FGO
cargo run -- disk info images/bliss-data.qcow2   # disk size + snapshots; compact reclaims space
cargo run -- memsample --secs 1800 --interval 10 # in a second terminal, beside a run (RAM audit)
cargo run -- update --check                  # is a newer release available? (exit 1 = yes)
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
cargo run -- boot-android --guest bliss16 --accel tcg --cpu max --timeout 900
cargo run -- boot-android --guest bliss16 --accel tcg --cpu max \
    --snapshot-after-boot bliss16-tcg-max-smp4-8192
cargo run -- checkpoint save --profile bliss --name post-download
cargo run -- image inspect --iso images/bliss-v15.9.2.iso   # guest-image pipeline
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
| [Launcher](docs/launcher.md) | `zero-sail play` (TUI) and `zero-sail gui`: screens, keybindings, shared settings JSON |
| [Architecture](docs/architecture.md) | CLI, supervisor, QEMU/QMP/serial/adb driving, the `DATA=` disk, and run outputs |
| [Guests](docs/guests.md) | Guest profiles, kernel append lines, ARM bridges, accel/CPU constraints, prep commands |
| [Image tools](docs/image-tools.md) | `zero-sail image`: inspect/unpack/apply/pack/tree-diff for the Bliss ISO → system.sfs → system.img stack |
| [VinciOS](docs/vincios.md) | Patched-BlissOS 15.9.2 guest image (codename `vinci`, v0 Proto Border): naming, patch set, build sequence, gates — build automation in progress, boot gates pending |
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
| [Changelog](CHANGELOG.md) | Milestone log grouped by theme; latest tag v0.1.0-pre.2 (pre-release), no stable tag yet |

## Packaging

Goal: a double-clickable `zero-sail.exe` whose first run takes a user
from a clean checkout to a bootable FGO guest, without bundling anyone
else's game data. The **first-run UX half is implemented** (`zero-sail
setup`, `checkpoint`, the `play` TUI and the `gui` window); **release packaging** (icon,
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
