# Troubleshooting

Symptom → cause → fix/diagnostic, from README and code evidence only.
Where a fix is recorded, it is already the harness default; this page
explains the signature so a recurrence is recognisable. Entries record
full failure signatures and may quote Phase 4 numbers as evidence;
[README Phase 4 results](../README.md#phase-4-results-so-far) remains
the results summary.

## WHPX crashes with `-cpu host` or `max` (xsave / VP exit)

- **Symptom:** QEMU fails with `failed to get xsave state` /
  `Unexpected VP exit code 4` once the guest uses XSAVE/AVX.
- **Cause:** A WHPX XSAVE bug on this host/QEMU build (comment in
  `src/main.rs`): `-cpu host`/`max` expose XSAVE state WHPX mishandles.
- **Fix:** Keep a no-XSAVE-exposure `qemu64`-family `-cpu` for
  `boot-android`/`fgo-test` (the `bliss` profile default is the
  enriched form; explicit `--cpu qemu64` overrides it). Use
  `cargo run -- plan` to inspect the exact command line before
  overriding `--cpu`.
- **Update 2026-12-11:** Upstream QEMU merged XSAVE-state /
  CPUID[0xD] reporting fixes after 11.1.0 (commits `3e985595ce`,
  `b63d6420ad`) which reportedly resolve `failed to get xsave
  state`; see issues
  [#5031](https://gitlab.com/qemu-project/qemu/-/work_items/5031)
  and [#4196](https://gitlab.com/qemu-project/qemu/-/work_items/4196).
  Tested locally 2026-12-11 on the post-fix Weil build
  (`qemu-w64-setup-20261211`, self-reporting QEMU 11.1.93 /
  v11.2.0-rc3-12140-g4b87b3e9ee, via `ZERO_SAIL_QEMU`): Bliss 16
  WHPX boots with F16C+XSAVE exposed (no XSAVE VP-exit; only
  repeated `WHPX: Failed to set register 00002095, hr=c0350005`
  warnings), but the game still SIGILLs at `ConvertF16F32+15`;
  Bliss 16 arm64 remains TCG-only here. The failure signatures
  above remain the recorded behaviour of QEMU 11.1.0 on this host.

<a id="ndk_translation-khasf16c-abort-and-sigill-with-vex-bliss-16"></a>

## `ndk_translation` kHasF16C abort, and SIGILL with VEX (Bliss 16)

- **Symptom:** Under WHPX, the arm64 bundle aborts with
  `CHECK failed: HostPlatform::kHasF16C`; adding
  `+f16c/+sse4.2/+avx/+xsave` via `-cpu` changes the failure to SIGILL
  at the F16C convert itself. Retested 2026-12-11 with
  `+f16c,+xsave` but **no AVX** (legacy XSAVE only):
  `ndk_translation: Cannot process signal 4` → SIGABRT in the Unity
  Job.Worker thread, backtrace at `ConvertF16F32+15`; still SIGILL.
  Exposing XSAVE without AVX does not rescue the VEX.128 F16C path
  under WHPX on this host.
  Retested on the post-fix Weil binary 2026-12-11: identical
  SIGILL (see XSAVE update above).
- **Cause:** VEX execution is broken under WHPX on this host; the
  same XSAVE limitation as above (README).
  `libndk_translation` therefore cannot get a working F16C path there.
- **Fix:** Use the known-working TCG form for Bliss 16:
  `--accel tcg --cpu max` (see [usage.md](usage.md) and
  [guests.md](guests.md#accel--cpu-constraints)). Expect slow,
  software-emulated runs; allow many `--rounds`.

## Keyguard lock after snapshot restore

- **Symptom:** A snapshot-restored Bliss 16 guest stays on the lock
  screen; `wm dismiss-keyguard` + MENU keyevent alone do not unlock it.
- **Cause:** Observed live on restored guests; keyguard re-engages
  during long installs too (code comments in `run_fgo_test`).
- **Fix:** The harness appends a swipe-up:
  `input swipe 512 720 512 250 400` at 1024×768, to both unlock
  sequences (after boot and again right before launch). If driving by
  hand, send `wm dismiss-keyguard; input keyevent 82` followed by that
  swipe.

## Immersive-mode cling steals focus

- **Symptom:** The `ImmersiveModeConfirmation` window ("Viewing full
  screen") keeps focus for the whole run; taps behind it do nothing,
  and BACK is a designed no-op on that window.
- **Fix (already in the harness, seeded before launch):**
  `settings put secure immersive_mode_confirmations confirmed` (the
  literal, case-sensitive string) plus
  `policy_control immersive.preconfirms=<game package>` when unset.
- **Reactive fallback:** tap GOT IT at its glyph centre, ~(617,202)
  at 1024×768 (the drive loop in `supervisor.rs` tries fractions
  around `(0.603, 0.263)`). Taps lower on the bubble (y≈261–269) miss
  and pass through to the game.

## CRIWARE crash on a null sample rate (no audio device)

- **Symptom:** ~7 s after launch, `Integer.parseInt(null)` leads to an
  ART abort in FGO's CRIWARE init (surfaced in code as a pending
  `NumberFormatException`, then a UnityMain abort signature).
- **Cause:** With no guest sound device,
  `AudioManager.PROPERTY_OUTPUT_SAMPLE_RATE` is null.
- **Fix:** Android boots attach `intel-hda` + `hda-duplex` by default
  (`main.rs`), with the host platform's audio backend (`dsound` on
  Windows), so the guest HAL enumerates an output. `--audio-backend
  none` gives the old silent backend, `--audio-device` overrides the
  model, and `--audio-device none` removes the device again, which
  reproduces this crash. `fgo-test` logs `dumpsys audio` sample lines as
  evidence either way.

## Audio mutes while dragging the SDL window (Windows)

Dragging the QEMU SDL window silences audio (with the `dsound` backend it
also stutters); sound resumes when the drag stops. Cause: on Windows a
window move enters a modal move loop that blocks QEMU's SDL event/audio
servicing. A bigger host buffer is not an option in this build (audio
drivers: `none`/`dbus`/`dsound`/`jack`/`sdl`/`spice`/`wav`; `dsound`
rejects `buffer-length` as unexpected, and `sdl` audio mutes during drag
too); GTK is available as a display backend, but the harness hardcodes
`-display sdl`. Workaround: do not drag the window while audio matters.
Gameplay is unaffected because input goes through the separate touch
bridge.

## adb not ready during long TCG boots (normal)

- **Symptom:** During a long TCG boot, adb shows no ready device even
  though the guest display already shows a logo.
- **Why it is normal:** A logo proves display code ran, not that adbd
  is up. The pass signal is `getprop sys.boot_completed=1` over adb:
  `wait_boot_completed` polls `adb connect` + that property and
  tolerates empty replies until then (since `f1b8c12`: first attempt
  5 s, then 2 s cadence once adbd answers, batched release/model;
  before that it was first attempt ~15 s, then every 10 s). On Android-x86,
  adbd-on-TCP itself is only started by the
  serial setup commands (see [architecture.md](architecture.md#driving-the-guest)).
- **Fix/diagnostic:** Wait for `boot_completed`, not the screendump;
  give TCG runs a long `--timeout` (the [usage](usage.md) snapshot
  example uses 900 s cold / 300 s restore). Do not mistake an early
  adb-empty window for a boot failure.

## 32-bit VA exhaustion signature: `malloc(16777240)`

Record moved to [Bliss 15 ARM32 experiments](experiments/bliss15-arm32.md#va-exhaustion-title-load-crash).

## Android-x86 Houdini stall signature (zero syscalls)

Record moved to [Android-x86 9 experiments](experiments/android-x86-9.md#post-disclaimer-stall).

## Houdini transplant ABI failure: version-tag mismatch (Android-x86 9)

Record moved to [Android-x86 9 experiments: Houdini 12 transplant](experiments/android-x86-9.md#houdini-12-transplant).
`fix2` and `fix2diag` were never live-tested (NOT TESTED); Fix1 is the zip change
proven live. See also the [Android-x86 stall](experiments/android-x86-9.md#post-disclaimer-stall).

## Clicks in the SDL window do not reach the guest

**Symptom.** The QEMU window is visible and focused, clicks appear
to do nothing (no UI reaction in the game), and `adb shell
getevent -l` shows no button events when clicking.

**Cause (QEMU 11.1/11.2 Windows builds).** Both "seamless cursor"
window shapes drop mouse *button* events. The `usb-tablet`
soft-grab (absolute device) loses them; motion reaches the guest
but `EV_KEY` never does (SDL issue #5301 family: BUTTONUP loss
around grab transitions, plus a static button-state latch in
`ui/sdl2.c` that swallows later clicks once desynced); and
`show-cursor=on` + click-to-grab kills button delivery as well.
Live-proven 2026-12-12 on Bliss 15 with three-layer instrumentation
(Windows low-level mouse hook → QEMU window-title grab state →
guest `getevent`). The classic plain `-display sdl` shape delivers
buttons correctly: click 1 grabs, click 2+ arrive as `BTN_MOUSE`.
Zero-sail now always uses the classic shape (`--no-grab` is a
deprecated no-op that prints a note).

**UX note.** With the classic shape the first click in the window
only grabs the pointer (it is not forwarded as a tap); Ctrl+Alt+G
releases the grab. This is standard QEMU behavior, not a bug.

**Resolution; seamless mouse for touch-only games
(`zero-sail bridge`).** The Rust bridge (`src/bridge.rs`) is the shipped
path. FGO's Unity UI reads `Input.touches`
and ignores mouse-source `BTN_MOUSE` (live-proven 2026-12-12: a
delivered `BTN_MOUSE` click on a dialog button did nothing while an
`adb input tap` at the same coordinates worked), so no correct
mouse shape can drive it alone. The working path is a host-side
bridge: a `WH_MOUSE_LL` hook **swallows** button events inside the
QEMU client rect; QEMU never sees the click, never grabs, the
cursor never warps; passes motion through (aim freely), maps
client pixels to guest pixels via `wm size`, and injects
`adb input touchscreen tap`/`swipe` (the touchscreen source is
load-bearing: live A/B showed FGO ignoring plain `input tap` while
delivering the touchscreen form at the same coordinates), real
TouchEvents the game accepts. It re-creates
click-to-focus with a synthetic Alt keypress (unlocks the Windows
foreground lock) + `SetForegroundWindow`, fired only for in-window
clicks and skipped when already focused, so it never steals focus.
User-verified 2026-12-12: taps land at true varied positions and the
window focuses on click; no Ctrl+Alt+G, no title-bar clicking.
Usage: [user-guide](user-guide.md).

**Fixed issue; wheel scroll delivered a zero delta (three root
causes, all fixed in the Rust bridge).** The decode read the low word of
`MSLLHOOKSTRUCT.mouseData` (key state, always 0) instead of the signed
high word (`(short)((d.mouseData >> 16) & 0xFFFF)`). Next, Windows
PowerShell 5.1; the original bridge's host; has no
`[Environment]::TickCount64` (silent `$null`), so the wheel idle
debounce never flushed, the 15 s heartbeat never fired, and the window
re-find throttle stayed permanently on (the Rust bridge uses
`std::time::Instant`, which cannot have that class of bug). Finally,
`(Get-NowMs - $x)` parsed as a **command call**, not subtraction, so the
PowerShell version wrote every use as `((Get-NowMs) - $x)`. If the
wheel does nothing, run the bridge by hand and watch its console
`scroll #N guest(...)` line: absent means host-side, present means
guest-side (auto-spawned bridges discard their output).

**Diagnosing a suspected input failure.** Three layers, cheapest
first: (1) guest; `adb shell getevent -l` (needs `adb root` on
Bliss) while clicking: motion without buttons points at the
QEMU/SDL bug above; nothing at all points further down. (2) host;
`zero-sail input-probe --list-windows` (Rust), then `--actions 'click
0.5,0.5'`: it focuses the window, synthesizes the click, and
reports pixel deltas. (3) if the probe reports success but the
guest sees nothing, a Windows low-level mouse hook (`WH_MOUSE_LL`)
script shows whether Windows receives the injected buttons at the
right coordinates at all.

## MediaProvider crash-loop on the ISO volume label (`Invalid volume name`)

- **Symptom:** FGO asks to re-download its data although the data disk
  is intact and `/data/media` still holds the files. `/storage/emulated`
  and `/sdcard` are gone, so `adb shell ls /sdcard/Android/data` fails.
  It varies per boot (works on some) because it depends on a boot race.
- **Cause:** On the Bliss 15 guest, MediaProvider crash-loops with
  `java.lang.IllegalArgumentException: Invalid volume name:
  blissos-15.9.2_(x86_64)` (thrown by
  `MediaStore.checkArgumentVolumeName`). The name is derived from the
  boot ISO's volume label `BlissOS-15.9.2 (x86_64)` (vold logs
  `LABEL="BlissOS-15.9.2 (x86_64)" TYPE="iso9660"`); parentheses and
  dots are not valid in an Android volume name. When MediaProvider dies,
  the FUSE `/sdcard` mount dies with it and `/storage/emulated`
  disappears. This kernel has no sdcardfs fallback
  (`persist.sys.sdcardfs=force_off`, `ro.sys.sdcardfs=false`), so
  nothing re-mounts it.
- **Workaround:** Reboot until `/sdcard` mounts, or accept the in-game
  re-download.
- **Durable fix:** Rename the ISO volume identifier to an Android-valid
  name such as `BLISSOS_15` in both the primary volume descriptor (PVD,
  sector 16, ASCII) and the Joliet supplementary volume descriptor
  (SVD, sector 18, UTF-16BE, 32 bytes at offset +40). The in-tree Rust
  tool `tools/iso-label` does this with the VM shut down:
  `iso-label <ISO> --set BLISSOS_15` (add `--dry-run` to preview; it
  writes an `<ISO>.label-backup` first); see
  [tools/iso-label/README.md](../tools/iso-label/README.md).
- **Verify `/sdcard/Android/data` is mounted:**
  - `adb shell ls -d /sdcard/Android/data /storage/emulated/0/Android/data`
    prints both paths (a broken boot fails with "No such file or
    directory").
  - `adb shell mount | grep -i fuse` shows the FUSE mount backing
    `/storage/emulated`.
  - `adb logcat -d | grep -E 'Invalid volume name|MediaProvider'` is
    clean on a boot that mounted; the crash-loop lines appear on a
    broken boot.

> [!CAUTION]
> The ISO label tool changes the ISO and must run with the VM shut down.
> It writes an `<ISO>.label-backup` first. Keep that backup until the
> renamed label is verified on a boot.

## Diagnostic tooling pointers

Tooling notes live in [diagnostics.md](diagnostics.md); this list keeps
the gating summary and the details not restated there:

- **Guest strace prep:** `zero-sail prep strace-guest` fetches the
  in-guest strace/eu-stack tools into `images/strace-guest/`;
  `fgo-test` runs a 30 s network strace when they are present and the
  serial shell answered.
- **`tools/pcdump` SEIZE sampler:** `pcdump <pid> [samples] [delay_ms]`
  samples RIP/SP/BP + stack via ptrace; `fgo-test` pulls its samples to
  `images/fgo-test/fgo-pc.txt`.
- **`tools/guest-tools` in-guest helpers:** `census-cap` / `dso-attr`
  (static musl binary pushed to `/data/local/tmp/`); build recipe in
  [diagnostics.md](diagnostics.md#build-guest-tools).
- **smaps captures:** `fgo-test` records `fgo-smaps-<label>.txt` /
  `fgo-maps-<label>.txt` at 45 s, each drive tap, and late rounds
  (needs adb root or a permissive guest).
- **Window input probe:** `zero-sail input-probe` (Rust) finds and focuses
  the QEMU window, synthesizes `click`/`drag`/`key` at fractional client
  coordinates (`px:` for client pixels), and reports before/after
  full-frame pixel diffs (BMP snapshots). It positions the cursor with
  `SetCursorPos` (raw screen coordinates) because the old SendInput
  ABSOLUTE normalization mapped to the primary monitor on
  multi-monitor hosts, landing clicks at the wrong screen position
  (removed 2026-12-12). See
  [clicks do not reach the guest](#clicks-in-the-sdl-window-do-not-reach-the-guest).
- **Serial gating:** strace/PC/stall-snapshot diagnostics run only when
  the serial console shell answered (`serial_diag_sent`), i.e. only on
  Android-x86 9; Bliss has no console shell, while the core
  install/launch/drive flow works on all guests. `--rounds N` shortens
  the late-observation phase.
