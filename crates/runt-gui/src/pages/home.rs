// SPDX-License-Identifier: GPL-3.0-or-later
//! Home page: centred hero (120px logo, title, Roblox version line,
//! primary Install/Play button + download note), the Roblox update
//! banner, and the latest server-history "Jump back in" card.

use gtk4::prelude::*;

use crate::state::{App, roblox_version_display};
use crate::style;
use crate::widgets;

use super::servers;

/// "Roblox <ver>" using the last-installed else pinned/default upload
/// short label; falls back to a plain tagline when no version is known.
fn subtitle(cfg: &runt_core::config::Config) -> String {
    let ver = roblox_version_display(cfg);
    if ver.trim().is_empty() {
        "macOS Roblox on Linux".to_string()
    } else {
        format!("Roblox {ver}")
    }
}

fn jump_card(
    app: &App,
    cfg: &runt_core::config::Config,
    entry: &servers::HistoryEntry,
) -> gtk4::Box {
    let card = widgets::card();
    let row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .build();
    row.append(&servers::game_tile(cfg, entry));

    let labels = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();
    let name = gtk4::Label::builder()
        .label(&servers::display_name_for(cfg, entry))
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .build();
    name.add_css_class("title-4");
    labels.append(&name);
    labels.append(&servers::status_row(entry));
    row.append(&labels);

    if !entry.place_id.trim().is_empty() {
        let rejoin = gtk4::Button::with_label("Rejoin");
        rejoin.set_valign(gtk4::Align::Center);
        app.register_sensitive(&rejoin);
        let app_launch = app.clone();
        let place_id = entry.place_id.clone();
        let job_id = entry.job_id.clone();
        rejoin.connect_clicked(move |_| {
            servers::launch_join(&app_launch, &place_id, &job_id);
        });
        row.append(&rejoin);
    }
    card.append(&row);
    card
}

/// Toggle the hero primary buttons + download note from the
/// installed-target list: Install/Download when nothing is
/// installed, Play (default Opiumware launch) otherwise.
fn refresh_primary(app: &App, installed_any: bool) {
    let state = app.state.borrow();
    if let Some(button) = &state.home_primary_install {
        button.set_visible(!installed_any);
    }
    if let Some(button) = &state.home_primary_play {
        button.set_visible(installed_any);
    }
    if let Some(note) = &state.home_primary_note {
        note.set_visible(!installed_any);
    }
}

fn clear_box(container: &gtk4::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

/// Rebuild the below-hero cards (latest join + install CTA) from
/// fresh config state. Called on build and on switching to Home.
pub fn refresh(app: &App) {
    let Some(below) = app.state.borrow().home_below_box.clone() else {
        return;
    };
    clear_box(&below);
    let cfg = app.state.borrow().cfg.clone();

    let history = runt_core::serverwatch::load_history(&cfg);
    servers::enrich_history(app, &cfg, &history);
    match history.first() {
        Some(entry) => below.append(&jump_card(app, &cfg, entry)),
        None => {
            let card = widgets::card();
            card.append(&widgets::muted_label(
                "Games you join will appear here after you play.",
            ));
            below.append(&card);
        }
    }

    refresh_primary(app, !runt_core::launch::installed(&cfg).is_empty());
}

pub fn build(app: &App) -> gtk4::Widget {
    let outer = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(0)
        .margin_top(48)
        .margin_bottom(16)
        .margin_start(20)
        .margin_end(20)
        .hexpand(true)
        .vexpand(true)
        .build();

    // Centred hero column: 600px wide, clamped to the available
    // width on narrow windows by the shared centred-column helper.
    let column = widgets::centered_column(&outer, 600, 14);

    // Logo wrapped in a container so the drain tick can float it
    // (margin_top sine, see `App::tick_home_float`).
    let logo_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .halign(gtk4::Align::Center)
        .build();
    let logo = style::brand_image(120);
    logo.set_halign(gtk4::Align::Center);
    logo_box.append(&logo);
    column.append(&logo_box);
    app.state.borrow_mut().home_logo_box = Some(logo_box);

    let title = gtk4::Label::builder()
        .label("Runt")
        .halign(gtk4::Align::Center)
        .xalign(0.5)
        .build();
    title.add_css_class("hero-title");
    column.append(&title);

    let cfg = app.state.borrow().cfg.clone();
    let sub = gtk4::Label::builder()
        .label(&subtitle(&cfg))
        .halign(gtk4::Align::Center)
        .xalign(0.5)
        .wrap(true)
        .build();
    sub.add_css_class("hero-subtitle");
    column.append(&sub);

    // Centred primary action: Install Roblox (→ Install tab) until a
    // target exists, then Play (default Opiumware launch). Both are
    // built once and toggled by `refresh_primary`; the muted note
    // sits under the Install button only.
    let primary_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .halign(gtk4::Align::Center)
        .build();
    let install_primary =
        crate::icons::labeled_button("Install Roblox", "download", crate::icons::ON_ACCENT, 18);
    install_primary.add_css_class("accent");
    install_primary.set_size_request(240, 44);
    install_primary.set_halign(gtk4::Align::Center);
    app.register_sensitive(&install_primary);
    {
        let app_install = app.clone();
        install_primary.connect_clicked(move |_| {
            app_install.show_tab("install");
        });
    }
    primary_box.append(&install_primary);
    let play_primary = crate::icons::labeled_button("Play", "play", crate::icons::ON_ACCENT, 18);
    play_primary.add_css_class("accent");
    play_primary.set_size_request(240, 44);
    play_primary.set_halign(gtk4::Align::Center);
    play_primary.set_visible(false);
    app.register_sensitive(&play_primary);
    {
        let app_play = app.clone();
        play_primary.connect_clicked(move |_| {
            servers::launch_default(&app_play);
        });
    }
    primary_box.append(&play_primary);
    let primary_note = gtk4::Label::builder()
        .label("Runt downloads Roblox's Mac client from Roblox.")
        .halign(gtk4::Align::Center)
        .xalign(0.5)
        .wrap(true)
        .build();
    primary_note.add_css_class("hero-subtitle");
    primary_box.append(&primary_note);
    column.append(&primary_box);
    {
        let mut state = app.state.borrow_mut();
        state.home_primary_install = Some(install_primary);
        state.home_primary_play = Some(play_primary);
        state.home_primary_note = Some(primary_note);
    }

    // Roblox update banner: hidden until a background/manual check
    // reports a newer client (`RobloxChecked` in state.rs). Lives
    // outside `home_below_box`, so `refresh` never hides it.
    let banner = widgets::card();
    let brow = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .build();
    let bicon = crate::icons::icon_image("download", crate::icons::ACTIVE, 20);
    bicon.set_valign(gtk4::Align::Center);
    brow.append(&bicon);
    let blabel = widgets::wrap_label("");
    blabel.set_hexpand(true);
    blabel.set_valign(gtk4::Align::Center);
    brow.append(&blabel);
    let bupdate =
        crate::icons::labeled_button("Update Roblox", "download", crate::icons::ON_ACCENT, 16);
    bupdate.add_css_class("accent");
    bupdate.set_valign(gtk4::Align::Center);
    bupdate.set_sensitive(false);
    let app_bupdate = app.clone();
    bupdate.connect_clicked(move |_| {
        crate::pages::updates::spawn_roblox_update(&app_bupdate);
    });
    brow.append(&bupdate);
    banner.append(&brow);
    banner.set_visible(false);
    column.append(&banner);
    {
        let mut state = app.state.borrow_mut();
        state.home_update_banner = Some(banner);
        state.home_update_label = Some(blabel);
        state.home_update_button = Some(bupdate);
    }

    let spacer = gtk4::Box::builder().height_request(10).build();
    column.append(&spacer);

    let jump_header = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .build();
    let jump_title = gtk4::Label::builder()
        .label("Jump back in")
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .hexpand(true)
        .build();
    jump_title.add_css_class("title-3");
    jump_header.append(&jump_title);
    let all_servers = gtk4::Button::with_label("All servers");
    all_servers.add_css_class("ghost");
    let app_servers = app.clone();
    all_servers.connect_clicked(move |_| {
        app_servers.show_tab("servers");
    });
    jump_header.append(&all_servers);
    column.append(&jump_header);

    let below = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .hexpand(true)
        .build();
    column.append(&below);
    app.state.borrow_mut().home_below_box = Some(below);

    refresh(app);
    outer.upcast()
}
