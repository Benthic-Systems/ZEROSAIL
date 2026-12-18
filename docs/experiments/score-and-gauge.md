# Score and gauge

**Part 1 FGO investigation:** paused 2026-12-13.

This page is the one definition of the two progress numbers used across the
docs. Link here instead of redefining them.

## Score 45/100

The score is the project's own research scorecard for the FGO-under-QEMU work.
It is a 0-100 rating of how close the stack is to the stated goal. It does
not move on a single good frame or a single experiment. It moves only on a
scored, matched animation-only window (see
[scoring rule](fps-investigation.md#scoring-rule).

## Gauge 10% (6-25)

The gauge expresses confidence in reaching stable 30 FPS. The band
`6-25` is the uncertainty range attached to the 10% figure. The figure was
amended from 12% on 2026-12-16. The score remains 45/100.

## Why p90 animation frame time against 33.3 ms

The target is stable 30 FPS in battle animation. 30 FPS is one frame every
33.3 ms, so a frame time above 33.3 ms misses the target. The project uses
the 90th percentile (p90) of animation frame times, not the median, because
the tail frames are what make motion feel uneven. The canonical value is
**60.2 ms** (n=724), well above 33.3 ms, so the target is unmet.

## Who set the target

The 30 FPS target, the 33.3 ms budget, and the score/gauge are the project's
own research goals and scorecard. They are not a publisher requirement and
not a benchmark from another emulator.
