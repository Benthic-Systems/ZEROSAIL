# Phase 4 results (evidence)

This page holds the detailed evidence behind the Phase 4 summary table in
the [README](../README.md#phase-4-results-so-far). Rank terms follow the
[README rank scale](../README.md#rank-scale-what-done-means-for-research).

FGO v2.141.1, from user-supplied splits in `images/fgo/` (never
committed). Normal flow: Type-Moon logo → fiction disclaimer → CONNECTING
→ data-update dialog (1.37 GB) → title → login/tutorial.

Rank D was achieved on Bliss 16/TCG (2026-12-11, fresh install).
Guest-log evidence: `TopLoginRequest:requestCompleted` +
`NetworkManager:EndTopLogin` (guest 18:39:44), then the scene chain
`TerminalScene` → `FollowerScene` → `PartyOrganizationScene` →
`BattleScriptScene` → `BattleScene` + `StartBattle` +
`BattleSetupRequest:requestCompleted` (guest 18:57:19). The operator
tapped story SKIP + はい (host 19:10:34–19:11:24); the endpoint frame was
TIPS LOADING with no crash/tombstone. Rank EX is **not** claimed: battle's
first frame was not framed. Honest caveat: the Terminal home UI sat behind
identical white transition frames, so progression rests on the logcat
scene chain plus story/TIPS frames. A Play Integrity
`requestIntegrityToken` ran during the download (17:48:30, callback
17:48:36) with no rejection dialog observed; no token success/failure
claim. Existing-save transfer (引継ぎ) was **not** tested.

## Blockers fixed along the way

1. **Houdini 9 (Android-x86 9 only).** Its ISO ships a 0-byte
   `/system/lib/libhoudini.so` placeholder; `zero-sail prep --guest
   android-x86` fetches `houdini9_y.sfs` and the harness pushes it into
   the guest, after which Houdini 9 loads
   (`Found /system/lib/libhoudini.so version 3`).
2. **Audio.** With no guest sound device,
   `AudioManager.PROPERTY_OUTPUT_SAMPLE_RATE` is null and FGO's CRIWARE
   init crashes (`Integer.parseInt(null)` → ART abort, ~7 s after
   launch). Attaching an `intel-hda`/`hda-duplex` device (default for
   Android boots; `--audio-device` overrides) fixes it.
3. **Immersive-mode cling.** `ImmersiveModeConfirmation` steals focus
   for the whole run. Suppression, seeded before launch:
   `settings put secure immersive_mode_confirmations confirmed` (literal
   string) plus `policy_control immersive.preconfirms=…`; if needed, a
   reactive GOT IT tap targets the glyph centre ~(617,202) @1024×768.
   BACK is a designed no-op on that window.

## Android-x86 9: post-disclaimer stall

Disclaimer → black screen at ~90 s, persisting ≥12 min; taps reach the
game but it never advances. Evidence (Houdini 9): all-thread strace (103
threads), `/proc` snapshots and the SEIZE-based PC/stack sampler
(`tools/pcdump`) show UnityMain phasic (early samples in Houdini's
translation cache, later futex-parked) with Loading/CRI workers parked; a
network-filtered strace shows **zero game** network syscalls while
UnityChoreographer `recvfrom`s the vsync pipe every ~16.6 ms; `/proc/io`
`read_bytes` is unchanged between snapshots while `files/data` is empty.
Retest with enriched SSE gave an identical stall, so SSE-only CPUID
gating is ruled out (the `+AVX` variant was never run (work paused 2026-12-13).). Conclusion: a
local wait, most consistent with an async-load completion signal lost
under Houdini 9 vs Unity 6000.0.68f1: a translator incompatibility, not
a network problem. The Houdini 12 transplant along the way was
root-caused to a mangled zip-archive symbol cluster (a fix changed the
crash signature); full chronology in
[troubleshooting](troubleshooting.md).

> [!CAUTION]
> Work paused 2026-12-13. The `+AVX` variant was never run, so SSE-only CPUID gating
> was ruled out on enriched SSE evidence alone.

## Bliss 15: download completes, title load crashes (ARM32)

Here Houdini ships in-system and the stall above disappears: disclaimer →
data-update prompt → **1.37 GB download completes (Rank C+)** → a
deterministic crash while loading the title screen on the graphics thread
(Rank B− attempted: title loading reached, title never rendered).

- `malloc(16777240) failed` → `std::bad_alloc` (one signature; an
  alternate was a null deref in `libhoudini.so`), independent of guest
  RAM (6/8/10 GiB).
- An adb-root `/proc` capture at the crash window confirms **32-bit VA
  exhaustion**: VmSize 3.65 GiB of the 4 GiB space; RSS 2.0 GiB.
- **`--smp 2`** (R4a), **low-RAM cmdline** (R4c), **low-RAM initrd**
  (R5) and the **screen-quality launch args** (R6) were all ruled out or
  uninterpretable; each left the VA wall unchanged. Details in
  [optimization.md](optimization.md) and
  [troubleshooting.md](troubleshooting.md).
- **Job-worker canary:** `-job-worker-count 0` was parsed live and
  halved the post-download VA burst, but did not create headroom
  (already in the fatal envelope). No further run was attempted (work paused 2026-12-13).
- The arm64 bundle on this guest: bare `qemu64` dies instantly
  (`0xdead0000`, Houdini64 CPU-feature gate). The **exact load-bearing
  CPU string** is
  `qemu64,+ssse3,+sse4.1,+sse4.2,+popcnt,+aes,+pclmulqdq` (do not trim).
  With it: Rank B at title (2026-12-11 21:57), then **Rank EX r4**:
  login 22:27:32, `BattleScene` 22:28:18, tutorial battle entered and
  combat resolved (enemy HP 100,000 → 92,713; Saber NP 0% → 5%).
  Measured at title: median present interval 32.711 ms = **30.57 FPS**,
  census 1.454 cores / UnityMain 0.415; battle dwell 30.57 FPS (col2) /
  28.65 (col3), census 2.711 cores / UnityMain 0.729.
  **Attack animation (r5/r6):** r5 period-avg **8.83 FPS (113.2 ms)**,
  tail-median 13.10, full-window median 18.3; r6 same-session baseline
  period 7.34 FPS (136.2 ms) / median 11.46. Zero frames ≤20 ms → never
  at the cap during combat; raster/CPU-bound, not vsync-bound (2026-12-12
  attribution: the CPU cost is the Houdini translator runtime: 80% of
  UnityMain samples in `libhoudini.so`; field log in
  [optimization.md](optimization.md)).
  **VirGL arm64 r1 never launched** ("Unable to initialize the Unity
  Engine Graphics API"), with 52× SET_SCANOUT (ctrl `0x103` / error
  `0x1203`); QEMU exited `0xc0000005`, superseded 2026-12-12 by the
  `video=1024x768 HWC=drm_minigbm GRALLOC=minigbm_arcvm` shape, which
  runs FGO combat end-to-end (dwell presents in the ~30 FPS region in
  the recorded rings; E1/E5 title/map tests found production ≈
  presents, invariant at 144 Hz: production-bound there, not a
  present-side hold; attack effects translation-bound). See
  [optimization.md P4](optimization.md).

## Bliss 16: x86_64 guest; arm64 bundle needs TCG on this host

Bliss 16 is an x86_64 BlissOS guest (Android 13); the arm64-v8a bundle runs
through `libndk_translation` 0.2.3. Under WHPX it aborts in a Unity job
worker (`CHECK failed: HostPlatform::kHasF16C`); exposing
`+f16c/+sse4.2/+avx/+xsave` only moves the failure to a SIGILL at the
translator-emitted VEX F16C convert (`ConvertF16F32+15`). The post-fix Weil
binary already contains the XSAVE fixes and still SIGILLs identically:
Bliss 16/WHPX is closed until an upstream `#4196`-class fix lands.

Under **TCG** (`--accel tcg --cpu max`) the same bundle runs cleanly, but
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
[snapshots.md](snapshots.md).

## Attempted and discarded

- **`HWC=drmfb GRALLOC=gbm` on Bliss 15** (candidate low-VA graphics
  profile): the guest never reaches `boot_completed`. Graphics init
  wedges with no usable DRM device on QEMU std-VGA. Not viable.
