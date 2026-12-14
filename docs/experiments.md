# Performance experiments: FGO under QEMU/WHPX

**Status:** paused 2026-12-13. These are the experiments behind the
[Phase 4 performance summary](../README.md#phase-4-results-so-far). For boot/rank
evidence see [results.md](results.md); for options and dead ends see
[optimization.md](optimization.md). Rank terms follow the
[README rank scale](../README.md#rank-scale-what-done-means-for-research).

> [!IMPORTANT]
> Score **45/100** and gauge **12% (6–25)** are unchanged. No experiment below was a
> scored, matched anim-only window, the only thing that can move them.

Terms: WHPX = Windows Hypervisor Platform; Houdini = ARM-on-x86 translator;
VirGL = guest GLES forwarded to the host GPU; DSO/JIT arena = shared-library and
just-in-time code the tail was attributed to.

## Abstract

We sought stable 30 FPS for Fate/Grand Order (FGO v2.141.1) under QEMU/WHPX and
to replicate LDPlayer's advantage. Over-budget frames are CPU-bound on one
Houdini-translated UnityMain thread; translator build/version, AES, fill rate,
frame pacing, kernel/ASLR and graphics path were closed. A matched LD-vs-ours
anim-only run was INCONCLUSIVE (protocol bars unmet; user declined more runs).
Canonical anim p90 **60.2 ms** (n=724); the scored target (≤ 33.3 ms) is unmet.

## 1. Setup and methodology

### 1.1 Systems compared

| | Ours | LDPlayer |
|---|---|---|
| Hypervisor | QEMU + WHPX | VirtualBox 6.1.50, fastpipe host GL |
| Guest | Bliss 15, x86_64, arm64-v8a FGO via Houdini 14 | A14/SDK34, 6 vCPU / 6144 MB |
| Display | `virtio-vga-gl` + virglrenderer → ANGLE/D3D11 (RTX 5070) | `fastpipe` host GL, 144 Hz, VSync off |
| Kernel | stock | `mitigations=off nosmap nosmep cpuidle.off=1 irqaffinity=0` |

Both ran FGO at high quality. One VM at a time; QEMU uses `--adb-port 5556`
(LDPlayer owns 5555). Bench runs need a 600 s clear of qemu/LDPlayer/cargo and
`CARGO_BUILD_JOBS=2`.

### 1.2 Instruments

- **SurfaceFlinger latency** (`dumpsys SurfaceFlinger --latency`) on the FGO
  BLAST layer, via `matched-rep-start.ps1` / `matched-rep-stop.ps1`. The layer
  suffix changes on relaunch (LD `#101` → `#98`), so the script auto-discovers
  and validates it. A hardcoded layer silently samples a dead layer (N=1).
- **`anim-hostbin.py`**: host-clock dedup/binning (`--slice-ms` for no-click).
- **`anim-tail-diagnose.py`**: per-animation p90, bootstrap CI, spread.
- **`thread-stall-sample.ps1`**: per-thread R/S/D state and utime/stime.
- **Native microbench**: `BENCH_ROUNDS=10000000`, h12/h14 medians (ns/round).

### 1.3 Scoring rule

A gauge move requires a scored anim-only window: unique buffer submissions, same
sampler, **≥5 alternating counted reps/arm with the first discarded**,
**≥300 frames/window**, labeled animations, median-of-p90s with spread, and a
`partial` process-env capture if denied. Scene equality was waived (accounts
cannot match quest/team/skills); cross-stack comparisons are **UNMATCHED-SCENE**.
Bench results, stall traces and single windows are not gauge movers.

## 2. Experiment catalogue

### E1: Host-rendered GL replication (P4 / VirGL)

- **Hypothesis:** host-GPU raster removes the fill bottleneck.
- **Method:** `virtio-vga-gl` with `video=1024x768 HWC=drm_minigbm
  GRALLOC=minigbm_arcvm` (drop `nomodeset HWACCEL=0`); measured combat presents
  and did DSO attribution.
- **Result:** combat runs end-to-end, dwell ~30 FPS; **zero samples in
  Mesa/virgl/SurfaceFlinger** during over-budget frames. `-force-gfx-direct`
  and low-res were flat/negative.
- **Verdict:** graphics replication achieved in spirit; **not the tail cause**.

### E2: Translator build identity (X6)

- **Hypothesis:** LD's Houdini build differs and is faster.
- **Method:** user supplied Houdini 14 (LD's own); hashes/sizes vs LD's
  recorded 9,318,400 / 7,634,944 B.
- **Result:** **byte-identical. Verdict:** build-identity **DEAD**.

### E3: Android-14 / Houdini-14 transplant (X8, Zenith)

- **Hypothesis:** A14 userland/Houdini closes the gap.
- **Method:** unofficial Zenith-17.2 A14 guest, kernel 6.7.10, Houdini 14 via
  direct-path launcher; H14 bench n=10.
- **Result:** **H14 549.6 ns/round, n=10 CLEAN**, flat; witness 14/34.
- **Verdict:** A14 **acquitted with claim limits**; translator replacement CLOSED.

### E4: AES feature (drop-`aes`)

- **Hypothesis:** LD advertises no `aes`; removing ours helps.
- **Method:** CPU string without `aes`/`pclmulqdq`; h12 111.010 / h14 531.620
  vs control 109.110 / 518.715 (ns/round).
- **Result:** within noise, no >15% win.
- **Verdict:** VALID-DROP-AES, **no gain**; CLOSED.

### E5: L1 / miss-rate instrumentation (H14TRANSLATE)

- **Hypothesis:** forced translation-cache exits explain the tail.
- **Method:** uprobes at libhoudini funnel entries; VAL ratios with baseline
  subtraction.
- **Result:** non-zero after offset fix, but `blk_miss`/`blk_probe` ≈1.0 is
  first-slot fallthrough, not a validated miss rate; VAL bars failed.
- **Verdict:** SEMANTICS-UNCLEAR; **no miss-rate claim licensed**; L1 closed.

### E6: Bench vs frame-time independence

- **Hypothesis:** bench improvements predict battle frame time.
- **Result:** bench medians swing (h12 109 / h14 518; older 113 / 550) while
  battle-anim times do not.
- **Verdict:** bench is **not frame-time evidence**; bench-only arms excluded
  from gauge reasoning.

### E7: Per-thread stall trace

- **Hypothesis:** the tail is I/O, kernel or GPU wait.
- **Method:** per-thread R/S/D + utime/stime across 195 spike frames.
- **Result:** **0 D-state, 0 stime>utime, 194/195 on UnityMain**. DSO: **80.4%
  `libhoudini.so` + 10.8% JIT + 6.0% `libc.so`**, zero in libunity/Mesa/virgl/SF.
- **Verdict:** tail is **CPU-bound translated UnityMain user-time**. Caveat:
  proves translated execution, not block-lookup as the specific cause (E5
  unresolved).

### E8: Process environment diff

- **Method:** LD root capture (`adb root` → `uid=0(su)`) vs ours.
- **Result:** only `OPENSSL_armcap=0` matches; ours alone has `VIRGL_DEBUG=nocoherent`,
  `INTEL_DEBUG=heur32`, `force_s3tc_enable=true`, `EGL_LOG_LEVEL=info`.
- **Verdict:** no causal link; env cleanup is comparison hygiene, not a fix.

### E9: LD tail measurement (directional)

- **Method:** SurfaceFlinger present-to-present dedup in a real LD battle.
- **Result:** 5,755 frames, **p90 7.89 ms**, p99 35.02 ms, 0.2% >50 ms.
- **Verdict:** strong contrast to ours (~78 ms pooled), but **UNMATCHED-SCENE**
  and the 144 Hz cadence floor is not production.

### E10: Matched anim-only protocol

- **Method:** alternating reps, tap-stamped animations, ≥300-frame windows,
  median-of-p90s with CI and spread.
- **Result:** tooling fixed along the way (layer auto-discovery, header parsers).
  Ours **8 animations, 77.82 ms** (CI 55.06–96.35), LD **18 animations, 8.41 ms**
  (CI 7.81–11.46); 0/8 vs 17/18 under 33.3 ms. But ours delivered 44–138
  frames/window (<300), only **2 counted reps/arm** (needed ≥5), and spread
  (ours 110%, LD 209–325%) exceeded the shift.

> [!WARNING]
> **INCONCLUSIVE / gauge held.** Only 2 counted reps/arm (≥5 needed) and 44–138
> frames/window (<300) were delivered. Spread exceeded the shift. User declined
> further runs.

## 3. Limitations and caveats

> [!NOTE]
> Cross-stack comparisons are **UNMATCHED-SCENE**. LD's 144 Hz present cadence floor
> is not production frame time. Neither supports an equivalence claim.

- **Unmatched scene/config:** different accounts, hypervisors, display paths,
  refresh rates; no matched-scene equivalence claim.
- **144 Hz cadence floor:** LD's low present-only p90 is not production time.
- **Incomplete protocol:** 2 reps/arm, sub-300-frame windows, spread > shift.
  No gauge move regardless of the ~9× absolute gap.
- **Instrument semantics:** H14TRANSLATE cannot answer the L1 question;
  translator-JIT is an inference, not a certified attribution.
- **No more user participation:** scored protocol is frozen.

## 4. Correction: the P7 / Houdini 13 stale entry

`optimization.md`'s P7 ("Houdini 13 transplant into Bliss16") predated the
user's Houdini 14, was never executed, yet was cited as "the only remaining
2×-scale path", stale and misleading. H14 was the right version and was tested
(E2, E3); translator replacement is **CLOSED**. Corrected as of 2026-12-13 in
`optimization.md`, `ld-tail/replication-candidate-plan.md` and `fps-scorecard.md`.
**No Houdini 13 action was ever pending; no translator files missing.**

## 5. Conclusion

Stable 30 FPS and the unlock were not achieved. The effort localized the tail to
single-thread Houdini-translated UnityMain CPU time and closed the other
hypotheses. Resume options are in [PROJECT-PAUSE-REPORT.md](../target/swarm-research/PROJECT-PAUSE-REPORT.md) §8.

## 6. File index

Evidence lives in tracked docs and the gitignored scratch ledger under
`target/swarm-research/`; the full index is `PROJECT-PAUSE-REPORT.md` §10, with
gauge/score in `fps-scorecard.md`. Key files: `FINAL-ASSESSMENT.md` (matched
verdict), `unlock-target-definition.md` (authoritative unlock definition),
`ld-tail/20261213-1440-stalltrace/thread-stall-result.md` (E7 evidence).
