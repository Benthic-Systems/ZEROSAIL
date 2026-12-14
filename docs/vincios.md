# VinciOS

VinciOS is a reproducible patched-BlissOS **15.9.2** guest image,
codename `vinci`, built locally by Zero Sail's own Rust image pipeline
from the stock BlissOS ISO (see [image-tools.md](image-tools.md)). It is
not a from-scratch AOSP fork. The v0 stage name is **Proto Border**: a
spare-body, low-cost first build, explicitly not a finished product.

> [!WARNING]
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

## Naming

One name per level, so the host, the guest image and the whole stack
are not confused with each other:

| Level | Name | Use |
|---|---|---|
| Host / launcher | **Zero Sail** | The `zero-sail` binary and project identity. Unchanged. |
| Guest image | **VinciOS** | Display name for the patched-BlissOS image in docs and release notes. Never the host binary. |
| Codename | **`vinci`** | Internal short name, in the style of the existing `bliss` guest name. Artifact prefix `zero-sail-vinci-v0.*`. Not a current `--guest` profile (see [guests.md](guests.md)). |
| Whole stack | **Shadow Border** | Concept name for host + guest together in architecture prose. Never a second product or artifact name. |
| v0 stage | **Proto Border** | Milestone label for the first, spare-body build. Artifact filenames stay on the `vinci` prefix. |

The ISO volume label is a functional identifier, not branding: Android
derives the storage volume name from it. It stays a separate decision
under P1 below.

## v0 patch set

Two guest-visible patches (P1, P2) plus one host-side build script with
a provenance record (P3). Built only from stock BlissOS 15.9.2 (the
Gapps variant that `prep --guest bliss` pins); Bliss 16 is out of scope
for v0. Everything else considered is cut: baked default props, in-guest
rebranding, an El Torito ISO and transplanted translator blobs.
No evidence justifies it, and the defaults that matter stay host-side
(see [guests.md](guests.md)).

### P1: Android-valid ISO volume label

Set the volume label to `VINCI_OS`, with `BLISSOS_15` (the proven
string) as fallback if any mount regression appears.

The stock label `BlissOS-15.9.2 (x86_64)` is not a valid Android volume
name: MediaProvider crash-loops on it and the FUSE `/sdcard` mount dies
with it, so FGO demands a data re-download although the disk is intact
(see [troubleshooting.md](troubleshooting.md)).

Route matters. On a stock ISO copy, `iso-label --set` patches both the
primary and Joliet descriptors, the proven path. A pipeline-packed
ISO has a primary descriptor only, so whether vold/MediaProvider accept
its label is unverified. v0 therefore has two rungs: M0 proved the
label on a stock copy (passed 2026-12-12, see Status above); M2 must
still prove or refute the packed-ISO label. The label also becomes
part of the in-guest storage identity (`/mnt/media_rw/<LABEL>`), so
changing it later is a data-identity
change, not a cosmetic rename. Never reuse a live data disk across a
label change until mount behaviour is re-verified. The build must pass
`--volume-id` explicitly and never rely on the pack default.

### P2: Bake guest-tools into the image

Add the static-musl `zero-sail-guest-tools` binary (the in-guest ports
of `census-cap` and `dso-attr`; build documented in
[diagnostics.md](diagnostics.md)) to the unpacked `/system` tree at
`bin/zero-sail-guest-tools`, mode `0100755`, uid/gid 0, with a manifest
entry whose digest is the binary's sha256. Building it exactly as
documented there, and recording that sha256 in P3's provenance, makes
the tools part of the checksummed artifact and removes the per-disk
manual cross-build + `adb push` to `/data/local/tmp/`.

This needs the rebuild path (`apply` → `pack`): the in-place mode
cannot add files. The accepted consequence is that a rebuild drops
SELinux xattrs (see [image-tools.md](image-tools.md)). Stock Bliss 15
runs permissive, and a measured A/B on 2026-12-13 acquitted SELinux
(enforcing vs baseline +0.74%): the xattr loss is noted as a fact, not
a pending blocker or verdict. P2 is not boot-critical: M2 smp1 failed
(see Gates), so v0 ships as P1-only and guest-tools stay adb-pushed,
as today.
No other executables are baked, and nothing is taken from `images/`.

### P3: Scripted build + provenance

One documented local build sequence, using the intended interface
below, with a provenance sidecar written next to the artifacts in
`images/` (gitignored): the stock ISO size and sha256 as pinned by
prep, the guest-tools binary sha256, the final `.img`/`.sfs`/`.iso`
sizes and sha256, the label used, and the exact `--size` if one was
pinned. Output names use the codename, e.g.
`zero-sail-vinci-v0.iso` under `images/`.

## Build sequence (intended interface)

Existing subcommands only, in order:

1. `zero-sail prep --guest bliss` (pin-checked stock ISO). Assert the
   prep pin (size + sha256) before patching anything.
2. Cross-build `zero-sail-guest-tools` as documented in
   [diagnostics.md](diagnostics.md); record the binary sha256.
3. `zero-sail image unpack --keep-images` on the stock ISO.
4. Insert the P2 file and its manifest entry into the unpacked tree.
   The manifest is generated by this step from the pinned unpack.
   Never consume an untrusted manifest.
5. `zero-sail image apply` (rebuild, verify on; never `--no-verify`).
6. `zero-sail image pack` the `.sfs`, and the `.iso` with
   `--iso-template <stock ISO> --volume-id VINCI_OS` (explicit, per P1).
7. `zero-sail image unpack` the packed ISO, then
   `zero-sail image tree-diff` against the modified tree; must be clean.
8. Write the P3 provenance `.txt` beside the artifacts (see P3 above).

Build automation (`--add-file` / `vinci-build`) to replace the manual step 4
was never completed (work paused 2026-12-13); the sequence above remains the
intended interface, and no additional build subcommand should be assumed.
additional build subcommand should be assumed. Command shapes and
limits for `inspect`/`unpack`/`apply`/`pack`/`tree-diff` are in
[image-tools.md](image-tools.md).

## Hard constraints

- **User-supplied only.** FGO splits stay user-supplied, and Houdini
  blobs stay user-local under gitignored `images/`. The patch set adds
  no translator blobs and keeps the fetch-at-prep model (see
  [guests.md](guests.md)).
- **Nothing redistributed in-repo, images never committed.** Local v0
  artifacts live under gitignored `images/`; no image, blob or split is
  committed or redistributed here. See the `images/` policy in
  [development.md](development.md).
- **Local build only.** A locally built v0 image inherits the stock
  Bliss contents, including its in-system Houdini. Publishing one
  would redistribute those inherited blobs and the Gapps variant's
  components, which is a v1 licensing decision (see Gates). Nothing in
  v0 redistributes anything.
- **Host/guest code stays Rust; no game modification.**
- **Scratch discipline.** Every v0 boot and every formatter run uses a
  newly created scratch qcow2 distinct from any live profile disk,
  never `images/bliss-data.qcow2` or its snapshots. The formatter's
  `/dev/sda` assumption is safe only in its dedicated VM, where the
  scratch disk is the sole drive.

## Gates and status

Sequencing rule: v0 work follows the playable goal, FGO playable at
a stable 30 FPS (the README goal; not yet achieved; part of Operation Zero Sail), rather than
gating or replacing it. M0 has passed; M1 was not run (work paused 2026-12-13); M2 smp1
FAIL frozen branch (d2) 2026-12-13; M3 remains blocked on M2. An
honest fallback at each rung beats forcing the next one.

| Gate | Work | Exit criteria / status |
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

## Beyond v0: debloat + appliance tiers

Post-v0 plan only; no tier below is landed by v0. Each tier is
separately gated (11 gates total: Tier 1 ×4, Tier 2 ×4, Tier 3 ×3),
scratch-only throughout. No gate touches `images/bliss-data.qcow2`.
Same metrics per tier, same tuple: **boot-to-FGO seconds** (median of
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
  [snapshots.md](snapshots.md)), and baseline metrics recorded.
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

## Naming and IP note

VinciOS and `vinci` are used here as a descriptive name and internal
codename, not as branding. They allude to Da Vinci, the Shadow Border's
navigator in Fate/Grand Order, a character associated with
Type-Moon/Aniplex. **VinciOS is not affiliated with or endorsed by
Type-Moon or Aniplex.** No character likeness, artwork or logo is used.
This is a practical flag for a docs decision, not legal advice; Zero
Sail's MIT/Apache-2.0 licenses cover the Zero Sail code only, and guest
images keep their own terms (see [packaging.md](packaging.md)).
