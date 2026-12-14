# Serein and FGO performance research: summary of 2026-12-13

> [!NOTE]
> This report summarizes a full day of local research into whether the
> external Serein ARM64 translator can run Fate/Grand Order (FGO) at a stable
> 30 FPS on this machine. It is a research record only. No Serein code was
> integrated into Zero Sail, and the Serein work stayed in a separate
> GPL-3.0 tree throughout, which keeps the licensing boundary clean
> (Zero Sail is MIT/Apache-2.0).

## TL;DR

> [!IMPORTANT]
> **Stable 30 FPS was not reached.** The best measured animation p90 in this
> work is about 50.0 ms, against a requirement of 33.3 ms or less. One
> targeted translator optimization (templates for integer pairwise min/max)
> was a large win in an isolated host microbenchmark (53x to 75x faster per
> instruction) and passed all correctness gates, but produced **no measurable
> change** in FGO animation frame intervals. That optimization path is now
> stopped.

## 1. Starting point and goal

The production target used throughout the day:

- **Requirement:** animation-only `frameReady` p90 at or below **33.3 ms**,
  confirmed across repeated marked animations.
- **Zero Sail baseline to beat:** clean animation p90 **60.2 ms**, whole
  window median 34.24 ms, production frame time about 34 ms. Repository
  score at the time: 45/100, estimated probability of stable 30 FPS about
  12% (range 6% to 25%).
- **Measurement method:** `frameReady` values from
  `dumpsys SurfaceFlinger --latency` on the FGO `SurfaceView` layer,
  deduplicated by the third timestamp column, with ready-to-ready deltas.
  Animation windows were marked with host-UTC tap stamps around a real
  attack animation in the tutorial battle.

Paths that had already been closed before this work, and were not reopened:

- Digitalis Stage 1: NO-GO (hard blockers, stopped before build or boot).
- `libndk_translation` replacement and Houdini blob swaps: closed.
- Standalone QEMU/WHPX stable 30 FPS: closed.

The open question for the day was narrow: can the external Serein translator,
running in a separate Android 11 emulator, get FGO animation p90 to 33.3 ms
or below?

## 2. Serein on a separate AVD: works, but too slow (FAIL)

### Setup

- Existing Android 11 AVD (`android11`, API 30, google_apis x86_64) on this
  machine, booted detached with `-gpu host`, `GALLIUM_DRIVER=d3d12`, and CPU
  flags `+fma,+avx2,+bmi1,+bmi2`.
- Serein pinned at commit `62612ea`. Host build passed (39/39 tests) and the
  device build passed (197/197 steps) before any game work.
- FGO 2.141.1 (versionCode 506) installed from the user's local files, with
  its first-run data download completed locally. Game files were never copied
  into any repository.

### Result

| Window | Frames | Median | p90 | p99 |
|---|---:|---:|---:|---:|
| Whole capture | 2,186 | 33.33 ms | 49.96 ms | 80.84 ms |
| Marked animation only | 1,398 | 33.33 ms | **49.93 ms** | 114.86 ms |

Reading of the result:

- Verdict: **FAIL / NO-GO for stable 30 FPS.** Animation p90 missed the bar
  by about 50%.
- For fairness, this was still about 17% better than the Zero Sail clean
  animation p90 (60.2 ms). Better is not the same as sufficient.
- The qualitative report that the game "felt like phone performance" was
  recorded separately as usability evidence. It does not change the
  frame-time verdict, and the two were never conflated.
- Stage C was not run, per the pre-agreed stop rule (scout p90 clearly above
  33.3 ms). Confirmation across repeated animations was never claimed.

## 3. First profiling pass: no actionable target found

A diagnostic-only profile followed, using Serein's own supported mechanisms
on the pinned commit (no source edits, no rebuild):

- Guest PC sampler (`debug.berberis.sample`): during the animation
  sub-window (29 samples), guest `libc.so` 55.2%, `libGLESv2.so` 34.5%,
  FGO APK 6.9%.
- Berberis counters (`debug.berberis.profile`): diffuse FP/SIMD fallback
  instruction counts, `interp=0`, no animation-specific spike.
- `simpleperf`: **missed the animation entirely**. Its 40 s record ended
  about 16 s to 26 s before the attack frames, so its DSO split described
  card selection and idle time instead. That timing miss is recorded plainly
  because it shaped the next step.

Classification at the time: **NOT ACTIONABLE**. The evidence was real but
incomplete, and the one wall-clock instrument had not seen the scored frames.

## 4. Follow-up profile that actually covered the animation

One more bounded capture was run, fixed so the 40 s `simpleperf` window
overlaps a real attack animation (verified by timestamped screenshots:
capture 01:34:02Z to 01:42Z window boundaries inside the run, animation
visible at 01:34:11Z and 01:34:19Z, control returned by 01:34:29Z).

Results (127,393 samples, 0 lost):

| Bucket | Share |
|---|---:|
| `unknown` (anonymous/JIT code) | 60.20% |
| `[kernel.kallsyms]` (guest kernel) | 18.00% |
| `[goldfish_pipe]` (emulator virtual hardware pipe) | 12.66% |
| `libndk_translation.so` (Serein runtime, named symbols) | 5.85% |
| bionic `libc.so` | 1.26% |
| Graphics encoder libraries (combined) | about 1.30% |

Thread split: UnityMain 44.5%, UnityGfxDeviceW 22.7% (owner of essentially
all goldfish_pipe time), Job.Worker threads about 28% combined.

Key attribution findings:

- **The 60.20% `unknown` bucket is Berberis-generated JIT code.** All 30,888
  printed anonymous addresses fall inside `/memfd:exec` mappings, and the
  pinned source creates exactly those regions for translated code
  (`ExecRegionAnonymousFactory`, memfd named `exec`, `PROT_READ | PROT_EXEC`).
  Zero fall in ART's JIT cache. Confidence in the class attribution is very
  high; partitioning it among guest libraries is not possible from this
  capture, because the guest sampler was intentionally off.
- **It is diffuse.** Top single JIT address: 0.62%. Top 10 addresses: 3.48%.
  Samples span 46 of 48 exec regions. There is no single hot codegen defect
  to point at.
- **Kernel plus pipe is about 30.75%** of sampled guest CPU. That is guest
  kernel scheduling/IPI work plus the emulator pipe driver on the render
  thread. A native-bridge (guest user space) change does not implement
  either, and no lever from the bridge into those buckets was evidenced.
- **Named Berberis time is small but structured.** The library total is
  5.85%. About 87% of it is SIMD/FP interpreter and FP emulation helpers.
  Largest symbols: `Interpreter::SimdLaneOp` 1.43%, `SimdFp` 1.16%,
  `fp::HostFastPath` 0.98%.

> [!WARNING]
> Two measurement limits apply to every number in this section. First,
> `cpu-cycles` sampling cannot see blocked time, so host renderer latency
> while the render thread waits is invisible here (the 12.66% pipe figure is
> guest-side cost only). Second, about 3.21% of samples (`x86_pmu_disable_all`)
> are the profiler's own overhead. Aggregate percentages also do not map
> directly to frame time: the window overlaps the animation but is not
> animation-exclusive, and multi-thread totals do not identify the frame
> critical path.

## 5. Read-only feasibility review: one candidate mechanism

A source review then asked whether any specific Serein function plausibly
explains a significant part of the translated-code cost. One mechanism met
that bar:

**Missing translator templates for integer pairwise min/max cause an
interpreter call per instruction.** In plain terms: for `SMINP`, `SMAXP`,
`UMINP`, and `UMAXP`, the lite translator emits no host code. Instead the
generated code writes back all cached guest registers, calls a generic C++
interpreter routine that loops over lanes one by one in scalar code, then
reloads registers and resumes. Unity math loops hit these instructions
millions of times (the earlier counters show them at the top `call` sites,
all inside `libunity.so`).

Source facts behind the candidate:

- Dispatch: `LiteTranslator::Simd` falls through to `CallInterpreter` when no
  template matches (`lite_translator.cc`).
- The pairwise opcodes have no template case anywhere in the lite translator
  (searched), while their siblings do: non-pairwise `SMAX/SMIN/UMAX/UMIN`,
  pairwise `ADDP`, and `FADDP` are all templated in the same files.
- Vector `FSQRT` has the same shape of gap (explicitly scalar-only, and the
  assembler has no packed sqrt), but it was left out of scope for the test
  below.

The resulting hypothesis was deliberately narrow: add templates for integer
pairwise min/max only, following the existing pairwise-add pattern, and
measure. No speedup was predicted in advance.

## 6. Host microbenchmark: hypothesis confirmed in isolation (PASS)

A small AArch64 workload (tight loops of the exact `.2s` pairwise forms,
plus `.4s` and an already-templated `SMAX .4s` control) was run under
Serein's host program runner, baseline vs. a temporary fork with only the
new templates added. Same guest binary for both, 8 interleaved runs each,
medians reported.

| Kernel (8M ops per run) | Baseline | Fork | Ratio |
|---|---:|---:|---:|
| sminp2s | 0.2600 s | 0.00494 s | 0.019 (about 53x faster) |
| smaxp2s | 0.2642 s | 0.00475 s | 0.018 (about 55x) |
| uminp2s | 0.2544 s | 0.00486 s | 0.019 (about 52x) |
| umaxp2s | 0.2578 s | 0.00488 s | 0.019 (about 53x) |
| sminp4s | 0.3993 s | 0.00530 s | 0.013 (about 75x) |
| control_smax4s (templated in both) | 0.00218 s | 0.00222 s | 1.021 |

Correctness and mechanism checks:

- Checksums identical across qemu-aarch64, baseline, and fork in every run
  (total `ead7bab4`). A separate untimed sweep over diverse vectors
  (INT_MIN/INT_MAX, mixed signs, `.2s` and `.4s`) passed on all three.
- Profile counters: baseline `call=40,000,050` became fork `call=49`. The
  interpreter calls are gone, as designed.
- Independent reviews (template logic, workload audit, measurement criteria)
  were run in parallel and their findings folded in before the timed runs.

Verdict at this stage: **PASS for the microbenchmark hypothesis.** The
fallback really does cost roughly 50x to 75x per instruction in a tight
loop. The next section is where the story turns.

## 7. Gate 1: translator correctness before touching the device (PASS)

Before anything was installed on the AVD:

- `smoke_arm64_insn_selftest`: **PASS** under the fork runner (510 forms vs
  qemu golden output, including the templated `umaxp .4s` form; byte/half
  pairwise forms still take the interpreter fallback, unchanged).
- `smoke_arm64_fp_selftest`: **PASS**. No collateral FP breakage.
- The diversity sweep from Section 6 also passed under the fork.

Gate 1 passed, so the trial proceeded to FGO. Had it failed, the plan was
to stop without running the game.

## 8. Gate 2: FGO A/B trial (FAIL for stable 30, no improvement)

The fork device build (197/197 steps) was installed on the same AVD with
Serein's own install script. The pristine overlay was measured first, then
the template overlay, using the identical scout method, marking rule, AVD,
renderer, CPU settings, and battle scene.

| Run | Build | ANIM n | Median | p90 | p99 |
|---|---|---:|---:|---:|---:|
| baseline1 | Pristine Serein | 743 | 33.33 ms | 50.01 ms | 149.83 ms |
| baseline2 | Pristine Serein | 834 | 33.34 ms | 49.97 ms | 100.05 ms |
| template1 | Fork (+ templates) | 793 | 33.33 ms | **50.01 ms** | 116.69 ms |

What happened:

- **Template minus baseline p90: +0.04 ms.** Baseline repeat variation was
  0.04 ms. In other words, no measurable change.
- The 33.3 ms requirement was missed by about 50% in **both** builds. This
  is a FAIL for stable 30 FPS, with no qualification.
- No crashes and no rendering differences in either build. The template
  build completed the quest normally. No data re-download was needed after
  either overlay install; game data survived intact.
- One caveat, recorded for honesty: baseline animations were Turn 2 to 3,
  the template animation was Turn 4 (the battle was resumed from a saved
  mid-battle state, with one enemy already down). Same quest, servants,
  field, renderer, and marking rule. Given a 0.04 ms delta against 0.04 ms
  repeat variation, this offset cannot plausibly hide a material effect.
  A second template animation would have required re-entering the quest
  into yet another turn state, so the trial stopped there per its stop rule.

## 9. Why a 50x instruction win produced a 0 ms frame win

This is the most useful finding of the day, so it is worth stating plainly:

> [!IMPORTANT]
> Removing interpreter-call overhead for pairwise min/max is a large,
> verified win for those instructions in isolation, and it changes nothing
> measurable about FGO animation frame intervals on this setup. The frame
> p90 sits at the same 50.0 ms cadence step (three 60 Hz display periods)
> with and without the templates, in the same proportion of frames
> (about 9% to 11% above 50 ms either way).

Consistent explanations, in order of evidential support:

1. **The p90 is not gated by these instructions.** The follow-up profile
   shows the dominant costs are diffuse JIT-translated guest code (60.20%,
   no hotspot) and guest-kernel/pipe time (about 30.75%). Pairwise min/max
   call overhead is real but small next to those, and may not sit on the
   frame critical path during animations (for example, if the hot loops run
   on parallel job threads).
2. **Cadence quantization.** Frame intervals cluster at multiples of the
   16.67 ms display period (33.33 ms and 50.0 ms dominate). A CPU saving
   that does not remove a whole frame from the critical path leaves the
   interval distribution unchanged.
3. **Blocked and host time are invisible to guest sampling.** Render-thread
   waiting on the host renderer contributes wall-clock frame time that no
   guest-side template can remove.

None of these were measured directly enough to rank definitively. What is
measured is the outcome: identical distributions, both builds.

## 10. Orientation note (housekeeping, not performance)

During the day the emulator was also found stopped with its Serein overlay
discarded (the overlay is a non-persistent tmpfs mount, so any reboot loses
it until restored). It was rebooted with the established flags, the overlay
restored from the already-built pristine libs, and orientation verified:
no `wm size` override, auto-rotate enabled, and FGO framebuffer correctly
landscape (2340x1080) in every capture. If the emulator *window* looks
sideways on the host display, that is host-window presentation; the guest
framebuffer was upright in all screenshots. Note that FGO cannot launch at
all under the stock translator (SIGILL in Unity code), so the overlay must
be present before any game session.

## 11. Decisions and recommendations

> [!TIP]
> **Stop this optimization path.** Per the trial stop rule (no clear FGO
> improvement, still above the gate), do not add FP pairwise templates or
> vector FSQRT templates on the assumption that they will move FGO frame
> times. The pairwise result is the cautionary tale: a verified 50x to 75x
> instruction-level win had zero frame-level effect, so "more templates"
> is not, by itself, evidence of progress.

Current status, stated once:

- Serein remains **external**. Nothing was integrated into Zero Sail, and
  the fork used for the template test is a temporary local copy, uncommitted
  and not pushed anywhere.
- Stable 30 FPS remains **unmet** on every translator tested today
  (Zero Sail clean p90 60.2 ms; pristine Serein 49.9 ms; Serein plus
  pairwise templates 50.0 ms; requirement 33.3 ms).
- The pristine Serein overlay was restored on the AVD at the end of the
  trial, leaving the setup as it was found.
- Any future attempt should start from critical-path evidence (which thread
  and which waits gate the animation frame), not from instruction-level
  wins. No such campaign is proposed here.

## 12. Artifacts and reproducibility

Full local records live outside this repository under `E:\serein-poc\`:

| Artifact | Contents |
|---|---|
| `RESULTS.md` | Original Serein AVD trial (Stages A and B), final FAIL verdict |
| `PROFILE-REPORT.md` | First profiling pass (missed animation window, sampler + counters) |
| `PROFILE-FOLLOWUP-REPORT.md` | Animation-overlapping profile (Section 4 above) |
| `PAIRMINMAX-TEST.md` | Host microbenchmark (Section 6 above) |
| `PAIRTEST-AB-REPORT.md` | Gated FGO A/B trial (Sections 7 and 8 above) |
| `pairtest-ab\` | Raw frame captures, marked windows, analyzer outputs per run |
| `pairtest\` | Workload sources, fork diff, build logs, A/B run outputs |

Key pinned versions for reproduction:

- Serein commit `62612eaf5d05a36b58cbf935fe97b0098b77d0e2` (host and device
  builds verified clean before the trial).
- FGO 2.141.1, versionCode 506.
- Template device library: 25,025,072 bytes, sha256 prefix `9ed4b5bd`.
  Pristine device library: 24,975,984 bytes, sha256 prefix `63e9837f`.

## 13. Glossary

- **`frameReady`:** SurfaceFlinger latency timestamp (third column) used as
  the frame completion time. Intervals between successive distinct values
  are the frame intervals reported here.
- **Anim-only window:** frames between two host-UTC tap stamps bracketing
  one attack animation (trigger tap to next actionable control).
- **Lite translator:** Serein's per-instruction host-code emitter. Forms
  without a template call the interpreter via `CallInterpreter`.
- **`call` / `slow` / `interp`:** Berberis profile counter kinds: interpreter
  call from translated code, template slow path, and outright interpretation.
