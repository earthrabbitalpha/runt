// SPDX-License-Identifier: GPL-3.0-or-later
//! Vanilla executor (Rust port of `internal/executor/vanilla`): installs
//! nothing beyond the pristine Roblox bundle that the core installer
//! already creates.

use anyhow::{bail, Result};
use std::path::Path;

/// Vanilla Roblox executor.
pub struct Vanilla;

pub static VANILLA: Vanilla = Vanilla;

impl crate::executor::Executor for Vanilla {
    fn id(&self) -> &'static str {
        "vanilla"
    }
    fn name(&self) -> &'static str {
        "Vanilla Roblox"
    }
    fn description(&self) -> &'static str {
        "Unmodified Roblox through Rosemary, with no executor payload."
    }
    fn needs_patched_rosemary(&self) -> bool {
        false
    }

    fn install(&self, ec: &mut crate::executor::Context) -> Result<()> {
        let bundle = Path::new(&ec.apps()).join(crate::roblox::PRISTINE_BUNDLE);
        if std::fs::metadata(&bundle).is_err() {
            bail!(
                "pristine {} is missing; install Roblox first",
                crate::roblox::PRISTINE_BUNDLE
            );
        }
        Ok(())
    }

    fn launchers(&self, ec: &crate::executor::Context) -> Vec<crate::launcher::Spec> {
        vec![crate::launcher::Spec {
            name: "runt-roblox-vanilla".to_string(),
            bundle: crate::roblox::PRISTINE_BUNDLE.to_string(),
            prefix: ec.executor_prefix(self.id()),
            mode: crate::launcher::Mode::Roblox,
            desktop_name: "Roblox (Vanilla)".to_string(),
            comment: "Unmodified Roblox through Rosemary, without an executor payload".to_string(),
            startup_wm_class: "RobloxPlayer".to_string(),
            data_link: String::new(),
        }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::Executor as _;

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

    #[test]
    fn launcher_uses_vanilla_names() {
        let cfg = crate::config::Config::default();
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
        let specs = VANILLA.launchers(&ec);
        assert_eq!(specs.len(), 1);
        let spec = &specs[0];
        assert_eq!(spec.name, "runt-roblox-vanilla");
        assert_eq!(spec.bundle, "RobloxVanilla.app");
        assert_eq!(spec.desktop_name, "Roblox (Vanilla)");
        assert_eq!(spec.mode, crate::launcher::Mode::Roblox);
    }

    #[test]
    fn identity() {
        assert_eq!(VANILLA.id(), "vanilla");
        assert_eq!(VANILLA.name(), "Vanilla Roblox");
        assert!(!VANILLA.needs_patched_rosemary());
    }
}
