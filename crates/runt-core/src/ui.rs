// SPDX-License-Identifier: GPL-3.0-or-later
//! Presentation boundary.
//!
//! Every core operation (installer, uninstall, Rosemary resolution,
//! launch) reports progress and asks questions only through this trait.
//! The sole implementation is the egui front end's `GuiUi` in the
//! `runt-gui` crate: Runt is a pure-GUI product with no CLI and no TUI,
//! so there is deliberately no terminal implementation here. (The Go
//! original's console UI was dropped in the Rust rewrite.)

/// UI is implemented by every front end.
pub trait Ui: Send + Sync {
    fn banner(&self);
    fn section(&self, title: &str);
    fn info(&self, msg: &str);
    fn warn(&self, msg: &str);
    fn error(&self, msg: &str);
    fn success(&self, msg: &str);
    fn step(&self, message: &str, f: &mut dyn FnMut() -> anyhow::Result<()>) -> anyhow::Result<()>;
    fn confirm(&self, prompt: &str) -> bool;
    fn prompt(&self, prompt: &str, fallback: &str) -> String;
    fn select(&self, title: &str, options: &[&str]) -> anyhow::Result<usize>;
    fn is_interactive(&self) -> bool;
}
