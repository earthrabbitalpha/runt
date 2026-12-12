// SPDX-License-Identifier: GPL-3.0-or-later
//! Check whether the pinned Roblox client is still compatible with the
//! executor payloads. Roblox's production channel moves ahead of the
//! pinned executor client regularly; a newer client loads the dylib but
//! never opens the executor's port range, so the executor UI reports
//! that no instances were found. These checks surface that drift and
//! verify the patchability of a candidate archive before the pins are
//! bumped. Port of the Go `payload` package.

use anyhow::{anyhow, bail, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Header padding a new LC_LOAD_DYLIB needs for the longest guest path
/// we inject. The opiumware guest path is ~75 bytes; the command is 24
/// bytes plus the path plus a NUL, aligned to 8.
pub fn min_padding() -> usize {
    let path_len = crate::executor_opiumware::GUEST_LIBRARY_PATH.len();
    (24 + path_len + 1 + 7) & !7
}

/// Compares the pinned executor client with the live production build.
#[derive(Clone, Debug, Default)]
pub struct Drift {
    pub pinned: String,
    pub latest: Option<crate::roblox::Version>,
    pub ahead: bool,
}

/// Fetch the live client and report whether the pinned executor client
/// is behind it.
pub fn drifted() -> Result<Drift> {
    let latest = crate::roblox::latest()?;
    Ok(Drift {
        ahead: latest.upload != crate::config::DEFAULT_ROBLOX_VERSION,
        pinned: crate::config::DEFAULT_ROBLOX_VERSION.to_string(),
        latest: Some(latest),
    })
}

/// Download the configured Roblox archive (the pinned executor client
/// unless the config URL was overridden) and verify the executor can
/// still patch it: libmimalloc.3.dylib must exist, be a 64-bit Mach-O,
/// and have enough header padding for the injected load command.
pub fn check(cfg: &crate::config::Config, u: &dyn crate::ui::Ui) -> Result<()> {
    let temp = make_temp_dir()?;
    let result = check_inner(cfg, u, &temp);
    let _ = fs::remove_dir_all(&temp);
    result
}

fn check_inner(cfg: &crate::config::Config, u: &dyn crate::ui::Ui, temp: &Path) -> Result<()> {
    let url = if cfg.roblox_url.is_empty() {
        crate::roblox::archive_url(&cfg.roblox_version)
    } else {
        cfg.roblox_url.clone()
    };

    let archive = temp.join(safe_upload_name(&cfg.roblox_version));
    let archive_str = archive.to_string_lossy().into_owned();
    u.step(&format!("Downloading {}", cfg.roblox_version), &mut || {
        crate::download::fetch(
            &url,
            &archive_str,
            &cfg.roblox_sha,
            &format!("Roblox {}", cfg.roblox_version),
        )
    })?;

    let contents = temp.join("extracted");
    let contents_str = contents.to_string_lossy().into_owned();
    u.step("Extracting archive", &mut || {
        crate::download::extract_zip(&archive_str, &contents_str)
    })?;

    let app = crate::roblox::find_app(&contents_str)?;
    let mimalloc = Path::new(&app)
        .join("Contents/MacOS/libmimalloc.3.dylib")
        .to_string_lossy()
        .into_owned();
    u.step("Verifying patchability", &mut || {
        verify_patchable(&mimalloc)
    })?;

    u.success(&format!(
        "Pinned client {} is patchable: libmimalloc.3.dylib has enough header padding.",
        cfg.roblox_version
    ));
    u.info("Runtime compatibility still needs a graphical session: launch the patched Roblox.app and confirm the executor's 127.0.0.1:8390-8420 listener opens.");
    Ok(())
}

/// Check the Mach-O header padding for the injected load command.
fn verify_patchable(path: &str) -> Result<()> {
    let info = fs::metadata(path).map_err(|e| anyhow!("pinned client is not patchable: {e}"))?;
    if info.is_dir() {
        bail!("pinned client is not patchable: {path} is a directory");
    }
    let padding =
        crate::macho::padding(path).map_err(|e| anyhow!("pinned client is not patchable: {e}"))?;
    if padding < min_padding() as u64 {
        bail!(
            "pinned client is not patchable: header padding is {padding} bytes, need {}",
            min_padding()
        );
    }
    Ok(())
}

/// Keep the archive name filesystem-safe.
fn safe_upload_name(upload: &str) -> String {
    if upload.contains('/') || upload.contains('\\') {
        return "roblox.zip".to_string();
    }
    format!("{upload}.zip")
}

fn make_temp_dir() -> Result<PathBuf> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    for _ in 0..100 {
        let unique = format!(
            "runt-check-{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().join(unique);
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(anyhow!("{e}")),
        }
    }
    Err(anyhow!("create temporary directory: too many attempts"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    /// Mirrors the macho package's synthetic Mach-O: a 64-bit
    /// little-endian file with one LC_SEGMENT_64 whose section data
    /// starts at `first_data`.
    fn build_synthetic(first_data: u64) -> Vec<u8> {
        let mut data = vec![0u8; 5000];
        let put_u32 = |data: &mut [u8], offset: usize, value: u32| {
            data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        };
        let put_u64 = |data: &mut [u8], offset: usize, value: u64| {
            data[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
        };
        put_u32(&mut data, 0, 0xfeed_facf);
        put_u32(&mut data, 4, 0x0100_0007); // CPU_TYPE_X86_64
        put_u32(&mut data, 12, 2); // MH_EXECUTE
        put_u32(&mut data, 16, 1); // ncmds
        put_u32(&mut data, 20, 152); // sizeofcmds
        put_u32(&mut data, 32, 0x19); // LC_SEGMENT_64
        put_u32(&mut data, 36, 152);
        put_u32(&mut data, 32 + 64, 1); // nsects
        let section = 32 + 72;
        put_u64(&mut data, section + 40, 1); // filesize
        put_u32(&mut data, section + 48, first_data as u32); // fileoff
        data
    }

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(tag: &str) -> TestDir {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let unique = format!(
                "runt-test-{}-{}-{}-{}",
                tag,
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            );
            let path = std::env::temp_dir().join(unique);
            fs::create_dir_all(&path).unwrap();
            TestDir(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Test UI that just runs steps inline.
    struct StubUi;

    impl crate::ui::Ui for StubUi {
        fn info(&self, _msg: &str) {}
        fn warn(&self, _msg: &str) {}
        fn error(&self, _msg: &str) {}
        fn success(&self, _msg: &str) {}
        fn section(&self, _title: &str) {}
        fn banner(&self) {}
        fn confirm(&self, _prompt: &str) -> bool {
            false
        }
        fn prompt(&self, _prompt: &str, fallback: &str) -> String {
            fallback.to_string()
        }
        fn select(&self, _title: &str, _options: &[&str]) -> Result<usize> {
            Ok(0)
        }
        fn step(&self, _msg: &str, f: &mut dyn FnMut() -> Result<()>) -> Result<()> {
            f()
        }
        fn is_interactive(&self) -> bool {
            false
        }
    }

    fn write_roblox_zip(path: &Path, first_data: u64) {
        let file = fs::File::create(path).unwrap();
        let mut writer = ZipWriter::new(file);
        writer
            .start_file(
                "RobloxPlayer.app/Contents/MacOS/libmimalloc.3.dylib",
                SimpleFileOptions::default().unix_permissions(0o755),
            )
            .unwrap();
        writer.write_all(&build_synthetic(first_data)).unwrap();
        writer.finish().unwrap();
    }

    #[test]
    fn verify_patchable_accepts_padded_header() {
        let dir = TestDir::new("padded");
        let path = dir.0.join("libmimalloc.3.dylib");
        fs::write(&path, build_synthetic(4096)).unwrap();
        verify_patchable(&path.to_string_lossy()).unwrap();
    }

    #[test]
    fn verify_patchable_rejects_full_header() {
        let dir = TestDir::new("full");
        let path = dir.0.join("libmimalloc.3.dylib");
        fs::write(&path, build_synthetic(184)).unwrap();
        assert!(verify_patchable(&path.to_string_lossy()).is_err());
    }

    #[test]
    fn verify_patchable_rejects_missing_file() {
        let dir = TestDir::new("missing");
        let path = dir.0.join("missing.dylib");
        assert!(verify_patchable(&path.to_string_lossy()).is_err());
    }

    #[test]
    fn min_padding_covers_guest_library_path() {
        // The command is 24 bytes of header, the path, a NUL, aligned to 8.
        let path_len = "/Applications/Roblox.app/Contents/Resources/libOpiumware.dylib".len();
        assert_eq!(min_padding(), (24 + path_len + 1 + 7) & !7);
    }

    #[test]
    fn safe_upload_name_rejects_path_separators() {
        assert_eq!(safe_upload_name("version-abc/../evil"), "roblox.zip");
        assert_eq!(safe_upload_name("version-abc"), "version-abc.zip");
    }

    #[test]
    fn check_uses_local_archive() {
        let dir = TestDir::new("check-ok");
        let zip_path = dir.0.join("roblox.zip");
        write_roblox_zip(&zip_path, 4096);

        let mut cfg = crate::config::Config::default();
        cfg.roblox_url = format!("file://{}", zip_path.to_string_lossy());
        cfg.roblox_version = "version-test".to_string();

        check(&cfg, &StubUi).unwrap();
    }

    #[test]
    fn check_fails_when_no_padding() {
        let dir = TestDir::new("check-nopad");
        let zip_path = dir.0.join("roblox.zip");
        write_roblox_zip(&zip_path, 184);

        let mut cfg = crate::config::Config::default();
        cfg.roblox_url = format!("file://{}", zip_path.to_string_lossy());
        cfg.roblox_version = "version-test".to_string();

        assert!(check(&cfg, &StubUi).is_err());
    }
}
