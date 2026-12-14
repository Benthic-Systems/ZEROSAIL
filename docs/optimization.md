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

Baseline tuple, measured numbers and the Phase 1 matrix are in
[Bliss 16 x86_64 experiments](experiments/bliss16-x64.md#baseline-tuple-and-phase-1-cold-boot-experiments-e0-e4).
The historical numbers are also cross-referenced from
[snapshots.md](snapshots.md#measured-numbers-bliss-16-tcg).

## Phase 1: cold-boot experiments

The procedure, run records, abort criteria and command matrix are below.
The results table stays in [Bliss 16 x86_64 experiments](experiments/bliss16-x64.md#baseline-tuple-and-phase-1-cold-boot-experiments-e0-e4).

**Procedure:** one experiment at a time, sequentially, on the same host and
the same persistent data disk (see the source Risks and notes). Never run two
guests at once. Use two terminals. Terminal A: the watcher, started **just
before** launching QEMU, because its elapsed clock starts at command start
(`zero-sail watch-boot`):

```bash
cargo run --quiet -- watch-boot --addr 127.0.0.1:5555 --interval 5 --timeout 900
```

(Add `--adb <path>` if `adb` is not on `PATH`. The watcher prints the
first-adbd-answer and `boot_completed=1` lines with elapsed seconds, exits 0
on boot, 2 on its own overall timeout, 1 if adb cannot be found, and 130 on
Ctrl-C; flag validation errors also exit 2.) Terminal B: the experiment
itself, in the baseline shape with exactly one element changed (full commands
in the matrix below). Baseline form, for reference:

```bash
cargo run --quiet -- boot-android --guest bliss16 --accel tcg --cpu max --memory 8192 --smp 4 --timeout 600
```

There is deliberately **no** `--loadvm` and no `--snapshot-*` flag in any
Phase 1 command: those would make the run a restore/recapture, not a cold
boot. (There is no `--loadvm-free` flag.) Cold simply means omitting `--loadvm`
and the snapshot flags. `--accel` takes a full string
(`tcg,thread=multi,tb-size=2048` is one value, per `parse_config_args` in
`src/main.rs`), as does `--cpu`; quote either value when it contains commas.

**What to record for every run:**

- Watcher line: first adbd answer, elapsed **s**.
- Watcher line: `boot_completed=1`, elapsed **s** (or "never").
- Supervisor summary line verbatim: `waited Xs; sys.boot_completed='…'` and the
    final `boot-android OK` / `NOT COMPLETE` verdict. The supervisor clock starts
    at QEMU spawn and it polls every 10 s after an initial 15 s (Phase 1
    measurements, pre-patch; since `f1b8c12` the first attempt is at 5 s with 2 s
    cadence once adbd answers), so `waited` cross-checks the watcher's
    script-start clock rather than replacing it. Note the baseline watcher polled
    at 15 s and Phase 1 uses 5 s: treat differences on the order of the poll
    interval cautiously.
- Screendump path from the summary. `boot-android` defaults to
    `images/android-boot.png` and overwrites it (and the serial log,
    `images/android-boot.log`) every run. Copy either aside before the next
    experiment if you want to keep it (see
    [diagnostics.md](diagnostics.md#run-outputs-and-frame-file-naming)).

**Abort criteria:**

- **No adbd answer by 10m20s after QEMU start** is the regression signature of
    the discarded combined run (still adb-offline then). Abort and record the
    experiment as failed. In practice the Phase 1 `--timeout 600` ends the
    supervisor side at 600 s, just short of that point: a supervisor timeout with
    no adbd answer is the same abort outcome. Do not raise the timeout or add a
    second variable to chase it; stop the watcher (Ctrl-C) once the supervisor
    summary prints.
- `boot-android NOT COMPLETE` at 600 s with adbd up but `boot_completed` never
    1: record the adbd time, boot_completed as missing, and mark failed. It is not
    a winner.
- Watcher exit 2 (its 900 s timeout) before `boot_completed=1`: failed, whatever
    the supervisor side shows.
- A logo/boot animation is **not** success and not a reason to stop early: it
    appears within ~1 min and does not indicate adbd reachability (see [adb not
    ready during long TCG boots](troubleshooting.md#adb-not-ready-during-long-tcg-boots-normal)).

**Matrix (one variable each; commands verbatim):**

**E1: `--smp 8`** (only change: smp 4 → 8):

```bash
cargo run --quiet -- boot-android --guest bliss16 --accel tcg --cpu max --memory 8192 --smp 8 --timeout 600
```

**E2a: minimal CPU, with AVX** (only change: cpu `max` → minimal set):

```bash
cargo run --quiet -- boot-android --guest bliss16 --accel tcg --cpu "qemu64,+ssse3,+sse4.1,+sse4.2,+popcnt,+f16c,+xsave,+xsaveopt,+avx,+x2apic" --memory 8192 --smp 4 --timeout 600
```

**E2b: minimal CPU, same minus AVX** (only change versus E2a: `,+avx` dropped;
versus baseline: only the cpu string):

```bash
cargo run --quiet -- boot-android --guest bliss16 --accel tcg --cpu "qemu64,+ssse3,+sse4.1,+sse4.2,+popcnt,+f16c,+xsave,+xsaveopt,+x2apic" --memory 8192 --smp 4 --timeout 600
```

**E3: accel `tcg,thread=multi,tb-size=2048`** (only change: the accel string).
Note `thread=multi` is already the default for x86_64 TCG, so the effective
test is the larger `tb-size` (default ~1 GiB; the discarded combined run's
`tb-size=256` cut went the wrong direction):

```bash
cargo run --quiet -- boot-android --guest bliss16 --accel "tcg,thread=multi,tb-size=2048" --cpu max --memory 8192 --smp 4 --timeout 600
```

**E4: `--memory 6144`** (only change: memory 8192 → 6144):

```bash
cargo run --quiet -- boot-android --guest bliss16 --accel tcg --cpu max --memory 6144 --smp 4 --timeout 600
```

## Phase 2: one full cold `fgo-test` with the winner

[Bliss 16 x86_64 experiments: Phase 2](experiments/bliss16-x64.md#phase-2-one-full-cold-fgo-test-with-the-winner-never-triggered).

### Winner tags for the new tuple

See [Phase 2 winner tags](experiments/bliss16-x64.md#phase-2-one-full-cold-fgo-test-with-the-winner-never-triggered).

### Metrics to compare against the baseline set

### Fresh snapshot recapture commands

See [Phase 2 recapture commands](experiments/bliss16-x64.md#phase-2-one-full-cold-fgo-test-with-the-winner-never-triggered).

## Post-matrix candidates: path to playable (2026-12-11 research)

This section is the FPS/playability candidate table (P1–P9; part of Operation
Zero Sail), not boot-time experiments.

The Phase 1/2 record above describes QEMU 11.1.0. A 2026-12-11 research report
ranked the next candidates for getting from an unmeasured ~0.7 "sampled FPS" TCG
baseline (no measured gameplay FPS exists for TCG; see
[faq.md](faq.md#why-is-tcg-so-slow-what-fps-should-i-expect))
toward playable. None of the guest-tuple entries below (P1–P9) is adopted yet.
P1 was tested 2026-12-11 with a negative result. P8 was tested 2026-12-12:
battle-dwell parity at 30.57 FPS, with the animation window not captured for
the ssd=off variable (the 2026-12-12 field log below measures animation on the
ssd-on VirGL route). The harness boot-speedup patch noted next is in tree,
commit `f1b8c12`. These are proposals to test one variable at a time, in rank
order, with the same single-variable discipline as Phase 1. Gain figures in
the report are estimates unless a measurement is cited.

[Harness boot-speedup patch](development.md#harness-boot-speedup-patch-in-tree-f1b8c12).

The P1-P9 candidate table was split by topic. See
[Bliss 16 x86_64: P1/P2/P3/P5/P6/P9](experiments/bliss16-x64.md#post-matrix-candidates-p1p2p3p5p6p9),
[Bliss 15 arm64: P4](experiments/bliss15-arm64.md#p4-virgl-deep-dive) and
[P8](experiments/bliss15-arm64.md#p8--accel-whpxssdoff), and
[Houdini: P7](experiments/translators/houdini.md).

### P4: VirGL deep-dive

### VirGL combat field log (2026-12-12)

See [Bliss 15 arm64: VirGL combat field log](experiments/bliss15-arm64.md#virgl-combat-field-log-2026-12-12)
and [DSO attribution](experiments/bliss15-arm64.md#dso-attribution-and-net-reading).

[Bliss 15 arm64: DSO attribution and net reading](experiments/bliss15-arm64.md#dso-attribution-and-net-reading)
and [Houdini: net reading](experiments/translators/houdini.md).

> [!CAUTION]
> Do not retry the approaches below. Each one is a confirmed dead end, and
> work is paused as of 2026-12-13.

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
