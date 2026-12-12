//! iso-label: read or rewrite the ISO9660 volume identifiers of the Android
//! guest ISO. Android's MediaProvider derives a storage volume name from the
//! label; `BlissOS-15.9.2 (x86_64)` is invalid there (`Invalid volume name`)
//! and kills /sdcard, so `--set` renames it in both the Primary Volume
//! Descriptor (ASCII) and the Joliet Supplementary Volume Descriptor
//! (UTF-16BE).
//!
//! Usage: iso-label <ISO> [--set LABEL] [--dry-run] [--force]

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const SECTOR: usize = 2048;
/// Volume descriptor sequence starts at sector 16.
const DESC_START: usize = 16 * SECTOR;
/// Volume identifier field inside a descriptor.
const VOL_ID_OFF: usize = 40;
const VOL_ID_LEN: usize = 32;
/// Guard for images without a terminator: never scan more than this.
const MAX_DESC_SECTORS: usize = 64;

const USAGE: &str = "\
usage: iso-label <ISO> [--set LABEL] [--dry-run] [--force]

  <ISO>          ISO9660 image whose volume identifier is read or rewritten
  --set LABEL    rewrite the identifier (1..=16 chars of A-Z a-z 0-9 _ -)
  --dry-run      with --set: print the changes without writing anything
  --force        overwrite an existing <ISO>.label-backup

Without --set the current Primary Volume Descriptor (type 1, ASCII) and
Joliet Supplementary Volume Descriptor (type 2, UTF-16BE) labels are printed.
With --set both descriptors are patched in place after the original 32-byte
fields are saved to <ISO>.label-backup. Only run with the VM shut down: the
ISO must not be in use.";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Pvd,
    Joliet,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Pvd => "PVD",
            Kind::Joliet => "Joliet",
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Descriptor {
    sector: usize,
    raw: [u8; VOL_ID_LEN],
}

#[derive(Debug)]
struct IsoLabels {
    pvd: Descriptor,
    joliet: Option<Descriptor>,
}

impl IsoLabels {
    /// PVD first, then Joliet when present.
    fn all(&self) -> impl Iterator<Item = &Descriptor> {
        std::iter::once(&self.pvd).chain(self.joliet.iter())
    }
}

struct Change {
    kind: Kind,
    sector: usize,
    old: [u8; VOL_ID_LEN],
    new: [u8; VOL_ID_LEN],
}

impl Change {
    fn changed(&self) -> bool {
        self.old != self.new
    }
}

#[derive(Debug)]
enum Error {
    Usage(String),
    Fail(String),
}

impl Error {
    fn usage(msg: impl Into<String>) -> Self {
        Error::Usage(msg.into())
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    match parse_args(&args).and_then(run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Error::Usage(msg)) => {
            eprintln!("{msg}");
            ExitCode::from(2)
        }
        Err(Error::Fail(msg)) => {
            eprintln!("iso-label: {msg}");
            ExitCode::from(1)
        }
    }
}

struct Cli {
    iso: PathBuf,
    set: Option<String>,
    dry_run: bool,
    force: bool,
}

fn parse_args(args: &[String]) -> Result<Cli, Error> {
    let mut iso = None;
    let mut set = None;
    let mut dry_run = false;
    let mut force = false;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--set" => {
                let value = it
                    .next()
                    .ok_or_else(|| Error::usage("--set needs a LABEL"))?;
                set = Some(value.clone());
            }
            "--dry-run" => dry_run = true,
            "--force" => force = true,
            other if other.starts_with('-') => {
                return Err(Error::usage(format!("unknown option {other:?}\n\n{USAGE}")));
            }
            other => {
                if iso.is_some() {
                    return Err(Error::usage(format!(
                        "unexpected extra argument {other:?}\n\n{USAGE}"
                    )));
                }
                iso = Some(PathBuf::from(other));
            }
        }
    }
    let iso = iso.ok_or_else(|| Error::usage(USAGE))?;
    Ok(Cli {
        iso,
        set,
        dry_run,
        force,
    })
}

fn run(cli: Cli) -> Result<(), Error> {
    let region = read_descriptor_region(&cli.iso).map_err(Error::Fail)?;
    let labels = parse_iso(&region).map_err(Error::Fail)?;

    let Some(label) = cli.set else {
        print_labels(&cli.iso, &labels);
        return Ok(());
    };

    validate_label(&label).map_err(Error::Fail)?;
    let changes = plan_changes(&labels, &label);

    if cli.dry_run {
        print_changes(&changes);
        println!("dry run: nothing written");
        return Ok(());
    }
    if !changes.iter().any(Change::changed) {
        print_changes(&changes);
        println!("no change: label already {label:?}");
        return Ok(());
    }

    let backup = write_label(&cli.iso, &labels, &changes, cli.force).map_err(Error::Fail)?;
    print_changes(&changes);
    println!("backup:  {}", backup.display());
    println!("patched: {}", cli.iso.display());
    Ok(())
}

/// Read the descriptor sequence (at most [`MAX_DESC_SECTORS`]) without
/// slurping a multi-GB ISO into memory.
fn read_descriptor_region(iso: &Path) -> Result<Vec<u8>, String> {
    let mut f = File::open(iso).map_err(|e| format!("cannot open {}: {e}", iso.display()))?;
    let len = f
        .metadata()
        .map_err(|e| format!("cannot stat {}: {e}", iso.display()))?
        .len();
    let want = usize::try_from(len)
        .unwrap_or(usize::MAX)
        .min(DESC_START + MAX_DESC_SECTORS * SECTOR);
    let mut buf = vec![0u8; want];
    f.read_exact(&mut buf)
        .map_err(|e| format!("cannot read {}: {e}", iso.display()))?;
    Ok(buf)
}

/// Walk the volume descriptor sequence. Sector 16 must carry `CD001`; a
/// later sector without it ends the scan. A PVD is required, the Joliet SVD
/// (type 2 with a `%/` escape sequence) is optional.
fn parse_iso(image: &[u8]) -> Result<IsoLabels, String> {
    if image.len() < DESC_START + SECTOR {
        return Err(format!(
            "not an ISO9660 image: {} bytes is too short for the descriptor at sector 16",
            image.len()
        ));
    }
    let mut pvd = None;
    let mut joliet = None;
    for i in 0..MAX_DESC_SECTORS {
        let off = DESC_START + i * SECTOR;
        let Some(sector) = image.get(off..off + SECTOR) else {
            break;
        };
        if &sector[1..6] != b"CD001" {
            if i == 0 {
                return Err("not an ISO9660 image: no CD001 descriptor at sector 16".into());
            }
            break;
        }
        match sector[0] {
            1 if pvd.is_none() => {
                pvd = Some(Descriptor {
                    sector: 16 + i,
                    raw: volume_id(sector),
                });
            }
            2 if joliet.is_none() && is_joliet(sector) => {
                joliet = Some(Descriptor {
                    sector: 16 + i,
                    raw: volume_id(sector),
                });
            }
            // Terminator, boot record, partition descriptors, non-Joliet SVD.
            255 => break,
            _ => {}
        }
    }
    let pvd = pvd.ok_or_else(|| {
        "no Primary Volume Descriptor (type 1) in the descriptor sequence".to_string()
    })?;
    Ok(IsoLabels { pvd, joliet })
}

fn volume_id(sector: &[u8]) -> [u8; VOL_ID_LEN] {
    let mut raw = [0u8; VOL_ID_LEN];
    raw.copy_from_slice(&sector[VOL_ID_OFF..VOL_ID_OFF + VOL_ID_LEN]);
    raw
}

/// Joliet SVDs carry a UCS-2 escape sequence (`%/@`, `%/C` or `%/E`) at
/// offset 88; a plain type-2 descriptor without one is not Joliet.
fn is_joliet(sector: &[u8]) -> bool {
    sector[88..91].starts_with(b"%/")
}

fn decode_pvd(raw: &[u8; VOL_ID_LEN]) -> String {
    let end = raw
        .iter()
        .rposition(|&b| b != 0x20 && b != 0)
        .map_or(0, |i| i + 1);
    String::from_utf8_lossy(&raw[..end]).into_owned()
}

fn decode_joliet(raw: &[u8; VOL_ID_LEN]) -> String {
    let units: Vec<u16> = raw
        .chunks_exact(2)
        .map(|c| u16::from_be_bytes([c[0], c[1]]))
        .collect();
    let end = units
        .iter()
        .rposition(|&u| u != 0x20 && u != 0)
        .map_or(0, |i| i + 1);
    String::from_utf16_lossy(&units[..end])
}

/// ASCII, padded to 32 bytes with spaces.
fn encode_pvd(label: &str) -> [u8; VOL_ID_LEN] {
    let mut out = [0x20; VOL_ID_LEN];
    out[..label.len()].copy_from_slice(label.as_bytes());
    out
}

/// UTF-16BE (ASCII-only labels have a zero high byte), padded with the space
/// code unit 0x0020.
fn encode_joliet(label: &str) -> [u8; VOL_ID_LEN] {
    let mut out = [0u8; VOL_ID_LEN];
    let bytes = label.as_bytes();
    for (i, unit) in out.chunks_exact_mut(2).enumerate() {
        unit[0] = 0;
        unit[1] = bytes.get(i).copied().unwrap_or(b' ');
    }
    out
}

/// Android volume-name safe: 1..=16 ASCII characters from `[A-Za-z0-9_-]`.
/// Case is kept as given.
fn validate_label(label: &str) -> Result<(), String> {
    let n = label.chars().count();
    if n == 0 || n > 16 {
        return Err(format!("label must be 1..=16 characters, got {n}"));
    }
    for c in label.chars() {
        if !(c.is_ascii_alphanumeric() || c == '_' || c == '-') {
            return Err(format!(
                "label {label:?}: invalid character {c:?} (allowed: A-Z a-z 0-9 _ -)"
            ));
        }
    }
    Ok(())
}

fn plan_changes(labels: &IsoLabels, label: &str) -> Vec<Change> {
    let mut out = vec![Change {
        kind: Kind::Pvd,
        sector: labels.pvd.sector,
        old: labels.pvd.raw,
        new: encode_pvd(label),
    }];
    if let Some(j) = &labels.joliet {
        out.push(Change {
            kind: Kind::Joliet,
            sector: j.sector,
            old: j.raw,
            new: encode_joliet(label),
        });
    }
    out
}

/// Original 32-byte fields as plain text:
/// `sector=<n> offset=<n> hex=<64 lowercase hex chars>` per descriptor.
fn backup_text(labels: &IsoLabels) -> String {
    let mut out = String::from("# iso-label backup: original 32-byte volume identifiers\n");
    for d in labels.all() {
        out.push_str(&format!(
            "sector={} offset={} hex={}\n",
            d.sector,
            VOL_ID_OFF,
            hex(&d.raw)
        ));
    }
    out
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 0x0f) as usize] as char);
    }
    out
}

fn backup_path(iso: &Path) -> PathBuf {
    let mut name = iso.as_os_str().to_os_string();
    name.push(".label-backup");
    PathBuf::from(name)
}

fn patch_writer<W: Write + Seek>(w: &mut W, changes: &[Change]) -> std::io::Result<()> {
    for c in changes {
        w.seek(SeekFrom::Start((c.sector * SECTOR + VOL_ID_OFF) as u64))?;
        w.write_all(&c.new)?;
    }
    Ok(())
}

fn write_label(
    iso: &Path,
    labels: &IsoLabels,
    changes: &[Change],
    force: bool,
) -> Result<PathBuf, String> {
    let backup = backup_path(iso);
    if backup.exists() && !force {
        return Err(format!(
            "refusing to overwrite existing backup {} (pass --force)",
            backup.display()
        ));
    }
    fs::write(&backup, backup_text(labels))
        .map_err(|e| format!("cannot write {}: {e}", backup.display()))?;
    let mut f = OpenOptions::new()
        .write(true)
        .open(iso)
        .map_err(|e| format!("cannot open {} for writing: {e}", iso.display()))?;
    patch_writer(&mut f, changes).map_err(|e| format!("cannot patch {}: {e}", iso.display()))?;
    f.sync_all()
        .map_err(|e| format!("cannot flush {}: {e}", iso.display()))?;
    Ok(backup)
}

fn print_labels(iso: &Path, labels: &IsoLabels) {
    println!("iso:    {}", iso.display());
    println!(
        "PVD     sector {:>2}: {:?}",
        labels.pvd.sector,
        decode_pvd(&labels.pvd.raw)
    );
    match &labels.joliet {
        Some(j) => println!("Joliet sector {:>2}: {:?}", j.sector, decode_joliet(&j.raw)),
        None => println!("Joliet: (not present)"),
    }
}

fn print_changes(changes: &[Change]) {
    for c in changes {
        let old = match c.kind {
            Kind::Pvd => decode_pvd(&c.old),
            Kind::Joliet => decode_joliet(&c.old),
        };
        let new = match c.kind {
            Kind::Pvd => decode_pvd(&c.new),
            Kind::Joliet => decode_joliet(&c.new),
        };
        let note = if c.changed() { "" } else { " (unchanged)" };
        println!(
            "{:<6} sector {:>2}: {old:?} -> {new:?}{note}",
            c.kind.name(),
            c.sector
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const OLD: &str = "BlissOS-15.9.2 (x86_64)";
    /// The Joliet volume id field is 32 bytes = 16 UTF-16 code units, so a
    /// 23-character PVD label is truncated there.
    const OLD_JOLIET: &str = "BlissOS-15.9.2 (";

    fn put_ascii(sector: &mut [u8], label: &str) {
        sector[..6].copy_from_slice(&[1, b'C', b'D', b'0', b'0', b'1']);
        sector[6] = 1;
        sector[VOL_ID_OFF..VOL_ID_OFF + VOL_ID_LEN].fill(0x20);
        sector[VOL_ID_OFF..VOL_ID_OFF + label.len()].copy_from_slice(label.as_bytes());
    }

    fn put_joliet(sector: &mut [u8], label: &str) {
        sector[..6].copy_from_slice(&[2, b'C', b'D', b'0', b'0', b'1']);
        sector[6] = 1;
        sector[88..91].copy_from_slice(b"%/@");
        for (i, unit) in sector[VOL_ID_OFF..VOL_ID_OFF + VOL_ID_LEN]
            .chunks_exact_mut(2)
            .enumerate()
        {
            let c = label.as_bytes().get(i).copied().unwrap_or(b' ');
            unit[0] = 0;
            unit[1] = c;
        }
    }

    fn terminator(sector: &mut [u8]) {
        sector[0] = 255;
        sector[1..6].copy_from_slice(b"CD001");
        sector[6] = 1;
    }

    fn boot_record(sector: &mut [u8]) {
        sector[0] = 0;
        sector[1..6].copy_from_slice(b"CD001");
        sector[6] = 1;
    }

    /// 20 sectors: PVD at 16, boot record at 17, Joliet SVD at 18,
    /// terminator at 19.
    fn synthetic_iso() -> Vec<u8> {
        let mut image = vec![0u8; 20 * SECTOR];
        put_ascii(&mut image[16 * SECTOR..17 * SECTOR], OLD);
        boot_record(&mut image[17 * SECTOR..18 * SECTOR]);
        put_joliet(&mut image[18 * SECTOR..19 * SECTOR], OLD);
        terminator(&mut image[19 * SECTOR..20 * SECTOR]);
        image
    }

    fn pvd_field(image: &[u8]) -> &[u8] {
        &image[16 * SECTOR + VOL_ID_OFF..16 * SECTOR + VOL_ID_OFF + VOL_ID_LEN]
    }

    fn joliet_field(image: &[u8]) -> &[u8] {
        &image[18 * SECTOR + VOL_ID_OFF..18 * SECTOR + VOL_ID_OFF + VOL_ID_LEN]
    }

    fn expected_joliet(label: &str) -> [u8; VOL_ID_LEN] {
        let mut out = [0u8; VOL_ID_LEN];
        for (i, unit) in out.chunks_exact_mut(2).enumerate() {
            unit[1] = *label.as_bytes().get(i).unwrap_or(&b' ');
        }
        out
    }

    fn unhex(s: &str) -> Vec<u8> {
        s.as_bytes()
            .chunks_exact(2)
            .map(|p| {
                let d = |b: u8| (b as char).to_digit(16).unwrap() as u8;
                (d(p[0]) << 4) | d(p[1])
            })
            .collect()
    }

    #[test]
    fn reads_pvd_and_joliet_labels() {
        let labels = parse_iso(&synthetic_iso()).unwrap();
        assert_eq!(labels.pvd.sector, 16);
        assert_eq!(decode_pvd(&labels.pvd.raw), OLD);
        let j = labels.joliet.unwrap();
        assert_eq!(j.sector, 18);
        assert_eq!(decode_joliet(&j.raw), OLD_JOLIET);
    }

    #[test]
    fn patches_both_descriptors_from_the_bliss_label() {
        let mut image = synthetic_iso();
        let labels = parse_iso(&image).unwrap();
        assert_eq!(decode_pvd(&labels.pvd.raw), OLD);
        assert_eq!(decode_joliet(&labels.joliet.unwrap().raw), OLD_JOLIET);

        let changes = plan_changes(&labels, "BLISSOS_15");
        patch_writer(&mut Cursor::new(&mut image), &changes).unwrap();

        let mut want_pvd = [0x20; VOL_ID_LEN];
        want_pvd[..10].copy_from_slice(b"BLISSOS_15");
        assert_eq!(pvd_field(&image), &want_pvd[..]);
        assert_eq!(joliet_field(&image), &expected_joliet("BLISSOS_15")[..]);

        let labels = parse_iso(&image).unwrap();
        assert_eq!(decode_pvd(&labels.pvd.raw), "BLISSOS_15");
        assert_eq!(decode_joliet(&labels.joliet.unwrap().raw), "BLISSOS_15");
    }

    #[test]
    fn short_label_pads_pvd_with_spaces_and_joliet_with_space_units() {
        let mut image = synthetic_iso();
        let labels = parse_iso(&image).unwrap();
        let changes = plan_changes(&labels, "A");
        patch_writer(&mut Cursor::new(&mut image), &changes).unwrap();

        let pvd = pvd_field(&image);
        assert_eq!(pvd[0], b'A');
        assert!(pvd[1..].iter().all(|&b| b == 0x20));

        let joliet = joliet_field(&image);
        assert_eq!(&joliet[..2], &[0x00u8, 0x41][..]);
        for unit in joliet[2..].chunks_exact(2) {
            assert_eq!(unit, &[0x00u8, 0x20][..]);
        }
    }

    #[test]
    fn full_length_label_fills_both_fields() {
        let mut image = synthetic_iso();
        let labels = parse_iso(&image).unwrap();
        let changes = plan_changes(&labels, "ABCDEFGHIJKLMNOP");
        patch_writer(&mut Cursor::new(&mut image), &changes).unwrap();

        assert_eq!(&pvd_field(&image)[..16], &b"ABCDEFGHIJKLMNOP"[..]);
        assert!(pvd_field(&image)[16..].iter().all(|&b| b == 0x20));
        assert_eq!(
            joliet_field(&image),
            &expected_joliet("ABCDEFGHIJKLMNOP")[..]
        );
    }

    #[test]
    fn validates_android_safe_labels() {
        for good in ["BLISSOS_15", "blissos-15", "A", "0123456789abcdef", "a_b-c"] {
            assert!(validate_label(good).is_ok(), "{good:?} should be accepted");
        }
        for bad in [
            "",
            "ABCDEFGHIJKLMNOPQ",
            "BLISS OS",
            "BLISS/OS",
            "BLISS.15",
            "BLISSÓS",
        ] {
            assert!(validate_label(bad).is_err(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn rejects_buffers_without_iso_descriptors() {
        let err = parse_iso(&vec![0u8; 20 * SECTOR]).unwrap_err();
        assert!(err.contains("CD001"), "{err}");

        let err = parse_iso(&[0u8; 64]).unwrap_err();
        assert!(err.contains("ISO9660"), "{err}");

        let mut image = vec![0u8; 20 * SECTOR];
        terminator(&mut image[16 * SECTOR..17 * SECTOR]);
        let err = parse_iso(&image).unwrap_err();
        assert!(err.contains("Primary Volume Descriptor"), "{err}");
    }

    #[test]
    fn backup_records_sector_offset_and_original_hex_bytes() {
        let image = synthetic_iso();
        let labels = parse_iso(&image).unwrap();
        let text = backup_text(&labels);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].starts_with('#'));

        let pvd_hex = lines[1]
            .strip_prefix("sector=16 offset=40 hex=")
            .expect("PVD backup line");
        assert_eq!(pvd_hex.len(), VOL_ID_LEN * 2);
        assert_eq!(unhex(pvd_hex), pvd_field(&image).to_vec());

        let joliet_hex = lines[2]
            .strip_prefix("sector=18 offset=40 hex=")
            .expect("Joliet backup line");
        assert_eq!(joliet_hex.len(), VOL_ID_LEN * 2);
        assert_eq!(unhex(joliet_hex), joliet_field(&image).to_vec());
    }

    #[test]
    fn pvd_only_image_patches_just_the_pvd() {
        let mut image = vec![0u8; 20 * SECTOR];
        put_ascii(&mut image[16 * SECTOR..17 * SECTOR], OLD);
        terminator(&mut image[17 * SECTOR..18 * SECTOR]);

        let labels = parse_iso(&image).unwrap();
        assert!(labels.joliet.is_none());
        assert_eq!(plan_changes(&labels, "BLISSOS_15").len(), 1);

        let text = backup_text(&labels);
        assert!(text.contains("sector=16 offset=40 hex="));
        assert!(!text.contains("sector=18"));
    }

    #[test]
    fn type2_without_joliet_escape_is_not_treated_as_joliet() {
        let mut image = synthetic_iso();
        image[18 * SECTOR + 88..18 * SECTOR + 91].copy_from_slice(b"   ");
        let labels = parse_iso(&image).unwrap();
        assert!(labels.joliet.is_none());
    }

    #[test]
    fn refuses_to_overwrite_backup_without_force_then_patches_with_force() {
        let dir = std::env::temp_dir().join(format!("iso-label-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let iso = dir.join("guest.iso");
        fs::write(&iso, synthetic_iso()).unwrap();

        let labels = parse_iso(&read_descriptor_region(&iso).unwrap()).unwrap();
        let changes = plan_changes(&labels, "BLISSOS_15");
        let backup = backup_path(&iso);
        fs::write(&backup, "stale\n").unwrap();

        let err = write_label(&iso, &labels, &changes, false).unwrap_err();
        assert!(err.contains("--force"), "{err}");
        assert_eq!(fs::read_to_string(&backup).unwrap(), "stale\n");

        let written = write_label(&iso, &labels, &changes, true).unwrap();
        assert_eq!(written, backup);
        let text = fs::read_to_string(&backup).unwrap();
        assert!(text.contains("sector=16 offset=40 hex="));
        assert!(text.contains("sector=18 offset=40 hex="));

        let patched = fs::read(&iso).unwrap();
        let labels = parse_iso(&patched).unwrap();
        assert_eq!(decode_pvd(&labels.pvd.raw), "BLISSOS_15");
        assert_eq!(decode_joliet(&labels.joliet.unwrap().raw), "BLISSOS_15");

        fs::remove_dir_all(&dir).unwrap();
    }
}
