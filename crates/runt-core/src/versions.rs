// SPDX-License-Identifier: GPL-3.0-or-later
//! Roblox client version pinning and rollback records.
//!
//! The pin records the upload a user deliberately chose; the
//! last-installed record remembers what the most recent successful
//! install put into a prefix, so the GUI can offer a rollback. Both
//! are plain JSON under the install directory. This module depends
//! only on `config` and serde JSON.

use anyhow::{bail, Context as _, Result};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// A user-pinned Roblox client upload.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Pin {
    pub upload: String,
    pub version: String,
    pub sha256: String,
    pub pinned_at: String,
}

/// The Roblox client the last successful install used.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LastInstalled {
    pub upload: String,
    pub version: String,
}

/// One cached client download under `<install>/cache/roblox/<upload>`.
#[derive(Clone, Debug)]
pub struct CacheEntry {
    pub upload: String,
    pub path: String,
}

/// File name of the pin record inside the install directory.
pub const PIN_FILE: &str = "roblox-version-pin.json";

/// File name of the last-installed record inside the install directory.
pub const LAST_INSTALLED_FILE: &str = "last-installed.json";

/// Location of the pin record for `cfg`.
pub fn pin_path(cfg: &crate::config::Config) -> String {
    Path::new(&cfg.install_dir)
        .join(PIN_FILE)
        .to_string_lossy()
        .into_owned()
}

/// Load the pinned Roblox version, if one was saved.
pub fn load_pin(cfg: &crate::config::Config) -> Option<Pin> {
    let body = std::fs::read(pin_path(cfg)).ok()?;
    serde_json::from_slice(&body).ok()
}

/// Save the pinned Roblox version (atomic tmp+rename).
pub fn save_pin(cfg: &crate::config::Config, pin: &Pin) -> Result<()> {
    let body = serde_json::to_string_pretty(pin).context("serialize version pin")?;
    write_atomic(&PathBuf::from(pin_path(cfg)), body.as_bytes())
}

/// Location of the last-installed record for `cfg`.
pub fn last_installed_path(cfg: &crate::config::Config) -> String {
    Path::new(&cfg.install_dir)
        .join(LAST_INSTALLED_FILE)
        .to_string_lossy()
        .into_owned()
}

/// Record `version` as the most recently installed Roblox client.
pub fn record_last_installed(
    cfg: &crate::config::Config,
    v: &crate::roblox::Version,
) -> Result<()> {
    if cfg.install_dir.is_empty() {
        bail!("install directory is empty");
    }
    let record = LastInstalled {
        upload: v.upload.clone(),
        version: v.version.clone(),
    };
    let body = serde_json::to_string_pretty(&record).context("serialize last-installed record")?;
    write_atomic(&PathBuf::from(last_installed_path(cfg)), body.as_bytes())
}

/// Load the last-installed record, if one was saved.
pub fn load_last_installed(cfg: &crate::config::Config) -> Option<LastInstalled> {
    let body = std::fs::read(last_installed_path(cfg)).ok()?;
    serde_json::from_slice(&body).ok()
}

/// List the cached Roblox uploads under `<install>/cache/roblox`,
/// sorted by upload name.
pub fn list_cached_versions(cfg: &crate::config::Config) -> Vec<CacheEntry> {
    let root = Path::new(&cfg.cache_dir).join("roblox");
    let mut out: Vec<CacheEntry> = Vec::new();
    let entries = match std::fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(_) => return out,
    };
    for entry in entries.flatten() {
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if !is_dir {
            continue;
        }
        out.push(CacheEntry {
            upload: entry.file_name().to_string_lossy().into_owned(),
            path: entry.path().to_string_lossy().into_owned(),
        });
    }
    out.sort_by(|a, b| a.upload.cmp(&b.upload));
    out
}

/// Current UTC time as an RFC 3339 string (`YYYY-MM-DDTHH:MM:SSZ`).
/// Computed without a date crate: the civil-date conversion is Howard
/// Hinnant's algorithm, the same pattern `upstream` uses for its
/// payload record timestamps.
pub fn now_rfc3339_utc() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let day_secs = secs.rem_euclid(86_400);
    let (hour, minute, second) = (day_secs / 3600, (day_secs % 3600) / 60, day_secs % 60);

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn write_atomic(path: &Path, body: &[u8]) -> Result<()> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("create {}", parent.display()))?;
        }
    }
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        ".{}.tmp-{}-{n}",
        path.file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "record".to_string()),
        std::process::id()
    );
    let tmp = path
        .parent()
        .map(|p| p.join(&tmp_name))
        .unwrap_or_else(|| PathBuf::from(&tmp_name));
    std::fs::write(&tmp, body).with_context(|| format!("write {}", tmp.display()))?;
    std::fs::rename(&tmp, path)
        .with_context(|| format!("move {} to {}", tmp.display(), path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(tag: &str) -> TestDir {
            let n = COUNTER.fetch_add(1, Ordering::SeqCst);
            let unique = format!(
                "runt-versions-test-{tag}-{}-{n}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            );
            let path = std::env::temp_dir().join(unique);
            std::fs::create_dir_all(&path).unwrap();
            TestDir(path)
        }

        fn cfg(&self) -> crate::config::Config {
            let mut cfg = crate::config::Config::default();
            cfg.set_install_dir(self.0.to_string_lossy().as_ref());
            cfg
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn pin_round_trip() {
        let dir = TestDir::new("pin");
        let cfg = dir.cfg();
        assert!(load_pin(&cfg).is_none());
        let pin = Pin {
            upload: "version-abc".to_string(),
            version: "0.748.0".to_string(),
            sha256: "deadbeef".to_string(),
            pinned_at: now_rfc3339_utc(),
        };
        save_pin(&cfg, &pin).unwrap();
        assert_eq!(load_pin(&cfg), Some(pin));
        assert!(pin_path(&cfg).ends_with(PIN_FILE));
    }

    #[test]
    fn last_installed_round_trip() {
        let dir = TestDir::new("last");
        let cfg = dir.cfg();
        assert!(load_last_installed(&cfg).is_none());
        let version = crate::roblox::Version {
            upload: "version-xyz".to_string(),
            version: "0.749.0".to_string(),
        };
        record_last_installed(&cfg, &version).unwrap();
        assert_eq!(
            load_last_installed(&cfg),
            Some(LastInstalled {
                upload: "version-xyz".to_string(),
                version: "0.749.0".to_string(),
            })
        );
    }

    #[test]
    fn list_cached_versions_sorted_dirs_only() {
        let dir = TestDir::new("cache");
        let cfg = dir.cfg();
        assert!(list_cached_versions(&cfg).is_empty());
        let root = Path::new(&cfg.cache_dir).join("roblox");
        std::fs::create_dir_all(root.join("version-b")).unwrap();
        std::fs::create_dir_all(root.join("version-a")).unwrap();
        std::fs::write(root.join("not-a-dir"), "x").unwrap();
        let got = list_cached_versions(&cfg);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].upload, "version-a");
        assert_eq!(got[1].upload, "version-b");
        assert!(got[0].path.ends_with("version-a"));
    }

    #[test]
    fn now_rfc3339_shape() {
        let now = now_rfc3339_utc();
        assert_eq!(now.len(), 20, "{now}");
        assert!(now.ends_with('Z'));
        assert_eq!(&now[4..5], "-");
        assert_eq!(&now[10..11], "T");
        assert_eq!(&now[13..14], ":");
    }
}
