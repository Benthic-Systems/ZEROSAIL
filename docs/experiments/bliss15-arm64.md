# Bliss 15 arm64 experiments

## Current understanding

- The load-bearing QEMU CPU string for the arm64 bundle is
  `qemu64,+ssse3,+sse4.1,+sse4.2,+popcnt,+aes,+pclmulqdq` (do not trim); bare
  `qemu64` dies instantly with `0xdead0000`.
- Rank B at title (2026-12-11 21:57) and Rank EX r4 (login 22:27:32,
  `BattleScene` 22:28:18) were reached. Title and battle dwell sit in the
  ~30 FPS region; attack-animation windows never reach the 20 ms cap and are
  translation-bound, not vsync-bound.
- VirGL r1 never launched; the `video=1024x768 HWC=drm_minigbm
  GRALLOC=minigbm_arcvm` shape runs combat end-to-end. Every cheap lever
  (`-force-gfx-direct`, in-game 低解像度, P8 `ssd=off`) measured flat or
  negative; DSO attribution puts ~93% of UnityMain samples in the Houdini
  translator runtime plus JIT arena.
- Score **45/100**, gauge **12% (6–25)** are unchanged; canonical anim p90
  **60.2 ms** (n=724) against the ≤ **33.3 ms** target. Work paused
  2026-12-13.

### Measurement-label resolution (applies to every 32.711 ms occurrence here)

Primary sources: `results.md` original lines 95-97 and `diagnostics.md`
original lines 461-466 (both migrated into this file). Title clean-segment
(2026-12-11 r4, Bliss 15 arm64 WHPX): median present interval 32.711 ms =
30.57 FPS. Battle dwell: 30.57 FPS (col2) / 28.65 FPS (col3). Some later pages
call the shared col2 value "battle dwell 32.711 ms"; both labels refer to the
recorded 30.57 FPS value. Because 1000/30.57 ≈ 32.711, later pages attached
32.711 ms to "battle dwell"; do not silently pick one label. The number is
kept once per migrated entry; its two contexts are stated here.

<a id="cpu-string-rank-b-ex-r4"></a>

### CPU string, Rank B and Rank EX r4

- **Question:** Which CPU string makes the arm64 bundle load, and how far does
  the game progress on Bliss 15 arm64/WHPX?
- **Setup:** Bliss 15 arm64 bundle on the WHPX guest; bare `qemu64` is the
  failing control; enriched string under test.
- **Result:** The arm64 bundle on this guest: bare `qemu64` dies instantly
  (`0xdead0000`, Houdini64 CPU-feature gate). The **exact load-bearing CPU
  string** is `qemu64,+ssse3,+sse4.1,+sse4.2,+popcnt,+aes,+pclmulqdq` (do not
  trim). With it: Rank B at title (2026-12-11 21:57), then **Rank EX r4**:
  login 22:27:32, `BattleScene` 22:28:18, tutorial battle entered and combat
  resolved (enemy HP 100,000 → 92,713; Saber NP 0% → 5%). Measured at title:
  median present interval 32.711 ms = **30.57 FPS**, census 1.454 cores /
  UnityMain 0.415; battle dwell 30.57 FPS (col2) / 28.65 (col3), census 2.711
  cores / UnityMain 0.729.
- **Evidence:** `results.md` original lines 88-97; the title measurement is the
  clean-segment check in diagnostics.md original lines 461-466 (migrated below
  under [FPS method notes](#fps-method-notes)). Both sources are cited for the
  [label resolution](#measurement-label-resolution-applies-to-every-32711-ms-occurrence-here).
- **Conclusion:** confirmed (CPU string load-bearing; Rank B and r4 EX
  reached). Measurement labels resolved as stated above.
- **Next step:** TODO. Work paused 2026-12-13.

<a id="attack-animation-r5-r6"></a>

### Attack-animation FPS (r5 / r6)

- **Question:** Does combat attack animation reach the 20 ms / 30 FPS cap?
- **Setup:** SF `--latency` BLAST tail-40, window proven by pre/post screencaps
  (card-burst → 3rd Attack Arts) + enemy HP delta; 2026-12-11 evening, Bliss 15
  arm64 WHPX.
- **Result:** **Attack animation (r5/r6):** r5 period-avg **8.83 FPS (113.2
  ms)**, tail-median 13.10, full-window median 18.3; r6 same-session baseline
  period 7.34 FPS (136.2 ms) / median 11.46. Zero frames ≤20 ms → never at the
  cap during combat; raster/CPU-bound, not vsync-bound (2026-12-12 attribution:
  the CPU cost is the Houdini translator runtime: 80% of UnityMain samples in
  `libhoudini.so`; field log in [optimization.md](../optimization.md)).
- **Evidence:** results.md original lines 98-104; diagnostics.md original lines
  471-478; CHANGELOG.md lines 153-157: `parse-anim`: SurfaceFlinger `--latency`
  ring → attack-animation frame intervals + FPS; the metric behind the
  combat-animation finding (attack-animation period-avg 8.83 FPS on r5 vs 7.34
  FPS same-session baseline r6; tail-medians 13.10 / 11.46).
- **Conclusion:** confirmed (never at cap during combat; translation-bound per
  2026-12-12 attribution).
- **Next step:** TODO. Work paused 2026-12-13.

<a id="virgl-r1-r2"></a>

### VirGL r1 never launched / r2 shape

- **Question:** Can VirGL forward FGO graphics on Bliss 15 arm64?
- **Setup:** VirGL arm64 r1; then the `video=1024x768 HWC=drm_minigbm
  GRALLOC=minigbm_arcvm` shape (r2 family).
- **Result:** **VirGL arm64 r1 never launched** ("Unable to initialize the Unity
  Engine Graphics API"), with 52× SET_SCANOUT (ctrl `0x103` / error `0x1203`);
  QEMU exited `0xc0000005`, superseded 2026-12-12 by the `video=1024x768
  HWC=drm_minigbm GRALLOC=minigbm_arcvm` shape, which runs FGO combat end-to-end
  (dwell presents in the ~30 FPS region in the recorded rings; E1/E5 title/map
  tests found production ≈ presents, invariant at 144 Hz: production-bound
  there, not a present-side hold; attack effects translation-bound). See
  [P4 deep-dive](#p4--virgl-deep-dive).
- **Evidence:** results.md original lines 105-113.
- **Conclusion:** ruled out (r1 never launched); confirmed (r2 shape runs combat
  end-to-end).
- **Next step:** TODO. Work paused 2026-12-13.

<a id="methodology"></a>

### Setup and methodology (from experiments.md §1)

Note: the "Ours" column in the systems table is the Bliss 15 arm64 stack
(experiments.md original line 33).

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
matched LD-vs-ours anim-only run was INCONCLUSIVE (protocol bars unmet; user
declined more runs). Canonical anim p90 **60.2 ms** (n=724); the scored target
(≤ 33.3 ms) is unmet.

#### 1.1 Systems compared

| | Ours | LDPlayer |
|---|---|---|
| Hypervisor | QEMU + WHPX | VirtualBox 6.1.50, fastpipe host GL |
| Guest | Bliss 15, x86_64, arm64-v8a FGO via Houdini 14 | A14/SDK34, 6 vCPU / 6144 MB |
| Display | `virtio-vga-gl` + virglrenderer → ANGLE/D3D11 (RTX 5070) | `fastpipe` host GL, 144 Hz, VSync off |
| Kernel | stock | `mitigations=off nosmap nosmep cpuidle.off=1 irqaffinity=0` |

Both ran FGO at high quality. One VM at a time; QEMU uses `--adb-port 5556`
(LDPlayer owns 5555). Bench runs need a 600 s clear of qemu/LDPlayer/cargo and
`CARGO_BUILD_JOBS=2`.

#### 1.2 Instruments

- **SurfaceFlinger latency** (`dumpsys SurfaceFlinger --latency`) on the FGO
  BLAST layer, via `matched-rep-start.ps1` / `matched-rep-stop.ps1`. The layer
  suffix changes on relaunch (LD `#101` → `#98`), so the script auto-discovers
  and validates it. A hardcoded layer silently samples a dead layer (N=1).
- **`anim-hostbin.py`**: host-clock dedup/binning (`--slice-ms` for no-click).
- **`anim-tail-diagnose.py`**: per-animation p90, bootstrap CI, spread.
- **`thread-stall-sample.ps1`**: per-thread R/S/D state and utime/stime.
- **Native microbench**: `BENCH_ROUNDS=10000000`, h12/h14 medians (ns/round).

#### 1.3 Scoring rule

A gauge move requires a scored anim-only window: unique buffer submissions, same
sampler, **≥5 alternating counted reps/arm with the first discarded**,
**≥300 frames/window**, labeled animations, median-of-p90s with spread, and a
`partial` process-env capture if denied. Scene equality was waived (accounts
cannot match quest/team/skills); cross-stack comparisons are **UNMATCHED-SCENE**.
Bench results, stall traces and single windows are not gauge movers.

<a id="experiments-e1-e10"></a>

### Experiment catalogue E1-E10 (from experiments.md §2)

#### E1: Host-rendered GL replication (P4 / VirGL)

- **Question:** - **Hypothesis:** host-GPU raster removes the fill bottleneck.
- **Setup:** `virtio-vga-gl` with `video=1024x768 HWC=drm_minigbm
  GRALLOC=minigbm_arcvm` (drop `nomodeset HWACCEL=0`); measured combat presents
  and did DSO attribution.
- **Result:** combat runs end-to-end, dwell ~30 FPS; **zero samples in
  Mesa/virgl/SurfaceFlinger** during over-budget frames. `-force-gfx-direct`
  and low-res were flat/negative.
- **Evidence:** experiments.md original lines 63-72; see also
  [P4 deep-dive](#p4--virgl-deep-dive).
- **Conclusion:** confirmed graphics replication in spirit; **not the tail
  cause**.
- **Next step:** TODO. Work paused 2026-12-13.

#### E2: Translator build identity (X6)

- **Question:** - **Hypothesis:** LD's Houdini build differs and is faster.
- **Setup:** user supplied Houdini 14 (LD's own); hashes/sizes vs LD's recorded
  9,318,400 / 7,634,944 B.
- **Result:** **byte-identical. Verdict:** build-identity **DEAD**.
- **Evidence:** experiments.md original lines 74-79; see
  [translators/houdini.md](translators/houdini.md#x6-build-identity).
- **Conclusion:** ruled out (build identity).
- **Next step:** TODO. No action.

#### E3: Android-14 / Houdini-14 transplant (X8, Zenith)

- **Question:** - **Hypothesis:** A14 userland/Houdini closes the gap.
- **Setup:** unofficial Zenith-17.2 A14 guest, kernel 6.7.10, Houdini 14 via
  direct-path launcher; H14 bench n=10.
- **Result:** **H14 549.6 ns/round, n=10 CLEAN**, flat; witness 14/34.
- **Verdict:** A14 **acquitted with claim limits**; translator replacement CLOSED.
- **Evidence:** experiments.md original lines 81-87; see
  [translators/houdini.md](translators/houdini.md#x8-a14-houdini-14).
- **Conclusion:** ruled out as the gap; translator replacement CLOSED.
- **Next step:** TODO. No action.

#### E4: AES feature (drop-`aes`)

- **Question:** Does removing `aes` help, given LD advertises no `aes`?
- **Setup:** CPU string without `aes`/`pclmulqdq`; h12 111.010 / h14 531.620
  vs control 109.110 / 518.715 (ns/round).
- **Result:** within noise, no >15% win.
- **Evidence:** experiments.md original lines 89-95.
- **Conclusion:** VALID-DROP-AES, **no gain**; CLOSED.
- **Next step:** TODO. No action.

#### E5: L1 / miss-rate instrumentation (H14TRANSLATE)

- **Question:** Do forced translation-cache exits explain the tail?
- **Setup:** uprobes at libhoudini funnel entries; VAL ratios with baseline
  subtraction.
- **Result:** non-zero after offset fix, but `blk_miss`/`blk_probe` ≈1.0 is
  first-slot fallthrough, not a validated miss rate; VAL bars failed.
- **Evidence:** experiments.md original lines 97-104.
- **Conclusion:** SEMANTICS-UNCLEAR; **no miss-rate claim licensed**; L1 closed.
- **Next step:** TODO. No action.

#### E6: Bench vs frame-time independence

- **Question:** Do bench improvements predict battle frame time?
- **Setup:** native microbench medians compared with battle-anim times.
- **Result:** bench medians swing (h12 109 / h14 518; older 113 / 550) while
  battle-anim times do not.
- **Evidence:** experiments.md original lines 106-112.
- **Conclusion:** bench is **not frame-time evidence**; bench-only arms excluded
  from gauge reasoning.
- **Next step:** TODO. No action.

#### E7: Per-thread stall trace

- **Question:** Is the tail I/O, kernel or GPU wait?
- **Setup:** per-thread R/S/D + utime/stime across 195 spike frames.
- **Result:** **0 D-state, 0 stime>utime, 194/195 on UnityMain**. DSO: **80.4%
  `libhoudini.so` + 10.8% JIT + 6.0% `libc.so`**, zero in libunity/Mesa/virgl/SF.
- **Evidence:** experiments.md original lines 114-122; `ld-tail/20261213-1440-stalltrace/thread-stall-result.md`.
- **Conclusion:** tail is **CPU-bound translated UnityMain user-time**. Caveat:
  proves translated execution, not block-lookup as the specific cause (E5
  unresolved).
- **Next step:** TODO. No further runs; work paused 2026-12-13.

#### E8: Process environment diff

- **Question:** Does the process environment explain the gap?
- **Setup:** LD root capture (`adb root` → `uid=0(su)`) vs ours.
- **Result:** only `OPENSSL_armcap=0` matches; ours alone has `VIRGL_DEBUG=nocoherent`,
  `INTEL_DEBUG=heur32`, `force_s3tc_enable=true`, `EGL_LOG_LEVEL=info`.
- **Evidence:** experiments.md original lines 124-129.
- **Conclusion:** no causal link; env cleanup is comparison hygiene, not a fix.
- **Next step:** TODO. No action.

#### E9: LD tail measurement (directional)

- **Question:** How large is LDPlayer's present tail?
- **Setup:** SurfaceFlinger present-to-present dedup in a real LD battle.
- **Result:** 5,755 frames, **p90 7.89 ms**, p99 35.02 ms, 0.2% >50 ms.
- **Evidence:** experiments.md original lines 131-136; see
  [comparators/ldplayer.md](comparators/ldplayer.md#e9-ld-tail-measurement).
- **Conclusion:** strong contrast to ours (~78 ms pooled), but **UNMATCHED-SCENE**
  and the 144 Hz cadence floor is not production.
- **Next step:** TODO. Work paused 2026-12-13.

#### E10: Matched anim-only protocol

- **Question:** Can a matched anim-only A/B move the gauge?
- **Setup:** alternating reps, tap-stamped animations, ≥300-frame windows,
  median-of-p90s with CI and spread.
- **Result:** tooling fixed along the way (layer auto-discovery, header parsers).
  Ours **8 animations, 77.82 ms** (CI 55.06–96.35), LD **18 animations, 8.41 ms**
  (CI 7.81–11.46); 0/8 vs 17/18 under 33.3 ms. But ours delivered 44–138
  frames/window (<300), only **2 counted reps/arm** (needed ≥5), and spread
  (ours 110%, LD 209–325%) exceeded the shift.
- **Evidence:** experiments.md original lines 138-151; see
  [comparators/ldplayer.md](comparators/ldplayer.md#e10-matched-anim-only-protocol).
- **Conclusion:** > [!WARNING] **INCONCLUSIVE / gauge held.** Only 2 counted
  reps/arm (≥5 needed) and 44–138 frames/window (<300) were delivered. Spread
  exceeded the shift. User declined further runs.
- **Next step:** TODO. Scored protocol frozen; no more user participation.

<a id="limitations"></a>

### Limitations and caveats (experiments.md §3)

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

**Conclusion (experiments.md §5):** Stable 30 FPS and the unlock were not
achieved. The effort localized the tail to single-thread Houdini-translated
UnityMain CPU time and closed the other hypotheses. Resume options are in
`../../target/swarm-research/PROJECT-PAUSE-REPORT.md` §8. **Next step:** TODO, work
paused 2026-12-13.

<a id="p7-correction"></a>

### Correction: the P7 / Houdini 13 stale entry (experiments.md §4)

- **Question:** Was a Houdini 13 transplant still pending?
- **Setup:** desk-study proposal predating the user-supplied Houdini 14 blobs.
- **Result:** `optimization.md`'s P7 ("Houdini 13 transplant into Bliss16")
  predated the user's Houdini 14, was never executed, yet was cited as "the only
  remaining 2×-scale path", stale and misleading. H14 was the right version and
  was tested (E2, E3); translator replacement is **CLOSED**. Corrected as of
  2026-12-13 in `optimization.md`, `ld-tail/replication-candidate-plan.md` and
  `fps-scorecard.md`. **No Houdini 13 action was ever pending; no translator
  files missing.**
- **Evidence:** experiments.md original lines 168-175; see
  [translators/houdini.md](translators/houdini.md#p7-correction).
- **Conclusion:** ruled out / CLOSED; entry is history only.
- **Next step:** TODO. No action.

<a id="p8-ssd-off"></a>

### P8: `-accel whpx,ssd=off`

- **Question:** Does disabling WHPX's separate security domain improve combat
  frame time?
- **Setup:** `-accel whpx,ssd=off` on the Bliss 15 WHPX route, single variable
  vs the r5/r6 baselines; in-combat input verified (host taps → guest
  `BTN_MOUSE`).
- **Result:** | P8 | `-accel whpx,ssd=off` on any working WHPX route | Disabling
  WHPX's separate security domain gives a significant MMIO performance increase
  (QEMU WHPX doc); software-rendered framebuffers are MMIO-heavy. | **Tested
  2026-12-12: dwell parity; animation never captured (work paused 2026-12-13)**
  (Bliss 15 WHPX route, single variable vs the r5/r6 baselines): (battle dwell
  median 32.711 ms = 30.57 FPS, identical to baseline; no dwell headroom in
  this measurement). The discriminating metric, attack-animation FPS (r6
  same-session baseline: period-avg 7.34 FPS / median 11.46; r5: period-avg
  8.83 FPS / tail-median 13.10), was not captured for the `ssd=off` variable
  (animation was measured later on the `ssd`-on VirGL route in the field log
  below; no capture was armed before the 2026-12-13 pause). In-combat input was
  verified: host taps → guest `BTN_MOUSE`. Methodology note: continuous 2.5 s
  adb polling degraded guest frame pacing to ~18 FPS (measurement artifact); 8 s
  polling verified cadence-clean (30.6 FPS); baselines used one-shot samples.
  Security tradeoff (a Hyper-V mitigation switched off). This is a documented
  local research-VM setting only, never a shipped default. |
- **Evidence:** optimization.md original line 343; CHANGELOG.md lines 454-458:
  **P8 WHPX `ssd=off` test (2026-12-12):** `-accel whpx,ssd=off` on the Bliss 15
  WHPX route gave battle-dwell parity at 30.57 FPS (animation-FPS measurement
  pending). Disabling WHPX's separate security domain is a research-VM-only
  tradeoff, never a shipped default.
- **Conclusion:** ruled out (no dwell headroom); animation **NOT TESTED** for this
  variable. The "battle dwell 32.711 ms" label is resolved above: both labels
  refer to the recorded 30.57 FPS value; the 32.711 ms title clean-segment
  measurement is also 30.57 FPS.
- **Next step:** TODO. Work paused 2026-12-13.

<a id="p4--virgl-deep-dive"></a>

### P4: VirGL deep-dive

- **Question:** Can `virtio-vga-gl` + VirGL remove SwiftShader from the guest
  CPU path and cure the tail?
- **Setup:** `-display none` + GL device (realize-fail), `--window`, then
  egl-headless plumbing; Bliss 15 WHPX headless VirGL smoke and FGO runs.
- **Result:** **Research update 2026-12-11: was blocked/unverified (headless
  smoke since PASSed, below):** `-display none` + a GL device realize-fails;
  `--window` was required until egl-headless plumbing landed. Shipped ISOs
  contain a Virgl boot entry (`HWC=drm_minigbm GRALLOC=minigbm_arcvm`). Kernels
  are 6.1.112 with `CONFIG_DRM_VIRTIO_GPU=m` (whether Bliss init loads the module
  was never verified; left UNKNOWN at the 2026-12-13 pause). Guest Mesa 24.0.8 is
  GL-only: no Venus/Vulkan (Venus needs ≥24.2), and no venus/blob/hostmem on
  WIN32. QMP screendump is likely black under `sdl,gl=on`. Judge by the `--window`
  framebuffer + `adb screencap`, not QMP frames.

  The supervisor's `--vga-device` plumbing (`-vga none` + `-device D`,
  `sdl,gl=on` when windowed) exists; since `97cc990` headless GL devices also
  get `-display egl-headless,gl=on` automatically, so VirGL runs no longer
  require `--window`. Distinct from the wedged `drmfb`+`gbm` on std VGA. Here a
  real DRM device is intended.

  **Host GPU update 2026-12-11:** an RTX 5070 is present
  (`Win32_VideoController`), so the VirGL→ANGLE→D3D11 hardware path is viable on
  this host (not WARP-only).

  Headless VirGL plumbing is live (`97cc990`: headless GL devices auto-use
  `-display egl-headless,gl=on`); the Bliss 15 WHPX headless VirGL boot-smoke
  **PASSed 2026-12-11 21:27** (boot 32 s to `sys.boot_completed=1`; GLES
  `Mesa, virgl (ANGLE (NVIDIA GeForce RTX 5070…), OpenGL ES 2.0 Mesa 24.0.8`).
  FGO-under-VirGL remained unresolved: `fgo-test` virgl-r1 **HUNG at Unity gfx
  init** (last Unity log `Product Name: Fate/GO` 21:29:47, no disclaimer and no
  Fatal signal through log end 21:33:10, on the smoke's `GRALLOC=minigbm_arcvm`
  pairing; host `SET_SCANOUT` spam decoded: ctrl `0x103` =
  `VIRTIO_GPU_CMD_SET_SCANOUT`, error `0x1203` =
  `VIRTIO_GPU_RESP_ERR_INVALID_RESOURCE_ID`, i.e. invalid-resource, narrowed to
  unknown resource or no D3D11 shared texture). Fix candidate `GRALLOC=minigbm`
  was never live-tested (work paused 2026-12-13). An arm64 VirGL driver is
  prepped temp-only (enriched CPU string, `GRALLOC=minigbm` default; **not
  executed**).

  QMP screendump under `egl-headless` + `virtio-vga-gl` fails `no surface`
  deterministically: after guest `SET_SCANOUT` the console kind is
  `SCANOUT_TEXTURE` and `qemu_console_surface()` returns NULL for non-SURFACE
  kinds, despite egl-headless's pixman shadow surface; since `5269df8` the
  supervisor automatically falls back to a loopback VNC/RFB screendump for
  headless GL (QMP attempted first), with adb `screencap` remaining the
  independent cross-check (346,098 B screencap captured in the smoke).

  QEMU exited `0xc0000005` after the smoke (supervisor had already recorded
  boot-android OK, **Rank S**). This remained a watch item (work paused
  2026-12-13).

  FGO-under-VirGL is **measured on arm64** (2026-12-12; see the field log
  below); arm32 was never tested (work paused 2026-12-13).

  The arm64 r1 run (2026-12-11 evening; `GRALLOC=minigbm`, `HWC=drm_minigbm`,
  `video=1280x720`) was **NEVER-LAUNCHED**: Unity hardware-warning → "Unable to
  initialize the Unity Engine Graphics API"; 52× `SET_SCANOUT` (ctrl `0x103` /
  error `0x1203`; same root-cause family as the ARM32 hang, error-exit
  manifestation); supervisor VNC+QMP screendumps all failed (0 frames; driver
  adb screencaps worked); QEMU exited `0xc0000005` (access violation) at the end
  of r1. That falsifies the simple "drop `_arcvm`" fix for arm64.

  Next candidate V2 `HWC=drmfb` was prepped temp-only but never run (work paused
  2026-12-13).
- **Evidence:** optimization.md original lines 339, 346-409. P4 table row:
  | P4 | VirGL `virtio-vga-gl` + `HWC=drm_minigbm`/`GRALLOC=minigbm_arcvm` | Guest
  Mesa virgl forwards GLES to the host `libvirglrenderer`/ANGLE GPU (the research
  report notes the host DLLs are present in the installed QEMU), removing
  SwiftShader from the guest CPU path; needs modeset, so drop `nomodeset
  HWACCEL=0`, plus `video=<res>` in the append. | **Verified shape in combat
  2026-12-12.** FGO-under-VirGL was measured on arm64 (field log below); arm32
  was never tested (work paused 2026-12-13). Status and evidence are in
  [P4: VirGL deep-dive](#p4--virgl-deep-dive). |
- **Conclusion:** confirmed (VirGL shape works in combat on arm64); ruled out
  (r1, `-force-gfx-direct`, low-res as tail cures); **NOT TESTED**: arm32,
  `GRALLOC=minigbm` live fix, V2 `HWC=drmfb`, module-load check (UNKNOWN).
- **Next step:** TODO. Work paused 2026-12-13.

<a id="virgl-field-log"></a>

### VirGL combat field log (2026-12-12)

- **Question:** Which combat-side variables move frame time under the verified
  VirGL shape?
- **Setup:** Bliss 15 arm64 (WHPX, 8 GiB, `-smp 4`, windowed `sdl,gl=on` +
  `-device virtio-vga-gl`, append `video=1024x768 HWC=drm_minigbm
  GRALLOC=minigbm_arcvm`, no `nomodeset HWACCEL=0`; encoded in the launcher as
  `--virgl` (2026-12-12); see [usage.md](../usage.md) for the command forms).
  Rings: `zero-sail-guest-tools census-cap` (formerly `scripts/census-cap.sh`;
  pre/post screencaps + head-ordered `top -H` census + SF `--latency` BLAST ring,
  ~5–6 s cadence), parsed with `zero-sail parse-anim`. Caveats: ~42% of raw >50 ms
  ring "spikes" are recaptures of the same frame (dedupe before quoting totals),
  and the quoted dwell median is a tail statistic. Both caveats are documented
  in [diagnostics.md](../diagnostics.md). Per-file medians shift ±1 ms between
  parse-filter generations; every A/B below is same-generation.
- **Result:** | Ring | Variable | Result |
  |---|---|---|
  | `e5` | baseline, MT rendering | 15 files; per-file medians 32.1–54.6 ms (med-of-med ≈35 ms ≈ 28 FPS); attack-phase files worst (54.6 ms), spikes to 925 ms; 15 raw >400 ms spikes. Guest at 8 GiB: `MemAvailable` ≈5.3 GiB, `pswpin`/`pswpout` 0. No guest-side paging signal |
  | `e4` | `--memory 6144` A/B | **INVALID**: wrong append launched SwiftShader (no `/dev/dri`); confounded with the RAM change. Its combat band ≈ the VirGL band, which is itself evidence the bottleneck is guest-side |
  | `e5d` | `-force-gfx-direct` | **REJECTED**: med-of-med 34.9 vs 35.7 ms: no gain; attack worst file 59.1 vs 54.6 ms: worse; first launch died at 10 s (ART GC SIGSEGV, HeapTaskDaemon, `tombstone_18`). Flag verified applied (census: no `UnityGfxDeviceW`; UnityMain 96.5% R). The fence/MT-handoff theory is dead. UnityMain is compute-bound in R state |
  | `e5e` | in-game 低解像度 | **NO GAIN**: med-of-med 34.6 vs 35.7 ms: noise; attack files 43.3–56.2 ms, spikes to 931 ms, 29 raw >400 ms spikes in 12 files (vs 15 in 15). Toggle visually verified (soft 3D, crisp UI). Fill rate is not the wall |
- **Evidence:** optimization.md original lines 411-432.
- **Conclusion:** every cheap lever measured flat or negative; fill rate is not
  the wall; `e4` INVALID (confounded).
- **Next step:** TODO. Work paused 2026-12-13.

<a id="dso-attribution"></a>

### DSO attribution and net reading

- **Question:** What code is the pegged UnityMain vCPU actually executing?
- **Setup:** pcdump under `adb root` + Permissive, pid 3493, combat load; census
  taken minutes before.
- **Result:** **DSO attribution** (pcdump under `adb root` + Permissive, pid 3493,
  combat load). A census taken minutes before showed UnityMain 93.7% R and
  UnityGfxDeviceW 18.7%. UnityMain 250 samples = **80.4% `libhoudini.so` + 2.4%
  `libtcb.so` + 10.8% JIT arena (`[anon:Mem_0x20000000]`) + 6.0% `libc.so` +
  0.4% `libart.so`**; zero samples in libunity/Mesa/virgl/SF libs. The pegged
  vCPU (UnityMain 93–96% R) is the Houdini translator runtime plus its
  translated code (~93% combined). The JIT arena is saturated but stable (Rss
  9312/10752 kB flat across snapshots 6 s apart). Recompilation thrash is ruled
  out.

  **Net reading:** normal combat phases present at per-file medians ≈32-36 ms
  (~30 FPS region); E1/E5 title/map tests found production ≈ presents and
  invariant at 144 Hz, so present dwell as production-bound in those tests
  rather than proof of an internal cap holding back faster frames; attack
  effects run ~5–16 FPS windows and are translation-bound. Every cheap lever
  measured flat or negative (P8 `ssd=off` dwell parity, `-force-gfx-direct`,
  低解像度; `VIRGL_DISABLE_MT` is a Windows no-op; mid-battle `wm size` invalid,
  pre-launch downscale never tried and deprioritized because fill is not the
  wall; work paused 2026-12-13). Translator replacement (P7 = Houdini 13 into
  Bliss16) was **closed 2026-12-13**: the user supplied Houdini 14 (LD's own),
  byte-identical to LD's blobs (build hypothesis dead) and flat in the
  Zenith/A14 transplant (H14 549.6 n=10 CLEAN, acquitted). The P7 desk study +
  `libhoudini.so` hot-region analysis + G1/G2 closure ranking commissioned
  2026-12-12 (research handoff Task 3) now describe a retired path. No ~2× lever
  remains.
- **Evidence:** optimization.md original lines 433-457.
- **Conclusion:** confirmed (translator runtime dominance); ruled out
  (recompilation thrash, cheap graphics levers, translator replacement).
- **Next step:** TODO. Work paused 2026-12-13.

<a id="dead-ends"></a>

### Confirmed dead ends (do not retry)

> [!CAUTION]
> Do not retry the approaches below. Each one is a confirmed dead end, and
> work is paused as of 2026-12-13.

- **Question:** Which levers are closed? **Setup:** recorded attempts and desk
  findings. **Evidence:** optimization.md original lines 463-501.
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
- **Conclusion:** ruled out (all listed). **Next step:** TODO. Do not retry.

<a id="fps-method-notes"></a>

### FPS method notes and attribution (diagnostics.md 461-518)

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
    `zero-sail-guest-tools census-cap <prefix> <n>` (formerly
    `scripts/census-cap.sh`) = pre/post screencaps + head-ordered `top -H` census
    + SF `--latency` BLAST ring; parse with `zero-sail parse-anim`.
  - **Attack-window interpretation update (2026-12-12):** the r5/r6
    "raster/CPU-bound" reading is refined by attribution. Under VirGL the
    attack-effect cost is dominated by Houdini translation (translator runtime +
    JIT arena ≈93% of UnityMain samples), not rasterization; the fill-rate lever
    (in-game 低解像度) measures flat (ring `e5e`). See the field log in
    optimization.md.
- **Evidence:** diagnostics.md original lines 461-518; see
  [label resolution](#measurement-label-resolution-applies-to-every-32711-ms-occurrence-here)
  for the 32.711 ms labels.
- **Conclusion:** confirmed (measurement caveats, translator dominance);
  **NOT TESTED**: correct pre-launch downscale method was never measured.
- **Next step:** TODO. Recompute pre-fix tail slices; do not quote them.

<a id="faq-fps"></a>

### FAQ FPS answer (faq.md 66-78)

- **Question:** What FPS should be expected on this stack?
- **Setup:** FAQ answer covering loading screens, static disclaimer and the one
  gameplay route with FPS data.
- **Result:** On FPS: **60 fps is not a target on this stack**, and loading/static
  screens do not measure gameplay. The measured `gfxinfo` example
  (recorded in [diagnostics.md](../diagnostics.md#gfxinfo-and-frame-time-readings))
  is from loading screens: 5 frames, median 1000 ms frame time. The
  opening disclaimer screen is static (identical frames over
  12 s–45 s), so frame counts there measure how often a static screen
  is submitted, not how gameplay renders. Gameplay FPS is recorded
  only for Bliss 15 arm64/WHPX, which reached battle gameplay: dwell
  median **30.57 FPS** (32.711 ms), attack animation period-avg
  **8.83 FPS** r5 (113.2 ms) vs **7.34 FPS** same-session baseline r6
  (136.2 ms), tail-medians 13.10 / 11.46. TCG has no gameplay FPS
  number yet; details in
  [README Phase 4 results](../../README.md#phase-4-results-so-far).
- **Evidence:** faq.md original lines 66-78; label resolution above (both primary
  sources).
- **Conclusion:** confirmed; 60 fps not a target; TCG gameplay FPS **NOT TESTED**.
- **Next step:** TODO. Work paused 2026-12-13.

<a id="file-index"></a>

### File index (experiments.md §6)

Evidence lives in tracked docs and the gitignored scratch ledger under
`target/swarm-research/`; the full index is `PROJECT-PAUSE-REPORT.md` §10, with
gauge/score in `fps-scorecard.md`. Key files: `FINAL-ASSESSMENT.md` (matched
verdict), `unlock-target-definition.md` (authoritative unlock definition),
`ld-tail/20261213-1440-stalltrace/thread-stall-result.md` (E7 evidence).
