# Bliss 15 ARM32 experiments

## Current understanding

- The 1.37 GB download completes (Rank C+), then title load crashes
  deterministically on the graphics thread (Rank B− attempted: title loading
  reached, title never rendered).
- The crash is 32-bit virtual-address exhaustion: VmSize 3.65 GiB of the 4 GiB
  space, RSS 2.0 GiB; `malloc(16777240) failed` → `std::bad_alloc`. It is
  independent of guest RAM (6/8/10 GiB).
- R4a (`--smp 2`), R4c (low-RAM cmdline), R5 (low-RAM initrd) and R6
  (screen-quality launch args) left the VA wall unchanged. The job-worker canary
  halved the post-download VA burst but created no headroom.
- Job-worker canary / R7 is **NOT TESTED** beyond that single canary observation
  (no further run, paused 2026-12-13). The heapsize discriminator and `256m`
  variant are **NOT TESTED**. `HWC=drmfb GRALLOC=gbm` was discarded.

Entries are in source order; all dated entries are 2026-12-11 unless noted.

<a id="va-exhaustion-title-load-crash"></a>

### Download complete, title load crashes (VA exhaustion)

- **Question:** Why does Bliss 15 ARM32 crash while loading the title after the
  data update completes?
- **Setup:** Bliss 15 (Android 12) ARM32, Houdini in-system; guest RAM 6/8/10
  GiB; normal flow disclaimer → data-update prompt → 1.37 GB download → title
  screen.
- **Result:** Here Houdini ships in-system and the stall above disappears:
  disclaimer → data-update prompt → **1.37 GB download completes (Rank C+)** → a
  deterministic crash while loading the title screen on the graphics thread
  (Rank B− attempted: title loading reached, title never rendered).

  - `malloc(16777240) failed` → `std::bad_alloc` (one signature; an alternate
    was a null deref in `libhoudini.so`), independent of guest RAM (6/8/10 GiB).
  - An adb-root `/proc` capture at the crash window confirms **32-bit VA
    exhaustion**: VmSize 3.65 GiB of the 4 GiB space; RSS 2.0 GiB.
- **Evidence:** [results.md, Bliss 15 ARM32](../results.md#bliss-15--download-completes-title-load-crashes-arm32),
  original lines 68-79; [troubleshooting.md VA signature](../troubleshooting.md#32-bit-va-exhaustion-signature-malloc16777240),
  original lines 128-147.
- **Conclusion:** confirmed (32-bit VA exhaustion, not RAM size).
- **Next step:** TODO. Work paused 2026-12-13.

### VA exhaustion signature (verbatim record)

- **Question:** What exact signatures identify the 32-bit VA wall?
- **Setup:** Harness smaps captures at 45 s / drive / late points; UnityGfxDeviceW
  title-load crash window.
- **Result:** - **Signature (two observed forms, same wall):**
  `malloc(16777240) failed` → `std::bad_alloc` (fallback signature previously
  recorded as a null deref in `libhoudini.so`), **and** SIGSEGV (SEGV_ACCERR,
  fault addr 0x35e0838) in `/system/vendor/lib/libhoudini.so` on UnityGfxDeviceW
  with malloc/bad_alloc count = 0, while loading the title screen. - **Cause:**
  32-bit virtual-address exhaustion; a `/proc` capture at the crash window
  showed VmSize 3.65 GiB of the 4 GiB VA space (README). It reproduced
  independent of guest RAM (6/8/10 GiB), so more `-memory` is not a fix.
  `--smp 2` does not move VA either (Bliss 15 experiment 2026-12-11,
  smp2/qemu64/8192/q35/whpx, rounds 4, `images/fgo-test-R4a-smp2/`: died 20:32:13
  after disclaimer → CONNECTING → SERVANT LOADING tip; VmSize 45 s 3,319,720 kB
  → drive1 3,521,592 kB → drive2 3,870,232 kB = 3.691 GiB ≈ baseline, Δ≈0;
  Threads 116 → 107 → 106; title never rendered; supervisor **NOT LAUNCHED**);
  smp ruled out as a VA lever. - **Diagnostic:** The harness's smaps captures
  (below) record VmSize/RSS at 45 s / drive / late points, which is how this was
  confirmed.
- **Evidence:** troubleshooting.md original lines 128-147.
- **Conclusion:** confirmed; ruled out (`-memory`, `--smp 2` as VA levers).
- **Next step:** TODO. No VA-headroom lever recorded.

<a id="r4a-r4c-r5-r6"></a>

### R4a / R4c / R5 / R6: low-RAM and quality levers

- **Question:** Do SMP, low-RAM properties or screen-quality args create VA
  headroom for ARM32 title load?
- **Setup:** R4a `--smp 2` (smp2/qemu64/8192/q35/whpx, rounds 4,
  `images/fgo-test-R4a-smp2/`); R4c low-RAM cmdline props; R5 initrd prop
  injection; R6 screen-quality launch args.
- **Result:** - **`--smp 2`** (R4a), **low-RAM cmdline** (R4c), **low-RAM initrd**
  (R5) and the **screen-quality launch args** (R6) were all ruled out or
  uninterpretable; each left the VA wall unchanged.

  - **Low-RAM follow-ups:** cmdline props ruled out 2026-12-11 (R4c, see the
    README Bliss 15 section). Initrd prop injection (R5, same day) **FAILED,
    ruled out**: `ro.config.low_ram=true` landed live via outer-init bind-mounts
    of build.prop copies, yet the title-load abort was identical
    (`malloc(16777240)` → `bad_alloc`, VmSize 45 s 3,978,444 kB). Low-RAM mode
    is not a VA lever here; the patched-ISO variant of the same prop is
    redundant.
- **Evidence:** [results.md](../results.md#bliss-15--download-completes-title-load-crashes-arm32),
  original lines 80-84; troubleshooting.md original lines 139-154. R4a numbers:
  died 20:32:13; VmSize 45 s 3,319,720 kB → drive1 3,521,592 kB → drive2
  3,870,232 kB = 3.691 GiB ≈ baseline, Δ≈0; Threads 116 → 107 → 106; title
  never rendered; supervisor **NOT LAUNCHED**. R5: VmSize 45 s 3,978,444 kB.
- **Conclusion:** ruled out (all four arms); no VA headroom.
- **Next step:** TODO. Work paused 2026-12-13.

<a id="job-worker-canary-r7"></a>

### Job-worker canary / R7

- **Question:** Does reducing Unity job workers create VA headroom before title
  load?
- **Setup:** `-job-worker-count 0`, parsed live on the Bliss 15 ARM32 route.
- **Result:** **Job-worker canary:** `-job-worker-count 0` was parsed live and
  halved the post-download VA burst, but did not create headroom (already in the
  fatal envelope). No further run was attempted (work paused 2026-12-13).
- **Evidence:** results.md original lines 85-87.
- **Conclusion:** inconclusive as a fix; ruled out as headroom creator.
- **Next step:** **NOT TESTED**: R7 was not run (main = no further run; paused
  2026-12-13). No further run was attempted; TODO only if work resumes.

<a id="drmfb-gbm-discarded"></a>

### `HWC=drmfb GRALLOC=gbm` discarded

- **Question:** Is `HWC=drmfb GRALLOC=gbm` a viable low-VA graphics profile on
  Bliss 15?
- **Setup:** candidate low-VA graphics profile on Bliss 15, QEMU std-VGA.
- **Result:** **`HWC=drmfb GRALLOC=gbm` on Bliss 15** (candidate low-VA graphics
  profile): the guest never reaches `boot_completed`. Graphics init wedges with
  no usable DRM device on QEMU std-VGA. Not viable.
- **Evidence:** [results.md, Attempted and discarded](../results.md#attempted-and-discarded),
  original lines 139-143.
- **Conclusion:** ruled out (not viable).
- **Next step:** TODO. Do not retry; work paused 2026-12-13.

<a id="heapsize-discriminator"></a>

### Heapsize (L1) discriminator: NOT TESTED

- **Question:** Does `dalvik.vm.heapsize` explain the VA wall?
- **Setup:** the dalvik main-space region (393,216 kB VMA = 2×192 MiB) tracks
  `dalvik.vm.heapsize`, but that implied effective capacity mismatches the vendor
  `heapsize=512m` prop. A `256m` variant was built temp-only (initrd sha256
  `72e33e94…2093aa`).
- **Result:** **Heapsize (L1) retired (discriminator never run):** the dalvik
  main-space region (393,216 kB VMA = 2×192 MiB) tracks `dalvik.vm.heapsize`,
  but that implied effective capacity mismatches the vendor `heapsize=512m`
  prop. The discriminator boot (`getprop dalvik.vm.heapsize` +
  `/data/local.prop`) was never run (work paused 2026-12-13); a `256m` variant
  was built temp-only (initrd sha256 `72e33e94…2093aa`) and **NOT** live-tested.
- **Evidence:** troubleshooting.md original lines 155-166. Source caution:
  `> [!CAUTION] The heapsize discriminator was never run and the \`256m\` variant
  > was never live-tested. Work was paused on 2026-12-13. Do not treat heapsize
  > tuning as a verified fix.`
- **Conclusion:** inconclusive; **NOT TESTED**, not a verified fix.
- **Next step:** TODO. No further run while work is paused.
