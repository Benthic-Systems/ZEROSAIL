# Contributing

Zero Sail is a local research prototype (see [README](README.md)): a Rust
supervisor/launcher that runs Android guests in QEMU and records how far
the Fate/Grand Order (FGO) APK gets. Canonical build/run and layout facts
live in [docs/development.md](docs/development.md) and
[docs/usage.md](docs/usage.md). This page summarises the contributor
rules and links there rather than restating them.

> [!IMPORTANT]
> Never commit user-supplied files under `images/`, including FGO
> splits. See the `images/` policy below.

## Build, test, run

```bash
cargo test                    # unit tests (accel selection, QEMU args)
cargo build --release         # release exe (zero-sail.exe; size varies with the build)
cargo run -- probe            # human-readable hardware probe
cargo run -- probe --json     # machine-readable report
cargo run -- check-qemu       # locate QEMU + version
cargo run -- plan             # dry-run: print the QEMU command line
cargo run -- smoke            # spawn QEMU (no guest), QMP check, clean quit
cargo run -- smoke --window   # same, with an SDL window
cargo run -- help             # full CLI usage text
```

Guest runs follow the prep-then-run pattern: run
`zero-sail prep --guest <profile>` once, then
`cargo run -- boot-android [--guest ...]`
or `cargo run -- fgo-test [--guest ... --apk-dir DIR]`. The full command
cookbook (Bliss variants, snapshot examples, `--rounds`) is in
[docs/usage.md](docs/usage.md); first-run steps are in
[docs/user-guide.md](docs/user-guide.md); failure signatures are in
[docs/troubleshooting.md](docs/troubleshooting.md).

> **Tip: isolated target dir.** If a live `cargo run` guest session is
> in progress, point concurrent test/build commands at a separate target
> directory (e.g. set `CARGO_TARGET_DIR` to a scratch dir) so they do not
> contend with the running build's `target/`. See
> [docs/development.md](docs/development.md#build-test-run).

## Never run two guests on the same ports or data disk

Do not run two guests at the same time if they would share the default
ports, **4444** (QMP), **5555** (adb hostfwd), **7777** (serial socket),
or the same data disk (the per-profile `images/*-data.qcow2`). The
second QEMU will fail to bind and/or the two supervisors will drive each
other's guest. Stop the first run cleanly, or use distinct ports/disks.
See [SECURITY.md](SECURITY.md) for why these loopback QMP/serial ports
and the adb hostfwd (bind is build-dependent) are control channels, not
just conveniences.

## Repo layout

| Path | What it is |
|---|---|
| `src/main.rs` | CLI: subcommands, flag parsing, per-subcommand `QemuConfig` defaults, `--guest` profiles. |
| `src/probe.rs` | Phase 0 hardware/OS probe and the unit-tested `recommend_accel()`. |
| `src/supervisor.rs` | QEMU location/args, QMP client, serial socket, adb driving, `boot-linux`/`boot-android`/`fgo-test` flows, data-disk formatter, snapshots, in-harness diagnostics. |
| `src/launcher.rs` | `setup` wizard (prereqs, guest prep, FGO splits) and `checkpoint save/list/restore` commands. |
| `src/vnc_client.rs` | VNC/RFB screendump client (headless-GL captures when QMP `screendump` has no surface). |
| `tools/pcdump/` | Separate small Rust crate: SEIZE-based PC/stack sampler that runs *in the guest*. Not part of the main binary. |
| `src/prep.rs` | Host-side guest prep (`zero-sail prep`): downloads/verifies/extracts guest images and in-guest tools into `images/` (Rust; no Python). |
| `scripts/census-cap.sh`, `scripts/dso-attr.sh` | Legacy guest-side shell helpers, superseded by `tools/guest-tools` (`zero-sail-guest-tools census-cap\|dso-attr`). |
| `images/` | All generated/downloaded/user-supplied runtime files (gitignored, below). |
| `target/` | Cargo build output (gitignored). |

Full layout, environment variables (`ZERO_SAIL_QEMU`, `ZERO_SAIL_ADB`),
and code-style notes: [docs/development.md](docs/development.md#repo-layout).

## `images/` policy: never commit user-supplied files

`.gitignore` excludes `/images/` (plus `*.qcow2`, `*.img`, `*.iso`,
`userdata*/`, `*.log`, `__pycache__/`, `target/`). Concretely:

- Guest ISOs, extracted kernels/initrds, data disks, the Houdini sfs,
  and all run outputs (serial logs, screendumps, logcat/smaps/PC/strace
  captures) live under `images/` and are **never committed**.
- FGO splits are **user-supplied only**: Zero Sail never downloads or
  bundles them, and they must never be committed. They sit under
  `images/fgo/` locally (see [README Non-goals](README.md#non-goals)).

If `git status` shows anything under `images/` or a stray `*.iso` /
`*.qcow2`, do not stage it.

## Terminology: Rank, not Tier

Use the **Rank** scale (S / A / C / B / D / EX) defined in
[README](README.md#rank-scale). The letters
were previously called tiers; do not reintroduce "Tier" as a name for the
Rank scale in code, docs, issues, or commit messages.

Record results exactly as observed, modifiers included (`+` = milestone
fully completed, `−` = milestone entered but not achieved). Current results
are in the [README Phase 4 table](README.md#results-at-a-glance): Rank B
and Rank D were reached on Bliss 16 under TCG (2026-12-11), and Rank EX on
Bliss 15 arm64/WHPX. Do not claim more without screendump/logcat evidence.

## Keeping the README current (required)

**Update README.md on commits/major changes.** Any change that alters
commands, guest profiles, results, blockers, or project status must land
with the corresponding README update in the same change, the README
carries the canonical summary (status, Phase 4 table, rank scale), while
[docs/usage.md](docs/usage.md) and [docs/results.md](docs/results.md)
hold the details. If a behaviour change also affects a docs page, update
that page in the same change too.

## Documentation style

Applies to every `*.md` file in the repo:

- **Headings:** sentence case (first word plus proper nouns/acronyms);
  one H1 per file. The CHANGELOG keeps Keep a Changelog's
  Added/Changed/Removed section names.
- **Bullets:** `-` only (no `*` or `+`).
- **Code fences:** always tag the language: `bash` for POSIX/shell
  commands, `powershell` for Windows-only commands, `text` for output and
  trees, `json`, `mermaid`.
- **Tables:** pipe tables with a compact `|---|` separator row.
- **Links:** relative paths for files in this repo (for example
  `docs/guests.md` or `../README.md`); external pages as
  `[text](https://…)` or `<https://…>`.
- **Line length:** wrap prose at ~80 columns; tables, code blocks and long
  links are exempt.
- **Terminology:** Rank (never "Tier" for the rank scale), "guest" for an
  Android image, and "supervisor"/"harness" for the Rust process. Define a
  term on first use or link the glossary in the README.

## CI checks

CI runs the checks below. The Rust checks (`cargo fmt --check`,
`cargo clippy`, `cargo test`) run on every pull request and on pushes
to `main`. The Docs-quality checks run on every pull request and on a
weekly schedule; the schedule is authoritative for external links,
which are warnings on PRs and errors on schedule. Each check is
runnable locally in one command; run the relevant ones before opening
a PR. Canonical commands stay in
[docs/development.md](docs/development.md#build-test-run).

- **Markdown lint:** `npx markdownlint-cli2 "**/*.md"` (config
  `.markdownlint-cli2.yaml`) enforces one H1 per file, no skipped heading
  levels, a language on every fenced code block, and `-` list style. Line
  length is intentionally disabled here; the ~80-column wrap in
  "Documentation style" above is a convention, not a lint error.
- **Link check:** `lychee --include-fragments .` (config `lychee.toml`)
  resolves relative links and heading anchors, and retries, times out and
  caches external links. Localhost, `127.0.0.1` and `10.0.2.15` are
  excluded. External failures are warnings on PRs and errors on the weekly
  schedule.
- **Prose lint:** `vale .` (config `.vale.ini`) checks spelling against the
  zero-sail vocabulary in `styles/config/vocabularies/zero-sail/accept.txt`
  at error level, and flags filler words ("simply", "just", "obviously")
  and sentences over 40 words at warning level.
- **Repo doc rules:** `python3 scripts/check-docs.py` keeps the README under
  150 lines and free of run IDs, commit hashes and timestamps, requires an
  H1 on every docs page and the Rank scale defined before the first rank
  letter (see [README](README.md#rank-scale)),
  checks that a documented `cargo run -- <subcommand>` exists, and that
  every docs page is linked from the
  [README Documentation list](README.md#documentation). This is a blocking
  gate: the former
  [issue #25](https://github.com/redivonaut/zero-sail/issues/25) deferral is
  removed because the README is within the 150-line limit, so failures now
  block CI.
- **Command accuracy:** `python3 scripts/check-docs.py --check-commands`
  compares documented flags with `cargo run -- help` and each subcommand's
  help, and fails on any flag that no help output mentions.
- **Rust checks:** `cargo fmt --check` for formatting,
  `cargo clippy --all-targets -- -D warnings` for lints (includes test
  targets), and `cargo test` for unit tests. None of these need a guest or
  QEMU.

CI runners have no QEMU, WHPX or FGO files, so no CI job boots a guest;
runtime support remains untested outside Windows (see
[docs/platforms.md](docs/platforms.md)).

## Pull-request expectations

- `cargo test` is green (unit tests cover accel selection and QEMU
  args; see [docs/development.md](docs/development.md#code-style-notes-evident-from-the-tree)).
- Docs are updated together with the code: README first for
  results/status/command changes, plus any affected page under `docs/`.
- No `images/`, APKs, ISOs, disk images, or run captures in the diff
  (see the `images/` policy above).
- No two guests on the same ports (4444/5555/7777) or same data disk in
  any test evidence you attach, and say which `CARGO_TARGET_DIR`, if
  any, you used for concurrent builds.
- Report guest results using Rank terminology, with the guest profile,
  accel/CPU/memory/smp, and the exact command line (the bug-report
  template in `.github/ISSUE_TEMPLATE/bug_report.md` lists the evidence
  that is useful).
- Security-relevant changes: read [SECURITY.md](SECURITY.md) first:
  the loopback QMP/serial and adb hostfwd control channels are the threat
  surface (adb hostfwd bind is build-dependent).

## See also

- [README](README.md): status, Phase 4 results, rank scale, usage.
- [Development](docs/development.md): build/test/run, layout, env vars.
- [User guide](docs/user-guide.md): clean-Windows first run.
- [Troubleshooting](docs/troubleshooting.md): known failure signatures.
- [Compatibility](docs/compatibility.md): tested versions and guest matrix.
- [Security](SECURITY.md): local threat model and reporting.
