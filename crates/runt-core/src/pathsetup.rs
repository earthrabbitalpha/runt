// SPDX-License-Identifier: GPL-3.0-or-later
//! The CLI command symlink in a user bin directory (Rust port of
//! `internal/pathsetup`). Deliberately separate from the app launchers,
//! which use different names (runt-roblox, runt-ui, ...). The link name is
//! the executable's file name.

use anyhow::{bail, Context, Result};
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Component, Path, PathBuf};

/// Describes the CLI link and whether the bin directory is on PATH.
#[derive(Clone, Debug, Default)]
pub struct Status {
    pub executable: String,
    pub link: String,
    pub link_target: String,
    pub linked: bool,
    pub dir_on_path: bool,
}

impl Status {
    /// Whether the command will resolve from PATH to this executable.
    pub fn active(&self) -> bool {
        self.linked && self.dir_on_path
    }
}

/// Returns the resolved path of the running binary.
pub fn executable() -> Result<String> {
    let exe = std::env::current_exe().context("locate the runt executable")?;
    if let Ok(resolved) = fs::canonicalize(&exe) {
        return Ok(resolved.to_string_lossy().into_owned());
    }
    Ok(exe.to_string_lossy().into_owned())
}

fn link_name(exe: &str) -> Result<String> {
    match Path::new(exe).file_name() {
        Some(name) if !name.is_empty() => Ok(name.to_string_lossy().into_owned()),
        _ => bail!("executable path {exe:?} has no file name"),
    }
}

fn link_path(bin_dir: &str, exe: &str) -> Result<PathBuf> {
    Ok(Path::new(bin_dir).join(link_name(exe)?))
}

/// Creates `<bin_dir>/<exe-name>` as a symlink to exe. Refuses to replace a
/// regular file. With force it replaces a foreign symlink; without force it
/// refuses that too.
pub fn install(bin_dir: &str, exe: &str, force: bool) -> Result<Status> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(bin_dir)
        .with_context(|| format!("create {bin_dir}"))?;
    let link = link_path(bin_dir, exe)?;
    let link_s = link.to_string_lossy().into_owned();
    match fs::symlink_metadata(&link) {
        Ok(info) => {
            if !info.file_type().is_symlink() {
                bail!("{link_s} already exists and is not a symlink; remove it manually");
            }
            let target = fs::read_link(&link).with_context(|| format!("read {link_s}"))?;
            let resolved = resolve_link(&link, &target);
            if same_path(&resolved, Path::new(exe)) {
                return inspect(bin_dir, exe);
            }
            if !force {
                bail!(
                    "{} already points to {}; use --force to replace it or remove it by hand",
                    link_s,
                    resolved.display()
                );
            }
            fs::remove_file(&link).with_context(|| format!("remove old link {link_s}"))?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(e).with_context(|| format!("inspect {link_s}"));
        }
    }

    std::os::unix::fs::symlink(exe, &link).with_context(|| format!("link {link_s} -> {exe}"))?;
    inspect(bin_dir, exe)
}

/// Deletes the CLI link only when it is a symlink to this executable.
pub fn remove(bin_dir: &str, exe: &str) -> Result<Status> {
    let link = link_path(bin_dir, exe)?;
    let link_s = link.to_string_lossy().into_owned();
    let info = match fs::symlink_metadata(&link) {
        Ok(info) => info,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return inspect(bin_dir, exe);
        }
        Err(e) => {
            return Err(e).with_context(|| format!("inspect {link_s}"));
        }
    };
    if !info.file_type().is_symlink() {
        bail!("{link_s} is not a symlink; refusing to remove it");
    }
    let target = fs::read_link(&link).with_context(|| format!("read {link_s}"))?;
    let resolved = resolve_link(&link, &target);
    if !same_path(&resolved, Path::new(exe)) {
        bail!(
            "{} points to {}, not {exe}; refusing to remove it",
            link_s,
            resolved.display()
        );
    }
    fs::remove_file(&link).with_context(|| format!("remove {link_s}"))?;
    inspect(bin_dir, exe)
}

/// Reports the current link state and PATH membership.
pub fn inspect(bin_dir: &str, exe: &str) -> Result<Status> {
    let link = link_path(bin_dir, exe)?;
    let mut status = Status {
        executable: exe.to_string(),
        link: link.to_string_lossy().into_owned(),
        dir_on_path: dir_on_path(bin_dir),
        ..Default::default()
    };
    if let Ok(target) = fs::read_link(&link) {
        let resolved = resolve_link(&link, &target);
        status.linked = same_path(&resolved, Path::new(exe));
        status.link_target = resolved.to_string_lossy().into_owned();
    }
    Ok(status)
}

fn resolve_link(link: &Path, target: &Path) -> PathBuf {
    let joined = if target.is_absolute() {
        target.to_path_buf()
    } else {
        match link.parent() {
            Some(dir) => dir.join(target),
            None => target.to_path_buf(),
        }
    };
    if let Ok(resolved) = fs::canonicalize(&joined) {
        return resolved;
    }
    clean_path(&joined)
}

fn same_path(a: &Path, b: &Path) -> bool {
    clean_path(a) == clean_path(b)
}

fn clean_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::RootDir => out.push(Path::new("/")),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
            Component::Prefix(p) => out.push(p.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

fn dir_on_path(dir: &str) -> bool {
    let want = clean_path(Path::new(dir));
    let path_var = match std::env::var_os("PATH") {
        Some(v) => v,
        None => return false,
    };
    for entry in std::env::split_paths(&path_var) {
        if entry.as_os_str().is_empty() {
            continue;
        }
        if clean_path(&entry) == want {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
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
                "runt-pathsetup-test-{}-{}-{}-{}",
                label,
                std::process::id(),
                nanos,
                n
            ));
            fs::create_dir_all(&path).unwrap();
            TempDir(path)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fake_executable(dir: &Path) -> String {
        let path = dir.join("runt");
        fs::write(&path, "#!/bin/sh\n").unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn install_inspect_remove() {
        let root = TempDir::new("install");
        let bin_dir = root.0.join("bin");
        let bin_dir_s = bin_dir.to_string_lossy().into_owned();
        let exe = fake_executable(&root.0);

        let status = install(&bin_dir_s, &exe, false).unwrap();
        assert!(status.linked, "new link is not reported as linked");
        assert_eq!(status.link_target, exe);
        assert_eq!(
            status.link,
            bin_dir.join("runt").to_string_lossy().into_owned()
        );

        // A second install is idempotent.
        install(&bin_dir_s, &exe, false).unwrap();

        let status = remove(&bin_dir_s, &exe).unwrap();
        assert!(
            !status.linked,
            "link is still reported as linked after removal"
        );
        assert!(fs::symlink_metadata(bin_dir.join("runt")).is_err());
    }

    #[test]
    fn install_refuses_foreign_link() {
        let root = TempDir::new("foreign");
        let bin_dir = root.0.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let exe = fake_executable(&root.0);
        let other = root.0.join("other");
        fs::write(&other, "#!/bin/sh\n").unwrap();
        std::os::unix::fs::symlink(&other, bin_dir.join("runt")).unwrap();
        assert!(install(&bin_dir.to_string_lossy(), &exe, false).is_err());
    }

    #[test]
    fn install_force_replaces_foreign_link() {
        let root = TempDir::new("force");
        let bin_dir = root.0.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let exe = fake_executable(&root.0);
        let other = root.0.join("other");
        fs::write(&other, "#!/bin/sh\n").unwrap();
        std::os::unix::fs::symlink(&other, bin_dir.join("runt")).unwrap();
        let status = install(&bin_dir.to_string_lossy(), &exe, true).unwrap();
        assert!(status.linked);
        assert_eq!(status.link_target, exe);
    }

    #[test]
    fn remove_refuses_regular_file() {
        let root = TempDir::new("regular");
        let bin_dir = root.0.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let exe = fake_executable(&root.0);
        fs::write(bin_dir.join("runt"), "#!/bin/sh\n").unwrap();
        assert!(remove(&bin_dir.to_string_lossy(), &exe).is_err());
        assert!(bin_dir.join("runt").exists(), "regular file was deleted");
    }

    #[test]
    fn remove_refuses_foreign_link() {
        let root = TempDir::new("remove-foreign");
        let bin_dir = root.0.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let exe = fake_executable(&root.0);
        let other = root.0.join("other");
        fs::write(&other, "#!/bin/sh\n").unwrap();
        std::os::unix::fs::symlink(&other, bin_dir.join("runt")).unwrap();
        assert!(remove(&bin_dir.to_string_lossy(), &exe).is_err());
    }

    #[test]
    fn link_name_follows_executable_file_name() {
        let root = TempDir::new("name");
        let bin_dir = root.0.join("bin");
        let exe_path = root.0.join("my-cli");
        fs::write(&exe_path, "#!/bin/sh\n").unwrap();
        let exe = exe_path.to_string_lossy().into_owned();
        let status = install(&bin_dir.to_string_lossy(), &exe, false).unwrap();
        assert_eq!(
            status.link,
            bin_dir.join("my-cli").to_string_lossy().into_owned()
        );
        assert!(status.linked);
    }

    #[test]
    fn dir_on_path_finds_entry() {
        let root = TempDir::new("onpath");
        let dir = root.0.join("bin");
        let old = std::env::var_os("PATH");
        // SAFETY: test-local PATH swap, restored below.
        unsafe { std::env::set_var("PATH", format!("/usr/bin:{}", dir.display())) };
        let found = dir_on_path(&dir.to_string_lossy());
        let missing = dir_on_path(&dir.join("missing").to_string_lossy());
        // SAFETY: restoring the value saved above.
        unsafe {
            match old {
                Some(v) => std::env::set_var("PATH", v),
                None => std::env::remove_var("PATH"),
            }
        }
        assert!(found);
        assert!(!missing);
    }
}
