// SPDX-License-Identifier: GPL-3.0-or-later
//! Game page: window size/title, input options, the Stats overlay
//! (ping HUD) and Discord Rich Presence preferences. Everything
//! saves straight to `gui-settings.json` via
//! `App::update_game_settings`.

use gtk4::prelude::*;

use crate::state::App;
use crate::widgets;

const OVERLAY_POSITIONS: [&str; 4] = ["Bottom left", "Bottom right", "Top left", "Top right"];
const OVERLAY_UPDATES: [&str; 3] = ["0.5 s", "1 s", "2 s"];

/// Text entry for a Discord RPC string setting: commits on Enter
/// (the window-title pattern), then reconfigures the RPC service.
fn rpc_text_entry(
    app: &App,
    initial: &str,
    apply: fn(&mut crate::state::GameSettings, String),
) -> gtk4::Entry {
    let entry = gtk4::Entry::builder()
        .text(initial)
        .width_request(220)
        .build();
    app.register_sensitive(&entry);
    let app_commit = app.clone();
    entry.connect_activate(move |entry| {
        let text = entry.text().trim().to_string();
        app_commit.update_game_settings(|s| apply(s, text.clone()));
        app_commit.sync_discord_rpc();
        entry.set_text(&text);
    });
    entry
}

fn page_header() -> gtk4::Box {
    let header = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .build();
    let icon = crate::icons::icon_image("gamepad-2", crate::icons::ACTIVE, 22);
    let tile = widgets::icon_tile(&icon, 40, "header-tile");
    header.append(&tile);

    let titles = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();
    let heading = gtk4::Label::builder()
        .label("Game")
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .build();
    heading.add_css_class("title-2");
    titles.append(&heading);
    titles.append(&widgets::muted_label(
        "The window, your controls and what shows over the game",
    ));
    header.append(&titles);
    header
}

/// Numeric size entry: activation parses, clamps, saves and rewrites
/// the text in normalized form.
fn size_entry(app: &App, initial: u32, is_width: bool) -> gtk4::Entry {
    let entry = gtk4::Entry::builder()
        .text(&initial.to_string())
        .width_request(90)
        .input_purpose(gtk4::InputPurpose::Digits)
        .build();
    app.register_sensitive(&entry);
    let app_save = app.clone();
    entry.connect_activate(move |entry| {
        let parsed: u32 = entry.text().trim().parse().unwrap_or(initial);
        let clamped = parsed.clamp(320, 7680);
        entry.set_text(&clamped.to_string());
        app_save.update_game_settings(|s| {
            if is_width {
                s.window_w = clamped;
            } else {
                s.window_h = clamped;
            }
        });
    });
    entry
}

pub fn build(app: &App) -> gtk4::Widget {
    let settings = app.state.borrow().game_settings.clone();
    let outer = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .margin_top(16)
        .margin_bottom(16)
        .margin_start(20)
        .margin_end(20)
        .build();
    outer.append(&page_header());

    // --- Display: window card -------------------------------------
    outer.append(&widgets::section_caption("Display"));
    let window_card = widgets::card();
    window_card.append(&widgets::card_header("Window", "How the game window opens"));
    window_card.append(&widgets::row_separator());

    let size_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    size_row.append(&size_entry(app, settings.window_w, true));
    let times = gtk4::Label::new(Some("\u{00d7}"));
    times.add_css_class("muted");
    size_row.append(&times);
    size_row.append(&size_entry(app, settings.window_h, false));
    window_card.append(&widgets::setting_row(
        "Starting size",
        Some("Applied next launch"),
        &size_row,
    ));
    window_card.append(&widgets::row_separator());

    let dpi_switch = widgets::game_switch(app, settings.high_dpi, |app, active| {
        app.update_game_settings(|s| s.high_dpi = active);
    });
    window_card.append(&widgets::setting_row_help(
        "High-DPI rendering",
        Some("Sharper, but slower"),
        "Renders at a higher internal resolution. Sharper, but \
         slower.",
        &dpi_switch,
    ));
    window_card.append(&widgets::row_separator());

    let title_entry = gtk4::Entry::builder()
        .text(&settings.window_title)
        .width_request(180)
        .build();
    app.register_sensitive(&title_entry);
    let app_title = app.clone();
    title_entry.connect_activate(move |entry| {
        let text = entry.text().trim().to_string();
        let text = if text.is_empty() {
            "Roblox".to_string()
        } else {
            text
        };
        entry.set_text(&text);
        app_title.update_game_settings(|s| s.window_title = text);
    });
    window_card.append(&widgets::setting_row("Window title", None, &title_entry));
    outer.append(&window_card);

    // --- Controls: input card -------------------------------------
    outer.append(&widgets::section_caption("Controls"));
    let input_card = widgets::card();
    input_card.append(&widgets::card_header("Input", "Cursor and gamepad"));
    input_card.append(&widgets::row_separator());

    let cursor_switch = widgets::game_switch(app, settings.system_cursor, |app, active| {
        app.update_game_settings(|s| s.system_cursor = active);
    });
    input_card.append(&widgets::setting_row("System cursor", None, &cursor_switch));
    input_card.append(&widgets::row_separator());

    let deadzone_pct = (settings.stick_deadzone * 100.0).round() as i32;
    let adjustment = gtk4::Adjustment::new(f64::from(deadzone_pct), 0.0, 100.0, 5.0, 0.0, 0.0);
    let scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&adjustment));
    scale.set_draw_value(false);
    scale.set_width_request(160);
    scale.set_hexpand(false);
    app.register_sensitive(&scale);
    let value_label = gtk4::Label::builder()
        .label(&if deadzone_pct == 0 {
            "Off".to_string()
        } else {
            format!("{deadzone_pct}%")
        })
        .width_request(40)
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .build();
    let deadzone_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    deadzone_row.append(&scale);
    deadzone_row.append(&value_label);
    let app_scale = app.clone();
    let value_label_changed = value_label.clone();
    scale.connect_value_changed(move |scale| {
        let pct = scale.value().round() as i32;
        value_label_changed.set_text(&if pct == 0 {
            "Off".to_string()
        } else {
            format!("{pct}%")
        });
        if app_scale.state.try_borrow_mut().is_err() {
            return;
        }
        app_scale.update_game_settings(|s| s.stick_deadzone = f64::from(pct) / 100.0);
    });
    input_card.append(&widgets::setting_row("Stick deadzone", None, &deadzone_row));
    outer.append(&input_card);

    // --- Overlays: stats overlay card -----------------------------
    outer.append(&widgets::section_caption("Overlays"));
    let stats_card = widgets::card();
    stats_card.append(&widgets::card_header(
        "Stats overlay",
        "Ping while you play",
    ));
    stats_card.append(&widgets::row_separator());
    stats_card.append(&widgets::card_subhead("Runt"));

    let position_dropdown =
        widgets::string_dropdown(&OVERLAY_POSITIONS, &settings.overlay_position);
    app.register_sensitive(&position_dropdown);
    let update_dropdown = widgets::string_dropdown(&OVERLAY_UPDATES, &settings.overlay_update);
    app.register_sensitive(&update_dropdown);
    let overlay_sensitive = settings.overlay_ping;
    position_dropdown.set_sensitive(overlay_sensitive);
    update_dropdown.set_sensitive(overlay_sensitive);

    // Overlay switches: save, refresh the HUD, and gate the two
    // dropdowns below on at least one stat being shown.
    let make_overlay_switch =
        |app: &App, initial: bool, apply: fn(&mut crate::state::GameSettings, bool)| {
            let position = position_dropdown.clone();
            let update = update_dropdown.clone();
            widgets::game_switch(app, initial, move |app, active| {
                app.update_game_settings(|s| apply(s, active));
                let shown = {
                    let s = &app.state.borrow().game_settings;
                    s.overlay_ping
                };
                position.set_sensitive(shown);
                update.set_sensitive(shown);
                crate::window::update_hud(app);
            })
        };
    let ping_switch = make_overlay_switch(app, settings.overlay_ping, |s, active| {
        s.overlay_ping = active
    });
    stats_card.append(&widgets::setting_row("Ping", None, &ping_switch));
    stats_card.append(&widgets::row_separator());

    let app_position = app.clone();
    position_dropdown.connect_selected_notify(move |dropdown| {
        if app_position.state.try_borrow_mut().is_err() {
            return;
        }
        let value = widgets::dropdown_value(dropdown, &OVERLAY_POSITIONS);
        app_position.update_game_settings(|s| s.overlay_position = value);
        crate::window::update_hud(&app_position);
    });
    stats_card.append(&widgets::setting_row(
        "Position",
        Some("Needs ping shown"),
        &position_dropdown,
    ));
    stats_card.append(&widgets::row_separator());

    let app_update = app.clone();
    update_dropdown.connect_selected_notify(move |dropdown| {
        if app_update.state.try_borrow_mut().is_err() {
            return;
        }
        let value = widgets::dropdown_value(dropdown, &OVERLAY_UPDATES);
        app_update.update_game_settings(|s| s.overlay_update = value);
        crate::window::update_hud(&app_update);
    });
    stats_card.append(&widgets::setting_row(
        "Update every",
        None,
        &update_dropdown,
    ));
    outer.append(&stats_card);

    // --- Discord Rich Presence card -----------------------------------
    let rpc_card = widgets::card();
    rpc_card.append(&widgets::card_header(
        "Discord Rich Presence",
        "Shows the game you're playing on your Discord profile",
    ));
    rpc_card.append(&widgets::row_separator());

    let client_id_entry = rpc_text_entry(app, &settings.discord_client_id, |s, v| {
        s.discord_client_id = if v.is_empty() {
            runt_core::discord_rpc::OFFICIAL_CLIENT_ID.to_string()
        } else {
            v
        };
    });
    let details_entry = rpc_text_entry(app, &settings.discord_details, |s, v| {
        s.discord_details = v;
    });
    let state_entry = rpc_text_entry(app, &settings.discord_state, |s, v| {
        s.discord_state = v;
    });
    let elapsed_switch = widgets::game_switch(app, settings.discord_show_elapsed, |app, active| {
        app.update_game_settings(|s| s.discord_show_elapsed = active);
        app.sync_discord_rpc();
    });
    let icon_switch = widgets::game_switch(app, settings.discord_show_game_icon, |app, active| {
        app.update_game_settings(|s| s.discord_show_game_icon = active);
        app.sync_discord_rpc();
    });
    let account_switch = widgets::game_switch(app, settings.discord_show_account, |app, active| {
        app.update_game_settings(|s| s.discord_show_account = active);
        app.sync_discord_rpc();
    });
    let buttons_switch = widgets::game_switch(app, settings.discord_show_buttons, |app, active| {
        app.update_game_settings(|s| s.discord_show_buttons = active);
        app.sync_discord_rpc();
    });

    let rpc_gated: Vec<gtk4::Widget> = vec![
        client_id_entry.clone().upcast(),
        details_entry.clone().upcast(),
        state_entry.clone().upcast(),
        elapsed_switch.clone().upcast(),
        icon_switch.clone().upcast(),
        account_switch.clone().upcast(),
        buttons_switch.clone().upcast(),
    ];
    for widget in &rpc_gated {
        widget.set_sensitive(settings.discord_rpc);
    }
    let rpc_switch = widgets::game_switch(app, settings.discord_rpc, move |app, active| {
        app.update_game_settings(|s| s.discord_rpc = active);
        app.sync_discord_rpc();
        for widget in &rpc_gated {
            widget.set_sensitive(active);
        }
    });

    rpc_card.append(&widgets::setting_row("Enable", None, &rpc_switch));
    rpc_card.append(&widgets::row_separator());
    rpc_card.append(&widgets::setting_row(
        "Application ID",
        Some("Roblox's official app by default"),
        &client_id_entry,
    ));
    rpc_card.append(&widgets::row_separator());
    rpc_card.append(&widgets::setting_row(
        "Details",
        Some("Template \u{2014} {game} by default"),
        &details_entry,
    ));
    rpc_card.append(&widgets::row_separator());
    rpc_card.append(&widgets::setting_row(
        "State",
        Some("Template \u{2014} empty hides the line"),
        &state_entry,
    ));
    rpc_card.append(&widgets::row_separator());
    rpc_card.append(&widgets::setting_row(
        "Show elapsed time",
        None,
        &elapsed_switch,
    ));
    rpc_card.append(&widgets::row_separator());
    rpc_card.append(&widgets::setting_row("Show game icon", None, &icon_switch));
    rpc_card.append(&widgets::row_separator());
    rpc_card.append(&widgets::setting_row(
        "Show Roblox avatar",
        Some("Your avatar and name as the small image"),
        &account_switch,
    ));
    rpc_card.append(&widgets::row_separator());
    rpc_card.append(&widgets::setting_row(
        "Show buttons",
        Some("Join server and game page links"),
        &buttons_switch,
    ));
    outer.append(&rpc_card);
    outer.append(&widgets::muted_label(
        "Placeholders: {title} {platform} {executor} {client} {app_id} {game} {place_id} {place} \
         {job_id} {job} {universe_id} {location} {city} {country} {ping} \
         {server} {ip} {user_id} {username} {display_name} {elapsed} \
         {icon} {game_icon} {avatar} {user_avatar}. {executor} is the launcher/client (Vanilla or Opiumware). Using your own Discord \
         application's \
         id shows its name and artwork instead of Roblox's. Presence is \
         local IPC to your Discord client only.",
    ));

    outer.append(&widgets::muted_label(
        "The overlay floats over the game while Runt stays open. Ping is \
         measured to the game server; for frame rate use the in-game \
         Shift+F5 stats.",
    ));
    outer.upcast()
}
