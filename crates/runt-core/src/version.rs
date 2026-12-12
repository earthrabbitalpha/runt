// SPDX-License-Identifier: GPL-3.0-or-later
//! Build-time version metadata (Rust port of `internal/version`).
//!
//! Values can be overridden at build time with environment variables, e.g.
//! `RUNT_VERSION=2.6.0 cargo build` via the build configuration in the
//! Makefile/Nix package.

/// Runt release version.
pub const VERSION: &str = match option_env!("RUNT_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

/// Git revision the binary was built from.
pub const COMMIT: &str = match option_env!("RUNT_COMMIT") {
    Some(v) => v,
    None => "unknown",
};

/// Date the binary was built.
pub const BUILD_DATE: &str = match option_env!("RUNT_BUILD_DATE") {
    Some(v) => v,
    None => "unknown",
};

/// Short description used by the banner and documentation.
pub const TAGLINE: &str = "Run the macOS Roblox client on Linux — in Rust.";

/// Disclaimer shown in help and version output.
pub const DISCLAIMER: &str = "Not affiliated with Roblox, Opiumware or any other executor.";
