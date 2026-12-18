// SPDX-License-Identifier: GPL-3.0-or-later
//! Embedded Rosemary patch series (Rust port of `patches/embed.go`).
//!
//! Embeds the Rosemary source patch series so a Runt binary can build a
//! patched Rosemary without needing this Git checkout next to it.

use anyhow::{bail, Result};

const SERIES_TEXT: &str = include_str!("../../../patches/series");

/// Every `.patch` file in `patches/`, in lexical order (the Go fallback
/// order). `series()` prefers the order in the embedded `series` file.
static PATCHES: &[(&str, &str)] = &[
    (
        "rosemary-appkit-about-options.patch",
        include_str!("../../../patches/rosemary-appkit-about-options.patch"),
    ),
    (
        "rosemary-appkit-menu-tracking.patch",
        include_str!("../../../patches/rosemary-appkit-menu-tracking.patch"),
    ),
    (
        "rosemary-appkit-tao-activation.patch",
        include_str!("../../../patches/rosemary-appkit-tao-activation.patch"),
    ),
    (
        "rosemary-appkit-visual-effect-corner-radius.patch",
        include_str!("../../../patches/rosemary-appkit-visual-effect-corner-radius.patch"),
    ),
    (
        "rosemary-appkit.patch",
        include_str!("../../../patches/rosemary-appkit.patch"),
    ),
    (
        "rosemary-applicationservices-accessibility.patch",
        include_str!("../../../patches/rosemary-applicationservices-accessibility.patch"),
    ),
    (
        "rosemary-carbon-hotkeys.patch",
        include_str!("../../../patches/rosemary-carbon-hotkeys.patch"),
    ),
    (
        "rosemary-chkstk-import-alias.patch",
        include_str!("../../../patches/rosemary-chkstk-import-alias.patch"),
    ),
    (
        "rosemary-copyfile.patch",
        include_str!("../../../patches/rosemary-copyfile.patch"),
    ),
    (
        "rosemary-corefoundation-extras.patch",
        include_str!("../../../patches/rosemary-corefoundation-extras.patch"),
    ),
    (
        "rosemary-coreservices-systemconfig.patch",
        include_str!("../../../patches/rosemary-coreservices-systemconfig.patch"),
    ),
    (
        "rosemary-corevideo-metal.patch",
        include_str!("../../../patches/rosemary-corevideo-metal.patch"),
    ),
    (
        "rosemary-cxx-exceptions.patch",
        include_str!("../../../patches/rosemary-cxx-exceptions.patch"),
    ),
    (
        "rosemary-darwin-fs.patch",
        include_str!("../../../patches/rosemary-darwin-fs.patch"),
    ),
    (
        "rosemary-foundation-abstract-classes.patch",
        include_str!("../../../patches/rosemary-foundation-abstract-classes.patch"),
    ),
    (
        "rosemary-foundation-block-timers.patch",
        include_str!("../../../patches/rosemary-foundation-block-timers.patch"),
    ),
    (
        "rosemary-foundation-cookie-activity-globals.patch",
        include_str!("../../../patches/rosemary-foundation-cookie-activity-globals.patch"),
    ),
    (
        "rosemary-foundation-data-deallocator.patch",
        include_str!("../../../patches/rosemary-foundation-data-deallocator.patch"),
    ),
    (
        "rosemary-foundation-fast-enumeration.patch",
        include_str!("../../../patches/rosemary-foundation-fast-enumeration.patch"),
    ),
    (
        "rosemary-foundation-nocopy-data-release.patch",
        include_str!("../../../patches/rosemary-foundation-nocopy-data-release.patch"),
    ),
    (
        "rosemary-foundation-response-header.patch",
        include_str!("../../../patches/rosemary-foundation-response-header.patch"),
    ),
    (
        "rosemary-foundation-urlsession.patch",
        include_str!("../../../patches/rosemary-foundation-urlsession.patch"),
    ),
    (
        "rosemary-initializer-order.patch",
        include_str!("../../../patches/rosemary-initializer-order.patch"),
    ),
    (
        "rosemary-kern-not-supported.patch",
        include_str!("../../../patches/rosemary-kern-not-supported.patch"),
    ),
    (
        "rosemary-metal-present-after-minimum-duration.patch",
        include_str!("../../../patches/rosemary-metal-present-after-minimum-duration.patch"),
    ),
    (
        "rosemary-near-image-placement.patch",
        include_str!("../../../patches/rosemary-near-image-placement.patch"),
    ),
    (
        "rosemary-objc-classlist.patch",
        include_str!("../../../patches/rosemary-objc-classlist.patch"),
    ),
    (
        "rosemary-objc-runtime-extra.patch",
        include_str!("../../../patches/rosemary-objc-runtime-extra.patch"),
    ),
    (
        "rosemary-render-scale.patch",
        include_str!("../../../patches/rosemary-render-scale.patch"),
    ),
    (
        "rosemary-security-securetransport.patch",
        include_str!("../../../patches/rosemary-security-securetransport.patch"),
    ),
    (
        "rosemary-security-session-options.patch",
        include_str!("../../../patches/rosemary-security-session-options.patch"),
    ),
    (
        "rosemary-thread-suspend-blocked-signal.patch",
        include_str!("../../../patches/rosemary-thread-suspend-blocked-signal.patch"),
    ),
    (
        "rosemary-thread-suspend-trace.patch",
        include_str!("../../../patches/rosemary-thread-suspend-trace.patch"),
    ),
    (
        "rosemary-webkit-bundle-path.patch",
        include_str!("../../../patches/rosemary-webkit-bundle-path.patch"),
    ),
    (
        "rosemary-webkit-gtk-scheme-handlers.patch",
        include_str!("../../../patches/rosemary-webkit-gtk-scheme-handlers.patch"),
    ),
    (
        "rosemary-webkit-keyboard-focus.patch",
        include_str!("../../../patches/rosemary-webkit-keyboard-focus.patch"),
    ),
    (
        "rosemary-webkit-media-autoplay.patch",
        include_str!("../../../patches/rosemary-webkit-media-autoplay.patch"),
    ),
    (
        "rosemary-webkit-scheme-tasks.patch",
        include_str!("../../../patches/rosemary-webkit-scheme-tasks.patch"),
    ),
    (
        "rosemary-webkit-tauri.patch",
        include_str!("../../../patches/rosemary-webkit-tauri.patch"),
    ),
    (
        "rosemary-webkit-wry-view-setters.patch",
        include_str!("../../../patches/rosemary-webkit-wry-view-setters.patch"),
    ),
    (
        "rosemary-websockets.patch",
        include_str!("../../../patches/rosemary-websockets.patch"),
    ),
];

/// Series returns the patch file names in the order they must be applied.
pub fn series() -> Result<Vec<String>> {
    let mut names: Vec<String> = Vec::new();
    for line in SERIES_TEXT.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        names.push(line.to_string());
    }
    if names.is_empty() {
        // Fall back to every embedded patch in lexical order; the shipped
        // series file is always present, so this only guards against a
        // packaging error.
        names = PATCHES
            .iter()
            .map(|(name, _)| (*name).to_string())
            .collect();
    }
    Ok(names)
}

/// Read returns the contents of an embedded patch.
pub fn read(name: &str) -> Result<&'static str> {
    for (patch_name, body) in PATCHES {
        if *patch_name == name {
            return Ok(body);
        }
    }
    bail!("read patch {name}: not embedded")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_series_names_all_resolve_and_are_non_empty() {
        let names = series().expect("series");
        assert!(!names.is_empty(), "series must not be empty");
        for name in &names {
            let body = read(name).unwrap_or_else(|e| panic!("read {name}: {e}"));
            assert!(!body.trim().is_empty(), "{name} must not be empty");
        }
    }

    #[test]
    fn test_read_unknown_patch_errors() {
        assert!(read("rosemary-does-not-exist.patch").is_err());
    }

    #[test]
    fn test_rosemary_series_embeds_chkstk_alias() {
        // Port of patches/embed_test.go.
        const PATCH_NAME: &str = "rosemary-chkstk-import-alias.patch";
        let names = series().expect("Series");
        assert!(
            names.iter().any(|n| n == PATCH_NAME),
            "{PATCH_NAME} is not in the embedded Rosemary series"
        );
        let patch = read(PATCH_NAME).expect("read embedded patch");
        for symbol in [
            "\"___chkstk_darwin\" => chkstk",
            "sig!(\"____chkstk_darwin\", V)",
            "\"____chkstk_darwin\" => Some(bind!",
        ] {
            assert!(
                patch.contains(symbol),
                "{PATCH_NAME} does not contain {symbol:?}"
            );
        }
    }
}
