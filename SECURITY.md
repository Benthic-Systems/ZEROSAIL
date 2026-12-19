# Security

ZEROSAIL is a local research tool, not a hardened sandbox and not a
multi-user service. This page states that threat model honestly so
nobody exposes it by accident. Project scope and non-goals are in
[README](README.md#non-goals).

## Threat model

### Localhost control channels: any local process can drive the VM

A running guest is controlled over four TCP channels. QMP, the
serial socket, and the VNC/RFB server are bound explicitly to
loopback (`127.0.0.1`); the adb channel is driven from the host via
`127.0.0.1`, but its hostfwd bind is determined by QEMU/slirp and is
not explicitly loopback (see note below):

| Channel | Default | What it does |
|---|---|---|
| QMP (QEMU Monitor Protocol) | `tcp:127.0.0.1:4444` | Screendump, `savevm`/snapshot, ACPI powerdown, `quit`. Full VM control. |
| Serial socket | `127.0.0.1:7777` | Bidirectional guest console; on Android-x86 9 the harness types root-shell setup commands into it. |
| VNC/RFB | `127.0.0.1:<qmp+1>` (`-vnc`; `--vnc-port 0` disables) | Passwordless framebuffer/screendump access; started automatically in headless GL runs. |
| adb hostfwd | `tcp::5555` (host bind chosen by QEMU/slirp, observed `0.0.0.0`; client connects to `127.0.0.1:5555`) | `adb` shell/install/logcat/input taps into the guest. |

QMP and the serial socket are emitted with an explicit `127.0.0.1`
host (`src/supervisor.rs`, `QemuConfig::build_args`); in headless GL
runs the supervisor also starts a passwordless VNC/RFB server bound
to `127.0.0.1` (`-vnc 127.0.0.1:<qmp+1>`, disable with `--vnc-port 0`;
`src/supervisor.rs`, `src/vnc_client.rs`). The adb channel is driven
from the host as `adb -s 127.0.0.1:5555` over QEMU user-mode hostfwd
(`hostfwd=tcp::<port>-10.0.2.15:5555` in the same function). The
emitted argument carries no host address, so the bind is determined
by QEMU/slirp (observed `0.0.0.0` on the reference host), not
explicitly loopback; confirm with `netstat` before trusting it on a
shared machine.

**Accepted risk:** there is no authentication on any of these channels
(the VNC/RFB server is passwordless). Any local process running as you
(or able to reach loopback, or the machine's network address on the
adb port) can control or kill the VM, read screendumps, and read guest
traffic, including anything the guest receives. This is accepted for
a local research prototype. Do not expose the control ports (QMP 4444,
serial 7777, adb 5555, VNC QMP+1) externally (no port-forwarding, no
tunnelling to untrusted networks); check with `netstat` what the adb
hostfwd port binds to and firewall it if the machine is shared, and do
not run ZEROSAIL on a machine where untrusted local users/processes
are in the threat model. The guest itself sits behind QEMU user-mode
networking (NAT, guest statically at `10.0.2.15`); on the host side
the QMP, serial, and VNC/RFB listeners are loopback-only by
construction, while the adb hostfwd listener's bind is determined by
QEMU/slirp (observed `0.0.0.0` on the reference host).

Physical/host compromise is out of scope. If an attacker already runs
code as your user, they do not need the VM.

### The guest is untrusted-ish

The guest runs user-supplied APKs (your own FGO splits) under emulation,
through in-guest ARM translation layers (Houdini / `ndk_translation`).
Treat guest code as untrusted: it executes with root inside the guest,
and guest/host boundary bugs in QEMU, the translation layers, or the
guest image are not ZEROSAIL's to fix. Run only splits/images you
have sourced yourself, keep QEMU current from its official source,
and do not point the guest at sensitive accounts or networks you
would not expose to an emulator. Emulators are unsupported by the
publisher (see [README Non-goals](README.md#non-goals)). ZEROSAIL
itself does not bypass Play Integrity/anti-tamper and does not modify
the game.

### Data you generate locally

Run outputs under `images/` (gitignored, never committed) can contain
screendumps, logcat, and account/session material from your own game
install. Treat `images/fgo-test/fgo-logcat.txt` and screendumps as
private: redact account tokens before pasting excerpts into an issue
(see `.github/ISSUE_TEMPLATE/bug_report.md`).

### Updates (self-update trust model)

`zero-sail update` and the GUI's Update button download a release zip
and `SHA256SUMS.txt` from the project's GitHub releases over HTTPS,
verify the zip's SHA-256 against the sums file, and replace the
running exe. Asset URLs from release metadata are restricted to
`https://` and GitHub hosts (`github.com` and GitHub's release-asset
CDN hosts); a plaintext or non-GitHub URL is refused before any
request. Redirects are still followed, so do not route update traffic
through a TLS-intercepting proxy you do not trust: a proxy that can
substitute both the zip and the sums defeats checksum verification.

**Current phase uses checksums only.** The release is unauthenticated. The minisign
public keys in `src/signing.rs` (`PINNED_PUBLIC_KEYS`) are empty
placeholders, so signature verification reports `NotConfigured`,
warns, and proceeds with **SHA-256 checksum verification only**. A
matching checksum proves the zip is the one named in `SHA256SUMS.txt`,
but it does **not** establish authenticity: anyone who can replace the
release assets can replace both coherently. Do not treat updates in
this build as authenticated, and verify the published hashes
out-of-band if you need that assurance.

**The pinned phase is planned.** After the maintainer signing ceremony
replaces the placeholders with real pinned keys, verification becomes
fail-closed: a missing, malformed, or wrong-key signature refuses the
update before anything is extracted or written. The current behaviour,
the two phases, and the ceremony are documented in
[packaging §6](docs/packaging.md#6-self-update-mvp-implemented-2026-12-12).

## Reporting a vulnerability

> [!IMPORTANT]
> Use private reporting for suspected vulnerabilities. Keep technical details out of public issues.

Please report suspected vulnerabilities privately via **GitHub
Security Advisories on this repo** (the repository's "Security" tab →
"Report a vulnerability" / private vulnerability reporting), rather
than opening a public issue. No contact email is published here. If
private reporting is unavailable in your fork/view, open a public
issue saying only that you wish to report a security concern, without
technical detail, and a maintainer will arrange a private channel.

Useful (non-sensitive) context for a report: host OS, QEMU version
(`cargo run -- check-qemu` output), adb version, guest profile,
accel/CPU/memory/smp, and the exact command line that reproduced the
problem. Do not attach APKs, ISOs, disk images, or unredacted logs.

## Out of scope

- Exploiting or bypassing Play Integrity, anti-cheat, or publisher
  anti-tamper; redistributing FGO or Android images.
- Vulnerabilities in QEMU, guest images, Houdini/`ndk_translation`,
  or the FGO APK itself. Please report those upstream (QEMU security
  process, image vendor, or the publisher respectively). If a Zero
  Sail configuration choice makes such a vulnerability reachable from
  the network, that part *is* in scope for a report here.
- Attacks that already require local code execution as the host user
  (see the accepted risk above).
