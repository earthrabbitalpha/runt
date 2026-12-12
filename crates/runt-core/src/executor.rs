// SPDX-License-Identifier: GPL-3.0-or-later
//! Pluggable executor model (Rust port of `internal/executor`). Each
//! executor knows how to add its payload to a prepared Roblox prefix and
//! which launchers it needs. Vanilla Roblox is itself an executor, which
//! keeps the installer flow uniform.

use anyhow::{bail, Result};

/// Passed to an executor during installation.
pub struct Context<'a> {
    pub cfg: &'a crate::config::Config,
    pub ui: &'a dyn crate::ui::Ui,
    pub temp: String,
    pub rosemary: String,
    pub rosemary_patched: bool,
    pub roblox_version: String,
    /// This executor's own Rosemary prefix. Executors must use these
    /// instead of the config's base paths so two executors can be
    /// installed side by side.
    pub prefix_dir: String,
    pub apps_dir: String,
    pub guest_home: String,
    /// Host path of a local libOpiumware.dylib to install instead of
    /// downloading the payload. Only the Opiumware executor reads it.
    pub opiumware_lib_override: Option<String>,
}

impl<'a> Context<'a> {
    /// The executor's prefix, falling back to the base prefix when the
    /// context was made only for discovery.
    pub fn prefix(&self) -> String {
        if !self.prefix_dir.is_empty() {
            return self.prefix_dir.clone();
        }
        self.cfg.prefix_dir.clone()
    }

    /// The prefix for a known executor ID, even when the context was made
    /// only to discover launchers.
    pub fn executor_prefix(&self, id: &str) -> String {
        if !self.prefix_dir.is_empty() {
            return self.prefix_dir.clone();
        }
        self.cfg.prefix_for(id)
    }

    /// The executor's guest /Applications directory.
    pub fn apps(&self) -> String {
        if !self.apps_dir.is_empty() {
            return self.apps_dir.clone();
        }
        crate::config::apps_dir_for(&self.prefix())
    }

    /// The executor's guest home.
    pub fn home(&self) -> String {
        if !self.guest_home.is_empty() {
            return self.guest_home.clone();
        }
        crate::config::guest_home_for(&self.prefix())
    }
}

/// Implemented by every installable payload.
pub trait Executor: Send + Sync {
    /// Stable command-line name, for example "opiumware".
    fn id(&self) -> &'static str;
    /// Human readable name.
    fn name(&self) -> &'static str;
    /// Explains what the executor installs.
    fn description(&self) -> &'static str;
    /// Whether the executor needs the source patch series (TLS, WebKit,
    /// exceptions and so on).
    fn needs_patched_rosemary(&self) -> bool;
    /// Adds the executor payload to the prepared prefix.
    fn install(&self, ec: &mut Context) -> Result<()>;
    /// Launchers this executor needs.
    fn launchers(&self, ec: &Context) -> Vec<crate::launcher::Spec>;
}

/// Every registered executor in registration order.
pub fn all() -> Vec<&'static dyn Executor> {
    vec![
        &crate::executor_opiumware::OPIUMWARE,
        &crate::executor_vanilla::VANILLA,
    ]
}

/// Returns an executor by ID.
pub fn get(id: &str) -> Option<&'static dyn Executor> {
    all().into_iter().find(|e| e.id() == id)
}

/// Returns the registered executor IDs, sorted.
pub fn ids() -> Vec<String> {
    let mut ids: Vec<String> = all().iter().map(|e| e.id().to_string()).collect();
    ids.sort();
    ids
}

/// Resolves a list of IDs. An empty list means the default executor.
pub fn select(selected: &[String]) -> Result<Vec<&'static dyn Executor>> {
    let default_owned = vec!["opiumware".to_string()];
    let ids_slice: &[String] = if selected.is_empty() {
        &default_owned
    } else {
        selected
    };
    let mut seen: Vec<&str> = Vec::new();
    let mut chosen: Vec<&'static dyn Executor> = Vec::new();
    for id in ids_slice {
        if seen.contains(&id.as_str()) {
            continue;
        }
        match get(id) {
            Some(e) => {
                seen.push(id.as_str());
                chosen.push(e);
            }
            None => {
                // Go prints the available list with %v on a []string, i.e.
                // "[opiumware vanilla]".
                bail!(
                    "unknown executor {:?} (available: [{}])",
                    id,
                    ids().join(" ")
                )
            }
        }
    }
    Ok(chosen)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_and_ids() {
        let all = all();
        assert_eq!(all.len(), 2);
        assert!(get("opiumware").is_some());
        assert!(get("vanilla").is_some());
        assert!(get("nope").is_none());
        let mut sorted = ids();
        sorted.sort();
        assert_eq!(ids(), sorted);
        assert_eq!(ids(), vec!["opiumware", "vanilla"]);
    }

    #[test]
    fn select_defaults_and_dedupes() {
        let chosen = select(&[]).unwrap();
        assert_eq!(chosen.len(), 1);
        assert_eq!(chosen[0].id(), "opiumware");

        let chosen = select(&["vanilla".to_string(), "vanilla".to_string()]).unwrap();
        assert_eq!(chosen.len(), 1);
        assert_eq!(chosen[0].id(), "vanilla");
    }

    #[test]
    fn select_unknown_errors_with_available() {
        let err = match select(&["bogus".to_string()]) {
            Ok(_) => panic!("unknown executor unexpectedly selected"),
            Err(e) => e,
        };
        let msg = format!("{err}");
        assert!(msg.contains("bogus"), "{msg}");
        assert!(msg.contains("opiumware"), "{msg}");
    }
}
