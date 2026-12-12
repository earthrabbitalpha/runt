// SPDX-License-Identifier: GPL-3.0-or-later
//! Page modules, assembled in navigation order.

pub mod diagnostics;
pub mod fastflags;
pub mod game;
pub mod graphics;
pub mod home;
pub mod install;
pub mod instances;
pub mod launch;
pub mod rosemary;
pub mod servers;
pub mod settings;
pub mod uninstall;
pub mod updates;

use crate::state::App;

/// Build every page in nav order: (tab id, nav title, page widget).
pub fn build_all(app: &App) -> Vec<(&'static str, &'static str, gtk4::Widget)> {
    vec![
        ("home", "Home", home::build(app)),
        ("servers", "Servers", servers::build(app)),
        ("install", "Install", install::build(app)),
        ("launch", "Launch", launch::build(app)),
        ("instances", "Instances", instances::build(app)),
        ("game", "Game", game::build(app)),
        ("graphics", "Graphics", graphics::build(app)),
        ("fastflags", "FFlags", fastflags::build(app)),
        ("rosemary", "Rosemary", rosemary::build(app)),
        ("diagnostics", "Diagnostics", diagnostics::build(app)),
        ("settings", "Settings", settings::build(app)),
        ("updates", "Updates", updates::build(app)),
        ("uninstall", "Uninstall", uninstall::build(app)),
    ]
}

/// Wrap a page in a scrolling viewport for the stack. The page sits
/// in a centred holder clamped to the scaffold column width plus the
/// pages' 20px side margins, so even pages that build their own
/// outer box (Game, Graphics, Servers, Home) get the same centred
/// max-width column on wide windows instead of full-width cards.
/// Pages built on `widgets::page_scaffold` clamp their inner column
/// to the same effective width, so the two clamps agree.
pub fn scrolled(page: &gtk4::Widget) -> gtk4::ScrolledWindow {
    use gtk4::prelude::*;
    let row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .hexpand(true)
        .vexpand(true)
        .build();
    let spacer_left = gtk4::Box::builder().hexpand(true).build();
    row.append(&spacer_left);
    let holder = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .hexpand(false)
        .build();
    holder.append(page);
    row.append(&holder);
    let spacer_right = gtk4::Box::builder().hexpand(true).build();
    row.append(&spacer_right);
    let max_outer = crate::widgets::PAGE_COLUMN_MAX_WIDTH + 40;
    crate::widgets::register_width_clamp(&row, &holder, max_outer);
    let scroll = gtk4::ScrolledWindow::builder()
        .hexpand(true)
        .vexpand(true)
        .child(&row)
        .build();
    scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
    scroll
}
