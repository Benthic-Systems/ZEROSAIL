# iso-label

Read or rewrite the ISO9660 volume identifiers of the Android guest ISO.

> **Warning:** only run this with the VM shut down. The ISO must not be in
> use (mounted, attached to QEMU, or open in another process) while it is
> patched.

Android's MediaProvider derives a storage volume name from the ISO volume
label. A label such as `BlissOS-15.9.2 (x86_64)` is not a valid Android volume
name (`Invalid volume name`), which kills `/sdcard`. Renaming the label to
something safe like `BLISSOS_15` fixes that.

## Usage

```text
iso-label <ISO> [--set LABEL] [--dry-run] [--force]

  <ISO>          ISO9660 image whose volume identifier is read or rewritten
  --set LABEL    rewrite the identifier (1..=16 chars of A-Z a-z 0-9 _ -)
  --dry-run      with --set: print the changes without writing anything
  --force        overwrite an existing <ISO>.label-backup
```

Without `--set` the current labels are printed (read-only):

```text
$ iso-label guest.iso
iso:    guest.iso
PVD     sector 16: "BlissOS-15.9.2 (x86_64)"
Joliet sector 18: "BlissOS-15.9.2 ("
```

`--set` validates the label, prints the planned change and patches the ISO in
place:

```text
$ iso-label guest.iso --set BLISSOS_15
PVD    sector 16: "BlissOS-15.9.2 (x86_64)" -> "BLISSOS_15"
Joliet sector 18: "BlissOS-15.9.2 (" -> "BLISSOS_15"
backup:  guest.iso.label-backup
patched: guest.iso
```

Use `--dry-run` to see the same report without touching the file.

### Label rules

`LABEL` must be 1 to 16 characters, ASCII, and only `[A-Za-z0-9_-]` (the
Android volume-name safe set). Lowercase is accepted and kept as given.

## What gets patched

The volume identifier is the 32-byte field at offset 40 of each volume
descriptor (descriptor sequence starts at sector 16, 2048 bytes per sector):

| descriptor | type | encoding | padding |
| --- | --- | --- | --- |
| Primary Volume Descriptor | 1 | ASCII | `0x20` |
| Joliet Supplementary Volume Descriptor | 2 (with a `%/` escape sequence) | UTF-16BE | `0x00 0x20` |

A PVD is required. The Joliet SVD is patched when present; a 32-byte Joliet
field holds 16 UTF-16 code units, so the label is limited to 16 characters.
The tool refuses images whose descriptor sequence does not start with
`CD001`.

## Backup

Before writing, the original 32-byte fields are saved to
`<ISO>.label-backup` as plain text:

```text
# iso-label backup: original 32-byte volume identifiers
sector=16 offset=40 hex=426c6973734f532d31352e392e3220287838365f363429202020202020202020
sector=18 offset=40 hex=0042006c006900730073004f0053002d00310035002e0039002e003200200028
```

An existing backup is never overwritten unless `--force` is passed. To restore
a label, write the recorded hex bytes back at `sector * 2048 + offset` (for
example with a hex editor or `dd`).

## Build and test

No dependencies, plain `std` only:

```text
cd tools/iso-label
cargo build --release
cargo test
```

The tests build a synthetic 20-sector ISO image in memory (PVD at sector 16,
boot record at 17, Joliet SVD at 18, terminator at 19) and cover label
reading, patching and padding of both descriptors, invalid label rejection,
non-ISO buffers, and backup contents.
