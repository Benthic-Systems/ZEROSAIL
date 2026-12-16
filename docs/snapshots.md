# Snapshots

Zero Sail captures internal qcow2 VM snapshots (**RAM + device + disk**
state on the guest's data disk) and can restore one instead of
cold-booting. The snapshot and resume flags, all parsed in
`src/main.rs` and implemented in `src/supervisor.rs`:

| Flag | Kind | When it acts |
|---|---|---|
| `--snapshot-after-boot <tag>` | Supervisor hook (no QEMU arg) | After `sys.boot_completed=1` plus a 20 s settle, `savevm <tag>` runs. In `fgo-test` the point is after boot/keyguard/`adb root`, **before** install. |
| `--loadvm <tag>` | QEMU startup arg (`-loadvm <tag>`) | Restores the tagged snapshot instead of cold-booting. Fails fast before spawn if `qemu-img snapshot -l` does not list the tag on the data disk. |
| `--snapshot-before-shutdown <tag>` | Supervisor hook (no QEMU arg) | `savevm <tag>` just before final shutdown: an end-of-run checkpoint (e.g. post-download state), with no settle wait. |
| `--skip-install` (`fgo-test` only) | Supervisor hook (no QEMU arg) | Resume mode for `--loadvm`: skips `install-multiple`, the Houdini sfs push/wait, the snapshot-after-boot capture, and the monkey launch, so a restored already-running app (e.g. mid-download) is shepherded by the drive/late phases instead of being killed and relaunched. The restored logcat is preserved to `fgo-logcat-restored.txt` before the usual enlarge+clear, scoping end-of-run classification to the resumed epoch. `pm path` still verifies the package is present in the snapshot. |
| `--no-reinstall` (`fgo-test` only) | Supervisor hook (no QEMU arg) | Install-skip for an operator-asserted persistent disk: only `adb install-multiple` is skipped: the `pm path`/package-version verify, Houdini push, bridge wait, and monkey launch all still run (unlike `--skip-install`, nothing is resumed). `--skip-install` dominates when both are given. |
| `--setprop KEY=VALUE` (`fgo-test` only, repeatable) | Supervisor hook (no QEMU arg) | Batched `adb setprop` immediately before launch (after the bridge wait). Affects only late-bound prop readers (app-startup/zygote-fork); early/boot-time props (`ro.*`, zygote/system_server-init values) need cmdline or reboot channels instead. Malformed entries (no `=`) are ignored with a note. |
| `--launch-unity-extra "ARGS"` (`fgo-test` only) | Supervisor hook (no QEMU arg) | Launch via `am start -e unity "ARGS"` instead of monkey (e.g. Unity player args like `-screen-quality`). Ignored under `--skip-install` (resume never relaunches). |

Capture uses `savevm` sent as an HMP command over QMP
(`human-monitor-command`), because the proper QMP snapshot-save is an
async job needing blockdev node names that this project's `-drive`
lines do not set (rationale in the `save_snapshot` doc comment). The
QMP read timeout is raised to 300 s for capture, since `savevm`
pauses the guest while it writes multi-GiB VM state.

## Tag discipline: encode the tuple

> [!IMPORTANT]
> Restore requires the **same accel/cpu/smp/memory/machine tuple** as
> the capture run (`QemuConfig` doc comment in `supervisor.rs`; the
> `--loadvm` missing-tag error says the same). The harness checks only
> that the tag exists on the disk. Matching the tuple is the operator's
> responsibility, so encode it in the tag name, as in the
> [usage](usage.md) example `bliss16-tcg-max-smp4-8192`:

```bash
cargo run -- boot-android --guest bliss16 --accel tcg --cpu max --memory 8192 --smp 4 --timeout 900 --snapshot-after-boot bliss16-tcg-max-smp4-8192
cargo run -- boot-android --guest bliss16 --accel tcg --cpu max --memory 8192 --smp 4 --timeout 300 --loadvm bliss16-tcg-max-smp4-8192
```

## What restore does to the disk

Restoring reverts RAM **and disk** to the snapshot point. Work done
after that point (installs, downloads) is discarded and must be
redone (see [results.md](results.md)). In other words, an after-boot
snapshot saves boot time, not game progress. The before-shutdown hook is
the exception in intent: it checkpoints at the *end* of a run, so
restoring it reverts the disk to that checkpoint (e.g. post-download
state) instead.

## Measured numbers (Bliss 16, TCG)

See [Bliss 16 x86_64 experiments: snapshot measurements](experiments/bliss16-x64.md#snapshot-measurements-and---snapshot-before-shutdown).

## Status of `--snapshot-before-shutdown`

See [Bliss 16 x86_64 experiments: snapshot measurements](experiments/bliss16-x64.md#snapshot-measurements-and---snapshot-before-shutdown).

**Host-side file-copy checkpoint (2026-12-11, Bliss 15 WHPX).** This
is the disk-file checkpoint convention, distinct from the `savevm`
snapshots above. A `post-download-r4c` checkpoint
(`images/checkpoints/bliss-data-post-download-r4c.qcow2`,
5,438,046,208 B, sha256 `2BF63487…B9C` matching the source disk,
`qemu-img check` clean) was created by host-side file copy while the
VM was off, because `savevm` is migration-blocked on the WHPX path
(see troubleshooting). This is a disk-file checkpoint, not an
internal snapshot: it carries no VM state, is restored by copying
the file back over the live data disk (not via `-loadvm`), and holds
only while the server asset version is current (in-guest restore verdict never
exercised; work paused 2026-12-13). Status 2026-12-16: r4c/r4
removed after fresh checkpoint `bliss-data-post-download-2026-12-16`
verified; restore by that name.

Since 2026-12-12 the convention is wrapped by `zero-sail checkpoint
save|list|restore|delete` (`src/launcher.rs`): `save` copies the profile
data disk with sha256 (source hashed before the copy, then compared
with the copy's hash) +
`qemu-img check` verification and writes the `.sha256`/`.txt`
records; `list` tabulates the checkpoints and shows the recorded
sha256 state (`--verify` re-hashes, `--no-verify` forces it off);
`restore` re-verifies sha256, keeps a `.bak` of the current disk,
copies back, and re-checks. The save→list→restore
file round-trip was exercised 2026-12-12 on a small synthetic qcow2
(unit test + CLI in a scratch cwd); the in-guest verdict for a real
Bliss restore was never exercised (same as above; work paused 2026-12-13).
