// SPDX-License-Identifier: GPL-3.0-or-later
//! Opiumware executor (Rust port of `internal/executor/opiumware`): the
//! injected libOpiumware.dylib, the Opiumware UI and its decompiler modules.

use anyhow::{bail, Context as _, Result};
use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Standard guest application path that Opiumware's UI copies for
/// multi-instance launches. Must be the patched bundle: the UI hard-codes
/// /Applications/Roblox.app when it looks for a running instance.
pub const APP_BUNDLE: &str = crate::roblox::PLAYER_BUNDLE;

/// Baked into the Mach-O load command; matches the guest spelling of
/// [`APP_BUNDLE`].
pub const GUEST_LIBRARY_PATH: &str =
    "/Applications/Roblox.app/Contents/Resources/libOpiumware.dylib";

/// Opiumware executor.
pub struct Opiumware;

pub static OPIUMWARE: Opiumware = Opiumware;

/// Effective download locations and checksums for one install. A checksum
/// applies only when the URL it belongs to is the pinned one; the vendor
/// script publishes no checksums of its own.
#[derive(Clone, Debug, Default)]
struct PayloadUrls {
    dylib_url: String,
    dylib_sha: String,
    resources_url: String,
    resources_sha: String,
    ui_url: String,
    ui_sha: String,
}

fn pinned_urls(cfg: &crate::config::Config) -> PayloadUrls {
    PayloadUrls {
        dylib_url: cfg.dylib_url.clone(),
        dylib_sha: cfg.dylib_sha.clone(),
        resources_url: cfg.resources_url.clone(),
        resources_sha: cfg.resources_sha.clone(),
        ui_url: cfg.ui_url.clone(),
        ui_sha: cfg.ui_sha.clone(),
    }
}

impl crate::executor::Executor for Opiumware {
    fn id(&self) -> &'static str {
        "opiumware"
    }
    fn name(&self) -> &'static str {
        "Opiumware"
    }
    fn description(&self) -> &'static str {
        "Roblox with libOpiumware.dylib, the Opiumware UI and LuauLSP."
    }
    fn needs_patched_rosemary(&self) -> bool {
        true
    }

    fn install(&self, ec: &mut crate::executor::Context) -> Result<()> {
        let (urls, resolved) = resolve_payloads(ec);
        if !ec.roblox_version.is_empty()
            && ec.roblox_version != crate::config::DEFAULT_ROBLOX_VERSION
            && ec.cfg.roblox_url.is_empty()
        {
            ec.ui.warn(&format!(
                "Roblox {} is not the build this Opiumware payload supports.",
                ec.roblox_version
            ));
            ec.ui.warn(
                "Its UI may not find instances. Reinstall without --roblox-version to use the pinned build.",
            );
        }
        let apps = ec.apps();
        let base = Path::new(&apps).join(crate::roblox::PRISTINE_BUNDLE);
        if let Err(e) = fs::metadata(&base) {
            bail!(
                "pristine {} is missing; install Roblox first: {}",
                crate::roblox::PRISTINE_BUNDLE,
                e
            );
        }
        let home = Path::new(&ec.home()).join("Opiumware");

        // Clear an older payload and create a fresh patched copy at the
        // standard guest path. The pristine RobloxVanilla.app is never
        // modified, so vanilla play stays available.
        let _ = fs::remove_dir_all(Path::new(&apps).join("Opiumware.app"));
        let _ = fs::remove_dir_all(Path::new(&apps).join("RobloxOpiumware.app"));
        let _ = fs::remove_dir_all(home.join("modules").join("decompiler"));
        let _ = fs::remove_dir_all(home.join("modules").join("LuauLSP"));
        let _ = fs::remove_file(home.join("modules").join("update.json"));

        let bundle = crate::roblox::executor_copy(&apps, APP_BUNDLE)?;

        ec.ui.step("Installing libOpiumware.dylib", &mut || {
            install_dylib(ec, &bundle, &urls)
        })?;
        let mut injected = false;
        let patch_target = Path::new(&bundle)
            .join("Contents")
            .join("MacOS")
            .join("libmimalloc.3.dylib");
        let patch_target_s = patch_target.to_string_lossy().into_owned();
        ec.ui.step("Patching Roblox to load the library", &mut || {
            let changed = crate::macho::patch(&patch_target_s, GUEST_LIBRARY_PATH)?;
            injected = changed;
            Ok(())
        })?;
        if injected {
            ec.ui
                .info(&format!("Injected LC_LOAD_DYLIB for {GUEST_LIBRARY_PATH}"));
        }
        ec.ui
            .step("Installing the Opiumware UI", &mut || install_ui(ec, &urls))?;
        ec.ui
            .step("Installing LuauLSP", &mut || install_modules(ec, &urls))?;
        // Remember the URLs this install used, so a later run can tell when
        // upstream changed a payload.
        if let Some(resolved) = &resolved {
            if !ec.cfg.opiumware_script_url.is_empty() {
                if let Err(e) = crate::upstream::save_record(&ec.cfg.install_dir, resolved) {
                    ec.ui
                        .warn(&format!("Could not record the payload URLs: {e}"));
                }
            }
        }
        Ok(())
    }

    fn launchers(&self, ec: &crate::executor::Context) -> Vec<crate::launcher::Spec> {
        let prefix = ec.executor_prefix(self.id());
        vec![
            crate::launcher::Spec {
                name: "runt-ui".to_string(),
                bundle: "Opiumware.app".to_string(),
                prefix: prefix.clone(),
                mode: crate::launcher::Mode::Ui,
                desktop_name: "Opiumware".to_string(),
                comment: "Opiumware executor UI on Rosemary".to_string(),
                startup_wm_class: "Opiumware".to_string(),
                data_link: Path::new(&crate::config::guest_home_for(&prefix))
                    .join("Opiumware")
                    .to_string_lossy()
                    .into_owned(),
            },
            crate::launcher::Spec {
                name: "runt-roblox".to_string(),
                bundle: APP_BUNDLE.to_string(),
                prefix,
                mode: crate::launcher::Mode::Roblox,
                desktop_name: "Roblox (Opiumware)".to_string(),
                comment: "Roblox through Rosemary with the Opiumware library loaded".to_string(),
                startup_wm_class: "RobloxPlayer".to_string(),
                data_link: String::new(),
            },
        ]
    }
}

/// Decides where the three payloads come from. Explicit environment URLs
/// win. Otherwise the vendor installer script is fetched and parsed; when
/// that fails the pinned URLs are the fallback. Checksums only apply to
/// pinned URLs because the script carries none. Returns the URLs and, when
/// they were resolved from the script, the resolved payloads.
fn resolve_payloads(
    ec: &crate::executor::Context,
) -> (PayloadUrls, Option<crate::upstream::Payloads>) {
    let cfg = ec.cfg;
    let pinned = pinned_urls(cfg);
    if cfg.dylib_url_explicit || cfg.resources_url_explicit || cfg.ui_url_explicit {
        return (pinned, None);
    }
    if cfg.opiumware_script_url.is_empty() {
        return (pinned, None);
    }
    ec.ui.info(&format!(
        "Resolving Opiumware payloads from {}",
        cfg.opiumware_script_url
    ));
    let resolved = match crate::upstream::resolve_opiumware(&cfg.opiumware_script_url, &ec.temp) {
        Ok(r) => r,
        Err(e) => {
            ec.ui.warn(&format!(
                "Could not resolve the Opiumware installer script ({e})."
            ));
            ec.ui
                .warn("Falling back to the pinned payload URLs and checksums.");
            return (pinned, None);
        }
    };
    // Tell the user when upstream moved a payload since the last install;
    // the fresh URLs below pick the change up.
    if let Ok((prev, true)) = crate::upstream::load_record(&cfg.install_dir) {
        let changed = crate::upstream::changed_payloads(&prev, &resolved);
        if !changed.is_empty() {
            ec.ui.warn(&format!(
                "The Opiumware payloads changed upstream: {}.",
                changed.join(", ")
            ));
            ec.ui
                .warn("This install fetches the new payloads from the updated URLs.");
        }
    }
    let mut p = PayloadUrls {
        dylib_url: resolved.dylib.clone(),
        resources_url: resolved.resources.clone(),
        ui_url: resolved.ui.clone(),
        ..Default::default()
    };
    if resolved.dylib == crate::config::DEFAULT_DYLIB_URL {
        p.dylib_sha = cfg.dylib_sha.clone();
    }
    if resolved.resources == crate::config::DEFAULT_RESOURCES_URL {
        p.resources_sha = cfg.resources_sha.clone();
    }
    if resolved.ui == crate::config::DEFAULT_UI_URL {
        p.ui_sha = cfg.ui_sha.clone();
    }
    (p, Some(resolved))
}

fn install_dylib(ec: &crate::executor::Context, bundle: &str, urls: &PayloadUrls) -> Result<()> {
    // A local library chosen for this instance replaces the download;
    // the destination is exactly the one the download path uses.
    if let Some(override_path) = &ec.opiumware_lib_override {
        let src = Path::new(override_path);
        if !src.exists() {
            bail!("opiumware library {override_path} does not exist");
        }
        let dest_dir = Path::new(bundle).join("Contents").join("Resources");
        mkdir_all_0755(&dest_dir)?;
        let dest = dest_dir.join("libOpiumware.dylib");
        copy_file(src, &dest)?;
        let _ = fs::set_permissions(&dest, fs::Permissions::from_mode(0o755));
        return Ok(());
    }
    let archive = Path::new(&ec.temp).join("opiumware-lib.zip");
    crate::download::fetch(
        &urls.dylib_url,
        &archive.to_string_lossy(),
        &urls.dylib_sha,
        "libOpiumware",
    )?;
    let root = Path::new(&ec.temp).join("opiumware-lib");
    let _ = fs::remove_dir_all(&root);
    crate::download::extract_zip(&archive.to_string_lossy(), &root.to_string_lossy())?;
    let src = find_file(&root, "libOpiumware.dylib")?;
    let dest_dir = Path::new(bundle).join("Contents").join("Resources");
    mkdir_all_0755(&dest_dir)?;
    let dest = dest_dir.join("libOpiumware.dylib");
    copy_file(&src, &dest)
}

fn install_ui(ec: &crate::executor::Context, urls: &PayloadUrls) -> Result<()> {
    let archive = Path::new(&ec.temp).join("opiumware-ui.zip");
    crate::download::fetch(
        &urls.ui_url,
        &archive.to_string_lossy(),
        &urls.ui_sha,
        "Opiumware UI",
    )?;
    let root = Path::new(&ec.temp).join("opiumware-ui");
    let _ = fs::remove_dir_all(&root);
    crate::download::extract_zip(&archive.to_string_lossy(), &root.to_string_lossy())?;
    let src = find_dir(&root, "Opiumware.app")?;
    let dest = Path::new(&ec.apps()).join("Opiumware.app");
    let _ = fs::remove_dir_all(&dest);
    fs::rename(&src, &dest)
        .with_context(|| format!("install {} to {}", src.display(), dest.display()))?;
    let _ = fs::set_permissions(
        dest.join("Contents").join("MacOS").join("Opiumware"),
        fs::Permissions::from_mode(0o755),
    );
    Ok(())
}

fn install_modules(ec: &crate::executor::Context, urls: &PayloadUrls) -> Result<()> {
    let archive = Path::new(&ec.temp).join("opiumware-resources.zip");
    crate::download::fetch(
        &urls.resources_url,
        &archive.to_string_lossy(),
        &urls.resources_sha,
        "Opiumware resources",
    )?;
    let root = Path::new(&ec.temp).join("opiumware-resources");
    let _ = fs::remove_dir_all(&root);
    crate::download::extract_zip(&archive.to_string_lossy(), &root.to_string_lossy())?;

    let luau_lsp = find_file(&root, "LuauLSP")?;
    // Current vendor resources ship only LuauLSP; older payloads also
    // carried a decompiler. Install it when present instead of failing the
    // whole executor on a payload that no longer includes it.
    let decompiler = find_file(&root, "Decompiler").ok();

    let home = Path::new(&ec.home()).join("Opiumware");
    for dir in [
        home.join("workspace"),
        home.join("autoexec"),
        home.join("themes"),
        home.join("modules").join("LuauLSP"),
    ] {
        mkdir_all_0755(&dir)?;
    }
    if let Some(decompiler) = decompiler {
        let dest_dir = home.join("modules").join("decompiler");
        mkdir_all_0755(&dest_dir)?;
        copy_file(&decompiler, &dest_dir.join("Decompiler"))?;
        let _ = fs::set_permissions(
            dest_dir.join("Decompiler"),
            fs::Permissions::from_mode(0o755),
        );
    }
    copy_file(
        &luau_lsp,
        &home.join("modules").join("LuauLSP").join("LuauLSP"),
    )?;
    let _ = fs::set_permissions(
        home.join("modules").join("LuauLSP").join("LuauLSP"),
        fs::Permissions::from_mode(0o755),
    );
    Ok(())
}

fn find_file(root: &Path, name: &str) -> Result<PathBuf> {
    match walk_find(root, name, false) {
        Some(p) => Ok(p),
        None => bail!("{name} is missing from the downloaded archive"),
    }
}

fn find_dir(root: &Path, name: &str) -> Result<PathBuf> {
    match walk_find(root, name, true) {
        Some(p) => Ok(p),
        None => bail!("{name} is missing from the downloaded archive"),
    }
}

/// Depth-first walk in name-sorted order (matching filepath.WalkDir's
/// lexical order), returning the first entry with the wanted file name.
/// Symlinked directories are not descended into, as with WalkDir.
fn walk_find(root: &Path, name: &str, want_dir: bool) -> Option<PathBuf> {
    let mut entries: Vec<_> = fs::read_dir(root).ok()?.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        let matches = entry.file_name().to_string_lossy() == name;
        if matches && (if want_dir { is_dir } else { !is_dir }) {
            return Some(path);
        }
        if is_dir {
            if let Some(found) = walk_find(&path, name, want_dir) {
                return Some(found);
            }
        }
    }
    None
}

fn copy_file(src: &Path, dest: &Path) -> Result<()> {
    let data = fs::read(src)?;
    let mode = fs::metadata(src)
        .map(|m| m.permissions().mode() & 0o7777)
        .unwrap_or(0o644);
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut out = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(mode)
            .open(dest)?;
        use std::io::Write as _;
        out.write_all(&data)?;
    }
    let _ = fs::set_permissions(dest, fs::Permissions::from_mode(mode));
    Ok(())
}

fn mkdir_all_0755(path: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(path)
        .with_context(|| format!("create {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::Executor as _;
    use std::io::Write as _;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::SeqCst);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "runt-opiumware-test-{}-{}-{}-{}",
                label,
                std::process::id(),
                nanos,
                n
            ));
            fs::create_dir_all(&path).unwrap();
            TempDir(path)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct DiscardUi;
    impl crate::ui::Ui for DiscardUi {
        fn banner(&self) {}
        fn section(&self, _title: &str) {}
        fn info(&self, _msg: &str) {}
        fn warn(&self, _msg: &str) {}
        fn error(&self, _msg: &str) {}
        fn success(&self, _msg: &str) {}
        fn step(
            &self,
            _message: &str,
            f: &mut dyn FnMut() -> anyhow::Result<()>,
        ) -> anyhow::Result<()> {
            f()
        }
        fn confirm(&self, _prompt: &str) -> bool {
            false
        }
        fn prompt(&self, _prompt: &str, fallback: &str) -> String {
            fallback.to_string()
        }
        fn select(&self, _title: &str, _options: &[&str]) -> anyhow::Result<usize> {
            anyhow::bail!("no options in test UI")
        }
        fn is_interactive(&self) -> bool {
            false
        }
    }

    fn write_test_zip(path: &Path, files: &[(&str, &str)]) {
        let f = fs::File::create(path).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let options = zip::write::SimpleFileOptions::default();
        for (name, body) in files {
            zw.start_file(*name, options).unwrap();
            zw.write_all(body.as_bytes()).unwrap();
        }
        zw.finish().unwrap();
    }

    #[test]
    fn install_modules_accepts_payload_without_decompiler() {
        let dir = TempDir::new("modules");
        let archive = dir.path().join("resources.zip");
        write_test_zip(
            &archive,
            &[
                ("Resource/LuauLSP", "lsp"),
                ("Resource/Injector", "injector"),
            ],
        );
        let urls = PayloadUrls {
            resources_url: format!("file://{}", archive.display()),
            ..Default::default()
        };
        let home = dir.path().join("home");
        let cfg = crate::config::Config::default();
        let ui = DiscardUi;
        let ec = crate::executor::Context {
            cfg: &cfg,
            ui: &ui,
            temp: dir.path().to_string_lossy().into_owned(),
            rosemary: String::new(),
            rosemary_patched: false,
            roblox_version: String::new(),
            prefix_dir: String::new(),
            apps_dir: String::new(),
            guest_home: home.to_string_lossy().into_owned(),
            opiumware_lib_override: None,
        };
        install_modules(&ec, &urls).unwrap();

        let luau = home
            .join("Opiumware")
            .join("modules")
            .join("LuauLSP")
            .join("LuauLSP");
        assert!(luau.exists(), "LuauLSP was not installed");
        assert!(
            !home
                .join("Opiumware")
                .join("modules")
                .join("decompiler")
                .exists(),
            "decompiler directory should not be created for a payload without it"
        );
    }

    #[test]
    fn install_dylib_uses_local_override() {
        let dir = TempDir::new("dylib-override");
        let src = dir.path().join("my-libOpiumware.dylib");
        fs::write(&src, "local dylib").unwrap();
        let bundle = dir.path().join("Roblox.app");
        fs::create_dir_all(&bundle).unwrap();
        let cfg = crate::config::Config::default();
        let ui = DiscardUi;
        let make_ec = |override_path: Option<String>| crate::executor::Context {
            cfg: &cfg,
            ui: &ui,
            temp: dir.path().to_string_lossy().into_owned(),
            rosemary: String::new(),
            rosemary_patched: false,
            roblox_version: String::new(),
            prefix_dir: String::new(),
            apps_dir: String::new(),
            guest_home: String::new(),
            opiumware_lib_override: override_path,
        };
        let urls = PayloadUrls::default();
        let ec = make_ec(Some(src.to_string_lossy().into_owned()));
        install_dylib(&ec, &bundle.to_string_lossy(), &urls).unwrap();
        let dest = bundle.join("Contents/Resources/libOpiumware.dylib");
        assert_eq!(fs::read_to_string(&dest).unwrap(), "local dylib");
        assert_eq!(
            fs::metadata(&dest).unwrap().permissions().mode() & 0o777,
            0o755
        );

        let missing = make_ec(Some(
            dir.path().join("nope.dylib").to_string_lossy().into_owned(),
        ));
        assert!(install_dylib(&missing, &bundle.to_string_lossy(), &urls).is_err());
    }

    #[test]
    fn launchers_use_opiumware_names() {
        let mut cfg = crate::config::Config::default();
        cfg.set_install_dir("/tmp/runt-prefix-test");
        let ui = DiscardUi;
        let ec = crate::executor::Context {
            cfg: &cfg,
            ui: &ui,
            temp: String::new(),
            rosemary: String::new(),
            rosemary_patched: false,
            roblox_version: String::new(),
            prefix_dir: String::new(),
            apps_dir: String::new(),
            guest_home: String::new(),
            opiumware_lib_override: None,
        };
        let specs = OPIUMWARE.launchers(&ec);
        assert_eq!(specs.len(), 2);
        for spec in &specs {
            if spec.name == "runt-roblox" {
                assert_eq!(spec.bundle, APP_BUNDLE);
            }
            assert_eq!(spec.prefix, cfg.prefix_for("opiumware"));
        }
        let by_name: std::collections::HashMap<&str, &str> = specs
            .iter()
            .map(|s| (s.name.as_str(), s.desktop_name.as_str()))
            .collect();
        assert_eq!(by_name["runt-roblox"], "Roblox (Opiumware)");
        assert_eq!(by_name["runt-ui"], "Opiumware");
        assert_eq!(APP_BUNDLE, "Roblox.app");
        assert_eq!(
            GUEST_LIBRARY_PATH,
            "/Applications/Roblox.app/Contents/Resources/libOpiumware.dylib"
        );
        // runt-ui carries the ~/Opiumware data link target.
        let ui_spec = specs.iter().find(|s| s.name == "runt-ui").unwrap();
        assert!(ui_spec.data_link.ends_with("Opiumware"));
        assert_eq!(ui_spec.mode, crate::launcher::Mode::Ui);
    }

    #[test]
    fn record_round_trip_and_changed() {
        let dir = TempDir::new("record");
        let install = dir.path().to_string_lossy().into_owned();
        let (_, ok) = crate::upstream::load_record(&install).unwrap();
        assert!(!ok);
        let payloads = crate::upstream::Payloads {
            dylib: "https://x/dylib".to_string(),
            resources: "https://x/res".to_string(),
            ui: "https://x/ui".to_string(),
        };
        crate::upstream::save_record(&install, &payloads).unwrap();
        let (prev, ok) = crate::upstream::load_record(&install).unwrap();
        assert!(ok);
        assert_eq!(prev.dylib, "https://x/dylib");
        assert!(crate::upstream::changed_payloads(&prev, &payloads).is_empty());

        let mut moved = payloads.clone();
        moved.ui = "https://x/ui2".to_string();
        assert_eq!(
            crate::upstream::changed_payloads(&prev, &moved),
            vec!["UI".to_string()]
        );
    }
}
