// SPDX-License-Identifier: GPL-3.0-or-later
//! Check the GitHub release feed for a newer Runt and replace the
//! running binary with the published one. The check is best effort: callers
//! surface it in a menu and must survive the host being offline.

use anyhow::{Result, anyhow, bail};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Defaults point at this repo's GitHub releases feed. Both are
/// overridable with `RUNT_UPDATE_SERVER`/`RUNT_UPDATE_REPO` for mirrors
/// speaking the same API shape.
pub const DEFAULT_SERVER: &str = "https://api.github.com";
pub const DEFAULT_REPO: &str = "earthrabbitalpha/runt";

/// Bounds the background check so a menu never waits on the network for long.
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(5);

/// A published Runt release and its downloadable assets.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Release {
    #[serde(rename = "tag_name", default)]
    pub tag: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub assets: Vec<ReleaseAsset>,
    /// Asset name -> download URL, filled in by [`latest`]. Not part of the
    /// wire format.
    #[serde(skip)]
    pub urls: HashMap<String, String>,
}

/// One file attached to a release.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct ReleaseAsset {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub browser_download_url: String,
}

/// Resolve the release feed base URL, honouring the environment.
pub fn server() -> String {
    for key in ["RUNT_UPDATE_SERVER"] {
        if let Ok(v) = std::env::var(key) {
            let v = v.trim_end_matches('/');
            if !v.is_empty() {
                return v.to_string();
            }
        }
    }
    DEFAULT_SERVER.to_string()
}

/// Resolve the release repository (`owner/repo`), honouring the environment.
pub fn repo() -> String {
    for key in ["RUNT_UPDATE_REPO"] {
        if let Ok(v) = std::env::var(key) {
            let v = v.trim_matches('/');
            if !v.is_empty() {
                return v.to_string();
            }
        }
    }
    DEFAULT_REPO.to_string()
}

/// Fetch the newest published release from the release feed.
pub fn latest() -> Result<Release> {
    if repo().is_empty() || server().is_empty() {
        bail!("no update feed configured (set RUNT_UPDATE_SERVER and RUNT_UPDATE_REPO)");
    }
    let repo_path = repo()
        .split('/')
        .map(path_escape)
        .collect::<Vec<_>>()
        .join("/");
    let endpoint = format!("{}/repos/{repo_path}/releases/latest", server());
    let body = crate::download::get_text(&endpoint, 1 << 20)?;
    let mut release: Release =
        serde_json::from_str(&body).map_err(|e| anyhow!("parse release feed: {e}"))?;
    if release.tag.is_empty() {
        bail!("release feed has no tag");
    }
    release.urls = release
        .assets
        .iter()
        .map(|asset| (asset.name.clone(), asset.browser_download_url.clone()))
        .collect();
    Ok(release)
}

/// Fetch the latest release and report whether it is newer than the running
/// binary. A dev build (unparsable version) never reports newer.
pub fn check() -> Result<(Release, bool)> {
    let release = latest()?;
    let newer = is_newer(&release.tag, crate::version::VERSION);
    Ok((release, newer))
}

/// Report whether `latest` is a strictly newer x.y.z than `current`.
/// Versions may carry a leading `v` and a `-suffix`; only the numbers compare.
pub fn is_newer(latest: &str, current: &str) -> bool {
    let (l, ok1) = parse_semver(latest);
    let (c, ok2) = parse_semver(current);
    if !ok1 || !ok2 {
        return false;
    }
    compare3(&l, &c) > 0
}

fn parse_semver(v: &str) -> ([i64; 3], bool) {
    let mut v = v.trim().strip_prefix('v').unwrap_or_else(|| v.trim());
    if let Some(i) = v.find(['-', '+']) {
        v = &v[..i];
    }
    let parts: Vec<&str> = v.split('.').collect();
    if parts.len() != 3 {
        return ([0; 3], false);
    }
    let mut out = [0i64; 3];
    for (i, p) in parts.iter().enumerate() {
        match p.trim().parse::<i64>() {
            Ok(n) if n >= 0 => out[i] = n,
            _ => return ([0; 3], false),
        }
    }
    (out, true)
}

fn compare3(a: &[i64; 3], b: &[i64; 3]) -> i32 {
    for i in 0..3 {
        if a[i] != b[i] {
            if a[i] > b[i] {
                return 1;
            }
            return -1;
        }
    }
    0
}

/// The published binary asset for this machine.
pub fn asset_name() -> String {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    };
    format!("runt-linux-{arch}")
}

/// The published AppImage asset for this machine.
pub fn appimage_asset_name() -> String {
    format!("{}.AppImage", asset_name())
}

/// Resolves the running AppImage file when Runt is running from one.
fn running_appimage() -> Option<PathBuf> {
    let path = PathBuf::from(crate::config::appimage_path()?);
    Some(std::fs::canonicalize(&path).unwrap_or(path))
}

/// Download the newest release's binary for this architecture, verify it
/// against the release `SHA256SUMS`, and replace the running executable
/// atomically. The new version takes effect on restart.
pub fn self_update(u: &dyn crate::ui::Ui) -> Result<()> {
    let release = latest()?;
    let appimage = running_appimage();
    let (asset, target) = match &appimage {
        Some(path) => (appimage_asset_name(), path.clone()),
        None => (asset_name(), self_path()?),
    };
    let asset_url = release
        .urls
        .get(&asset)
        .ok_or_else(|| anyhow!("release {} has no {} asset", release.tag, asset))?;
    let asset_url = asset_url.clone();
    let sums_url = release
        .urls
        .get("SHA256SUMS")
        .ok_or_else(|| anyhow!("release {} has no SHA256SUMS asset", release.tag))?;
    let sums_url = sums_url.clone();

    let temp = TempDir::new("runt-update-")?;

    let mut expected: String = String::new();
    {
        let sums_path = temp.path().join("SHA256SUMS");
        let sums_path_str = sums_path.to_string_lossy().into_owned();
        let asset_for_sums = asset.clone();
        let mut fetch_sums = || -> Result<()> {
            crate::download::fetch(&sums_url, &sums_path_str, "", "SHA256SUMS")?;
            expected = sha_for(&sums_path_str, &asset_for_sums)?;
            Ok(())
        };
        u.step("Downloading SHA256SUMS", &mut fetch_sums)?;
    }

    let binary = temp.path().join(&asset);
    let binary_str = binary.to_string_lossy().into_owned();
    let label = format!("Runt {}", release.tag);
    {
        let expected_ref = expected.clone();
        let mut fetch_binary = || -> Result<()> {
            crate::download::fetch(&asset_url, &binary_str, &expected_ref, &label)
        };
        u.step(&format!("Downloading {}", release.tag), &mut fetch_binary)?;
    }
    if !expected.is_empty() {
        let actual = crate::download::sha256_file(&binary_str)?;
        if !actual.eq_ignore_ascii_case(&expected) {
            bail!(
                "checksum mismatch for {}\n  expected: {}\n  actual:   {}",
                label,
                expected,
                actual
            );
        }
    }
    set_executable(&binary)?;

    let dir = target
        .parent()
        .ok_or_else(|| anyhow!("running executable has no parent directory"))?
        .to_path_buf();
    let staged = dir.join(".runt-update.new");
    let _ = std::fs::remove_file(&staged);
    // Stage the new binary beside the target so the final rename is atomic
    // on the same filesystem (the download temp dir may be on another fs).
    std::fs::copy(&binary, &staged)?;
    set_executable(&staged)?;
    if let Err(err) = std::fs::rename(&staged, &target) {
        let _ = std::fs::remove_file(&staged);
        return Err(err.into());
    }
    u.success(&format!(
        "Updated Runt to {}. Restart to use the new version.",
        release.tag
    ));
    Ok(())
}

fn set_executable(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

/// Resolve the running executable's real file, following symlinks such as
/// `~/.local/bin/runt` so the linked target is replaced.
fn self_path() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    if exe.is_absolute() {
        Ok(exe)
    } else {
        let cwd = std::env::current_dir()?;
        Ok(cwd.join(exe))
    }
}

/// Read a sha256sum-style file and return the digest for `name`.
fn sha_for(sums_path: &str, name: &str) -> Result<String> {
    let body = std::fs::read_to_string(sums_path)?;
    for line in body.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() != 2 {
            continue;
        }
        if fields[1].strip_prefix('*').unwrap_or(fields[1]) == name {
            return Ok(fields[0].to_string());
        }
    }
    bail!("SHA256SUMS has no entry for {name}")
}

/// Percent-escape a single URL path segment the way Go's `url.PathEscape`
/// does for the characters that occur in `owner/repo` strings.
fn path_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Result<Self> {
        for _ in 0..100 {
            let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "{}{}-{}-{}",
                prefix,
                std::process::id(),
                n,
                nanos
            ));
            match std::fs::create_dir(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        }
        bail!("create temporary directory")
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_newer() {
        let cases: &[(&str, &str, bool)] = &[
            ("v2.3.0", "2.2.5", true),
            ("2.3.1", "v2.3.0", true),
            ("v2.2.6", "v2.2.5", true),
            ("v2.2.5", "2.2.5", false),
            ("v2.2.4", "v2.2.5", false),
            ("v2.10.0", "v2.9.9", true),
            ("v3.0.0", "v2.9.9", true),
            ("v2.2.5-14-gabc123", "v2.2.5", false),
            ("dev", "v2.2.5", false),
            ("v2.2.5", "v2.2.5-14-gabc123-dirty", false),
            ("", "v2.2.5", false),
            ("v2.2.5+build", "v2.2.4", true),
            (" v2.2.6 ", "v2.2.5", true),
            ("2.2", "2.2.5", false),
            ("2.2.5.1", "2.2.5", false),
        ];
        for &(latest, current, want) in cases {
            assert_eq!(
                is_newer(latest, current),
                want,
                "is_newer({latest:?}, {current:?})"
            );
        }
    }

    fn temp_file(name: &str, body: &str) -> PathBuf {
        let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "runt-update-test-{}-{n}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(name);
        std::fs::write(&path, body).expect("write temp file");
        path
    }

    #[test]
    fn test_sha_for() {
        let path = temp_file(
            "SHA256SUMS",
            "abc123  runt-linux-amd64\ndef456  runt-linux-arm64\n",
        );
        let dir = path.parent().expect("parent").to_path_buf();
        let got =
            sha_for(path.to_str().expect("utf8"), "runt-linux-arm64").expect("sha_for known asset");
        assert_eq!(got, "def456");
        assert!(sha_for(path.to_str().expect("utf8"), "runt-linux-mips").is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn test_sha_for_binary_marker() {
        let path = temp_file("SHA256SUMS", "abc123 *runt-linux-amd64\n");
        let dir = path.parent().expect("parent").to_path_buf();
        let got = sha_for(path.to_str().expect("utf8"), "runt-linux-amd64")
            .expect("sha_for starred asset");
        assert_eq!(got, "abc123");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn test_asset_name() {
        let name = asset_name();
        assert!(
            name.starts_with("runt-linux-"),
            "asset name should use the Runt prefix: {name}"
        );
        match std::env::consts::ARCH {
            "x86_64" => assert_eq!(name, "runt-linux-amd64"),
            "aarch64" => assert_eq!(name, "runt-linux-arm64"),
            _ => {}
        }
        assert_eq!(appimage_asset_name(), format!("{name}.AppImage"));
    }

    #[test]
    fn test_release_json() {
        let body = r#"{
            "tag_name": "v3.1.0",
            "body": "notes",
            "assets": [
                {"name": "runt-linux-amd64", "browser_download_url": "https://example.invalid/runt-linux-amd64"},
                {"name": "SHA256SUMS", "browser_download_url": "https://example.invalid/SHA256SUMS"}
            ]
        }"#;
        let release: Release = serde_json::from_str(body).expect("parse release");
        assert_eq!(release.tag, "v3.1.0");
        assert_eq!(release.assets.len(), 2);
        assert_eq!(release.assets[0].name, "runt-linux-amd64");
        assert_eq!(
            release.assets[0].browser_download_url,
            "https://example.invalid/runt-linux-amd64"
        );
        assert!(release.urls.is_empty(), "urls are filled in by latest()");
    }

    #[test]
    fn test_check_timeout() {
        assert_eq!(CHECK_TIMEOUT, Duration::from_secs(5));
    }

    #[test]
    fn test_path_escape() {
        assert_eq!(
            path_escape("earthrabbitalpha/runt"),
            "earthrabbitalpha%2Frunt"
        );
        assert_eq!(path_escape("owner/repo.name~1"), "owner%2Frepo.name~1");
    }
}
