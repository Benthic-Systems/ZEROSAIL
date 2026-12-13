//! Release-signing verification for the self-updater (issue #15).
//!
//! The updater downloads `SHA256SUMS.txt` from the same GitHub release
//! as the zip it verifies, so a checksum alone only detects corruption:
//! anyone who can replace the release assets can replace both coherently.
//! This module adds the missing authenticity check: a detached Ed25519
//! minisign signature (`SHA256SUMS.txt.minisig`) over the exact bytes of
//! `SHA256SUMS.txt`, verified against public keys pinned in this binary
//! *before* the sums are trusted for the zip integrity check. The
//! maintainer signing tool (`tools/release-sign/`, never shipped in
//! release zips) produces that signature offline; no key material ever
//! enters CI or this binary (only public keys are pinned).
//!
//! ## Two phases (placeholder, then fail-closed)
//!
//! 1. **Placeholder phase (today).** [`PINNED_PUBLIC_KEYS`] holds the
//!    empty-string placeholder sentinel ([`PLACEHOLDER_PUBLIC_KEY`]) in
//!    both slots. Verification reports [`SignatureOutcome::NotConfigured`]
//!    and the updater behaves exactly as it did before signing existed:
//!    checksum-only verification, with a warning printed. Unsigned
//!    releases keep working, and manual zip installs are unaffected
//!    (this module is only consulted by the self-update download path).
//! 2. **Pinned phase (transition release).** The maintainer ceremony
//!    (see `docs/packaging.md` §6) replaces both placeholders with the
//!    real base64 Ed25519 public keys — current signing key first,
//!    reserve/rotation key second — in a release whose binary carries
//!    the verifier. From then on verification **fails closed** with no
//!    bypass flag or environment override: a missing signature, a
//!    signature that does not verify, or a signature made by any key
//!    other than the pinned pair all refuse the update before anything
//!    is extracted or written. This phase change is one-way in practice:
//!    removing the pins would require shipping a new binary, which the
//!    pinned verifier itself would refuse to install unsigned.
//!
//! Error strings carry stable category tokens so callers and tests can
//! distinguish the cases without matching prose: `not-configured`
//! (placeholder mode, proceed with warning), `missing-sig` (refuse),
//! `bad-sig` (refuse) and `wrong-key` (refuse).

use std::fmt;
use std::io::Cursor;

use minisign::{KeyAlgorithm, PublicKey, SignatureBox};

/// Placeholder sentinel for [`PINNED_PUBLIC_KEYS`]: the empty string
/// means "no key pinned in this slot". Both slots empty is placeholder
/// mode (see the module docs); a single real key alongside a placeholder
/// is treated as configured with that one key.
pub const PLACEHOLDER_PUBLIC_KEY: &str = "";

/// Public keys pinned in the binary, as minisign base64 strings (the
/// one-line `RW…` form printed by `tools/release-sign keygen`): the
/// current signing key, then the reserve/rotation key.
///
/// These compile-time constants are the *only* trust anchor for release
/// signatures — a public key is never accepted from release assets or
/// API metadata. Both entries stay [`PLACEHOLDER_PUBLIC_KEY`] until the
/// maintainer signing ceremony replaces them in the transition release;
/// do not edit these values without running that ceremony
/// (`docs/packaging.md` §6 and `tools/release-sign/README.md`).
pub const PINNED_PUBLIC_KEYS: [&str; 2] = [PLACEHOLDER_PUBLIC_KEY, PLACEHOLDER_PUBLIC_KEY];

/// The detached-signature asset name for the sums file.
pub const SUMS_SIGNATURE_ASSET: &str = "SHA256SUMS.txt.minisig";

/// Whether any real (non-placeholder) key is pinned in `pins`.
pub fn signing_configured(pins: &[&str]) -> bool {
    pins.iter()
        .any(|pin| !pin.trim().is_empty() && pin.trim() != PLACEHOLDER_PUBLIC_KEY)
}

/// Outcome of a signature check that did not refuse the update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureOutcome {
    /// A pinned key verified the signature over the sums bytes.
    Verified,
    /// Placeholder mode: no real key is pinned, so nothing was checked
    /// and the caller proceeds checksum-only (with a warning). This is
    /// the only non-verifying outcome, and it disappears as soon as the
    /// pins hold real keys.
    NotConfigured,
}

/// Why a signature check refused the update. Every variant is fatal to
/// the update: there is no fallback to checksum-only once keys are
/// pinned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SigningError {
    /// Pinned mode, but the release carries no `.minisig` asset.
    MissingSignature,
    /// A signature was present but malformed, not Ed25519, made under a
    /// pinned key id yet failing verification, or a pinned key itself
    /// did not parse.
    BadSignature(String),
    /// Well-formed signature whose key id matches no pinned key.
    WrongKey(String),
}

impl fmt::Display for SigningError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingSignature => write!(
                f,
                "missing-sig: release has no {SUMS_SIGNATURE_ASSET} asset; \
                 refusing to update from an unsigned SHA256SUMS.txt"
            ),
            Self::BadSignature(detail) => write!(
                f,
                "bad-sig: {SUMS_SIGNATURE_ASSET} verification failed: {detail}; \
                 refusing to update"
            ),
            Self::WrongKey(detail) => write!(
                f,
                "wrong-key: {SUMS_SIGNATURE_ASSET} {detail}; refusing to update"
            ),
        }
    }
}

impl std::error::Error for SigningError {}

/// Verify the detached minisign signature over `sums` (the exact
/// `SHA256SUMS.txt` bytes) against `pinned` base64 public keys.
///
/// * No real key in `pins` → [`SignatureOutcome::NotConfigured`]; the
///   signature bytes (present or not) are ignored, matching the
///   pre-signing checksum-only behaviour.
/// * Real keys pinned and `signature` is `None` →
///   [`SigningError::MissingSignature`].
/// * Signature present but unparseable, not Ed25519, or failing
///   verification under the pinned key it names →
///   [`SigningError::BadSignature`].
/// * Signature parses but its key id matches no pinned key →
///   [`SigningError::WrongKey`].
///
/// Only prehashed Ed25519 signatures are accepted (`allow_legacy` is
/// false): that is the only form the maintainer tool produces, and
/// accepting the legacy direct-signing form would widen the accept
/// surface for no benefit.
pub fn verify_sums_signature(
    pinned: &[&str],
    sums: &[u8],
    signature: Option<&[u8]>,
) -> Result<SignatureOutcome, SigningError> {
    let active: Vec<&str> = pinned
        .iter()
        .map(|pin| pin.trim())
        .filter(|pin| !pin.is_empty() && *pin != PLACEHOLDER_PUBLIC_KEY)
        .collect();
    if active.is_empty() {
        return Ok(SignatureOutcome::NotConfigured);
    }
    let sig_bytes = signature.ok_or(SigningError::MissingSignature)?;
    let sig_text = std::str::from_utf8(sig_bytes)
        .map_err(|e| SigningError::BadSignature(format!("signature is not valid UTF-8: {e}")))?;
    let sig_box = SignatureBox::from_string(sig_text)
        .map_err(|e| SigningError::BadSignature(format!("signature does not parse: {e}")))?;
    if sig_box.algorithm() != KeyAlgorithm::Ed25519 {
        return Err(SigningError::BadSignature(format!(
            "signature algorithm is {}, expected Ed25519",
            sig_box.algorithm()
        )));
    }
    let mut keynum_matched = false;
    let mut last_failure: Option<String> = None;
    for pin in &active {
        let pk = PublicKey::from_base64(pin).map_err(|e| {
            SigningError::BadSignature(format!("pinned public key {pin:?} does not parse: {e}"))
        })?;
        if pk.algorithm() != KeyAlgorithm::Ed25519 {
            return Err(SigningError::BadSignature(format!(
                "pinned public key {pin:?} is a {} key, expected Ed25519",
                pk.algorithm()
            )));
        }
        if pk.keynum() != sig_box.keynum() {
            continue;
        }
        keynum_matched = true;
        match minisign::verify(&pk, &sig_box, Cursor::new(sums), true, false, false) {
            Ok(()) => return Ok(SignatureOutcome::Verified),
            Err(e) => last_failure = Some(e.to_string()),
        }
    }
    if keynum_matched {
        Err(SigningError::BadSignature(
            last_failure.unwrap_or_else(|| "verification failed".to_string()),
        ))
    } else {
        Err(SigningError::WrongKey(
            "was not made by any pinned public key".to_string(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use minisign::{sign, KeyPair};

    /// Throwaway Ed25519 keypair generated in-test (never the real
    /// ceremony keys) plus a signature over `data` made with it.
    fn test_key(data: &[u8]) -> (String, Vec<u8>) {
        let KeyPair { pk, sk } =
            KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).unwrap();
        let pin = pk.to_base64();
        let sig = sign(None, &sk, Cursor::new(data), None, None)
            .unwrap()
            .to_string();
        (pin, sig.into_bytes())
    }

    const SUMS: &[u8] = b"abc123  zero-sail-9.9.9-windows-x86_64.zip\n";

    #[test]
    fn valid_signature_verifies_against_pinned_key() {
        let (pin, sig) = test_key(SUMS);
        assert_eq!(
            verify_sums_signature(&[&pin, PLACEHOLDER_PUBLIC_KEY], SUMS, Some(&sig)).unwrap(),
            SignatureOutcome::Verified
        );
    }

    #[test]
    fn tampered_sums_are_rejected_as_bad_sig() {
        let (pin, sig) = test_key(SUMS);
        let err = verify_sums_signature(&[&pin, PLACEHOLDER_PUBLIC_KEY], b"tampered\n", Some(&sig))
            .unwrap_err();
        assert!(matches!(err, SigningError::BadSignature(_)), "{err}");
        assert!(err.to_string().contains("bad-sig"), "{err}");
    }

    #[test]
    fn malformed_signature_is_rejected_as_bad_sig() {
        let (pin, _) = test_key(SUMS);
        let err = verify_sums_signature(&[&pin, PLACEHOLDER_PUBLIC_KEY], SUMS, Some(b"garbage"))
            .unwrap_err();
        assert!(matches!(err, SigningError::BadSignature(_)), "{err}");
        assert!(err.to_string().contains("bad-sig"), "{err}");
    }

    #[test]
    fn wrong_key_signature_is_rejected_as_wrong_key() {
        let (pinned, _) = test_key(SUMS);
        let (_, outsider_sig) = test_key(SUMS);
        let err = verify_sums_signature(
            &[&pinned, PLACEHOLDER_PUBLIC_KEY],
            SUMS,
            Some(&outsider_sig),
        )
        .unwrap_err();
        assert!(matches!(err, SigningError::WrongKey(_)), "{err}");
        assert!(err.to_string().contains("wrong-key"), "{err}");
    }

    #[test]
    fn reserve_key_signature_is_accepted() {
        let (current_pin, _) = test_key(SUMS);
        let (reserve_pin, reserve_sig) = test_key(SUMS);
        assert_eq!(
            verify_sums_signature(&[&current_pin, &reserve_pin], SUMS, Some(&reserve_sig)).unwrap(),
            SignatureOutcome::Verified
        );
    }

    #[test]
    fn placeholder_mode_proceeds_without_signature() {
        // Both-placeholder pins: no signature needed, nothing refused.
        assert_eq!(
            verify_sums_signature(
                &[PLACEHOLDER_PUBLIC_KEY, PLACEHOLDER_PUBLIC_KEY],
                SUMS,
                None
            )
            .unwrap(),
            SignatureOutcome::NotConfigured
        );
        // A stray signature is likewise ignored in placeholder mode.
        let (_, sig) = test_key(SUMS);
        assert_eq!(
            verify_sums_signature(&[PLACEHOLDER_PUBLIC_KEY, ""], SUMS, Some(&sig)).unwrap(),
            SignatureOutcome::NotConfigured
        );
        assert!(!signing_configured(&PINNED_PUBLIC_KEYS));
    }

    #[test]
    fn missing_signature_in_pinned_mode_is_refused() {
        let (pin, _) = test_key(SUMS);
        let err = verify_sums_signature(&[&pin, PLACEHOLDER_PUBLIC_KEY], SUMS, None).unwrap_err();
        assert!(matches!(err, SigningError::MissingSignature), "{err}");
        assert!(err.to_string().contains("missing-sig"), "{err}");
    }
}
