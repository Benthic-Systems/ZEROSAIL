# ZEROSAIL rate isolation: counted Legs A/B (2026-12-15)

## Verdict

**Leg B: no meaningful response (at most 35 unique frames per second) in
every counted B window.**

On the ZEROSAIL stack, a verified 144 Hz-class guest display mode did not
lift FGO battle frame production. Both counted B boots, and both qualified
windows in each boot, stayed at 27.5 to 28.5 steady-core frames per second.

The A control confirms the method. Both counted A boots stayed at 29 to
30 steady-core frames per second, the expected roughly 30 per second
region. No A window reached 45 per second, so the control premise held.

The predeclared success band required at least 120 per second in every B
boot and window. Strong partial, partial, and indeterminate bands were
also not met in any B window. The result is not mixed: every B window
falls in the lowest band, and no pooled value is needed.

**Verified 144 Hz mode alone is insufficient on this stack.** That is the
full scoped claim. This result does not prove that Houdini, or any other
translator, is responsible for the plateau, and no such claim is made.

Production and presentation are reported separately, never pooled:

- Production is the deduplicated `frameReady` count per second.
- Presentation counts track production almost one to one in every window
  (ready-to-actual ratios 1.0003 to 1.0017). There is no presentation
  collapse signal in the recorded triples. Presentation simply tracks the
  same roughly 28 per second production. Neither stream is proof of
  physical scanout.

Frozen gauge, unchanged by this experiment: confidence **12% (6-25)**,
score **45/100**, canonical animation p90 **[P1 protocol] 60.2 ms**,
target **<= 33.3 ms** (see the [score and gauge
definition](score-and-gauge.md)). No gauge move and no stable-30 claim
is made here. Rates in this document are unique produced frames per
second, not a display claim.

An independent verification recomputed every reported number exactly,
checked 407 of 407 manifest files by hash, and found no band crossings
under sensitivity variants.

## Question and design

Question: does a verified 144 Hz guest mode alone lift FGO battle frame
production on Bliss/QEMU, at 8192 MB and 4 SMP with windowed VirGL?

The counted design was ABBA: A1, B1, B2, A2. Each A slot used its one
allowed replacement after an invalid first attempt (see Deviations), so
the counted boots are A1REP1, B1, B2, and A2REP1. Two counted boots per
condition meet the predeclared replication rule.

- Leg A: baseline guest mode, 60.00384 Hz.
- Leg B: 144.06984 Hz guest mode, reached by one kernel command line
  token change (`video=1024x768@144` in place of `video=1024x768`).
- The virtual machine was fully off for every flip. The video token was
  the only launch difference between legs.
- Both legs used the same frozen pilot macro, the same seeded save
  lineage, the same scene, and the same locked floors (see Setup).
- Windows are Attack tap to next Attack tap, per the frozen macro. Each
  boot contributes two qualified windows.

## Setup and locks

| Item | Value |
|---|---|
| Stack | Bliss/QEMU, windowed VirGL (`sdl,gl=on`), 8192 MB, 4 SMP, one virtual machine at a time |
| Display | 1024x768 guest, density 160; A mode 60.00384 Hz, B mode 144.06984 Hz |
| Flipped setting | Single `video=` token on the kernel command line; virtual machine fully off to flip |
| Game | Pinned JP FGO 2.141.1 / versionCode 506, arm64-v8a, unmodified; no update accepted |
| Scene | Fuyuki X-B free quest, Battle 1/3 at entry, screenshot-verified per boot |
| Rendering and speed | High Quality speedup drawing carried from the pilot save; battle speed 1x, evidenced per boot and never tapped |
| Skill confirmation | OFF, verified per boot in the Battle Menu by touchscreen tap before the macro ran |
| Macro | Frozen pilot macro (hash in Evidence integrity), ready-condition dispatch on screenshot-confirmed screens |
| Instrument | SurfaceFlinger `--latency` on the per-boot verbatim BLAST layer, no latency clear at any point |

Locked floors and rules, adopted from the pilot lock amendment with no
relaxation:

- Minimum snapshot overlap 88.
- Poll cadence target median 250 ms, accepted band 190 to 310 ms per
  boot, with zero gap pairs as the primary completeness rule.
- Ten seconds of warm-up from the battle-render screenshot anchor. No
  counted tap inside or straddling the warm-up window.
- At least two Attack-to-Attack windows per boot and at least 300 unique
  ready frames per window.
- Decision-grade window: at least three full one-second bins and at
  least two qualifying bins, where qualifying bins hold at least 90% of
  the maximum full bin. Steady-core is the median count of qualifying
  bins.
- Percentiles use the sorted-interval index `int(q*n)`.
- BOX 1 bands, applied per boot and per window, never pooled only:
  at least 120 per second is SUCCESS; 90 to 119 is strong partial; 45 to
  89 is partial; 36 to 44 is indeterminate; at most 35 per second is no
  meaningful response.
- Applied-state gate pair per boot: listed and active display mode plus
  SurfaceFlinger period, agreeing with the sampler layer period. Any
  mismatch makes the boot invalid for its leg.

A pilot preceded this counted run. The pilot set skill confirmation OFF
in the Battle Menu, froze the macro, and derived the locked constants
above. A pilot headless boot failed Unity graphics initialization and
was excluded; all pilot battle captures and all counted boots here are
windowed. Pilot numbers are not counted results and are not used above.

## Applied-state gates

Every counted boot passed all gates before its first counted window:
pinned game version, listed and active mode, convergent period
readings, and a clean single-variable command line diff.

| Boot | Listed mode | Active mode | SurfaceFlinger period | Sampler layer period | Kernel `video=` | Gate |
|---|---|---|---|---|---|---|
| A1REP1 | sole 1024x768, 60.00384 Hz | mode 1, 60.00384 Hz | 16665600 ns | 16665600 ns | `1024x768` | PASS (A) |
| B1 | sole 1024x768, 144.06984 Hz | mode 1, 144.06984 Hz | 6941078 ns | 6941078 ns | `1024x768@144` | PASS (B) |
| B2 | sole 1024x768, 144.06984 Hz | mode 1, 144.06984 Hz | 6941078 ns | 6941078 ns | `1024x768@144` | PASS (B) |
| A2REP1 | sole 1024x768, 60.00384 Hz | mode 1, 60.00384 Hz | 16665600 ns | 16665600 ns | `1024x768` | PASS (A) |

Single-variable proof from captured process command lines: A1REP1 to B1
changed exactly one entry (`video`), with 31 unchanged. B1 and B2 were
identical. B2 to A2REP1 changed exactly that one entry back. The counted
A and B command lines are byte-identical to the pilot baseline and pilot
144 templates.

Completeness per counted capture, one continuous sampler per boot:
poll median 250.2 to 250.3 ms (band 190 to 310 ms), minimum overlap
118 to 119 (floor 88), zero gap pairs, and zero malformed lines in every
capture. Every snapshot reported the same period as its gate reading.

## Results

Per-window production from the verified recompute. All eight windows are
decision-grade, and every window clears the 300 ready-frame floor.

| Boot | Window | Unique ready (nominal s) | Steady-core (/s) | p50 (ms) | p90 (ms) | Decision-grade |
|---|---|---|---:|---:|---:|---|
| A1REP1 (A) | W1 | 2936 (112.05) | 30 | 34.35 | 46.07 | yes |
| A1REP1 (A) | W2 | 870 (45.16) | 29 | 35.51 | 80.43 | yes |
| B1 (B) | W1 | 636 (33.04) | 28.0 | 36.37 | 68.22 | yes |
| B1 (B) | W2 | 687 (39.21) | 28.5 | 37.00 | 95.11 | yes |
| B2 (B) | W1 | 603 (33.13) | 27.5 | 37.08 | 83.54 | yes |
| B2 (B) | W2 | 944 (50.35) | 28 | 36.74 | 83.73 | yes |
| A2REP1 (A) | W1 | 865 (46.17) | 29.0 | 36.19 | 83.63 | yes |
| A2REP1 (A) | W2 | 923 (43.33) | 30 | 35.22 | 62.99 | yes |

| Boot | BOX 1 band per window | Boot label |
|---|---|---|
| A1REP1 (A control) | 30 and 29, control region | A control valid, premise holds |
| B1 | 28.0 and 28.5, no meaningful response | B: no meaningful response |
| B2 | 27.5 and 28, no meaningful response | B: no meaningful response |
| A2REP1 (A control) | 29.0 and 30, control region | A control valid, premise holds |

Leg-level reading: the B band holds in every counted B boot and in both
windows of each boot, against a valid two-boot A control at 29 to 30 per
second. Leg B is therefore **no meaningful response (at most 35 per
second)**. Success, strong partial, partial, and indeterminate were not
met in any B window, and no mixed-result reading was needed.

## Limitations

- **Scoped stack and scene.** This is one seeded save lineage, one scene,
  one windowed VirGL configuration, and one frozen macro on this host.
  The claim covers verified guest mode alone on this stack. It does not
  extend to other display sizes, backends, or guest images.
- **No translator attribution.** Mode alone failing to lift production
  does not identify a translator, scheduler, fence, or queue cause. No
  causal party is proven by this run.
- **Production is not scanout.** Deduped `frameReady` production and the
  `actual` presentation column are latency-ring readings. There is no
  pixel pair, thread trace, or host scanout evidence in this run.
- **High Quality setting carried.** Speedup-drawing High Quality was set
  and verified during the pilot and persisted in the shared save. It was
  not re-traversed in Game Options per counted boot. Battle speed 1x is
  evidenced per boot. No setting was changed in any counted boot.
- **Content varies by card hand.** Drawn cards differ per boot, so
  quest-end state differs (see Deviations). Counted windows end at the
  third Attack tap and are unaffected by later divergence.

## Deviations and invalid boots

- **A1 invalid, replaced once by A1REP1.** The first A launch crashed
  with a `UnityMain` SIGSEGV before any navigation tap, after an
  operator-disturbed launch. No sampler and no macro tap ran. The boot
  was shut down cleanly, preserved, and excluded. A1REP1 then ran the
  undisturbed pilot launch form and completed as a counted boot.
- **A2 invalid, replaced once by A2REP1.** The first A2 launch hung on a
  CONNECTING screen for over six minutes, then hit a malloc-corruption
  crash loop on a relaunch. No sampler and no macro tap ran. The save
  was preserved (the startup-error dialog was answered to keep the
  cache), the boot was preserved and excluded, and A2REP1 completed as
  a counted boot from a fresh cold boot.
- **B2 resumed-quest recovery.** B1 ended mid-quest, so B2 title touches
  resumed that battle instead of reaching the Terminal. The quest was
  retreated through the in-game menu, a fresh entry was screenshot
  verified, and B2 counted windows are from the fresh entry. No save
  edit was made.
- **Support row shifts.** Support ordering shifted between boots as
  logins refreshed. Support selection was screenshot-guided per boot
  and the party screen was verified before quest start. Macro taps were
  unchanged.
- **Quest-end divergence by card hand.** Two boots reached the result
  screen after Turn 3 cards. Two remained in Turn 4 because card-hand
  damage varies per boot, as in the pilot. No Turn 4 tap was issued in
  any boot, because that is outside the frozen macro.
- **Headless excluded.** A pilot headless boot failed Unity graphics
  initialization. Counted boots were all windowed, matching the pilot
  battle form.
- No floor or band was relaxed. The client was not updated, no latency
  clear was issued, and no memory, CPU count, display backend, or device
  setting changed mid-block.

Closeout: the final counted boot ran the baseline configuration and its
gates passed at 60.00384 Hz. The virtual machine was off at closeout,
the guest disk and save were preserved, and no wipe was made.

## Next step

One follow-up, requiring separate approval: non-invasive battle trace
localization under the same freeze (protocol section 6.2) — main and
render thread run state, scheduler events, SurfaceFlinger and
buffer-queue events, fence waits and queue depth, and GPU activity. That
step localizes whether the roughly 30 per second plateau is deliberate
cadence, CPU scheduling, or present-path waiting, without bundling a
settings change.

Two candidate legs remain inventory-gated and unverified for this build.
The present-fence leg (`debug.sf.vsync_reactor_ignore_present_fences`)
and the backpressure legs (`debug.sf.disable_backpressure` and
`debug.sf.enable_gl_backpressure`) had all three properties unset at
baseline, with no evidence this build reads them. They must not be run
on a property reading alone. No 120 Hz arm is proposed from this run.

Scope reminder on the comparator: the LDPlayer fps-flip CONFIRM result
is scoped to the LDPlayer stack, its seeded save, and its scene. This
run addresses the ZEROSAIL stack only, and neither result transfers a
setting or a cause to the other stack.

## Evidence integrity

Raw evidence (captures, screenshots, logs, and the manifest) stays in
the local evidence tree and is **not** part of this repository. Published
here are hashes only, so the numbers above can be checked against the
preserved captures without exposing save contents, screenshots, or
machine-specific paths. No local absolute paths, account identifiers, or
save-tree listings appear in this document.

- Counted evidence tree: 407 files. Independent verification re-hashed
  407 of 407 files with 0 missing and 0 mismatches, recomputed all
  per-window metrics exactly with an independent parser, and found no
  band crossings under sensitivity variants.
- Slot capture TSV SHA-256 values and the frozen macro hash are in the
  appendix. The frozen macro hash in short form is
  `E8CFC596...0071F`; the pilot report hash in short form is
  `27DEC8A3...6254E8`.

## Appendix: hashes

| Artifact | SHA-256 |
|---|---|
| Frozen pilot macro (`E8CFC596...0071F`) | `E8CFC596FDF464BCE06F4E998A35C6F840095344E54C789A735C2F6A40F0071F` |
| Counted evidence manifest (407 files) | `0CAEEE3DBCEB3C5F4D708967266B93C996C5DC982659D9BF6737D2FFCFEC60C3` |
| A1REP1 capture TSV | `74B693CF33A9E4F4B1365A6CC280AD896B6BECBE678F27EBEEA61950D9447349` |
| B1 capture TSV | `BBA0CAF55E50E0BF59124438189E7C477E242F7B64538DAD42C39F7156A22FD6` |
| B2 capture TSV | `99DEA5C3A2276E81A8CD1CE9A98F8E98EA5AE869E35382C369D1E2F997D47A8A` |
| A2REP1 capture TSV | `7FC61B4C0B82FCF02E68C8B359B6F5D856664878E7BE01CCA621248DFFEFE017` |
| Pilot report (`27DEC8A3...6254E8`) | `27DEC8A31BFDE7DCD9C96C1AF40654F22F91AD24329F1598028328C8996254E8` |

Frozen gauge restated: confidence 12% (6-25), score 45/100, canonical
animation p90 [P1 protocol] 60.2 ms, target <= 33.3 ms — unchanged. No
gauge move and no stable-30 claim is made by this report.
