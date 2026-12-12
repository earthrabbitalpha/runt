// SPDX-License-Identifier: GPL-3.0-or-later
//! Settings page: session configuration, save defaults / reset.

use gtk4::prelude::*;

use crate::state::App;
use crate::widgets;

/// Caption + entry + Apply row. `apply` stores the trimmed value and
/// returns what should be shown back in the entry.
fn labeled_entry(
    app: &App,
    caption_label: gtk4::Label,
    initial: &str,
    apply: impl Fn(&App, String) -> String + 'static,
    parent: &gtk4::Box,
) -> gtk4::Entry {
    parent.append(&caption_label);
    let row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    let entry = gtk4::Entry::builder().text(initial).hexpand(true).build();
    row.append(&entry);
    let apply_button = gtk4::Button::with_label("Apply");
    row.append(&apply_button);
    parent.append(&row);

    let app_apply = app.clone();
    let entry_apply = entry.clone();
    apply_button.connect_clicked(move |_| {
        let value = entry_apply.text().to_string();
        let stored = apply(&app_apply, value);
        if entry_apply.text() != stored.as_str() {
            entry_apply.set_text(&stored);
        }
    });
    entry
}

pub fn build(app: &App) -> gtk4::Widget {
    let (outer, content) = widgets::page_scaffold(
        "Settings (this session)",
        "Session configuration \u{2014} changes apply to the next action and are not saved unless you ask.",
    );

    // General card.
    let general = widgets::card();
    general.append(&widgets::card_title("General"));
    widgets::install_dir_block(app, &general);
    widgets::main_option_switches(app, &general);
    content.append(&general);

    // Roblox & Rosemary card.
    let card = widgets::card();
    card.append(&widgets::card_title("Roblox & Rosemary"));

    let (roblox_hint_text, roblox_version, rosemary_version, rosemary_ref) = {
        let cfg = &app.state.borrow().cfg;
        let hint = if cfg.roblox_version_explicit {
            cfg.roblox_version.clone()
        } else {
            format!("latest (vanilla), {} (executors)", cfg.roblox_version)
        };
        (
            format!("Roblox version \u{00b7} {hint}"),
            cfg.roblox_version.clone(),
            cfg.rosemary_version.clone(),
            cfg.rosemary_ref.clone(),
        )
    };
    let roblox_caption = widgets::field_label(&roblox_hint_text);
    app.state.borrow_mut().roblox_hint_label = Some(roblox_caption.clone());
    let roblox_entry = labeled_entry(
        app,
        roblox_caption,
        &roblox_version,
        |app, value| {
            let version = value.trim().to_string();
            if version.is_empty() {
                return app.state.borrow().cfg.roblox_version.clone();
            }
            let stored = {
                let mut state = app.state.borrow_mut();
                state.cfg.set_roblox_version(&version);
                state.cfg.roblox_version_explicit = true;
                state.cfg.roblox_version.clone()
            };
            if let Some(label) = &app.state.borrow().roblox_hint_label {
                label.set_text(&format!("Roblox version \u{00b7} {stored}"));
            }
            stored
        },
        &card,
    );
    app.state.borrow_mut().roblox_version_entry = Some(roblox_entry);
    card.append(&widgets::muted_label(
        "'latest' = live production client; empty = the pinned executor build.",
    ));

    let rosemary_entry = labeled_entry(
        app,
        widgets::field_label("Rosemary stock version"),
        &rosemary_version,
        |app, value| {
            let version = value.trim().to_string();
            if version.is_empty() {
                return app.state.borrow().cfg.rosemary_version.clone();
            }
            let mut state = app.state.borrow_mut();
            state.cfg.set_rosemary_version(&version);
            state.cfg.rosemary_version.clone()
        },
        &card,
    );
    app.state.borrow_mut().rosemary_version_entry = Some(rosemary_entry);

    let ref_entry = labeled_entry(
        app,
        widgets::field_label("Rosemary build ref"),
        &rosemary_ref,
        |app, value| {
            let value = value.trim().to_string();
            app.state.borrow_mut().cfg.rosemary_ref = value.clone();
            value
        },
        &card,
    );
    app.state.borrow_mut().rosemary_ref_entry = Some(ref_entry);

    widgets::rosemary_option_switches(app, &card);
    content.append(&card);

    // Save / reset row.
    let actions = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .margin_top(6)
        .build();
    let save =
        crate::icons::labeled_button("Save as defaults", "check", crate::icons::ON_ACCENT, 16);
    save.add_css_class("accent");
    save.set_size_request(180, 38);
    actions.append(&save);
    let reset = gtk4::Button::with_label("Reset session settings");
    actions.append(&reset);
    content.append(&actions);
    content.append(&widgets::muted_label(
        "Saved defaults go to config.toml in the install directory \
         (precedence: defaults < config file < environment).",
    ));

    let app_save = app.clone();
    save.connect_clicked(move |_| {
        let (dir, settings) = {
            let state = app_save.state.borrow();
            (
                state.cfg.install_dir.clone(),
                runt_core::config::file_from(&state.cfg),
            )
        };
        match runt_core::config::save_file(&dir, &settings) {
            Ok(()) => {
                let path = runt_core::config::file_path(&dir);
                app_save.log_local(&format!("\u{2713} Saved defaults to {path}"));
            }
            Err(err) => {
                app_save.log_local(&format!("! Could not save settings: {err:#}"));
            }
        }
    });

    let app_reset = app.clone();
    reset.connect_clicked(move |_| match runt_core::config::Config::from_env() {
        Ok(cfg) => {
            {
                let mut state = app_reset.state.borrow_mut();
                state.cfg = cfg;
            }
            app_reset.state.borrow_mut().refresh_mirrored();
            app_reset.log_local("\u{2713} Session settings reset.");
        }
        Err(err) => {
            app_reset.log_local(&format!("! Could not reset settings: {err:#}"));
        }
    });

    outer.upcast()
}
