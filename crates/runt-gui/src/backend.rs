// SPDX-License-Identifier: GPL-3.0-or-later
//! `GuiUi`: the `runt_core::ui::Ui` implementation living on worker
//! threads. Log/step events go over the channel to the GTK thread;
//! confirm/prompt/select block only the worker on a reply channel while
//! the dialog is answered on the GTK thread.

use std::sync::mpsc::{channel, Sender};

use runt_core::ui::Ui;

use runt_core::config::Config;

use crate::state::{App, GuiEvent};

pub struct GuiUi {
    pub tx: Sender<GuiEvent>,
}

impl GuiUi {
    fn line(&self, text: String) {
        let _ = self.tx.send(GuiEvent::Line(text));
    }

    pub fn success(&self, message: &str) {
        Ui::success(self, message);
    }

    pub fn error(&self, message: &str) {
        Ui::error(self, message);
    }

    pub fn info(&self, message: &str) {
        Ui::info(self, message);
    }

    /// Ask the GTK thread to reload instances and rebuild their page
    /// (also refreshes the launch-target list).
    pub fn refresh_instances(&self) {
        let _ = self.tx.send(GuiEvent::RefreshInstances);
    }

    /// Ask the GTK thread to reload FastFlags and rebuild their page.
    pub fn refresh_fastflags(&self) {
        let _ = self.tx.send(GuiEvent::RefreshFastFlags);
    }
}

impl Ui for GuiUi {
    fn banner(&self) {
        self.line("== Runt ==".to_string());
    }

    fn section(&self, title: &str) {
        self.line(format!("== {title} =="));
    }

    fn info(&self, message: &str) {
        self.line(message.to_string());
    }

    fn warn(&self, message: &str) {
        self.line(format!("! {message}"));
    }

    fn error(&self, message: &str) {
        self.line(format!("x {message}"));
    }

    fn success(&self, message: &str) {
        self.line(format!("\u{2713} {message}"));
    }

    fn step(&self, message: &str, f: &mut dyn FnMut() -> anyhow::Result<()>) -> anyhow::Result<()> {
        let _ = self.tx.send(GuiEvent::StepStarted(message.to_string()));
        let result = f();
        let _ = self
            .tx
            .send(GuiEvent::StepFinished(message.to_string(), result.is_ok()));
        result
    }

    fn confirm(&self, prompt: &str) -> bool {
        let (reply_tx, reply_rx) = channel();
        if self
            .tx
            .send(GuiEvent::Confirm {
                prompt: prompt.to_string(),
                reply: reply_tx,
            })
            .is_err()
        {
            return false;
        }
        reply_rx.recv().unwrap_or(false)
    }

    fn prompt(&self, prompt: &str, fallback: &str) -> String {
        let (reply_tx, reply_rx) = channel();
        if self
            .tx
            .send(GuiEvent::Prompt {
                prompt: prompt.to_string(),
                fallback: fallback.to_string(),
                reply: reply_tx,
            })
            .is_err()
        {
            return fallback.to_string();
        }
        reply_rx.recv().unwrap_or_else(|_| fallback.to_string())
    }

    fn select(&self, title: &str, options: &[&str]) -> anyhow::Result<usize> {
        let (reply_tx, reply_rx) = channel();
        self.tx.send(GuiEvent::Select {
            title: title.to_string(),
            options: options.iter().map(|o| o.to_string()).collect(),
            reply: reply_tx,
        })?;
        reply_rx
            .recv()
            .map_err(|_| anyhow::anyhow!("selection dialog closed"))
    }

    fn is_interactive(&self) -> bool {
        true
    }
}

/// Install one registered instance on a worker thread. The session config
/// is narrowed to the instance's executor; on success the Instances page
/// (and the launch-target list) refresh via `GuiEvent::RefreshInstances`.
pub fn spawn_instance_install(
    app: &App,
    mut cfg: Config,
    instance: runt_core::instances::Instance,
) {
    if app.is_busy() {
        return;
    }
    cfg.executors = vec![instance.executor.clone()];
    let name = instance.name.clone();
    app.state.borrow_mut().busy_label = format!("Installing {name}");
    app.spawn_worker(move |gui| {
        match runt_core::installer::install_instance(&cfg, &instance, &gui) {
            Ok(()) => {
                gui.success(&format!("Installed instance {name}."));
                gui.refresh_instances();
            }
            Err(err) => gui.error(&format!("Instance install failed: {err:#}")),
        }
    });
}

/// Launch an installed target with extra guest arguments on a worker
/// thread. Callers start the server watch on the GTK thread before
/// calling this.
///
/// `--placeId=<id>` arguments are DROPPED here, deliberately: neither
/// reconstructed form works. Raw `--placeId=` crashed Rosemary's launch
/// path (10:02 fatal), and a reconstructed
/// `roblox-player://…placelauncherurl:…&placeId=…` URL reaches the
/// client's `application:openURLs:` handler but its cold web-launch
/// then fails ticket redemption (403, "An error was encountered during
/// authentication") and the client dies — it has no auth ticket.
///
/// What DOES pass through: original browser URIs
/// (`roblox-player://…` as received from roblox.com, which carries the
/// site-issued ticket) and reconstructed universal deeplinks
/// (`roblox://experiences/start?…`, handled by the logged-in client
/// itself — verified cold-joining a place on the 0.748 client). Both
/// are forwarded after a `--` separator so Rosemary hands them to
/// `application:openURLs:`. Manual Rejoin/Join uses the deeplink
/// form (`servers::join_deeplink`).
pub fn spawn_launch_with_args(
    app: &App,
    cfg: Config,
    target: runt_core::launch::Target,
    args: Vec<String>,
) {
    let args: Vec<String> = args
        .into_iter()
        .flat_map(|a| {
            if a.starts_with("--placeId=") {
                Vec::new()
            } else if a.starts_with("roblox-player://") || a.starts_with("roblox://") {
                vec!["--".to_string(), a]
            } else {
                vec![a]
            }
        })
        .collect();
    app.spawn_result("Launch", move |gui| {
        runt_core::launch::run_target_with_args(&cfg, &target, false, gui, &args)
    });
}
