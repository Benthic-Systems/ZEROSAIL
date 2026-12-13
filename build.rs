//! Embeds the prebuilt Rust initramfs `/init` (`tools/prep-init`) into the
//! main binary when it is available.
//!
//! The guest binary must be a static x86_64 Linux executable, so it is a
//! separate crate built for `x86_64-unknown-linux-musl` by an explicit
//! step (CI or a developer), never by this build script: recursive cargo
//! here would deadlock on the package-cache lock the outer cargo holds.
//!
//! - `ZERO_SAIL_PREP_INIT=<path>` forces a path (relative to the package
//!   root); a missing or non-ELF file is a hard build error. Release builds
//!   set this (see `.github/workflows/release.yml`), so a missing artifact
//!   fails loudly instead of silently embedding the shell fallback.
//! - Otherwise the conventional `tools/prep-init/target/.../prep-init`
//!   build output is used when it exists, as-is: rebuild it after editing
//!   `tools/prep-init` sources (a staleness warning is printed then).
//! - Otherwise `cfg(prep_init_rust)` stays off and `src/prep.rs` falls
//!   back to the checked-in shell script (dev builds only).

use std::env;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

fn main() {
    println!("cargo:rerun-if-env-changed=ZERO_SAIL_PREP_INIT");
    println!("cargo:rustc-check-cfg=cfg(prep_init_rust)");

    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let default =
        manifest.join("tools/prep-init/target/x86_64-unknown-linux-musl/release/prep-init");
    // Re-run when the guest binary changes or appears, and when the
    // prep-init sources change (so the staleness warning below re-fires).
    println!("cargo:rerun-if-changed={}", default.display());
    println!(
        "cargo:rerun-if-changed={}",
        manifest.join("tools/prep-init/src").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        manifest.join("tools/prep-init/Cargo.toml").display()
    );

    let path = match env::var_os("ZERO_SAIL_PREP_INIT") {
        Some(value) => {
            let path = PathBuf::from(value);
            let path = if path.is_absolute() {
                path
            } else {
                manifest.join(path)
            };
            if !path.is_file() {
                panic!(
                    "ZERO_SAIL_PREP_INIT points at {} which is not a file; build it with \
                     `cd tools/prep-init && cargo build --release --target x86_64-unknown-linux-musl`",
                    path.display()
                );
            }
            // Track the pinned artifact itself, not only the conventional
            // path, so rebuilding it re-runs this script.
            println!("cargo:rerun-if-changed={}", path.display());
            path
        }
        None if default.is_file() => default,
        None => return,
    };

    let mut magic = [0u8; 4];
    std::fs::File::open(&path)
        .and_then(|mut file| file.read_exact(&mut magic))
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    if magic != *b"\x7fELF" {
        panic!(
            "{} is not an ELF binary; the initramfs /init must be the static \
             x86_64-unknown-linux-musl build from tools/prep-init",
            path.display()
        );
    }

    warn_if_stale(&manifest, &path);

    // include_bytes! takes the path as a string literal; forward slashes
    // work on every host and avoid backslash escaping in the literal.
    let path = path.to_string_lossy().replace('\\', "/");
    println!("cargo:rustc-env=ZERO_SAIL_PREP_INIT_BIN={path}");
    println!("cargo:rustc-cfg=prep_init_rust");
}

/// Best-effort staleness warning: the artifact is embedded as-is, so warn
/// (never fail) when prep-init sources are newer than it. Release builds
/// are protected structurally (fresh build + pinned path in release.yml).
fn warn_if_stale(manifest: &Path, artifact: &Path) {
    let Ok(artifact_modified) = std::fs::metadata(artifact).and_then(|m| m.modified()) else {
        return;
    };
    let mut newest: Option<SystemTime> = None;
    let mut track = |modified: SystemTime| {
        newest = Some(newest.map_or(modified, |n: SystemTime| n.max(modified)));
    };
    if let Ok(m) =
        std::fs::metadata(manifest.join("tools/prep-init/Cargo.toml")).and_then(|m| m.modified())
    {
        track(m);
    }
    let mut stack = vec![manifest.join("tools/prep-init/src")];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                stack.push(entry.path());
            } else if let Ok(m) = entry.metadata().and_then(|m| m.modified()) {
                track(m);
            }
        }
    }
    if newest.is_some_and(|n| n > artifact_modified) {
        println!(
            "cargo:warning={} is older than the tools/prep-init sources; \
             embedding a stale /init — rebuild with `cd tools/prep-init && \
             cargo build --release --target x86_64-unknown-linux-musl`",
            artifact.display()
        );
    }
}
