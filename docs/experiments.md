# Performance experiments: FGO under QEMU/WHPX

**Status:** paused 2026-12-13. This page is now an index stub. All experiment
records, numbers and evidence were moved into the per-area files under
[docs/experiments/](experiments/README.md), which also holds the canonical
score/gauge, chronological index and legend.

- [Bliss 15 arm64](experiments/bliss15-arm64.md): methodology, E1-E10,
  limitations, P7 correction, file index, P4/P8, FPS measurements.
- [Houdini translators](experiments/translators/houdini.md): E2/E3/E6, X6/X8,
  P7 row and correction.
- [LDPlayer comparator](experiments/comparators/ldplayer.md): E9/E10 and the
  matched-protocol setup.

Rank terms follow the [README rank scale](../README.md#rank-scale).
The original headings below are retained so inbound links keep their anchors.

## Abstract

Moved to [Bliss 15 arm64: methodology and abstract](experiments/bliss15-arm64.md#setup-and-methodology-from-experimentsmd-1).

## 1. Setup and methodology

Moved to [Bliss 15 arm64: setup and methodology](experiments/bliss15-arm64.md#setup-and-methodology-from-experimentsmd-1)
and [LDPlayer: setup and instruments](experiments/comparators/ldplayer.md).

### 1.1 Systems compared

Moved to [methodology](experiments/bliss15-arm64.md#setup-and-methodology-from-experimentsmd-1) and
[LDPlayer setup](experiments/comparators/ldplayer.md).

### 1.2 Instruments

Moved to [methodology](experiments/bliss15-arm64.md#setup-and-methodology-from-experimentsmd-1) and
[LDPlayer instruments](experiments/comparators/ldplayer.md).

### 1.3 Scoring rule

Moved to [methodology](experiments/bliss15-arm64.md#setup-and-methodology-from-experimentsmd-1) and
[LDPlayer scoring rule](experiments/comparators/ldplayer.md).

## 2. Experiment catalogue

Moved to [E1-E10 catalogue](experiments/bliss15-arm64.md#experiment-catalogue-e1-e10-from-experimentsmd-2),
with E2/E3/E6 in [Houdini](experiments/translators/houdini.md) and E9/E10 in
[LDPlayer](experiments/comparators/ldplayer.md).

### E1: Host-rendered GL replication (P4 / VirGL)

Moved to [E1](experiments/bliss15-arm64.md#experiment-catalogue-e1-e10-from-experimentsmd-2).

### E2: Translator build identity (X6)

Moved to [E2 / X6](experiments/translators/houdini.md#e2-translator-build-identity-x6).

### E3: Android-14 / Houdini-14 transplant (X8, Zenith)

Moved to [E3 / X8](experiments/translators/houdini.md).

### E4: AES feature (drop-`aes`)

Moved to [E4](experiments/bliss15-arm64.md#experiment-catalogue-e1-e10-from-experimentsmd-2).

### E5: L1 / miss-rate instrumentation (H14TRANSLATE)

Moved to [E5](experiments/bliss15-arm64.md#experiment-catalogue-e1-e10-from-experimentsmd-2).

### E6: Bench vs frame-time independence

Moved to [E6](experiments/translators/houdini.md).

### E7: Per-thread stall trace

Moved to [E7](experiments/bliss15-arm64.md#experiment-catalogue-e1-e10-from-experimentsmd-2).

### E8: Process environment diff

Moved to [E8](experiments/bliss15-arm64.md#experiment-catalogue-e1-e10-from-experimentsmd-2).

### E9: LD tail measurement (directional)

Moved to [E9](experiments/comparators/ldplayer.md#e9-ld-tail-measurement-directional).

### E10: Matched anim-only protocol

Moved to [E10](experiments/comparators/ldplayer.md#e10-matched-anim-only-protocol).

## 3. Limitations and caveats

Moved to [limitations](experiments/bliss15-arm64.md#limitations-and-caveats-experimentsmd-3) and
[LDPlayer limitations](experiments/comparators/ldplayer.md).

## 4. Correction: the P7 / Houdini 13 stale entry

Moved to [P7 correction](experiments/translators/houdini.md) and
[Bliss 15 arm64](experiments/bliss15-arm64.md).

## 5. Conclusion

Moved to [Bliss 15 arm64 conclusion](experiments/bliss15-arm64.md#limitations-and-caveats-experimentsmd-3).

## 6. File index

Moved to [Bliss 15 arm64 file index](experiments/bliss15-arm64.md#file-index-experimentsmd-6).
