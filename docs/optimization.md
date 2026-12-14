# Boot-time optimization experiments

Runbook for the Bliss 16 TCG boot-time experiments that follow the
classification baseline recorded in [README Phase 4
results](../README.md#results-at-a-glance). This page is the experiment
plan and results record; measured numbers below are the 2026-12-11 baseline
set (Bliss 16.9.7, QEMU 11.1.0, Ryzen 7 5700X3D host). Phase 1 results below
are the 2026-12-11 same-session matrix; Phase 2 is conditional on a Phase 1
winner.

> [!WARNING]
> Work paused 2026-12-13. No VMs, recorders, or builds are running. The
> experiments below are a historical record, not a queue of runs to start.

## Principle: one variable, cold boots first

Snapshot tags encode the **accel/cpu/smp/memory/machine tuple**: a snapshot
restores only under the same tuple it was captured with, and the harness
checks only that the tag exists. Matching the tuple is the operator's
responsibility (see [Tag discipline: encode the
tuple](snapshots.md#tag-discipline-encode-the-tuple)).

Changing any tuple element therefore invalidates existing restores, so:

- **Phase 1: cold-boot-only experiments.** Each candidate changes exactly one
  tuple element versus the baseline, with no `--loadvm` and no snapshot flags at
  all. Evidence is the `boot-android` run summary plus the external watcher
  (`zero-sail watch-boot`).
- **Phase 2: exactly one full cold `fgo-test` with the winner.** Only the single
  Phase 1 winner earns a full run, plus fresh snapshots captured under the new
  tuple (below). A boot-time win that does not survive a full run is not
  adopted.

The earlier combined TCG test (`--smp 8` + `tb-size=256` + minimal CPU, three
changes at once) was a **regression**. It was still adb-offline at 10m20s.
Single-variable only from now on; never rescue a failed experiment by adding a
second change.

## Baseline tuple and measured numbers

Record moved to [Bliss 16 x86_64 experiments: baseline and Phase 1](experiments/bliss16-x64.md#baseline-tuple-and-phase-1-cold-boot-experiments-e0-e4).
The historical numbers are also cross-referenced from
[snapshots.md](snapshots.md#measured-numbers-bliss-16-tcg).

## Phase 1: cold-boot experiments

### Procedure

Record moved to [Bliss 16 x86_64 experiments: Phase 1 procedure](experiments/bliss16-x64.md#baseline-tuple-and-phase-1-cold-boot-experiments-e0-e4).

### What to record for every run

Record moved to [Bliss 16 x86_64 experiments: per-run records](experiments/bliss16-x64.md#baseline-tuple-and-phase-1-cold-boot-experiments-e0-e4).

### Abort criteria

Record moved to [Bliss 16 x86_64 experiments: abort criteria](experiments/bliss16-x64.md#baseline-tuple-and-phase-1-cold-boot-experiments-e0-e4).

### Experiment matrix (one variable each)

Record moved to [Bliss 16 x86_64 experiments: E0-E4 matrix](experiments/bliss16-x64.md#baseline-tuple-and-phase-1-cold-boot-experiments-e0-e4).

### Results table

Record moved to [Bliss 16 x86_64 experiments: results table](experiments/bliss16-x64.md#baseline-tuple-and-phase-1-cold-boot-experiments-e0-e4).

## Phase 2: one full cold `fgo-test` with the winner

Record (template, tags and metrics; never triggered) moved to
[Bliss 16 x86_64 experiments: Phase 2](experiments/bliss16-x64.md#phase-2-one-full-cold-fgo-test-with-the-winner-never-triggered).

### Winner tags for the new tuple

Moved to [Phase 2 winner tags](experiments/bliss16-x64.md#phase-2-one-full-cold-fgo-test-with-the-winner-never-triggered).

### Metrics to compare against the baseline set

Moved to [Phase 2 metrics](experiments/bliss16-x64.md#phase-2-one-full-cold-fgo-test-with-the-winner-never-triggered).

### Fresh snapshot recapture commands

Moved to [Phase 2 recapture commands](experiments/bliss16-x64.md#phase-2-one-full-cold-fgo-test-with-the-winner-never-triggered).

## Post-matrix candidates: path to playable (2026-12-11 research)

This section is the FPS/playability candidate table (P1–P9; part of Operation
Zero Sail), not boot-time experiments.

The Phase 1/2 record above describes QEMU 11.1.0. A 2026-12-11 research report
ranked the next candidates for getting from the ~0.7 sampled FPS TCG baseline
toward playable. None of the guest-tuple entries below (P1–P9) is adopted yet.
P1 was tested 2026-12-11 with a negative result. P8 was tested 2026-12-12:
battle-dwell parity at 30.57 FPS, with the animation window not captured for
the ssd=off variable (the 2026-12-12 field log below measures animation on the
ssd-on VirGL route). The harness boot-speedup patch noted next is in tree,
commit `f1b8c12`. These are proposals to test one variable at a time, in rank
order, with the same single-variable discipline as Phase 1. Gain figures in
the report are estimates unless a measurement is cited.

**Harness boot-speedup patch: in tree (`f1b8c12`).** Record moved to
[Bliss 16 x86_64 experiments: harness patch](experiments/bliss16-x64.md#harness-boot-speedup-patch-in-tree-f1b8c12).

The P1-P9 candidate table was split by topic. See
[Bliss 16 x86_64: P1/P2/P3/P5/P6/P9](experiments/bliss16-x64.md#post-matrix-candidates-p1p2p3p5p6p9),
[Bliss 15 arm64: P4](experiments/bliss15-arm64.md#p4-virgl-deep-dive) and
[P8](experiments/bliss15-arm64.md#p8--accel-whpxssdoff), and
[Houdini: P7](experiments/translators/houdini.md).

### P4: VirGL deep-dive

Record moved to [Bliss 15 arm64: P4 VirGL deep-dive](experiments/bliss15-arm64.md#p4-virgl-deep-dive).

### VirGL combat field log (2026-12-12)

Record moved to [Bliss 15 arm64: VirGL combat field log](experiments/bliss15-arm64.md#virgl-combat-field-log-2026-12-12)
and [DSO attribution](experiments/bliss15-arm64.md#dso-attribution-and-net-reading).

Net reading and translator-close synthesis moved to
[Bliss 15 arm64: DSO attribution and net reading](experiments/bliss15-arm64.md#dso-attribution-and-net-reading)
and [Houdini: net reading](experiments/translators/houdini.md).

> [!CAUTION]
> Do not retry the approaches below. Each one is a confirmed dead end, and
> work is paused as of 2026-12-13.

Records moved to [Bliss 15 arm64: confirmed dead ends](experiments/bliss15-arm64.md#confirmed-dead-ends-do-not-retry).

## Risks and notes

- **Never run two guests concurrently.** Every run binds QMP `127.0.0.1:4444`,
  the adb hostfwd `127.0.0.1:5555`, and the serial socket `127.0.0.1:7777`, and
  opens the same per-guest data disk (`images/bliss16-data.qcow2` for this
  guest; see the profile table in [guests.md](guests.md#profile-table)). A
  second guest collides on all four.
- **No WHPX variants in this matrix.** The Phase 1 matrix is TCG-only (Bliss 16
  arm64 needs it on this host). On the reference host WHPX is only viable with
  `-cpu qemu64`: `host`/`max` trip the XSAVE signatures, and the minimal-CPU
  strings above are TCG experiments, not WHPX fixes. See the [XSAVE
  signature](troubleshooting.md#whpx-crashes-with--cpu-host-or-max-xsave--vp-exit),
  the [F16C/VEX
  signature](troubleshooting.md#ndk_translation-khasf16c-abort-and-sigill-with-vex-bliss-16),
  and the [host
  caveat](compatibility.md#host-cpu-caveat-whpx--xsave-ryzen-7-5700x3d-reference-host).
  Even a `qemu64` WHPX boot does not make WHPX viable for the Bliss 16 game
  bundle (the `ndk_translation` F16C path; same link).
- **Cold Bliss 16 boots land on the lock screen** (swipe-up unlock; see
  [Keyguard lock after snapshot
  restore](troubleshooting.md#keyguard-lock-after-snapshot-restore)). This is
  irrelevant to Phase 1: `boot-android` polls `sys.boot_completed` over adb and
  never needs the unlock. It only matters inside `fgo-test`, which already sends
  the swipe.
- **"Cold" means no snapshot restore, not a fresh disk.** Phase 1 boots reuse
  the persistent `DATA=` disk untouched, exactly like the baseline measurement;
  do not wipe or recreate it between experiments.
- **Quote the comma strings** (`--accel`, minimal `--cpu`) exactly as in the
  matrix. If unquoted, a shell may split them into separate arguments and the
  harness would receive a truncated value.
- E2 note: Phase 1 only proves the guest *boots* (Rank S) under the minimal CPU.
  A feature the boot reaches but the game later needs would only show up in
  Phase 2, which is why Phase 1 winners are not adopted on boot time alone.

## See also

- [Snapshots](snapshots.md): tag discipline, capture/restore mechanics, measured
  numbers.
- [Troubleshooting](troubleshooting.md): TCG/WHPX failure signatures.
- [Compatibility](compatibility.md): tested versions and the WHPX/XSAVE host
  caveat.
- [Guests](guests.md): profiles, disks, accel/CPU constraints.
- [Diagnostics](diagnostics.md): automatic captures and frame-file naming.
- [Usage](usage.md): the known-working Bliss 16 TCG forms these experiments
  vary.
