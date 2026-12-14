# Experiments: Serein (external ARM64 translator) and FGO performance

Filed under experiments by area name. Serein is a translator and native
bridge library, not a guest image or a Zero Sail subsystem, and all Serein
work for these experiments stayed in a separate GPL-3.0 tree. Nothing in
this file imports Serein code into Zero Sail (MIT/Apache-2.0).

> [!IMPORTANT]
> Current understanding: Serein runs FGO on a separate Android Virtual Device (AVD) under Android 11 but misses stable 30 frames per second (FPS) (animation p90 49.93 ms vs the 33.3 ms requirement).
> Profiling attributes most sampled time to diffuse just-in-time (JIT) translated guest code (60.20%) plus guest kernel and emulator pipe time (about 30.75%), with no single hotspot.
> Integer pairwise min/max templates are 53x to 75x faster in host isolation and pass differential correctness, yet change FGO animation p90 by +0.04 ms versus baseline2 (0.00 ms versus baseline1).
> Conclusion for the tested path: ruled out as an FGO frame-rate lever on this setup. Paused 2026-12-13. No follow-up template work is recommended.

How to read this file: each entry follows Question, Setup, Result, Evidence,
Conclusion, Next step. Work that was defined but not run is marked
**NOT TESTED** explicitly. Acronyms are expanded on first use. See also the
[README glossary](../../README.md#quick-glossary).

Context and closed paths, for the record:

- Production target used throughout: animation-only `frameReady` p90 at or
  below **33.3 ms**, confirmed across repeated marked animations.
- Zero Sail baseline at the time: clean animation p90 **60.2 ms**, whole
  window median 34.24 ms, production frame time about 34 ms, repository
  score 45/100, estimated probability of stable 30 FPS about 12%
  (range 6% to 25%).
- Already closed before this work and not reopened: Digitalis Stage 1
  (NO-GO, hard blockers), `libndk_translation` replacement, Houdini blob
  swaps, and standalone QEMU on Windows Hypervisor Platform Extensions
  (WHPX) stable 30 FPS.
- Serein is an application binary interface (ABI) translator: it executes
  guest ARM64 user-space code on an x86_64 host. It is not an emulator,
  a guest kernel, or a renderer.

## Entry 1: Can pristine Serein reach stable 30 FPS in a separate AVD?

**Question.** Running the user's current FGO version under pristine Serein in
a separate Android 11 AVD, does animation frame production meet p90 at or
below 33.3 ms?

**Setup.** Exact configuration:

- Android Virtual Device (AVD) `android11`: Android 11, application
  programming interface (API) level 30, google_apis x86_64, 16 GB data,
  4096 MB RAM.
- Emulator launch (detached): graphics processing unit (GPU) flag
  `-gpu host` with `GALLIUM_DRIVER=d3d12`, and
  `-qemu -cpu android64,+fma,+avx2,+bmi1,+bmi2` (central processing unit,
  CPU, flags). Full invocation form:
  `emulator -avd android11 -gpu host -no-snapshot-save -qemu -cpu android64,+fma,+avx2,+bmi1,+bmi2`
- Serein pinned at commit `62612eaf5d05a36b58cbf935fe97b0098b77d0e2`.
  Host build 414/414 steps, `100% tests passed, 0 tests failed out of 39`;
  device build 197/197 steps. Guest flags reported `fma xsave f16c bmi1
  avx2 bmi2`. `/dev/kvm` opened and `emulator -accel-check` reported
  `KVM (version 12) is installed and usable`.
- FGO `com.aniplex.fategrandorder`, versionName `2.141.1`, versionCode `506`,
  installed from the user's local splits. First-run download (about 1.32 GB)
  completed locally. Game files were never copied into any repository.
- Measurement: `frameReady` from `dumpsys SurfaceFlinger --latency` on the
  discovered `SurfaceView - com.aniplex.fategrandorder/...#0` layer,
  deduplicated by the third timestamp column, ready-to-ready deltas,
  host-UTC tap stamps marking the animation window.

**Result.**

| Window | Frames | Median | p90 | p99 |
|---|---:|---:|---:|---:|
| Whole capture | 2,186 | 33.33 ms | 49.96 ms | 80.84 ms |
| Marked animation only | 1,398 | 33.33 ms | **49.93 ms** | 114.86 ms |

**Evidence.**

- `WHOLE dedup n=2186 median=33.33 p90=49.96 p99=80.84 gt50=8.7%`
- `ANIM 1 ... n=1398 median=33.33 p90=49.93 p99=114.86 spike>50ms=8.4%`
- `AGG animations=1 median-of-p90s observed=49.93`
- Animation comparison for fairness: Serein anim p90 49.93 ms vs Zero Sail
  clean anim p90 60.2 ms, about 17% better, and still about 50% above the
  33.3 ms requirement in p90 terms.
- The qualitative report that the game "felt like phone performance" is
  usability evidence only and does not change the frame-time result.
- Stage C was **NOT TESTED**: per the pre-agreed stop rule (scout p90 clearly
  above 33.3 ms), no formal confirmation attempt was made. One animation is
  also below the repeated-animation floors needed for any verdict, so no
  confirmation was claimed.
- Orientation note: the guest framebuffer was verified landscape (2340x1080)
  in captures, with no `wm size` override and auto-rotate enabled
  (`accelerometer_rotation=1`, `user_rotation=0`). Separately, the stock
  translator in the image cannot run current FGO at all (SIGILL illegal
  instruction signal in `libunity.so` under `ndk_translation`); the Serein
  overlay (a non-persistent tmpfs mount) must be restored after every reboot
  before FGO will launch.

**Conclusion.** Ruled out for pristine Serein reaching the bar in this
setup. This does not isolate translator speed from the Android 11 AVD,
renderer, and CPU changes, and it does not prove anything about Zero Sail
integration.

**Next step.** Profile one animation properly (the first attempt missed it,
see Entry 2) before proposing any change.

## Entry 2: Where does sampled time go during an attack animation?

**Question.** During a real attack animation, which code is consuming CPU,
and is there a single dominant hotspot?

**Setup.** Two bounded diagnostic passes on the pinned commit, no source
edits and no rebuild. Pass 1 used three instruments at once: guest program
counter (PC) sampler (`debug.berberis.sample 500`), Berberis counters
(`debug.berberis.profile 5`), and a 40 s `simpleperf` record. Pass 2
(the follow-up) used `simpleperf` alone with the guest sampler and counters
deliberately off (`debug.berberis.sample=0`, `debug.berberis.profile=0`),
after fixing the pass 1 timing miss:

```bash
simpleperf record -p 8800 -f 2000 --duration 40 -o /data/local/tmp/serein-followup.data
```

Pass 2 timeline (host UTC): launch 01:34:01.8, third-card tap 01:34:03.9,
animation visible in screenshots at 01:34:11.5 and 01:34:19.7, control
returned by 01:34:29.6. The 40 s window therefore covers the animation, plus
about 2 s before the tap and about 12 s after it.

**Result.**

Pass 1 (125 s marked bracket including card selection and idle):

- Guest PC sampler, animation sub-window: 29 samples on 4 threads, guest
  `libc.so` 55.2%, `libGLESv2.so` 34.5%, FGO APK 6.9%, `libEGL.so` 3.4%.
- Berberis counters: about 1.5M to 1.7M `call` and 0.23M to 0.31M `slow`
  per 5 s report, `interp=0`, stable across the window. Decoded top sites
  are floating-point (FP) and Single Instruction, Multiple Data (SIMD)
  fallbacks (Entry 3).
- Pass 1 `simpleperf` ended about 16 s to 26 s **before** the attack
  animation (record started 23:18:09, attack at about 23:19:05 to 23:19:20),
  so its split describes card-selection/UI plus idle, not the scored frames.

Pass 2 (animation-overlapping, 127,393 samples, 0 lost, event count
135,345,275,352, data file 7,462,662 bytes):

| Shared library (DSO) bucket | Share |
|---|---:|
| `unknown` (anonymous JIT code) | 60.20% |
| `[kernel.kallsyms]` (guest kernel) | 18.00% |
| `[goldfish_pipe]` (emulator virtual hardware pipe) | 12.66% |
| `libndk_translation.so` (Serein runtime) | 5.85% |
| bionic `libc.so` | 1.26% |
| Graphics encoder libraries (combined) | about 1.30% |
| ART, framework, and all else | under 0.5% combined |

Thread split: UnityMain (tid 8855) 44.48% (44.5% rounded), UnityGfxDeviceW
(tid 8904) 22.74% (22.7% rounded), Job.Worker 1/2/0 12.35% / 9.12% / 6.89%
(about 28% combined). Essentially 100% of the
goldfish_pipe bucket sits on UnityGfxDeviceW. Top named symbols include
`goldfish_pipe_read_write` 12.59%, `try_to_wake_up` 4.78%,
`x86_pmu_disable_all` 3.21%, `queued_spin_lock_slowpath` 1.84%,
inter-processor interrupt (IPI) sender `__x2apic_send_IPI_dest` 1.47%,
`Interpreter::SimdLaneOp` 1.43%, `SimdFp` 1.16%, and
floating-point (FP) helper `fp::HostFastPath` 0.98%.

**Evidence.**

- Pass 2 DSO table above; prior pre-animation capture for comparison:
  `unknown` 50.54%, `[kernel.kallsyms]` 41.54%, `libndk_translation.so`
  4.45% (111,521 samples). The two windows are different phases, so the
  shift is descriptive only.
- Attribution of `unknown`: all 30,888 printed `unknown[+addr]` symbols
  (listed sum 27.73% of samples; the symbol report is truncated) fall
  inside `/memfd:exec (deleted)` mappings, and zero fall in ART's
  `/memfd:jit-cache`. The process maps show 48 such regions (about 185 MiB,
  mostly 4 MiB `r-xs` starting at `0x40320000`). Pinned source confirmation:
  upstream Berberis `ExecRegionAnonymousFactory::Create()` creates the JIT
  code cache with `CreateMemfdOrDie("exec")`, mapped
  `PROT_READ | PROT_EXEC` (`third_party/berberis/runtime_primitives/exec_region_anonymous.cc`).
- Diffuseness of `unknown`: top single address 0.62% (`0x417da174`), top 10
  addresses 3.48%, 5,400 distinct 4 KiB pages (best page 2.79%), samples in
  46 of 48 exec regions.
- Kernel plus pipe: 18.00 + 12.66 + 0.09 (`goldfish_sync`) is about 30.75%
  of sampled guest CPU. Kernel content is scheduler wakeups
  (`try_to_wake_up` 4.78%), PMU control (3.21%), spinlock and IPI work, and
  page pinning (`gup_pgd_range` 0.77%).
- Berberis runtime composition (5.85% DSO total, symbol rows 5.81% listed):
  SIMD/FP interpreter plus FP emulation about 87% of the library (5.08% of
  all samples), of which SIMD interpreter dispatch is about 3.14% and
  `fp::` helpers about 1.94%. Syscall bridging about 0.30%. Top 3 symbols
  (`SimdLaneOp`, `SimdFp`, `HostFastPath`) are 3.57% of all samples and
  about 61% of the library; nothing else exceeds 0.27%.

**Conclusion.** Confirmed: the `unknown` class is Berberis-generated JIT
code, and it is diffuse guest-workload execution with no dominant address,
page, or routine. Confirmed: kernel and pipe time (about 30.75%) is outside
what a guest user-space bridge change implements. Inconclusive: which guest
libraries the JIT bucket divides into (guest sampler was off in pass 2, and
the pass 1 sampler data is from a different capture), and which work sits on
the frame critical path. Two measurement limits apply throughout:
`cpu-cycles` cannot see blocked time (host renderer waits are invisible;
the 12.66% pipe figure is guest-side cost only), and `x86_pmu_disable_all`
at 3.21% is profiler self-overhead.

**Next step.** Read-only source review for a specific mechanism (Entry 3),
rather than more profiling.

## Entry 3: Is there a specific Serein mechanism worth testing?

**Question.** Does the source contain a specific function or mechanism that
plausibly explains a significant part of the translated-code cost?

**Setup.** Read-only inspection of the pinned tree (`62612ea`): translator
front end, lite translator templates, interpreter SIMD/FP code, assembler
instruction definitions, and `docs/jit.md` (M8 template passes).
No builds were run for this entry.

**Result.** One mechanism met the bar: **missing templates for integer
pairwise min/max** cause a full interpreter call per instruction.
SIMD forms without a template take this
path in `LiteTranslator::Simd` (`src/arm64/lite_translator/lite_translator.cc:202`):

```text
if (!TrySimdTemplate(args)) CallInterpreter(args);
```

`CallInterpreter` (`lite_translator.cc:168`) writes back all cached guest
registers (`FlushRegCache`), stores PC/residence state, calls
`ExecuteDecoded<SimdArgs>`, and resumes. The interpreter then dispatches to
`Interpreter::SimdLaneOp` (`interpreter_simd.cc:222`), a scalar C++ loop
over lanes, or to `SimdFp`/`FpPairOp` for FP forms
(`interpreter_fp.cc:136` and `:156`). For a 2-lane pairwise op, the actual
arithmetic is two min/max operations; the fixed call, flush, and reload
overhead around it is the cost (inference from the code structure; per-call
cost was not measured at this stage).

The gap is specific, which is what makes it testable:

- Integer pairwise min/max (`kSminp/kSmaxp/kUminp/kUmaxp`): no template case
  anywhere in `src/arm64/lite_translator/` (searched), so every execution
  takes `CallInterpreter`. Counters from Entry 2 show these encodings at
  the top `call` sites (kind `call` means interpreter call from translated
  code, per `profile.h:19`), for example `sminp v1.2s, v1.2s, v2.2s` at
  1,787,390 executions, `smaxp v6.2s` sites at 1,569,576 and 1,269,955,
  all inside `libunity.so` (mapping `78eb52eee000-78eb53e8d000`).
- Sibling forms **are** templated in the same files: non-pairwise
  `SMAX/SMIN/UMAX/UMIN` (`lite_translator_simd_int.cc`), pairwise `ADDP`
  (shuffle plus `PHADD`), and `FADDP` (`HADDPS/HADDPD` in
  `lite_translator_fp.cc`). The pattern to copy already exists.
- FP pairwise min/max (`FMINP/FMAXP` family) likewise has no case in
  `TrySimdFpMisc` (only non-pairwise `kFmax/kFmin/kFmaxnm/kFminnm`).
- Vector `FSQRT` is explicitly scalar-only in the template
  (`lite_translator_fp.cc:412`, comment "FSQRT is scalar only (no SQRTPS
  here)"), and the assembler defines only scalar `Sqrtss/Sqrtsd`
  (`insn_def_x86.json:2489,2498`; `docs/jit.md` notes "the assembler has no
  packed SQRT"). Counter sites show vector `fsqrt v1.4s`-family forms at
  million scale, also kind `call`.
- Other untemplated forms also appear in counters (`mla`/`usra` by-element
  and immediate-shift forms, `orr` immediate, `fabd`). They were left out
  of scope below to keep the test bounded to one mechanism class.

**Evidence.** File and line references above; counter lines from Entry 2
(`profile-decoded.txt` lines 1 to 36, all top sites kind `call`, PCs inside
`libunity.so`); sampled-time concentration in exactly the receiving
functions (`SimdLaneOp` 1.43%, `SimdFp` 1.16%); precedent in the same
codebase (`docs/jit.md`: adding FP templates moved the host `cpu_bench` FP
kernel from 0.95 s to 0.20 s, a host microbenchmark result, not an FGO
frame-time claim).

**Conclusion.** Confirmed as a specific, testable hypothesis: integer
pairwise min/max have no template, so each execution pays flush plus call
plus scalar lane loop. Inconclusive at this stage: the per-call cost, and
whether it matters to FGO frame production. No speedup was estimated.

**Next step.** Cheapest falsification first: a host-only microbenchmark
(Entry 4). No device work until that passed.

## Entry 4: Does removing the fallback speed these instructions in isolation?

**Question.** For the exact pairwise forms at the hot counter sites, how
much slower is the interpreter fallback than a minimal template, under
Serein's host program runner?

**Setup.** Temporary fork copy `/root/serein-pairtest` at the same pinned
commit, plus one 39-line template case (`kSminp/kSmaxp/kUminp/kUmaxp`,
32-bit-lane vector forms only, other sizes unchanged fallback) in
`TrySimdIntLane`. Workload `pairminmax_bench.c`: tight loops over
`SMINP/SMAXP/UMINP/UMAXP` `.2s` forms, an `SMINP .4s` kernel, and an
already-templated `SMAX .4s` control. `ITERS=2000000` with 4 independent
accumulator ops per iteration, i.e. 8,000,000 ops per kernel per run.

```bash
aarch64-linux-gnu-gcc -O2 -static -march=armv8-a+simd \
  pairminmax_bench.c -o pairminmax_bench
/root/build/serein/src/arm64/berberis_program_runner_arm64 pairminmax_bench
/root/build-pairtest/src/arm64/berberis_program_runner_arm64 pairminmax_bench
```

Eight interleaved runs per build (alternating first position), medians and
paired ratios, pre-registered criteria: PASS requires every pairwise kernel
median fork/base ratio at or below 0.5 with paired ratio at or below 0.6,
all checksums identical, and the control ratio inside [0.75, 1.33].

**Result.** Seconds per kernel (medians of 8):

| Kernel | Baseline (fallback) | Fork (template) | Ratio | Speedup |
|---|---:|---:|---:|---:|
| sminp2s | 0.260002 | 0.004943 | 0.019 | about 53x |
| smaxp2s | 0.264204 | 0.004752 | 0.018 | about 55x |
| uminp2s | 0.254436 | 0.004860 | 0.019 | about 52x |
| umaxp2s | 0.257788 | 0.004880 | 0.019 | about 53x |
| sminp4s | 0.399312 | 0.005296 | 0.013 | about 75x |
| control_smax4s | 0.002177 | 0.002223 | 1.021 | about 1.0x |

Four-decimal rounded medians in seconds, for cross-checking earlier
summaries: baseline sminp2s 0.2600, smaxp2s 0.2642, uminp2s 0.2544,
umaxp2s 0.2578, sminp4s 0.3993, control 0.00218 (0.002177 exact); fork
sminp2s 0.0049, smaxp2s 0.0048, uminp2s 0.0049, umaxp2s 0.0049, sminp4s
0.00530 (0.005296 exact), control 0.00222 (0.002223 exact).

Derived cost per op: baseline about 32.5 ns (sminp2s) down to 0.62 ns with
the template; control about 0.27 ns in both builds. (Cycles per op were not
measured with a hardware counter; no `perf` was available on the host.)

**Evidence.**

- Profile-instrumented runs: baseline `call=40,000,050 slow=3 interp=0`
  (log form `call=40000050`; 20 sites at 2,000,000 each) became fork
  `call=49 slow=3`. The pairwise
  interpreter calls are eliminated, as designed.
- Checksums identical across qemu-aarch64, baseline, and fork in every run:
  `sminp2s feed570e`, `smaxp2s 00002027`, `uminp2s 00001db9`,
  `umaxp2s fcc80002`, `sminp4s ef21b46c`, `control_smax4s 00007158`,
  total `ead7bab4`.
- Untimed diversity sweep (`pairminmax_check.c`, INT_MIN/INT_MAX and mixed
  signs, `.2s` 14x14 and `.4s` 8x8 combinations per op vs a scalar
  reference): PASS on qemu, baseline, and fork.
- Independent read-only reviews of template logic, workload design, and
  measurement criteria were completed before the timed runs. One auditor
  hand-simulation disagreed on `sminp2s` by 70,000 in the checksum; the
  triple empirical agreement (qemu ISA semantics, baseline interpreter,
  fork template) supersedes the hand simulation, and the diversity sweep
  covers the fixed-point coverage weakness that review flagged.

**Conclusion.** Confirmed in isolation: the fallback is materially slower
for these instructions (PASS against the pre-registered criteria). This
entry says nothing about FGO frame times.

**Next step.** Gate 1 differential correctness (Entry 5) before any device
installation.

## Entry 5: Is the template correct against QEMU differential tests?

**Question.** Do Serein's own translator correctness tests pass with the new
templates, including broad differential checks against QEMU for the
supported instruction forms?

**Setup.**

```bash
ninja -C /root/build-pairtest guest_insn_selftest_arm64 guest_fp_selftest_arm64
ctest --test-dir /root/build-pairtest -R "smoke_arm64_(insn|fp)_selftest" --output-on-failure
```

**Result.**

```text
1/4 Test #5: smoke_arm64_insn_selftest ........   Passed    0.16 sec
2/4 Test #6: smoke_arm64_insn_selftest_qemu ...   Passed    0.11 sec
3/4 Test #7: smoke_arm64_fp_selftest ..........   Passed    0.59 sec
4/4 Test #8: smoke_arm64_fp_selftest_qemu .....   Passed    1.19 sec
100% tests passed, 0 tests failed out of 4
```

**Evidence.** The insn selftest covers 510 instruction forms against qemu
golden output, including `umaxp v3.4s, v0.4s, v1.4s` (a templated form) and
pairwise byte/half forms (which correctly keep the interpreter fallback).
The diversity sweep in Entry 4 adds all four ops at `.2s` and `.4s` against
both qemu and a scalar reference. Log: `pairtest-ab/gate1-ctest.log`
(local artifact path, see Artifacts).

**Conclusion.** Confirmed for the tested forms. Behavior outside the tested
forms is unchanged by construction: the new case returns false for
`size != 2`, scalar, and indexed forms, which keep the existing fallback.

**Next step.** Gate 2 FGO A/B (Entry 6).

## Entry 6: Does the template improve FGO animation frame production?

**Question.** With correctness established, does the template build improve
marked animation `frameReady` intervals versus the pristine build, on the
same AVD, version, data, renderer, CPU settings, and measurement method?

**Setup.** Device libraries built from the fork
(`ninja bb_arm64_device`, 197/197 steps; `libberberis_arm64.so` 25,025,072
bytes, sha256 prefix `9ed4b5bd`, vs pristine 24,975,984 bytes, sha256
prefix `63e9837f`), installed with Serein's own `avd_install.sh`. Pristine
overlay was measured first, then the template overlay. Each run: 70 s
`frameReady` capture, taps `Attack, card1, card2`, stamp `#1`, tap card3,
stamp `#2` after 28 s, local patched analyzers. Raw captures preserved per
run. No game data re-download was needed after either install (tips screen
reached normally both times).

**Result.**

| Run | Build | ANIM n | Median | p90 | p99 | Over 50 ms |
|---|---|---:|---:|---:|---:|---:|
| baseline1 | Pristine Serein | 743 | 33.33 ms | 50.01 ms | 149.83 ms | 10.8% |
| baseline2 | Pristine Serein | 834 | 33.34 ms | 49.97 ms | 100.05 ms | 8.8% |
| template1 | Fork (+ templates) | 793 | 33.33 ms | **50.01 ms** | 116.69 ms | 10.6% |

Whole-window p90 for reference: 49.97, 49.87, and 49.96 ms respectively.

**Evidence.**

- `ANIM 1 guestUp 348.937-377.554s n=743 median=33.33 p90=50.01 p99=149.83 spike>50ms=10.8%` (baseline1)
- `ANIM 1 guestUp 428.871-457.487s n=834 median=33.34 p90=49.97 p99=100.05 spike>50ms=8.8%` (baseline2)
- `ANIM 1 guestUp 838.304-866.887s n=793 median=33.33 p90=50.01 p99=116.69 spike>50ms=10.6%` (template1)
- Baseline repeat variation: 0.04 ms in p90 (50.01 minus 49.97).
  Template1 minus baseline2 p90: +0.04 ms (50.01 minus 49.97); minus
  baseline1: 0.00 ms; minus the two-baseline mean (49.99 ms): +0.02 ms.
  No crashes or rendering differences in either build; the
  template build completed the quest (clear/bond screen captured).
- Caveat: baseline animations were Turn 2 to 3; the template animation was
  Turn 4, because the battle was resumed from the saved mid-battle state
  with one enemy already down. Same quest, servants, field, renderer, CPU
  settings, and marking rule. With a +0.04 ms delta versus baseline2
  (0.00 ms versus baseline1) against 0.04 ms repeat variation, this
  offset cannot plausibly hide a material effect.
- A second template animation was **NOT TESTED**: the battle was won during
  template1, and re-entering the quest would have changed the turn state
  again. Per the stop rule, the trial ended here instead.

**Conclusion.** **FAIL for stable 30 FPS, and no clear improvement.**
Ruled out as an FGO frame-rate lever on this setup: removing a verified
50x to 75x per-instruction overhead changed the animation p90 by
+0.04 ms versus baseline2, 0.00 ms versus baseline1 (nothing). The p90
sits at the same 50.0 ms cadence step (three
16.67 ms display periods) in both builds, with about 9% to 11% of
intervals over 50 ms either way, consistent with the Entry 2 picture
(diffuse JIT guest execution,
guest kernel and pipe time, and blocked host time gate the frame; pairwise
call overhead does not). This does not prove anything about other template
classes, translators, or scenes; it rules out this mechanism for this game
and setup.

**Next step.** Stop this path. Do not add FP pairwise templates or vector
FSQRT templates on the expectation of FGO gains, and do not start a larger
fork from this result. Any future attempt should begin from critical-path
evidence (which thread and which waits gate the animation frame), not from
instruction-level wins.

## Decisions and final state

- Stable 30 FPS remains **unmet** on every configuration tested today:
  Zero Sail clean p90 60.2 ms, pristine Serein 49.93 ms, Serein plus
  pairwise templates 50.01 ms, requirement 33.3 ms.
- Serein remains **external**. No Serein code was integrated into Zero Sail.
  The template fork is a temporary local copy, uncommitted and not pushed
  anywhere.
- The pristine Serein overlay was restored on the test AVD after the trial
  (verified on device, sha256 prefix `63e9837f`), and the pristine source
  tree was verified clean at `62612ea`.
- Paused 2026-12-13. The score and gauge referenced in Section 1 are
  unchanged by this work: no scored, matched, repeated confirmation was run,
  and none is claimed.

## Artifacts

Full local records live outside this repository under `E:\serein-poc\`:

| Artifact | Contents |
|---|---|
| `RESULTS.md` | Original Serein AVD trial (Stages A and B), final FAIL verdict |
| `PROFILE-REPORT.md` | First profiling pass (missed animation window, sampler plus counters) |
| `PROFILE-FOLLOWUP-REPORT.md` | Animation-overlapping profile (Entry 2) |
| `PAIRMINMAX-TEST.md` | Host microbenchmark (Entry 4) |
| `PAIRTEST-AB-REPORT.md` | Gated FGO A/B trial (Entries 5 and 6) |
| `pairtest-ab\` | Raw frame captures, marked windows, analyzer outputs per run |
| `pairtest\` | Workload sources, fork diff, build logs, A/B run outputs |

Pinned versions for reproduction: Serein commit
`62612eaf5d05a36b58cbf935fe97b0098b77d0e2`; FGO 2.141.1 (versionCode 506).

## Glossary

- **`frameReady`:** SurfaceFlinger latency timestamp (third column) used as
  the frame completion time. Intervals between successive distinct values
  are the frame intervals reported here.
- **Anim-only window:** frames between two host-UTC tap stamps bracketing
  one attack animation (trigger tap to next actionable control).
- **Lite translator:** Serein's per-instruction host-code emitter. Forms
  without a template call the interpreter via `CallInterpreter`.
- **`call` / `slow` / `interp`:** Berberis profile counter kinds:
  interpreter call from translated code, template slow path, and outright
  interpretation.
- For general terms, see the [README glossary](../../README.md#quick-glossary).
