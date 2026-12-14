# Houdini translator experiments (X6 / X8 / P7)

## Current understanding

- X6 (build identity): the user-supplied Houdini 14 blobs are byte-identical to
  LDPlayer's recorded 9,318,400 / 7,634,944 B, so the "LD has a faster build"
  hypothesis is DEAD.
- X8 (A14/Houdini-14 transplant): H14 549.6 ns/round, n=10 CLEAN, flat in the
  unofficial Zenith-17.2 A14 guest (kernel 6.7.10, witness 14/34). A14 is
  acquitted with claim limits; translator replacement is CLOSED.
- E6: bench medians swing (h12 109 / h14 518; older 113 / 550) while battle
  animation times do not, so bench results are not frame-time evidence.
- P7 (Houdini 13 into Bliss16) was never executed; it was corrected as
  SUPERSEDED/CLOSED on 2026-12-13. No Houdini 13 action was ever pending.

Dates: 2026-12-11 for X6/X8/E6, correction 2026-12-13. Source order where no
date is given.

<a id="x6-build-identity"></a>

### E2: Translator build identity (X6)

- **Question:** Is LD's Houdini build different and faster?
- **Setup:** user supplied Houdini 14 (LD's own); hashes/sizes vs LD's recorded
  9,318,400 / 7,634,944 B.
- **Result:** **byte-identical. Verdict:** build-identity **DEAD**.
- **Evidence:** [experiments.md E2](../experiments.md#e2-translator-build-identity-x6),
  original lines 74-79; P7 row below.
- **Conclusion:** ruled out (build identity).
- **Next step:** TODO. No action.

<a id="x8-a14-houdini-14"></a>

### E3: Android-14 / Houdini-14 transplant (X8, Zenith)

- **Question:** Does A14 userland/Houdini close the gap?
- **Setup:** unofficial Zenith-17.2 A14 guest, kernel 6.7.10, Houdini 14 via
  direct-path launcher; H14 bench n=10.
- **Result:** **H14 549.6 ns/round, n=10 CLEAN**, flat; witness 14/34.
- **Evidence:** experiments.md original lines 81-87;
  [optimization.md net reading](../optimization.md).
- **Conclusion:** A14 **acquitted with claim limits**; translator replacement
  CLOSED.
- **Next step:** TODO. No action.

### E6: Bench vs frame-time independence

- **Question:** Do native microbench improvements predict battle frame time?
- **Setup:** `BENCH_ROUNDS=10000000`, h12/h14 medians (ns/round) compared with
  battle-anim times.
- **Result:** bench medians swing (h12 109 / h14 518; older 113 / 550) while
  battle-anim times do not.
- **Evidence:** experiments.md original lines 106-112.
- **Conclusion:** bench is **not frame-time evidence**; bench-only arms excluded
  from gauge reasoning.
- **Next step:** TODO. No action.

<a id="p7-correction"></a>

### P7: Houdini 13 transplant into Bliss16 (SUPERSEDED/CLOSED)

- **Question:** Was Houdini 13 the remaining ~2×-scale path?
- **Setup:** desk-study proposal using Intel Houdini 13.0.0a (WSA13,
  `wsa-13` branch) to replace `libndk_translation` and avoid the F16C gate;
  needs props + binfmt_misc registration and a repacked/overlay system image
  (Bliss `system.sfs` is read-only).
- **Result:** | P7 | ~~Houdini 13 transplant into Bliss16~~ **SUPERSEDED/CLOSED 2026-12-13 (no action pending).** Replacement was exercised with the user-supplied Houdini 14 blobs (LD's own version), not H13: (1) X6 build identity: byte-identical to LD's recorded 9,318,400 / 7,634,944 B, so the build hypothesis is DEAD; (2) X8: H14 549.6 ns/round n=10 CLEAN, flat in the unofficial Zenith-17.2 A14 guest, so the A14/Houdini-14 era is not the gap (acquitted). Original H13/WSA13-into-Bliss16 proposal below predates the blobs and was never executed. It is history only. | Intel Houdini 13.0.0a (WSA13, `wsa-13` branch) replaces `libndk_translation` and has no documented F16C requirement, avoiding the F16C gate entirely; needs props + binfmt_misc registration and a repacked/overlay system image (Bliss `system.sfs` is read-only). | Licensing-gated. Do not bundle or commit the blobs. Treat them like the user-local `houdini9_y.sfs` precedent at most; there is no official endpoint for Houdini 13. Maintainer decision required before this leaves the documented-option state; staged smoke test (Houdini loads, test binary runs) before any FGO attempt. |

  **Correction (experiments.md §4):** `optimization.md`'s P7 ("Houdini 13
  transplant into Bliss16") predated the user's Houdini 14, was never executed,
  yet was cited as "the only remaining 2×-scale path", stale and misleading. H14
  was the right version and was tested (E2, E3); translator replacement is
  **CLOSED**. Corrected as of 2026-12-13 in `optimization.md`,
  `ld-tail/replication-candidate-plan.md` and `fps-scorecard.md`. **No Houdini 13
  action was ever pending; no translator files missing.**
- **Evidence:** optimization.md original line 342; experiments.md original
  lines 168-175.
- **Conclusion:** ruled out / CLOSED; history only.
- **Next step:** TODO. No action.

### Net reading (optimization.md lines 451-457)

- **Question:** Does any translator path remain?
- **Setup:** synthesis of the closed translator candidates.
- **Result:** Translator replacement (P7 = Houdini 13 into
  Bliss16) was **closed 2026-12-13**: the user supplied Houdini 14 (LD's own),
  byte-identical to LD's blobs (build hypothesis dead) and flat in the
  Zenith/A14 transplant (H14 549.6 n=10 CLEAN, acquitted). The P7 desk study +
  `libhoudini.so` hot-region analysis + G1/G2 closure ranking commissioned
  2026-12-12 (research handoff Task 3) now describe a retired path. No ~2× lever
  remains.
- **Evidence:** optimization.md original lines 451-457.
- **Conclusion:** confirmed (no translator lever remains).
- **Next step:** TODO. Work paused 2026-12-13.
