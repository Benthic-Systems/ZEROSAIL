# LDPlayer fps-flip experiment: seeded ABBA (2026-12-15)

> [!NOTE]
> Gauge figures in this dated record reflect the values at the time.
> The current gauge is 10% (6-25); see [score and gauge](../score-and-gauge.md).

## Verdict (scoped)

**CONFIRM — rate-target dependence, in this setup only.**

On a single LDPlayer instance, seeded once with a Bliss save snapshot and run
at 1024x768@440, flipping only the basic fps setting between boots changed
steady unique frame production cleanly and reversibly: about 144/s at the
144 setting versus a stable roughly 30/s divisor at the 60 setting, in the
same scene driven by the same frozen macro. Slot order was ABBA
(144, 60, 60, 144) with a clean reversal in slot 4.

This result is scoped to that seeded save, instance, scene, and macro. It
does not describe historical December LDPlayer captures or their accounts,
does not identify which individual display or fence setting is causal, does
not by itself distinguish Unity refresh-target logic from LDPlayer-specific
configuration behaviour or present-fence effects, and proves nothing about
Houdini execution. The SurfaceFlinger `desired == ready` residual from the
historical LDPlayer work remains present in these captures (see
Limitations).

Frozen gauge, unchanged by this experiment: confidence **12% (6-25)**,
score **45/100**, canonical animation p90 **[P1 protocol] 60.2 ms**, target
**<= 33.3 ms**. No gauge, FPS, stable-30, or promotion claim is made here.
This is a comparator/environment result, not a ZEROSAIL performance result,
and no LDPlayer setting was transferred anywhere by this run.

An independent recompute from the preserved raw captures reproduced every
reported number with zero numeric divergence (see Evidence integrity).

## Setup

| Item | Value |
|---|---|
| Emulator | LDPlayer 14.0.40.0, Android 14 / API 34, Houdini 14 |
| Resources | 6 vCPU, 6144 MB, one VM at a time |
| Display | 1024x768@440 (changed from 2400x1080@320 by the console modify path; persisted across 2 cold boots; derived window-geometry keys reset, disclosed below) |
| Flipped setting | `basicSettings.fps` 144 vs 60, VM-off config edit (see Flip method) |
| Other display settings | `verticalSync=false` throughout; height-frame-rate off, display-fps on, ASTC on, root mode on (unchanged in every boot) |
| Game | Pinned JP FGO 2.141.1 / versionCode 506, forced-stop and relaunched per boot; no update accepted |
| Save | Bliss snapshot seeded once before the ABBA boots (see Seed gate); no reseeding after |
| Scene | Fuyuki X-B Battle 1/3, High Quality rendering, 1x battle speed (screenshot-verified) |
| Macro | One frozen 31-tap macro (see Practice macro), ready-condition dispatch |
| Instrument | SurfaceFlinger `--latency` on the verbatim per-boot FGO BLAST layer, no latency-clear; host sampler at 240 ms target cadence |

Each boot re-derived its verbatim layer name from that boot's own layer list;
layer names were never reused across boots. The host stayed quiet during
captures (sole operator, no concurrent workloads; VM/process count checked
at 0 before every boot and the emulator confirmed fully off before every
flip).

## Seed gate

Before seeding, the instance held a different pre-existing FGO install at
exactly 2.141.1/506. A private pre-seed backup was taken outside the
evidence tree, then only the FGO internal and external trees were replaced
with the Bliss snapshot (the obb tree was empty on both sides and left
untouched). The snapshots were hash-verified on the guest before extraction.

Cleanup during seeding, stated accurately:

- 14 stale internal lock/journal files were removed (0 external).
- The external clear step stopped early (a pipe closed mid-delete), leaving
  107 pre-launch leftover external files from an interrupted clear under one
  legacy data directory. A guest-versus-snapshot list diff showed 0 snapshot
  files missing; the 107 extras were then deleted explicitly.
- Ownership was remapped to the guest app uid (10082): internal `0700`/`0660`
  modes verified; external ownership verified as displayed, with the
  emulated-storage caveat that external relabelling is not supported (same
  caveat recorded for the Part 2 AVD seeding). Internal relabelling was done.

Final seeded tree, verified byte-identical to the snapshot by SHA-256:

- internal: **144/144 paths hash-exact**
- external: **1247/1247 paths hash-exact**

Only counts and manifest hashes are published in this document; no save-tree
file listings are included (see Evidence integrity).

Seed-verification launch gate (fps 144, 1024x768@440): PASS.

- No first-run re-download and no update prompt: the game went from the
  returning-player title directly to the Terminal.
- Screenshot-verified: Party I (Emiya Lv12, Heracles Lv1), support
  Baobhan Sith Lv100, Fuyuki X-B node, fresh Battle 1/3.
- High Quality rendering and 1x battle speed confirmed on options and
  card screens.
- `wm size` 1024x768 and `wm density` 440.
- Logcat counts for the launch: program alignment 0, library-load failures
  0, fatal exceptions 0, SELinux denials 0.

## Freeze (corrected accounting)

After practice (below), the save was frozen as the single lineage used for
all four boots. Path-level accounting against the seeded tree:

- **Internal:** 130 paths common with the seeded tree (118 hash-identical,
  12 modified, including the preferences file carrying the disclosed
  skill-confirm OFF set in practice), 21 freeze-only paths (for example
  session/telemetry rotation and new runtime files), and 14 seeded-only
  paths (rotated-out session files).
- **External:** the same 1247 paths as seeded, 1243 hash-identical and 4
  written by the game during practice.

"Same save" therefore means same seeded lineage, not bit-identical bytes
across boots. After the freeze there was no reseeding and no operator edit
to save, account, resolution, or density; only in-game writes during boots
and the fps flips between boots.

## Practice macro

Practice used candidate coordinates from the Part 2 matched 1024x768 work
as a hypothesis only. Two findings matter here:

- Skill-use confirmation starts ON; it was set OFF through the in-battle
  menu GUI toggle during practice (no encrypted-preference edits) and
  re-verified in counted-boot menus. The frozen save includes this setting.
- Blind candidate-gap dispatch of buffer/duplicate taps lands on the
  command-phase sprite at LDPlayer animation speeds and opens a status
  popup. Practice pass 2 therefore froze a ready-condition dispatch rule:
  buffer taps fire as short pairs shortly after their skill/target tap, and
  panel/dialog/card taps fire only on screenshot-confirmed ready screens,
  with a screenshot after every tap.

The frozen macro is a single file (SHA-256 in the appendix). Its two
analysis windows are tap 26 -> tap 27 and tap 30 -> tap 31. In the tap log
(284 rows), taps 1-31 coordinates were verified against the frozen macro in
every slot (124/124 counted taps match, 0 mismatches); every counted tap hit
its intended element and no recovery taps were needed in counted boots.
Boundary taps carry host UTC plus a guest-uptime read taken immediately
before the tap, converted to guest monotonic time (residual error under
0.5 s against windows of 38 s or more). Each boot included a 10 s warm-up
from the first battle-render-confirmed screenshot; every tap 1 was at or
after anchor + 10 s.

## Flip method and applied-state gates

There is no fps option in the LDPlayer 14.0.40.0 console modify command, so
the predeclared fallback was used: the emulator was fully off and only
`basicSettings.fps` was edited in the instance config. A config-diff check
before every boot proved the change scope:

| Transition | Instance config vs 144 baseline | Companion config |
|---|---|---|
| Slot 1 (144) | 0 changed keys, byte-identical to baseline | housekeeping timestamp only |
| Slot 2 (144 -> 60) | only `basicSettings.fps` | housekeeping timestamp only |
| Slot 3 (60, no flip) | only `basicSettings.fps`; hash identical to slot 2 (no drift) | housekeeping timestamp only |
| Slot 4 (60 -> 144) | 0 changed keys, byte-identical to baseline | housekeeping timestamp only |

Applied state per boot, from four independent indicators (config, sampler
period on the FGO layer, display mode, and the `phone.fps` property):

| Slot | Setting | SF period | Display fps | `phone.fps` | Gate |
|---|---|---|---|---|---|
| 1 | 144 | 6944444 ns | 144.00002 | 144 (both read paths) | PASS |
| 2 | 60 | 16666666 ns | 60.000004 | unset (both read paths) | PASS, see deviation |
| 3 | 60 | 16666666 ns | 60.000004 | unset (both read paths) | PASS, see deviation |
| 4 | 144 | 6944444 ns | 144.00002 | 144 (both read paths) | PASS |

**Disclosed deviation.** The run-sheet gate wording required the SF period
and `phone.fps` together. At the 60 setting `phone.fps` reads unset in both
B slots (rechecked after more than 30 s), while the SF period, display
mode, config value, and every sampled layer snapshot (16666666 ns in all
2961 B-slot snapshots) read 60 Hz directly; at 144 the same property reads
144 in slots 1 and 4, confirming the converse on the slot-4 reversal. The
B slots were accepted on those four direct indicators without downgrade,
with the unset readback recorded verbatim. Requiring a literal
`phone.fps` = 60 readback would downgrade slots 2-3; the period/display
evidence for the flip itself is not in doubt. Whether the property is only
ever set as an above-60 override is an induction from this pattern, not
sourced emulator behaviour.

## Results

All four boots were decision-grade with no replacements. Whole-capture
completeness: 1335-1603 snapshots per boot, poll median 240.3 ms in every
boot, minimum snapshot overlap 90-113 against a locked floor of 64, zero
gap pairs, zero malformed snapshots. Windows are deduplicated `frameReady`
intervals; percentiles use `sorted[min(n-1, int(q*n))]`; steady-core is the
median count of full 1 s bins at or above 90% of the maximum full bin.
Ready-to-actual multiplicity was `{1: N}` in every window (each unique
ready frame has exactly one actual counterpart).

| Boot | Window | Duration (s) | Ready n | p50 (ms) | p90 (ms) | p95 (ms) | p99 (ms) | Max (ms) | Steady-core (/s) | Tails >33.3/>50/>100/>500 ms |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| slot1 A 144 | tap26->27 | 38.02 | 4867 | 6.95 | 8.10 | 8.93 | 34.78 | 351.3 | 144 | 93/10/6/0 |
| slot1 A 144 | tap30->31 | 38.45 | 4967 | 6.96 | 8.08 | 9.02 | 34.84 | 327.1 | 144 | 88/12/4/0 |
| slot2 B 60 | tap26->27 | 40.79 | 1195 | 33.32 | 34.52 | 35.01 | 48.60 | 363.3 | 30 | 611/10/6/0 |
| slot2 B 60 | tap30->31 | 72.54 | 2152 | 33.30 | 34.44 | 35.06 | 41.56 | 349.3 | 30 | 1081/13/6/0 |
| slot3 B 60 | tap26->27 | 40.46 | 1218 | 32.46 | 33.68 | 34.42 | 48.55 | 343.6 | 31 | 198/12/5/0 |
| slot3 B 60 | tap30->31 | 39.01 | 1178 | 32.46 | 33.77 | 34.65 | 55.83 | 355.2 | 31 | 204/15/5/0 |
| slot4 A 144 | tap26->27 | 40.41 | 5172 | 6.95 | 8.04 | 8.97 | 34.92 | 357.8 | 144 | 99/9/5/0 |
| slot4 A 144 | tap30->31 | 44.29 | 5849 | 6.94 | 7.95 | 8.65 | 34.43 | 336.8 | 144 | 82/12/3/0 |

Every window is decision-grade (>= 3 full bins, >= 2 qualifying bins) and
every ready count clears the 300 floor by a wide margin. The longest run of
intervals over 50 ms is 2 in every window, and no interval exceeds 500 ms
in any window. The mutation is in the body of the distribution, not the
tail: at 60 the median sits on the 33.3 ms grid itself (actual-interval
p50 exactly 33.333 ms), while at 144 the actual p50 is 6.944 ms. The
slot-2 second window is long (72.5 s) because of ready-condition operator
latency before the closing tap; its rate and bins are unaffected, and all
durations are reported as measured (38-73 s across windows).

## Limitations

- **Scoped provenance.** These captures describe the seeded save on this
  instance at 1024x768@440. They do not describe the historical December
  LDPlayer captures (different save and scene); no comparability claim to
  those captures is made. Historical-file validation before the run was
  tool/lock sanity only.
- **Timestamp residual.** These captures show the same SurfaceFlinger
  ignore-present-fences path as the historical LDPlayer data
  (`desired == ready`); there is no pixel pair, thread trace, or host
  scanout in this run. The production conclusion is a strong inference
  from deduplicated `frameReady`, exactly as in the historical work.
- **No causal identification.** The flip does not identify which individual
  display/fence setting is causal and does not distinguish Unity
  refresh-target logic from LDPlayer-specific configuration behaviour or
  present-fence effects. It does not prove Houdini execution.
- **Content variation.** Drawn cards differ per boot (fixed card positions
  were tapped), so attacking servants vary between windows; the production
  rate shift is environment-wide and appears in all eight windows.
- **Window length.** Durations vary with ready-condition operator latency,
  dominated by command-phase idle; rates are computed per 1 s bin and are
  unaffected.
- **Boundary alignment.** Guest-uptime conversion residual is under 0.5 s
  against windows of 38 s or more.
- **Host conditions.** Quiet host by procedure; no continuous load sampler
  was run. The stable 240.3 ms poll median in every boot is the indirect
  instrument evidence.
- **`phone.fps` gate.** The one place a literal gate reading would
  downgrade slots 2-3 is disclosed above; the acceptance rationale is
  stated plainly rather than hidden.

## Deviations

- `phone.fps` unset at the 60 setting in both B slots (gate interpretation
  above; converse confirmed on the slot-4 reversal).
- Fps flipped by VM-off config edit (predeclared fallback; the console
  modify command has no fps option in 14.0.40.0).
- Skill-confirm set OFF via the in-battle GUI during practice; the frozen
  save includes it. No encrypted preferences were edited.
- Buffer/duplicate taps dispatched as short animation pairs (frozen in the
  macro) instead of blind candidate gaps, after the practice popup finding.
- Seed external clear interrupted early, leaving 107 pre-launch leftover
  files; removed explicitly after a diff, and the final tree hash-verified
  exact before any launch.
- Ready-condition window durations of 38-73 s (slot-2 second window
  72.5 s), all reported as measured.
- The host adb server was switched to the emulator-bundled build for the
  guest commands and the platform-tools server restored afterwards; guest
  commands used a `<transport>` endpoint with no identifier published here.
- Companion-config housekeeping timestamp changed on boots (previously
  disclosed bundle; values not published).
- Window-geometry derived keys from the earlier resolution modify were
  reset; the 1024x768@440 size/density then persisted across cold boots.

Closeout: the fps setting was restored to 144 with the instance config
byte-identical to its post-resolution baseline (0 changed keys), the
emulator was left off, and the seeded save was preserved on the instance
(no wipe). The pre-seed private backup remains outside the evidence tree.

## Evidence integrity

Raw evidence (captures, screenshots, logs, manifests) stays in the local
Part 2 evidence tree and is **not** part of this repository. Published here
are hashes only, so the numbers above can be checked against the preserved
captures without exposing save contents, screenshots, or machine-specific
paths:

- Local evidence tree: 470 files in its manifest (390,190,397 B hashed);
  independent verification re-hashed 470/470 files with 0 missing, 0 size
  mismatches, and 0 hash mismatches. Manifest file SHA-256 values are in
  the appendix.
- Slot capture TSV SHA-256 values are in the appendix. An independent
  recompute from those TSVs and the tap-log boundaries reproduced all
  whole-capture and per-window metrics exactly (counts exact; floats agree
  to within 1e-6 ms), and a boundary-variant check (open/closed window
  ends) changed no window count.
- The frozen macro and tap log hashes are in the appendix; tap coordinates
  were verified against the macro in all four slots.

## Recommended next step

One follow-up, requiring separate approval: a ZEROSAIL display/rate-target
isolation experiment that transfers the LD display/rate bundle into the
ZEROSAIL guest one setting at a time, starting with the configured refresh
target behind the roughly 30/s divisor observed here, each step separately
approved and measured. No 120 Hz arm is proposed from this run (the
144-to-60 flip already separates the outcomes cleanly).

## Appendix: hashes

| Artifact | SHA-256 |
|---|---|
| Frozen macro file | `402ADDB53AA20B486BF2EB854F1930338A6FE216FB1ACF17217F892A89D83AE5` |
| Tap log (284 rows) | `F8CD91285D10FF16E5184F9B33C48B12D8B98C6DC5C23F3FBF82D570C6135AAD` |
| Evidence manifest (CSV) | `4B062D8AEC56DE380493448635AB612ECB161A39D23F9961A64157FFE96FD41E` |
| Evidence manifest (Markdown) | `A5EA2B09207185BC6616C3E368F422FD71717E46D0C57AE0D8DAB71731E45867` |
| Host internal manifest (144 files) | `E5729B8B63EBAE07138FC66EC413BFA0370A51484E9D75F3B77846D9D3614D99` |
| Host external manifest (1247 files) | `43CBD6F28735F93DE750E451FEB03E2EB90BC9476E2FD965F61F997F6F46D6EA` |
| Freeze internal manifest file | `6241FE729D1321011187937F502B575A0835AC56B47A3E9F04CB0D41DDED2922` |
| Freeze external manifest file | `A06BB3634408545C13029635D881FC5985C5C37782469B3E49216318F576AD68` |
| Slot 1 capture TSV (A, 144) | `DDD889C03BE0A06E4E47D044FEE084B1803E74074E8186B2E95871FB667EFF77` |
| Slot 2 capture TSV (B, 60) | `A027FDE0679D8CF431E98A4A62C98197B8515EAE1F00E1F4F8DC19267B0BB53C` |
| Slot 3 capture TSV (B, 60) | `989233FF62C56F4116E815A61CEED9225957A57CA485BCBBDFCF19A403D94056` |
| Slot 4 capture TSV (A, 144) | `B70DB875EF858F027E40C0237B7B444264EF23951BCFE5F361084FB5B69FB0B8` |

Frozen gauge restated: confidence 12% (6-25), score 45/100, canonical
animation p90 [P1 protocol] 60.2 ms, target <= 33.3 ms — unchanged. No
FPS, stable-30, or promotion claim is made by this report.
