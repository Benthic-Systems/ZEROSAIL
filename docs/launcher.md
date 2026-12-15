# Interactive launchers (`zero-sail play` / `zero-sail gui`)

`zero-sail play` is the interactive TUI launcher and `zero-sail gui`
is its egui window twin: pick a guest profile,
start and stop the VM, edit per-profile QEMU settings, and tail the
serial log. The TUI additionally launches FGO and manages disk
checkpoints from inside the launcher; the GUI currently starts/stops
the VM only (FGO launch and checkpoints stay on the CLI/TUI). Both are thin front ends over the
existing launch and checkpoint code paths - neither builds a QEMU command
line of its own, and both share `images/launcher-settings.json`
(`--config` overrides it in each):

![Zero Sail GUI launcher: guest profiles on the left, per-profile
QEMU settings on the right, serial log at the bottom](assets/gui-polish.png)

*`gui` on an empty checkout: every profile reads "missing" until
`zero-sail prep`/`setup` provides the guest files.*

- **Start VM** runs `supervisor::AndroidSession::spawn` (the same path as
  `boot-android`/`fgo-test`: input validation, data-disk creation and
  formatting, serial link, mouse bridge) on a worker thread, so the UI
  keeps rendering while the guest boots.
- **Stop VM** runs `AndroidSession::shutdown` (the existing graceful
  ladder: ACPI powerdown, QMP quit, then kill) on a worker thread.
- **Checkpoints** call the `launcher` disk-file functions used by
  `zero-sail checkpoint` (`save`/`list`/`restore`/`delete` under
  `images/checkpoints/`).

The UI state machine lives in `src/tui.rs`: key handling returns `Effect`
values instead of performing side effects, and background work reports back
through channels. That is what lets the unit tests drive it with ratatui's
`TestBackend` without ever starting QEMU.

## Usage

```text
zero-sail play [--guest NAME] [--config PATH]
zero-sail gui  [--guest NAME] [--config PATH]
```

- `--guest NAME` selects the initial profile row (`android-x86` default,
  `bliss`, `bliss16`).
- `--config PATH` overrides the settings file (default
  `images/launcher-settings.json`).
- `play --help` prints the short usage without opening the TUI.
- The TUI needs an interactive terminal; a piped stdout fails immediately
  with a message instead of trying raw mode.
- `gui` opens its own window (no terminal needed), shows the same
  profile/settings/start-stop controls plus a live serial-log tail,
  and checks for a newer release in the background on startup
  (an "Update available" banner with an Update button; see
  [packaging.md](packaging.md#6-self-update-mvp-implemented-2026-12-12)).
- `gui` embeds the ZEROSAIL brand fonts from `assets/fonts/`: Chakra Petch
  SemiBold for titles, IBM Plex Sans for body text and IBM Plex Mono for
  telemetry and the serial log. egui's bundled fonts stay as glyph
  fallbacks, and the SIL OFL license texts sit beside the font files.

Requires the guest's kernel/initrd/ISO under `images/` (run
`zero-sail setup` first) and, for FGO, your own splits under `images/fgo/`.

## Screens

### Home

Left pane: the three guest profiles with a readiness line per profile
(`kernel`, `initrd`, `ISO`, `disk` present under `images/`) and the FGO
splits entry (`images/fgo/<abi>/` with APKs). Right pane: the actions -
Start VM, Stop VM, Launch FGO, Settings, Checkpoints, Logs, Quit. The
header shows the VM state (stopped / starting / running / stopping), the
profile, the adb address while running, and the uptime.

**Launch FGO** starts the VM if it is stopped (queueing the launch for
~20 s after the VM process is up), or runs `adb connect 127.0.0.1:5555`
plus a `monkey` launch of `com.aniplex.fategrandorder` against a running
VM. There is no boot-completion wait in the MVP, so on a cold boot the
first attempt can fail - start FGO again once Android is up.

### Settings

Per-profile overrides layered on the profile launch shape:

| Field | Meaning |
|---|---|
| Memory (MB) | guest RAM (`-m`), 1024..65536 in 1024 steps |
| SMP | vCPU count (`-smp`), 1..32 |
| Accel | QEMU accelerator override; empty = `auto` (probe recommendation). Edited in `gui`; the TUI has no field for it and round-trips a stored value unchanged |
| CPU | `-cpu` model; empty = profile default |
| Renderer | `software` (default VGA) or `virgl` (`virtio-vga-gl` + the verified minigbm/arcvm append fragment; Bliss profiles only - android-x86 stays software) |
| Video | `window` (SDL) or `headless` |
| Append override | replaces the whole `-append` kernel cmdline when non-empty |
| Audio backend | `default (<host platform>)`, a backend name, or `none` |
| Machine | QEMU machine type (`-M`); empty = profile base (`q35`). Cycles `q35` -> `pc`; a custom value can be typed |
| VGA device | explicit `-device` VGA model; empty = renderer-derived (`virtio-vga-gl` for VirGL, QEMU default for software). An explicit value wins over the renderer for the device only: the renderer still controls the append fragment |
| Audio device | sound device model; empty = profile base (`intel-hda`), `none` = no sound device (CLI `--audio-device none` parity: this re-exposes the CRIWARE null-sample-rate crash) |
| USB tablet | experimental `qemu-xhci` + `usb-tablet` touch path, windowed only and ignored headless; default off |
| RAM guard (GiB) | strict host-RAM guard margin; off = warn-only (supervisor default 4 GiB margin), a stepped value refuses spawn below guest RAM + that margin (`+0` = guest RAM alone must fit). Right from off enters +4 GiB, left from +0 returns to off; capped at 64 |

In the TUI, changes are saved when you press `s` or leave the screen
with `Esc`; in `gui`, edits mark the settings dirty and are written
by **Save settings** (starting the VM saves them first if dirty).
Either way they are loaded again the next time a launcher starts.
Checkpoint and other CLI commands are unaffected by the file (it is
launcher-only).

Deliberately **not** settings fields (deferred knobs, recorded in the
`ProfileSettings` doc comment in `src/tui.rs`): snapshot actions
(`--loadvm` / `--snapshot-after-boot` / `--snapshot-before-shutdown`)
are per-launch one-shots, not persisted values: a stored tag would
restore/capture on every launch, and they still need a snapshot-tag
picker plus a capture-tuple match warning; the QMP/adb/serial/VNC
ports stay fixed launch-shape allocations (4444/5555/7777); and the
input bridge (auto/on/off) still needs a tri-state editor keyed to
the Video mode, which neither launcher has yet.

### Checkpoints

Lists `images/checkpoints/*.qcow2` (name, profile, size, created, sha256
state). `s` saves a checkpoint of the selected profile's data disk (name
prompt), `r` restores the selected checkpoint (confirmation; keeps a
`.bak`), `d` deletes it (confirmation), `v` toggles sha256
re-verification, `R` refreshes. Checkpoint operations require the VM to be
stopped - the data disk is locked while QEMU runs.

### Logs

Tails the serial log (`images/android-boot.log`, the launch shape's
serial file). While the VM runs, the TUI drains the serial socket every
tick (the same pump the blocking boot path uses), so the log is actually
written, the guest console keeps flowing, and the diagnostic batch still
runs on Android-x86. Follow mode refreshes every tick; scrolling pauses
it.

QEMU's own stdout/stderr is captured separately in `target/qemu-play.log`
(while the TUI owns the terminal) and its tail is shown in the status line
on VM failures.

## Keybindings

| Context | Keys |
|---|---|
| everywhere | `Ctrl-C` quit |
| Home | `Tab` switch pane, `Up`/`Down` or `j`/`k` move, `Enter` select, `q` quit |
| Home hotkeys | `s` start, `x` stop, `f` launch FGO, `g` settings, `c` checkpoints, `l` logs |
| Settings | `Up`/`Down` field, `Left`/`Right` adjust, `Enter` edit text / cycle, `s` save, `Esc` save + back |
| Text edit | characters, `Backspace`, `Enter` commit, `Esc` cancel |
| Checkpoints | `Up`/`Down` select, `s` save, `r` restore, `d` delete, `v` verify, `R` refresh, `Esc` back |
| Logs | `Up`/`Down`, `PgUp`/`PgDn`, `g` top, `G` tail, `f` follow, `Esc` back |
| Prompt / confirm | prompt: `Enter` accept, `Esc` cancel; confirm: `y` / `n` (`Enter` does not confirm) |

## Config file

Default path: `images/launcher-settings.json` (cwd-relative, like every
other `images/...` path; `--config` overrides). Missing file = defaults;
malformed JSON is reported and the launcher falls back to defaults
(leaving the file untouched until a save).

```json
{
  "version": 0,
  "profiles": {
    "bliss": {
      "memory_mb": 12288,
      "smp": 6,
      "cpu": "qemu64,+ssse3,+sse4.1,+sse4.2,+popcnt,+aes,+pclmulqdq",
      "renderer": "virgl",
      "video": "window",
      "append_override": null,
      "audio_backend": "none",
      "machine": null,
      "vga_device": null,
      "audio_device": null,
      "usb_tablet": false,
      "ram_guard_gb": null
    }
  }
}
```

Every field is optional (`serde(default)`): a missing profile entry or
field keeps the launch-shape default. Unknown profile keys are preserved.
Hand-edited values are normalized on read: `memory_mb` to 1024..65536,
`smp` to 1..32, `ram_guard_gb` capped at 64, and `renderer: virgl` on
`android-x86` falls back to `software`. Settings files written before
the machine/VGA/audio-device/USB-tablet/RAM-guard fields existed
need no migration: missing fields take their defaults (`serde(default)`).

## Terminal handling

Raw mode + the alternate screen are entered on start and restored on
normal exit, on `Ctrl-C`, and from a panic hook (main-thread panics only -
a worker panic must not yank the screen while the UI keeps drawing; so a
crash never leaves the console in raw mode). Resizes are picked up on the
next draw - the UI re-lays out from the current terminal size every frame
and degrades to a "terminal too small" message below 24x8.

Quitting is not instant while something is in flight: the TUI stays in raw
mode with a "cleaning up" frame until a running VM is shut down, a start or
stop already in progress reaches its verdict, and an in-flight checkpoint
job finishes. That wait is deliberate - exiting mid-copy could tear the
data disk - so `Ctrl-C` during a long disk copy looks frozen but is safe.

## Known gaps (MVP)

- No boot-completion wait before the FGO launch, no adb-based boot status
  on Home (the header shows the QEMU process state, not Android's).
- Start is refused while a checkpoint job runs, and quitting waits for an
  in-flight start instead of cancelling it (data-disk formatting can take
  a while on first use, so a quit during it may take as long to return).

> [!CAUTION]
> Settings are per profile, but the adb/serial/QMP ports are fixed (5555/7777/4444).
> Two `play` VMs should not run at once.

- No mouse support, no in-TUI QEMU console, no window focus management.
- `gui` gaps vs the TUI: no FGO-launch action and no checkpoint
  screens (use `play` or the `checkpoint` CLI for those); its QEMU
  stdio goes to `target/qemu-gui.log`.
