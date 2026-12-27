// SPDX-License-Identifier: GPL-3.0-or-later
//! Locate, download and build Rosemary, the macOS compatibility layer that
//! runs Roblox and the executor payloads.
//!
//! Rust port of `internal/rosemary/rosemary.go` + `resolve.go`.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{anyhow, bail};

use crate::rosemary_runtime::{
    go_arch, look_path, missing_build_dependencies, missing_build_dependencies_hint,
    missing_runtime_libraries, missing_runtime_libraries_hint, missing_runtime_libraries_inner,
};

/// A usable Rosemary executable.
#[derive(Clone, Debug, Default)]
pub struct Resolved {
    pub path: String,
    pub patched: bool,
}

/// Which branch of the resolution chain will run and why. `branch` is one of
/// "build", "explicit", "patched", "bundled", "system", "download".
#[derive(Clone, Debug, Default)]
pub struct Choice {
    pub branch: String,
    /// Executable (or AppRun) for branches using an existing build; empty for
    /// "build" and "download".
    pub path: String,
    /// True when the build carries the Runt patch series.
    pub patched: bool,
    /// Short human-readable explanation of the decision.
    pub reason: String,
    /// Warning the resolver should print, if any.
    pub note: String,
}

/// Picks the best available Rosemary build by executing the branch chosen by
/// [`plan`]: explicit path, remembered patched build, bundled AppImage,
/// system binary, then a fresh download.
pub fn resolve(
    cfg: &crate::config::Config,
    temp: &str,
    u: &dyn crate::ui::Ui,
) -> anyhow::Result<Resolved> {
    let choice = plan(cfg)?;
    if !choice.note.is_empty() {
        u.warn(&choice.note);
    }
    match choice.branch.as_str() {
        "explicit" => {
            remember(cfg, &choice.path)?;
            let stable = normalize(&cfg.patched_rosemary_path())?;
            warn_missing_libraries(u, &stable);
            u.info(&format!("Using patched Rosemary at {stable}"));
            Ok(Resolved {
                path: stable,
                patched: true,
            })
        }
        "build" => {
            let path = build(cfg, u)?;
            Ok(Resolved {
                path,
                patched: true,
            })
        }
        "patched" => {
            let path = normalize(&choice.path)?;
            warn_missing_libraries(u, &path);
            u.info("Using previously installed patched Rosemary");
            Ok(Resolved {
                path,
                patched: true,
            })
        }
        "bundled" => {
            let mut installed = String::new();
            u.step("Preparing bundled Rosemary", &mut || {
                installed = materialize_bundled(cfg, &choice.path)?;
                Ok(())
            })?;
            warn_missing_libraries(u, &installed);
            u.info(&format!("Using bundled Rosemary {}", cfg.rosemary_version));
            Ok(Resolved {
                path: installed,
                patched: false,
            })
        }
        "system" => {
            warn_missing_libraries(u, &choice.path);
            u.info(&format!("Using system Rosemary at {}", choice.path));
            Ok(Resolved {
                path: choice.path.clone(),
                patched: false,
            })
        }
        // "download"
        _ => {
            u.section("Installing Rosemary");
            u.info(&format!(
                "Rosemary {} (~127 MB, one time)",
                cfg.rosemary_version
            ));
            u.step(
                &format!("Downloading Rosemary {}", cfg.rosemary_version),
                &mut || download(cfg, temp),
            )?;
            Ok(Resolved {
                path: join_str(&cfg.bundled_rosemary_dir(), "AppRun"),
                patched: false,
            })
        }
    }
}

/// Inspects the configuration and filesystem and returns the branch the
/// resolver would take, without downloading or building anything. The
/// precedence matches the original installer: an explicit path wins, then a
/// remembered patched build, then the bundled AppImage, then a system
/// binary, then a fresh download.
pub fn plan(cfg: &crate::config::Config) -> anyhow::Result<Choice> {
    let installed = cfg.patched_rosemary_path();
    let mut c = Choice::default();

    // A stale rosemary-patched directory is a cosmetic warning; keep the
    // decision going.
    let patched_dir = join_str(&cfg.install_dir, "rosemary-patched");
    if metadata_is_dir(&patched_dir) && fs::metadata(&installed).is_err() {
        c.note = format!("Ignoring {installed}: the patched Rosemary it pointed at is gone.");
    }

    if cfg.build_rosemary {
        c.branch = "build".to_string();
        c.patched = true;
        c.reason = "--build-rosemary was given".to_string();
        return Ok(c);
    }

    if !cfg.custom_rosemary.is_empty() {
        let path = normalize(&cfg.custom_rosemary)?;
        c.branch = "explicit".to_string();
        c.patched = true;
        c.path = path;
        c.reason = "explicit path (--rosemary or RUNT_ROSEMARY)".to_string();
        return Ok(c);
    }

    if !cfg.update_rosemary && fs::metadata(&installed).is_ok() {
        c.branch = "patched".to_string();
        c.patched = true;
        c.path = installed;
        c.reason = "remembered patched build".to_string();
        return Ok(c);
    }

    if cfg.update_rosemary {
        c.reason = "--update-rosemary forces a fresh download".to_string();
    } else if is_amd64() {
        if installed_bundled_current(cfg) {
            c.branch = "bundled".to_string();
            c.path = join_str(&cfg.bundled_rosemary_dir(), "AppRun");
            c.reason = format!("bundled Rosemary {}", cfg.rosemary_version);
            return Ok(c);
        }
        if let Some(dir) = shipped_bundled_current(cfg) {
            c.branch = "bundled".to_string();
            c.path = join_str(&dir, "AppRun");
            c.reason = format!(
                "Rosemary {} bundled with this AppImage",
                cfg.rosemary_version
            );
            return Ok(c);
        }
    }

    if !cfg.update_rosemary {
        if let Some(path) = look_path("rosemary") {
            c.branch = "system".to_string();
            c.path = path;
            c.reason = "system rosemary on PATH".to_string();
            return Ok(c);
        }
    }

    if !is_amd64() {
        bail!(
            "no usable Rosemary for {}; run 'runt rosemary build' or pass --rosemary PATH",
            go_arch()
        );
    }
    c.branch = "download".to_string();
    c.reason = format!("stock Rosemary {} will be downloaded", cfg.rosemary_version);
    Ok(c)
}

/// Lists the dlopen'd libraries a Rosemary build cannot find, with the
/// package-manager command for this host.
fn warn_missing_libraries(u: &dyn crate::ui::Ui, exe: &str) {
    let missing = missing_runtime_libraries(exe);
    if missing.is_empty() {
        return;
    }
    u.warn(&format!(
        "Rosemary at {exe} cannot find: {}",
        library_names(&missing)
    ));
    for line in missing_runtime_libraries_hint(&missing) {
        u.warn(&line);
    }
}

fn library_names(missing: &[crate::rosemary_runtime::RuntimeLibrary]) -> String {
    missing
        .iter()
        .map(|lib| lib.name)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Accepts an executable or a build directory (Nix results and Cargo target
/// directories) and returns the absolute executable inside it.
pub fn normalize(path: &str) -> anyhow::Result<String> {
    let info = match fs::metadata(path) {
        Ok(m) => m,
        Err(_) => bail!("Rosemary not found: {path}"),
    };
    let mut effective = path.to_string();
    if info.is_dir() {
        effective = join_str(&join_str(path, "bin"), "rosemary");
    }
    let info = match fs::metadata(&effective) {
        Ok(m) if !m.is_dir() => m,
        _ => bail!("Rosemary executable not found: {effective}"),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if info.permissions().mode() & 0o111 == 0 {
            bail!("Rosemary is not executable: {effective}");
        }
    }
    Ok(crate::rosemary_runtime::abs_path(&effective))
}

/// Stores a custom build at the stable path so later runs pick it up.
fn remember(cfg: &crate::config::Config, path: &str) -> anyhow::Result<()> {
    let installed = cfg.patched_rosemary_path();
    if path == installed || path.starts_with(&format!("{installed}{}", std::path::MAIN_SEPARATOR)) {
        return Ok(());
    }
    // If the caller already passed a Nix result directory, keep the directory
    // symlink rather than flattening it to the binary.
    let mut target = path.to_string();
    if metadata_is_dir(&cfg.custom_rosemary) {
        target = crate::rosemary_runtime::abs_path(&cfg.custom_rosemary);
    }
    if let Some(parent) = Path::new(&installed).parent() {
        fs::create_dir_all(parent)?;
    }
    remove_all_path(&installed)?;
    symlink_path(&target, &installed)
}

/// Directory of a stock Rosemary build shipped alongside the Runt
/// executable (inside an AppImage's `usr/lib/runt/rosemary`, or an extracted
/// AppDir with the same layout). `RUNT_BUNDLED_ROSEMARY` overrides the
/// relative lookup for development and tests.
pub fn shipped_dir() -> Option<String> {
    let override_dir = std::env::var("RUNT_BUNDLED_ROSEMARY").ok();
    let exe = std::env::current_exe().ok()?;
    shipped_dir_from(&exe, override_dir.as_deref())
}

fn shipped_dir_from(exe: &Path, override_dir: Option<&str>) -> Option<String> {
    if let Some(dir) = override_dir.map(str::trim).filter(|d| !d.is_empty()) {
        let path = Path::new(dir);
        if app_run_exists(path) {
            return Some(crate::rosemary_runtime::abs_path(&path.to_string_lossy()));
        }
    }
    let exe = fs::canonicalize(exe).unwrap_or_else(|_| exe.to_path_buf());
    let bin_dir = exe.parent()?;
    for rel in ["../lib/runt/rosemary", "../share/runt/rosemary"] {
        let dir = bin_dir.join(rel);
        if app_run_exists(&dir) {
            return Some(crate::rosemary_runtime::abs_path(&dir.to_string_lossy()));
        }
    }
    None
}

fn app_run_exists(dir: &Path) -> bool {
    match fs::metadata(dir.join("AppRun")) {
        Ok(info) => !info.is_dir(),
        Err(_) => false,
    }
}

fn version_file_matches(path: &str, version: &str) -> bool {
    match fs::read(path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).trim() == version,
        Err(_) => false,
    }
}

fn installed_bundled_current(cfg: &crate::config::Config) -> bool {
    if cfg.update_rosemary {
        return false;
    }
    let dir = cfg.bundled_rosemary_dir();
    app_run_exists(Path::new(&dir))
        && version_file_matches(&join_str(&dir, ".version"), &cfg.rosemary_version)
}

fn shipped_bundled_current(cfg: &crate::config::Config) -> Option<String> {
    if cfg.update_rosemary {
        return None;
    }
    let dir = shipped_dir()?;
    shipped_bundled_at(&dir, &cfg.rosemary_version)
}

fn shipped_bundled_at(dir: &str, version: &str) -> Option<String> {
    if !app_run_exists(Path::new(dir)) {
        return None;
    }
    if !version_file_matches(&join_str(dir, ".version"), version) {
        return None;
    }
    Some(dir.to_string())
}

/// Copies a shipped bundled Rosemary build into the install directory once,
/// so generated launchers point at a stable path that outlives the AppImage
/// mount, and returns that stable AppRun path.
fn materialize_bundled(cfg: &crate::config::Config, picked: &str) -> anyhow::Result<String> {
    let dest = cfg.bundled_rosemary_dir();
    let dest_apprun = join_str(&dest, "AppRun");
    let picked_abs = crate::rosemary_runtime::abs_path(picked);
    let dest_abs = crate::rosemary_runtime::abs_path(&dest_apprun);
    if picked_abs == dest_abs {
        normalize(&dest_apprun)?;
        return Ok(crate::rosemary_runtime::abs_path(&dest_apprun));
    }
    let source_dir = Path::new(&picked_abs)
        .parent()
        .ok_or_else(|| anyhow!("bundled Rosemary path has no parent directory: {picked}"))?;
    if metadata_is_dir(&dest) {
        remove_all_path(&dest).map_err(|e| anyhow!("remove old Rosemary build: {e}"))?;
    }
    let parent = Path::new(&dest)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| Path::new(&cfg.install_dir).to_path_buf());
    fs::create_dir_all(&parent)?;
    let staging = unique_staging_path(&parent);
    let _ = remove_all_path(&staging);
    let copy_result: anyhow::Result<()> = (|| {
        copy_tree(source_dir, Path::new(&staging))?;
        let version_path = join_str(&staging, ".version");
        fs::write(&version_path, format!("{}\n", cfg.rosemary_version))?;
        set_permissions_mode(&version_path, 0o644)?;
        normalize(&join_str(&staging, "AppRun"))?;
        Ok(())
    })();
    if let Err(err) = copy_result {
        let _ = remove_all_path(&staging);
        return Err(err);
    }
    fs::rename(&staging, &dest).map_err(|e| anyhow!("install bundled Rosemary: {e}"))?;
    normalize(&dest_apprun)?;
    Ok(crate::rosemary_runtime::abs_path(&dest_apprun))
}

fn unique_staging_path(parent: &Path) -> String {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    parent
        .join(format!(".tmp-rosemary-{}-{nanos}-{n}", std::process::id()))
        .to_string_lossy()
        .into_owned()
}

fn copy_tree(src: &Path, dst: &Path) -> anyhow::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        let meta = fs::symlink_metadata(&from)?;
        let file_type = meta.file_type();
        if file_type.is_symlink() {
            let target = fs::read_link(&from)?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(&target, &to)?;
            #[cfg(not(unix))]
            bail!("copying bundled Rosemary requires symlink support");
        } else if file_type.is_dir() {
            copy_tree(&from, &to)?;
            fs::set_permissions(&to, meta.permissions())?;
        } else if file_type.is_file() {
            fs::copy(&from, &to)?;
            fs::set_permissions(&to, meta.permissions())?;
        } else {
            bail!(
                "unsupported file type in bundled Rosemary: {}",
                from.display()
            );
        }
    }
    Ok(())
}

/// Fetches and extracts the pinned Rosemary AppImage without FUSE.
pub fn download(cfg: &crate::config::Config, temp: &str) -> anyhow::Result<()> {
    if !is_amd64() {
        bail!(
            "prebuilt Rosemary is x86-64 only; use 'runt rosemary build' on {}",
            go_arch()
        );
    }
    fs::create_dir_all(&cfg.install_dir)?;
    let appimage = join_str(temp, "Rosemary.AppImage");
    crate::download::fetch(
        &cfg.rosemary_app_image_url,
        &appimage,
        &cfg.rosemary_app_image_sha,
        "Rosemary AppImage",
    )?;
    set_permissions_mode(&appimage, 0o755)?;

    let extract_dir = join_str(temp, "rosemary-extract");
    let _ = remove_all_path(&extract_dir);
    fs::create_dir_all(&extract_dir)?;
    let output = Command::new(&appimage)
        .arg("--appimage-extract")
        .current_dir(&extract_dir)
        .output();
    match output {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            let mut combined = out.stdout;
            combined.extend_from_slice(&out.stderr);
            bail!(
                "extract Rosemary AppImage: {}\n{}",
                out.status,
                String::from_utf8_lossy(&combined).trim()
            );
        }
        Err(e) => {
            bail!("extract Rosemary AppImage: {e}\n");
        }
    }
    let root = join_str(&extract_dir, "squashfs-root");
    if fs::metadata(join_str(&root, "AppRun")).is_err() {
        bail!("Rosemary AppImage did not extract as expected");
    }

    let dest = cfg.bundled_rosemary_dir();
    remove_all_path(&dest).map_err(|e| anyhow!("remove old Rosemary build: {e}"))?;
    fs::rename(&root, &dest)?;
    fs::write(
        join_str(&dest, ".version"),
        format!("{}\n", cfg.rosemary_version),
    )?;
    set_permissions_mode(&join_str(&dest, ".version"), 0o644)?;

    run_version_check(&join_str(&dest, "AppRun"))
        .map_err(|e| anyhow!("the extracted Rosemary build does not run on this system: {e}"))?;
    Ok(())
}

/// Clones Rosemary, applies the embedded patch series and compiles it. Cargo
/// is preferred because it works on every distribution; Nix is used when
/// Cargo is unavailable.
pub fn build(cfg: &crate::config::Config, u: &dyn crate::ui::Ui) -> anyhow::Result<String> {
    check_build_tools()?;
    let mut src = cfg.rosemary_source_dir();
    if !cfg.rosemary_src.is_empty() {
        src = cfg.rosemary_src.clone();
        let git_dir = Path::new(&src).join(".git");
        if !metadata_is_dir(&git_dir.to_string_lossy()) {
            bail!("RUNT_ROSEMARY_SRC must be a Git checkout: {src}");
        }
    }
    if cfg.rosemary_src.is_empty() && !cfg.rosemary_ref.is_empty() {
        u.info(&format!("Rosemary source: {}", cfg.rosemary_ref));
    }

    u.step("Preparing the Rosemary source tree", &mut || {
        prepare_source(cfg, &src)
    })?;

    u.step("Applying the Runt patch series", &mut || {
        apply_patches(&src)
    })?;

    u.info("Building Rosemary from source. This can take a while the first time.");
    let binary_result: anyhow::Result<String> = if look_path("cargo").is_some() {
        let missing = missing_build_dependencies();
        if missing.is_empty() {
            build_source(&src)
        } else {
            let names = missing
                .iter()
                .map(|dep| dep.name)
                .collect::<Vec<_>>()
                .join(", ");
            if look_path("nix").is_some() {
                u.warn(&format!(
                    "The Cargo build prerequisites are missing: {names}"
                ));
                for line in missing_build_dependencies_hint(&missing) {
                    u.warn(&line);
                }
                u.info("Building with Nix instead, which supplies its own build libraries.");
                build_with_nix(&src, None)
            } else {
                bail!(
                    "cannot build Rosemary with Cargo: missing {names}\n{}",
                    missing_build_dependencies_hint(&missing).join("\n")
                )
            }
        }
    } else {
        build_source(&src)
    };
    let mut binary = binary_result?;

    // SDL3, Vulkan, OpenAL and WebKitGTK are dlopen'd by soname rather than
    // linked, so a plain Cargo build has no RUNPATH pointing at them. If any
    // are missing from the persistent loader search path, rebuild with Nix,
    // which records the store paths in the binary; otherwise the app fails
    // when it first uses the missing library.
    let missing = missing_runtime_libraries_inner(&binary, false);
    if !missing.is_empty() && look_path("nix").is_some() {
        u.warn(&format!(
            "The Cargo build cannot find {} at run time; trying a Nix build that records the library paths.",
            library_names(&missing)
        ));
        match build_with_nix(&src, None) {
            Ok(nix_binary) => binary = nix_binary,
            Err(e) => u.warn(&format!("The Nix build also failed: {e}")),
        }
    }
    let missing = missing_runtime_libraries_inner(&binary, false);
    if !missing.is_empty() {
        u.warn(
            "This Rosemary build is missing runtime libraries and may abort at the first window:",
        );
        for line in missing_runtime_libraries_hint(&missing) {
            u.warn(&line);
        }
    }

    let normalized = normalize(&binary)?;
    remember_built(cfg, &normalized)?;

    run_version_check(&normalized)
        .map_err(|e| anyhow!("the new Rosemary build does not run: {e}"))?;
    u.success(&format!("Patched Rosemary built at {normalized}"));
    Ok(normalized)
}

/// Whether the host can compile Rosemary. A Nix build supplies its own
/// toolchain and libraries; a Cargo build needs the host development packages
/// checked by `missing_build_dependencies`.
pub fn can_build() -> anyhow::Result<()> {
    check_build_tools()?;
    if look_path("cargo").is_none() {
        return Ok(()); // the Nix path does not need the Cargo development packages
    }
    let missing = missing_build_dependencies();
    if missing.is_empty() {
        return Ok(());
    }
    if look_path("nix").is_some() {
        return Ok(()); // Runt can fall back to the Nix build
    }
    let names = missing
        .iter()
        .map(|dep| dep.name)
        .collect::<Vec<_>>()
        .join(", ");
    bail!(
        "Cargo is missing build prerequisites: {names}\n{}",
        missing_build_dependencies_hint(&missing).join("\n")
    )
}

fn check_build_tools() -> anyhow::Result<()> {
    if look_path("git").is_none() {
        bail!("git is required to build Rosemary from source");
    }
    if look_path("cargo").is_some() || look_path("nix").is_some() {
        return Ok(());
    }
    bail!(
        "building Rosemary needs Cargo (rustup) or Nix.\nInstall Rust from https://rustup.rs and try again"
    )
}

fn prepare_source(cfg: &crate::config::Config, src: &str) -> anyhow::Result<()> {
    let managed = cfg.rosemary_src.is_empty();
    let git_dir = join_str(src, ".git");
    if metadata_is_dir(&git_dir) {
        if !managed {
            // A caller-provided checkout is used as-is; never reset or clean it.
            return Ok(());
        }
        fetch_ref(src, &cfg.rosemary_ref)?;
        run(src, "git", &["reset", "--hard", "FETCH_HEAD"])?;
        // Keep ignored build outputs (Cargo's target/) so repeated builds are
        // incremental, but remove untracked files that a patch may have left.
        return run(src, "git", &["clean", "-fd"]);
    }

    if !managed {
        bail!("Rosemary source is not a Git checkout: {src}");
    }
    let _ = remove_all_path(src);
    fs::create_dir_all(src)?;
    // Fetch the exact revision, which may be a branch, tag or commit SHA.
    // `git clone --branch` cannot take a SHA, so initialise and fetch instead.
    run("", "git", &["init", "-q", src])?;
    run(src, "git", &["remote", "add", "origin", &cfg.rosemary_repo])?;
    fetch_ref(src, &cfg.rosemary_ref)?;
    run(src, "git", &["checkout", "--detach", "FETCH_HEAD"])
}

/// Fetches one branch, tag or commit into FETCH_HEAD. An empty ref asks for
/// the remote's default branch.
fn fetch_ref(src: &str, refr: &str) -> anyhow::Result<()> {
    if refr.is_empty() {
        return run(src, "git", &["fetch", "--depth", "1", "origin"]);
    }
    run(src, "git", &["fetch", "--depth", "1", "origin", refr])
}

fn apply_patches(src: &str) -> anyhow::Result<()> {
    let names = crate::patches::series()?;
    for name in &names {
        let data =
            crate::patches::read(name).map_err(|e| anyhow!("read embedded patch {name}: {e}"))?;
        git_apply(src, data.as_bytes()).map_err(|e| anyhow!("apply {name}: {e}"))?;
    }
    Ok(())
}

/// Applies one patch. If the patch is already present the reverse check
/// succeeds, which makes a repeated build idempotent without resetting a
/// caller-provided checkout.
fn git_apply(src: &str, patch: &[u8]) -> anyhow::Result<()> {
    let (ok, failure) = git_apply_once(src, patch, &["apply", "--check"]);
    if !ok {
        let (reverse_ok, _) = git_apply_once(src, patch, &["apply", "--reverse", "--check"]);
        if reverse_ok {
            return Ok(()); // already applied
        }
        bail!("{failure}");
    }
    let (ok, failure) = git_apply_once(src, patch, &["apply"]);
    if !ok {
        bail!("{failure}");
    }
    Ok(())
}

/// Runs `git -C src <args> --whitespace=nowarn -` with `patch` on stdin,
/// capturing stderr like Go. Returns (success, failure text) where the
/// failure text is "<exit status>\n<trimmed stderr>", mirroring Go's
/// `fmt.Errorf("%w\n%s", err, stderr)` wrapping.
fn git_apply_once(src: &str, patch: &[u8], args: &[&str]) -> (bool, String) {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(src);
    for a in args {
        cmd.arg(a);
    }
    cmd.arg("--whitespace=nowarn").arg("-");
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return (false, e.to_string()),
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(patch);
    }
    match child.wait_with_output() {
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            if out.status.success() {
                (true, stderr)
            } else {
                (false, format!("{}\n{stderr}", out.status))
            }
        }
        Err(e) => (false, e.to_string()),
    }
}

fn build_source(src: &str) -> anyhow::Result<String> {
    let mut cargo_err: Option<anyhow::Error> = None;
    if look_path("cargo").is_some() {
        match run_cargo_release(src, "rosemary") {
            Err(e) => cargo_err = Some(e),
            Ok(()) => {
                let candidates = [
                    join_str(&join_str(&join_str(src, "target"), "release"), "rosemary"),
                    join_str(
                        &join_str(&join_str(src, "target"), "release"),
                        "rosemary.exe",
                    ),
                ];
                let mut found = None;
                for candidate in &candidates {
                    if let Ok(info) = fs::metadata(candidate) {
                        if !info.is_dir() {
                            found = Some(candidate.clone());
                            break;
                        }
                    }
                }
                match found {
                    Some(c) => return Ok(c),
                    None => {
                        cargo_err = Some(anyhow!(
                            "Cargo finished but target/release/rosemary was not found"
                        ));
                    }
                }
            }
        }
    }

    // Nix fallback. build_with_nix is also used when a Cargo build succeeded
    // but could not find its runtime libraries; see `build`.
    build_with_nix(src, cargo_err)
}

/// Run `cargo build --release --bin <bin>` with fast-build tools when
/// available (sccache wrapper, mold linker via clang), mirroring Runt's own
/// fast-build path. Existing env vars win so user/Nix choices are preserved.
fn run_cargo_release(dir: &str, bin: &str) -> anyhow::Result<()> {
    let mut cmd = Command::new("cargo");
    cmd.args(["build", "--release", "--bin", bin]);
    if !dir.is_empty() {
        cmd.current_dir(dir);
    }
    if std::env::var_os("RUSTC_WRAPPER").is_none() && look_path("sccache").is_some() {
        cmd.env("RUSTC_WRAPPER", "sccache");
    }
    let linker_key = "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER";
    let rustflags_key = "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS";
    if std::env::var_os(linker_key).is_none()
        && std::env::var_os("CARGO_ENCODED_RUSTFLAGS").is_none()
        && std::env::var_os("RUSTFLAGS").is_none()
        && std::env::var_os(rustflags_key).is_none()
        && look_path("clang").is_some()
        && look_path("mold").is_some()
    {
        cmd.env(linker_key, "clang");
        cmd.env(rustflags_key, "-C link-arg=-fuse-ld=mold");
    }
    let args_joined = format!("build --release --bin {bin}");
    match cmd.output() {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => {
            let mut combined = out.stdout;
            combined.extend_from_slice(&out.stderr);
            let text = String::from_utf8_lossy(&combined).trim().to_string();
            if !text.is_empty() {
                bail!("cargo {args_joined}: {}\n{text}", out.status);
            }
            bail!("cargo {args_joined}: {}", out.status)
        }
        Err(e) => bail!("cargo {args_joined}: {e}"),
    }
}

/// Builds Rosemary through the flake, which adds the dlopen'd runtime
/// libraries to the binary's RUNPATH. `prev` is the Cargo error, if any, so
/// the caller sees both failures.
fn build_with_nix(src: &str, prev: Option<anyhow::Error>) -> anyhow::Result<String> {
    if look_path("nix").is_none() {
        return match prev {
            Some(e) => Err(e),
            None => bail!("cannot build Rosemary: Nix is not installed"),
        };
    }
    // `nix build path:.` uses the flake in the checkout. The result directory
    // contains bin/rosemary.
    let dest = join_str(src, "result-runt");
    remove_all_path(&dest)?;
    // Pass the experimental features explicitly so this works on a stock
    // NixOS where they are not enabled in nix.conf.
    if let Err(e) = run(
        src,
        "nix",
        &[
            "--extra-experimental-features",
            "nix-command flakes",
            "build",
            "path:.",
            "-o",
            &dest,
        ],
    ) {
        return match prev {
            Some(prev_err) => bail!("Cargo build failed:\n{prev_err}\nNix build also failed:\n{e}"),
            None => Err(e),
        };
    }
    // Resolve the store path: the result symlink lives in the checkout and is
    // removed by the next `git clean`.
    let target = join_str(&join_str(&dest, "bin"), "rosemary");
    if let Ok(resolved) = fs::canonicalize(&target) {
        return Ok(resolved.to_string_lossy().into_owned());
    }
    Ok(target)
}

fn remember_built(cfg: &crate::config::Config, binary: &str) -> anyhow::Result<()> {
    let installed = cfg.patched_rosemary_path();
    if let Some(parent) = Path::new(&installed).parent() {
        fs::create_dir_all(parent)?;
    }
    remove_all_path(&installed)?;
    symlink_path(binary, &installed)
}

/// Runs a command capturing combined output (Go `CombinedOutput`). On failure
/// the error names the command, its args, the exit status and the trimmed
/// output tail, exactly like Go's `run`.
fn run(dir: &str, name: &str, args: &[&str]) -> anyhow::Result<()> {
    let mut cmd = Command::new(name);
    cmd.args(args);
    if !dir.is_empty() {
        cmd.current_dir(dir);
    }
    let args_joined = args.join(" ");
    match cmd.output() {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => {
            let mut combined = out.stdout;
            combined.extend_from_slice(&out.stderr);
            let text = String::from_utf8_lossy(&combined).trim().to_string();
            if !text.is_empty() {
                bail!("{name} {args_joined}: {}\n{text}", out.status);
            }
            bail!("{name} {args_joined}: {}", out.status)
        }
        Err(e) => bail!("{name} {args_joined}: {e}"),
    }
}

/// Runs `<exe> --version` with output discarded (Go sets Stdout/Stderr nil,
/// i.e. the null device). Error text mirrors Go's `cmd.Run` failure.
fn run_version_check(exe: &str) -> anyhow::Result<()> {
    match Command::new(exe)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
    {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => bail!("{status}"),
        Err(e) => Err(e.into()),
    }
}

// --- small path/filesystem helpers ------------------------------------------

fn is_amd64() -> bool {
    crate::rosemary_runtime::go_arch() == "amd64"
}

fn join_str(base: &str, part: &str) -> String {
    Path::new(base).join(part).to_string_lossy().into_owned()
}

fn metadata_is_dir(path: &str) -> bool {
    fs::metadata(path).map(|m| m.is_dir()).unwrap_or(false)
}

fn set_permissions_mode(path: &str, mode: u32) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
    }
    Ok(())
}

fn symlink_path(target: &str, link: &str) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link)?;
    }
    #[cfg(not(unix))]
    {
        let _ = (target, link);
        bail!("remembering a Rosemary build requires symlinks (unix)");
    }
    Ok(())
}

/// Go `os.RemoveAll`: a missing path is not an error, a symlink is removed
/// itself (never followed), and directories are removed recursively.
fn remove_all_path(path: &str) -> anyhow::Result<()> {
    match fs::symlink_metadata(path) {
        Err(_) => Ok(()),
        Ok(info) => {
            if info.file_type().is_symlink() || !info.is_dir() {
                fs::remove_file(path)?;
            } else {
                fs::remove_dir_all(path)?;
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_root(tag: &str) -> std::path::PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "runt-rosemary-test-{tag}-{}-{n}-{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn write_exe(path: &Path, mode: u32) {
        fs::write(path, b"#!/bin/sh\n").expect("write exe");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("chmod exe");
        }
        #[cfg(not(unix))]
        {
            let _ = mode;
        }
    }

    fn cfg_for(dir: &Path) -> crate::config::Config {
        let mut cfg = crate::config::Config::default();
        cfg.set_install_dir(&dir.to_string_lossy());
        cfg
    }

    #[test]
    fn plan_build_rosemary() {
        let dir = temp_root("build");
        let mut cfg = cfg_for(&dir);
        cfg.build_rosemary = true;
        let choice = plan(&cfg).expect("Plan");
        assert_eq!(choice.branch, "build");
        assert!(choice.patched);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_explicit_path() {
        let dir = temp_root("explicit");
        let bin = dir.join("rosemary");
        write_exe(&bin, 0o755);
        let install = temp_root("explicit-install");
        let mut cfg = cfg_for(&install);
        cfg.custom_rosemary = bin.to_string_lossy().into_owned();
        let choice = plan(&cfg).expect("Plan");
        assert_eq!(choice.branch, "explicit");
        assert!(choice.patched);
        assert_eq!(choice.path, bin.to_string_lossy());
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&install);
    }

    #[test]
    fn plan_explicit_directory() {
        let dir = temp_root("explicit-dir");
        fs::create_dir_all(dir.join("bin")).expect("bin dir");
        write_exe(&dir.join("bin").join("rosemary"), 0o755);
        let install = temp_root("explicit-dir-install");
        let mut cfg = cfg_for(&install);
        cfg.custom_rosemary = dir.to_string_lossy().into_owned();
        let choice = plan(&cfg).expect("Plan");
        assert_eq!(choice.branch, "explicit");
        assert_eq!(
            choice.path,
            dir.join("bin").join("rosemary").to_string_lossy()
        );
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&install);
    }

    #[test]
    fn plan_explicit_path_missing() {
        let install = temp_root("explicit-missing");
        let mut cfg = cfg_for(&install);
        let missing_dir = temp_root("missing");
        cfg.custom_rosemary = missing_dir.join("missing").to_string_lossy().into_owned();
        assert!(
            plan(&cfg).is_err(),
            "expected an error for a missing explicit path"
        );
        let _ = fs::remove_dir_all(&missing_dir);
        let _ = fs::remove_dir_all(&install);
    }

    #[test]
    fn plan_remembered_patched() {
        let dir = temp_root("patched");
        let patched = dir.join("rosemary-patched").join("rosemary");
        fs::create_dir_all(patched.parent().expect("parent")).expect("patched dir");
        write_exe(&patched, 0o755);
        let cfg = cfg_for(&dir);
        let choice = plan(&cfg).expect("Plan");
        assert_eq!(choice.branch, "patched");
        assert!(choice.patched);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_installed_bundled() {
        if !is_amd64() {
            return;
        }
        let dir = temp_root("bundled-installed");
        let bundle = dir.join("rosemary");
        fs::create_dir_all(&bundle).expect("bundle dir");
        write_exe(&bundle.join("AppRun"), 0o755);
        fs::write(bundle.join(".version"), "0.5.0\n").expect(".version");
        let mut cfg = cfg_for(&dir);
        cfg.rosemary_version = "0.5.0".to_string();
        let choice = plan(&cfg).expect("Plan");
        assert_eq!(choice.branch, "bundled", "choice = {choice:?}");
        assert!(!choice.patched);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn shipped_dir_finds_appimage_layout() {
        let root = temp_root("shipped-layout");
        let bin = root.join("usr").join("bin");
        let shipped = root.join("usr").join("lib").join("runt").join("rosemary");
        fs::create_dir_all(&bin).expect("bin dir");
        fs::create_dir_all(&shipped).expect("shipped dir");
        write_exe(&bin.join("runt"), 0o755);
        write_exe(&shipped.join("AppRun"), 0o755);
        let got = shipped_dir_from(&bin.join("runt"), None).expect("shipped dir");
        let root = root.canonicalize().unwrap_or(root);
        assert_eq!(
            PathBuf::from(got),
            root.join("usr").join("lib").join("runt").join("rosemary")
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn shipped_bundled_requires_matching_version() {
        let dir = temp_root("shipped-version");
        write_exe(&dir.join("AppRun"), 0o755);
        fs::write(dir.join(".version"), "0.5.0\n").expect(".version");
        let dir_s = dir.to_string_lossy().into_owned();
        assert!(shipped_bundled_at(&dir_s, "0.5.0").is_some());
        assert!(shipped_bundled_at(&dir_s, "0.6.0").is_none());
        fs::remove_file(dir.join(".version")).expect("remove .version");
        assert!(shipped_bundled_at(&dir_s, "0.5.0").is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn materialize_bundled_copies_tree_to_stable_path() {
        let shipped = temp_root("materialize-src");
        fs::create_dir_all(shipped.join("bin")).expect("bin");
        fs::create_dir_all(shipped.join("lib")).expect("lib");
        write_exe(&shipped.join("bin").join("rosemary"), 0o755);
        fs::write(shipped.join("lib").join("data"), b"payload").expect("data");
        #[cfg(unix)]
        std::os::unix::fs::symlink("bin/rosemary", shipped.join("AppRun")).expect("AppRun");
        fs::write(shipped.join(".version"), "0.5.0\n").expect(".version");
        let install = temp_root("materialize-install");
        let mut cfg = cfg_for(&install);
        cfg.rosemary_version = "0.5.0".to_string();
        let picked = shipped.join("AppRun").to_string_lossy().into_owned();
        let stable = materialize_bundled(&cfg, &picked).expect("materialize");
        let dest = install.join("rosemary");
        assert_eq!(PathBuf::from(&stable), dest.join("AppRun"));
        assert!(dest.join("bin").join("rosemary").is_file());
        assert_eq!(
            fs::read(dest.join("lib").join("data")).expect("read data"),
            b"payload"
        );
        assert_eq!(
            fs::read_to_string(dest.join(".version"))
                .expect("read .version")
                .trim(),
            "0.5.0"
        );
        #[cfg(unix)]
        assert!(
            fs::symlink_metadata(dest.join("AppRun"))
                .expect("AppRun metadata")
                .file_type()
                .is_symlink()
        );
        let again = materialize_bundled(&cfg, &stable).expect("materialize again");
        assert_eq!(again, stable);
        let _ = fs::remove_dir_all(&shipped);
        let _ = fs::remove_dir_all(&install);
    }

    #[test]
    fn plan_update_rosemary_forces_download() {
        if !is_amd64() {
            return; // Go has the same amd64-only limitation here.
        }
        let dir = temp_root("update");
        let mut cfg = cfg_for(&dir);
        cfg.update_rosemary = true;
        let choice = plan(&cfg).expect("Plan");
        assert_eq!(choice.branch, "download", "choice = {choice:?}");
        assert!(!choice.patched, "a download is never patched");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_no_usable_rosemary_on_non_amd64() {
        if is_amd64() {
            return; // this host is x86-64
        }
        let dir = temp_root("non-amd64");
        let cfg = cfg_for(&dir);
        assert!(
            plan(&cfg).is_err(),
            "expected an error when nothing can be used on a non-amd64 host"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn normalize_directory_and_errors() {
        let dir = temp_root("normalize");
        fs::create_dir_all(dir.join("bin")).expect("bin");
        let exe = dir.join("bin").join("rosemary");
        write_exe(&exe, 0o755);
        assert_eq!(
            normalize(&dir.to_string_lossy()).expect("normalize dir"),
            exe.to_string_lossy()
        );

        let plain = dir.join("plain");
        write_exe(&plain, 0o644);
        let err = normalize(&plain.to_string_lossy()).expect_err("not executable");
        assert!(err.to_string().contains("not executable"), "{err}");

        let missing = dir.join("nope");
        let err = normalize(&missing.to_string_lossy()).expect_err("missing");
        assert!(err.to_string().contains("Rosemary not found"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }
}
