// SPDX-License-Identifier: GPL-3.0-or-later
//! FastFlags page: persistent client flags saved once and applied to
//! every installed prefix at launch time.

use gtk4::prelude::*;

use crate::state::App;
use crate::widgets;

const FPS_KEY: &str = "DFIntTaskSchedulerTargetFps";

/// Save the state's current flag map through core. GTK thread only.
fn save_state_flags(app: &App) -> anyhow::Result<()> {
    let (cfg, flags) = {
        let state = app.state.borrow();
        (state.cfg.clone(), state.fastflags.clone())
    };
    runt_core::fastflags::save_flags(&cfg, &flags)
}

/// Insert/replace one flag in state and persist it, logging failures.
fn store_flag(app: &App, key: &str, value: runt_core::fastflags::FlagValue) {
    app.state
        .borrow_mut()
        .fastflags
        .insert(key.to_string(), value);
    if let Err(err) = save_state_flags(app) {
        app.log_local(&format!("x Could not save FastFlags: {err:#}"));
    }
}

/// Entry edit handler: infer the typed value and persist it immediately.
/// Guarded with `try_borrow_mut` like the other pages so programmatic
/// text syncs (which already come from state) do not re-enter.
fn apply_entry_edit(app: &App, key: &str, text: &str) {
    if app.state.try_borrow_mut().is_err() {
        return;
    }
    let value = runt_core::fastflags::infer_value(text);
    store_flag(app, key, value);
}

fn flag_row(app: &App, key: &str, value: &runt_core::fastflags::FlagValue) -> gtk4::ListBoxRow {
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

    let key_label = gtk4::Label::builder()
        .label(key)
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .width_request(280)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .selectable(true)
        .build();
    key_label.add_css_class("mono");
    inner.append(&key_label);

    let entry = gtk4::Entry::builder()
        .text(&runt_core::fastflags::value_to_string(value))
        .hexpand(true)
        .build();
    entry.add_css_class("mono");
    app.register_sensitive(&entry);
    inner.append(&entry);

    let app_entry = app.clone();
    let key_entry = key.to_string();
    entry.connect_activate(move |entry| {
        let text = entry.text().to_string();
        apply_entry_edit(&app_entry, &key_entry, &text);
    });
    let app_changed = app.clone();
    let key_changed = key.to_string();
    entry.connect_changed(move |entry| {
        // Skip while state is borrowed (row rebuilds syncing entry texts
        // programmatically): the value already comes from state there.
        if app_changed.state.try_borrow_mut().is_err() {
            return;
        }
        let text = entry.text().to_string();
        apply_entry_edit(&app_changed, &key_changed, &text);
    });

    let delete = gtk4::Button::with_label("Delete");
    app.register_sensitive(&delete);
    let app_delete = app.clone();
    let key_delete = key.to_string();
    delete.connect_clicked(move |_| {
        app_delete.state.borrow_mut().fastflags.remove(&key_delete);
        match save_state_flags(&app_delete) {
            Ok(()) => {
                app_delete.log_local(&format!("\u{2713} Removed FastFlag {key_delete}"));
                refresh_fastflags(&app_delete);
            }
            Err(err) => app_delete.log_local(&format!("x Could not remove the FastFlag: {err:#}")),
        }
    });
    inner.append(&delete);

    row.set_child(Some(&inner));
    row
}

/// Rebuild the flags list from the FastFlags map reloaded out of state.
pub fn refresh_fastflags(app: &App) {
    let Some(list) = app.state.borrow().fastflags_list.clone() else {
        return;
    };
    list.remove_all();
    let flags = app.state.borrow().fastflags.clone();
    if flags.is_empty() {
        let row = gtk4::ListBoxRow::new();
        row.set_selectable(false);
        row.set_activatable(false);
        row.set_child(Some(&widgets::muted_label(
            "No flags yet. Add one below or pick a preset above.",
        )));
        list.append(&row);
        return;
    }
    for (key, value) in &flags {
        list.append(&flag_row(app, key, value));
    }
}

pub fn build(app: &App) -> gtk4::Widget {
    let (outer, content) = widgets::page_scaffold(
        "FastFlags",
        "Persistent client flags, applied at every launch to every installed prefix.",
    );

    let flags_path = {
        let state = app.state.borrow();
        runt_core::fastflags::flags_path(&state.cfg)
    };
    let intro = widgets::card();
    intro.append(&widgets::card_title("How FastFlags work"));
    intro.append(&widgets::wrap_label(&format!(
        "Flags are saved to {flags_path} and applied at every launch to \
         every installed prefix, in both bundle locations (the pristine \
         RobloxVanilla.app and the executor's Roblox.app). They survive \
         reinstalls \u{2014} edit or delete them here any time. Values are \
         inferred while you type: true/false as booleans, numbers as \
         numbers, everything else as text."
    )));
    content.append(&intro);

    // Presets.
    let presets = widgets::card();
    presets.append(&widgets::card_title("Presets"));
    presets.append(&widgets::muted_label(
        "One tap sets DFIntTaskSchedulerTargetFps, the well-known frame-rate target flag.",
    ));
    let preset_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    for (label, fps) in [
        ("Unlock FPS \u{00b7} 240", 240),
        ("Unlock FPS \u{00b7} 144", 144),
        ("FPS target 60", 60),
    ] {
        let button = gtk4::Button::with_label(label);
        app.register_sensitive(&button);
        let app_preset = app.clone();
        button.connect_clicked(move |_| {
            store_flag(
                &app_preset,
                FPS_KEY,
                runt_core::fastflags::FlagValue::Int(fps),
            );
            app_preset.log_local(&format!("\u{2713} {FPS_KEY} = {fps}"));
            refresh_fastflags(&app_preset);
        });
        preset_row.append(&button);
    }
    presets.append(&preset_row);
    content.append(&presets);

    // Flags list.
    let flags_card = widgets::card();
    flags_card.append(&widgets::card_title("Flags"));
    let list = gtk4::ListBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .hexpand(true)
        .build();
    list.add_css_class("row-list");
    flags_card.append(&list);
    app.state.borrow_mut().fastflags_list = Some(list);
    flags_card.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    let apply_now = gtk4::Button::with_label("Apply now to installed prefixes");
    apply_now.set_halign(gtk4::Align::Start);
    app.register_sensitive(&apply_now);
    flags_card.append(&apply_now);
    content.append(&flags_card);

    let app_apply = app.clone();
    apply_now.connect_clicked(move |_| {
        let cfg = app_apply.cfg_snapshot();
        app_apply.spawn_result("Apply FastFlags", move |gui| {
            let instances = runt_core::instances::load_instances(&cfg);
            if instances.is_empty() {
                gui.info("No instances found \u{2014} nothing to apply FastFlags to.");
                return Ok(());
            }
            let mut applied = 0usize;
            let mut failed = 0usize;
            for instance in &instances {
                gui.info(&format!(
                    "Applying FastFlags to {} ({})",
                    instance.name, instance.prefix_dir
                ));
                match runt_core::fastflags::apply_to_prefix(&cfg, &instance.prefix_dir) {
                    Ok(()) => applied += 1,
                    Err(err) => {
                        failed += 1;
                        gui.error(&format!(
                            "Could not apply FastFlags to {}: {err:#}",
                            instance.name
                        ));
                    }
                }
            }
            if failed == 0 {
                gui.success(&format!("FastFlags applied to {applied} prefix(es)."));
            } else {
                gui.success(&format!(
                    "FastFlags applied to {applied} prefix(es), {failed} failed."
                ));
            }
            gui.refresh_fastflags();
            Ok(())
        });
    });

    // Import / paste JSON.
    let import_card = widgets::card();
    import_card.append(&widgets::card_title("Import / paste JSON"));
    import_card.append(&widgets::muted_label(
        "Paste a JSON object, e.g. {\"DFIntTaskSchedulerTargetFps\": 240}",
    ));
    let import_buffer = gtk4::TextBuffer::new(None);
    let import_view = gtk4::TextView::builder()
        .buffer(&import_buffer)
        .wrap_mode(gtk4::WrapMode::WordChar)
        .hexpand(true)
        .build();
    import_view.add_css_class("mono");
    app.register_sensitive(&import_view);
    let import_scroll = gtk4::ScrolledWindow::builder()
        .child(&import_view)
        .hexpand(true)
        .height_request(110)
        .build();
    import_scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
    import_card.append(&import_scroll);

    let import_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    let load_json = gtk4::Button::with_label("Load current JSON");
    app.register_sensitive(&load_json);
    import_row.append(&load_json);
    let import_json = gtk4::Button::with_label("Import JSON (merge)");
    import_json.add_css_class("accent");
    app.register_sensitive(&import_json);
    import_row.append(&import_json);
    let clear_box = gtk4::Button::with_label("Clear box");
    app.register_sensitive(&clear_box);
    import_row.append(&clear_box);
    import_card.append(&import_row);
    content.append(&import_card);

    let app_load_json = app.clone();
    let buffer_load = import_buffer.clone();
    load_json.connect_clicked(move |_| {
        let cfg = app_load_json.cfg_snapshot();
        let flags = runt_core::fastflags::load_flags(&cfg);
        let text = serde_json::to_string_pretty(&flags).unwrap_or_else(|_| "{}".to_string());
        buffer_load.set_text(&text);
    });

    let app_import = app.clone();
    let buffer_import = import_buffer.clone();
    import_json.connect_clicked(move |_| {
        let text = {
            let start = buffer_import.start_iter();
            let end = buffer_import.end_iter();
            buffer_import.text(&start, &end, false).to_string()
        };
        let parsed: serde_json::Map<String, serde_json::Value> = match serde_json::from_str(&text) {
            Ok(map) => map,
            Err(err) => {
                app_import.log_local(&format!("x Invalid JSON: {err}"));
                return;
            }
        };
        let cfg = app_import.cfg_snapshot();
        let mut flags = runt_core::fastflags::load_flags(&cfg);
        let mut imported = 0usize;
        let mut skipped = 0usize;
        for (key, value) in parsed {
            match value {
                serde_json::Value::Bool(b) => {
                    flags.insert(key, runt_core::fastflags::FlagValue::Bool(b));
                    imported += 1;
                }
                serde_json::Value::Number(number) => {
                    if let Some(i) = number.as_i64() {
                        flags.insert(key, runt_core::fastflags::FlagValue::Int(i));
                        imported += 1;
                    } else if let Some(f) = number.as_f64().filter(|f| f.is_finite()) {
                        flags.insert(key, runt_core::fastflags::FlagValue::Float(f));
                        imported += 1;
                    } else {
                        skipped += 1;
                    }
                }
                serde_json::Value::String(s) => {
                    flags.insert(key, runt_core::fastflags::FlagValue::Str(s));
                    imported += 1;
                }
                _ => skipped += 1,
            }
        }
        match runt_core::fastflags::save_flags(&cfg, &flags) {
            Ok(()) => {
                app_import.reload_fastflags();
                refresh_fastflags(&app_import);
                app_import.log_local(&format!(
                    "\u{2713} Imported {imported} flags ({skipped} skipped) \u{2014} \
                     applies at next launch; use Apply now to push to installed prefixes"
                ));
            }
            Err(err) => app_import.log_local(&format!("x Could not save FastFlags: {err:#}")),
        }
    });

    let buffer_clear = import_buffer.clone();
    clear_box.connect_clicked(move |_| {
        buffer_clear.set_text("");
    });

    // Add.
    let add_card = widgets::card();
    add_card.append(&widgets::card_title("Add a flag"));
    let add_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    let key_entry = gtk4::Entry::builder()
        .placeholder_text("DFInt\u{2026} flag key")
        .hexpand(true)
        .build();
    app.register_sensitive(&key_entry);
    add_row.append(&key_entry);
    let value_entry = gtk4::Entry::builder()
        .placeholder_text("true, 240, or text")
        .hexpand(true)
        .build();
    app.register_sensitive(&value_entry);
    add_row.append(&value_entry);
    let add_button = crate::icons::labeled_button("Add", "plus", crate::icons::ON_ACCENT, 16);
    add_button.add_css_class("accent");
    app.register_sensitive(&add_button);
    add_row.append(&add_button);
    add_card.append(&add_row);
    content.append(&add_card);

    let app_add = app.clone();
    let key_add = key_entry.clone();
    let value_add = value_entry.clone();
    add_button.connect_clicked(move |_| {
        let key = key_add.text().to_string();
        let key = key.trim().to_string();
        if key.is_empty() {
            app_add.log_local("! Enter a flag key first.");
            return;
        }
        let value = runt_core::fastflags::infer_value(&value_add.text());
        let shown = runt_core::fastflags::value_to_string(&value);
        store_flag(&app_add, &key, value);
        app_add.log_local(&format!("\u{2713} Added {key} = {shown}"));
        key_add.set_text("");
        value_add.set_text("");
        refresh_fastflags(&app_add);
    });

    refresh_fastflags(app);

    outer.upcast()
}
