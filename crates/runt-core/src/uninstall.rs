// SPDX-License-Identifier: GPL-3.0-or-later
//! Remove a Runt install and the shortcuts it created.

use anyhow::{bail, Result};
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

/// Remove `cfg.install_dir` and its shortcuts.
pub fn run(cfg: &crate::config::Config, u: &dyn crate::ui::Ui) -> Result<()> {
    check_safe(cfg)?;

    u.section("Uninstalling Runt");
    u.info(&format!(
        "This removes {} (including the Rosemary prefix).",
        cfg.install_dir
    ));
    if !cfg.assume_yes && !u.confirm("Continue?") {
        u.info("Cancelled.");
        return Ok(());
    }

    let mut prefixes: HashSet<String> = HashSet::new();
    prefixes.insert(cfg.prefix_dir.clone());
    crate::proc::kill_prefix(&cfg.prefix_dir);
    for e in crate::executor::all() {
        let prefix = cfg.prefix_for(e.id());
        if prefixes.insert(prefix.clone()) {
            crate::proc::kill_prefix(&prefix);
        }
    }

    // Remove the desktop entries and links from every registered executor
    // plus the vanilla client.
    let mut specs: Vec<crate::launcher::Spec> = Vec::new();
    for e in crate::executor::all() {
        let ctx = discovery_context(cfg, u);
        specs.extend(e.launchers(&ctx));
    }
    specs.push(crate::launcher::Spec {
        name: "runt-roblox-vanilla".to_string(),
        bundle: crate::roblox::PRISTINE_BUNDLE.to_string(),
        prefix: cfg.prefix_dir.clone(),
        mode: crate::launcher::Mode::Roblox,
        desktop_name: String::new(),
        comment: String::new(),
        startup_wm_class: String::new(),
        data_link: String::new(),
    });
    crate::launcher::remove_shortcuts(cfg, &specs);

    let install_path = Path::new(&cfg.install_dir);
    if install_path.exists() {
        std::fs::remove_dir_all(install_path)
            .map_err(|e| anyhow::anyhow!("remove {}: {e}", cfg.install_dir))?;
    }
    u.success("Runt removed.");
    Ok(())
}

fn discovery_context<'a>(
    cfg: &'a crate::config::Config,
    u: &'a dyn crate::ui::Ui,
) -> crate::executor::Context<'a> {
    crate::executor::Context {
        cfg,
        ui: u,
        temp: String::new(),
        rosemary: String::new(),
        rosemary_patched: false,
        roblox_version: String::new(),
        prefix_dir: String::new(),
        apps_dir: String::new(),
        guest_home: String::new(),
        opiumware_lib_override: None,
    }
}

fn check_safe(cfg: &crate::config::Config) -> Result<()> {
    let dir = clean_path(&cfg.install_dir);
    if cfg.install_dir.is_empty()
        || dir.as_os_str().is_empty()
        || dir == Path::new("/")
        || dir == Path::new(".")
    {
        bail!("refusing to remove {:?}", cfg.install_dir);
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            let home = clean_path(&home);
            if dir == home || home.starts_with(&dir) {
                bail!("refusing to remove {}", cfg.install_dir);
            }
        }
    }
    match std::fs::metadata(&cfg.install_dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
        Ok(info) => {
            if !info.is_dir() {
                bail!("refusing to remove {}: not a directory", cfg.install_dir);
            }
        }
    }
    let install = Path::new(&cfg.install_dir);
    let mut candidates: Vec<PathBuf> =
        vec![PathBuf::from(cfg.marker_file()), install.join(".runt")];
    candidates.sort();
    candidates.dedup();
    for candidate in &candidates {
        if candidate.exists() {
            return Ok(());
        }
    }
    bail!(
        "refusing to remove {}: it was not created by Runt",
        cfg.install_dir
    )
}

/// Lexically clean a path the way Go's `filepath.Clean` does (for the
/// absolute and relative shapes this project uses).
fn clean_path(path: &str) -> PathBuf {
    if path.is_empty() {
        return PathBuf::new();
    }
    let mut out = PathBuf::new();
    let mut absolute = false;
    for component in Path::new(path).components() {
        match component {
            Component::RootDir => {
                absolute = true;
                out = PathBuf::from("/");
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if out.file_name().is_some() {
                    out.pop();
                } else if !absolute {
                    out.push("..");
                }
            }
            Component::Prefix(p) => {
                out.push(p.as_os_str());
            }
            Component::Normal(name) => out.push(name),
        }
    }
    if out.as_os_str().is_empty() {
        return PathBuf::from(".");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn test_cfg() -> (crate::config::Config, PathBuf) {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "runt-uninstall-test-{}-{n}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create test dir");
        let mut cfg = crate::config::Config::default();
        cfg.set_install_dir(dir.to_str().expect("utf8 path"));
        // Keep shortcut removal inside the temp dir.
        cfg.local_bin = dir.join("links").to_string_lossy().into_owned();
        cfg.desktop_dir = dir.join("desktop").to_string_lossy().into_owned();
        (cfg, dir)
    }

    struct NoopUi {
        confirm: bool,
    }

    impl crate::ui::Ui for NoopUi {
        fn banner(&self) {}
        fn section(&self, _msg: &str) {}
        fn info(&self, _msg: &str) {}
        fn warn(&self, _msg: &str) {}
        fn error(&self, _msg: &str) {}
        fn success(&self, _msg: &str) {}
        fn confirm(&self, _prompt: &str) -> bool {
            self.confirm
        }
        fn prompt(&self, _prompt: &str, fallback: &str) -> String {
            fallback.to_string()
        }
        fn select(&self, _title: &str, _options: &[&str]) -> anyhow::Result<usize> {
            Ok(0)
        }
        fn is_interactive(&self) -> bool {
            false
        }
        fn step(
            &self,
            _msg: &str,
            f: &mut dyn FnMut() -> anyhow::Result<()>,
        ) -> anyhow::Result<()> {
            f()
        }
    }

    #[test]
    fn test_check_safe_refuses_without_marker() {
        let (cfg, dir) = test_cfg();
        assert!(check_safe(&cfg).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_check_safe_accepts_marker() {
        let (cfg, dir) = test_cfg();
        std::fs::write(cfg.marker_file(), "runt\n").expect("write marker");
        assert!(check_safe(&cfg).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_check_safe_refuses_home() {
        let home = match std::env::var("HOME") {
            Ok(h) if !h.is_empty() => h,
            _ => return,
        };
        let mut cfg = crate::config::Config::default();
        cfg.set_install_dir(&home);
        assert!(check_safe(&cfg).is_err());
    }

    #[test]
    fn test_check_safe_refuses_file() {
        let (cfg, dir) = test_cfg();
        std::fs::write(cfg.marker_file(), "runt\n").expect("write marker");
        let file_cfg_dir = dir.join("a-file");
        std::fs::write(&file_cfg_dir, "x").expect("write file");
        let mut file_cfg = cfg.clone();
        file_cfg.set_install_dir(file_cfg_dir.to_str().expect("utf8 path"));
        assert!(check_safe(&file_cfg).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_run_refuses_without_marker() {
        let (cfg, dir) = test_cfg();
        let ui = NoopUi { confirm: true };
        let mut cfg = cfg;
        cfg.assume_yes = true;
        assert!(run(&cfg, &ui).is_err());
        assert!(dir.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_run_cancelled_leaves_dir() {
        let (cfg, dir) = test_cfg();
        std::fs::write(cfg.marker_file(), "runt\n").expect("write marker");
        let ui = NoopUi { confirm: false };
        run(&cfg, &ui).expect("cancelled run returns Ok");
        assert!(dir.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_run_removes_install_dir() {
        let (mut cfg, dir) = test_cfg();
        cfg.assume_yes = true;
        std::fs::write(cfg.marker_file(), "runt\n").expect("write marker");
        std::fs::write(dir.join("payload"), "x").expect("write payload");
        let ui = NoopUi { confirm: false };
        run(&cfg, &ui).expect("run removes the install");
        assert!(!dir.exists());
    }

    #[test]
    fn test_clean_path() {
        assert_eq!(clean_path(""), PathBuf::new());
        assert_eq!(clean_path("."), PathBuf::from("."));
        assert_eq!(clean_path("/"), PathBuf::from("/"));
        assert_eq!(clean_path("/a/./b/../c"), PathBuf::from("/a/c"));
        assert_eq!(clean_path("a//b/"), PathBuf::from("a/b"));
    }
}
