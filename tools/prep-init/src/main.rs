//! PID 1 `/init` of the tiny initramfs: the Rust port of `src/prep-init.sh`.
//!
//! Build for the guest (static musl) and embed it into the initramfs:
//!
//! ```text
//! cd tools/prep-init
//! cargo build --release --target x86_64-unknown-linux-musl
//! ```
//!
//! The main crate's build script picks up
//! `tools/prep-init/target/x86_64-unknown-linux-musl/release/prep-init`
//! (or `$ZERO_SAIL_PREP_INIT`) and embeds it as `/init`, falling back to
//! the shell script when it was not built.

#[cfg(unix)]
fn main() {
    let mut sys = prep_init::unix::UnixSystem::new();
    prep_init::run_init(&mut sys);
}

#[cfg(not(unix))]
fn main() {
    eprintln!("prep-init is the Linux initramfs /init; build it for x86_64-unknown-linux-musl");
    std::process::exit(1);
}
