// SPDX-License-Identifier: GPL-3.0-or-later
//! Resolve the current macOS Roblox client and install it into a
//! Rosemary prefix. Port of the Go `roblox` package: both the pristine
//! vanilla bundle and the patchable bundle are produced here.

use anyhow::{anyhow, bail, Context as _, Result};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};

/// The untouched Roblox bundle used by the vanilla launcher and as the
/// source for executor copies. Executor UIs that expect the standard
/// guest path get a patched /Applications/Roblox.app; the clean bundle
/// stays under this name so vanilla play is never modified.
pub const PRISTINE_BUNDLE: &str = "RobloxVanilla.app";

/// The standard guest application path. Opiumware's UI copies this
/// bundle for multi-instance launches, so it must be the patched one.
pub const PLAYER_BUNDLE: &str = "Roblox.app";

/// The current macOS player deployment endpoint.
pub const MAC_PLAYER_ENDPOINT: &str =
    "https://clientsettingscdn.roblox.com/v2/client-version/MacPlayer";

/// Used when the CDN endpoint is unreachable.
pub const FALLBACK_ENDPOINT: &str = "https://clientsettings.roblox.com/v2/client-version/MacPlayer";

/// Where the macOS player archives live.
pub const CDN_BASE: &str = "https://setup.rbxcdn.com/mac";

/// A resolved Roblox deployment.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Version {
    /// The value used in the archive name, for example
    /// "version-2fc79d515be6449d".
    #[serde(rename = "clientVersionUpload")]
    pub upload: String,
    /// The human readable client version, for example "0.746.0.7461264".
    pub version: String,
}

#[derive(serde::Deserialize)]
struct ApiResponse {
    #[serde(default)]
    version: String,
    #[serde(default, rename = "clientVersionUpload")]
    client_version_upload: String,
    #[serde(default, rename = "bootstrapperVersion")]
    #[allow(dead_code)]
    bootstrapper_version: String,
}

/// Build the macOS player zip URL for a resolved deployment.
pub fn archive_url(upload: &str) -> String {
    format!("{CDN_BASE}/{upload}-RobloxPlayer.zip")
}

/// Ask Roblox which macOS client is current. No version is pinned here:
/// the user asked for the latest client, so it is resolved at install
/// time.
pub fn latest() -> Result<Version> {
    let mut last_err: Option<anyhow::Error> = None;
    for endpoint in [MAC_PLAYER_ENDPOINT, FALLBACK_ENDPOINT] {
        match latest_from(endpoint) {
            Ok(version) => return Ok(version),
            Err(e) => last_err = Some(e),
        }
    }
    match last_err {
        Some(e) => Err(anyhow!("resolve latest Roblox version: {e}")),
        None => Err(anyhow!("resolve latest Roblox version: no endpoints")),
    }
}

fn latest_from(endpoint: &str) -> Result<Version> {
    let body = crate::download::get_text(endpoint, 1 << 20)?;
    let parsed: ApiResponse =
        serde_json::from_str(&body).map_err(|e| anyhow!("{endpoint}: invalid JSON: {e}"))?;
    let mut upload = parsed.client_version_upload.trim().to_string();
    if upload.is_empty() {
        upload = parsed.version.trim().to_string();
    }
    if upload.is_empty() {
        bail!("{endpoint}: response did not contain a version");
    }
    // Some deployments answer with a bare version such as "0.746.0..."
    // and no upload id. The CDN accepts the version string in the
    // archive name too.
    Ok(Version {
        upload,
        version: parsed.version.trim().to_string(),
    })
}

/// Return a copy of `cfg` that resolves the live production client for
/// the vanilla prefix. Executors keep the pinned build their payload
/// supports; an explicitly requested version still wins for both.
pub fn vanilla_config(cfg: &crate::config::Config) -> crate::config::Config {
    let mut vanilla = cfg.clone();
    if !vanilla.roblox_version_explicit {
        vanilla.set_roblox_version("latest");
    }
    vanilla
}

/// Honour an explicit version but use the live deployment API when none
/// was requested. A custom archive URL skips the API entirely so local
/// `file://` installs work offline.
pub fn resolve_version(cfg: &mut crate::config::Config, u: &dyn crate::ui::Ui) -> Result<Version> {
    if !cfg.roblox_url.is_empty() {
        if !cfg.roblox_sha_explicit {
            cfg.roblox_sha = String::new();
        }
        return Ok(Version {
            upload: "custom".to_string(),
            version: "custom".to_string(),
        });
    }
    if !cfg.roblox_version.is_empty() && !cfg.roblox_version.eq_ignore_ascii_case("latest") {
        return Ok(Version {
            upload: cfg.roblox_version.clone(),
            version: cfg.roblox_version.clone(),
        });
    }
    if !cfg.roblox_sha_explicit {
        cfg.roblox_sha = String::new();
    }
    u.info("Resolving the latest macOS Roblox client...");
    latest()
}

/// Write the pristine RobloxVanilla.app bundle into one prefix. A
/// downloaded client is cached by upload under the config cache dir and
/// hard-linked into each prefix, so installing an executor does not
/// download or store Roblox twice. An executor
/// then clones the pristine bundle to Roblox.app with a real copy
/// before patching, so the cache and the base bundles stay clean.
pub fn install(
    cfg: &crate::config::Config,
    temp: &str,
    version: &Version,
    apps_dir: &str,
) -> Result<()> {
    let src: PathBuf = if !cfg.roblox_url.is_empty() {
        extract(cfg, temp, version, "roblox-custom")?
    } else {
        let cached = cache_dir_for(cfg, &version.upload).join(PRISTINE_BUNDLE);
        if !valid_app(&cached) {
            build_cache(cfg, temp, version)?;
        }
        cached
    };

    fs::create_dir_all(apps_dir)?;
    // Remove old targets so an update cannot leave a patched bundle
    // behind.
    let _ = remove_all(&Path::new(apps_dir).join(PLAYER_BUNDLE));
    let _ = remove_all(&Path::new(apps_dir).join("RobloxOpiumware.app"));
    let base = Path::new(apps_dir).join(PRISTINE_BUNDLE);
    let _ = remove_all(&base);
    clone_tree(&src.to_string_lossy(), &base.to_string_lossy())
        .map_err(|e| anyhow!("install {PRISTINE_BUNDLE} into the prefix: {e}"))?;
    // Remember what was installed for the GUI's rollback list.
    // Best-effort: a failed record must not fail a good install.
    let _ = crate::versions::record_last_installed(cfg, version);
    Ok(())
}

/// Download and prepare one client upload for reuse by prefixes.
fn build_cache(cfg: &crate::config::Config, temp: &str, version: &Version) -> Result<()> {
    let src = extract(cfg, temp, version, "roblox-cache")?;
    let dest_dir = cache_dir_for(cfg, &version.upload);
    let _ = remove_all(&dest_dir);
    fs::create_dir_all(&dest_dir)?;
    let dest = dest_dir.join(PRISTINE_BUNDLE);
    if fs::rename(&src, &dest).is_err() {
        copy_dir(&src.to_string_lossy(), &dest.to_string_lossy())?;
        let _ = remove_all(&src);
    }
    Ok(())
}

/// Download and unpack RobloxPlayer.app under `temp/name`, returning the
/// prepared RobloxPlayer.app path.
fn extract(
    cfg: &crate::config::Config,
    temp: &str,
    version: &Version,
    name: &str,
) -> Result<PathBuf> {
    let url = if cfg.roblox_url.is_empty() {
        archive_url(&version.upload)
    } else {
        cfg.roblox_url.clone()
    };
    let archive =
        Path::new(temp).join(format!("RobloxPlayer-{}.zip", safe_upload(&version.upload)));
    crate::download::fetch(&url, &archive.to_string_lossy(), &cfg.roblox_sha, "Roblox")?;

    let root = Path::new(temp).join(name);
    let _ = remove_all(&root);
    crate::download::extract_zip(&archive.to_string_lossy(), &root.to_string_lossy())?;
    let app = find_app(&root.to_string_lossy())?;
    prepare_app(&app)?;
    Ok(PathBuf::from(app))
}

/// Remove the vendor's self-update helpers and make the files Roblox
/// needs executable. Runs once, before any prefix hard-links the app.
fn prepare_app(app: &str) -> Result<()> {
    let app_path = Path::new(app);
    // The macOS installer removes these so Roblox cannot reinstall or
    // update itself. Executor copies inherit the clean layout.
    let _ = remove_all(&app_path.join("Contents/MacOS/RobloxPlayerInstaller.app"));
    let _ = remove_all(&app_path.join("Contents/MacOS/RobloxMenuBar.app"));
    for rel in [
        "Contents/MacOS/RobloxPlayer",
        "Contents/MacOS/RobloxCrashHandler",
        "Contents/MacOS/libmimalloc.3.dylib",
    ] {
        #[cfg(unix)]
        let _ = fs::set_permissions(app_path.join(rel), fs::Permissions::from_mode(0o755));
    }
    if !valid_app(app_path) {
        bail!("libmimalloc.3.dylib not found; this Roblox build is not supported");
    }
    Ok(())
}

/// Reset the client's stored update channel in a prefix, restoring the
/// first-launch state. During a session the client persists an assigned
/// channel in `Library/Preferences/com.roblox.RobloxPlayerChannel.plist`
/// and the `UpdateControllerCache*` keys of
/// `Library/Roblox/LocalStorage/appStorage.json`; on the next launch the
/// update check then queries that channel's (newer) build and, the
/// self-updater having been removed by [`prepare_app`], shuts the client
/// down demanding an update instead of playing. Clearing both makes the
/// check take the no-channel path again.
///
/// Missing files or keys are fine. A malformed `appStorage.json` is an
/// error; callers warn and continue, mirroring the FastFlags apply.
pub fn reset_update_channel(prefix_dir: &str) -> Result<()> {
    let home_dir = crate::config::guest_home_for(prefix_dir);
    let home = Path::new(&home_dir);
    let plist = home.join("Library/Preferences/com.roblox.RobloxPlayerChannel.plist");
    match fs::remove_file(&plist) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(e).with_context(|| format!("remove {}", plist.display()));
        }
    }

    let storage = home.join("Library/Roblox/LocalStorage/appStorage.json");
    let body = match fs::read(&storage) {
        Ok(body) => body,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e).with_context(|| format!("read {}", storage.display())),
    };
    let mut value: serde_json::Value =
        serde_json::from_slice(&body).with_context(|| format!("parse {}", storage.display()))?;
    let Some(object) = value.as_object_mut() else {
        return Ok(());
    };
    let mut removed = false;
    for key in [
        "UpdateControllerCacheChannel",
        "UpdateControllerCacheJsonPayload",
        "UpdateControllerCacheTimestamp",
    ] {
        removed |= object.remove(key).is_some();
    }
    if removed {
        let body =
            serde_json::to_string(&value).with_context(|| "serialize appStorage".to_string())?;
        fs::write(&storage, body).with_context(|| format!("write {}", storage.display()))?;
    }
    Ok(())
}

fn safe_upload(upload: &str) -> String {
    let base = go_path_base(upload.trim());
    match base {
        "" | "." | ".." | "/" => "roblox".to_string(),
        other => other.to_string(),
    }
}

/// Go `filepath.Base` on Unix: the last path element, "." for an empty
/// path and "/" for a root path.
fn go_path_base(path: &str) -> &str {
    if path.is_empty() {
        return ".";
    }
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/";
    }
    match trimmed.rfind('/') {
        Some(i) => &trimmed[i + 1..],
        None => trimmed,
    }
}

fn cache_dir_for(cfg: &crate::config::Config, upload: &str) -> PathBuf {
    Path::new(&cfg.cache_dir)
        .join("roblox")
        .join(safe_upload(upload))
}

fn valid_app(app: &Path) -> bool {
    for rel in [
        "Contents/MacOS/RobloxPlayer",
        "Contents/MacOS/libmimalloc.3.dylib",
    ] {
        match fs::metadata(app.join(rel)) {
            Ok(info) if !info.is_dir() => {}
            _ => return false,
        }
    }
    true
}

fn remove_all(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(anyhow!("{e}")),
        Ok(info) => {
            if info.file_type().is_dir() {
                fs::remove_dir_all(path)?;
            } else {
                fs::remove_file(path)?;
            }
            Ok(())
        }
    }
}

fn remove_path_ignore(path: &Path) {
    // Go's os.Remove: a file, an (empty) directory or a symlink.
    if fs::symlink_metadata(path)
        .map(|m| m.file_type().is_dir())
        .unwrap_or(false)
    {
        let _ = fs::remove_dir(path);
    } else {
        let _ = fs::remove_file(path);
    }
}

fn mkdir_all_mode(path: &Path, mode: u32) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    builder.mode(mode);
    builder.recursive(true).create(path)
}

#[derive(Clone, Copy)]
enum TreeMode {
    /// Hard-link regular files, falling back to a byte copy.
    Hardlink,
    /// Always copy bytes (executor clones must never share inodes with
    /// the pristine bundle they are about to be patched through).
    Copy,
}

/// Copy `src` to `dst` in `mode`, preserving modes and symlinks. The
/// source files are never modified.
fn copy_tree(src: &str, dst: &str, mode: TreeMode) -> Result<()> {
    let src_path = Path::new(src);
    walk_tree(src_path, src_path, Path::new(dst), mode)
}

fn walk_tree(root: &Path, path: &Path, dst_root: &Path, mode: TreeMode) -> Result<()> {
    let rel = path.strip_prefix(root).unwrap_or(path);
    let target = dst_root.join(rel);
    let info = fs::symlink_metadata(path)?;
    let file_type = info.file_type();

    if file_type.is_dir() {
        #[cfg(unix)]
        let perm = (info.mode() & 0o777) | 0o755;
        #[cfg(not(unix))]
        let perm = 0o755;
        mkdir_all_mode(&target, perm)?;
        let mut entries: Vec<PathBuf> = fs::read_dir(path)?
            .collect::<std::result::Result<Vec<_>, _>>()?
            .into_iter()
            .map(|entry| entry.path())
            .collect();
        entries.sort();
        for entry in entries {
            walk_tree(root, &entry, dst_root, mode)?;
        }
        return Ok(());
    }

    if file_type.is_symlink() {
        let link = fs::read_link(path)?;
        remove_path_ignore(&target);
        #[cfg(unix)]
        std::os::unix::fs::symlink(&link, &target)?;
        #[cfg(not(unix))]
        bail!("symlinks are not supported on this platform");
        return Ok(());
    }

    #[cfg(unix)]
    let perm = info.mode() & 0o777;
    #[cfg(not(unix))]
    let perm = 0o644;

    if matches!(mode, TreeMode::Hardlink) && fs::hard_link(path, &target).is_ok() {
        return Ok(());
    }
    copy_file(path, &target, perm)
}

fn copy_file(src: &Path, dest: &Path, mode: u32) -> Result<()> {
    let mut input = fs::File::open(src)?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    options.mode(mode);
    let mut out = options.open(dest)?;
    io::copy(&mut input, &mut out)?;
    out.flush()?;
    Ok(())
}

/// Clone the pristine RobloxVanilla.app to `name` inside `apps_dir`.
/// An executor patches the returned copy and never the base.
pub fn executor_copy(apps_dir: &str, name: &str) -> Result<String> {
    if name.is_empty()
        || name == PRISTINE_BUNDLE
        || go_path_base(name) != name
        || !name.ends_with(".app")
    {
        bail!("invalid executor bundle name {name:?}");
    }
    let src = Path::new(apps_dir).join(PRISTINE_BUNDLE);
    if let Err(e) = fs::metadata(&src) {
        return Err(anyhow!(
            "pristine {PRISTINE_BUNDLE} is missing; install Roblox first: {e}"
        ));
    }
    let dst = Path::new(apps_dir).join(name);
    remove_all(&dst)?;
    copy_dir(&src.to_string_lossy(), &dst.to_string_lossy())
        .map_err(|e| anyhow!("copy Roblox.app to {name}: {e}"))?;
    Ok(dst.to_string_lossy().into_owned())
}

/// Locate the RobloxPlayer.app directory inside an extracted archive.
pub fn find_app(root: &str) -> Result<String> {
    match find_app_inner(Path::new(root))? {
        Some(found) => Ok(found.to_string_lossy().into_owned()),
        None => Err(anyhow!(
            "RobloxPlayer.app is missing from the downloaded archive"
        )),
    }
}

fn find_app_inner(path: &Path) -> Result<Option<PathBuf>> {
    let info = fs::symlink_metadata(path)?;
    if !info.file_type().is_dir() {
        return Ok(None);
    }
    if path
        .file_name()
        .map(|n| n == "RobloxPlayer.app")
        .unwrap_or(false)
    {
        return Ok(Some(path.to_path_buf()));
    }
    let mut entries: Vec<PathBuf> = fs::read_dir(path)?
        .collect::<std::result::Result<Vec<_>, _>>()?
        .into_iter()
        .map(|entry| entry.path())
        .collect();
    entries.sort();
    for entry in entries {
        if let Some(found) = find_app_inner(&entry)? {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

/// Recursively copy `src` to `dst`, preserving modes and symlinks.
pub fn copy_dir(src: &str, dst: &str) -> Result<()> {
    copy_tree(src, dst, TreeMode::Copy)
}

/// Copy `src` to `dst`, hard-linking regular files when the filesystem
/// allows it and falling back to a byte copy.
fn clone_tree(src: &str, dst: &str) -> Result<()> {
    copy_tree(src, dst, TreeMode::Hardlink)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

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

    const DEFAULT_VERSION: &str = "version-445548190fe44ee2";
    const DEFAULT_SHA: &str = "0d6be366b26c29412e705b031a42b91fe7dc21a7a4cf620f33e11a552d9d1268";

    #[test]
    fn vanilla_config_uses_latest_without_explicit_version() {
        let mut cfg = crate::config::Config::default();
        cfg.roblox_version = DEFAULT_VERSION.to_string();
        cfg.roblox_sha = DEFAULT_SHA.to_string();

        let vanilla = vanilla_config(&cfg);
        assert_eq!(vanilla.roblox_version, "latest");
        assert_eq!(vanilla.roblox_sha, "");
        assert_eq!(cfg.roblox_version, DEFAULT_VERSION);
        assert_eq!(cfg.roblox_sha, DEFAULT_SHA);
    }

    #[test]
    fn vanilla_config_keeps_explicit_version() {
        let mut cfg = crate::config::Config::default();
        cfg.roblox_version = "version-custom".to_string();
        cfg.roblox_version_explicit = true;

        let vanilla = vanilla_config(&cfg);
        assert_eq!(vanilla.roblox_version, "version-custom");
    }

    #[test]
    fn clone_tree_hardlinks_regular_files() {
        let dir = TestDir::new("clone");
        let src = dir.0.join("src");
        let dst = dir.0.join("dst");
        fs::create_dir_all(src.join("Contents/MacOS")).unwrap();
        let file = src.join("Contents/MacOS/RobloxPlayer");
        fs::write(&file, "binary").unwrap();
        #[cfg(unix)]
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();

        clone_tree(&src.to_string_lossy(), &dst.to_string_lossy()).unwrap();

        let src_meta = fs::metadata(&file).unwrap();
        let dst_meta = fs::metadata(dst.join("Contents/MacOS/RobloxPlayer")).unwrap();
        #[cfg(unix)]
        assert_eq!(
            (src_meta.dev(), src_meta.ino()),
            (dst_meta.dev(), dst_meta.ino()),
            "clone_tree copied the file instead of hard-linking it"
        );
    }

    #[test]
    fn safe_upload_cases() {
        for (input, want) in [
            ("version-abc", "version-abc"),
            ("../escape", "escape"),
            ("..", "roblox"),
            ("/", "roblox"),
            ("", "roblox"),
        ] {
            assert_eq!(safe_upload(input), want, "safe_upload({input:?})");
        }
    }

    #[test]
    fn valid_app_needs_executable_and_mimalloc() {
        let dir = TestDir::new("valid-app");
        let app = dir.0.clone();
        assert!(!valid_app(&app), "empty app was accepted");
        fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        for name in ["RobloxPlayer", "libmimalloc.3.dylib"] {
            fs::write(app.join("Contents/MacOS").join(name), "x").unwrap();
        }
        assert!(valid_app(&app), "complete app was rejected");
    }

    #[test]
    fn archive_url_builds_cdn_url() {
        assert_eq!(
            archive_url("version-abc"),
            "https://setup.rbxcdn.com/mac/version-abc-RobloxPlayer.zip"
        );
        assert_eq!(
            archive_url(DEFAULT_VERSION),
            "https://setup.rbxcdn.com/mac/version-445548190fe44ee2-RobloxPlayer.zip"
        );
    }

    #[test]
    fn executor_copy_rejects_bad_names_and_missing_pristine() {
        let dir = TestDir::new("executor-copy");
        let apps = dir.0.to_string_lossy().into_owned();
        for bad in ["", PRISTINE_BUNDLE, "nested/Roblox.app", "Roblox"] {
            assert!(
                executor_copy(&apps, bad).is_err(),
                "name {bad:?} was accepted"
            );
        }
        let err = executor_copy(&apps, PLAYER_BUNDLE).unwrap_err();
        assert!(
            err.to_string()
                .contains("pristine RobloxVanilla.app is missing"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn executor_copy_makes_real_copy() {
        let dir = TestDir::new("executor-copy-real");
        let apps = dir.0.join("apps");
        let pristine = apps.join(PRISTINE_BUNDLE);
        fs::create_dir_all(pristine.join("Contents/MacOS")).unwrap();
        let file = pristine.join("Contents/MacOS/libmimalloc.3.dylib");
        fs::write(&file, "original").unwrap();

        let apps_str = apps.to_string_lossy().into_owned();
        let dst = executor_copy(&apps_str, PLAYER_BUNDLE).unwrap();
        let copied = Path::new(&dst).join("Contents/MacOS/libmimalloc.3.dylib");
        assert_eq!(fs::read_to_string(&copied).unwrap(), "original");

        #[cfg(unix)]
        {
            // A real copy: patching the clone must not touch the pristine file.
            let src_meta = fs::metadata(&file).unwrap();
            let dst_meta = fs::metadata(&copied).unwrap();
            assert_ne!(
                (src_meta.dev(), src_meta.ino()),
                (dst_meta.dev(), dst_meta.ino())
            );
        }
        // Existing destination is replaced, not an error (Go semantics).
        let dst2 = executor_copy(&apps_str, PLAYER_BUNDLE).unwrap();
        assert_eq!(dst, dst2);
    }

    #[test]
    fn reset_update_channel_clears_plist_and_cache_keys() {
        let dir = TestDir::new("reset-channel");
        let prefix = dir.0.join("prefix");
        let prefix_str = prefix.to_string_lossy().into_owned();
        let home_dir = crate::config::guest_home_for(&prefix_str);
        let home = Path::new(&home_dir);
        let plist = home.join("Library/Preferences/com.roblox.RobloxPlayerChannel.plist");
        let storage = home.join("Library/Roblox/LocalStorage/appStorage.json");
        fs::create_dir_all(plist.parent().unwrap()).unwrap();
        fs::create_dir_all(storage.parent().unwrap()).unwrap();
        fs::write(&plist, "channel").unwrap();
        fs::write(
            &storage,
            r#"{"KeepMe":"yes","UpdateControllerCacheChannel":"zmems-ctrl","UpdateControllerCacheJsonPayload":"","UpdateControllerCacheTimestamp":"1797001432","AlsoKeep":42}"#,
        )
        .unwrap();

        reset_update_channel(prefix.to_string_lossy().as_ref()).unwrap();

        assert!(fs::metadata(&plist).is_err_and(|e| e.kind() == io::ErrorKind::NotFound));
        let value: serde_json::Value =
            serde_json::from_slice(&fs::read(&storage).unwrap()).unwrap();
        let object = value.as_object().unwrap();
        assert!(!object.contains_key("UpdateControllerCacheChannel"));
        assert!(!object.contains_key("UpdateControllerCacheJsonPayload"));
        assert!(!object.contains_key("UpdateControllerCacheTimestamp"));
        assert_eq!(object["KeepMe"], serde_json::json!("yes"));
        assert_eq!(object["AlsoKeep"], serde_json::json!(42));

        // Idempotent: a second reset (and a reset of a prefix that was
        // never launched) is fine.
        reset_update_channel(prefix.to_string_lossy().as_ref()).unwrap();
        let fresh = dir.0.join("fresh-prefix");
        reset_update_channel(fresh.to_string_lossy().as_ref()).unwrap();
    }

    #[test]
    fn reset_update_channel_rejects_malformed_app_storage() {
        let dir = TestDir::new("reset-channel-malformed");
        let prefix = dir.0.join("prefix");
        let prefix_str = prefix.to_string_lossy().into_owned();
        let home_dir = crate::config::guest_home_for(&prefix_str);
        let home = Path::new(&home_dir);
        let storage = home.join("Library/Roblox/LocalStorage/appStorage.json");
        fs::create_dir_all(storage.parent().unwrap()).unwrap();
        fs::write(&storage, "not json").unwrap();
        assert!(reset_update_channel(prefix.to_string_lossy().as_ref()).is_err());
    }
}
