//! release-sign: maintainer-only offline signing for release sums.
//!
//! Generates password-encrypted Ed25519 minisign keypairs (`keygen`)
//! and detached signatures over release files, normally
//! `SHA256SUMS.txt` (`sign` writes `<file>.minisig` beside the file).
//! The shipped updater verifies those signatures against public keys
//! pinned in the binary (see `src/signing.rs` in the main crate); this
//! tool is the offline half of that ceremony and is **not** shipped in
//! release zips. No secret key or password is ever printed or logged:
//! keygen prints only the public key (the value to pin), and signing
//! prints only the signature path it wrote.
//!
//! Usage:
//!   release-sign keygen [--reserve] [--out-dir DIR]
//!   release-sign sign <FILE> [--key PATH] [--reserve]

use std::fs::OpenOptions;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use minisign::{KeyAlgorithm, KeyPair, PublicKey, SecretKey};

const DEFAULT_SECRET_KEY: &str = "minisign.key";
const DEFAULT_PUBLIC_KEY: &str = "minisign.pub";
const RESERVE_SECRET_KEY: &str = "minisign-reserve.key";
const RESERVE_PUBLIC_KEY: &str = "minisign-reserve.pub";

const USAGE: &str = "\
usage: release-sign <keygen|sign> [options]

  keygen [--reserve] [--out-dir DIR]
      Generate a new password-encrypted Ed25519 minisign keypair.
      Default files: minisign.key / minisign.pub in DIR (default '.');
      --reserve uses minisign-reserve.key / minisign-reserve.pub instead
      (the rotation/reserve key). Refuses to overwrite existing files.
      Prints the PUBLIC key (base64): paste it into PINNED_PUBLIC_KEYS
      in src/signing.rs. The secret key is password-encrypted and is
      never printed; back it up encrypted in two separate places.

  sign <FILE> [--key PATH] [--reserve]
      Prompt for the secret-key password, then write a detached
      minisign signature to <FILE>.minisig beside FILE (for a release
      sums file: SHA256SUMS.txt.minisig). --key defaults to
      minisign.key, or minisign-reserve.key with --reserve.

This tool is maintainer-only and offline: it is not built or shipped
by release CI, and no key material ever enters CI. See README.md.";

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
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Error::Usage(msg)) => {
            eprintln!("{msg}\n\n{USAGE}");
            ExitCode::from(2)
        }
        Err(Error::Fail(msg)) => {
            eprintln!("release-sign: {msg}");
            ExitCode::FAILURE
        }
    }
}

enum Command {
    Keygen {
        reserve: bool,
        out_dir: PathBuf,
    },
    Sign {
        file: PathBuf,
        key: Option<PathBuf>,
        reserve: bool,
    },
}

fn parse_args(args: &[String]) -> Result<Command, Error> {
    let (cmd, rest) = args
        .split_first()
        .ok_or_else(|| Error::usage("missing subcommand (keygen or sign)"))?;
    let mut reserve = false;
    let mut out_dir = PathBuf::from(".");
    let mut key: Option<PathBuf> = None;
    let mut file: Option<PathBuf> = None;
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--reserve" => reserve = true,
            "--out-dir" => {
                let value = it
                    .next()
                    .ok_or_else(|| Error::usage("--out-dir needs a DIR"))?;
                out_dir = PathBuf::from(value);
            }
            "--key" => {
                let value = it
                    .next()
                    .ok_or_else(|| Error::usage("--key needs a PATH"))?;
                key = Some(PathBuf::from(value));
            }
            other if other.starts_with('-') => {
                return Err(Error::usage(format!("unknown option {other:?}")));
            }
            other => {
                if cmd != "sign" {
                    return Err(Error::usage(format!(
                        "unexpected argument {other:?} for {cmd} (see usage)"
                    )));
                }
                if file.is_some() {
                    return Err(Error::usage(format!("unexpected extra argument {other:?}")));
                }
                file = Some(PathBuf::from(other));
            }
        }
    }
    match cmd.as_str() {
        "keygen" => {
            if key.is_some() {
                return Err(Error::usage("--key is only valid with sign"));
            }
            Ok(Command::Keygen { reserve, out_dir })
        }
        "sign" => Ok(Command::Sign {
            file: file.ok_or_else(|| Error::usage("sign needs a FILE (e.g. SHA256SUMS.txt)"))?,
            key,
            reserve,
        }),
        other => Err(Error::usage(format!(
            "unknown subcommand {other:?} (expected keygen or sign)"
        ))),
    }
}

fn run(args: &[String]) -> Result<(), Error> {
    match parse_args(args)? {
        Command::Keygen { reserve, out_dir } => {
            // Password None => the minisign crate prompts interactively
            // (twice, via rpassword) and encrypts the secret key.
            let made = keygen(&out_dir, reserve, None).map_err(Error::Fail)?;
            eprintln!(
                "warning: keep {} secret, password-protected and backed up \
                 encrypted in two separate places; never commit or share it",
                made.secret_path.display()
            );
            println!("public key file: {}", made.public_path.display());
            println!("public key (pin this base64 in PINNED_PUBLIC_KEYS):");
            println!("{}", made.public_box);
            println!("pin: {}", made.public_base64);
            Ok(())
        }
        Command::Sign { file, key, reserve } => {
            let key_path = key.unwrap_or_else(|| {
                PathBuf::from(if reserve {
                    RESERVE_SECRET_KEY
                } else {
                    DEFAULT_SECRET_KEY
                })
            });
            // Password None => interactive prompt in SecretKey::from_file.
            let sig_path = sign_file(&file, &key_path, None).map_err(Error::Fail)?;
            println!("signature: {}", sig_path.display());
            Ok(())
        }
    }
}

/// What `keygen` created. Carries only public material out: the secret
/// key exists solely in its (encrypted) file, so deriving `Debug`
/// (paths + public key only) cannot leak secret material.
#[derive(Debug)]
struct KeygenOutput {
    secret_path: PathBuf,
    public_path: PathBuf,
    public_box: String,
    public_base64: String,
}

/// Generate a password-encrypted Ed25519 keypair into `out_dir`.
///
/// `password` is `Some` only from tests; the CLI passes `None` so the
/// minisign crate prompts interactively. Refuses to overwrite either
/// output file. The secret key is written only to its file (Unix:
/// mode 0600), never returned, printed or logged.
fn keygen(out_dir: &Path, reserve: bool, password: Option<String>) -> Result<KeygenOutput, String> {
    let (secret_name, public_name) = if reserve {
        (RESERVE_SECRET_KEY, RESERVE_PUBLIC_KEY)
    } else {
        (DEFAULT_SECRET_KEY, DEFAULT_PUBLIC_KEY)
    };
    let secret_path = out_dir.join(secret_name);
    let public_path = out_dir.join(public_name);
    for path in [&secret_path, &public_path] {
        if path.exists() {
            return Err(format!(
                "refusing to overwrite existing key file {}; \
                 move it aside or choose another --out-dir",
                path.display()
            ));
        }
    }
    let KeyPair { pk, sk } = KeyPair::generate_encrypted_keypair(KeyAlgorithm::Ed25519, password)
        .map_err(|e| format!("key generation failed: {e}"))?;
    let public_box = pk
        .to_box()
        .map_err(|e| format!("cannot render the public key: {e}"))?
        .into_string();
    let public_base64 = pk.to_base64();
    write_new_file(&public_path, public_box.as_bytes())?;
    if let Err(e) = write_new_file(&secret_path, &secret_file_bytes(&sk)) {
        let _ = std::fs::remove_file(&public_path);
        return Err(e);
    }
    restrict_secret_permissions(&secret_path);
    Ok(KeygenOutput {
        secret_path,
        public_path,
        public_box,
        public_base64,
    })
}

/// The encrypted secret-key box bytes for storage in its file. This is
/// the file write itself, never a print/log path.
fn secret_file_bytes(sk: &SecretKey) -> Vec<u8> {
    sk.to_box(None)
        .expect("a generated Ed25519 secret key always renders its box")
        .to_bytes()
}

fn write_new_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    f.write_all(bytes)
        .and_then(|()| f.sync_all())
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// Best-effort owner-only permissions (0600) on Unix. On Windows the
/// std library exposes no ACL control, so the encrypted key file
/// relies on the permissions of the directory the maintainer chose —
/// keep it somewhere only they can read (see README.md).
fn restrict_secret_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

/// Sign `file` with the (password-encrypted) secret key at `key_path`,
/// writing the detached signature to `<file>.minisig` beside it and
/// returning that path. `password` is `Some` only from tests; the CLI
/// passes `None` for an interactive prompt.
fn sign_file(file: &Path, key_path: &Path, password: Option<String>) -> Result<PathBuf, String> {
    if key_path == file {
        return Err("the secret key path and the file to sign are the same".to_string());
    }
    let sk = SecretKey::from_file(key_path, password).map_err(|e| {
        format!(
            "cannot load secret key {} (wrong password or corrupted key file): {e}",
            key_path.display()
        )
    })?;
    if sk.algorithm() != KeyAlgorithm::Ed25519 {
        return Err(format!(
            "secret key {} is a {} key; release signing pins Ed25519 keys only",
            key_path.display(),
            sk.algorithm()
        ));
    }
    let pk = PublicKey::from_secret_key(&sk).map_err(|e| {
        format!(
            "cannot derive the public key from {}: {e}",
            key_path.display()
        )
    })?;
    let data = std::fs::read(file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
    let sig_box = minisign::sign(Some(&pk), &sk, Cursor::new(data), None, None)
        .map_err(|e| format!("signing {} failed: {e}", file.display()))?;
    let mut sig_path_os = file.as_os_str().to_os_string();
    sig_path_os.push(".minisig");
    let sig_path = PathBuf::from(sig_path_os);
    std::fs::write(&sig_path, sig_box.to_string())
        .map_err(|e| format!("cannot write {}: {e}", sig_path.display()))?;
    Ok(sig_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWORD: &str = "test-only password (not a real ceremony key)";

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "release-sign-test-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn verify_with_pin(pin: &str, data: &[u8], sig_path: &Path) {
        let pk = PublicKey::from_base64(pin).unwrap();
        let sig_box =
            minisign::SignatureBox::from_string(&std::fs::read_to_string(sig_path).unwrap())
                .unwrap();
        minisign::verify(&pk, &sig_box, Cursor::new(data), true, false, false).unwrap();
    }

    #[test]
    fn keygen_then_sign_round_trips_and_secret_is_not_plaintext() {
        let dir = scratch("roundtrip");
        let sums = dir.join("SHA256SUMS.txt");
        std::fs::write(&sums, b"abc123  zero-sail-9.9.9-windows-x86_64.zip\n").unwrap();

        let made = keygen(&dir, false, Some(PASSWORD.to_string())).unwrap();
        assert_eq!(made.secret_path, dir.join(DEFAULT_SECRET_KEY));
        assert_eq!(made.public_path, dir.join(DEFAULT_PUBLIC_KEY));
        // The public pin is the base64 form the binary pins.
        assert!(
            made.public_base64.starts_with("RW"),
            "{}",
            made.public_base64
        );
        assert!(std::fs::read_to_string(&made.public_path)
            .unwrap()
            .contains(&made.public_base64));
        // The secret file holds the encrypted box only: it must not
        // contain the password, and it must round-trip through the
        // signing path below.
        let secret_text = std::fs::read_to_string(&made.secret_path).unwrap();
        assert!(!secret_text.contains(PASSWORD));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&made.secret_path)
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "secret key mode {mode:o}");
        }

        let sig_path = sign_file(&sums, &made.secret_path, Some(PASSWORD.to_string())).unwrap();
        assert_eq!(sig_path, dir.join("SHA256SUMS.txt.minisig"));
        verify_with_pin(
            &made.public_base64,
            &std::fs::read(&sums).unwrap(),
            &sig_path,
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keygen_refuses_to_overwrite_and_reserve_uses_its_own_names() {
        let dir = scratch("overwrite");
        keygen(&dir, false, Some(PASSWORD.to_string())).unwrap();
        let err = keygen(&dir, false, Some(PASSWORD.to_string())).unwrap_err();
        assert!(err.contains("refusing to overwrite"), "{err}");

        // Reserve mode generates a distinct keypair under reserve names
        // and does not touch the default files.
        let reserve = keygen(&dir, true, Some(PASSWORD.to_string())).unwrap();
        assert_eq!(reserve.secret_path, dir.join(RESERVE_SECRET_KEY));
        assert_eq!(reserve.public_path, dir.join(RESERVE_PUBLIC_KEY));
        let again = keygen(&dir, true, Some(PASSWORD.to_string())).unwrap_err();
        assert!(again.contains("refusing to overwrite"), "{again}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sign_with_wrong_password_fails_without_writing_a_signature() {
        let dir = scratch("wrongpw");
        let sums = dir.join("SHA256SUMS.txt");
        std::fs::write(&sums, b"sums\n").unwrap();
        let made = keygen(&dir, false, Some(PASSWORD.to_string())).unwrap();

        let err =
            sign_file(&sums, &made.secret_path, Some("wrong password".to_string())).unwrap_err();
        assert!(err.contains("cannot load secret key"), "{err}");
        assert!(!dir.join("SHA256SUMS.txt.minisig").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_keygen_and_sign_arguments() {
        match parse_args(&["keygen".to_string(), "--reserve".to_string()]).unwrap() {
            Command::Keygen { reserve, .. } => assert!(reserve),
            _ => panic!("expected keygen"),
        }
        match parse_args(&[
            "sign".to_string(),
            "SHA256SUMS.txt".to_string(),
            "--reserve".to_string(),
        ])
        .unwrap()
        {
            Command::Sign { file, reserve, .. } => {
                assert_eq!(file, PathBuf::from("SHA256SUMS.txt"));
                assert!(reserve);
            }
            _ => panic!("expected sign"),
        }
        assert!(parse_args(&["frobnicate".to_string()]).is_err());
        assert!(parse_args(&["sign".to_string()]).is_err());
    }
}
