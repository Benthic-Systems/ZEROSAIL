# Experiments index

**Status:** paused 2026-12-13. This directory holds per-area experiment records
moved out of the older narrative docs. The canonical [score is **45/100**](score-and-gauge.md), the
[gauge is **12% (6–25)**](score-and-gauge.md), and the canonical animation p90 is **60.2 ms** against
the **33.3 ms** scored target. No experiment below moved those numbers.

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

## TODO

- PR [#24](https://github.com/redivonaut/zero-sail/pull/24) asks that the
  `docs/experiments/translators/serein.md`. The PR is still open, so no Serein
  file is created here to avoid duplicating unmerged content. PR #24 review
  comment: the "Template minus baseline p90: +0.04 ms" delta has an unstated
  comparator (0.00 vs baseline1, +0.04 vs baseline2, +0.02 vs mean; baseline
  repeat variation 0.04 ms). **Comparator for +0.04 ms pending clarification
  (PR #24 review comment).** Do not compute or choose a comparator.
