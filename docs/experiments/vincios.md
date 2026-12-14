# VinciOS experiments (guest image / build pipeline)

> [!IMPORTANT]
> This file is **guest-image and build-pipeline evidence, not an FGO performance
> run**. No battle FPS or gameplay result is claimed here.

## Current understanding

- M0 passed 2026-12-12: stock ISO relabelled `VINCI_OS`, booted on a fresh
  scratch disk; `sys.boot_completed=1`, `/sdcard/Android/data` present, 0
  `Invalid volume name` hits, `/mnt/media_rw/VINCI_OS` mounted.
- M1 was not run and M3 is blocked on M2: **NOT TESTED**. M2 smp1 FAIL frozen
  branch (d2) on 2026-12-13: VP exit 4 at kernel RIP `ffffffff81865022`, QMP
  captured; SMP/AP-entry theory falsified.
- The image pipeline is proven as a container round-tripper only; booting a
  rebuilt (packed) image remains unproven. SELinux was acquitted in a measured
  A/B (enforcing vs baseline +0.74%).
- Tier plan is post-v0 only; no tier carries an FPS gate. Baseline storage:
  `.sfs`/`.iso` 1,988,673,536 / 2,078,277,632 B.

Entries are in source order; M0 is 2026-12-12, M2/SELinux 2026-12-13.

### Status warning (verbatim from vincios.md lines 9-19)

- **Question:** What is the current gate status?
- **Setup:** local Rust image pipeline from a stock BlissOS 15.9.2 ISO; v0 stage
  name Proto Border.
- **Result:** > [!WARNING]
  > Status: **M0 passed 2026-12-12; work paused 2026-12-13; build automation unfinished; M1 not run; M2 smp1 FAIL frozen branch (d2)** (VP exit 4,
  > kernel RIP `ffffffff81865022`, QMP captured; SMP theory falsified;
  > bare-`qemu64` hedge next arm specced; debloat gate closed). M0
  > evidence (labelled stock ISO copy, fresh scratch disk):
  > `sys.boot_completed=1`, `/sdcard/Android/data` present, 0
  > `Invalid volume name` logcat hits, `/mnt/media_rw/VINCI_OS` mounted.
  > The image pipeline is proven as a container round-tripper (ISO →
  > SquashFS → ext4, repacked tree-identical on the real ISO). It is not
  > yet proven as a bootable-image builder: booting a rebuilt (packed)
  > image remains unproven, the rebuild path loses SELinux xattrs (fact,
  > not a blocker; measured A/B 2026-12-13 acquitted SELinux: enforcing
  > vs baseline +0.74%), and a pipeline-packed ISO carries no Joliet
  > descriptor, so its volume label is unverified. No bootability is
  > claimed for a rebuilt image until M2 passes.
- **Evidence:** [vincios.md](../vincios.md#gates-and-status), original lines 9-19.
- **Conclusion:** M0 confirmed; rebuilt-image bootability **NOT TESTED**.
- **Next step:** TODO. Work paused 2026-12-13.

### Scratch discipline (vincios.md lines 147-151)

- **Question:** Which disk may v0 boots and formatter runs use?
- **Setup:** v0 boot / formatter run in a dedicated VM.
- **Result:** - **Scratch discipline.** Every v0 boot and every formatter run uses a
  newly created scratch qcow2 distinct from any live profile disk,
  never `images/bliss-data.qcow2` or its snapshots. The formatter's
  `/dev/sda` assumption is safe only in its dedicated VM, where the
  scratch disk is the sole drive.
- **Evidence:** vincios.md original lines 147-151.
- **Conclusion:** confirmed policy (not a measured result).
- **Next step:** TODO. No action.

<a id="gates-and-status"></a>

### Gates and status (M0-M3, vincios.md lines 153-177)

- **Question:** What are the exit criteria and current status of each gate?
- **Setup:** Sequencing rule: v0 work follows the playable goal, FGO playable at
  a stable 30 FPS (the README goal; not yet achieved; part of Operation Zero
  Sail), rather than gating or replacing it. An honest fallback at each rung
  beats forcing the next one.
- **Result:** | Gate | Work | Exit criteria / status |
  |---|---|---|
  | M0: label rung | Stock ISO copy + `iso-label --set VINCI_OS` (fallback `BLISSOS_15`; not needed), booted on a fresh scratch disk (`images/vinci-scratch-data.qcow2`, never `images/bliss-data.qcow2`) | `sys.boot_completed=1`; `/sdcard/Android/data` exists; logcat free of `Invalid volume name`; mount shows the new label. **Passed 2026-12-12:** `boot_completed=1`, `/sdcard` OK, 0 `Invalid volume name` hits, `/mnt/media_rw/VINCI_OS` mounted. |
  | M1: prep-init proof | Boot the `boot-linux` marker and run the formatter with the Rust `/init` against a scratch disk only | `ZERO-SAIL-GUEST-MARKER-OK` and `ZERO-SAIL-DATA-FORMATTED` sentinels. Only then may the embedded shell fallback be retired, by a separate change. **Pending.** |
  | M2: full v0 image | P3 sequence end to end (rebuild + baked guest-tools + packed ISO), scratch disk only | Boots to `boot_completed`; packed-ISO label accepted (no MediaProvider loop, the P1 route question answered); baked `census-cap`/`dso-attr` run in-guest; SELinux mode recorded (acquitted, measured enforcing vs baseline +0.74%, 2026-12-13). **2026-12-13: smp1 FAIL frozen branch (d2)**: VP exit 4 at kernel RIP `ffffffff81865022` (QMP captured), `-smp 1` did not cure, SMP/AP-entry theory falsified; bare-`qemu64` hedge (`--smp 4 --cpu qemu64`, zero feature flags) is the next arm specced; debloat gate closed. **Fallback:** v0 = the M0 label-only stock ISO and guest-tools stay adb-pushed. |
  | M3: reproducibility | Two clean M2 builds, compared | Identical `.img`/`.sfs`/`.iso` sha256, or a diff confined to enumerated, understood fields; `tree-diff` clean both times. Published artifacts must come from the rebuild path, not in-place. **Pending (blocked on M2).** |
  | v1: published artifact | Checksummed `zero-sail-vinci-v0.iso` + `SHA256SUMS.txt` + provenance | **Blocked** on recorded licensing decisions (Gapps variant, inherited stock Houdini, Apache-2.0 notices for a redistributed image) and on the signing posture inherited from the parallel updater-signing research. Checksums detect corruption, not publisher forgery, until signing lands. |

  > [!IMPORTANT]
  > M2 is the active blocker. The smp1 run failed on 2026-12-13 (frozen
  > branch d2) with VP exit 4 at kernel RIP `ffffffff81865022` (QMP
  > captured). `-smp 1` did not cure it, and the SMP/AP-entry theory is
  > falsified. The bare-`qemu64` hedge (`--smp 4 --cpu qemu64`, zero
  > feature flags) is the next specced arm, and the debloat gate is
  > closed. Until M2 passes, v0 falls back to the M0 label-only stock
  > ISO with guest-tools still adb-pushed. Full criteria are in the M2
  > row above.
- **Evidence:** vincios.md original lines 153-177.
- **Conclusion:** M0 confirmed; M2 failed (frozen branch d2); M1/M3/v1
  **NOT TESTED / blocked**.
- **Next step:** TODO. Work paused 2026-12-13; bare-`qemu64` hedge specced but
  not flown.

<a id="tier-baseline-metrics"></a>

### Beyond v0: debloat + appliance tier baseline metrics

- **Question:** What metrics and sizes define the post-v0 tiers?
- **Setup:** Post-v0 plan only; no tier below is landed by v0. Each tier is
  separately gated (11 gates total: Tier 1 ×4, Tier 2 ×4, Tier 3 ×3),
  scratch-only throughout. No gate touches `images/bliss-data.qcow2`.
- **Result:** Same metrics per tier, same tuple: **boot-to-FGO seconds** (median of
  3 cold boots, QEMU spawn → FGO-foreground), **MemAvailable**
  (idle + battle minimums), and **`.sfs`/`.iso` sizes** against the
  stock baseline (1,988,673,536 / 2,078,277,632 B). **Debloating does
  not fix battle FPS**: the battle tail is guest-side UnityMain CPU
  work; these tiers claim only boot-to-FGO seconds, idle RAM headroom,
  storage size and simplicity, and no tier carries an FPS gate.

  - **Tier 1: appliance boot (stock image, zero debloat).** Spec for
    guest-tools `appliance status` / `prepare` / `launch`: `status` is
    read-only (`boot_completed`, `keyguard_showing`, `fgo_installed`,
    `fgo_foreground`, `default_home`); `prepare` is must-not-fail
    (stay-on, keyguard dismiss, bounded wait, HOME/immersive pre-seeds,
    never launches FGO) and **must not fail without FGO**: absent FGO
    it prints `APPLIANCE-NO-FGO`, exits 0 and leaves the
    homescreen/setup surface up; `launch` does the same when FGO is
    absent, else re-dismisses the keyguard, launches FGO and polls for
    foreground (`APPLIANCE-LAUNCHED` / `APPLIANCE-LAUNCH-TIMEOUT`).
    Interim trigger is supervisor-invoked on the stock image; the baked
    binary + Android-init `.rc` service on `sys.boot_completed=1`
    (oneshot) arrives later and is gate-separable from Tier 2.
    Gates: FGO-present cold boot reaches FGO, FGO-absent first run
    exits 0 with no loop, snapshot resume does not double-launch (see
    [snapshots.md](../snapshots.md)), and baseline metrics recorded.
  - **Tier 2: debloat rebuild** (entry: Tier 1 gates pass). Wave A
    (the executable first build): 48 packages (190.6 MiB) plus 4
    `etc/user_app` preloads (125.3 MiB) = **315.9 MiB** (331,204,590 B).
    Wave B is conditional, never folded
    into the Wave A image: 5 launcher/setup packages (39.9 MiB, plus a
    10.5 MiB product-overlay group = 50.3 MiB conditional) behind
    Tier 1 proven **and** the FGO-absent fallback decided. Deletions
    force the rebuild path (`--in-place` cannot delete), pin a smaller
    `--size`, and inherit the M2-style scratch proof (rebuild boots,
    packed-ISO label accepted). GMS/Google is **separate** from both
    waves: 12 packages, **445.5 MiB**. Whether the user's FGO build
    needs Play services is **UNKNOWN** from local evidence, so GMS
    stays until the Tier 3 gate below decides it.
  - **Tier 3: vanilla / no-Gapps base.** Entry is gated on the recorded
    licensing decision (the pinned base is the Gapps variant; sourcing
    a vanilla base is part of this tier). Gate G-T3-2 is the GMS
    question: on a scratch no-GMS build, install the user's splits and
    require the Tier 1 launch to reach FGO title **and** one battle
    segment. Only that gate answers the UNKNOWN above. Gate G-T3-3
    re-runs the Tier 2 gate set on the new base (a new base is a new
    M0–M2 cycle, not a re-pin); the Tier 2 artifact remains the
    fallback line throughout.
- **Evidence:** vincios.md original lines 179-229.
- **Conclusion:** plans and baseline sizes only; **NOT TESTED** (post-v0,
  no tier landed).
- **Next step:** TODO. Work paused 2026-12-13.
