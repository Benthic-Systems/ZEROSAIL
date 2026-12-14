# Zero Sail

[![CI](https://github.com/redivonaut/zero-sail/actions/workflows/ci.yml/badge.svg)](https://github.com/redivonaut/zero-sail/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/rust-2021-orange)](https://www.rust-lang.org/)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](#license)

**Goal: Fate/Grand Order playable at a stable 30 FPS under QEMU/WHPX on Windows — with
working audio and seamless input, and emulator-class performance.**

> **OPERATION ZERO SAIL** — surface at 30 FPS (anim p90 ≤33.3 ms).

Zero Sail aims at LDPlayer-class performance, clean-room: our own launcher and emulator
work, your own FGO files, no game modification.

Zero Sail (`zero-sail`) is a Rust supervisor and launcher that boots Android *guests* —
virtual Android PCs inside QEMU, the emulator program — drives them over QMP, a serial
socket and adb, and captures evidence of where the game blocks. A research prototype, not a
product: no integrity-check bypass, no game modification; you supply your own FGO APK splits
and Android guest images.

Windows-first: QEMU's `whpx` accelerator is WHPX (Windows Hypervisor Platform — real CPU
virtualization, fast); `kvm` (Linux) and `hvf` (macOS) are selected by the probe but
untested. Aimed at studying FGO-on-emulator behaviour, Android-on-x86 ARM translation
(Houdini/`ndk_translation`: layers letting ARM apps run on x86 guests), or QEMU-based
Android bring-up on Windows.

![Zero Sail GUI launcher: guest profiles on the left, per-profile
QEMU settings (accelerator, vCPUs, RAM, display, audio) on the right, serial log at the
bottom](docs/assets/gui-polish.png)

*The `zero-sail gui` launcher on an empty checkout — profiles read "missing" until
`zero-sail prep` (or `setup`) fetches the guest files. The TUI twin (`zero-sail play`)
shares the same settings file.*

## TL;DR

Goal: Fate/Grand Order playable at a stable 30 FPS under QEMU/WHPX on Windows — with
working audio and seamless input, and emulator-class performance. Zero Sail runs your own
FGO APK in an Android guest under QEMU/WHPX and records where the game blocks and why. You
need QEMU, adb, and your own FGO splits and guest images (see [Try it](#try-it) below). It
plays FGO — on Bliss 15 arm64/WHPX the tutorial battle is fought and resolved — but battle
presentation in the recorded capture (median 33.0 FPS, mean 27.3 FPS) is not yet stable at
30 FPS.

## Try it

On Windows, with QEMU and adb installed ([Prerequisites](#prerequisites-phase-1) below; full
[user guide](docs/user-guide.md#1-install-prerequisites)):

```bash
cargo build --release
cargo run -- setup --guest bliss --yes  # checks prereqs/files/splits; offers prep
cargo run -- prep --guest bliss          # download/extract a guest into images/
cargo run -- gui                         # graphical launcher (or: cargo run -- play)
```

Put your own FGO splits under `images/fgo/<abi>/` first (`fgo-test` defaults to
`images/fgo/armeabi_v7a`), then run `cargo run -- fgo-test --guest bliss --window`.

## What it does / doesn't do

**Does:**

- Boots Android-x86 9, BlissOS 15 and BlissOS 16 guests in QEMU (each with its own data disk
  and ARM bridge), headless (screendump-driven) or windowed with the mouse-to-touch bridge,
  from the CLI, the `play` TUI or the `gui` window.
- Captures evidence hands-off: timed screendumps, full logcat, `smaps`/`maps`, in-guest PC
  samples, stall snapshots and network strace where the guest allows it, plus host-side FPS
  and boot-timing tools.
- Persists each guest on its own data disk, captures QEMU VM state after boot as internal
  snapshots to restore instead of cold-booting, and checkpoints runs as host-side file
  copies (`zero-sail checkpoint`).
- Gives interactive launchers (`play` TUI and `gui` egui window, sharing one settings file):
  pick a profile, start/stop the VM, edit settings and tail the serial log — plus FGO launch
  and checkpoint management in the TUI.
- Provides the first-run wizard (`zero-sail setup`), offline disk tools
  (`zero-sail disk info|snapshots|compact`: compact reclaims space offline; guest TRIM
  paths measured no host reclaim) and read-only RAM sampling (`zero-sail memsample`) to
  JSONL. All Rust (no Python): prep, diagnostics and analysis are subcommands of the same
  binary. Details in Status below.

**Doesn't:**

- Bundle anyone's FGO APK splits or Android guest images — you supply both, and prep
  downloads only the official guest/tool images.
- Bypass Play Integrity/anti-tamper, modify the game, or unlock its frame rate. There is no
  60 FPS claim, and no claim that LDPlayer runs FGO battle at 144 FPS (retracted: battle
  presented at ~33 ms median in the user-driven capture; 144 unique frames were verified
  only at Name Entry idle — see [results.md](docs/results.md)).
- Promise a finished product: no tagged stable release (latest tag v0.1.0-pre.4,
  pre-release), icon or installer yet — the first-run UX half is done; packaging is not.

## Status

Status (December 2026) — a research-prototype milestone tracker, not a product claim;
numbers recorded, not promised. This is the one canonical status table; per-guest evidence
is in [Phase 4 results](#phase-4-results-so-far) below.

| Area | Status | Recorded state |
|---|---|---|
| Battle presentation | Partial (not yet stable) | Production-bound, not display-bound: battle frame production is ~34 ms median against the 33.3 ms budget for a stable 30 FPS, and animation p90 is 60–73 ms (~2× that budget). In the dated recorded capture: median 33.0 FPS, mean 27.3 FPS (SF ring p50 30.3 ms); menus 30–34 FPS; ~9.5% of frames >50 ms (stutter tail) — the median sits near 30 FPS, stability does not, so stable 30 FPS is not yet achieved |
| FPS unlock / 60 FPS | Not done | Display/presentation route is closed: the game produces frames at ~34–35 ms (title/map tests), essentially unchanged at 144 Hz (which gave 28.7 FPS), and no in-game high-FPS option is exposed. Getting past ~34 FPS needs faster frame production (translator/engine), not display pacing — but translator replacement **closed 2026-12-13** (Houdini 14 blobs byte-identical to LD's; A14 transplant flat), so no gauge-moving lever remains. Editing the game is a non-goal (see [Non-goals](#non-goals)). No 144 FPS battle claim for any emulator (see "doesn't do" above) |
| Game progress | Partial | Bliss 15 arm64/WHPX: Rank EX (tutorial battle fought and resolved). Bliss 16/TCG: Rank B + D (title + login, tutorial to `BattleScene` setup). Bliss 15 ARM32: Rank C+ (download done, title-load crash). Android-x86 9: Rank A (disclaimer, then stall). Details: [Phase 4 results](#phase-4-results-so-far) below |
| FGO runs under QEMU/WHPX | Done | Boots on all three guest profiles (Rank S), reaches gameplay in the Android guest. Bliss 16 arm64 needs TCG on the tested host |
| Audio | Working | Host audio by default (`intel-hda`/`hda-duplex`, `dsound` on Windows); mutes/stutters only while dragging the QEMU window |
| Input | Working | Rust mouse-to-touch bridge (`bridge`, auto-spawned for `--window`): taps/drags/scroll land as real touches FGO accepts; experimental `--usb-tablet` (windowed only, not the shipped path) also exists |
| Guest RAM & measurement | Done | 6144 MiB (6 GiB) default for fgo-test and the launchers (since 69ae8f4); boot-android remains 4096 MiB; `--memory` overrides. Battle windows at 6144 MB: min MemAvailable 3.30 GiB, swap delta 0, no LMK. `zero-sail memsample` samples host QEMU working set/private/peak and guest meminfo/vmstat/zram to JSONL beside a run, read-only, changing no launch argument — so the `-m 6144` (6 GiB) A/B is decided from data, not guesses |
| Storage | Done | ISO volume-label bug fixed (`tools/iso-label`); `/sdcard` mounts reliably. Persistent `DATA=` disk per profile: discard args attached, but guest-TRIM host reclaim not measured on the tested IDE/sda image (scratch tests: no host reclaim through guest TRIM paths; offline compact is the measured reclaim path, see usage.md Storage). Disk-file checkpoints; `zero-sail disk info\|snapshots\|compact` for offline inspection/reclaim |
| Launchers (`play` + `gui`) | Done | `play` TUI and `gui` share `images/launcher-settings.json`: profile picker, VM start/stop, per-profile settings, serial-log tail in both; FGO launch and checkpoints in the TUI; update banner in the GUI. Settings cover CPU model and kernel-append override (GUI/TUI parity) plus machine/VGA/audio device/USB tablet/RAM guard; loadvm/snapshot tags, ports and bridge toggle are deferred knobs, not persisted settings |
| Hardware probe & CI | Done | Probe: native disk-kind enrichment (Windows `IOCTL` seek-penalty via `IOCTL_STORAGE_QUERY_PROPERTY`/`IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS`) replaces the old PowerShell/CIM lookup; failures leave sysinfo's value untouched. CI: Windows runs `cargo fmt --check`, then cargo test + release build; Linux/macOS run `cargo test` in CI (runtime still untested); `actions/checkout` v5 (Node 24); no clippy step |
| Release packaging | Not done | No tagged stable release (latest tag v0.1.0-pre.4, pre-release), icon or installer yet; `setup`, both launchers and `zero-sail update` (checksum-verified, plus a minisign gate over `SHA256SUMS.txt` whose pins are empty placeholders today — it warns `not-configured` and proceeds checksum-only, fail-closed once real keys are pinned) from GitHub releases exist — see [Packaging](#packaging) |

Overall: **45/100** toward the goal — audio and seamless input are done; battle-animation
p90 is **60.2 ms** (canonical) against the 33.3 ms budget, so stable 30 FPS is **not
achieved**. P(stable-30) is held at **12% (6–25)**; the score/gauge move only on a scored,
matched anim-only window. Investigation **paused 2026-12-13** at the user's request. Best
evidence: [experiments.md](docs/experiments.md), [results.md](docs/results.md),
[optimization.md](docs/optimization.md).

Local workspace note (2026-12-12): ~14 GiB of stale guest images was deleted from the
development machine during the storage cleanup. Local-machine cleanup only — no code change,
no profile's current data disk touched. Rank definitions:
[below](#rank-scale-what-done-means-for-research); evidence: [Phase 4
results](#phase-4-results-so-far), [results.md](docs/results.md).

## Install and build

### Prerequisites (Phase 1+)

- **QEMU** — `qemu-system-x86_64` on PATH, or set `ZERO_SAIL_QEMU`.
- **Android platform-tools** — `adb`, or set `ZERO_SAIL_ADB`.
- **Windows only:** the `HypervisorPlatform` optional feature for WHPX. Check it in an
  elevated PowerShell:

```powershell
Get-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform
```

TCG (software emulation) does not need the feature. Step-by-step install help: [user
guide](docs/user-guide.md#1-install-prerequisites).

### Build and test

```bash
cargo build --release   # target/release/zero-sail.exe
cargo test              # unit tests (no QEMU or adb needed)
```

## Usage

Try-it commands above, plus housekeeping:

```bash
cargo run -- fgo-test --guest bliss --window # install/launch/drive FGO
cargo run -- disk info images/bliss-data.qcow2   # disk size + snapshots; compact reclaims space
cargo run -- memsample --secs 1800 --interval 10 # in a second terminal, beside a run (RAM audit)
cargo run -- update --check                  # is a newer release available? (exit 1 = yes)
```

- `--window` opens the SDL window and auto-spawns the Rust input bridge. The first click
  grabs the pointer; Ctrl+Alt+G releases it.
- Bliss 16's arm64 bundle needs `--accel tcg --cpu max` on the tested host and is slow —
  allow many `--rounds`.
- `zero-sail setup` checks prerequisites, guest files and splits, then prints the exact next
  command.

More examples:

```bash
cargo run -- probe --json                    # machine-readable hardware report
cargo run -- boot-android --guest bliss16 --accel tcg --cpu max --timeout 900
cargo run -- boot-android --guest bliss16 --accel tcg --cpu max \
    --snapshot-after-boot bliss16-tcg-max-smp4-8192
cargo run -- checkpoint save --profile bliss --name post-download
cargo run -- image inspect --iso images/bliss-v15.9.2.iso   # guest-image pipeline
```

Every subcommand, with examples and the shared flags, is in [docs/usage.md](docs/usage.md);
`zero-sail help` prints the built-in text.

## Rank scale (what "done" means for research)

Formerly called tiers; the letters are retained. Listed in the order the game flow reaches
them (download before title, despite the B/C lettering). Modifiers: `+` = milestone fully
completed (exceeds the minimum definition); `−` = milestone entered but not achieved (e.g.
its loading screen/dialog reached, the milestone itself not rendered).

- **S** — Android boots under this launcher
- **A** — FGO installs/launches (splash screen)
- **C** — Asset download progresses
- **B** — Title screen renders, touch input works
- **D** — Login reached (integrity/emulator checks may block here; a clean, documented
  rejection is a valid result)
- **EX** — beyond the standard scale: reserved for results past Rank D (e.g. sustained
  tutorial/gameplay). Unquantifiable/outside this ladder; reached on Bliss 15 arm64 WHPX
  (2026-12-11 r4).

### Quick glossary

- **WHPX** — Windows Hypervisor Platform, QEMU's Windows hardware accelerator (fast; real
  CPU virtualization).
- **TCG** — QEMU's software CPU emulation (Tiny Code Generator): no hardware virtualization
  needed, but much slower.
- **VA** — virtual address space, the memory a process can address; 32-bit processes cap
  at 4 GiB.
- **Houdini / `ndk_translation`** — ARM-to-x86 translation layers letting ARM apps run
  (Houdini on Android-x86 and Bliss 15; `ndk_translation` on Bliss 16).
- **smaps / RSS** — `/proc/<pid>/smaps` memory mappings; RSS (resident set size) is RAM
  actually held.
- **Run IDs** — `rN` = FPS measurement round; `RN` = bring-up experiment run (e.g. R4c).
  Results carry their date.

## Phase 4 results so far

FGO v2.141.1, from user-supplied splits in `images/fgo/` (never committed). Normal flow:
Type-Moon logo → fiction disclaimer → CONNECTING → data-update dialog (1.37 GB) → title →
login/tutorial. VirGL is QEMU's virtual-GPU renderer.

| Guest | Bundle | Accelerator | Furthest reached | First blocker |
|---|---|---|---|---|
| Android-x86 9.0-r2 | armeabi-v7a | WHPX | Disclaimer (Rank A) | Post-disclaimer stall |
| Bliss 15.9.2 (Android 12) | armeabi-v7a | WHPX | Download complete (Rank C+) | Title-load crash: 32-bit VA exhaustion |
| Bliss 15.9.2 | arm64-v8a | WHPX, enriched default `-cpu` | Battle entered + combat resolved (Rank EX, 2026-12-11 r4); VirGL combat measured 2026-12-12 | Bare `qemu64` dies instantly (`0xdead0000`); VirGL arm64 r1 never launched (superseded — the `_arcvm`/1024×768 shape works) |
| Bliss 16.9.7 (Android 13) | arm64-v8a | WHPX | Installs only | `ndk_translation` F16C check; SIGILL if VEX exposed |
| Bliss 16.9.7 | arm64-v8a | TCG, `-cpu max` | Login reached — tutorial flow to `BattleScene` setup (Rank B + Rank D) | TCG load times (~15 min title LOADING); WHPX arm64 blocked upstream |

Rank D was reached on Bliss 16/TCG (2026-12-11, fresh install) and Rank EX on Bliss 15
arm64/WHPX (2026-12-11 r4: tutorial battle entered and combat resolved, tutorial only). Rank
EX is **not** claimed for Bliss 16: its endpoint was still TIPS LOADING into battle.
Existing-save transfer (引継ぎ) was not tested on either run. Full evidence, caveats and
per-guest narratives: [results.md](docs/results.md).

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
| [Experiments](docs/experiments.md) | Performance experiments: method, results, findings, limitations (paused 2026-12-13) |
| [Optimization](docs/optimization.md) | Single-variable boot/load experiments, measured baselines, lever table |
| [FAQ](docs/faq.md) | Honest answers and known limitations |
| [Compatibility](docs/compatibility.md) | Tested QEMU/adb/guest versions, host caveats, per-guest Ranks, untested combinations |
| [Platforms](docs/platforms.md) | Windows/Linux/macOS support matrix and platform-assumption audit |
| [Development](docs/development.md) | Build/test commands, repo layout, environment variables, `images/` policy |
| [Packaging](docs/packaging.md) | First-run UX (implemented) and release-packaging analysis |
| [Changelog](CHANGELOG.md) | Milestone log grouped by theme; latest tag v0.1.0-pre.4 (pre-release), no stable tag yet |

## Packaging

Goal: a double-clickable `zero-sail.exe` whose first run takes a user from a clean checkout
to a bootable FGO guest, without bundling anyone else's game data. The **first-run UX half
is implemented** (`zero-sail setup`, `checkpoint`, the `play` TUI and the `gui` window);
**release packaging** is partly automated: each pre-release tag publishes the
portable Windows zip, experimental Linux/macOS tarballs and a regenerated
`SHA256SUMS.txt` automatically (the shipped archives contain only the binary —
the docs-in-zip layout proposed in packaging.md §2 was never adopted); still
open are the icon, an installer, a stable release process and the signing
ceremony (placeholder pins — see below) — see
[docs/packaging.md](docs/packaging.md).

## Contributing

Issues and pull requests are welcome. Start with [CONTRIBUTING.md](CONTRIBUTING.md)
(build/test commands, repo layout, `images/` policy, Rank terminology, PR expectations) and
[SECURITY.md](SECURITY.md) for the local threat model and vulnerability reporting.

Release build: `cargo build --release` → `zero-sail.exe`; `zero-sail help` lists the
first-run UX (`setup`, `play`, `gui`). `zero-sail update` self-updates from GitHub releases
(checksum-verified zip swap, plus a detached-minisign gate over `SHA256SUMS.txt`
whose pins are empty placeholders today — it warns `not-configured` and proceeds
checksum-only, fail-closed once real keys are pinned; see
[docs/packaging.md](docs/packaging.md#6-self-update-mvp-implemented-2026-12-12)).

## Non-goals

No bypassing Play Integrity / anti-tamper, no redistributing FGO or Android images, no
modifying the game. Use only with your own account/APK at your own risk — emulators are
unsupported by the publisher.

## License

Dual-licensed under MIT OR Apache-2.0 (`LICENSE-MIT` / `LICENSE-APACHE`; `Cargo.toml`
declares the same). This covers the Zero Sail code only: QEMU is an external process we
launch (its own GPL terms apply to it), guest images are downloaded under their own
licenses, and FGO itself is user-supplied and not covered — see Non-goals above.
