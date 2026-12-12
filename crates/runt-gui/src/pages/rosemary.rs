// SPDX-License-Identifier: GPL-3.0-or-later
//! Rosemary page: build patched, download stock, inspect status.

use std::path::{Path, PathBuf};

use gtk4::prelude::*;
use runt_core::config::Config;
use runt_core::ui::Ui;

use crate::backend::GuiUi;
use crate::state::App;
use crate::widgets;

fn make_tempdir(parent: &Path, prefix: &str) -> std::io::Result<PathBuf> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    for attempt in 0..100u32 {
        let candidate = parent.join(format!("{prefix}{}-{nanos}-{attempt}", std::process::id()));
        match std::fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "could not allocate a temporary directory",
    ))
}

fn download_stock_rosemary(cfg: &Config, gui: &GuiUi) -> anyhow::Result<()> {
    let install_dir = PathBuf::from(&cfg.install_dir);
    std::fs::create_dir_all(&install_dir)?;
    let temp_dir = make_tempdir(&install_dir, ".tmp.")?;
    let temp = temp_dir.display().to_string();
    let result = gui.step("Downloading stock Rosemary", &mut || {
        runt_core::rosemary::download(cfg, &temp)
    });
    let _ = std::fs::remove_dir_all(&temp_dir);
    result
}

fn action_card(title: &str, description: &str, icon_name: &str) -> gtk4::Box {
    let card = widgets::card();
    card.set_hexpand(true);
    let head = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    let icon = crate::icons::icon_image(icon_name, crate::icons::ACTIVE, 20);
    let tile = widgets::icon_tile(&icon, 32, "header-tile");
    head.append(&tile);
    let heading = gtk4::Label::builder()
        .label(title)
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .valign(gtk4::Align::Center)
        .build();
    heading.add_css_class("title-3");
    head.append(&heading);
    card.append(&head);
    card.append(&widgets::muted_label(description));
    card
}

pub fn build(app: &App) -> gtk4::Widget {
    let (outer, content) = widgets::page_scaffold(
        "Rosemary",
        "Build, download and inspect the macOS compatibility runtime.",
    );

    let row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .build();

    let build_card = action_card(
        "Build patched",
        "Compile Rosemary from source with the Runt patches.",
        "cpu",
    );
    let build_button = gtk4::Button::with_label("Build patched Rosemary");
    build_card.append(&build_button);
    row.append(&build_card);

    let download_card = action_card(
        "Download stock",
        "Fetch the upstream Rosemary AppImage build.",
        "download",
    );
    let download_button = gtk4::Button::with_label("Download stock Rosemary");
    download_card.append(&download_button);
    row.append(&download_card);

    let status_card = action_card(
        "Status",
        "See which Rosemary builds are available locally.",
        "activity",
    );
    let refresh_button =
        crate::icons::labeled_button("Refresh status", "refresh-ccw", crate::icons::BRIGHT, 16);
    status_card.append(&refresh_button);
    row.append(&status_card);

    content.append(&row);

    let status_box = widgets::card();
    status_box.append(&widgets::card_title("Status"));
    let status_label = gtk4::Label::builder()
        .label("Press \"Refresh status\" to see which Rosemary builds are available.")
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .wrap(true)
        .selectable(true)
        .build();
    status_label.add_css_class("mono");
    status_label.add_css_class("muted");
    status_box.append(&status_label);
    content.append(&status_box);
    app.state.borrow_mut().rosemary_status_label = Some(status_label.clone());

    app.register_sensitive(&build_button);
    app.register_sensitive(&download_button);

    let app_build = app.clone();
    build_button.connect_clicked(move |_| {
        let mut cfg = app_build.cfg_snapshot();
        cfg.build_rosemary = true;
        app_build.spawn_result("Build Rosemary", move |gui| {
            runt_core::rosemary::build(&cfg, gui)?;
            Ok(())
        });
    });

    let app_download = app.clone();
    download_button.connect_clicked(move |_| {
        let mut cfg = app_download.cfg_snapshot();
        cfg.update_rosemary = true;
        app_download.spawn_result("Download Rosemary", move |gui| {
            download_stock_rosemary(&cfg, gui)
        });
    });

    let app_status = app.clone();
    refresh_button.connect_clicked(move |_| {
        let cfg = app_status.state.borrow().cfg.clone();
        let text = crate::pages::diagnostics::build_rosemary_status(&cfg);
        let mut state = app_status.state.borrow_mut();
        state.rosemary_status_text = text.clone();
        if let Some(label) = &state.rosemary_status_label {
            label.set_text(&text);
        }
    });

    outer.upcast()
}
