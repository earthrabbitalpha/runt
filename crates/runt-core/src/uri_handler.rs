// SPDX-License-Identifier: GPL-3.0-or-later
//! `roblox-player://` URI handling: extract the place id from a join
//! URI and register Runt as the desktop handler for the scheme, so
//! "join" links open through Runt's launchers.

use anyhow::{Context as _, Result};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

/// Desktop-entry file name written by [`register`].
pub const DESKTOP_FILE: &str = "dev.runt.Runt.desktop";

/// Suffix `/proc/self/exe` grows when the running binary was replaced
/// on disk (unlinked inode); it must never reach a desktop entry.
const DELETED_SUFFIX: &str = " (deleted)";

/// The URI scheme Runt handles.
pub const SCHEME: &str = "roblox-player";

/// Extract the place id from a `roblox-player://` URI.
///
/// Accepts the forms seen in the wild: `placeId=1234` in the query or
/// authority, `?placeId=...`, a `placeId/1234` path segment, and
/// percent-encoded separators or digits. The key match is
/// case-insensitive; only the digit run is returned.
pub fn parse_place_id(uri: &str) -> Option<String> {
    let decoded = percent_decode(uri);
    let lower = decoded.to_lowercase();
    let mut search_from = 0;
    while let Some(rel) = lower[search_from..].find("placeid") {
        let after_key = search_from + rel + "placeid".len();
        let digits = lower[after_key..]
            .trim_start_matches(|c| matches!(c, '=' | ':' | '/' | '?' | '&' | '#'))
            .trim_start();
        let digits: String = digits.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() {
            return Some(digits);
        }
        search_from = after_key;
    }
    None
}

/// The `.desktop` entry registering `exec_path` (the `runt` binary)
/// as the handler for `roblox-player://` URIs.
pub fn desktop_entry(exec_path: &str) -> String {
    let exec_path = exec_path.strip_suffix(DELETED_SUFFIX).unwrap_or(exec_path);
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Runt\n\
         Comment=Run macOS Roblox on Linux\n\
         Exec={} %u\n\
         Icon=dev.runt.Runt\n\
         Terminal=false\n\
         Categories=Game;Utility;\n\
         MimeType=x-scheme-handler/{SCHEME};\n\
         StartupWMClass=dev.runt.Runt\n",
        escape_exec(exec_path)
    )
}

/// Icon installed for the GUI itself (`dev.runt.Runt.png` in the
/// hicolor theme), embedded so manually-registered desktop entries
/// (debug builds, `target/debug/runt`) get a dock icon too, not only
/// packaged installs. Keep in sync with `crates/runt-gui/assets/logo.png`.
const ICON_BYTES: &[u8] = include_bytes!("../assets/logo.png");

/// Write the desktop entry under `<data_home>/applications` and make
/// it the default handler for the scheme (best-effort: missing
/// `xdg-mime`/`update-desktop-database` tools never fail the write).
pub fn register(cfg: &crate::config::Config, exec_path: &str) -> Result<PathBuf> {
    let dir = Path::new(&cfg.data_home).join("applications");
    std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    let path = dir.join(DESKTOP_FILE);
    write_atomic(&path, desktop_entry(exec_path).as_bytes())?;

    // Install the icon the entry names, or the dock shows a generic
    // glyph for Runt itself. Best-effort like the mime registration.
    let icon_dir = Path::new(&cfg.data_home).join("icons/hicolor/512x512/apps");
    if std::fs::create_dir_all(&icon_dir).is_ok() {
        let icon_path = icon_dir.join("dev.runt.Runt.png");
        let _ = std::fs::write(&icon_path, ICON_BYTES);
        let _ = Command::new("gtk-update-icon-cache")
            .args(["-f", "-t"])
            .arg(
                icon_dir
                    .parent()
                    .and_then(|p| p.parent())
                    .unwrap_or(&icon_dir),
            )
            .status();
    }

    let _ = Command::new("xdg-mime")
        .args([
            "default",
            DESKTOP_FILE,
            &format!("x-scheme-handler/{SCHEME}"),
        ])
        .status();
    let _ = Command::new("update-desktop-database").arg(&dir).status();
    Ok(path)
}

fn escape_exec(path: &str) -> String {
    let escaped = path.replace('%', "%%");
    if escaped.contains(|c| matches!(c, ' ' | '"' | '\'' | '`' | '$')) {
        let quoted = escaped
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('$', "\\$")
            .replace('`', "\\`");
        format!("\"{quoted}\"")
    } else {
        escaped
    }
}

/// Minimal percent-decoder for URI pieces: `%XX` becomes the byte, a
/// bare `%` is kept. Decoded bytes are read lossily, which is fine
/// for the ASCII place ids and keys this module looks for.
pub(crate) fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(byte) = u8::from_str_radix(hex, 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn write_atomic(path: &Path, body: &[u8]) -> Result<()> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp-{}-{n}", std::process::id()));
    std::fs::write(&tmp, body).with_context(|| format!("write {}", tmp.display()))?;
    std::fs::rename(&tmp, path)
        .with_context(|| format!("move {} to {}", tmp.display(), path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn parse_variants() {
        for (uri, want) in [
            ("roblox-player://placeId=1234", Some("1234")),
            ("roblox-player://?placeId=987654321", Some("987654321")),
            (
                "roblox-player://placeId=1818&gameInstanceId=abc",
                Some("1818"),
            ),
            ("roblox-player://PLACEID=42", Some("42")),
            ("roblox-player://Join/PlaceId=777", Some("777")),
            ("roblox-player://placeId/555", Some("555")),
            ("roblox-player://placeId%3D314", Some("314")),
            ("roblox-player://placeId=%31%32%33", Some("123")),
            ("roblox-player://x?gameId=9&placeid=2718#frag", Some("2718")),
            ("roblox-player://join?placeId=000123", Some("000123")),
        ] {
            assert_eq!(parse_place_id(uri).as_deref(), want, "{uri}");
        }
        for uri in [
            "roblox-player://join",
            "https://www.roblox.com/games/1234",
            "roblox-player://placeId=",
            "roblox-player://placeId=abc",
            "",
        ] {
            assert_eq!(parse_place_id(uri), None, "{uri}");
        }
    }

    #[test]
    fn desktop_entry_contents() {
        let entry = desktop_entry("/opt/runt/bin/runt");
        assert!(entry.starts_with("[Desktop Entry]\n"), "{entry}");
        assert!(entry.contains("Name=Runt\n"), "{entry}");
        assert!(entry.contains("Exec=/opt/runt/bin/runt %u\n"), "{entry}");
        assert!(
            entry.contains("MimeType=x-scheme-handler/roblox-player;\n"),
            "{entry}"
        );
        assert!(entry.contains("Icon=dev.runt.Runt\n"), "{entry}");
        assert!(entry.contains("StartupWMClass=dev.runt.Runt\n"), "{entry}");
        // A literal % in the exec path is doubled for the desktop spec.
        let escaped = desktop_entry("/opt/100%/runt");
        assert!(escaped.contains("Exec=/opt/100%%/runt %u"), "{escaped}");
        // A binary replaced while running reports a "(deleted)" exe
        // path; that suffix must not poison the registered handler.
        let replaced = desktop_entry("/opt/runt/bin/runt (deleted)");
        assert!(
            replaced.contains("Exec=/opt/runt/bin/runt %u\n"),
            "{replaced}"
        );
    }

    #[test]
    fn register_writes_entry_under_data_home() {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let unique = format!(
            "runt-uri-test-{}-{n}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let root = std::env::temp_dir().join(unique);
        let mut cfg = crate::config::Config::default();
        cfg.data_home = root.to_string_lossy().into_owned();

        let path = register(&cfg, "/usr/bin/runt").unwrap();
        assert_eq!(path, root.join("applications").join(DESKTOP_FILE));
        let body = std::fs::read_to_string(&path).unwrap();
        assert!(
            body.contains("MimeType=x-scheme-handler/roblox-player;"),
            "{body}"
        );
        assert!(body.contains("Exec=/usr/bin/runt %u"), "{body}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
