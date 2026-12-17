# Packaging (Phase 5: first-run UX implemented; release packaging planned)

Decision-ready analysis for packaging the release build. The user
decides; recommendations are marked **(recommended)**. **Status
2026-12-12:** the first-run UX half is implemented: `zero-sail
setup` (the §3 wizard proposal, console form), `zero-sail
checkpoint save/list/restore/delete` (the disk-file checkpoint
convention) in `src/launcher.rs`, the `play` TUI and `gui` window
over the shared settings file, and `zero-sail update` self-update
(§6); see the
[README Packaging section](../docs/packaging.md). The
release-packaging analysis below (zip layout, release checklist,
open decisions) is partly implemented for pre-releases: the portable
Windows zip, experimental Linux/macOS tarballs and a regenerated
`SHA256SUMS.txt` publish automatically on tags, though the shipped
archives contain only the binary. The §2 docs-in-zip layout below was
never adopted. Still open: icon, installer, the signing ceremony
(placeholder pins, §6) and the stable release process. Only that last
item is TBD in [CHANGELOG](../CHANGELOG.md). This page does not
change code, build anything, or run QEMU/adb.

> [!WARNING]
> Project status: PAUSED as of 2026-12-13. No stable release exists beyond
> v0.1.0-pre.4; every published tag is a pre-release. The stable release
> process is still TBD. Nothing on this page builds, signs or publishes a
> release.

Rank terms follow the
[README rank scale](../README.md#rank-scale):
**S** Android boots, **A** FGO launches, **C** asset download
progresses, **B** title renders, **D** login reached.

## Recommendation up front

**(Recommended) Ship a portable zip first; defer installer and winget
until a signed, GUI/productized release is actually wanted.** The zip
is just the recorded ~1.2 MB release exe (`cargo build --release`; size
recorded in [development.md](development.md#build-test-run)) plus docs,
licenses and prep commands. It needs no admin rights, upgrades by extracting
over the old folder while `images/` (data disks, internal snapshots,
user splits) stays untouched, and uninstalls by deleting the folder.
Its honest costs are unsigned-exe warnings and manual prerequisite
steps that no delivery mechanism can automate anyway (below).

## Verified starting points (from this repo)

- **One exe, external prerequisites.** `cargo build --release`
  produces `zero-sail.exe` (recorded as ~1.2 MB in
  [development.md](development.md#build-test-run)). QEMU and adb are never
  bundled: `locate_qemu()` tries `ZERO_SAIL_QEMU` (legacy
  `FGO_EMU_QEMU`), PATH, then `C:\Program Files\qemu\...` on Windows;
  `locate_adb()` tries `ZERO_SAIL_ADB` (legacy `FGO_EMU_ADB`), PATH,
  then the WinGet Platform-Tools dir under
  `%LOCALAPPDATA%\Microsoft\WinGet\Packages\Google.PlatformTools*\platform-tools\`.
  See [development.md environment variables](development.md#environment-variables).
- **Guest prep is in the exe (Rust).** `zero-sail prep` (src/prep.rs)
  downloads/verifies/extracts the Android-x86 and Bliss guest images
  into `images/`; `zero-sail setup` runs it in-process (auto-accepted
  with `--yes`), so a release zip needs no Python for first-run prep.
  The formatter guest's initramfs comes from the same binary
  (`zero-sail prep linux-smoke`), see
  [guests.md](guests.md#prep-host-side-into-images).
- **`images/` paths are working-directory-relative in code.** Guest
  kernel/initrd/ISO/data-disk paths are `PathBuf::from("images/...")`
  in `src/main.rs`/`src/supervisor.rs`, not anchored to the exe's
  folder. "Beside the exe" is true only when the exe is launched with
  its own folder as the working directory. Document that (below);
  whether to later anchor paths to the exe location is an open
  decision, not assumed here.
- **Snapshots live inside the data disks.** `--snapshot-after-boot` /
  `--loadvm` use internal qcow2 `savevm` on the profile's
  `images/*-data.qcow2` (see [snapshots.md](snapshots.md)); there is no
  separate snapshot file to preserve or exclude. Completed downloads
  persist on the same DATA disk; restoring an earlier snapshot reverts
  the disk to the snapshot point
  ([user-guide §9](user-guide.md#9-stopping-cleanly-and-the-partial-download-warning)).
- **Nothing proprietary is bundled.** Guest images and the user's own
  FGO splits are user-supplied under `images/` and never committed
  ([.gitignore](../.gitignore) excludes `/images/`; policy in
  [development.md](development.md#images-policy)). FGO data must never
  be redistributed. See
  [README Non-goals](../README.md#non-goals). A local post-download
  snapshot on the user's disk is theirs, not a shipped preload.
- **Licenses cover Zero Sail code only.** Dual MIT OR Apache-2.0
  ([LICENSE-MIT](../LICENSE-MIT) / [LICENSE-APACHE](../LICENSE-APACHE);
  `Cargo.toml`); QEMU, guest images and FGO keep their own terms
  ([README License](../README.md#license)).
- **HypervisorPlatform cannot be silently automated.** Checking it
  needs an elevated PowerShell
  (`Get-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform`),
  enabling it likewise, and a reboot may be required before WHPX
  works ([user-guide](user-guide.md#hypervisorplatform-windows-whpx);
  TCG does not need the feature).

## 1. Options compared

Criteria: admin rights, upgrade path (especially `images/` survival),
uninstall cleanliness, size, signing/SmartScreen reality, and whether
the HypervisorPlatform step can be automated silently (it cannot, for
any option; it needs elevation plus a possible reboot).

| Criterion | (a) Portable zip **(recommended)** | (b) Installer (Inno Setup or NSIS; neutral) | (c) winget manifest (defer) |
|---|---|---|---|
| Admin rights | None to extract/run | Machine-wide installs usually elevate; per-user installs can avoid it but complicate layout | Install via winget; elevation depends on the underlying package type |
| Upgrade vs `images/` | Extract new zip over old folder; `images/` untouched if the user keeps it: **the safe default** | Installer must be designed to never delete/overwrite `images/`; a default-uninstall-wipes-folder behaviour would destroy data disks/snapshots/splits | Upgrades replace the package payload; same `images/`-preservation design problem as (b), plus manifest churn per version |
| Uninstall cleanliness | Delete the folder; prereqs (QEMU/adb/feature) remain as separately installed items | Cleanest registry/shortcut story, but "clean" must explicitly *exclude* `images/` or it deletes user data | winget uninstall removes the payload; again must not delete user `images/` |
| Size | ~1.2 MB exe + text docs/scripts (small); zip overhead only | Similar payload plus installer stub overhead | Same payload as (a)/(b) once hosted |
| Signing / SmartScreen | Unsigned exe: Windows may warn about an unknown publisher (SmartScreen / Mark-of-the-Web can propagate from a downloaded zip); user's existing "More info → Run anyway" path applies. No signing cost. | Installer exe is likewise unsigned unless signed; same warnings, one more unsigned binary in the chain | winget does not remove SmartScreen reality for the exe itself; signing question unchanged |
| HypervisorPlatform | Manual elevated step, documented ([user-guide](user-guide.md#hypervisorplatform-windows-whpx)) | An installer could *detect and prompt*, but enabling still needs elevation and may need a reboot; not silent | Same: winget installs the exe, it cannot silently enable a Windows feature for the user |
| User-supplied content | FGO splits + guest images still user-supplied regardless | Same | Same; winget delivers only Zero Sail; QEMU/adb/images/FGO remain separate installs (winget commands for QEMU/adb already exist in the [user-guide](user-guide.md#1-install-prerequisites)) |

Notes and honesty constraints:

- **(b) Inno Setup vs NSIS:** both are established Windows installer
  systems; this analysis stays neutral and names no versions. Choosing
  between them is an open decision (below) only if an installer is
  wanted at all. The real installer problem is not the tool, it is the
  writable-`images/` layout (next section).
- **(c) winget would take:** a hosted release asset (URL + hash) that
  future manifests point at, a published manifest (publisher, license
  MIT/Apache-2.0 for Zero Sail code only, homepage/repo links,
  version) accepted into the community winget repository, and a new
  manifest for every release thereafter. That is ongoing release
  plumbing, not a one-off. It also solves only exe delivery: the user
  must still install QEMU/adb, enable HypervisorPlatform, prep a guest
  and supply FGO splits. winget's current manifest schema/installer
  types must be checked at submission time; none are asserted here.
  **(Recommended) defer until there are stable tagged releases**
  (pre-release tags v0.1.0-pre.1 through v0.1.0-pre.4 exist; no stable tag yet;
  [CHANGELOG](../CHANGELOG.md)) and someone owns manifest upkeep.
- **Code signing, stated honestly:** avoiding unknown-publisher
  warnings requires a code-signing certificate/identity, which costs
  money and involves identity verification. No prices are stated or
  invented here; check current terms at purchase time if signing is
  ever wanted. Until then, ship unsigned and document the warning.
- **Program Files write problem (decisive against machine installs):**
  data disks, snapshots, logs, screendumps and user splits all land
  under `images/` next to where the program runs. A standard user
  cannot write there under `Program Files`, so an installer that puts
  the exe there breaks first-run creation of the data disk at best
  (elevation prompts at worst). A per-user install folder avoids
  admin but then upgrade/uninstall preservation must be engineered
  deliberately. The zip sidesteps this by living wherever the user
  extracted it.

## 2. Recommended portable-zip layout

```text
zero-sail-<version>-windows-x86_64.zip   (<version> = release tag, TBD by user)
└─ zero-sail/
   ├─ zero-sail.exe
   ├─ README.md
   ├─ LICENSE-MIT
   ├─ LICENSE-APACHE
   ├─ CHANGELOG.md
   ├─ docs/            (user-guide, guests, snapshots, troubleshooting,
   │                    faq, development, diagnostics, architecture,
   │                    compatibility, optimization, packaging; text only)
   ├─ scripts/         (legacy guest-side shell helpers: census-cap.sh,
   │                    dso-attr.sh; superseded by tools/guest-tools)
   └─ images/
      └─ README.txt    (placeholder shipped in the zip; see below)
```

- **Keep `images/` next to the exe** and tell the user to launch from
  that folder (working-directory-relative paths, above). Everything
  generated lands there: per-profile data disks (`android-data.qcow2`,
  `bliss-data.qcow2`, `bliss16-data.qcow2`, snapshots internal to
  them), serial logs, screendumps, `images/fgo-test/` outputs, and the
  user's `images/fgo/<abi>/` splits
  ([user-guide §8](user-guide.md#8-where-outputs-go)).
- **`images/README.txt` placeholder** ships with the zip (built from
  an allowlist, not from the repo's gitignored `images/`; see the
  checklist) and explains: this folder is yours; guest images are
  prepared here by `zero-sail prep` (or in-process by `zero-sail setup`);
  extract your own FGO
  splits into `images/fgo/armeabi_v7a/` or `images/fgo/arm64_v8a/`
  ([user-guide §4](user-guide.md#4-put-your-fgo-splits-in-place));
  nothing here is bundled or downloaded by Zero Sail; back up or keep
  this folder across upgrades; deleting a data disk/snapshot loses
  that guest's state.
- **Not in the zip:** `tools/pcdump` and `tools/guest-tools` (separate
  in-guest crates, not part of the main binary;
  [development.md repo layout](development.md#repo-layout)),
  any QEMU/adb binaries, any guest ISO or FGO data, and any real
  `images/` content from the build machine.
- **Documented install instruction:** "Extract to a writable folder
  you own (e.g. under your user profile), **not** `Program Files` and
  not a read-only location; run `zero-sail.exe` from inside the
  extracted folder." Then the first-run steps in
  [user-guide §1–4](user-guide.md#1-install-prerequisites).

Upgrade = extract the new zip over the old folder (or extract beside
it and move `images/` across). Uninstall = delete the folder. Prereqs
installed separately (QEMU, adb, HypervisorPlatform) are untouched by
both; say so explicitly so nobody expects the zip to remove them.

## 3. First-run wizard gaps and minimal console UX (implemented 2026-12-12 as `zero-sail setup`)

**Implemented status (2026-12-12, `src/launcher.rs` + unit tests):**
the `setup` wizard ships the proposal below in console form;
prereq checks with the install pointers (QEMU, adb; `HypervisorPlatform`
probed read-only via the CPUID hypervisor bit, because
`Get-WindowsOptionalFeature` fails unelevated; the wizard then prints
the elevated check/enable commands and the user-guide pointer),
profile-aware guest-file checks with an offer to run `zero-sail prep`
in-process (Rust; no Python), the FGO splits
check with `.xapk` extraction
guidance, and the exact next `fgo-test` command. Every step is
non-interactive via `--guest`/`--apk-dir`/`--yes` (or a non-terminal
stdin) for CI; `--memory` does not suppress prompts.
`zero-sail checkpoint save|list|restore|delete` additionally wraps the
disk-file checkpoint convention (docs/snapshots.md); not part of
this proposal. Still open from this section: the step-1
working-folder-writability preflight, a standalone `check-adb`
subcommand (setup covers adb instead), and the boot-path error hints
inside the supervisor (unchanged; `setup` prints the profile-correct
hints up front). The gaps below are kept as the record of what was
found:

Current failures are raw errors, and ordering can mislead:

- **Missing QEMU:** `boot-*` paths fail with "qemu-system-x86_64 not
  found (see `check-qemu` for install hints)". `check-qemu` itself
  already hints the qemu.org Windows download page and the
  `C:\Program Files\qemu` PATH / `ZERO_SAIL_QEMU` options
  (`src/main.rs`); the [user-guide](user-guide.md#qemu) also records
  the commonly published WinGet id `SoftwareFreedomConservancy.QEMU`
  (hedged there as "commonly published"; re-verify at doc time, do not
  treat as guaranteed). `plan` is a dry run and substitutes the bare
  binary name rather than failing.
- **Missing adb:** there is no `check-adb` subcommand in the current
  CLI ([usage.md](usage.md)). On the Android boot path a
  missing adb only produces a warning ("cannot poll boot_completed")
  and the run continues without its PASS signal
  ([user-guide §1](user-guide.md#android-platform-tools-adb)
  documents the WinGet install and the `locate_adb()` search order).
- **Missing guest images:** kernel/initrd/ISO errors name the missing
  file and a prep command. The Rust prep port made the setup hints
  profile-aware (`zero-sail prep --guest …`); the supervisor's boot
  path hints are unchanged
  ([guests.md prep](guests.md#prep-host-side-into-images)).
  The file check also runs before QEMU location on that path, so a
  missing guest can mask a missing QEMU.
- **HypervisorPlatform:** `probe` only notes the elevated check
  command when a hypervisor is already present; nothing checks the
  feature state or prints the enable command + possible reboot at the
  point of a WHPX failure ([user-guide](user-guide.md#hypervisorplatform-windows-whpx)).

**Minimal console proposal (no GUI framework now; print-and-exit v1
(recommended), automation later):** a preflight sequence in this
order. As shipped, `zero-sail setup` does not stop per step: it runs
every check, accumulates the failures, and ends by printing the next
`fgo-test` command:

1. **Working folder writable / `images/` present:** resolve where
   `images/` will be created (cwd today); if unwritable (e.g. under
   `Program Files`), say to extract to a writable folder and rerun.
2. **QEMU:** run the `check-qemu` logic; if missing, print both
   options from the user-guide;
   `winget install -e --id SoftwareFreedomConservancy.QEMU`
   (commonly published id; hedge as the user-guide does) or
   <https://www.qemu.org/download/> + add
   `C:\Program Files\qemu` to PATH or set `ZERO_SAIL_QEMU`.
3. **adb:** locate via `ZERO_SAIL_ADB`/PATH/WinGet dir; if missing,
   print `winget install --id Google.PlatformTools -e` (rather than
   booting without a PASS signal).
4. **HypervisorPlatform (Windows, WHPX only; skip for TCG):** print
   the elevated check, and if disabled the elevated enable command
   from the user-guide, with "this may need a reboot before WHPX
   works; reboot, then rerun". Never attempt silent elevation.
5. **Guest profile files:** for the selected profile, list each
   missing kernel/initrd/ISO with its *profile-correct* prep command
   (`zero-sail prep --guest android-x86|bliss|bliss16`), and offer to
   run it in-process (Rust; no Python needed).
6. **FGO splits:** if the apk dir has no splits, print where to
   extract *your own* splits. `setup` defaults `--apk-dir` to
   `images/fgo/arm64_v8a` for every guest; `fgo-test` defaults to
   `images/fgo/armeabi_v7a`. Never download splits.
7. **Go:** print the exact next `fgo-test` command and the rank-scale
   pointer (S boot / A launch / C download / B title / D login).

## 4. Release checklist (for the first stable tagged release)

Pre-release tags v0.1.0-pre.1 through v0.1.0-pre.4 exist; no stable tagged release
yet and the (stable) release process is TBD
([CHANGELOG](../CHANGELOG.md)); this is the proposed process, with
version/date filled in by the user at release time (none invented
here).

> [!CAUTION]
> Preserve `images/` through every upgrade and uninstall. It holds data
> disks, internal snapshots and user FGO splits. Never delete it to clean
> up an install, and never zip the working tree recursively. Stage only
> the allowlist layout from §2.

1. **Version hygiene:** decide the version; bump `version` in
   `Cargo.toml` (currently `0.1.0-pre.4`, the source of truth) to match; move CHANGELOG
   `Unreleased` entries under a new version heading (user supplies
   the date); confirm the README status/packaging notes still match.
2. **Tests + build:** `cargo test`, then `cargo build --release`
   ([development.md](development.md#build-test-run)). Do not build
   while a live guest run occupies the machine/target dir (isolated
   `CARGO_TARGET_DIR` tip in [development.md](development.md#build-test-run)).
3. **Smoke matrix (record results; skip unavailable legs honestly):**
   no-guest first; `probe`, `check-qemu`, `plan`, `smoke`; then, if
   a guest is prepared on the release machine, `boot-android`
   (optionally from a snapshot if one exists for the exact
   accel/cpu/smp/memory tuple; snapshot restore is measured much
   faster than cold boot on Bliss 16/TCG, [snapshots.md](snapshots.md)).
   A TCG cold boot is slow (historical measurement ~3 min to `boot_completed=1`,
15 s poll, on
   Bliss 16; see
   [user-guide §7](user-guide.md#7-how-long-things-take-measured-not-promised)).
  Budget for it, don't promise WHPX timings that aren't recorded.
4. **Stage from an allowlist:** copy only the §2 layout into a fresh
   staging folder. Verify `LICENSE-MIT`/`LICENSE-APACHE` are inside;
   verify `scripts/` present; verify the only file under staged
   `images/` is the placeholder `README.txt`.
5. **Keep real `images/` out:** `/images/` is gitignored
   ([.gitignore](../.gitignore),
   [development.md images policy](development.md#images-policy));
   confirm with `git status --porcelain` (nothing under `images/`
   tracked/staged) and by listing the staged folder/zip contents
   before publishing. Never zip the working tree recursively.
6. **Zip + checksum:** create `zero-sail-<version>-windows-x86_64.zip`,
   compute its SHA-256, and publish the checksum alongside it.
7. **GitHub Release:** tag matching the version, attach the zip +
   checksum, release notes linking the CHANGELOG version section.
   No FGO data, guest images, QEMU or adb binaries in the asset.
8. **Fresh-folder verification:** unzip into a clean writable folder
   on a machine without dev env overrides, run from that folder:
   `probe`, `check-qemu`, `plan`, then `boot-android` if a guest is
   prepared (expect **Rank S**). Confirm `images/` was created next
   to the exe (cwd = extracted folder).
9. **Upgrade/uninstall spot-check:** extract the *next* zip over the
   folder with an existing `images/` and confirm data disk/snapshot
   survive; delete the folder and confirm nothing else is required
   to "uninstall" Zero Sail itself.

## 5. Open decisions for the user

Each with the recommendation marked; nothing below is decided by this
document.

- **Installer vs portable zip**: **(recommended) portable zip now**;
  installer only with a signing/productization decision (§1).
- **Code signing**: **(recommended) ship unsigned for the prototype**
  and document the unknown-publisher warning; revisit if the audience
  grows. Cost/identity terms to be checked at purchase time, not
  estimated here.
- **First-run UX: GUI vs console picker**: **(recommended) console
  preflight (§3) first** (print-and-exit); GUI shell only later, if
  prep-script automation and profile/split pickers justify it. The
  splits-picker form (file picker vs drag-and-drop vs manual folder)
  is part of this decision ([README Packaging](../docs/packaging.md)).
  *Status: the console wizard (§3) has shipped; `zero-sail setup`
  prompts for profile/splits on a terminal and takes `--guest`/
  `--apk-dir` flags otherwise; GUI shells now exist too (`play` TUI
  and the egui `gui` window, sharing one settings file; see
  [launcher.md](launcher.md)), though neither replaces the wizard's
  first-run checks.*
- **App icon**: **(recommended) defer**; a console zip works without
  one. If wanted later, embedding an icon is a build-time change, not
  a zip-layout change.
- **`images/` anchoring: cwd-relative (today) vs exe-relative**;
  **(recommended) decide before any installer/winget work**; until
  then document "run from the extracted folder". Exe-anchoring is a
  code change, out of scope for packaging docs.
- **Prep automation** (exe preparing guest images): **(recommended)
  print the exact command and exit for v1**; automation later if the
  console wizard earns it.
  *Status: shipped beyond v1 and now in Rust; `zero-sail prep`
  (src/prep.rs) handles Android-x86/Bliss guest prep, the formatter
  guest (`prep linux-smoke`) and `prep strace-guest`; `setup` offers to
  run it in-process and `--yes` auto-accepts. No Python is needed.*
- **winget submission**: **(recommended) defer** until stable tagged
  releases exist and a maintainer owns per-version manifest upkeep
  (§1c; pre-release tags already exist).

## 6. Self-update (MVP implemented 2026-12-12)

`zero-sail update` updates the portable exe from the repo's GitHub
releases (`Benthic-Systems/ZEROSAIL`), so a zip release can be upgraded
without re-downloading by hand:

- `zero-sail update --check` prints the current and latest versions
  plus the asset names. Exit code 0 means up to date, **1 means an
  update is available** (documented; it is not an error).
- `zero-sail update` downloads `zerosail-<ver>-windows-x86_64.zip` (or
  the legacy `zero-sail-<ver>-windows-x86_64.zip`; the canonical name is
  preferred when a release publishes both, and `SHA256SUMS.txt` lists
  both) plus `SHA256SUMS.txt`, verifies the zip's SHA-256 against the
  sums file, extracts `zerosail.exe` (or the legacy `zero-sail.exe`),
  and swaps it in: the running exe is renamed to `<name>.old`, the new
  exe takes its place.
- Pre-releases are included by default (the project has no stable
  release yet); `--skip-prerelease` ignores them.
- **Relaunch choice:** the command never spawns the new exe itself. It
  exits and prints "relaunch zero-sail"; the next start uses the new
  binary, and the old one stays at `zero-sail.exe.old` (replaced on the
  next update). This avoids handing a fresh process the old one's GUI,
  QEMU child or adb state.
- The swap is Windows-only (`--check` works everywhere). Writes are
  limited to the install directory (staged exe + `.old` backup) and
  downloads stay in memory; a checksum mismatch aborts before anything
  on disk is touched. The install directory must be writable.
- `zero-sail gui` runs the check on startup in the background and shows
  an "Update available: vX -> vY" banner with an Update button.

The flow is tested without network access: `src/update.rs` puts the
release source behind a trait, and unit tests inject release JSON, build
in-memory zip/sums fixtures, and swap fake exes in a temp directory.
The real exe is never overwritten in tests.

### Release signing (minisign over `SHA256SUMS.txt`)

Checksums detect corruption, not forgery: sums and zip come from the
same release, so whoever can replace the assets can replace both
coherently. The updater therefore also verifies a detached Ed25519
minisign signature; asset `SHA256SUMS.txt.minisig` over the exact
`SHA256SUMS.txt` bytes; against public keys pinned in the binary
(`PINNED_PUBLIC_KEYS` in `src/signing.rs`: current key, then reserve
key), before the sums are trusted. Plain manual zip installs are
unaffected.

- **Placeholder phase (current code).** Both pins hold the empty-string
  placeholder sentinel, so the updater reports "not-configured",
  warns, and proceeds checksum-only exactly as before. Unsigned
  releases keep working; this phase exists so the verifier can ship
  and be exercised before any real key exists.
- **Pinned phase (transition release).** Once the ceremony below has
  replaced both placeholders with real base64 public keys, verification
  is fail-closed with no bypass: missing signature (`missing-sig`),
  malformed/non-verifying signature (`bad-sig`) and signature by an
  unpinned key (`wrong-key`) all refuse the update before anything is
  extracted. Honest bootstrap limit: binaries built in the placeholder
  phase cannot verify the first signed release either; publish that
  release's hashes/keys out-of-band (§5.4 of the signing research) so
  manual downloaders can verify it themselves. There is deliberately
  no `--insecure`/env override in either phase.
- **Ceremony (maintainer-run, offline; not done by this change; no
  real keys are generated here).** On a clean, fully updated machine:
  build `tools/release-sign`, run `keygen` (prompts for a
  password-manager-generated password; the secret key is stored
  password-encrypted, 0600 on Unix) and `keygen --reserve` for the
  second key; back both secret keys up encrypted in two separate
  places and never commit/share them. Paste the two printed `pin:`
  base64 values into `PINNED_PUBLIC_KEYS` for the transition release.
  Per release, after the workflow's sums job publishes
  `SHA256SUMS.txt`: download that exact file, run
  `release-sign sign SHA256SUMS.txt` locally (password prompt), and
  upload the resulting `SHA256SUMS.txt.minisig`
  (`gh release upload <tag> SHA256SUMS.txt.minisig`). If the sums are
  ever regenerated, re-sign. Full details:
  [`tools/release-sign/README.md`](../tools/release-sign/README.md).
- **CI never signs.** The release workflow holds no key or secret; its
  final sums job only *reports* whether a `.minisig` asset exists for
  the tag (info step, never fails the release), because the signature
  is uploaded manually after the build.

## See also

- [README Packaging](../docs/packaging.md) and
  [user guide](user-guide.md); first-run steps this packaging must not
  duplicate inaccurately.
- [Development](development.md); build/test commands, environment
  variables, `images/` policy.
- [Guests](guests.md); profiles, prep commands, per-profile paths.
- [Snapshots](snapshots.md); what lives inside the data disks.
- [CHANGELOG](../CHANGELOG.md); Unreleased log; release process TBD.
