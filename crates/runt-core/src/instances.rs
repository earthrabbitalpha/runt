// SPDX-License-Identifier: GPL-3.0-or-later
//! Multi-instance / prefix manager backend.
//!
//! Each instance is one Rosemary prefix running one executor: the
//! vanilla and opiumware defaults keep their long-standing prefixes,
//! and every custom instance gets `prefixes/instances/<id>`. Records
//! live in `<install>/instances.json`; when the file is absent the
//! two defaults are synthesized so existing installs keep working
//! without a migration step.

use anyhow::{bail, Context as _, Result};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// One launchable Rosemary prefix.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Instance {
    pub id: String,
    pub name: String,
    /// `"opiumware"` or `"vanilla"`.
    pub executor: String,
    pub prefix_dir: String,
    /// Optional host path to a local `libOpiumware.dylib` used instead
    /// of downloading the payload (opiumware instances only).
    pub opiumware_lib: Option<String>,
    /// RFC 3339 UTC creation time; empty for the synthesized defaults.
    pub created_at: String,
    /// Roblox account username detected for this prefix, when known.
    #[serde(default)]
    pub account: Option<String>,
}

/// File name of the instance records inside the install directory.
pub const INSTANCES_FILE: &str = "instances.json";

/// Ids reserved for the synthesized defaults; custom instances are
/// suffixed (`vanilla-2`, …) instead of colliding with them.
const RESERVED_IDS: [&str; 2] = ["vanilla", "opiumware"];

/// Location of the instance records for `cfg`.
pub fn instances_path(cfg: &crate::config::Config) -> String {
    Path::new(&cfg.install_dir)
        .join(INSTANCES_FILE)
        .to_string_lossy()
        .into_owned()
}

/// The two default instances every install has, in stable order.
pub fn default_instances(cfg: &crate::config::Config) -> Vec<Instance> {
    vec![
        Instance {
            id: "vanilla".to_string(),
            name: "Vanilla".to_string(),
            executor: "vanilla".to_string(),
            prefix_dir: cfg.prefix_dir.clone(),
            opiumware_lib: None,
            created_at: String::new(),
            account: None,
        },
        Instance {
            id: "opiumware".to_string(),
            name: "Opiumware".to_string(),
            executor: "opiumware".to_string(),
            prefix_dir: cfg.prefix_for("opiumware"),
            opiumware_lib: None,
            created_at: String::new(),
            account: None,
        },
    ]
}

/// Load the instance records. A missing or unreadable file yields the
/// defaults, so legacy installs (whose opiumware prefix is already
/// `prefixes/opiumware`) need no move.
pub fn load_instances(cfg: &crate::config::Config) -> Vec<Instance> {
    match std::fs::read(instances_path(cfg)) {
        Ok(body) => match serde_json::from_slice::<Vec<Instance>>(&body) {
            Ok(instances) => instances,
            Err(_) => default_instances(cfg),
        },
        Err(_) => default_instances(cfg),
    }
}

/// Save the instance records (atomic tmp+rename to
/// `<install>/instances.json`).
pub fn save_instances(cfg: &crate::config::Config, instances: &[Instance]) -> Result<()> {
    let body = serde_json::to_string_pretty(instances).context("serialize instances")?;
    write_atomic(&PathBuf::from(instances_path(cfg)), body.as_bytes())
}

/// Create a custom instance: slugify `name` into a unique id
/// (suffixed on collision with existing ids or the reserved default
/// ids), persist the record — defaults included — and return it. The
/// prefix directory itself is created by the installer.
pub fn create_instance(
    cfg: &crate::config::Config,
    name: &str,
    executor: &str,
    opiumware_lib: Option<String>,
) -> Result<Instance> {
    let base = slugify(name);
    if base.is_empty() {
        bail!("instance name {name:?} has no usable characters for an id");
    }
    if crate::executor::get(executor).is_none() {
        bail!(
            "unknown executor {executor:?} (available: [{}])",
            crate::executor::ids().join(" ")
        );
    }
    let mut instances = load_instances(cfg);
    let id = unique_id(&base, &instances);
    let instance = Instance {
        id: id.clone(),
        name: name.trim().to_string(),
        executor: executor.to_string(),
        prefix_dir: instance_prefix_dir(cfg, &id),
        opiumware_lib,
        created_at: crate::versions::now_rfc3339_utc(),
        account: None,
    };
    instances.push(instance.clone());
    save_instances(cfg, &instances)?;
    Ok(instance)
}

/// Delete a custom instance: stop its processes, remove its prefix
/// directory only when it is exactly the instance's own directory
/// under `<install>/prefixes/instances/<id>`, then drop and persist
/// the record. The defaults cannot be deleted.
pub fn delete_instance(cfg: &crate::config::Config, id: &str) -> Result<()> {
    if RESERVED_IDS.contains(&id) {
        bail!("the {id:?} instance is built in and cannot be deleted");
    }
    let instances = load_instances(cfg);
    let instance = match instance_by_id(&instances, id) {
        Some(instance) => instance.clone(),
        None => bail!("unknown instance {id:?}"),
    };
    crate::proc::kill_prefix(&instance.prefix_dir);
    let expected = instance_prefix_dir(cfg, id);
    if clean_path(&instance.prefix_dir) == clean_path(&expected) {
        let _ = std::fs::remove_dir_all(&instance.prefix_dir);
    }
    let remaining: Vec<Instance> = instances.into_iter().filter(|i| i.id != id).collect();
    save_instances(cfg, &remaining)
}

/// Find an instance by id.
pub fn instance_by_id<'a>(instances: &'a [Instance], id: &str) -> Option<&'a Instance> {
    instances.iter().find(|i| i.id == id)
}

/// Lowercase slug: ASCII alphanumerics kept, every other run becomes
/// one dash, leading/trailing dashes trimmed.
pub fn slugify(name: &str) -> String {
    let mut out = String::new();
    let mut pending_dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            if pending_dash && !out.is_empty() {
                out.push('-');
            }
            pending_dash = false;
            out.push(ch.to_ascii_lowercase());
        } else {
            pending_dash = true;
        }
    }
    out
}

/// The prefix directory a custom instance with `id` lives in.
pub fn instance_prefix_dir(cfg: &crate::config::Config, id: &str) -> String {
    Path::new(&cfg.install_dir)
        .join("prefixes")
        .join("instances")
        .join(id)
        .to_string_lossy()
        .into_owned()
}

fn unique_id(base: &str, instances: &[Instance]) -> String {
    let taken = |candidate: &str| {
        RESERVED_IDS.contains(&candidate) || instance_by_id(instances, candidate).is_some()
    };
    if !taken(base) {
        return base.to_string();
    }
    let mut n = 2;
    loop {
        let candidate = format!("{base}-{n}");
        if !taken(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

fn clean_path(path: &str) -> PathBuf {
    let mut out = PathBuf::new();
    for component in Path::new(path).components() {
        match component {
            Component::RootDir => out.push("/"),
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
            .unwrap_or_else(|| "instances".to_string()),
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
                "runt-instances-test-{tag}-{}-{n}-{}",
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
    fn defaults_without_file() {
        let dir = TestDir::new("defaults");
        let cfg = dir.cfg();
        let got = load_instances(&cfg);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].id, "vanilla");
        assert_eq!(got[0].executor, "vanilla");
        assert_eq!(got[0].prefix_dir, cfg.prefix_dir);
        assert_eq!(got[0].opiumware_lib, None);
        assert_eq!(got[0].account, None);
        assert_eq!(got[0].created_at, "");
        assert_eq!(got[1].id, "opiumware");
        assert_eq!(got[1].prefix_dir, cfg.prefix_for("opiumware"));
        assert!(instance_by_id(&got, "opiumware").is_some());
        assert!(instance_by_id(&got, "nope").is_none());
    }

    #[test]
    fn slugify_cases() {
        assert_eq!(slugify("My Cool Instance!!"), "my-cool-instance");
        assert_eq!(slugify("  ---Hello___World--- "), "hello-world");
        assert_eq!(slugify("Alt 42"), "alt-42");
        assert_eq!(slugify("!!!"), "");
        assert_eq!(slugify(""), "");
        assert_eq!(slugify("already-slug-2"), "already-slug-2");
    }

    #[test]
    fn create_persists_defaults_and_unique_ids() {
        let dir = TestDir::new("create");
        let cfg = dir.cfg();
        let one = create_instance(&cfg, "Alt Account", "opiumware", None).unwrap();
        assert_eq!(one.id, "alt-account");
        assert_eq!(one.name, "Alt Account");
        assert_eq!(
            one.prefix_dir,
            Path::new(&cfg.install_dir)
                .join("prefixes/instances/alt-account")
                .to_string_lossy()
                .into_owned()
        );
        assert!(!one.created_at.is_empty() && one.created_at.ends_with('Z'));

        // Same name again suffixes.
        let two = create_instance(&cfg, "Alt Account", "vanilla", None).unwrap();
        assert_eq!(two.id, "alt-account-2");

        // Reserved default ids are suffixed, never reused.
        let three = create_instance(&cfg, "Vanilla", "vanilla", None).unwrap();
        assert_eq!(three.id, "vanilla-2");
        let four = create_instance(&cfg, "Opiumware", "opiumware", None).unwrap();
        assert_eq!(four.id, "opiumware-2");

        // First create persisted the defaults alongside the new record.
        let loaded = load_instances(&cfg);
        assert_eq!(loaded.len(), 6);
        assert_eq!(loaded[0].id, "vanilla");
        assert_eq!(loaded[0].prefix_dir, cfg.prefix_dir);
        assert_eq!(loaded[1].id, "opiumware");

        assert!(create_instance(&cfg, "!!!", "vanilla", None).is_err());
        assert!(create_instance(&cfg, "Fine", "bogus-executor", None).is_err());
    }

    #[test]
    fn save_load_round_trip() {
        let dir = TestDir::new("round-trip");
        let cfg = dir.cfg();
        let custom = Instance {
            id: "side".to_string(),
            name: "Side".to_string(),
            executor: "vanilla".to_string(),
            prefix_dir: "/somewhere/side".to_string(),
            opiumware_lib: Some("/lib/libOpiumware.dylib".to_string()),
            created_at: "2026-01-01T00:00:00Z".to_string(),
            account: None,
        };
        save_instances(&cfg, std::slice::from_ref(&custom)).unwrap();
        assert_eq!(load_instances(&cfg), vec![custom]);
    }

    #[test]
    fn delete_removes_record_and_own_prefix_only() {
        let dir = TestDir::new("delete");
        let cfg = dir.cfg();
        let custom = create_instance(&cfg, "Alt", "vanilla", None).unwrap();
        std::fs::create_dir_all(&custom.prefix_dir).unwrap();
        std::fs::write(Path::new(&custom.prefix_dir).join("payload"), "x").unwrap();

        // A decoy prefix outside prefixes/instances/<id> must survive:
        // rewrite the record's prefix, then delete.
        let decoy = dir.0.join("decoy-prefix");
        std::fs::create_dir_all(&decoy).unwrap();
        let mut tampered = load_instances(&cfg);
        for inst in &mut tampered {
            if inst.id == custom.id {
                inst.prefix_dir = decoy.to_string_lossy().into_owned();
            }
        }
        save_instances(&cfg, &tampered).unwrap();
        delete_instance(&cfg, &custom.id).unwrap();
        assert!(decoy.exists(), "delete removed a prefix it does not own");
        assert!(instance_by_id(&load_instances(&cfg), &custom.id).is_none());

        // Normal delete removes the instance's own prefix directory.
        let gone = create_instance(&cfg, "Gone", "vanilla", None).unwrap();
        std::fs::create_dir_all(&gone.prefix_dir).unwrap();
        delete_instance(&cfg, &gone.id).unwrap();
        assert!(!Path::new(&gone.prefix_dir).exists());

        assert!(delete_instance(&cfg, "vanilla").is_err());
        assert!(delete_instance(&cfg, "opiumware").is_err());
        assert!(delete_instance(&cfg, "missing").is_err());
    }
}
