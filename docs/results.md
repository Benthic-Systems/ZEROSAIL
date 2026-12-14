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

1. **Houdini 9 (Android-x86 9 only).** Record moved to [Android-x86 9 experiments](experiments/android-x86-9.md#houdini-9-placeholder-fix).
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

<a id="android-x86-9--post-disclaimer-stall"></a>

## Android-x86 9: post-disclaimer stall

Record moved to [Android-x86 9: post-disclaimer stall and Houdini 12 transplant](experiments/android-x86-9.md#post-disclaimer-stall).
The `+AVX` variant was never run (NOT TESTED); SSE-only CPUID gating was ruled
out on enriched SSE evidence alone. Work paused 2026-12-13.

<a id="bliss-15--download-completes-title-load-crashes-arm32"></a>

## Bliss 15: download completes, title load crashes (ARM32)

Detailed records moved to [Bliss 15 ARM32 experiments](experiments/bliss15-arm32.md)
(VA exhaustion, R4a/R4c/R5/R6, job-worker canary / R7 NOT TESTED) and
[Bliss 15 arm64 experiments](experiments/bliss15-arm64.md) (CPU string,
Rank B/EX r4, title/battle FPS, r5/r6, VirGL r1/r2). The 32.711 ms / 30.57 FPS
label resolution is recorded in the arm64 file.

<a id="bliss-16--x86_64-guest-arm64-bundle-needs-tcg-on-this-host"></a>

## Bliss 16: x86_64 guest; arm64 bundle needs TCG on this host

Record moved to [Bliss 16 x86_64 experiments](experiments/bliss16-x64.md)
(WHPX F16C/SIGILL, TCG classification run, snapshots, boot Phase 1/2, P1/P5/P6/P9).

## Attempted and discarded

- **`HWC=drmfb GRALLOC=gbm` on Bliss 15** (candidate low-VA graphics
  profile): record moved to [Bliss 15 ARM32 experiments](experiments/bliss15-arm32.md#drmfb-gbm-discarded).
