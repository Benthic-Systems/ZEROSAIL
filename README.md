# ZEROSAIL

[![CI](https://github.com/Benthic-Systems/ZEROSAIL/actions/workflows/ci.yml/badge.svg)](https://github.com/Benthic-Systems/ZEROSAIL/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/rust-2021-orange)](https://www.rust-lang.org/)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](#license)

ZEROSAIL is a Rust research supervisor that boots Android guests in QEMU and
records how far Fate/Grand Order (FGO) gets. It runs on Windows with QEMU's
WHPX (Windows Hypervisor Platform) accelerator, needs your own FGO files, and
has not reached its 30 FPS target. This is a prototype, not a product.

## Status

> [!CAUTION]
> Stable 30 FPS is **not achieved**. Battle-animation p90 is 60.2 ms against a
> 33.3 ms budget. [Score 45/100](docs/experiments/score-and-gauge.md), [gauge 10% (6-25)](docs/experiments/score-and-gauge.md), Part 1 investigation paused
> 2026-12-13. No stable release; latest pre-release is `v0.1.0-pre.4`.
> The 30 FPS target is the battle-animation rate FGO needs for smooth play; the
> scored test is p90 animation frame time against 33.3 ms (see
> [score and gauge](docs/experiments/score-and-gauge.md)).

## Rank scale

Ranks describe research progress, not a finished product. Modifiers: `+` means
the milestone was fully completed; `-` means it was entered but not reached.

- **Rank S**: Android boots under this launcher.
- **Rank A**: FGO installs and launches.
- **Rank C**: The asset download progresses.
- **Rank B**: The title screen renders and touch input works.
- **Rank D**: Login is reached; emulator checks may still block there.
- **Rank EX**: Beyond Rank D, such as tutorial combat resolved. Not claimed for
  every guest.

The letters follow game flow, so Rank C comes before Rank B. "Tier" is an old
name for Rank; use "Rank" everywhere (for FGO progress ranks; the VinciOS plan
uses Tier 1/2/3 for its stages — see docs/experiments/vincios.md).

## Results at a glance

| Guest | Bundle | Accelerator | Best rank reached | Blocked by | Details |
|---|---|---|---|---|---|
| Android-x86 9 | armeabi-v7a | WHPX | Rank A | Post-disclaimer stall | [Stall and Houdini transplant](docs/experiments/android-x86-9.md) |
| Bliss 15 | armeabi-v7a | WHPX | Rank C+ | Title-load crash from 32-bit VA exhaustion | [ARM32 evidence](docs/experiments/bliss15-arm32.md) |
| Bliss 15 | arm64-v8a | WHPX | Rank EX | Bare `qemu64` fails; translator cost | [arm64 evidence](docs/experiments/bliss15-arm64.md) |
| Bliss 16 | arm64-v8a | WHPX | Not reached | `ndk_translation` F16C check ends in SIGILL | [x64 evidence](docs/experiments/bliss16-x64.md) |
| Bliss 16 | arm64-v8a | TCG (software emulation) | Rank D | Load times; Rank EX not assessed | [x64 evidence](docs/experiments/bliss16-x64.md) |

Audio works and the mouse-to-touch bridge accepts real taps, but neither moves
the gauge. The gauge and score move only on a scored, matched animation-only
window that has not yet produced a qualifying gauge move (a 2026-12-14
same-stack matched run was INCONCLUSIVE / HOLD). Full per-run evidence:
[results](docs/results.md) and [experiments index](docs/experiments/README.md).

## Quick start

On Windows, install QEMU (`qemu-system-x86_64`) and Android platform-tools
(`adb`), then enable the optional HypervisorPlatform feature. You supply your
own FGO splits under `images/fgo/<abi>/`.

```bash
cargo build --release
cargo run -- setup --guest bliss --yes
cargo run -- prep --guest bliss
cargo run -- fgo-test --guest bliss --window
```

Bliss 16 needs `--accel tcg --cpu max` on this host; the default profile is
WHPX-only where it works. See [usage](docs/usage.md).

A graphical launcher is available with `cargo run -- gui` (or `cargo run -- play`
for the terminal UI). See the [user guide](docs/user-guide.md) for each
step. `cargo test` needs no guest. WHPX needs hardware virtualisation; TCG
does not, but is much slower. QEMU is driven over QMP (its control socket), a
serial console and adb.

## Phases

- Phase 1, prerequisites and hardware probe: done.
- Phase 2, guest prep and first boot: done.
- Phase 3, input, audio and evidence capture: done.
- Phase 4, Part 1 FGO progress and FPS investigation: paused, stable 30 FPS unmet.
- Phase 5, first-run UX: done; release packaging and signing not done.
- Details: [development](docs/development.md), [packaging](docs/packaging.md).

## Ecosystem: GRANCAVALLO

[Benthic Systems](https://github.com/Benthic-Systems) develops ZEROSAIL and a
set of supporting tools grouped under the umbrella name **GRANCAVALLO**.
ZEROSAIL is the primary Fate/Grand Order research project; GRANCAVALLO is the
software ecosystem around it, not a company or a separate research project.
Each supporting tool keeps its own name, repository and development
responsibility, and statuses range from planned to under development. See the
[ecosystem overview](docs/grancavallo.md) for the identity hierarchy, naming
reference and tool catalog.

## Documentation

- [Documentation index](docs/README.md): guide to project documents.

Getting started:

- [User guide](docs/user-guide.md): first run on Windows.
- [Quick start](#quick-start): build and first boot.
- [FAQ](docs/faq.md): honest answers and limits.

Reference:

- [Usage](docs/usage.md): every subcommand and shared flag.
- [Launcher](docs/launcher.md): the `play` and `gui` interfaces.
- [Guests](docs/guests.md): profiles, bridges and accelerator limits.
- [Architecture](docs/architecture.md): code map and data flow.
- [GRANCAVALLO ecosystem](docs/grancavallo.md): supporting-tool umbrella and catalog.
- [Image tools](docs/image-tools.md): inspect, unpack, apply and pack images.
- [Snapshots](docs/snapshots.md): capture and restore flags.
- [Compatibility](docs/compatibility.md): tested versions and combinations.
- [Platforms](docs/platforms.md): host support matrix.
- [Troubleshooting](docs/troubleshooting.md): failure signatures.
- [Diagnostics](docs/diagnostics.md): capture tools and frame naming.

Research evidence:

- [Results](docs/results.md): the evidence behind the table above.
- [Experiments index](docs/experiments/README.md): per-guest evidence files.
- [Optimization](docs/optimization.md): boot and lever experiments.
- [VinciOS](docs/vincios.md): patched-BlissOS guest-image research.
- [Development](docs/development.md): build, layout and environment.
- [Packaging](docs/packaging.md): release status and decisions.
- [Changelog](CHANGELOG.md): milestone history.
- [Contributing](CONTRIBUTING.md) and [security](SECURITY.md): how to help and report issues.

## Glossary

- **WHPX**: Windows Hypervisor Platform, QEMU's fast Windows accelerator.
- **TCG**: Tiny Code Generator, QEMU's software emulation; no hardware support
  needed, much slower.
- **QMP**: QEMU Machine Protocol, the local control socket.
- **ABI**: application binary interface, for example `arm64-v8a`.

## Non-goals

No bypassing Play Integrity or anti-tamper, no modifying the game, no
redistributing FGO or guest images. Use only your own account and files, at
your own risk. The publisher does not support emulators.

## License

MIT OR Apache-2.0 for ZEROSAIL code. QEMU, guest images and FGO keep their own
licences and are not redistributed here.
