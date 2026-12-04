//! What the app needs to know about running `sluicectl` through `pkexec`.
//!
//! `pkexec` itself exits with 126 when the password prompt is dismissed or
//! authorization fails, and 127 when it can't authorize at all, so
//! `sluicectl` never uses those codes.

/// Success.
pub const EXIT_OK: i32 = 0;
/// Any other failure; the reason is on stderr.
pub const EXIT_FAILED: i32 = 1;
/// Bad command line (clap's code).
pub const EXIT_USAGE: i32 = 2;
/// `set-config` rejected the file. stderr has one problem per line, naming
/// keys and line numbers but never values.
pub const EXIT_INVALID_CONFIG: i32 = 3;
/// Not running as root.
pub const EXIT_NOT_ROOT: i32 = 4;

/// `pkexec`: the user dismissed the prompt or wasn't authorized.
pub const PKEXEC_AUTH_FAILED: i32 = 126;
/// `pkexec`: couldn't authorize at all (no agent, no policy).
pub const PKEXEC_CANNOT_AUTH: i32 = 127;

/// Largest WireGuard config `set-config` accepts on stdin.
pub const MAX_CONFIG_BYTES: usize = 64 * 1024;
