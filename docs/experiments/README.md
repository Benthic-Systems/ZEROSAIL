# Experiments index

**Part 1 FGO investigation:** paused 2026-12-13. This directory holds per-area experiment records
moved out of the older narrative docs. The canonical [score is **45/100**](score-and-gauge.md), the
[gauge is **10% (6–25)**](score-and-gauge.md), and the canonical animation p90 is **60.2 ms** against
the **33.3 ms** scored target. No experiment below moved those numbers.
A 2026-12-14 same-stack matched run (target/ artifacts) was INCONCLUSIVE / HOLD;
these numbers remain unchanged by that run. The gauge was amended to 10% on 2026-12-16. Dated experiment records retain the values reported at the time.

This is an index only. Results, numbers and evidence live in the linked files.

## Legend

- **TODO** - a field or run was planned but has no recorded result.
- **NOT TESTED** - a named variant was never run; do not read an implied result
  into it (work paused 2026-12-13).
- Entries are listed oldest first where the source date allows. Where the
  source has no date, the order is the source document order, not a verified
  chronology; those entries say so.

## Chronological index

- [Android-x86 9: Houdini 9 placeholder fix, post-disclaimer stall, Houdini 12 transplant](android-x86-9.md) - 2026-12-11; `+AVX` NOT TESTED, `fix2`/`fix2diag` NOT TESTED.
- [Bliss 15 ARM32: VA exhaustion and R4a/R4c/R5/R6](bliss15-arm32.md) - 2026-12-11; job-worker canary / R7 NOT TESTED, heapsize discriminator NOT TESTED.
- [Bliss 15 arm64: CPU string, Rank B/EX r4, FPS, VirGL, P4/P8](bliss15-arm64.md) - 2026-12-11 to 2026-12-12; paused 2026-12-13.
- [Bliss 16 x86_64: WHPX F16C/SIGILL, TCG, boot Phase 1/2](bliss16-x64.md) - 2026-12-11; Phase 2 never triggered.
- [VinciOS: guest-image/build-pipeline gates](vincios.md) - 2026-12-12 to 2026-12-13; M1/M3 NOT TESTED. This is guest-image and build-pipeline evidence, **not** an FGO performance run.
- [Houdini translator identity and A14 transplant](translators/houdini.md) - X6/X8, H14 blobs; P7 CLOSED 2026-12-13.
- [LDPlayer comparator](comparators/ldplayer.md) - E9/E10, matched-protocol attempt; INCONCLUSIVE.
- [FPS investigation: E1-E10 experiment catalogue and scoring rule](fps-investigation.md) - entries dated 2026-12-11 to 2026-12-13; work paused 2026-12-13. Cross-area catalogue of E1-E10 with the scored anim-only-window rule for moving the gauge; score 45/100 and the then-current gauge 12% (6-25) unchanged.
- [Serein (external ARM64 translator) and FGO performance](serein.md) - no start date stated in the source (paused 2026-12-13), so listed in source document order, not a verified chronology. External Serein/Berberis translator study kept in a separate GPL-3.0 tree, **not** integrated into Zero Sail; the "+0.04 ms" template comparator is resolved here.
- [LDPlayer fps-flip: seeded ABBA](comparators/ldplayer-fps-flip.md) - 2026-12-15; CONFIRM (scoped rate-target dependence: ~144/s at 144 vs ~30/s divisor at 60, same seeded save/scene/macro, only fps flipped); no gauge/FPS/stable-30 claim.
- [ZEROSAIL rate isolation: counted Legs A/B at 144 Hz](zerosail-rate-isolation-counted.md) - 2026-12-15; verified 144 Hz guest mode alone did not lift battle production on the ZEROSAIL stack (Leg B no meaningful response, at most 35/s in every counted window; A control 29-30/s); gauge unchanged, no stable-30 claim.

## Notes

- PR [#24](https://github.com/redivonaut/zero-sail/pull/24) is merged. The "+0.04 ms" comparator its review flagged is resolved in [serein.md](serein.md): +0.04 ms versus baseline2, 0.00 ms versus baseline1, +0.02 ms versus the two-baseline mean, against 0.04 ms baseline repeat variation.
