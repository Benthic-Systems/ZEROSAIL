# LDPlayer comparator experiments (E9 / E10)

## Current understanding

- LDPlayer is the performance comparator: VirtualBox 6.1.50 + fastpipe host GL,
  A14/SDK34, 6 vCPU / 6144 MB, 144 Hz, VSync off. Ours is Bliss 15 arm64/WHPX
  (experiments.md line 33).
- E9 directional tail: 5,755 frames, p90 7.89 ms, p99 35.02 ms, 0.2% >50 ms,
  against ours ~78 ms pooled; UNMATCHED-SCENE and the 144 Hz cadence floor is
  not production time.
- E10 matched anim-only attempt: ours 8 animations, 77.82 ms (CI 55.06–96.35),
  LD 18 animations, 8.41 ms (CI 7.81–11.46); 0/8 vs 17/18 under 33.3 ms.
- INCONCLUSIVE / gauge held: only 2 counted reps/arm (≥5 needed), 44–138
  frames/window (<300), spread exceeded the shift. User declined further runs.

Entries are in experiments.md catalogue order; neither E9 nor E10 carries a date
in the source, so the order is not a verified chronology. Work was paused
2026-12-13 with the scored protocol frozen.

### Setup and instruments (experiments.md §1)

- **Question:** What stack and protocol were used for the comparator?
- **Setup:** | | Ours | LDPlayer |
  |---|---|---|
  | Hypervisor | QEMU + WHPX | VirtualBox 6.1.50, fastpipe host GL |
  | Guest | Bliss 15, x86_64, arm64-v8a FGO via Houdini 14 | A14/SDK34, 6 vCPU / 6144 MB |
  | Display | `virtio-vga-gl` + virglrenderer → ANGLE/D3D11 (RTX 5070) | `fastpipe` host GL, 144 Hz, VSync off |
  | Kernel | stock | `mitigations=off nosmap nosmep cpuidle.off=1 irqaffinity=0` |

  Both ran FGO at high quality. One VM at a time; QEMU uses `--adb-port 5556`
  (LDPlayer owns 5555). Bench runs need a 600 s clear of qemu/LDPlayer/cargo and
  `CARGO_BUILD_JOBS=2`.

  Instruments: **SurfaceFlinger latency** (`dumpsys SurfaceFlinger --latency`)
  on the FGO BLAST layer, via `matched-rep-start.ps1` / `matched-rep-stop.ps1`.
  The layer suffix changes on relaunch (LD `#101` → `#98`), so the script
  auto-discovers and validates it. A hardcoded layer silently samples a dead
  layer (N=1). **`anim-hostbin.py`**: host-clock dedup/binning (`--slice-ms` for
  no-click). **`anim-tail-diagnose.py`**: per-animation p90, bootstrap CI, spread.
  **`thread-stall-sample.ps1`**: per-thread R/S/D state and utime/stime. **Native
  microbench**: `BENCH_ROUNDS=10000000`, h12/h14 medians (ns/round).

  Scoring rule: a gauge move requires a scored anim-only window: unique buffer
  submissions, same sampler, **≥5 alternating counted reps/arm with the first
  discarded**, **≥300 frames/window**, labeled animations, median-of-p90s with
  spread, and a `partial` process-env capture if denied. Scene equality was
  waived (accounts cannot match quest/team/skills); cross-stack comparisons are
  **UNMATCHED-SCENE**. Bench results, stall traces and single windows are not
  gauge movers.
- **Evidence:** experiments.md original lines 28-59.
- **Conclusion:** comparator protocol defined; no equivalence claim licensed.
- **Next step:** TODO. Scored protocol frozen (no more user participation).

<a id="e9-ld-tail-measurement"></a>

### E9: LD tail measurement (directional)

- **Question:** How large is LDPlayer's present-to-present tail?
- **Setup:** SurfaceFlinger present-to-present dedup in a real LD battle.
- **Result:** 5,755 frames, **p90 7.89 ms**, p99 35.02 ms, 0.2% >50 ms.
- **Evidence:** experiments.md original lines 131-136.
- **Conclusion:** strong contrast to ours (~78 ms pooled), but **UNMATCHED-SCENE**
  and the 144 Hz cadence floor is not production.
- **Next step:** TODO. Work paused 2026-12-13.

<a id="e10-matched-anim-only-protocol"></a>

### E10: Matched anim-only protocol

- **Question:** Can a matched anim-only A/B move the gauge?
- **Setup:** alternating reps, tap-stamped animations, ≥300-frame windows,
  median-of-p90s with CI and spread.
- **Result:** tooling fixed along the way (layer auto-discovery, header parsers).
  Ours **8 animations, 77.82 ms** (CI 55.06–96.35), LD **18 animations, 8.41 ms**
  (CI 7.81–11.46); 0/8 vs 17/18 under 33.3 ms. But ours delivered 44–138
  frames/window (<300), only **2 counted reps/arm** (needed ≥5), and spread
  (ours 110%, LD 209–325%) exceeded the shift.
- **Evidence:** experiments.md original lines 138-151:
  >  [!WARNING]
  > **INCONCLUSIVE / gauge held.** Only 2 counted reps/arm (≥5 needed) and 44–138
  > frames/window (<300) were delivered. Spread exceeded the shift. User declined
  > further runs.
- **Conclusion:** **INCONCLUSIVE / gauge held**; ~9× absolute gap does not qualify
  as a gauge move (see limitations below).
- **Next step:** TODO. No further runs; user declined; work paused 2026-12-13.

### Limitations and caveats (experiments.md §3)

- **Question:** What prevents an equivalence or improvement claim?
- **Setup:** cross-stack comparison of LDPlayer and ours.
- **Result:** > [!NOTE]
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
- **Evidence:** experiments.md original lines 153-166.
- **Conclusion:** ruled out as gauge evidence; inconclusive as an A/B.
- **Next step:** TODO. Do not claim equivalence or a win.
