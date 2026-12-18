// SPDX-License-Identifier: GPL-3.0-or-later
//! Instances page: isolated install instances (one Rosemary prefix, one
//! Roblox copy and one Opiumware library each), plus Roblox version
//! pinning/rollback over the shared download cache.

use gtk4::prelude::*;
use runt_core::config::Config;
use runt_core::ui::Ui as _;

use crate::state::App;
use crate::widgets;

fn dylib_filter() -> gtk4::FileFilter {
    let filter = gtk4::FileFilter::new();
    filter.add_pattern("*.dylib");
    filter
}

/// Open a native file picker limited to `.dylib` libraries and hand the
/// chosen host path to `on_pick` on the GTK thread.
fn pick_dylib(app: &App, title: &str, on_pick: impl FnOnce(String) + 'static) {
    let dialog = gtk4::FileDialog::builder().title(title).build();
    dialog.set_default_filter(Some(&dylib_filter()));
    let parent: gtk4::Window = app.window.clone().upcast();
    dialog.open(
        Some(&parent),
        None::<&gtk4::gio::Cancellable>,
        move |result| {
            if let Ok(file) = result {
                if let Some(path) = file.path() {
                    on_pick(path.display().to_string());
                }
            }
        },
    );
}

/// The installed launch target belonging to an instance, if its launcher
/// exists. The default instances keep their historical launcher names;
/// custom instances are looked up by `runt-<id>`.
fn matching_target(
    cfg: &Config,
    instance: &runt_core::instances::Instance,
) -> Option<runt_core::launch::Target> {
    let wanted = match instance.id.as_str() {
        "vanilla" => "runt-roblox-vanilla".to_string(),
        "opiumware" => "runt-roblox".to_string(),
        id => format!("runt-{id}"),
    };
    runt_core::launch::installed(cfg)
        .into_iter()
        .find(|target| target.name == wanted)
}

fn instance_row(
    app: &App,
    cfg: &Config,
    instance: &runt_core::instances::Instance,
) -> gtk4::ListBoxRow {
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

    let (mark, tile_class) = if instance.executor == "vanilla" {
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
    let name = gtk4::Label::builder()
        .label(&instance.name)
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .hexpand(true)
        .build();
    name.add_css_class("title-4");
    labels.append(&name);
    labels.append(&widgets::muted_label(&instance.executor));
    match &instance.account {
        Some(username) => {
            labels.append(&widgets::wrap_label(&format!("Account: @{username}")));
        }
        None => {
            labels.append(&widgets::muted_label(
                "Account: not detected \u{2014} sign in to Roblox in this prefix, \
                 launch once, then Refresh accounts",
            ));
        }
    }
    let prefix_label = widgets::muted_label(&format!("Prefix: {}", instance.prefix_dir));
    prefix_label.add_css_class("mono");
    labels.append(&prefix_label);
    let lib_line = match &instance.opiumware_lib {
        Some(path) => format!("Opiumware lib: {path}"),
        None => "Opiumware lib: default download".to_string(),
    };
    labels.append(&widgets::muted_label(&lib_line));
    inner.append(&labels);

    let buttons = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .valign(gtk4::Align::Center)
        .build();

    let install = gtk4::Button::with_label("Install");
    app.register_sensitive(&install);
    let app_install = app.clone();
    let instance_install = instance.clone();
    install.connect_clicked(move |_| {
        let cfg = app_install.cfg_snapshot();
        crate::backend::spawn_instance_install(&app_install, cfg, instance_install.clone());
    });
    buttons.append(&install);

    match matching_target(cfg, instance) {
        Some(target) => {
            let launch = gtk4::Button::with_label("Launch");
            app.register_sensitive(&launch);
            let app_launch = app.clone();
            let prefix = if !instance.prefix_dir.is_empty() {
                instance.prefix_dir.clone()
            } else if !target.prefix.is_empty() {
                target.prefix.clone()
            } else {
                target_prefix_fallback(app)
            };
            let executor = instance.executor.clone();
            launch.connect_clicked(move |_| {
                let cfg = app_launch.cfg_snapshot();
                if app_launch.state.borrow().server_watch_enabled {
                    app_launch.start_server_watch(
                        cfg.clone(),
                        prefix.clone(),
                        Some(executor.clone()),
                    );
                }
                crate::backend::spawn_launch_with_args(
                    &app_launch,
                    cfg,
                    target.clone(),
                    Vec::new(),
                );
            });
            buttons.append(&launch);
        }
        None => {
            // Not registered as sensitive: the busy toggle must not
            // re-enable a launcher that does not exist.
            let launch = gtk4::Button::with_label("Not installed");
            launch.set_sensitive(false);
            launch.set_tooltip_text(Some("Install this instance first"));
            buttons.append(&launch);
        }
    }

    let open_folder = gtk4::Button::with_label("Open folder");
    app.register_sensitive(&open_folder);
    let app_open = app.clone();
    let prefix_open = instance.prefix_dir.clone();
    open_folder.connect_clicked(move |_| {
        if let Err(err) = std::process::Command::new("xdg-open")
            .arg(&prefix_open)
            .spawn()
        {
            app_open.log_local(&format!("x Failed to open folder: {err}"));
        }
    });
    buttons.append(&open_folder);

    let set_lib = gtk4::Button::with_label("Set lib\u{2026}");
    app.register_sensitive(&set_lib);
    let app_lib = app.clone();
    let id_lib = instance.id.clone();
    set_lib.connect_clicked(move |_| {
        let app_pick = app_lib.clone();
        let id_pick = id_lib.clone();
        pick_dylib(&app_lib, "Choose Opiumware library", move |path| {
            let cfg = app_pick.state.borrow().cfg.clone();
            let mut instances = runt_core::instances::load_instances(&cfg);
            match instances.iter_mut().find(|inst| inst.id == id_pick) {
                Some(inst) => inst.opiumware_lib = Some(path.clone()),
                None => {
                    app_pick.log_local(&format!(
                        "x Instance {id_pick} disappeared before the library could be saved."
                    ));
                    return;
                }
            }
            match runt_core::instances::save_instances(&cfg, &instances) {
                Ok(()) => {
                    app_pick.log_local(&format!("\u{2713} Opiumware lib set to {path}"));
                    app_pick.reload_instances();
                    refresh_instances(&app_pick);
                }
                Err(err) => {
                    app_pick.log_local(&format!("x Could not save the Opiumware library: {err:#}"))
                }
            }
        });
    });
    buttons.append(&set_lib);

    let delete = gtk4::Button::with_label("Delete");
    if instance.id == "vanilla" || instance.id == "opiumware" {
        // Default instances cannot be deleted (and the busy toggle must
        // not re-enable the button), so it is never registered sensitive.
        delete.set_sensitive(false);
        delete.set_tooltip_text(Some("Default instances cannot be deleted"));
    } else {
        delete.add_css_class("destructive-action");
        app.register_sensitive(&delete);
        let app_delete = app.clone();
        let id_delete = instance.id.clone();
        let name_delete = instance.name.clone();
        delete.connect_clicked(move |_| {
            if app_delete.is_busy() {
                return;
            }
            let cfg = app_delete.cfg_snapshot();
            let id = id_delete.clone();
            let name = name_delete.clone();
            app_delete.state.borrow_mut().busy_label = "Delete instance".to_string();
            app_delete.spawn_worker(move |gui| {
                if !gui.confirm(&format!(
                    "Delete instance {name}? Its isolated prefix, Roblox copy and \
                     launchers will be removed. This cannot be undone."
                )) {
                    gui.info("Instance delete cancelled.");
                    return;
                }
                match runt_core::instances::delete_instance(&cfg, &id) {
                    Ok(()) => {
                        gui.success(&format!("Deleted instance {name}."));
                        gui.refresh_instances();
                    }
                    Err(err) => gui.error(&format!("Failed to delete instance {name}: {err:#}")),
                }
            });
        });
    }
    buttons.append(&delete);

    inner.append(&buttons);
    row.set_child(Some(&inner));
    row
}

fn target_prefix_fallback(app: &App) -> String {
    app.state.borrow().cfg.prefix_dir.clone()
}

/// Rebuild the instance list and the version-pinning card from app state.
/// The registry itself is reloaded by the callers (or the
/// `RefreshInstances` event) before this runs.
pub fn refresh_instances(app: &App) {
    let Some(list) = app.state.borrow().instances_list.clone() else {
        return;
    };
    list.remove_all();
    let cfg = app.state.borrow().cfg.clone();
    let instances = app.state.borrow().instances.clone();
    if instances.is_empty() {
        let row = gtk4::ListBoxRow::new();
        row.set_selectable(false);
        row.set_activatable(false);
        row.set_child(Some(&widgets::muted_label(
            "No instances yet. Create one below, then install it.",
        )));
        list.append(&row);
    } else {
        for instance in &instances {
            list.append(&instance_row(app, &cfg, instance));
        }
    }
    refresh_versions(app);
}

fn pin_for(cfg: &Config, upload: &str, version: &str) -> runt_core::versions::Pin {
    runt_core::versions::Pin {
        upload: upload.to_string(),
        version: version.to_string(),
        sha256: if upload == cfg.roblox_version {
            cfg.roblox_sha.clone()
        } else {
            String::new()
        },
        pinned_at: runt_core::versions::now_rfc3339_utc(),
    }
}

fn save_pin_and_log(app: &App, cfg: &Config, pin: &runt_core::versions::Pin) {
    match runt_core::versions::save_pin(cfg, pin) {
        Ok(()) => {
            app.log_local(&format!(
                "\u{2713} Pinned Roblox version {} ({})",
                pin.upload, pin.version
            ));
            refresh_versions(app);
        }
        Err(err) => app.log_local(&format!("x Could not pin the Roblox version: {err:#}")),
    }
}

fn cached_row(
    app: &App,
    cfg: &Config,
    entry: &runt_core::versions::CacheEntry,
) -> gtk4::ListBoxRow {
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
    let labels = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();
    let upload = gtk4::Label::builder()
        .label(&entry.upload)
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .build();
    upload.add_css_class("mono");
    labels.append(&upload);
    labels.append(&widgets::muted_label(&entry.path));
    inner.append(&labels);

    let pin_button = gtk4::Button::with_label("Pin");
    app.register_sensitive(&pin_button);
    let app_pin = app.clone();
    let cfg_pin = cfg.clone();
    let upload_pin = entry.upload.clone();
    pin_button.connect_clicked(move |_| {
        let pin = pin_for(&cfg_pin, &upload_pin, &upload_pin);
        save_pin_and_log(&app_pin, &cfg_pin, &pin);
    });
    inner.append(&pin_button);

    let rollback = gtk4::Button::with_label("Rollback");
    app.register_sensitive(&rollback);
    let app_roll = app.clone();
    let upload_roll = entry.upload.clone();
    rollback.connect_clicked(move |_| {
        let mut cfg = app_roll.cfg_snapshot();
        cfg.set_roblox_version(&upload_roll);
        cfg.roblox_version_explicit = true;
        cfg.executors = vec!["opiumware".to_string()];
        let upload = upload_roll.clone();
        app_roll.spawn_result("Rollback Roblox version", move |gui| {
            let instances = runt_core::instances::load_instances(&cfg);
            let Some(instance) = runt_core::instances::instance_by_id(&instances, "opiumware")
            else {
                anyhow::bail!("the default Opiumware instance was not found");
            };
            runt_core::installer::install_instance(&cfg, instance, gui)?;
            gui.info(&format!("Rolled back to Roblox {upload}."));
            gui.refresh_instances();
            Ok(())
        });
    });
    inner.append(&rollback);

    row.set_child(Some(&inner));
    row
}

/// Refresh the pin labels, the "pin current" button sensitivity and the
/// cached-version rows from core state on disk.
fn refresh_versions(app: &App) {
    let (pin_label, last_label, pin_current, list) = {
        let state = app.state.borrow();
        (
            state.pin_label.clone(),
            state.last_installed_label.clone(),
            state.pin_current_button.clone(),
            state.cached_versions_list.clone(),
        )
    };
    let Some(((pin_label, last_label), list)) = pin_label.zip(last_label).zip(list) else {
        return;
    };
    let cfg = app.state.borrow().cfg.clone();
    let pin = runt_core::versions::load_pin(&cfg);
    pin_label.set_text(&match &pin {
        Some(pin) => format!(
            "Pinned version: {} ({}) \u{00b7} {}",
            pin.upload, pin.version, pin.pinned_at
        ),
        None => {
            "Pinned version: none \u{2014} installs use the configured Roblox version.".to_string()
        }
    });
    let last = runt_core::versions::load_last_installed(&cfg);
    last_label.set_text(&match &last {
        Some(last) => format!("Last installed: {} ({})", last.upload, last.version),
        None => "Last installed: \u{2014}".to_string(),
    });
    if let Some(button) = pin_current {
        button.set_sensitive(last.is_some() && !app.is_busy());
    }
    list.remove_all();
    let cached = runt_core::versions::list_cached_versions(&cfg);
    if cached.is_empty() {
        let row = gtk4::ListBoxRow::new();
        row.set_selectable(false);
        row.set_activatable(false);
        row.set_child(Some(&widgets::muted_label(
            "No cached Roblox versions yet. They appear here after an install.",
        )));
        list.append(&row);
    } else {
        for entry in &cached {
            list.append(&cached_row(app, &cfg, entry));
        }
    }
}

pub fn build(app: &App) -> gtk4::Widget {
    let (outer, content) = widgets::page_scaffold(
        "Instances",
        "Isolated prefixes, each with its own Roblox copy and Opiumware library.",
    );

    // Intro.
    let intro = widgets::card();
    intro.append(&widgets::card_title("Isolated instances"));
    intro.append(&widgets::wrap_label(
        "Each instance is an isolated Rosemary prefix with its own copy of \
         Roblox and its own Opiumware library. Accounts stay signed in \
         separately in each prefix, so different accounts can run side by \
         side without sharing a session.",
    ));
    intro.append(&widgets::muted_label(
        "The default Vanilla and Opiumware instances cannot be deleted. \
         For your own or authorized games and accounts only \u{2014} running \
         several instances may carry account or terms-of-service risk.",
    ));
    content.append(&intro);

    // Existing instances.
    let list_card = widgets::card();
    let list_header = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    let list_title = widgets::card_title("Instances");
    list_title.set_hexpand(true);
    list_header.append(&list_title);
    let refresh_accounts = gtk4::Button::with_label("Refresh accounts");
    app.register_sensitive(&refresh_accounts);
    list_header.append(&refresh_accounts);
    list_card.append(&list_header);
    let app_refresh_accounts = app.clone();
    refresh_accounts.connect_clicked(move |_| {
        if app_refresh_accounts.is_busy() {
            return;
        }
        let cfg = app_refresh_accounts.cfg_snapshot();
        app_refresh_accounts.state.borrow_mut().busy_label = "Refresh accounts".to_string();
        app_refresh_accounts.spawn_worker(move |gui| {
            let instances = runt_core::instances::load_instances(&cfg);
            for instance in &instances {
                match runt_core::accounts::refresh_instance_account(&cfg, instance) {
                    Some(detected) => {
                        gui.info(&format!("{}: @{}", instance.name, detected.username))
                    }
                    None => gui.info(&format!("{}: not detected", instance.name)),
                }
            }
            gui.refresh_instances();
        });
    });
    let list = gtk4::ListBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .hexpand(true)
        .build();
    list.add_css_class("row-list");
    list_card.append(&list);
    content.append(&list_card);
    app.state.borrow_mut().instances_list = Some(list);

    // Create.
    let create = widgets::card();
    create.append(&widgets::card_title("Create instance"));
    create.append(&widgets::field_label("Name"));
    let name_entry = gtk4::Entry::builder()
        .placeholder_text("e.g. Alt account")
        .hexpand(true)
        .build();
    app.register_sensitive(&name_entry);
    create.append(&name_entry);
    create.append(&widgets::field_label("Executor"));
    let executor_dropdown = gtk4::DropDown::from_strings(&["Opiumware", "Vanilla"]);
    executor_dropdown.set_selected(0);
    app.register_sensitive(&executor_dropdown);
    create.append(&executor_dropdown);
    create.append(&widgets::field_label("Opiumware lib (optional)"));
    let lib_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    let lib_entry = gtk4::Entry::builder()
        .placeholder_text("Default download")
        .hexpand(true)
        .build();
    app.register_sensitive(&lib_entry);
    lib_row.append(&lib_entry);
    let pick_lib =
        crate::icons::labeled_button("Pick\u{2026}", "folder-open", crate::icons::BRIGHT, 16);
    app.register_sensitive(&pick_lib);
    lib_row.append(&pick_lib);
    create.append(&lib_row);

    let create_button =
        crate::icons::labeled_button("Create instance", "plus", crate::icons::ON_ACCENT, 16);
    create_button.add_css_class("accent");
    create_button.set_halign(gtk4::Align::Start);
    create_button.set_size_request(220, 38);
    app.register_sensitive(&create_button);
    create.append(&create_button);
    content.append(&create);

    let app_pick = app.clone();
    let lib_entry_pick = lib_entry.clone();
    pick_lib.connect_clicked(move |_| {
        let entry = lib_entry_pick.clone();
        pick_dylib(&app_pick, "Choose Opiumware library", move |path| {
            entry.set_text(&path);
        });
    });

    let app_create = app.clone();
    let name_create = name_entry.clone();
    let lib_create = lib_entry.clone();
    let dropdown_create = executor_dropdown.clone();
    create_button.connect_clicked(move |_| {
        let name = name_create.text().to_string();
        let name = name.trim();
        if name.is_empty() {
            app_create.log_local("! Give the instance a name first.");
            return;
        }
        let executor = if dropdown_create.selected() == 1 {
            "vanilla"
        } else {
            "opiumware"
        };
        let lib_text = lib_create.text().to_string();
        let lib = if lib_text.trim().is_empty() {
            None
        } else {
            Some(lib_text.trim().to_string())
        };
        let cfg = app_create.state.borrow().cfg.clone();
        match runt_core::instances::create_instance(&cfg, name, executor, lib) {
            Ok(instance) => {
                app_create.log_local(&format!(
                    "\u{2713} Created instance {} ({}). Install it to download its Roblox copy.",
                    instance.name, instance.id
                ));
                name_create.set_text("");
                lib_create.set_text("");
                app_create.reload_instances();
                refresh_instances(&app_create);
            }
            Err(err) => app_create.log_local(&format!("x Could not create the instance: {err:#}")),
        }
    });

    // Version pinning.
    let versions_card = widgets::card();
    versions_card.append(&widgets::card_title("Roblox version pinning"));
    versions_card.append(&widgets::muted_label(
        "Pin a cached Roblox client upload so installs and rollbacks reuse \
         it instead of fetching the latest build. Rolling back reinstalls \
         the default Opiumware instance with that version.",
    ));
    let pin_label = widgets::wrap_label("");
    versions_card.append(&pin_label);
    let last_label = widgets::wrap_label("");
    versions_card.append(&last_label);
    {
        let mut state = app.state.borrow_mut();
        state.pin_label = Some(pin_label);
        state.last_installed_label = Some(last_label);
    }

    let pin_current = gtk4::Button::with_label("Pin current version");
    pin_current.set_halign(gtk4::Align::Start);
    versions_card.append(&pin_current);
    app.state.borrow_mut().pin_current_button = Some(pin_current.clone());
    let app_pincurrent = app.clone();
    pin_current.connect_clicked(move |_| {
        let cfg = app_pincurrent.state.borrow().cfg.clone();
        match runt_core::versions::load_last_installed(&cfg) {
            Some(last) => {
                let pin = pin_for(&cfg, &last.upload, &last.version);
                save_pin_and_log(&app_pincurrent, &cfg, &pin);
            }
            None => app_pincurrent.log_local(
                "! Nothing has been installed yet, so there is no current version to pin.",
            ),
        }
    });

    versions_card.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    versions_card.append(&widgets::field_label("Cached versions"));
    let cached_list = gtk4::ListBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .hexpand(true)
        .build();
    cached_list.add_css_class("row-list");
    versions_card.append(&cached_list);
    app.state.borrow_mut().cached_versions_list = Some(cached_list);
    content.append(&versions_card);

    refresh_instances(app);

    outer.upcast()
}
