# Bliss 15 arm64 experiments

Work paused 2026-12-13.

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
- Methodology, the E1-E10 catalogue, limitations, dead ends and FPS method
  notes are in [fps-investigation.md](fps-investigation.md).

### FPS labels used in this file

The title clean-segment value and the battle dwell value are the same
measurement: 32.711 ms = 30.57 FPS (1000 / 30.57 ≈ 32.711). The quoted
dwell "median" is the median of the 40 slowest frames, not the full
distribution. Use that name everywhere.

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
  under [FPS method notes](fps-investigation.md#fps-method-notes-and-attribution). Both sources are cited for the
  [FPS labels](#fps-labels-used-in-this-file).
- **Conclusion:** confirmed (CPU string load-bearing; Rank B and r4 EX
  reached). Measurement labels resolved as stated above.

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
  471-478; CHANGELOG.md : `parse-anim`: SurfaceFlinger `--latency`
  ring → attack-animation frame intervals + FPS; the metric behind the
  combat-animation finding (attack-animation period-avg 8.83 FPS on r5 vs 7.34
  FPS same-session baseline r6; tail-medians 13.10 / 11.46).
- **Conclusion:** confirmed (never at cap during combat; translation-bound per
  2026-12-12 attribution).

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
  [P4 deep-dive](#p4-virgl-deep-dive).
- **Conclusion:** ruled out (r1 never launched); confirmed (r2 shape runs combat
  end-to-end).

### P8: `-accel whpx,ssd=off`

- **Question:** Does disabling WHPX's separate security domain improve combat
  frame time?
- **Setup:** `-accel whpx,ssd=off` on the Bliss 15 WHPX route, single variable
  vs the r5/r6 baselines; in-combat input verified (host taps → guest
  `BTN_MOUSE`).
- **Result:** `-accel whpx,ssd=off` on the Bliss 15 WHPX route gave battle-dwell
  parity at 30.57 FPS. The discriminating metric, attack-animation FPS, was not
  captured for this variable. In-combat input was verified (host taps → guest
  `BTN_MOUSE`). Continuous 2.5 s adb polling degraded guest frame pacing to
  ~18 FPS (measurement artifact); 8 s polling verified cadence-clean (30.6 FPS).
  Disabling WHPX's separate security domain is a research-VM-only tradeoff,
  never a shipped default.
- **Conclusion:** ruled out (no dwell headroom); animation **NOT TESTED** for this
  variable.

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
  was never live-tested (). An arm64 VirGL driver is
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
  below); arm32 was never tested ().

  The arm64 r1 run (2026-12-11 evening; `GRALLOC=minigbm`, `HWC=drm_minigbm`,
  `video=1280x720`) was **NEVER-LAUNCHED**: Unity hardware-warning → "Unable to
  initialize the Unity Engine Graphics API"; 52× `SET_SCANOUT` (ctrl `0x103` /
  error `0x1203`; same root-cause family as the ARM32 hang, error-exit
  manifestation); supervisor VNC+QMP screendumps all failed (0 frames; driver
  adb screencaps worked); QEMU exited `0xc0000005` (access violation) at the end
  of r1. That falsifies the simple "drop `_arcvm`" fix for arm64.

  Next candidate V2 `HWC=drmfb` was prepped temp-only but never run (work paused
  2026-12-13).
| P4 | VirGL `virtio-vga-gl` + `HWC=drm_minigbm`/`GRALLOC=minigbm_arcvm` | Guest
  Mesa virgl forwards GLES to the host `libvirglrenderer`/ANGLE GPU (the research
  report notes the host DLLs are present in the installed QEMU), removing
  SwiftShader from the guest CPU path; needs modeset, so drop `nomodeset
  HWACCEL=0`, plus `video=<res>` in the append. | **Verified shape in combat
  2026-12-12.** FGO-under-VirGL was measured on arm64 (field log below); arm32
  was never tested (). Status and evidence are in
  [P4: VirGL deep-dive](#p4-virgl-deep-dive). |
- **Conclusion:** confirmed (VirGL shape works in combat on arm64); ruled out
  (r1, `-force-gfx-direct`, low-res as tail cures); **NOT TESTED**: arm32,
  `GRALLOC=minigbm` live fix, V2 `HWC=drmfb`, module-load check (UNKNOWN).

### VirGL combat field log (2026-12-12)

- **Question:** Which combat-side variables move frame time under the verified
  VirGL shape?
- **Setup:** Bliss 15 arm64 (WHPX, 8 GiB, `-smp 4`, windowed `sdl,gl=on` +
  `-device virtio-vga-gl`, append `video=1024x768 HWC=drm_minigbm
  GRALLOC=minigbm_arcvm`, no `nomodeset HWACCEL=0`; encoded in the launcher as
  `--virgl` (2026-12-12); see [usage.md](../usage.md) for the command forms).
  Rings: `zero-sail-guest-tools census-cap` (previously `scripts/census-cap.sh`;
  pre/post screencaps + head-ordered `top -H` census + SF `--latency` BLAST ring,
  ~5–6 s cadence), parsed with `zero-sail parse-anim`. Caveats: ~42% of raw >50 ms
  ring "spikes" are recaptures of the same frame (dedupe before quoting totals),
  and the quoted dwell median is a tail statistic. Both caveats are documented
  in [diagnostics.md](../diagnostics.md). Per-file medians shift ±1 ms between
  parse-filter generations; every A/B below is same-generation.
- **Result:** combat rings (table below).

|---|---|---|
| `e5` | baseline, MT rendering | 15 files; per-file medians 32.1–54.6 ms (med-of-med ≈35 ms ≈ 28 FPS); attack-phase files worst (54.6 ms), spikes to 925 ms; 15 raw >400 ms spikes. Guest at 8 GiB: `MemAvailable` ≈5.3 GiB, `pswpin`/`pswpout` 0. No guest-side paging signal |
| `e4` | `--memory 6144` A/B | **INVALID**: wrong append launched SwiftShader (no `/dev/dri`); confounded with the RAM change. Its combat band ≈ the VirGL band, which is itself evidence the bottleneck is guest-side |
| `e5d` | `-force-gfx-direct` | **REJECTED**: med-of-med 34.9 vs 35.7 ms: no gain; attack worst file 59.1 vs 54.6 ms: worse; first launch died at 10 s (ART GC SIGSEGV, HeapTaskDaemon, `tombstone_18`). Flag verified applied (census: no `UnityGfxDeviceW`; UnityMain 96.5% R). The fence/MT-handoff theory is dead. UnityMain is compute-bound in R state |
| `e5e` | in-game 低解像度 | **NO GAIN**: med-of-med 34.6 vs 35.7 ms: noise; attack files 43.3–56.2 ms, spikes to 931 ms, 29 raw >400 ms spikes in 12 files (vs 15 in 15). Toggle visually verified (soft 3D, crisp UI). Fill rate is not the wall |

- **Conclusion:** every cheap lever measured flat or negative; fill rate is not
  the wall; `e4` INVALID (confounded).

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
  wall;). Translator replacement (P7 = Houdini 13 into
  Bliss16) was **closed 2026-12-13**: the user supplied Houdini 14 (LD's own),
  byte-identical to LD's blobs (build hypothesis dead) and flat in the
  Zenith/A14 transplant (H14 549.6 n=10 CLEAN, acquitted). The P7 desk study +
  `libhoudini.so` hot-region analysis + G1/G2 closure ranking commissioned
  2026-12-12 (research handoff Task 3) now describe a retired path. No ~2× lever
  remains.
- **Conclusion:** confirmed (translator runtime dominance); ruled out
  (recompilation thrash, cheap graphics levers, translator replacement).

FPS expectations are in [faq.md](../faq.md#why-is-tcg-so-slow-what-fps-should-i-expect).

### File index

Evidence lives in the tracked docs in this repository. The score, gauge and
matched-protocol verdict are defined in
[score-and-gauge.md](score-and-gauge.md) and
[comparators/ldplayer.md](comparators/ldplayer.md). Other research notes are
local only, not in the repo.
