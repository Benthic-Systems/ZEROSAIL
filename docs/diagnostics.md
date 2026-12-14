# Diagnostics

A runbook for capturing evidence from a Zero Sail guest run: what `fgo-test`
already captures automatically, what to capture by hand over adb, and how to
build the in-guest diagnostic tools. Recorded failure signatures and their
causes stay in [troubleshooting.md](troubleshooting.md) and [README Phase 4
results](../README.md#phase-4-results-so-far); this page is about *how to
capture*, not re-explaining results. Frame naming below is from
`run_fgo_test`/`capture_smaps` in `src/supervisor.rs`.

> [!WARNING]
> Work paused 2026-12-13. No VMs or recorders are running. The capture steps
> below document past runs, not a session queued to start.

## Automatic captures in `fgo-test`

Everything below is best-effort: a failed capture is recorded in the step log,
it does not abort the run. Outputs land in the screendump dir (default
`images/fgo-test/`; see [user-guide.md
outputs](user-guide.md#8-where-outputs-go)).

- **Screendumps (QMP).** Timed/phase frames: `fgo-launch-6s.png`,
  `fgo-launch-12s.png`, `fgo-launch-20s.png`, `fgo-launch-45s.png` after launch;
  `fgo-drive-*.png` after each drive tap and `fgo-late-*.png` per late round
  (see [frame naming](#run-outputs-and-frame-file-naming)). PNG is tried first,
  PPM as fallback. A boot failure writes `fgo-boot-fail.png`; an install failure
  writes `fgo-install-fail.png`.
- **Logcat dump.** Before launch the harness enlarges the logcat buffers
  (main/system/crash/events/radio to 16M) and clears them, so the post-launch
  dump covers the game's whole lifetime. It then runs `adb logcat -d`, writes
  the full dump to `fgo-logcat.txt`, and prints filtered highlights into the
  step log. Capture happens on the install-failure exit and at the end of a
  normal run.
- **smaps / maps snapshots.** `capture_smaps` resolves the game pid
  (`pidof com.aniplex.fategrandorder`), then records the
  `VmSize|VmRSS|VmData|VmStk|Threads` lines from `/proc/<pid>/status`, the first
  20 lines of `/proc/<pid>/smaps_rollup`, and the full `/proc/<pid>/maps`, into
  `fgo-smaps-<label>.txt` and `fgo-maps-<label>.txt`. Labels used: `45s`, each
  `drive<N>`, and each `late<N>`. Needs adb root (or a permissive guest) for a
  game-uid process; permission denials are recorded in the files, not fatal. The
  harness tries `adb root` after boot and reconnects either way.
- **In-guest PC sampling, stall snapshots and strace (Android-x86 only).** These
  run only when the serial console shell answered (`serial_diag_sent`; only
  Android-x86 9 presents that console shell. See
  [troubleshooting.md](troubleshooting.md#diagnostic-tooling-pointers)).
  - **PC sampler:** pushes `pcdump` from `images/strace-guest/` into the guest,
    runs it against the game pid (`pcdump <pid> 16 150` via the serial shell), and
    pulls the result to `fgo-pc.txt` (it also tries to pull the translator libs
    for host-side symbolization).
  - **Stall snapshots:** a root shell script records per-thread comm/state/wchan,
    kernel stacks for likely-native threads, socket fd→inode→`/proc/net/tcp`
    state, CPU/time and game-data sizes; pulled to `fgo-stall-snapshot.txt`,
    repeated late as `fgo-stall-snapshot2.txt`.
  - **Network strace:** when `images/strace-guest/strace` and its musl loader are
    present, a ~30 s follow-forks trace filtered to network syscalls
    (`-e trace=network`), pulled to `fgo-strace.txt`.
- **Tombstone.** At the end, the newest
  `/storage/emulated/0/Android/data/com.aniplex.fategrandorder/files/tombstone_*`
  is pulled to `tombstone_00.txt` if present (full register/backtrace evidence
  beyond logcat's abbreviated CRASH lines).
- **Step-log evidence.** The console report itself carries package info,
  guest-audio sample-rate lines, immersive-seeding verification,
  foreground-activity dumps (`mCurrentFocus` / `mResumedActivity`), `/data`
  usage and connectivity lines. These are often the fastest classification hint
  before opening any file.

Gating summary and tooling pointers: [troubleshooting.md diagnostic
tooling](troubleshooting.md#diagnostic-tooling-pointers).

## Manual captures over adb

The supervisor talks to the guest as `adb -s 127.0.0.1:<port>`; the default
forwarded port is **5555** (`--adb-port` overrides it). The commands below use
5555. Substitute your port if you changed it. Run them while a guest is up (for
      example during a `--window` run).

### Screencap (binary-safe on Windows)

Capture a PNG straight to a host file, byte-for-byte:

```powershell
cmd.exe /c "adb -s 127.0.0.1:5555 exec-out screencap -p > images\fgo-test\manual.png"
```

The general form is
`cmd.exe /c "adb -s 127.0.0.1:<port> exec-out screencap -p > file.png"`.
Do **not** use a plain PowerShell `>` redirect for this: it corrupts the
binary PNG. Routing the redirect through `cmd.exe` keeps the bytes untouched.
(The supervisor's own QMP screendumps do not have this problem. QEMU writes
the file directly.)

### Logcat dump

```powershell
adb -s 127.0.0.1:5555 logcat -d > images\fgo-test\manual-logcat.txt
```

`-d` dumps and exits. It is the same capture the harness writes to
`fgo-logcat.txt` automatically. This is text output, so a normal shell
redirect is fine here.

### Root smaps and maps

The game process is not readable from the unprivileged adb shell domain;
escalate first. The harness's sequence is `adb root`, answer poll, reconnect
(root restarts adbd; since `f1b8c12`), and this is the manual equivalent:

```powershell
adb -s 127.0.0.1:5555 shell pidof com.aniplex.fategrandorder
adb -s 127.0.0.1:5555 root
adb -s 127.0.0.1:5555 connect 127.0.0.1:5555
adb -s 127.0.0.1:5555 shell cat /proc/<pid>/smaps
```

Substitute the pid printed by the first command (re-check it after `adb root`
if the game restarted). The automatic capture records the `VmSize`/`VmRSS`
status lines, the head of `smaps_rollup`, and full `maps` instead of the full
`smaps`; reading the full `smaps` by hand complements it. On a production adbd
that refuses root, the shell stays unprivileged and `/proc/<pid>/smaps` reads
will be denied. That denial is itself diagnostic (see the [VA-exhaustion
signature](troubleshooting.md#32-bit-va-exhaustion-signature-malloc16777240)).

### `gfxinfo` and frame-time readings

```powershell
adb -s 127.0.0.1:5555 shell dumpsys gfxinfo com.aniplex.fategrandorder
```

Read the frame count and frame-time percentiles/median it reports with this
caveat: **loading-screen and static-screen numbers are not gameplay FPS.** The
measured example behind
[faq.md](faq.md#why-is-tcg-so-slow-what-fps-should-i-expect): during loading
screens, `gfxinfo` showed **5 frames with a median frame time of 1000 ms**.
That measures how often those screens submit frames, not how gameplay would
render. The opening disclaimer is likewise a static screen (identical frames
over 12 s–45 s in the harness's own observations), so a near-zero frame rate
there says nothing about in-game performance either. 60 fps is not a target on
this stack; see the FAQ for the slow-TCG context.

> [!NOTE]
> Loading-screen and static-screen frame numbers are not gameplay FPS. Use
> animated screens only when comparing frame rates.

### RAM sampling (`zero-sail memsample`)

`zero-sail memsample` is a read-only measurement harness for the RAM audit
(host QEMU footprint + guest pressure over a bounded window). It never boots,
stops, or reconfigures QEMU and changes no launch argument; run it in a second
terminal concurrently with the run being measured (e.g. beside a running
battle):

```powershell
cargo run -- memsample --secs 1800 --interval 10 --out target/memsample-battle.jsonl
```

Each tick appends one JSONL line (`--out`, default `target/memsample.jsonl`)
with a timestamp and: host `qemu-system-x86_64` working set / private / peak
bytes (sysinfo, summed over matching processes; peak is the kernel
`PeakWorkingSetSize` on Windows, else the sampler's observed max), and guest
values over adb (`127.0.0.1:5555`, `--addr`/`--adb-port` override the target,
`--adb` pins the binary): `/proc/meminfo`
MemTotal/MemFree/MemAvailable/SwapTotal/SwapFree (KiB), `/proc/vmstat`
pswpin/pswpout, and `/sys/block/zram0/mm_stat` orig/compressed/used when
present. `--dumpsys` (off by default) also captures `dumpsys meminfo` per
tick. adb or guest failures degrade that tick's fields to null. Start it
before boot if you want the boot window too. At exit it prints the summary
that gates the memory A/Bs: minimum MemAvailable, maximum host working
set/private/peak, and pswpin/pswpout deltas over the window. Recorded outcome:
at 6144 MB, two battle windows gave min MemAvailable 3.30 GiB with zero
swap-out/LMK: PASS. The 6144 MB setting became the fgo-test/launcher default.
For a further balloon A/B (never run; work paused 2026-12-13), the same rule
applies: sustained min MemAvailable well above the amount to be removed, with
zero swap pressure.

## Building the in-guest diagnostics

Two pieces: `zero-sail prep strace-guest` (Rust) fetches the Alpine tools, and
`pcdump` is built from `tools/pcdump` as a static musl binary because
`eu-stack`'s per-tid `PTRACE_ATTACH` is denied in the guest shell domain, so
`pcdump` is the working sampler. It is SEIZE-based and sends no signals,
because SIGQUIT dumps crash under Houdini. Background: [troubleshooting.md
diagnostic tooling pointers](troubleshooting.md#diagnostic-tooling-pointers).

### Fetch the Alpine tools

```bash
cargo run -- prep strace-guest
```

Downloads Alpine x86_64 packages (musl binaries + shared libs) into
`images/strace-guest/` (gitignored): `strace` (+ musl loader/libc, elfutils
libdw/libelf/libasm, zlib, xz, libbz2, libzstd, musl-fts) for network/syscall
tracing of the game, and `eu-stack` (+ libstdc++/libgcc_s) for userspace stack
samples. The Rust port (`src/prep.rs`) shares the APK helpers with
`zero-sail prep linux-smoke` and caches APKs in `images/cache/`. The Rust prep
is the only strace path now.

### Build `pcdump`

Exactly as documented in the prep usage notes (POSIX shell form, run from the
repo root):

```bash
rustup target add x86_64-unknown-linux-musl
cd tools/pcdump && cargo build --release --target x86_64-unknown-linux-musl
cp target/x86_64-unknown-linux-musl/release/pcdump ../../images/strace-guest/
```

That places the static musl binary next to the fetched tools, where `fgo-test`
looks for it (it pushes `pcdump` into the guest fresh on every run, so a
rebuilt binary would take effect on the following run (no further runs; work
paused 2026-12-13)). The tool's own usage, from `tools/pcdump/src/main.rs`:

```text
pcdump <pid> [samples] [delay_ms]
```

It targets the leader thread plus every thread whose comm is `UnityMain`
(highest utime first), prints `/proc/<pid>/maps` first for host-side
symbolization, and samples RIP/SP/BP plus raw stack via ptrace
SEIZE/INTERRUPT/GETREGS. The harness invokes it as `pcdump <pid> 16 150` over
the serial shell.

### Build `guest-tools`

The last two shell helpers are ported to `tools/guest-tools` and run *inside*
the guest: `census-cap` (pre/post screencaps, head-ordered `top -H` census,
SurfaceFlinger `--latency` rings, meminfo/vmstat/HWC footer) and `dso-attr`
(drives `/data/local/tmp/stc/pcdump`, then attributes the dump with the same
`pcattr` code as `zero-sail attribute-pcdump`). From `tools/guest-tools`:

```bash
rustup target add x86_64-unknown-linux-musl
cargo build --release --target x86_64-unknown-linux-musl
adb push target/x86_64-unknown-linux-musl/release/zero-sail-guest-tools /data/local/tmp/
```

The binary is static musl (no bionic libraries, no Rust toolchain in the
guest); `rust-lld` is the linker (`.cargo/config.toml`), so the cross-build
works from Windows. With the guest booted (and `adb root` for `dso-attr`,
which ptrace-samples the game):

```bash
adb shell /data/local/tmp/zero-sail-guest-tools census-cap e5 15
adb shell /data/local/tmp/zero-sail-guest-tools dso-attr
adb pull /data/local/tmp/sf-loop target/   # -> target/sf-loop/
```

Both tools write under `/data/local/tmp/sf-loop/` by default (`--out-dir` /
`--out` to change) and print the absolute path they use: `adb shell` starts in
read-only `/`, so a cwd-relative default could not be created. Pulling into an
existing `target/` directory lands the files in `target/sf-loop/`, where
`zero-sail parse-anim <prefix>` reads the rings. `dso-attr --input FILE`
attributes an already-pulled capture. The `scripts/*.sh` originals stay in the
tree until these binaries are verified on-device (verification never happened;
work paused 2026-12-13).

## Run outputs and frame-file naming

Screendump frames in the screendump dir (default `images/fgo-test/`):

| File | Phase |
|---|---|
| `fgo-boot-fail.png` | Android did not reach `sys.boot_completed=1` before the boot timeout; run aborted before install |
| `fgo-install-fail.png` | `adb install-multiple` did not report Success (or `pm path` was empty); splits did not install |
| `fgo-launch-6s.png`, `fgo-launch-12s.png`, `fgo-launch-20s.png`, `fgo-launch-45s.png` | Timed captures after launch (monkey), before any drive taps. A game that renders briefly then crashes under its ARM bridge is caught here, which is why the first frames are this early |
| `fgo-drive-0.png` | Only if the immersive-mode confirmation was still up after 4 dismiss tap attempts |
| `fgo-drive-1.png` … `fgo-drive-5.png` | After each fixed drive tap: centre (advance splash), centre again, data-update START (right button, ~(0.64, 0.71)), centre, centre, with a screendump (and smaps) after each |
| `fgo-late-1.png` … `fgo-late-<rounds>.png` | Late-observation rounds (default `--rounds 8`): wait, tap (alternating centre / data-update START so late dialogs on slow guests still get tapped), wait, screendump + smaps. On TCG use many rounds |

Companion captures in the same dir: `fgo-logcat.txt`; `fgo-smaps-<label>.txt`
/ `fgo-maps-<label>.txt` with labels `45s`, `drive1`…`drive5`,
`late1`…`late<rounds>`; and, on Android-x86 when the serial-gated diagnostics
run, `fgo-pc.txt`, `fgo-stall-snapshot.txt`, `fgo-stall-snapshot2.txt`,
`fgo-strace.txt` (plus possibly pulled translator libs), and
`tombstone_00.txt` when the game crashed. `boot-android` separately writes its
PASS screendump to `images/android-boot.png` by default. Companion files in
the default `images/fgo-test/` are overwritten on every run as well:
`fgo-logcat.txt`, `fgo-smaps-*.txt`, and `fgo-maps-*.txt` included (so the
Android-x86 stall-point memory figures have no surviving artifact); use a
separate `--screendump-dir` per experiment/guest when prior captures must
survive.

> [!TIP]
> Use a separate `--screendump-dir` per experiment or guest when earlier
> captures must survive.

## Serial log caveats

- Default path `images/android-boot.log`, shared by `boot-android` and
  `fgo-test`. It is **removed at session start, so each run overwrites the
  previous run's log**. Copy it aside before a rerun if you need the old one.
  (The data-disk formatter uses its own `images/format-data.log`, also removed
  before its run.)
- Output is the guest console as mirrored over the serial socket (default port
  7777), including anything the harness types into a guest root shell.
- **Bliss guests have no console shell**, so there is no serial-root channel on
  them: the serial diag batch is never sent, the strace/PC/stall-snapshot
  diagnostics are skipped, and the serial log holds only whatever the guest
  kernel/console prints, not shell interaction. The core install/launch/drive
  flow works on all guests regardless. See [troubleshooting.md serial
  gating](troubleshooting.md#diagnostic-tooling-pointers) and [architecture.md
  driving the guest](architecture.md#driving-the-guest).

## QMP notes

Supervisor QMP lives at `127.0.0.1:4444` (default `qmp_port`) and is
**short-lived per operation**: each screendump, snapshot save and powerdown
makes a fresh connection, negotiates `qmp_capabilities`, issues one command,
and disconnects. An external, short-lived QMP client following the same
connect → capabilities → command pattern can therefore issue its own
`screendump` or `savevm` (the checkpoint trick behind
[snapshots.md](snapshots.md)) **between** supervisor calls, for example while
the supervisor is waiting out a long round.

The risk is collision: an external command issued while the supervisor's own
screendump, `savevm`, powerdown or quit is in progress can interfere with it
(concurrent monitor commands are not serialized for you, and `savevm` pauses
the guest while it writes multi-GiB state). Only connect between supervisor
operations, keep the external session short-lived, and disconnect promptly;
never race a supervisor screendump you can see landing in `fgo-test/`.

Under a VirGL/GL display QMP `screendump` is not a reliable frame source:
under headless `egl-headless,gl=on` + GL scanout it returns `no surface`
deterministically, and windowed `sdl,gl=on` (optimization.md P4) may show
black frames. Do not judge frames or FPS hashes from QMP there. Since
`5269df8` the supervisor automatically falls back to a loopback VNC/RFB
screendump for headless GL (unless `--vnc-port 0` disables it);
`adb screencap` (see [Manual captures](#manual-captures-over-adb)) remains the
independent cross-check. Research finding 2026-12-11; since `97cc990` headless
GL devices automatically use `-display egl-headless,gl=on` (`-display none`
fails virtio-gpu-gl realize), so `--vga-device` can emit GL devices in both
windowed and headless shapes.

## Measuring FPS (and why gfxinfo lies here)

The short version of the caveat is in [gfxinfo and frame-time
readings](#gfxinfo-and-frame-time-readings) above; here is the measured form
of it, plus the repeatable alternative. On 2026-12-11, on the Bliss 16 TCG run
at the title/LOADING screens, `dumpsys gfxinfo` reported only **5 frames** in
its window (**median 1000 ms** frame time, GPU 1 ms) on a `ViewRootImpl` with
`visibility=0`. That surface undercounts Unity's own surface, so gfxinfo alone
is **not** a reliable FPS number for this game: it can report a near-zero
submission count for a window whose screen (see below) visibly animates.

### Frame-hash burst (`zero-sail measure-fps`)

```bash
cargo run -- measure-fps --seconds 30 --interval 0.25
```

Defaults: `--port 4444`, `--seconds 30`, `--interval 0.25`,
`--out images/fps-burst`. The tool holds one QMP connection to
`127.0.0.1:<port>` for the burst, negotiates `qmp_capabilities`, then
repeatedly issues `screendump` (PNG first, PPM fallback, the supervisor's
format order; unlike the supervisor, this tool holds one QMP connection for
the whole burst) at `--interval` for the window. It never sends a QMP
quit/shutdown command; it disconnects when done. Because the connection is
held for the whole burst, run it between supervisor operations, per the [QMP
notes](#qmp-notes) above. Do not run it while a supervisor screendump or
snapshot is expected to land. Each frame is saved as
`frame-<index>-<timestamp>-t<elapsed>s.png` (`.ppm` on the fallback path) and
hashed with SHA-256 over its raw bytes; a per-frame line reports whether the
hash changed from the previous frame and how long that dump took.

The closing summary block (pasteable into docs/PRs) reports:

- **frames captured**, **distinct hashes**, and the **distinct-frame ratio**
  (distinct / frames captured);
- **frames differing from previous** (changed consecutive pairs);
- **elapsed** (first dump start to last dump end), the **screendump time total**
  (mean/min/max per dump), **elapsed excluding screendump time** (elapsed minus
  that total), and the **effective sampling rate** (frames / elapsed);
- **estimated animated FPS** = distinct hashes / elapsed, plus the same figure
  excluding screendump time, and a **consecutive-change FPS**.

How to read it:

- The distinct-frame FPS is an **optimistic sampled-frame rate**, not a
  renderer-reported number: every distinct sampled frame is counted as if it
  were a newly rendered frame. It is not a strict upper bound for repeating
  frames, whose repeats between samples are missed. It is also sampling-capped
  at 1/interval (~4 samples/s at the default 0.25 s), so a distinct-frame ratio
  near 1.000 means the measurement saturated. Shorten `--interval` and rerun
  before comparing (unless per-dump durations already exceed the interval, in
  which case the burst is dump-bound and shortening will not help; the printed
  effective sampling rate is the honest cap).
- Identical consecutive hashes are ambiguous: they may mean a static scene, or
  rendering slower than the sampling interval (sub-frame-rate). This method
  cannot tell those apart.
- A screendump pauses/occupies the guest briefly and takes time itself, which is
  why per-dump durations are recorded. The headline FPS uses wall-clock elapsed;
  the excluding-screendump-time figure subtracts the summed dump durations, but
  only part of a dump may pause the guest, so treat that subtraction as an
  approximation. If screendump time dominates the burst (≥90% of elapsed, or a
  one-frame burst), the tool marks that figure "not meaningful" instead of
  printing an inflated number. A burst mixing PNG and PPM frames also gets a
  caution: hashes cover raw encoded bytes, so a format switch can look like a
  picture change.
- Valid targets are animated screens: the title screen (drifting diamond
  particles over a cloud background) and login, if reached. Static screens
  under-read: the LOADING spinner has only a few states, and the opening
  disclaimer is static. A near-zero estimate there says nothing about rendering
  speed.

### Live overlay (`zero-sail fps-overlay`)

For watching while a guest runs, `zero-sail fps-overlay` (Rust) uses the same
screendump-hash method continuously and prints the estimate to the console:

```bash
cargo run -- fps-overlay --interval 0.5
```

Each line shows the sampled frame-change rate over a sliding window
(`--window-seconds`, default 10 s), the distinct-hash rate/ratio, effective
sampling rate vs cap, mean/max screendump durations, PNG/PPM counts, failures,
and QMP guest status (so a guest paused by an external `savevm` is visible).
Each dump uses a short-lived QMP connection, released between dumps, so a
concurrent supervisor screendump is not starved; transient failures back off
instead of ending the overlay. `--out` picks the directory for the two
alternating frame files (default `images/fps-overlay/`), `--duration N` stops
after N seconds (otherwise Ctrl-C). It never quits QEMU. Stopping only
disconnects. Frequent dumps contend with supervisor QMP operations, so prefer
`--interval 0.5` during long supervisor runs and run bursts between supervisor
operations when you need undisturbed timings.

The old Python overlay's Tk window, `--integrate` click-through graph panel
and `--title-only` QEMU-title mode are not ported: they are dev-only
presentation, and the sampled estimate is the useful part.

### Title-screen FPS method: SF `--latency` + thread census (2026-12-11)

Measure on an **animated** screen (title art, not LOADING/disclaimer),
untouched; use a ≥60 s hold for a sustained claim.

- **BLAST layer name:** list layers and query the game's
  `SurfaceView[com.aniplex.fategrandorder/…](BLAST)#0` layer via
  `dumpsys SurfaceFlinger --latency '<BLAST layer>'`. The similarly named
  `ActivityRecordInputSink …` layer returns all-zero rows and measures nothing.
- **Ring-buffer caveat:** `--latency` keeps only the last 127 presented frames
  (~4 s at 30 fps), so its median present interval is a final-window number, not
  a 60 s sustained FPS. Discard zero timestamps, the first interval, and
  intervals >1000 ms (scene-cut/stale-ring mixing); corroborate sustained claims
  with a `--timestats` window over the hold, or word the claim as the
  final-window median.
- **Supervisor taps straddle title:** drive/late taps fire on timers during a
  hold; a tap landing mid-measurement makes the window scene-mixed. Discard and
  rerun, unless A/B screencaps prove title throughout.
- **Thread census:** sample per-thread `comm`+`stat` ~20 s apart and delta
  utime+stime (fields 14/15, after the last `)`):

  ```bash
  pid=$(pidof com.aniplex.fategrandorder); for d in /proc/$pid/task/*; do echo "== $(basename $d) $(cat $d/comm)"; cat $d/stat; done
  ```

Write braced `${12}`-style field forms in the guest shell, never bare `$12`
(`$12` expands as `${1}2`); divide tick deltas by `USER_HZ` (probe
`getconf CLK_TCK`, else state the assumed 100) and elapsed seconds for
cores/thread.

- **Clean-segment check (2026-12-11 r4, Bliss 15 arm64 WHPX, untapped
  `--hold-open` dwell):** title (SF `--latency` BLAST layer, tail-40, 127/127
  valid) median 32.711 ms = **30.57 FPS**, period identical; census 1.454 cores
  total, UnityMain 0.415. Battle dwell: median **30.57 FPS col2 / 28.65 col3**,
  period ~28.4 FPS; census 2.711 cores total, UnityMain 0.729. Ring-window/tail
  numbers, not by themselves sustained-FPS claims.
- **Tail-slice bug found+fixed (r4 measurement script):** a PowerShell `..`
  precedence bug in the tail slice was fixed by computing
  `$tailStart`/`$tailEnd` first (`$allRows[$tailStart..$tailEnd]`); pre-fix tail
  slices should be recomputed, not quoted.
- **Attack-animation FPS (2026-12-11 evening, Bliss 15 arm64 WHPX):** SF
  `--latency` BLAST tail-40, window proven by pre/post screencaps (card-burst →
  3rd Attack Arts) + enemy HP delta. r5 period-avg **8.83 FPS (113.2 ms)** /
  tail-median 13.10 FPS (76.3 ms) / full-window median 18.3 FPS; r6 same-session
  baseline anim@800 period 7.34 FPS (136.2 ms) / median 11.46 FPS (87.2 ms).
  Zero frames ≤20 ms in the animation window (never exceeds the cap during
  combat); dwell stays 30.57 FPS. Interpretation: raster/CPU-bound during
  effects, not vsync-cap-bound.
- **Mid-battle `wm size` downscale lesson (2026-12-11 evening):**
  `wm size 640x480` set mid-battle only letterboxed. The Unity surface does not
  resize live (system restart-app toast), so that attempt is invalid as a raster
  test. Correct method (set size before app launch) was never measured.
  Pre-launch downscale stayed untried and deprioritized (fill is not the wall;
  work paused 2026-12-13).
- **TailRows param-collision note (2026-12-11 evening):** a `$tailRows`
  parameter collision in the temp `measure_fps` script was fixed live (temp
  script only, distinct from the r4 `..` bug above); any pre-fix tail slices
  from that script should be recomputed, not quoted.
- **Ring recapture caveat (2026-12-12, combat rings `b-*`/`e5*`):** the
  127-frame SF ring overlaps between files at the ~5 s cadence (actual ~5.05 s):
  32% of timestamps repeat and ~42% of >50 ms "spikes" are recaptures of the
  same frame (`b-*` set: 1002 raw → 581 unique). Dedupe by timestamp before
  quoting spike totals; per-file medians are unaffected. `anim-cap-*` files are
  byte-identical to `b-*` (same SHA-256). They are not an independent capture
  and not a menu baseline.
- **Dwell "median" is a tail statistic:** the quoted dwell median is the median
  of the 40 slowest frames, not the full distribution; the recomputed `b-*`
  dwell mean is 36.9 ms. Name which statistic a number is before comparing
  configs.
- **DSO attribution tooling (2026-12-12):** `tools/pcdump` (SEIZE sampler) works
  under `adb root` + Permissive SELinux; `zero-sail-guest-tools dso-attr` drives
  it and attributes the dump with the shared `pcattr` core
  (`zero-sail attribute-pcdump` on the host) mapping SAMPLE RIP values (x86_64
  `R64` index 16) through the dumped maps. Combat result on UnityMain (250
  samples): 80.4% `libhoudini.so`, 2.4% `libtcb.so`, 10.8% JIT arena
  (`[anon:Mem_0x20000000]`), 6.0% `libc.so`, 0.4% `libart.so`; zero samples in
  libunity/Mesa/virgl/SF. The pegged vCPU is the ARM translator runtime (~93%
  combined with the JIT arena).
- **One-command combat bracket:**
  `zero-sail-guest-tools census-cap <prefix> <n>` (formerly
  `scripts/census-cap.sh`) = pre/post screencaps + head-ordered `top -H` census
  - SF `--latency` BLAST ring; parse with `zero-sail parse-anim <prefix>`.
- **Attack-window interpretation update (2026-12-12):** the r5/r6
  "raster/CPU-bound" reading is refined by attribution. Under VirGL the
  attack-effect cost is dominated by Houdini translation (translator runtime +
  JIT arena ≈93% of UnityMain samples), not rasterization; the fill-rate lever
  (in-game 低解像度) measures flat (ring `e5e`). See the field log in
  [optimization.md](optimization.md).

### What to expect

Set expectations from the stack, not from the number: Bliss 16's arm64
workload is translated by `ndk_translation` and then emulated by TCG (QEMU
software emulation), so **60 fps is not a target** (see
[faq.md](faq.md#why-is-tcg-so-slow-what-fps-should-i-expect)). Compare
configurations relatively: hold the screen, window, interval, and guest
configuration constant, and compare distinct-FPS/distinct ratio together with
LOADING minutes (how long loading takes), not absolute FPS. A config that
doubles the distinct-frame rate and halves LOADING time is a real improvement
even if both absolute numbers are far from 60.

## See also

- [Troubleshooting](troubleshooting.md): symptom → cause → fix/diagnostic.
- [Architecture](architecture.md): QMP/serial/adb driving, where outputs land.
- [User guide](user-guide.md): first run, screens you will see, timings.
- [Snapshots](snapshots.md): `savevm`/`-loadvm` mechanics and tag discipline.
