//! Host-platform defaults for QEMU's accelerator and audio backend.
//!
//! Single source of truth for the "no explicit flag" defaults used by
//! `QemuConfig::default`, `build_args` and the interactive launcher.
//! The accelerator here is a static OS mapping; the CLI launch paths
//! still seed from `probe::recommended_accel_only()`, which additionally
//! checks hardware virtualization and falls back to `tcg`. Explicit
//! `--accel` / `--audio-backend` values always win over both.
//!
//! Also hosts the adb-serial selector shared by the supervisor and the
//! auto-spawned mouse bridge: a host IPv4 is preferred over loopback so
//! the serial is reachable even when adb runs behind the WSL relay.

use std::net::{IpAddr, Ipv4Addr, UdpSocket};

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

/// Best-effort discovery of this host's primary outbound IPv4 address.
///
/// Binding an unconnected UDP socket and "connecting" it to a public
/// address asks the OS which local interface it would route through; no
/// packet is sent. The socket's local address is therefore a host IPv4
/// that is normally reachable from adb clients on this host, including a
/// WSL-hosted adb server (for which `127.0.0.1` means WSL's own loopback
/// and cannot reach QEMU's hostfwd listener on the Windows host).
/// Returns `None` when no route can be selected; callers fall back to
/// loopback.
pub fn outbound_ipv4() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(8, 8, 8, 8), 80)).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(v4) => Some(v4),
        IpAddr::V6(_) => None,
    }
}

/// Pure selector for the adb serial used with QEMU's user-mode hostfwd.
///
/// QEMU binds `hostfwd=tcp::<port>-...` on all host interfaces, so any
/// reachable host IPv4 works. Prefer the first routable candidate (the
/// host's outbound IPv4 from `outbound_ipv4`) because an adb server
/// hosted in WSL resolves `127.0.0.1` inside WSL's loopback and can never
/// reach the Windows hostfwd listener. Fall back to `127.0.0.1:<port>`
/// when no usable candidate exists: that is correct for a native Windows
/// adb server and keeps the choice deterministic for tests.
pub fn adb_serial(candidates: &[Ipv4Addr], port: u16) -> String {
    let ip = candidates
        .iter()
        .copied()
        .find(|ip| {
            !ip.is_unspecified()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_multicast()
                && !ip.is_broadcast()
        })
        .unwrap_or(Ipv4Addr::LOCALHOST);
    format!("{ip}:{port}")
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::{adb_serial, default_accel_for, default_audio_backend_for, outbound_ipv4};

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

    #[test]
    fn adb_serial_prefers_first_routable_host_ip() {
        // Loopback is skipped in favour of a real host address: a WSL
        // adb server cannot reach the Windows hostfwd via 127.0.0.1.
        assert_eq!(
            adb_serial(
                &[Ipv4Addr::LOCALHOST, Ipv4Addr::new(192, 168, 2, 162)],
                5555
            ),
            "192.168.2.162:5555"
        );
        // First usable candidate wins; --adb-port is honoured verbatim.
        assert_eq!(
            adb_serial(
                &[Ipv4Addr::new(10, 0, 0, 4), Ipv4Addr::new(192, 168, 2, 162)],
                4445
            ),
            "10.0.0.4:4445"
        );
    }

    #[test]
    fn adb_serial_falls_back_to_loopback_without_usable_ip() {
        let unusable: [&[Ipv4Addr]; 6] = [
            &[],
            &[Ipv4Addr::UNSPECIFIED],
            &[Ipv4Addr::LOCALHOST],
            &[Ipv4Addr::new(169, 254, 1, 2)], // APIPA / link-local
            &[Ipv4Addr::new(224, 0, 0, 1)],   // multicast
            &[Ipv4Addr::BROADCAST],
        ];
        for candidates in unusable {
            assert_eq!(
                adb_serial(candidates, 5555),
                "127.0.0.1:5555",
                "candidates: {candidates:?}"
            );
        }
    }

    #[test]
    fn outbound_ipv4_when_available_is_a_usable_host_ip() {
        // Host/network-dependent: only assert the shape when the OS can
        // pick a route at all (offline CI is allowed to return None).
        if let Some(ip) = outbound_ipv4() {
            assert!(!ip.is_unspecified() && !ip.is_loopback() && !ip.is_link_local());
            assert_eq!(adb_serial(&[ip], 5555), format!("{ip}:5555"));
        }
    }
}
