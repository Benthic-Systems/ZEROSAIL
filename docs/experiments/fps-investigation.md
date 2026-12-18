# FPS investigation

> [!NOTE]
> Gauge figures in this dated record reflect the values at the time.
> The current gauge is 10% (6-25); see [score and gauge](score-and-gauge.md).

Work paused 2026-12-13.

**Addendum (2026-12-14):** a scored, adapted same-stack matched anim-only run
and follow-up screenings were completed; records are in
`target/swarm-research/ld-tail/`. The matched run was INCONCLUSIVE / HOLD (gauge
and score unchanged); screenings were triage-only, and the A3 screen stopped
incomplete at 2/4.

## Setup and methodology

Note: the "Ours" column in the systems table is the Bliss 15 arm64 stack
().

> [!IMPORTANT]
> Score **45/100** and gauge **12% (6–25)** are unchanged. No experiment below was a
> scored, matched anim-only window, the only thing that can move them.

Terms: WHPX = Windows Hypervisor Platform; Houdini = ARM-on-x86 translator;
VirGL = guest GLES forwarded to the host GPU; DSO/JIT arena = shared-library and
just-in-time code the tail was attributed to.

**Abstract:** We sought stable 30 FPS for Fate/Grand Order (FGO v2.141.1) under
QEMU/WHPX and to replicate LDPlayer's advantage. Over-budget frames are
CPU-bound on one Houdini-translated UnityMain thread; translator build/version,
AES, fill rate, frame pacing, kernel/ASLR and graphics path were closed. A
matched LD-vs-ours anim-only run was INCONCLUSIVE (protocol bars unmet). A
scored, adapted same-stack matched anim-only run was completed 2026-12-14 and
was INCONCLUSIVE / HOLD (gauge and score unchanged). Canonical anim p90
**60.2 ms** (n=724); the scored target (≤ 33.3 ms) is unmet.

### Systems compared

| | Ours | LDPlayer |
|---|---|---|
| Hypervisor | QEMU + WHPX | VirtualBox 6.1.50, fastpipe host GL |
| Guest | Bliss 15, x86_64, arm64-v8a FGO via Houdini 14 | A14/SDK34, 6 vCPU / 6144 MB |
| Display | `virtio-vga-gl` + virglrenderer → ANGLE/D3D11 (RTX 5070) | `fastpipe` host GL, 144 Hz, VSync off |
| Kernel | stock | `mitigations=off nosmap nosmep cpuidle.off=1 irqaffinity=0` |

Both ran FGO at high quality. One VM at a time; QEMU uses `--adb-port 5556`
(LDPlayer owns 5555). Bench runs need a 600 s clear of qemu/LDPlayer/cargo and
`CARGO_BUILD_JOBS=2`.

### Instruments

- **SurfaceFlinger latency** (`dumpsys SurfaceFlinger --latency`) on the FGO
  BLAST layer, via `matched-rep-start.ps1` / `matched-rep-stop.ps1`. The layer
  suffix changes on relaunch (LD `#101` → `#98`), so the script auto-discovers
  and validates it. A hardcoded layer silently samples a dead layer (N=1).
- **`anim-hostbin.py`**: host-clock dedup/binning (`--slice-ms` for no-click).
- **`anim-tail-diagnose.py`**: per-animation p90, bootstrap CI, spread.
- **`thread-stall-sample.ps1`**: per-thread R/S/D state and utime/stime.
- **Native microbench**: `BENCH_ROUNDS=10000000`, h12/h14 medians (ns/round).

### Scoring rule

A gauge move requires a scored anim-only window: unique buffer submissions, same
sampler, **≥5 alternating counted reps/arm with the first discarded**,
**≥300 frames/window**, labeled animations, median-of-p90s with spread, and a
`partial` process-env capture if denied. Scene equality was waived (accounts
cannot match quest/team/skills); cross-stack comparisons are **UNMATCHED-SCENE**.
Bench results, stall traces and single windows are not gauge movers.

## Experiment catalogue (E1-E10)

### E1: Host-rendered GL replication (P4 / VirGL)

- **Question:** Does host-GPU raster remove the fill bottleneck?
- **Setup:** `virtio-vga-gl` with `video=1024x768 HWC=drm_minigbm
  GRALLOC=minigbm_arcvm` (drop `nomodeset HWACCEL=0`); measured combat presents
  and did DSO attribution.
- **Result:** combat runs end-to-end, dwell ~30 FPS; **zero samples in
  Mesa/virgl/SurfaceFlinger** during over-budget frames. `-force-gfx-direct`
  and low-res were flat/negative.
- **Evidence:** see also
  [P4 deep-dive](bliss15-arm64.md#p4-virgl-deep-dive).
- **Conclusion:** confirmed graphics replication in spirit; **not the tail
  cause**.

### E2: Translator build identity (X6)

- **Question:** Does LD's Houdini build differ and run faster?
- **Setup:** user supplied Houdini 14 (LD's own); hashes/sizes vs LD's recorded
  9,318,400 / 7,634,944 B.
- **Result:** **byte-identical. Verdict:** build-identity **DEAD**.
- **Evidence:** see
  [translators/houdini.md](translators/houdini.md#e2-translator-build-identity-x6).
- **Conclusion:** ruled out (build identity).

### E3: Android-14 / Houdini-14 transplant (X8, Zenith)

- **Question:** Does A14 userland with Houdini close the gap?
- **Setup:** unofficial Zenith-17.2 A14 guest, kernel 6.7.10, Houdini 14 via
  direct-path launcher; H14 bench n=10.
- **Result:** **H14 549.6 ns/round, n=10 CLEAN**, flat; witness 14/34.
- **Verdict:** A14 **acquitted with claim limits**; translator replacement CLOSED.
- **Evidence:** see
  [translators/houdini.md](translators/houdini.md).
- **Conclusion:** ruled out as the gap; translator replacement CLOSED.

### E4: AES feature (drop-`aes`)

- **Question:** Does removing `aes` help, given LD advertises no `aes`?
- **Setup:** CPU string without `aes`/`pclmulqdq`; h12 111.010 / h14 531.620
  vs control 109.110 / 518.715 (ns/round).
- **Result:** within noise, no >15% win.
- **Evidence:** .
- **Conclusion:** VALID-DROP-AES, **no gain**; CLOSED.

### E5: L1 / miss-rate instrumentation (H14TRANSLATE)

- **Question:** Do forced translation-cache exits explain the tail?
- **Setup:** uprobes at libhoudini funnel entries; VAL ratios with baseline
  subtraction.
- **Result:** non-zero after offset fix, but `blk_miss`/`blk_probe` ≈1.0 is
  first-slot fallthrough, not a validated miss rate; VAL bars failed.
- **Evidence:** .
- **Conclusion:** SEMANTICS-UNCLEAR; **no miss-rate claim licensed**; L1 closed.

### E6: Bench vs frame-time independence

- **Question:** Do bench improvements predict battle frame time?
- **Setup:** native microbench medians compared with battle-anim times.
- **Result:** bench medians swing (h12 109 / h14 518; older 113 / 550) while
  battle-anim times do not.
- **Evidence:** .
- **Conclusion:** bench is **not frame-time evidence**; bench-only arms excluded
  from gauge reasoning.

### E7: Per-thread stall trace

- **Question:** Is the tail I/O, kernel or GPU wait?
- **Setup:** per-thread R/S/D + utime/stime across 195 spike frames.
- **Result:** **0 D-state, 0 stime>utime, 194/195 on UnityMain**. DSO: **80.4%
  `libhoudini.so` + 10.8% JIT + 6.0% `libc.so`**, zero in libunity/Mesa/virgl/SF.
- **Evidence:** `ld-tail/20261213-1440-stalltrace/thread-stall-result.md`.
- **Conclusion:** tail is **CPU-bound translated UnityMain user-time**. Caveat:
  proves translated execution, not block-lookup as the specific cause (E5
  unresolved).

### E8: Process environment diff

- **Question:** Does the process environment explain the gap?
- **Setup:** LD root capture (`adb root` → `uid=0(su)`) vs ours.
- **Result:** only `OPENSSL_armcap=0` matches; ours alone has `VIRGL_DEBUG=nocoherent`,
  `INTEL_DEBUG=heur32`, `force_s3tc_enable=true`, `EGL_LOG_LEVEL=info`.
- **Evidence:** .
- **Conclusion:** no causal link; env cleanup is comparison hygiene, not a fix.

### E9: LD tail measurement (directional)

- **Question:** How large is LDPlayer's present tail?
- **Setup:** SurfaceFlinger present-to-present dedup in a real LD battle.
- **Result:** 5,755 frames, **p90 7.89 ms**, p99 35.02 ms, 0.2% >50 ms.
- **Evidence:** see
  [comparators/ldplayer.md](comparators/ldplayer.md#e9-ld-tail-measurement-directional).
- **Conclusion:** strong contrast to ours (~78 ms pooled), but **UNMATCHED-SCENE**
  and the 144 Hz cadence floor is not production.

### E10: Matched anim-only protocol

- **Question:** Can a matched anim-only A/B move the gauge?
- **Setup:** alternating reps, tap-stamped animations, ≥300-frame windows,
  median-of-p90s with CI and spread.
- **Result:** tooling fixed along the way (layer auto-discovery, header parsers).
  Ours **8 animations, 77.82 ms** (CI 55.06–96.35), LD **18 animations, 8.41 ms**
  (CI 7.81–11.46); 0/8 vs 17/18 under 33.3 ms. But ours delivered 44–138
  frames/window (<300), only **2 counted reps/arm** (needed ≥5), and spread
  (ours 110%, LD 209–325%) exceeded the shift.
- **Evidence:** see
  [comparators/ldplayer.md](comparators/ldplayer.md#e10-matched-anim-only-protocol).
- **Conclusion:** > [!WARNING] **INCONCLUSIVE / gauge held.** Only 2 counted
  reps/arm (≥5 needed) and 44–138 frames/window (<300) were delivered. Spread
  exceeded the shift. A scored, adapted same-stack matched run was completed
  2026-12-14 (target/ artifacts): INCONCLUSIVE / HOLD, gauge and score unchanged.

## Limitations and caveats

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
- **Later activity (2026-12-14):** an adapted same-stack matched run
  (INCONCLUSIVE / HOLD) and triage-only screenings are recorded in target/
  artifacts; gauge and score unchanged.

**Conclusion (experiments.md §5):** Stable 30 FPS and the unlock were not
achieved. The effort localized the tail to single-thread Houdini-translated
UnityMain CPU time and closed the other hypotheses. Resume options are in
paused 2026-12-13.

## Correction: P7 / Houdini 13 stale entry

- **Question:** Was a Houdini 13 transplant still pending?
- **Setup:** desk-study proposal predating the user-supplied Houdini 14 blobs.
- **Result:** `optimization.md`'s P7 ("Houdini 13 transplant into Bliss16")
  predated the user's Houdini 14, was never executed, yet was cited as "the only
  remaining 2×-scale path", stale and misleading. H14 was the right version and
  was tested (E2, E3); translator replacement is **CLOSED**. Corrected as of
  2026-12-13 in `optimization.md`, `ld-tail/replication-candidate-plan.md` and
  `fps-scorecard.md`. **No Houdini 13 action was ever pending; no translator
  files missing.**
- **Evidence:** see
  [translators/houdini.md](translators/houdini.md).
- **Conclusion:** ruled out / CLOSED; entry is history only.

## Confirmed dead ends

> [!CAUTION]
> Do not retry the approaches below. Each one is a confirmed dead end, and
> work is paused as of 2026-12-13.

- **Question:** Which levers are closed? **Setup:** recorded attempts and desk
  findings. **Evidence:** .
- **Result:** - **`icount` for FPS**: system emulation falls back to single-threaded
  round-robin under `-icount` per QEMU's MTTCG design doc; it is a determinism
  tool that costs wall-clock speed. Source:
  <https://www.qemu.org/docs/master/devel/multi-thread-tcg.html>
  - **Explicit `thread=multi`**: already the default for x86_64 TCG (same doc;
  also Phase 1 E3 above). No-op.
  - **qemu-3dfx**: Glide/Mesa passthrough patching QEMU ≤9.2 for *Windows* guests
    with guest-side DLL wrappers; the Android mechanism is upstream
    `virtio-vga-gl` + guest Mesa virgl (P4).
  - **BlissOS 14 on Windows QEMU**: Bliss's own QEMU guide says it will not work
    due to the lack of software rendering on Bliss 14; no newer sourced
    contradicting evidence was found. Source:
    <https://docs.blissos.org/installation/install-in-a-virtual-machine/install-in-qemu/>
  - **BlissOS 17 as an alternative guest**: the SourceForge `BlissOS17/` folders
    are empty placeholders (0 downloads), so there is no image to boot. (BlissOS
    20.2 substitute: X8 extraction PASS 2026-12-13; substitute `system`
    bit-verified, SHA-256
    `db44845aa95b109c44d29f8c823dae31fe3a2d9f61ceea0976a4ef670aa97c3d`; boot cell
    never flown, no boot claim; work paused 2026-12-13.)
  - **More F16C feature-subset permutations on QEMU 11.1.0**: locally proven
    SIGILL with `+f16c,+xsave` (no AVX) and with AVX; retesting subsets on the old
    binary is confounded. Change the binary (P1); translator replacement (P7) was
    closed 2026-12-13; see above.
  - **`HWC=drmfb GRALLOC=gbm` on std VGA**: local boot wedge with no DRM device
    present; the documented DRM pairings need an actual DRM device (P4).
  - **`dumpsys gfxinfo` as FPS evidence**: locally established undercount of
    Unity's surface (see diagnostics.md); use
    `zero-sail measure-fps` bursts on animated screens only.
  - **`-force-gfx-direct` for combat FPS**: tested 2026-12-12 (ring `e5d`): no
    gain (34.9 vs 35.7 ms med-of-med), attack worst-frame worse (59.1 vs 54.6 ms),
    one ART-GC SIGSEGV boot crash. UnityMain is compute-bound in R state; removing
    the render-thread handoff does not help. Do not retry.
  - **Resolution/fill-rate levers for combat FPS**: in-game 低解像度 tested 2026-12-12
    (ring `e5e`, toggle visually verified): med-of-med flat (34.6 vs 35.7 ms).
    Attribution shows translator-runtime dominance, so fill-rate reduction cannot
    be the lever; host-GPU saturation is formally unmeasured, but the guest-side
    wall is direct evidence.

## FPS method notes and attribution

- **Question:** How must title/battle FPS and attack-animation numbers be read?
- **Setup:** SF `--latency` BLAST layer, tail-40, 127/127 valid, untapped
  `--hold-open` dwell; r4 measurement script; combat rings `b-*`/`e5*`;
  `tools/pcdump` DSO attribution.
- **Result:** - **Clean-segment check (2026-12-11 r4, Bliss 15 arm64 WHPX, untapped
    `--hold-open` dwell):** title (SF `--latency` BLAST layer, tail-40, 127/127
    valid) median 32.711 ms = **30.57 FPS**, period identical; census 1.454 cores
    total, UnityMain 0.415. Battle dwell: median **30.57 FPS col2 / 28.65 col3**,
    period ~28.4 FPS; census 2.711 cores total, UnityMain 0.729. Ring-window/tail
    numbers, not by themselves sustained-FPS claims.
  - **Tail-slice bug found+fixed (r4 measurement script):** a PowerShell `..`
    precedence bug in the tail slice was fixed by computing `$tailStart`/`$tailEnd`
    first (`$allRows[$tailStart..$tailEnd]`); pre-fix tail slices should be
    recomputed, not quoted.
  - **Attack-animation FPS (2026-12-11 evening, Bliss 15 arm64 WHPX):** SF
    `--latency` BLAST tail-40, window proven by pre/post screencaps (card-burst →
    3rd Attack Arts) + enemy HP delta. r5 period-avg **8.83 FPS (113.2 ms)** /
    tail-median 13.10 FPS (76.3 ms) / full-window median 18.3 FPS; r6 same-session
    baseline anim@800 period 7.34 FPS (136.2 ms) / median 11.46 FPS (87.2 ms).
    Zero frames ≤20 ms in the animation window (never exceeds the cap during
    combat); dwell stays 30.57 FPS. Interpretation: raster/CPU-bound during
    effects, not vsync-cap-bound.
  - **Mid-battle `wm size` downscale lesson (2026-12-11 evening):**
    `wm size 640x480` set mid-battle only letterboxed. The Unity surface does not
    resize live (system restart-app toast), so that attempt is invalid as a raster
    test. Correct method (set size before app launch) was never measured.
    Pre-launch downscale stayed untried and deprioritized (fill is not the wall;
    work paused 2026-12-13).
  - **TailRows param-collision note (2026-12-11 evening):** a `$tailRows`
    parameter collision in the temp `measure_fps` script was fixed live (temp
    script only, distinct from the r4 `..` bug above); any pre-fix tail slices
    from that script should be recomputed, not quoted.
  - **Ring recapture caveat (2026-12-12, combat rings `b-*`/`e5*`):** the
    127-frame SF ring overlaps between files at the ~5 s cadence (actual ~5.05 s):
    32% of timestamps repeat and ~42% of >50 ms "spikes" are recaptures of the
    same frame (`b-*` set: 1002 raw → 581 unique). Dedupe by timestamp before
    quoting spike totals; per-file medians are unaffected. `anim-cap-*` files are
    byte-identical to `b-*` (same SHA-256). They are not an independent capture
    and not a menu baseline.
  - **Dwell "median" is a tail statistic:** the quoted dwell median is the median
    of the 40 slowest frames, not the full distribution; the recomputed `b-*`
    dwell mean is 36.9 ms. Name which statistic a number is before comparing
    configs.
  - **DSO attribution tooling (2026-12-12):** `tools/pcdump` (SEIZE sampler) works
    under `adb root` + Permissive SELinux; `zero-sail-guest-tools dso-attr` drives
    it and attributes the dump with the shared `pcattr` core
    (`zero-sail attribute-pcdump` on the host) mapping SAMPLE RIP values (x86_64
    `R64` index 16) through the dumped maps. Combat result on UnityMain (250
    samples): 80.4% `libhoudini.so`, 2.4% `libtcb.so`, 10.8% JIT arena
    (`[anon:Mem_0x20000000]`), 6.0% `libc.so`, 0.4% `libart.so`; zero samples in
    libunity/Mesa/virgl/SF. The pegged vCPU is the ARM translator runtime (~93%
    combined with the JIT arena).
  - **One-command combat bracket:**
    `zero-sail-guest-tools census-cap <prefix> <n>` (previously
    `scripts/census-cap.sh`) = pre/post screencaps + head-ordered `top -H` census
    - SF `--latency` BLAST ring; parse with `zero-sail parse-anim`.
  - **Attack-window interpretation update (2026-12-12):** the r5/r6
    "raster/CPU-bound" reading is refined by attribution. Under VirGL the
    attack-effect cost is dominated by Houdini translation (translator runtime +
    JIT arena ≈93% of UnityMain samples), not rasterization; the fill-rate lever
    (in-game 低解像度) measures flat (ring `e5e`). See the field log in
    optimization.md.
- **Evidence:** see
  [FPS labels](bliss15-arm64.md#fps-labels-used-in-this-file)
  for the 32.711 ms labels.
- **Conclusion:** confirmed (measurement caveats, translator dominance);
  **NOT TESTED**: correct pre-launch downscale method was never measured.
