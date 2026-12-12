// SPDX-License-Identifier: GPL-3.0-or-later
//! Resolve Opiumware payload URLs from the vendor's own installer script
//! and remember what the last install used. Port of the Go `upstream`
//! package: the script is plain Bash assigning the payload locations to
//! three variables, so parsing it keeps Runt in step with upstream
//! without a second channel to maintain.

use anyhow::{anyhow, bail, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// The vendor installer script whose DYLIB, RESOURCES and UI assignments
/// are the source of truth for the payload locations.
pub const DEFAULT_SCRIPT_URL: &str = "https://gitlab.com/norbyv1/opiumware/-/raw/main/inst";

/// Name, inside an install directory, of the JSON record of the payload
/// URLs the last Opiumware install used.
pub const RECORD_FILE: &str = "opiumware-payloads.json";

/// The three payload locations parsed from the script.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Payloads {
    pub dylib: String,
    pub resources: String,
    pub ui: String,
}

/// Download the installer script and parse the payload URLs out of it.
/// `temp_dir` must already exist; the script is fetched into it and
/// removed again. All three URLs must be present and absolute HTTP(S).
pub fn resolve_opiumware(script_url: &str, temp_dir: &str) -> Result<Payloads> {
    let archive = Path::new(temp_dir).join("opiumware-installer.sh");
    let archive_str = archive.to_string_lossy().into_owned();
    let result = resolve_opiumware_inner(script_url, &archive_str);
    let _ = fs::remove_file(&archive);
    result
}

fn resolve_opiumware_inner(script_url: &str, archive: &str) -> Result<Payloads> {
    crate::download::fetch(script_url, archive, "", "Opiumware installer script")?;

    let body = fs::read(archive)?;
    let text = String::from_utf8_lossy(&body);

    // Matches `NAME="https://..."` shell assignments at the start of a
    // line, the way the vendor script declares its payloads.
    let assignment_re =
        regex::Regex::new(r#"(?m)^(DYLIB|RESOURCES|UI)="([^"]*)""#).map_err(|e| anyhow!("{e}"))?;

    let mut dylib = String::new();
    let mut resources = String::new();
    let mut ui = String::new();
    for captures in assignment_re.captures_iter(&text) {
        match &captures[1] {
            "DYLIB" => dylib = captures[2].to_string(),
            "RESOURCES" => resources = captures[2].to_string(),
            "UI" => ui = captures[2].to_string(),
            _ => {}
        }
    }

    let payloads = Payloads {
        dylib,
        resources,
        ui,
    };
    for (name, value) in [
        ("DYLIB", &payloads.dylib),
        ("RESOURCES", &payloads.resources),
        ("UI", &payloads.ui),
    ] {
        if value.is_empty() {
            bail!("installer script does not set {name}");
        }
        if !is_absolute_http_url(value) {
            bail!("installer script {name} is not an HTTP(S) URL");
        }
    }
    Ok(payloads)
}

/// True when `value` is an absolute http/https URL with a host.
fn is_absolute_http_url(value: &str) -> bool {
    let Some((scheme, rest)) = value.split_once(':') else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    let Some(after_slashes) = rest.strip_prefix("//") else {
        return false;
    };
    let host = after_slashes.split(['/', '?', '#']).next().unwrap_or("");
    !host.is_empty() && !value.chars().any(|c| c.is_control() || c == ' ')
}

/// What the last install downloaded.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Record {
    #[serde(default)]
    pub dylib: String,
    #[serde(default)]
    pub resources: String,
    #[serde(default)]
    pub ui: String,
    #[serde(default, rename = "installed_at")]
    pub installed_at: String,
}

/// The record file's location for an install directory.
pub fn record_path(install_dir: &str) -> String {
    PathBuf::from(install_dir)
        .join(RECORD_FILE)
        .to_string_lossy()
        .into_owned()
}

/// Read the last install's payload record. A missing file returns
/// `false`, which simply means no previous install is known.
pub fn load_record(install_dir: &str) -> Result<(Record, bool)> {
    let body = match fs::read(record_path(install_dir)) {
        Ok(body) => body,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok((Record::default(), false));
        }
        Err(e) => return Err(anyhow!("{e}")),
    };
    let record: Record =
        serde_json::from_slice(&body).map_err(|e| anyhow!("parse {RECORD_FILE}: {e}"))?;
    Ok((record, true))
}

/// Store the payload URLs an install just used.
pub fn save_record(install_dir: &str, payloads: &Payloads) -> Result<()> {
    let record = Record {
        dylib: payloads.dylib.clone(),
        resources: payloads.resources.clone(),
        ui: payloads.ui.clone(),
        installed_at: now_rfc3339_utc(),
    };
    let body = serde_json::to_string_pretty(&record)?;
    fs::write(record_path(install_dir), body)?;
    Ok(())
}

/// Names of the payloads whose URL differs between the last install and
/// a fresh parse of the vendor script.
pub fn changed_payloads(prev: &Record, current: &Payloads) -> Vec<String> {
    let mut changed = Vec::new();
    if !prev.dylib.is_empty() && prev.dylib != current.dylib {
        changed.push("libOpiumware.dylib".to_string());
    }
    if !prev.resources.is_empty() && prev.resources != current.resources {
        changed.push("resources".to_string());
    }
    if !prev.ui.is_empty() && prev.ui != current.ui {
        changed.push("UI".to_string());
    }
    changed
}

/// Current UTC time as an RFC 3339 string (`YYYY-MM-DDTHH:MM:SSZ`),
/// matching what Go's `time.Time` marshals to. Computed without a date
/// crate: the civil-date conversion is Howard Hinnant's algorithm.
fn now_rfc3339_utc() -> String {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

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
        fn path_str(&self) -> String {
            self.0.to_string_lossy().into_owned()
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const SAMPLE_SCRIPT: &str = r#"#!/usr/bin/env bash

set -euo pipefail

DYLIB="https://example.com/f/libopiumware"
RESOURCES="https://example.com/f/resources"
UI="https://example.com/f/ui"

section() {
    echo -e "==> $1"
}

# The parser must ignore assignments that are not the three payloads.
DYLIB_ALT="https://example.com/not-a-payload"

main() {
    run_step "Downloading" curl -L "$DYLIB"
}
"#;

    fn write_script(body: &str) -> (TestDir, String) {
        let dir = TestDir::new("script");
        let path = dir.0.join("inst");
        fs::write(&path, body).unwrap();
        let url = format!("file://{}", path.to_string_lossy());
        (dir, url)
    }

    #[test]
    fn resolve_opiumware_parses_the_three_payload_urls() {
        let (_dir, url) = write_script(SAMPLE_SCRIPT);
        let temp = TestDir::new("resolve-temp");
        let payloads = resolve_opiumware(&url, &temp.path_str()).unwrap();
        assert_eq!(payloads.dylib, "https://example.com/f/libopiumware");
        assert_eq!(payloads.resources, "https://example.com/f/resources");
        assert_eq!(payloads.ui, "https://example.com/f/ui");
        // Every parsed payload must reach the executor: a missing one
        // downloads from an empty URL.
        assert!(!payloads.dylib.is_empty());
        assert!(!payloads.resources.is_empty());
        assert!(!payloads.ui.is_empty());
        // The fetched script is cleaned up afterwards.
        assert!(!temp.0.join("opiumware-installer.sh").exists());
    }

    #[test]
    fn resolve_opiumware_rejects_missing_payload() {
        let (_dir, url) = write_script("DYLIB=\"https://example.com/f/lib\"\n");
        let temp = TestDir::new("resolve-missing");
        assert!(resolve_opiumware(&url, &temp.path_str()).is_err());
    }

    #[test]
    fn resolve_opiumware_rejects_non_http_payload() {
        let body = "DYLIB=\"ftp://example.com/f/lib\"\n\
                    RESOURCES=\"https://example.com/f/res\"\n\
                    UI=\"https://example.com/f/ui\"\n";
        let (_dir, url) = write_script(body);
        let temp = TestDir::new("resolve-nonhttp");
        assert!(resolve_opiumware(&url, &temp.path_str()).is_err());
    }

    #[test]
    fn record_round_trip() {
        let dir = TestDir::new("record");
        let install_dir = dir.path_str();
        let (record, existed) = load_record(&install_dir).unwrap();
        assert!(!existed);
        assert!(
            record.dylib.is_empty()
                && record.resources.is_empty()
                && record.ui.is_empty()
                && record.installed_at.is_empty()
        );

        let payloads = Payloads {
            dylib: "https://example.com/f/libopiumware".to_string(),
            resources: "https://example.com/f/resources".to_string(),
            ui: "https://example.com/f/ui".to_string(),
        };
        save_record(&install_dir, &payloads).unwrap();
        assert!(record_path(&install_dir).ends_with(RECORD_FILE));

        let (loaded, existed) = load_record(&install_dir).unwrap();
        assert!(existed);
        assert_eq!(loaded.dylib, payloads.dylib);
        assert_eq!(loaded.resources, payloads.resources);
        assert_eq!(loaded.ui, payloads.ui);
        assert!(
            loaded.installed_at.ends_with('Z') && loaded.installed_at.contains('T'),
            "installed_at = {:?}",
            loaded.installed_at
        );
    }

    #[test]
    fn changed_payloads_names_differing_payloads() {
        let prev = Record {
            dylib: "https://example.com/old/lib".to_string(),
            resources: "https://example.com/old/res".to_string(),
            ui: "https://example.com/old/ui".to_string(),
            installed_at: String::new(),
        };
        let current = Payloads {
            dylib: "https://example.com/new/lib".to_string(),
            resources: "https://example.com/new/res".to_string(),
            ui: "https://example.com/new/ui".to_string(),
        };
        assert_eq!(
            changed_payloads(&prev, &current),
            vec![
                "libOpiumware.dylib".to_string(),
                "resources".to_string(),
                "UI".to_string()
            ]
        );

        // Unchanged URLs and an empty previous record report nothing.
        let same = Payloads {
            dylib: prev.dylib.clone(),
            resources: prev.resources.clone(),
            ui: prev.ui.clone(),
        };
        assert!(changed_payloads(&prev, &same).is_empty());
        assert!(changed_payloads(&Record::default(), &current).is_empty());
    }
}
