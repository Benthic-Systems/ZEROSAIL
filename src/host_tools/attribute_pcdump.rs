//! `zero-sail attribute-pcdump` — pcdump RIP→DSO attribution CLI.
//!
//! The implementation lives in [`super::pcattr`], a pure module with
//! no crate-internal dependencies: the in-guest `dso-attr` tool
//! (`tools/guest-tools`) includes the same file by path, so host and
//! guest attribute pcdump output with identical code. This wrapper
//! keeps the host subcommand entry point and its documentation.

use std::process::ExitCode;

/// Run the host `attribute-pcdump` subcommand (`args[0]` is the
/// subcommand name; see [`super::pcattr::run`] for the full CLI).
pub fn run(args: &[String]) -> ExitCode {
    super::pcattr::run(args)
}
