// SPDX-License-Identifier: GPL-3.0-or-later
//! Launch page: installed targets with Launch / Diagnostic actions.

use gtk4::prelude::*;

use crate::state::App;
use crate::widgets;

/// Prefix whose server the watch thread should monitor for a target: the
/// per-executor prefix recorded on the target when one exists, else the
/// base prefix.
fn target_prefix(cfg: &runt_core::config::Config, target: &runt_core::launch::Target) -> String {
    if !target.prefix.is_empty() {
        target.prefix.clone()
    } else {
        cfg.prefix_dir.clone()
    }
}

fn target_row(app: &App, target: &runt_core::launch::Target) -> gtk4::ListBoxRow {
    let row = gtk4::ListBoxRow::new();
    row.set_selectable(false);
    row.set_activatable(false);
    let inner = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(4)
        .margin_end(4)
        .hexpand(true)
        .build();
    let (mark, tile_class) = if target.bundle == "RobloxVanilla.app" {
        (crate::style::vanilla_image(20), "executor-tile-vanilla")
    } else {
        (crate::style::opiumware_image(20), "executor-tile-dark")
    };
    let mark_tile = widgets::icon_tile(&mark, 28, tile_class);
    inner.append(&mark_tile);

    let labels = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();
    let display = gtk4::Label::builder()
        .label(&target.display())
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .build();
    display.add_css_class("title-4");
    labels.append(&display);
    labels.append(&widgets::muted_label(&target.canonical_name()));
    inner.append(&labels);

    let launch = gtk4::Button::with_label("Launch");
    launch.set_valign(gtk4::Align::Center);
    app.register_sensitive(&launch);
    let app_launch = app.clone();
    let target_launch = target.clone();
    launch.connect_clicked(move |_| {
        let cfg = app_launch.cfg_snapshot();
        if app_launch.state.borrow().server_watch_enabled {
            let executor = if target_launch.name.contains("vanilla") {
                "vanilla"
            } else {
                "opiumware"
            };
            app_launch.start_server_watch(
                cfg.clone(),
                target_prefix(&cfg, &target_launch),
                Some(executor.to_string()),
            );
        }
        let target = target_launch.clone();
        app_launch.spawn_result("Launch", move |gui| {
            runt_core::launch::run_target(&cfg, &target, false, gui)
        });
    });
    inner.append(&launch);

    let diagnostic = gtk4::Button::with_label("Diagnostic launch");
    diagnostic.set_valign(gtk4::Align::Center);
    app.register_sensitive(&diagnostic);
    let app_diag = app.clone();
    let name = target.canonical_name();
    let target_diag = target.clone();
    diagnostic.connect_clicked(move |_| {
        let cfg = app_diag.cfg_snapshot();
        if app_diag.state.borrow().server_watch_enabled {
            let executor = if target_diag.name.contains("vanilla") {
                "vanilla"
            } else {
                "opiumware"
            };
            app_diag.start_server_watch(
                cfg.clone(),
                target_prefix(&cfg, &target_diag),
                Some(executor.to_string()),
            );
        }
        let name = name.clone();
        app_diag.spawn_result("Diagnostic launch", move |gui| {
            runt_core::launch::run_diagnostic(&cfg, &name, false, gui)
        });
    });
    inner.append(&diagnostic);

    row.set_child(Some(&inner));
    row
}

fn rebuild(app: &App, list: &gtk4::ListBox, card: &gtk4::Box) {
    list.remove_all();
    let targets = app.state.borrow().launch_targets.clone();
    if targets.is_empty() {
        let row = gtk4::ListBoxRow::new();
        row.set_selectable(false);
        row.set_activatable(false);
        row.set_child(Some(&widgets::muted_label(
            "Nothing installed yet. Run Install first.",
        )));
        list.append(&row);
        card.set_visible(true);
        return;
    }
    for target in &targets {
        list.append(&target_row(app, target));
    }
}

pub fn build(app: &App) -> gtk4::Widget {
    let (outer, content) = widgets::page_scaffold("Launch", "Start an installed Roblox target.");

    let header_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .build();
    let spacer = gtk4::Box::builder().hexpand(true).build();
    header_row.append(&spacer);
    let refresh = crate::icons::labeled_button("Refresh", "refresh-ccw", crate::icons::BRIGHT, 16);
    header_row.append(&refresh);
    content.append(&header_row);

    let card = widgets::card();
    let list = gtk4::ListBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .hexpand(true)
        .build();
    list.add_css_class("row-list");
    card.append(&list);
    content.append(&card);
    app.state.borrow_mut().launch_list = Some(list.clone());
    rebuild(app, &list, &card);

    let app_refresh = app.clone();
    let card_refresh = card.clone();
    refresh.connect_clicked(move |_| {
        let cfg = app_refresh.state.borrow().cfg.clone();
        app_refresh.state.borrow_mut().launch_targets = runt_core::launch::installed(&cfg);
        if let Some(list) = &app_refresh.state.borrow().launch_list {
            rebuild(&app_refresh, list, &card_refresh);
        }
    });

    outer.upcast()
}
