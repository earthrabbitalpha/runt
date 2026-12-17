// SPDX-License-Identifier: GPL-3.0-or-later
//! Runt graphical front end (GTK4 + libadwaita). Runt is GUI-only: this
//! binary is the whole product. It mirrors the menu structure with tabs
//! (Install, Launch, Rosemary, Settings, Diagnostics,
//! Uninstall, Updates).
//!
//! All long-running work moves to worker threads that talk to the UI
//! through the `runt_core::ui::Ui` trait. `backend::GuiUi` forwards log
//! lines and step events to the app over an mpsc channel; confirm/prompt/
//! select are modal dialogs in the GUI thread and block only the worker
//! thread waiting on a reply channel, so the window stays responsive.

mod backend;
mod dialogs;
mod icons;
mod pages;
mod state;
mod style;
mod widgets;
mod window;

use gtk4::prelude::*;

fn main() {
    // RPC holder child (see runt_core::discord_rpc::spawn_holder):
    // parked on stdin until EOF, exits when the pipe closes. Must
    // run before any GTK setup.
    if std::env::var_os("RUNT_RPC_HOLDER").is_some() {
        use std::io::Read;
        let mut buf = [0u8; 64];
        let mut stdin = std::io::stdin();
        loop {
            match stdin.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => continue,
            }
        }
        return;
    }

    // HANDLES_OPEN: browser `roblox-player://…` launches arrive via the
    // `open` signal connected in window.rs; without it GLib drops them.
    // Must be set here, before the application registers.
    let app = adw::Application::builder()
        .application_id("dev.runt.Runt")
        .flags(gtk4::gio::ApplicationFlags::HANDLES_OPEN)
        .build();
    // Registered here, before the app runs: a cold browser launch
    // emits `open` instead of `activate`, so this handler must
    // exist before any window does (it builds the window on demand).
    app.connect_open(|application, files, _hint| {
        window::handle_open(application, files);
    });
    app.connect_activate(|app| window::build(app));
    app.run();
}
