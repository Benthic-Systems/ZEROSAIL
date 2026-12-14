# Android-x86 9 experiments

## Current understanding

- The 0-byte `/system/lib/libhoudini.so` placeholder in the ISO is fixed by
  pushing `houdini9_y.sfs` (Houdini 9 loads, `Found /system/lib/libhoudini.so
  version 3`), but the post-disclaimer stall persists.
- The stall (black screen at ~90 s for ≥12 min) is a local wait most consistent
  with a Houdini 9 translator incompatibility, not a network problem: zero game
  network syscalls in a 30 s filtered strace, 103 threads traced.
- The `+AVX` variant was never run (work paused 2026-12-13): **NOT TESTED**.
- The Houdini 12 transplant was root-caused to a mangled ZipArchive symbol
  cluster; `fix1` changed the crash signature (proven live), while `fix2` and
  `fix2diag` were built but never live-tested: **NOT TESTED**.

Entries are in source-document order; the exact chronological order of the
transplant sub-variants is not verifiable from the source beyond the dated
2026-12-11 entries.

<a id="houdini-9-placeholder-fix"></a>

### Houdini 9 placeholder fix

- **Question:** Does Houdini 9 load on Android-x86 9, whose ISO ships a
  placeholder?
- **Setup:** ISO ships a 0-byte `/system/lib/libhoudini.so` placeholder;
  `zero-sail prep --guest android-x86` fetches `houdini9_y.sfs` and the harness
  pushes it into the guest.
- **Result:** Houdini 9 loads (`Found /system/lib/libhoudini.so version 3`).
- **Evidence:** [results.md, Blockers fixed](../results.md#blockers-fixed-along-the-way),
  original lines 28-32.
- **Conclusion:** confirmed (blocker fixed for Houdini 9 loading; it does not
  fix the stall below).
- **Next step:** TODO. Work paused 2026-12-13.

<a id="post-disclaimer-stall"></a>

### Post-disclaimer stall (Houdini 9)

- **Question:** Why does the game stop advancing after the disclaimer on
  Android-x86 9?
- **Setup:** Disclaimer → black screen at ~90 s, persisting ≥12 min; taps reach
  the game. Evidence collected: all-thread strace (103 threads), `/proc`
  snapshots, the SEIZE-based PC/stack sampler (`tools/pcdump`), a network-filtered
  strace, and a retest with enriched SSE.
- **Result (verbatim from source):** Disclaimer → black screen at ~90 s,
  persisting ≥12 min; taps reach the game but it never advances. Evidence
  (Houdini 9): all-thread strace (103 threads), `/proc` snapshots and the
  SEIZE-based PC/stack sampler (`tools/pcdump`) show UnityMain phasic (early
  samples in Houdini's translation cache, later futex-parked) with
  Loading/CRI workers parked; a network-filtered strace shows **zero game**
  network syscalls while UnityChoreographer `recvfrom`s the vsync pipe every
  ~16.6 ms; `/proc/io` `read_bytes` is unchanged between snapshots while
  `files/data` is empty. Retest with enriched SSE gave an identical stall, so
  SSE-only CPUID gating is ruled out (the `+AVX` variant was never run (work
  paused 2026-12-13).). Conclusion: a local wait, most consistent with an
  async-load completion signal lost under Houdini 9 vs Unity 6000.0.68f1: a
  translator incompatibility, not a network problem. The Houdini 12 transplant
  along the way was root-caused to a mangled zip-archive symbol cluster (a fix
  changed the crash signature); full chronology in
  [troubleshooting](../troubleshooting.md).
- **Evidence:** Source callout: `> [!CAUTION] Work paused 2026-12-13. The
  > \`+AVX\` variant was never run, so SSE-only CPUID gating was ruled out on
  > enriched SSE evidence alone.` Also
  [troubleshooting.md, stall signature](../troubleshooting.md#android-x86-houdini-stall-signature-zero-syscalls),
  original lines 168-185.
- **Conclusion:** ruled out (network problem, SSE-only CPUID gating); confirmed
  local-wait/translator-incompatibility reading. The `+AVX` variant is
  **NOT TESTED** (main = never run / closed).
- **Next step:** TODO. No further run; work paused 2026-12-13.

### Stall signature: zero syscalls (verbatim record)

- **Question:** What diagnostic signature identifies the Android-x86 Houdini
  stall?
- **Setup:** 30 s network-filtered strace (`-e trace=network`), `/proc/<pid>/io`
  at stall snapshots, guest-shell DNS/connect/TLS check.
- **Result:** - **Signature:** Disclaimer → black screen at ~90 s, persisting
  ≥12 min; taps reach the game but it never advances. UnityMain is phasic, not
  continuously spinning: early samples spin in Houdini's translation cache
  (`libtcb`) while Loading/CRI workers are futex-parked; a later snapshot shows
  UnityMain itself futex-parked, with modest utime growth across drive+late. The
  30 s network-filtered strace (`-e trace=network`) shows **zero game network
  syscalls** (UnityChoreographer `recvfrom` on the vsync pipe every ~16.6 ms
  throughout; vsync plumbing alive); zero file reads is separate evidence, not
  that trace (`/proc/<pid>/io` `read_bytes` unchanged between stall snapshots,
  56,090,624 both; `files/data` empty), even though guest-shell DNS/connect/TLS
  works fine.
- **Evidence:** - **Cause (README conclusion):** A local wait, most consistent
  with an async-load completion signal lost under Houdini 9 vs the game's Unity
  version; a translator incompatibility, not a network problem. - **Fix:** No
  fix is recorded in README. Do not chase DNS/network first; classify with the
  diagnostics below and see the [README stall section](../../README.md#phase-4-results-so-far). Source:
  troubleshooting.md lines 168-185.
- **Conclusion:** confirmed (signature), no fix recorded.
- **Next step:** TODO. Do not chase DNS/network first.

<a id="houdini-12-transplant"></a>

### Houdini 12 transplant: ABI failure and root cause

- **Question:** Can Houdini 12 replace Houdini 9 on Android-x86 9, and what
  causes the transplant to fail?
- **Setup:** Houdini 12 canonical patched sfs mounts (`loop4` on
  `/system/lib/arm`, `/system/lib/libhoudini.so` 5,832,600 B bind-mounted);
  fresh data disk per variant because `enable_nativebridge` short-circuits on an
  existing `/system/lib/libhoudini.so` and never remounts.
- **Result:** - **Signature:** `libnb` `dlopen` fast-fails: `cannot locate
  symbol "android_set_application_target_sdk_version"` referenced by libhoudini;
  `Native bridge is enabled but callbacks not found`;
  `init.svc.nativebridge=stopped`. FGO process stays foreground on an identical
  black frame. - **Cause:** version binding, not absence. ELF audit of the
  patched libhoudini shows 13 UND symbols; all exist in A9 `libdl.so` by name,
  but three (`android_set_application_target_sdk_version`,
  `android_update_LD_LIBRARY_PATH` as `LIBDL_ANDROID`;
  `android_get_application_target_sdk_version` as `LIBC_N`) are defined
  `@@LIBC_PLATFORM` in A9 libdl. Bionic requires an exact versym match with no
  fallback. Houdini 9 tags the same functions `LIBC_PLATFORM`, which is why
  stock works. Mount/sfs plumbing is not the blocker.
- **Evidence:** - **Fix candidate:** `patched+versym` variant; rewrite the three
  `.gnu.version` entries to Houdini 12's own `LIBC_PLATFORM` verneed index (3
  diff bytes; libhoudini sha256 `33172989…`), rebuilt as canonical sfs (sha256
  `19e2f629…`). A stub-`libx.so` variant (versions
  `LIBDL_ANDROID`+`LIBC_N`) is built as fallback. Fresh data disk per variant:
  `enable_nativebridge` short-circuits on an existing
  `/system/lib/libhoudini.so` and never remounts. - **Status (updated
  2026-12-11, versym live test):** dlopen fixed; `Found /system/lib/libhoudini.so
  version 6` + `Initialize library (version: 12.0.0a_y.38818.m RELEASE)...
  successfully`. FGO spawns and Java/Firebase initializes, then main thread
  SIGSEGV (SEGV_MAPERR, fault addr 0x0, `eip=0x0`, single-frame backtrace) ~230
  ms later at first ARM native load; deterministic on every spawn; no
  `Expected CPU feature` lines. (The run's supervisor "OK: Rank A" verdict was
  a heuristic artifact; foreground was the Application Error dialog; the game
  crashed.)

  - **Extras variant tested 2026-12-11: FAILED, identical crash** (`Found version
    6` → tombstone ~90 ms after spawn); seeding Houdini 9
    `tcbxa/tcbxs/xstdata` does not fix it; tcbx absence ruled out.
  - **ELF analysis** pinpointed unchecked `dlsym(RTLD_DEFAULT,
    "__loader_shared_globals")` + `call eax` sites inside libhoudini (symbol
    absent from A9's linker; 6 sites).
  - **P1 diagnostic** (one site patched `call eax`→`xor eax,eax`): crash
    **unchanged** (fault 0x0, eip 0x0).
  - **P1-all tested 2026-12-11 evening (all six sites patched): crash
    UNCHANGED (`eip=0`); the `__loader_shared_globals` dlsym theory is RULED
    OUT as the executing null call.**
  - **Shim `libx.so`** (exporting `__loader_shared_globals` → zeroed buffer): v1
    (sfs-root placement) failed placement; dlopen `library "libx.so" not
    found`. v2 (initrd RW-loop/overlay placeholder + post-fs bind) placement
    VERIFIED (`/system/lib/libx.so` bound, 4,528 B; `Found version 6`;
    `Initialize ... successfully`); crash STILL identical (`eip=0`, ~140 ms
    after `nbitf: getVendorNamespace()`). The globals theory is dead both ways
    (patched out at all six sites, and supplied by the shim).
  - **Direct-load (DL) tested:** initrd bind of Houdini 12 over `libnb.so`
    pre-zygote (bind verified, 5,832,600 B); ART accepted the v6 table (no clean
    reject), FGO crashed IDENTICALLY (`eip=0`). **Mediation exonerated:** the
    fault is inside Houdini 12's first-load path regardless of loader. Bliss 12
    has no libnb (direct-load era); post-boot bind-mounts cannot reach zygote
    (`CLONE_NEWNS`); pre-zygote initrd binds are the feasible placement channel
    for shim/direct variants (now proven live for both).
  - **Analyst trace 2026-12-11; root cause: ZipArchive `OpenArchiveFd` cluster
    (Houdini 12 dlsym).** Three init clusters (`0x2b71ec` / `0x2b747c` /
    `0x2b75b5`) `dlopen("libziparchive.so")` and `dlsym` six **A12-mangled**
    symbols into globals `0x6fff88…0x6fff9c` (`OpenArchiveFd`, `CloseArchive`,
    `FindEntry`, `StartIteration`, `Next`, `EndIteration`), then set ready flag
    `0x6fffa0 = 1` if **any one** resolves. A9 `libziparchive.so` exports only
    `_Z12EndIterationPv` under its A12 name; the other five are absent (A9
    exports the older `PPv`/`Pv`/`RK9ZipString` forms), so ready=1 with
    `OpenArchiveFd` NULL (`0x6fff88`). The first apk zip open then calls through
    null, unchecked: site B `0x2b7386` (`call *%eax`, helper `0x2b7300`; best
    tombstone match, `eax=0`), C `0x2b6c38`, A `0x2b6fca`; same pointer, same
    bug; which fires first for FGO is UNKNOWN (path-form dependent).
    - **Why P1-all / SHIM / DL were all unchanged:** zip extraction happens
      *before* guest ELF mapping/registration, so the shared-globals getter is
      never reached; those negatives are explained, not new mysteries.
    - The same trace also kills the old prime suspects: A9 `libnativeloader`
      **does** call `+0x38` (`LoadLibraryExt`) on the bridge path and the
      TCB-init gate **is** set by once-init before guest load; the gate/+0x38
      theory is dead; the `getVendorNamespace()` NULL return is tolerated on
      both link paths; the vendor-ns theory is dead.
    - The six shared-globals sites remain a *latent* second bug (predicted fault
      `0x420`), still behind the new `die()` trigger below.
  - **Fix1 built:** in-place patch of `libhoudini-versym.so` only (241 B); five
    symbol strings renamed to A9 names (`EndIteration` already identical),
    FindEntry ABI conversion at the B/C sites, StartIteration prefix-null
    pushes in A, C offset loads dispatched to the A9 ZipEntry offset; output
    `libhoudini-versym-fix1.so` sha256 `03313d99…5703f20f`, sfs
    `candid-canonical-versym-fix1.sfs` (48,119,808 B, sha256
    `9e82687f26ed…9aeb832`), extraction-verified (343 files).
  - **Fix1 live-tested 2026-12-11 21:38 (`images/fgo-test-transplant10-fix1/`);
    crash CHANGED, zip fix proven:** `Initialize … successfully`
    21:38:21.836 → `nbitf: getVendorNamespace()` 21:38:21.862 → five
    `Expected CPU feature … is not supported` lines 21:38:21.914 → `Fatal
    signal 11 (SIGSEGV), code 2 (SEGV_ACCERR), fault addr 0xdead0000 in tid
    4959` (main thread) 21:38:22.237, `#00 pc 0026671a
    /system/lib/libhoudini.so`; ~400 ms after Initialize, and a later stage
    than the pre-fix1 `eip=0` death. `0x26671a` is the deliberate poison write
    inside Houdini's universal fatal routine `die()` at `0x2666b0` (`mov byte
    ptr [0xdead0000],0x61`): some checked operation failed upstream in
    first-guest-load and Houdini entered its fatal routine. The tombstone names
    the messenger, not the failing check; no `Fatal error (ID:…)` line appears
    in the fix1 logcat.
  - **The fix2 identified-caller patch** (name the caller from the existing
    tombstone stack, then apply one targeted bail): name the caller from the
    existing tombstone stack (return word at `[esp+0x2c]`), then apply that one
    targeted bail. Built temp-only and extraction-verified but **NOT
    live-tested** (see Next step below).
- **Conclusion:** ruled out (version-tag/versym mismatch as the sole blocker;
  zip fix changed the signature); confirmed root cause of the pre-fix1 NULL
  crash is the ZipArchive symbol cluster. Fix1 is the zip change proven live.
- **Next step:** **NOT TESTED** for the two remaining variants: the `fix2diag`
  (1-byte die-entry return at `0x2666b0`, diagnostic: segv→hang at the fatal
  caller; sfs sha256
  `97e5f96e980481cc4b5c632f95151efeeef04eb901d570c318b01ce1afc99099`) and
  `fix2` globals combo (fix1 + P1-all + 20 deref defaults; sfs sha256
  `ddb4e51c92ec1a9858a8f6e6375d9305a2880e62008e2f871fd61a02dad6f835`) were
  built temp-only and extraction-verified but **NOT live-tested**; retired at
  the 2026-12-13 pause, predicted unchanged on the current signature, since
  the trigger fires before any globals consumer is reached. TODO:
  no further action while work is paused. Source: troubleshooting.md lines
  187-321; recorded here as untested leads only. Fix1 is the zip change that was
  proven live.
- **See also:** the Android-x86 post-disclaimer stall in
  [results.md](../results.md#android-x86-9--post-disclaimer-stall)
  (Transplant 2).
