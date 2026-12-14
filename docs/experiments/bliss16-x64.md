# Bliss 16 x86_64 experiments

## Current understanding

- Bliss 16 is an x86_64 BlissOS guest (Android 13); the arm64-v8a FGO bundle
  runs via `libndk_translation` 0.2.3. Under WHPX it aborts on
  `HostPlatform::kHasF16C`; exposing `+f16c/+sse4.2/+avx/+xsave` only moves the
  failure to a SIGILL at `ConvertF16F32+15`. The post-fix Weil binary still
  SIGILLs identically: Bliss 16/WHPX is closed on this host.
- Under TCG (`--accel tcg --cpu max`) the same bundle runs cleanly but slowly
  (64-bit process, VmSize ~37 GiB, no VA wall). The 2026-12-11 classification
  run resumed a 77.4% checkpoint via `--skip-install`, reached Rank B title and
  Rank D login, and ended TIPS-loading into battle (Rank EX not assessed).
- Phase 1 cold-boot matrix (E0-E4) found no winner: baseline E0
  (`tcg, max, smp4, 8192`, `q35`) stayed fastest (watcher 125.6 s, supervisor
  `waited 121s`). Phase 2 was never triggered; no changed-tuple snapshots.
- `+AVX` as a WHPX F16C-subset lever is **NOT TESTED** as a fix path: more
  F16C permutations were ruled out as confounded; the binary change (P1) was
  tested and negative. Work paused 2026-12-13.

Entries are in source order; all runs are dated 2026-12-11 unless noted.

<a id="whpx-f16c-sigill"></a>

### WHPX F16C check and VEX SIGILL

- **Question:** Can the arm64 FGO bundle run under WHPX on Bliss 16?
- **Setup:** Bliss 16.9.7 (Android 13), x86_64 guest, arm64-v8a bundle via
  `libndk_translation` 0.2.3; WHPX with and without `+f16c/+sse4.2/+avx/+xsave`;
  post-fix Weil binary already containing XSAVE fixes.
- **Result:** Bliss 16 is an x86_64 BlissOS guest (Android 13); the arm64-v8a bundle runs
  through `libndk_translation` 0.2.3. Under WHPX it aborts in a Unity job
  worker (`CHECK failed: HostPlatform::kHasF16C`); exposing
  `+f16c/+sse4.2/+avx/+xsave` only moves the failure to a SIGILL at the
  translator-emitted VEX F16C convert (`ConvertF16F32+15`). The post-fix Weil
  binary already contains the XSAVE fixes and still SIGILLs identically:
  Bliss 16/WHPX is closed until an upstream `#4196`-class fix lands.
- **Evidence:** [results.md, Bliss 16](../results.md#bliss-16--x86_64-guest-arm64-bundle-needs-tcg-on-this-host),
  original lines 115-124; CHANGELOG.md lines 477-483 (F16C subset failure).
- **Conclusion:** ruled out (WHPX closed for this bundle on this host).
- **Next step:** TODO. Do not retry feature-subset permutations; work paused
  2026-12-13.

<a id="tcg-classification-run"></a>

### TCG classification run and snapshots

- **Question:** How far does the bundle get under TCG, and what checkpoints were
  captured?
- **Setup:** `--accel tcg --cpu max`; resumed 77.4% download checkpoint via
  `--skip-install`; first full use of `--snapshot-before-shutdown` on
  `bliss16-data.qcow2`.
- **Result:** Under **TCG** (`--accel tcg --cpu max`) the same bundle runs cleanly, but
  slowly (64-bit process, VmSize ~37 GiB, so no VA wall). The 2026-12-11
  classification run resumed a 77.4% download checkpoint via
  `--skip-install` (first full exercise of `--skip-install` and of
  `--snapshot-before-shutdown`): download → 100% by 18:35:33, ~15 min title
  LOADING, title rendered host 18:50:04 (guest clock lags ~13–14 min), touch
  verified, title RSS 2.65 GiB. Login and the scene chain are above. Rank EX
  was not assessed (endpoint still TIPS-loading). Snapshots on
  `bliss16-data.qcow2`: `bliss16-tcg-max-smp4-8192` (boot, 5.81 GiB),
  `bliss16-download-…` (77%, 7.58 GiB), `bliss16-title-…`, `bliss16-login-…`,
  `bliss16-downloaded-…` (the last two via `--snapshot-before-shutdown`);
  restore measured 26 s vs ~3 min cold. See
  [snapshots.md](../snapshots.md).
- **Evidence:** results.md original lines 125-137; CHANGELOG.md lines 262-275:
  **Bliss 16/TCG classification run completed (2026-12-11):** restored from the
  77.4% download checkpoint via `fgo-test --skip-install`; the download resumed
  to completion, the ~15 min title LOADING rendered the title screen (Rank B,
  touch verified), `TopLogin` completed and the tutorial flow reached
  `BattleScene` setup (Rank D), ending on a TIPS LOADING frame into battle with
  no crash/tombstone lines. Rank EX was not assessed/claimed (battle's first
  frame not framed). Caveat: the Terminal home UI sat behind identical white
  transition frames, so progression rests on the logcat scene chain + story/TIPS
  frames. A Play Integrity `requestIntegrityToken` ran during the download; no
  rejection dialog was observed and `TopLogin` still completed (no token
  success/failure claim beyond that). Existing-save transfer (引継ぎ) was not
  tested. A fresh install's first login.
- **Conclusion:** confirmed (Rank B/D under TCG); Rank EX **NOT TESTED**.
- **Next step:** TODO. Work paused 2026-12-13.

<a id="baseline-and-phase-1"></a>

### Baseline tuple and Phase 1 cold-boot experiments (E0-E4)

- **Question:** Does a single-variable tuple change improve cold-boot time?
- **Setup:** Baseline (TCG): `--accel tcg --cpu max --smp 4 --memory 8192`,
  machine `q35` (the `boot-android`/`fgo-test` default in `src/main.rs`; the
  commands below rely on that default rather than passing `--machine`).
  Reference host: QEMU 11.1.0, Ryzen 7 5700X3D host, Bliss 16.9.7.
- **Cross-references (source links, verbatim targets):** [Measured numbers](../snapshots.md#measured-numbers-bliss-16-tcg);
  [faq.md](../faq.md#why-is-tcg-so-slow-what-fps-should-i-expect) /
  [user-guide.md](../user-guide.md#7-how-long-things-take-measured-not-promised).
- **Result:** Measured on the reference host (see [compatibility.md](../compatibility.md)):

  - **Historical** cold boot: adbd first answers a shell command at **2m10s** (130
    s); `sys.boot_completed=1` observed by **≤3m14s** (≤194 s). Superseded for
    Phase 1 comparison by the same-session re-measure in the results table (adbd
    100.0 s; boot_completed 125.6 s). The source measurement polled every 15 s,
    hence the ≤.
  - Snapshot restore to `boot_completed=1`: `waited` **26–29 s** (snapshots.md
    records a 26 s measurement).
  - Resumed download segment 77.4% → 100% in ~13 min (**~1.8%/min**, measured).
    The 2–5%/min figure in faq.md / user-guide.md is a circa estimate for the
    in-game download generally, not this resumed segment.
  - Title LOADING: **~15 min** from download done (18:35 host time) to the title
    point (18:50 host time).
  - Title RSS: **2.65 GiB**.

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
    [diagnostics.md](../diagnostics.md#run-outputs-and-frame-file-naming)).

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
    ready during long TCG boots](../troubleshooting.md#adb-not-ready-during-long-tcg-boots-normal)).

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

  **Results table:**

  | Config | adbd s | boot_completed s | Notes |
  |---|---|---|---|
  | Baseline (E0): `tcg, max, smp4, 8192` | 100.0 | 125.6 | Phase 1 same-session re-measure (5 s watcher poll; supervisor `waited 121s`; PASS, Rank S; screendump `images\fgo-test\opt-E0-baseline.png`). Supersedes the historical 15 s-poll source measurement (adbd 130 s, boot_completed ≤194 s) for Phase 1 comparison. Restore `waited` 26–29 s is a separate snapshot measurement, not this row. |
  | E1: `--smp 8` | 125.6 | 151.6 | Supervisor `waited 143s`; PASS, Rank S; screendump `images\fgo-test\opt-E1-smp8.png`. |
  | E2a: minimal CPU +avx | 135.7 | 146.2 | Supervisor `waited 143s`; PASS, Rank S; screendump `images\fgo-test\opt-E2a-mincpu-avx.png`. |
  | E2b: minimal CPU −avx | 110.3 | 131.1 | Supervisor `waited 122s`; PASS, Rank S; screendump `images\fgo-test\opt-E2b-mincpu-noavx.png`. Adbd answered sooner than E0 after the first poll, but `boot_completed` was later. It is not a win by the rule below. |
  | E3: `tcg,thread=multi,tb-size=2048` | 135.7 | 156.7 | Supervisor `waited 154s`; PASS, Rank S; screendump `images\fgo-test\opt-E3-tb2048.png`. |
  | E4: `--memory 6144` | 125.5 | 156.7 | Supervisor `waited 153s`; PASS, Rank S; screendump `images\fgo-test\opt-E4-mem6144.png`. |
  | Discarded combined (`--smp 8` + `tb-size=256` + minimal CPU) | none (still offline at 620 s) | none | Regression; do not repeat or revive piecemeal beyond the single variables above. |

  **Picking the Phase 1 winner:** the lowest `boot_completed s` that also
  completed (PASS, Rank S screendump) without hitting an abort criterion,
  corroborated by the supervisor `waited` value. Adbd time alone does not win.
  An experiment that answers adbd sooner but completes no sooner (or later) than
  baseline has not improved the boot. If nothing beats the baseline row, there
  is no winner: keep the baseline tuple and do not combine "best of" changes,
  which would be an untested multi-variable config.

  Earlier combined TCG test (`--smp 8` + `tb-size=256` + minimal CPU, three
  changes at once) was a **regression**. It was still adb-offline at 10m20s.
  Single-variable only from now on; never rescue a failed experiment by adding a
  second change.

  **2026-12-11 Phase 1 result: no winner.** E0 baseline has the lowest watcher
  `boot_completed` (125.6 s) and the lowest supervisor `waited` (121 s). E2b's
  supervisor `waited` was within 1 s of baseline (122 s) but its watcher boot
  was 5.5 s later, and adbd answering sooner does not win on its own; E1, E2a,
  E3 and E4 were slower on both clocks (all still PASS, Rank S). Keep the
  baseline tuple (`tcg, cpu max, smp 4, memory 8192`, `q35`) and do not combine
  "best of" changes. Because there is no changed winner, Phase 2 below is not
  triggered by this matrix and no fresh changed-tuple snapshots are created.
- **Evidence:** optimization.md original lines 39-203; CHANGELOG.md lines 446-453:
  **Boot optimization Phase 1 completed (2026-12-11):** same-session cold-boot
  matrix on Bliss 16/TCG recorded in optimization.md: no winner. Baseline E0
  (`tcg, max, smp4, 8192`) remained fastest (watcher `boot_completed` 125.6 s,
  supervisor `waited 121s`); `--smp 8`, minimal-CPU ±AVX, `tb-size=2048`, and
  `--memory 6144` were all slower or no better, so the baseline tuple is
  retained and no changed-tuple Phase 2 run/snapshots were triggered.
- **Conclusion:** confirmed (no winner; baseline tuple retained); the discarded
  combined run is a regression.
- **Next step:** TODO. Work paused 2026-12-13; do not combine "best of" changes.

<a id="phase-2-never-triggered"></a>

### Phase 2: one full cold `fgo-test` with the winner (never triggered)

- **Question:** Would a full run with the Phase 1 winner improve the baseline
  metrics?
- **Setup:** Template (status 2026-12-11: not triggered; Phase 1 had no winner):

  ```bash
  cargo run --quiet -- fgo-test --guest bliss16 --apk-dir images/fgo/arm64_v8a --accel <accel> --cpu <cpu> --memory <MB> --smp <N> --timeout 600 --rounds 30 --snapshot-after-boot <new-tag>
  ```

  Instantiated for an E1 (`--smp 8`) win, the shape every other winner follows,
  with its own row substituted:

  ```bash
  cargo run --quiet -- fgo-test --guest bliss16 --apk-dir images/fgo/arm64_v8a --accel tcg --cpu max --memory 8192 --smp 8 --timeout 600 --rounds 30 --snapshot-after-boot bliss16-tcg-max-smp8-8192-q35
  ```

  Restoring it later reverts the disk to that point, so installs/downloads are
  redone. To also checkpoint the end-of-run state, add
  `--snapshot-before-shutdown <new-tag>-end` to the same command; that hook's
  first full classification-run use completed on 2026-12-11 (see snapshots.md).

  Tags encode accel/cpu/smp/memory/**machine** (`q35`, the subcommand default).
  The pre-existing baseline tag `bliss16-tcg-max-smp4-8192` predates putting the
  machine in the name. Do not reuse it for any changed tuple:

  | Winner | Suggested new tag |
  |---|---|
  | E1 `--smp 8` | `bliss16-tcg-max-smp8-8192-q35` |
  | E2a minimal CPU +avx | `bliss16-tcg-mincpu-avx-smp4-8192-q35` |
  | E2b minimal CPU −avx | `bliss16-tcg-mincpu-noavx-smp4-8192-q35` |
  | E3 `tcg,thread=multi,tb-size=2048` | `bliss16-tcg-tb2048-max-smp4-8192-q35` |
  | E4 `--memory 6144` | `bliss16-tcg-max-smp4-6144-q35` |

  For E2 the tag is shorthand (`mincpu` = the exact cpu string in the matrix
  above; the `avx`/`noavx` marker keeps the two variants apart). The tag is a
  label the harness only checks for existence. The command-line tuple is
  authoritative, so keep this mapping with the run record.

  Record host-clock times as the phases scroll by; the harness does not print
  all of these intervals itself.

  Fresh snapshot recapture commands (shown for the E1 winner):
  If a standalone boot snapshot is needed under the new tuple (or that capture
  was missed), recapture cold, shown here for the E1 winner; substitute the
  winner row's tuple and tag otherwise (timeouts follow the capture/restore
  example in snapshots.md):

  ```bash
  cargo run --quiet -- boot-android --guest bliss16 --accel tcg --cpu max --memory 8192 --smp 8 --timeout 900 --snapshot-after-boot bliss16-tcg-max-smp8-8192-q35
  # Verify the restore under the identical tuple, and record its `waited`:
  cargo run --quiet -- boot-android --guest bliss16 --accel tcg --cpu max --memory 8192 --smp 8 --timeout 300 --loadvm bliss16-tcg-max-smp8-8192-q35
  ```
- **Result:** Exactly one full run, cold (no `--loadvm`, no `--skip-install`),
  carrying only the winner's single tuple change. Template: substitute the
  winner row's one changed element and tag, and keep everything else at
  baseline:

  Baseline metrics to compare: Install → launch - Host time when the
  install step completes → host time at launch (the `fgo-launch-6s.png`
  screendump lands 6 s after launch). No baseline value
  in the measured set. The Phase 2 run would have been the first measurement
  (never run; work paused 2026-12-13). Download rate - Two timestamped
  observations of the data-update % (screendumps): `(end% − start%) / minutes
  between them`. Resumed segment 77.4% → 100% in ~13 min (~1.8%/min), not a cold
  0–100% run. Compare like with like where possible. LOADING minutes - ~15 min
  (18:35 → 18:50). Title RSS - VmRSS line in the `fgo-smaps-late*` capture taken
  at the title point (or the matching `fgo-smaps-drive*` if the title arrives
  during the drive phase); name the file used. See diagnostics.md. Value: 2.65
  GiB. Furthest point - Rank reached per the README rank scale, from the
  `fgo-test` summary, screendumps and logcat: Rank D achieved (login through
  BattleScene setup, 2026-12-11). Boot cross-check - Phase 1 E0: adbd
  100.0 s; boot_completed 125.6 s (watcher), supervisor `waited 121s`. Historical
  source measurement: adbd 130 s; boot_completed ≤194 s. Adoption rule: adopt the
  winner's tuple only if the full run reaches at least the baseline furthest
  point and the Phase 2 metrics show no regression worth trading away. A
  boot-only win that slows the download or the title LOADING, inflates title RSS,
  or drops the Rank reached is not adopted. No
  percentage thresholds are pre-set.
- **Evidence:** optimization.md original lines 205-284.
- **Conclusion:** **NOT TESTED** (Phase 2 never triggered; no changed-tuple run
  or snapshots from this matrix).
- **Next step:** TODO. Work paused 2026-12-13; no winner to carry forward.

<a id="harness-patch"></a>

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
- **Evidence:** optimization.md original lines 302-332.
- **Conclusion:** estimates only; P1 negative locally.
- **Next step:** TODO. Work paused 2026-12-13.

<a id="candidate-table"></a>

### Post-matrix candidates P1/P2/P3/P5/P6/P9

The Phase 1/2 record above describes QEMU 11.1.0. A 2026-12-11 research report
ranked the next candidates for getting from the ~0.7 sampled FPS TCG baseline
toward playable. None of the guest-tuple entries below (P1–P9) is adopted yet. These are
proposals to test one variable at a time, in rank order, with the same
single-variable discipline as Phase 1.
P1 was tested 2026-12-11 with a negative result. P8 was tested 2026-12-12 (see
the Bliss 15 arm64 file). From the P1-P9 candidate table (optimization.md
original lines 334-345). P4 and
its deep-dive live in [bliss15-arm64.md](bliss15-arm64.md#p4--virgl-deep-dive),
P8 in [bliss15-arm64.md](bliss15-arm64.md#p8-ssd-off), and P7 in
[translators/houdini.md](translators/houdini.md#p7-correction). Gain figures are
estimates unless a measurement is cited.

| # | Candidate | Mechanism (one line) | Status |
|---|---|---|---|
| P1 | Post-fix QEMU binary via `ZERO_SAIL_QEMU` for Bliss16 WHPX + F16C | The two commits above fix WHPX XSAVE get/set and CPUID[0xD] size reporting that make XSAVE/VEX models fail on 11.1.0–11.1.3; if Hyper-V then delivers the VEX F16C convert, `libndk_translation`'s hard `kHasF16C` check passes *and executes*. | **Tested 2026-12-11: negative** (main-session live run; evidence `images/fgo-test-p1-weil/fgo-logcat-live.txt`): Weil `qemu-w64-setup-20261211` (self-reports QEMU 11.1.93 / v11.2.0-rc3-12140-g4b87b3e9ee; SHA-512 verified against publisher, installed side-by-side at `C:\qemu-weil12`, selected via `ZERO_SAIL_QEMU`) boots Bliss 16 WHPX (cpu `qemu64,+ssse3,+sse4.1,+sse4.2,+popcnt,+aes,+pclmulqdq,+x2apic,+f16c,+xsave`, smp4/8192/q35) with no XSAVE VP-exit, only repeated `WHPX: Failed to set register 00002095, hr=c0350005` warnings. The upstream XSAVE-state fix works for boot. But FGO still SIGILLs identically (`ndk_translation` init 20:20:05; `Cannot process signal 4` at `ConvertF16F32+15` 20:20:09; SIGABRT `UnityGfxDeviceW` ~5 s after Unity init): VEX F16C execution remains broken under WHPX on this Ryzen 5700X3D host, Bliss 16 arm64 stays TCG-only here, matching the #5031 pattern (messages vanish, crash persists). No code change was needed. `locate_qemu()` already honors `ZERO_SAIL_QEMU`. Do not `--loadvm` old snapshots under the new binary. |
| P2 | Runtime `wm size`/`wm density` downscale (TCG snapshots; the override is accelerator-independent) | SwiftShader rasterization, SurfaceFlinger composition, and screendump cost scale with framebuffer pixels; supervisor taps are fractions of the runtime size, so the harness keeps driving correctly, and the tuple is unchanged so snapshots stay valid. | Never tried on a restored session (work paused 2026-12-13). A mid-battle `wm size 640x480` attempt on the Bliss 15 WHPX route only letterboxed because Unity's surface does not resize live ([diagnostics.md](../diagnostics.md#title-screen-fps-method-sf---latency--thread-census-2026-12-11)). This is invalid as a raster test. Correct method: set size/density **before** app launch. On current evidence expect at most a small gain *(est. small/none; fill is not the wall: in-game low-res measured flat at 34.6 vs 35.7 ms med-of-med, and attribution shows translator dominance; see the field log)*. At most this helps iteration speed on TCG, not playability alone. Treat as a per-boot runtime setting (override persistence across reboot unverified) and reapply after restore. |
| P3 | Bliss `ANGLE=1` append | Bliss cmdline docs: `nomodeset ANGLE=1` or `HWACCEL=0 ANGLE=1` in a VM selects SwiftShader-Vulkan via ANGLE (SwANGLE) instead of the legacy SwiftShader EGL fork. | Never tried (work paused 2026-12-13). It is append-only (no code change) but needs a cold boot, so the login snapshot cannot be reused. The sign and magnitude are unknown *(no perf data found)*. Falsify it cheaply and verify the renderer actually changed (`dumpsys SurfaceFlinger` / `ro.hardware.egl`). |
| P5 | TCG `tb-size=2048`, separately `--smp 8`, as sustained-FPS single variables | `tb-size=2048` delays full TB-cache flush/retranslation of hot Unity+`ndk_translation` code; `--smp 8` gives job/render workers more vCPUs. Boot time is not the metric (Phase 1 E3/E1 already boot slower; see the results table above). | Never tried for *sustained* FPS (work paused 2026-12-13). Expect a modest gain at best *(est. 0–50%)*. Each is a tuple change that invalidates snapshots, so these come only after P3 (P2 is deprioritized; see above). Never combine the two. |
| P6 | Bridge-version identification props | Query Bliss15's in-system Houdini version (`ro.dalvik.vm.native.bridge` / logcat `Found … libhoudini.so`) and Bliss16's `ro.ndk_translation.version` to select the correct transplant candidate. | Diagnostic only; moot after P7 was CLOSED 2026-12-13 (H14 blobs byte-identical, A14 flat). No runs remain to grab the props on. |
| P9 | `--machine pc` probe for WHPX F16C on the old binary | QEMU's WHPX quick-start uses `-M pc` while the local default is `q35`; XSAVE handling is accel-level, not chipset-level, so the prior is low. | Low prior *(est. <10%)*; a one-flag cold test that would be worth running only if P1 were unavailable (never run; work paused 2026-12-13). Issue #4385 persisting on `q35` argues machine type is not the lever. |

- **Question:** Which single-variable candidates remain? **Setup:** P1-P9
  proposal table, one variable at a time, rank order, same discipline as Phase 1.
- **Conclusion:** P1 tested negative; P2/P3/P5/P9 **NOT TESTED**; P6 moot
  (diagnostic only). P4/P7/P8 moved to their topical files as noted above.
- **Next step:** TODO. Work paused 2026-12-13.

<a id="snapshot-measurements"></a>

### Snapshot measurements and `--snapshot-before-shutdown`

- **Question:** What are the measured snapshot/restore times and tags on
  `bliss16-data.qcow2`?
- **Setup:** TCG Bliss 16, `savevm` snapshots; `--snapshot-before-shutdown`
  first full classification-run use 2026-12-11.
- **Result:** From the README-recorded measurement on Bliss 16 under TCG:

  - Cold boot to `sys.boot_completed=1`: **~3 min**.
  - Restore of the boot snapshot to `boot_completed=1`: **`waited 26s`**.
  - Boot snapshot VM state on the data qcow2: **5.81 GiB**.

  Cold-boot milestones measured separately with an external adb watcher
  polling `getprop sys.boot_completed` every 15 s (2026‑12‑11, Bliss 16
  TCG): adbd first answered a shell command **2m10s** after QEMU start
  (`sys.boot_completed` still empty), and `boot_completed=1` was observed
  by **≤3m14s**. The logo/boot animation appears within ~1 min and does
  not indicate adbd reachability.

  `--snapshot-before-shutdown` is implemented and unit-tested; its first
  full classification-run use completed on 2026-12-11 (Bliss 16/TCG),
  capturing `bliss16-downloaded-tcg-max-smp4-8192` (7.58 GiB) at the end
  of the run. The run's `bliss16-login-tcg-max-smp4-8192` snapshot is
  restore-verified (restore waited 27 s; the screendump matched the
  capture-time TIPS LOADING frame), and `--skip-install` was first fully
  exercised there: restoring the 77.4% download checkpoint resumed the
  download to completion. The tag inventory on `bliss16-data.qcow2` and
  the full run narrative are in [results.md](../results.md#bliss-16--x86_64-guest-arm64-bundle-needs-tcg-on-this-host).
  The unit test `args_include_loadvm_when_configured` in `supervisor.rs`
  pins that `--loadvm` emits `-loadvm`, while the two snapshot-capture hooks emit no
  QEMU argument at all.
- **Evidence:** snapshots.md original lines 50-79.
- **Conclusion:** confirmed (restore 26 s vs ~3 min cold; 5.81 GiB boot
  snapshot; 7.58 GiB end-of-run checkpoint).
- **Next step:** TODO. Work paused 2026-12-13.
