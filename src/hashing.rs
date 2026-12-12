//! SHA-256 helpers shared by the prep and fps-overlay subcommands
//! (frame digests and downloaded-file verification).

use sha2::{Digest, Sha256};

/// Lowercase hex SHA-256 of `data`.
pub fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// First 16 hex chars of the SHA-256, the short fingerprint the prep scripts
/// print next to produced files.
pub fn sha256_short(data: &[u8]) -> String {
    sha256_hex(data)[..16].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_vector_abc() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(sha256_short(b"abc"), "ba7816bf8f01cfea");
    }
}
