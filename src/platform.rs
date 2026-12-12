//! Host-platform defaults for QEMU's accelerator and audio backend.
//!
//! Single source of truth for the "no explicit flag" defaults used by
//! `QemuConfig::default`, `build_args` and the interactive launcher.
//! The accelerator here is a static OS mapping; the CLI launch paths
//! still seed from `probe::recommended_accel_only()`, which additionally
//! checks hardware virtualization and falls back to `tcg`. Explicit
//! `--accel` / `--audio-backend` values always win over both.

/// Static default QEMU accelerator for `os`: Windows -> `whpx`,
/// Linux -> `kvm`, macOS -> `hvf`, anything else -> `tcg`.
///
/// Pure function so the mapping is testable on any host.
pub fn default_accel_for(os: &str) -> &'static str {
    match os {
        "windows" => "whpx",
        "linux" => "kvm",
        "macos" => "hvf",
        _ => "tcg",
    }
}

/// Default QEMU `-audiodev` backend for `os`: Windows -> `dsound`,
/// Linux -> `pa`, macOS -> `coreaudio`, anything else -> `none`
/// (the silent backend).
///
/// Pure function so the mapping is testable on any host.
pub fn default_audio_backend_for(os: &str) -> &'static str {
    match os {
        "windows" => "dsound",
        "linux" => "pa",
        "macos" => "coreaudio",
        _ => "none",
    }
}

/// Default accelerator for the host this binary was compiled for.
pub fn default_accel() -> &'static str {
    default_accel_for(std::env::consts::OS)
}

/// Default audio backend for the host this binary was compiled for.
pub fn default_audio_backend() -> &'static str {
    default_audio_backend_for(std::env::consts::OS)
}

#[cfg(test)]
mod tests {
    use super::{default_accel_for, default_audio_backend_for};

    #[test]
    fn accel_mapping_per_os() {
        assert_eq!(default_accel_for("windows"), "whpx");
        assert_eq!(default_accel_for("linux"), "kvm");
        assert_eq!(default_accel_for("macos"), "hvf");
        assert_eq!(default_accel_for("freebsd"), "tcg");
        assert_eq!(default_accel_for(""), "tcg");
    }

    #[test]
    fn audio_backend_mapping_per_os() {
        assert_eq!(default_audio_backend_for("windows"), "dsound");
        assert_eq!(default_audio_backend_for("linux"), "pa");
        assert_eq!(default_audio_backend_for("macos"), "coreaudio");
        assert_eq!(default_audio_backend_for("freebsd"), "none");
        assert_eq!(default_audio_backend_for(""), "none");
    }

    #[test]
    fn host_helpers_match_their_os() {
        let os = std::env::consts::OS;
        assert_eq!(super::default_accel(), default_accel_for(os));
        assert_eq!(
            super::default_audio_backend(),
            default_audio_backend_for(os)
        );
    }
}
