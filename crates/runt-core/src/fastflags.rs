// SPDX-License-Identifier: GPL-3.0-or-later
//! Persistent FastFlags: a user-editable flag set stored as JSON in
//! the install directory and merged into each Roblox bundle's
//! `ClientAppSettings.json` at launch time.
//!
//! Values keep their JSON type: booleans, integers, floats and
//! strings round-trip through [`FlagValue`]. Unknown flags are passed
//! through untouched — Roblox ignores flags it does not know.

use anyhow::{Context as _, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// A FastFlag value with its JSON type preserved.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
pub enum FlagValue {
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
}

/// The saved flag set, keyed by flag name.
pub type FlagMap = BTreeMap<String, FlagValue>;

/// File name of the saved flag set inside the install directory.
pub const FLAGS_FILE: &str = "fastflags.json";

/// Location of the saved flag set for `cfg`.
pub fn flags_path(cfg: &crate::config::Config) -> String {
    Path::new(&cfg.install_dir)
        .join(FLAGS_FILE)
        .to_string_lossy()
        .into_owned()
}

/// Load the saved flag set. A missing or invalid file yields an empty
/// map: flags are an enhancement, never a reason to fail a launch.
pub fn load_flags(cfg: &crate::config::Config) -> FlagMap {
    let body = match std::fs::read(flags_path(cfg)) {
        Ok(body) => body,
        Err(_) => return FlagMap::new(),
    };
    serde_json::from_slice(&body).unwrap_or_default()
}

/// Save the flag set (atomic tmp+rename, pretty JSON).
pub fn save_flags(cfg: &crate::config::Config, flags: &FlagMap) -> Result<()> {
    let body = serde_json::to_string_pretty(flags).context("serialize fastflags")?;
    write_atomic(&PathBuf::from(flags_path(cfg)), body.as_bytes())
}

/// Infer a typed value from user-entered text: `true`/`false`
/// (case-insensitive) becomes a boolean, then an integer, then a
/// finite float; anything else stays a trimmed string.
pub fn infer_value(s: &str) -> FlagValue {
    let trimmed = s.trim();
    if trimmed.eq_ignore_ascii_case("true") {
        return FlagValue::Bool(true);
    }
    if trimmed.eq_ignore_ascii_case("false") {
        return FlagValue::Bool(false);
    }
    if let Ok(i) = trimmed.parse::<i64>() {
        return FlagValue::Int(i);
    }
    if let Ok(f) = trimmed.parse::<f64>() {
        if f.is_finite() {
            return FlagValue::Float(f);
        }
    }
    FlagValue::Str(trimmed.to_string())
}

/// Render a value back to editable text. Floats always carry a
/// decimal point or exponent so [`infer_value`] keeps the type.
pub fn value_to_string(v: &FlagValue) -> String {
    match v {
        FlagValue::Bool(b) => b.to_string(),
        FlagValue::Int(i) => i.to_string(),
        FlagValue::Float(f) => {
            let s = format!("{f}");
            if s.contains('.') || s.contains('e') || s.contains('E') {
                s
            } else {
                format!("{s}.0")
            }
        }
        FlagValue::Str(s) => s.clone(),
    }
}

/// Merge the saved flags into every Roblox bundle present in
/// `prefix_dir`. Both client-settings locations are written because
/// the vanilla and executor clients read different ones. Bundles
/// that do not exist are skipped, so no directories are created in
/// an empty prefix.
pub fn apply_to_prefix(cfg: &crate::config::Config, prefix_dir: &str) -> Result<()> {
    let flags = load_flags(cfg);
    if flags.is_empty() {
        return Ok(());
    }
    let apps = crate::config::apps_dir_for(prefix_dir);
    for bundle in ["RobloxVanilla.app", "Roblox.app"] {
        let bundle_dir = Path::new(&apps).join(bundle);
        if !bundle_dir.is_dir() {
            continue;
        }
        for rel in [
            "Contents/MacOS/ClientSettings/ClientAppSettings.json",
            "Contents/MacOS/ClientAppSettings.json",
        ] {
            let path = bundle_dir.join(rel);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("create {}", parent.display()))?;
            }
            let mut object: serde_json::Map<String, serde_json::Value> = match std::fs::read(&path)
            {
                Ok(body) => {
                    serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(&body)
                        .unwrap_or_default()
                }
                Err(_) => serde_json::Map::new(),
            };
            for (key, value) in &flags {
                object.insert(key.clone(), flag_to_json(value));
            }
            let body = serde_json::to_string_pretty(&serde_json::Value::Object(object))
                .context("serialize client settings")?;
            std::fs::write(&path, body).with_context(|| format!("write {}", path.display()))?;
        }
    }
    Ok(())
}

fn flag_to_json(v: &FlagValue) -> serde_json::Value {
    match v {
        FlagValue::Bool(b) => serde_json::Value::Bool(*b),
        FlagValue::Int(i) => serde_json::Value::Number((*i).into()),
        FlagValue::Float(f) => serde_json::Number::from_f64(*f)
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::Null),
        FlagValue::Str(s) => serde_json::Value::String(s.clone()),
    }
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
            .unwrap_or_else(|| "fastflags".to_string()),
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
    use std::time::{SystemTime, UNIX_EPOCH};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(tag: &str) -> TestDir {
            let n = COUNTER.fetch_add(1, Ordering::SeqCst);
            let unique = format!(
                "runt-fastflags-test-{tag}-{}-{n}-{}",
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
            cfg.set_install_dir(self.0.join("install").to_string_lossy().as_ref());
            cfg
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn infer_and_render_round_trip() {
        for (input, want) in [
            ("true", FlagValue::Bool(true)),
            ("FALSE", FlagValue::Bool(false)),
            ("42", FlagValue::Int(42)),
            ("-7", FlagValue::Int(-7)),
            ("1.5", FlagValue::Float(1.5)),
            ("2.0", FlagValue::Float(2.0)),
            ("hello world", FlagValue::Str("hello world".to_string())),
            ("  padded  ", FlagValue::Str("padded".to_string())),
            ("nan", FlagValue::Str("nan".to_string())),
            ("inf", FlagValue::Str("inf".to_string())),
        ] {
            let got = infer_value(input);
            assert_eq!(got, want, "infer_value({input:?})");
            assert_eq!(
                infer_value(&value_to_string(&got)),
                got,
                "round trip {input:?}"
            );
        }
        assert_eq!(value_to_string(&FlagValue::Bool(true)), "true");
        assert_eq!(value_to_string(&FlagValue::Int(-3)), "-3");
        assert_eq!(value_to_string(&FlagValue::Float(2.0)), "2.0");
        assert_eq!(value_to_string(&FlagValue::Str("x".to_string())), "x");
    }

    #[test]
    fn save_and_load_round_trip_typed() {
        let dir = TestDir::new("save-load");
        let cfg = dir.cfg();
        assert!(load_flags(&cfg).is_empty(), "missing file must load empty");
        let mut flags = FlagMap::new();
        flags.insert("FFlagBool".to_string(), FlagValue::Bool(true));
        flags.insert("FInt".to_string(), FlagValue::Int(9));
        flags.insert("FFloat".to_string(), FlagValue::Float(0.5));
        flags.insert("FString".to_string(), FlagValue::Str("abc".to_string()));
        save_flags(&cfg, &flags).unwrap();
        assert!(flags_path(&cfg).ends_with(FLAGS_FILE));
        assert_eq!(load_flags(&cfg), flags);
    }

    #[test]
    fn load_flags_invalid_file_is_empty() {
        let dir = TestDir::new("invalid");
        let cfg = dir.cfg();
        std::fs::create_dir_all(&cfg.install_dir).unwrap();
        std::fs::write(flags_path(&cfg), "not json").unwrap();
        assert!(load_flags(&cfg).is_empty());
    }

    #[test]
    fn apply_merges_preserving_existing_and_only_for_existing_bundles() {
        let dir = TestDir::new("apply");
        let cfg = dir.cfg();
        let mut flags = FlagMap::new();
        flags.insert("FFlagNew".to_string(), FlagValue::Bool(true));
        flags.insert("FInt".to_string(), FlagValue::Int(3));
        save_flags(&cfg, &flags).unwrap();

        // Empty flags are a no-op handled by the caller saving none;
        // here the prefix has only the vanilla bundle.
        let prefix = dir.0.join("prefix");
        let apps = crate::config::apps_dir_for(prefix.to_string_lossy().as_ref());
        let bundle = Path::new(&apps).join("RobloxVanilla.app");
        let settings = bundle.join("Contents/MacOS/ClientAppSettings.json");
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        std::fs::write(&settings, r#"{"Existing": "keep", "FInt": 1}"#).unwrap();

        apply_to_prefix(&cfg, prefix.to_string_lossy().as_ref()).unwrap();

        let merged: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(merged["Existing"], serde_json::json!("keep"));
        assert_eq!(merged["FFlagNew"], serde_json::json!(true));
        assert_eq!(merged["FInt"], serde_json::json!(3));

        // The ClientSettings location is created with the same merge.
        let nested = bundle.join("Contents/MacOS/ClientSettings/ClientAppSettings.json");
        let nested_value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&nested).unwrap()).unwrap();
        assert_eq!(nested_value["FInt"], serde_json::json!(3));

        // The executor bundle does not exist: nothing is created for it.
        assert!(!Path::new(&apps).join("Roblox.app").exists());
    }

    #[test]
    fn apply_with_no_flags_creates_nothing() {
        let dir = TestDir::new("apply-empty");
        let cfg = dir.cfg();
        let prefix = dir.0.join("prefix");
        apply_to_prefix(&cfg, prefix.to_string_lossy().as_ref()).unwrap();
        assert!(!prefix.exists());
    }
}
