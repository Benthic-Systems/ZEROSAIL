# VinciOS

VinciOS is a reproducible patched-BlissOS **15.9.2** guest image,
codename `vinci`, built locally by Zero Sail's own Rust image pipeline
from the stock BlissOS ISO (see [image-tools.md](image-tools.md)). It is
not a from-scratch AOSP fork. The v0 stage name is **Proto Border**: a
spare-body, low-cost first build, explicitly not a finished product.

> [!WARNING]
> M0 passed 2026-12-12; M1 not run; M2 smp1 FAIL frozen branch (d2) 2026-12-13;
> work paused 2026-12-13. Full gate status moved to
> [VinciOS experiments](experiments/vincios.md#gates-and-status).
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
- **Scratch discipline.** Record moved to
  [VinciOS experiments](experiments/vincios.md) (guest-image/build-pipeline
  evidence, not an FGO performance run).

## Gates and status

Record moved to [VinciOS experiments: gates and status](experiments/vincios.md#gates-and-status).

## Beyond v0: debloat + appliance tiers

Baseline metrics and tier records moved to
[VinciOS experiments: tier baseline metrics](experiments/vincios.md#tier-baseline-metrics).

## Naming and IP note

VinciOS and `vinci` are used here as a descriptive name and internal
codename, not as branding. They allude to Da Vinci, the Shadow Border's
navigator in Fate/Grand Order, a character associated with
Type-Moon/Aniplex. **VinciOS is not affiliated with or endorsed by
Type-Moon or Aniplex.** No character likeness, artwork or logo is used.
This is a practical flag for a docs decision, not legal advice; Zero
Sail's MIT/Apache-2.0 licenses cover the Zero Sail code only, and guest
images keep their own terms (see [packaging.md](packaging.md)).
