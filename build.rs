//! Embeds the prebuilt Rust initramfs `/init` (`tools/prep-init`) into the
//! main binary when it is available.
//!
//! The guest binary must be a static x86_64 Linux executable, so it is a
//! separate crate built for `x86_64-unknown-linux-musl` by an explicit
//! step (CI or a developer), never by this build script: recursive cargo
//! here would deadlock on the package-cache lock the outer cargo holds.
//!
//! - `ZERO_SAIL_PREP_INIT=<path>` forces a path (relative to the package
//!   root); a missing or non-ELF file is a hard build error.
//! - Otherwise the conventional `tools/prep-init/target/.../prep-init`
//!   build output is used when it exists.
//! - Otherwise `cfg(prep_init_rust)` stays off and `src/prep.rs` falls
//!   back to the checked-in shell script.

use std::env;
use std::io::Read;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=ZERO_SAIL_PREP_INIT");
    println!("cargo:rustc-check-cfg=cfg(prep_init_rust)");

    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let default =
        manifest.join("tools/prep-init/target/x86_64-unknown-linux-musl/release/prep-init");
    // Re-run when the guest binary changes or appears.
    println!("cargo:rerun-if-changed={}", default.display());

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

    // include_bytes! takes the path as a string literal; forward slashes
    // work on every host and avoid backslash escaping in the literal.
    let path = path.to_string_lossy().replace('\\', "/");
    println!("cargo:rustc-env=ZERO_SAIL_PREP_INIT_BIN={path}");
    println!("cargo:rustc-cfg=prep_init_rust");
}
