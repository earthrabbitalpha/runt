// SPDX-License-Identifier: GPL-3.0-or-later
//! Main window: header bar, OLED-black sidebar nav + page stack,
//! bottom action bar, log panel, and the glib timeout that drains
//! worker events.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::channel;
use std::time::Duration;

use adw::prelude::*;
use gtk4_layer_shell::LayerShell as _;
use runt_core::config::Config;

use crate::state::{App, AppState, GuiEvent, drain_events};
use crate::style;

/// Sidebar groups: (caption, [(tab id, label, Lucide icon name)]).
/// The first group has no caption. Icons live in `assets/icons/`
/// (see `icons.rs`); launch uses `rocket` so `play` stays the
/// bottom-bar Play button's icon.
const NAV_GROUPS: &[(&str, &[(&str, &str, &str)])] = &[
    (
        "",
        &[("home", "Home", "home"), ("servers", "Servers", "server")],
    ),
    (
        "PLAY",
        &[
            ("install", "Install", "download"),
            ("launch", "Launch", "rocket"),
            ("instances", "Instances", "users"),
            ("game", "Game", "gamepad-2"),
            ("graphics", "Graphics", "monitor"),
        ],
    ),
    (
        "ADVANCED",
        &[
            ("fastflags", "FFlags", "flag"),
            ("rosemary", "Rosemary", "cpu"),
            ("diagnostics", "Diagnostics", "activity"),
        ],
    ),
    (
        "SYSTEM",
        &[
            ("settings", "Settings", "settings"),
            ("updates", "Updates", "refresh-ccw"),
            ("uninstall", "Uninstall", "trash-2"),
        ],
    ),
];

fn initial_tab() -> &'static str {
    match std::env::var("RUNT_GUI_TAB").ok().as_deref() {
        Some("home") => "home",
        Some("servers") => "servers",
        Some("install") => "install",
        Some("launch") => "launch",
        Some("instances") => "instances",
        Some("game") => "game",
        Some("graphics") => "graphics",
        Some("fastflags") => "fastflags",
        Some("rosemary") => "rosemary",
        Some("settings") => "settings",
        Some("diagnostics") => "diagnostics",
        Some("uninstall") => "uninstall",
        Some("updates") => "updates",
        _ => "home",
    }
}

fn load_cfg() -> Config {
    Config::from_env().unwrap_or_default()
}

/// Anchor the HUD to a screen corner (layer-shell windows only;
/// plain toplevels are compositor-placed and ignore this).
fn apply_hud_anchors(window: &gtk4::Window, position: &str) {
    use gtk4_layer_shell::Edge;
    for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
        window.set_anchor(edge, false);
    }
    let (v, h) = match position {
        "Top left" => (Edge::Top, Edge::Left),
        "Top right" => (Edge::Top, Edge::Right),
        "Bottom right" => (Edge::Bottom, Edge::Right),
        _ => (Edge::Bottom, Edge::Left),
    };
    window.set_anchor(v, true);
    window.set_anchor(h, true);
}

/// Build the floating ping HUD once and stash it in the app
/// state. Hidden until `update_hud` has a server sighting to show.
/// The HUD is a wlr-layer-shell overlay window when the compositor
/// supports it (KWin does), so it floats above the game window
/// including fullscreen; otherwise it degrades to a plain toplevel
/// (not transient for the main window — transient windows stay glued
/// to the GUI and sink below the game).
fn build_hud(app: &App) {
    let window = gtk4::Window::builder()
        .decorated(false)
        .resizable(false)
        .default_width(190)
        .default_height(40)
        .build();
    window.init_layer_shell();
    if window.is_layer_window() {
        window.set_layer(gtk4_layer_shell::Layer::Overlay);
        window.set_keyboard_mode(gtk4_layer_shell::KeyboardMode::None);
        for edge in [
            gtk4_layer_shell::Edge::Left,
            gtk4_layer_shell::Edge::Right,
            gtk4_layer_shell::Edge::Top,
            gtk4_layer_shell::Edge::Bottom,
        ] {
            window.set_margin(edge, 12);
        }
        let position = app.state.borrow().game_settings.overlay_position.clone();
        apply_hud_anchors(&window, &position);
        app.state.borrow_mut().hud_position_applied = Some(position);
    }
    window.add_css_class("hud-window");
    let card = crate::widgets::card();
    let ping_label = crate::widgets::muted_label("Ping \u{2014}");
    card.append(&ping_label);
    window.set_child(Some(&card));
    let mut state = app.state.borrow_mut();
    state.hud_window = Some(window);
    state.hud_ping_label = Some(ping_label);
}

/// "Ping" line for the HUD: `~42 ms · Frankfurt, Germany`, with
/// missing pieces omitted.
fn hud_ping_text(info: &runt_core::serverwatch::ServerInfo) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(ping) = info.ping_ms {
        parts.push(format!("~{ping} ms"));
    }
    let location = match (info.city.as_deref(), info.country.as_deref()) {
        (Some(city), Some(country)) => format!("{city}, {country}"),
        (Some(city), None) => city.to_string(),
        (None, Some(country)) => country.to_string(),
        (None, None) => String::new(),
    };
    if !location.is_empty() {
        parts.push(location);
    }
    if parts.is_empty() {
        "Ping \u{2014}".to_string()
    } else {
        parts.join(" \u{00b7} ")
    }
}

/// Refresh the HUD from the latest settings + server sighting.
/// Called on every `ServerInfo` event, on overlay toggles, and from
/// the 50 ms drain tick (cheap: the watcher dedupes events by
/// changed value, and labels are only rewritten when visible).
pub fn update_hud(app: &App) {
    let (settings, info, hud, ping_label) = {
        let state = app.state.borrow();
        (
            state.game_settings.clone(),
            state.last_server_info.clone(),
            state.hud_window.clone(),
            state.hud_ping_label.clone(),
        )
    };
    let Some(hud) = hud else { return };
    if !settings.overlay_ping || info.is_none() {
        if hud.is_visible() {
            hud.set_visible(false);
        }
        return;
    }
    let info = info.expect("checked above");
    if let Some(label) = &ping_label {
        label.set_visible(settings.overlay_ping);
        label.set_text(&hud_ping_text(&info));
    }
    // Re-anchor only when the position setting changed (layer-shell).
    let needs_anchor = {
        app.state.borrow().hud_position_applied.as_deref()
            != Some(settings.overlay_position.as_str())
    };
    if needs_anchor && hud.is_layer_window() {
        apply_hud_anchors(&hud, &settings.overlay_position);
        app.state.borrow_mut().hud_position_applied = Some(settings.overlay_position.clone());
    }
    // No present(): layer windows don't take focus, and presenting a
    // plain fallback window would steal focus from the game.
    hud.set_visible(true);
    app.state.borrow_mut().hud_last_update = Some(std::time::Instant::now());
}

/// Refresh the bottom-bar status from the installed-target list:
/// "Ready to play" (green dot, Play sensitive) when a target is
/// installed, else "Roblox isn't installed" (red dot, "Download it
/// to play" + Download link to the Install tab, Play insensitive).
/// No-op while busy — the busy spinner owns the status then, and
/// the Done drain re-runs this once `set_busy(false)` has run.
/// Called at build, on Done, and on switching to Home.
pub fn update_status_bar(app: &App) {
    if app.is_busy() {
        return;
    }
    let installed_any = {
        let cfg = app.state.borrow().cfg.clone();
        !runt_core::launch::installed(&cfg).is_empty()
    };
    let state = app.state.borrow();
    if let Some(label) = &state.status_label {
        label.set_text(if installed_any {
            "Ready to play"
        } else {
            "Roblox isn't installed"
        });
    }
    if let Some(sub) = &state.status_sublabel {
        sub.set_visible(!installed_any);
    }
    if let Some(button) = &state.status_download_button {
        button.set_visible(!installed_any);
    }
    if let Some(dot) = &state.status_dot {
        dot.set_visible(true);
        if installed_any {
            dot.remove_css_class("status-notready");
            dot.add_css_class("status-ready");
        } else {
            dot.remove_css_class("status-ready");
            dot.add_css_class("status-notready");
        }
    }
    if let Some(play) = &state.bottom_play_button {
        play.set_sensitive(installed_any);
    }
}

struct NavEntry {
    id: &'static str,
    label: &'static str,
    icon_name: &'static str,
    icon: gtk4::Image,
    widget: gtk4::Button,
}

struct NavGroup {
    caption: Option<gtk4::Label>,
    indices: Vec<usize>,
}

/// Handle a browser `roblox-player://…` launch (`open` signal).
/// Registered in `main`, before any window exists: with
/// HANDLES_OPEN a cold launch emits `open` *instead of* `activate`,
/// so routing this through `build` (activate-only) dropped
/// browser launches made while Runt was closed. Builds the window
/// on demand, then launches Opiumware in the linked place.
pub fn handle_open(application: &adw::Application, files: &[gtk4::gio::File]) {
    if APP.with(|cell| cell.borrow().is_none()) {
        build(application);
    }
    let Some(app_open) = APP.with(|cell| cell.borrow().clone()) else {
        return;
    };
    for file in files {
        let uri = file.uri().to_string();
        let Some(place_id) = runt_core::uri_handler::parse_place_id(&uri) else {
            continue;
        };
        // First place link only.
        app_open.window.present();
        let cfg = app_open.cfg_snapshot();
        match runt_core::launch::resolve(&cfg, "opiumware") {
            Some(target) if target.installed(&cfg) => {
                let prefix = if !target.prefix.is_empty() {
                    target.prefix.clone()
                } else {
                    cfg.prefix_dir.clone()
                };
                if app_open.state.borrow().server_watch_enabled {
                    app_open.start_server_watch(cfg.clone(), prefix, Some("opiumware".to_string()));
                }
                app_open.log_local(&format!("Browser launch: place {place_id}"));
                // Pass the browser's original URI through untouched:
                // it carries the site-issued auth ticket the
                // client's web-launch flow needs.
                crate::backend::spawn_launch_with_args(&app_open, cfg, target, vec![uri]);
            }
            _ => app_open.log_local(
                "! Received roblox-player link but Opiumware isn't installed \u{2014} open the Install tab",
            ),
        }
        break;
    }
}

// The running app instance, set by the first `build` call. GTK
// signal handlers run on the main thread, so a thread-local
// suffices. `handle_open` needs it because a cold browser launch
// emits `open` without a prior `activate` (see `main`).
thread_local! {
    static APP: RefCell<Option<App>> = RefCell::new(None);
}

pub fn build(application: &adw::Application) {
    // Idempotent: `activate` may follow an `open`-triggered build
    // (and vice versa). A second call just re-presents the window.
    if let Some(app) = APP.with(|cell| cell.borrow().clone()) {
        app.window.present();
        return;
    }
    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::PreferDark);
    style::apply();

    let window = adw::ApplicationWindow::builder()
        .application(application)
        .title("Runt")
        .icon_name("dev.runt.Runt")
        .default_width(1120)
        .default_height(920)
        .build();

    let (events_tx, events_rx) = channel::<GuiEvent>();
    let cfg = load_cfg();
    let app = App {
        window: window.clone(),
        state: Rc::new(RefCell::new(AppState::new(cfg))),
        events_tx,
        busy: std::sync::Arc::new(AtomicBool::new(false)),
        sensitive: Rc::new(RefCell::new(Vec::new())),
    };
    APP.with(|cell| *cell.borrow_mut() = Some(app.clone()));

    build_hud(&app);
    app.apply_present_mode();
    app.apply_render_scale();
    app.sync_discord_rpc();
    // Tail the executor prefix from startup (not just on GUI launches)
    // so leave detection (HUD/RPC clearing) also applies to sessions
    // started from the desktop scripts, browser links, or the
    // executor UI itself.
    if app.state.borrow().server_watch_enabled {
        let cfg = app.cfg_snapshot();
        if let Some(target) = runt_core::launch::resolve(&cfg, "opiumware") {
            if target.installed(&cfg) {
                let prefix = if !target.prefix.is_empty() {
                    target.prefix.clone()
                } else {
                    cfg.prefix_dir.clone()
                };
                app.start_server_watch(cfg, prefix, Some("opiumware".to_string()));
            }
        }
    }

    // Register the browser `roblox-player://` URI handler on every startup
    // (best effort; registration overwrites idempotently). Done on a
    // thread so startup never waits on desktop-file I/O.
    {
        let cfg = app.cfg_snapshot();
        std::thread::spawn(move || {
            let exe = std::env::current_exe().unwrap_or_default();
            let exec_path = runt_core::config::appimage_path()
                .unwrap_or_else(|| exe.to_string_lossy().into_owned());
            let _ = runt_core::uri_handler::register(&cfg, &exec_path);
        });
    }

    // Browser `roblox-player://` launches are handled by
    // `handle_open`, registered in `main` (a cold HANDLES_OPEN
    // launch emits `open` without `activate`, so the handler must
    // exist before this window does).

    // Pages + stack (crossfaded page switches).
    let stack = gtk4::Stack::builder().hexpand(true).vexpand(true).build();
    stack.set_transition_type(gtk4::StackTransitionType::Crossfade);
    stack.set_transition_duration(220);
    app.state.borrow_mut().nav_stack = Some(stack.clone());
    for (id, title, page) in crate::pages::build_all(&app) {
        let scroll = crate::pages::scrolled(&page);
        stack.add_titled(&scroll, Some(id), title);
    }

    // Header bar kept clean: the sidebar already carries the brand,
    // so the title widget is empty (window controls stay).
    let header = adw::HeaderBar::new();
    let title_label = gtk4::Label::new(None);
    title_label.set_visible(false);
    header.set_title_widget(Some(&title_label));

    // Sidebar: capped at 200px total and never expanding with the
    // window (`hexpand(false)` + fixed width_request); inner margins
    // (8px) inset the rows so the black sidebar bleeds to the edges.
    let sidebar = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(6)
        .width_request(200)
        .hexpand(false)
        .vexpand(true)
        .halign(gtk4::Align::Start)
        .build();
    sidebar.add_css_class("sidebar");

    // Brand row: 32px logo, name (no subtitle), chevron.
    let brand_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .margin_top(12)
        .margin_start(12)
        .margin_end(8)
        .build();
    let brand_logo = style::brand_image(32);
    brand_logo.set_halign(gtk4::Align::Center);
    brand_logo.set_valign(gtk4::Align::Center);
    brand_logo.set_hexpand(false);
    brand_logo.set_vexpand(false);
    brand_row.append(&brand_logo);
    let brand_labels = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(1)
        .hexpand(true)
        .valign(gtk4::Align::Center)
        .build();
    let brand_title = gtk4::Label::builder()
        .label("Runt")
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .build();
    brand_title.add_css_class("brand-title");
    brand_labels.append(&brand_title);
    brand_row.append(&brand_labels);
    let chevron = gtk4::Label::builder()
        .label("\u{203a}")
        .valign(gtk4::Align::Center)
        .build();
    chevron.add_css_class("tagline");
    brand_row.append(&chevron);
    sidebar.append(&brand_row);

    // Nav search: filters rows by label (case-insensitive). Fixed
    // to the sidebar width (no hexpand into a wider window); the
    // "Ctrl F" suffix pill is decorative for the real shortcut
    // wired just below (capture-phase key controller on the window).
    let search = gtk4::Entry::builder()
        .placeholder_text("Search settings...")
        .hexpand(false)
        .build();
    crate::icons::set_entry_prefix(&search, "search");
    search.add_css_class("nav-search");
    // The "Ctrl F" pill rides in an overlay at the entry's right
    // edge (this gtk4 binding has no `set_suffix_widget`); the
    // entry's right padding reserves room for it.
    let search_overlay = gtk4::Overlay::builder()
        .margin_top(6)
        .margin_start(8)
        .margin_end(8)
        .build();
    search_overlay.set_child(Some(&search));
    let kbd = gtk4::Label::builder()
        .label("Ctrl F")
        .halign(gtk4::Align::End)
        .valign(gtk4::Align::Center)
        .margin_end(8)
        .build();
    kbd.add_css_class("kbd");
    search_overlay.add_overlay(&kbd);
    search_overlay.set_measure_overlay(&kbd, false);
    sidebar.append(&search_overlay);
    {
        let controller = gtk4::EventControllerKey::new();
        controller.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let search_focus = search.clone();
        controller.connect_key_pressed(move |_, keyval, _, state| {
            let ctrl = state.contains(gtk4::gdk::ModifierType::CONTROL_MASK);
            let is_f = matches!(keyval.to_unicode(), Some('f' | 'F'));
            if ctrl && is_f {
                search_focus.grab_focus();
                return gtk4::glib::Propagation::Stop;
            }
            gtk4::glib::Propagation::Proceed
        });
        window.add_controller(controller);
    }

    // Nav items are plain GtkButtons (not ListBoxRows): row activation
    // with selectable(false) rows does not reliably fire on click.
    let nav_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(1)
        .hexpand(false)
        .build();
    nav_box.add_css_class("nav-listbox");

    let entries = Rc::new(RefCell::new(Vec::<NavEntry>::new()));
    let groups = Rc::new(RefCell::new(Vec::<NavGroup>::new()));
    for (caption, items) in NAV_GROUPS {
        let caption_widget = if caption.is_empty() {
            None
        } else {
            let label = gtk4::Label::builder()
                .label(*caption)
                .halign(gtk4::Align::Start)
                .xalign(0.0)
                .margin_start(12)
                .margin_top(12)
                .margin_bottom(2)
                .build();
            label.add_css_class("nav-caption");
            nav_box.append(&label);
            Some(label)
        };

        let mut indices: Vec<usize> = Vec::new();
        for (id, label, icon_name) in *items {
            let button = gtk4::Button::builder()
                .hexpand(true)
                .halign(gtk4::Align::Fill)
                .build();
            button.add_css_class("nav-row");
            button.add_css_class("flat");
            let row_box = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Horizontal)
                .spacing(8)
                .hexpand(true)
                .valign(gtk4::Align::Center)
                .build();
            // Fixed 24px slot, icon centred in it, so every row's
            // icon sits dead-centre and text starts at one x.
            let icon = crate::icons::nav_icon(icon_name);
            icon.set_halign(gtk4::Align::Center);
            icon.set_valign(gtk4::Align::Center);
            let icon_slot = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Horizontal)
                .width_request(24)
                .hexpand(false)
                .halign(gtk4::Align::Center)
                .valign(gtk4::Align::Center)
                .build();
            icon_slot.append(&icon);
            row_box.append(&icon_slot);
            let text = gtk4::Label::builder()
                .label(*label)
                .halign(gtk4::Align::Start)
                .xalign(0.0)
                .valign(gtk4::Align::Center)
                .hexpand(true)
                .build();
            row_box.append(&text);
            if *id == "updates" {
                let dot = gtk4::Label::builder()
                    .label("\u{25cf}")
                    .visible(false)
                    .valign(gtk4::Align::Center)
                    .build();
                dot.add_css_class("updates-dot");
                row_box.append(&dot);
                app.state.borrow_mut().updates_dot = Some(dot);
            }
            button.set_child(Some(&row_box));
            nav_box.append(&button);

            let app_nav = app.clone();
            button.connect_clicked(move |_| {
                app_nav.show_tab(id);
            });
            let index = entries.borrow().len();
            entries.borrow_mut().push(NavEntry {
                id,
                label,
                icon_name,
                icon: icon.clone(),
                widget: button,
            });
            indices.push(index);
        }
        groups.borrow_mut().push(NavGroup {
            caption: caption_widget,
            indices,
        });
    }
    {
        let entries_ref = entries.borrow();
        let mut state = app.state.borrow_mut();
        state.nav_row_boxes = entries_ref
            .iter()
            .map(|entry| (entry.id, entry.widget.clone().upcast::<gtk4::Widget>()))
            .collect();
        state.nav_icons = entries_ref
            .iter()
            .map(|entry| (entry.id, entry.icon_name, entry.icon.clone()))
            .collect();
    }

    // Search filtering: hide non-matching rows and captions whose
    // whole group is hidden; clearing restores everything.
    {
        let entries_search = entries.clone();
        let groups_search = groups.clone();
        search.connect_changed(move |entry| {
            let query = entry.text().to_string().to_lowercase();
            let query = query.trim();
            let entries = entries_search.borrow();
            let groups = groups_search.borrow();
            for group in groups.iter() {
                let mut any_visible = false;
                for index in &group.indices {
                    let nav = &entries[*index];
                    let visible = query.is_empty() || nav.label.to_lowercase().contains(query);
                    nav.widget.set_visible(visible);
                    if visible {
                        any_visible = true;
                    }
                }
                if let Some(caption) = &group.caption {
                    caption.set_visible(any_visible);
                }
            }
        });
    }

    let nav_scroll = gtk4::ScrolledWindow::builder()
        .child(&nav_box)
        .hexpand(false)
        .vexpand(true)
        .margin_top(6)
        .margin_start(8)
        .margin_end(8)
        .margin_bottom(8)
        .build();
    nav_scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
    sidebar.append(&nav_scroll);

    // Bottom action bar (above the log panel).
    let bottom_bar = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .build();
    bottom_bar.add_css_class("bottom-bar");

    let spinner = gtk4::Spinner::builder().visible(false).build();
    spinner.set_valign(gtk4::Align::Center);
    bottom_bar.append(&spinner);
    let dot = gtk4::Label::builder()
        .label("\u{25cf}")
        .valign(gtk4::Align::Center)
        .build();
    dot.add_css_class("status-dot");
    dot.add_css_class("status-ready");
    bottom_bar.append(&dot);

    let status_labels = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(1)
        .valign(gtk4::Align::Center)
        .build();
    let status_label = gtk4::Label::builder()
        .label("Ready to play")
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .build();
    status_label.add_css_class("status-text");
    status_labels.append(&status_label);
    // Not-installed subline + Download link (see `update_status_bar`).
    let sub_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .valign(gtk4::Align::Center)
        .build();
    let status_sublabel = gtk4::Label::builder()
        .label("Download it to play")
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .valign(gtk4::Align::Center)
        .visible(false)
        .build();
    status_sublabel.add_css_class("status-sub");
    sub_row.append(&status_sublabel);
    let download_button = gtk4::Button::with_label("Download");
    download_button.add_css_class("download-link");
    download_button.set_valign(gtk4::Align::Center);
    download_button.set_visible(false);
    {
        let app_download = app.clone();
        download_button.connect_clicked(move |_| {
            app_download.show_tab("install");
        });
    }
    sub_row.append(&download_button);
    status_labels.append(&sub_row);
    bottom_bar.append(&status_labels);
    {
        let mut state = app.state.borrow_mut();
        state.status_spinner = Some(spinner);
        state.status_label = Some(status_label);
        state.status_sublabel = Some(status_sublabel);
        state.status_dot = Some(dot);
        state.status_download_button = Some(download_button);
    }

    let bar_spacer = gtk4::Box::builder().hexpand(true).build();
    bottom_bar.append(&bar_spacer);

    let watch_label = gtk4::Label::builder()
        .label("Server region popup")
        .valign(gtk4::Align::Center)
        .build();
    bottom_bar.append(&watch_label);
    let watch_switch = gtk4::Switch::builder()
        .active(true)
        .valign(gtk4::Align::Center)
        .build();
    {
        let app_watch = app.clone();
        watch_switch.connect_active_notify(move |switch| {
            if app_watch.state.try_borrow_mut().is_err() {
                return;
            }
            let enabled = switch.is_active();
            app_watch.state.borrow_mut().server_watch_enabled = enabled;
            if !enabled {
                app_watch.stop_server_watch();
            }
        });
    }
    bottom_bar.append(&watch_switch);

    let instances_button =
        crate::icons::labeled_button("Instances", "users", crate::icons::BRIGHT, 18);
    instances_button.set_valign(gtk4::Align::Center);
    {
        let app_instances = app.clone();
        instances_button.connect_clicked(move |_| {
            app_instances.show_tab("instances");
        });
    }
    bottom_bar.append(&instances_button);

    let play_button = crate::icons::labeled_button("Play", "play", crate::icons::ON_ACCENT, 18);
    play_button.set_valign(gtk4::Align::Center);
    play_button.add_css_class("accent");
    play_button.add_css_class("play-button");
    app.register_sensitive(&play_button);
    app.state.borrow_mut().bottom_play_button = Some(play_button.clone());
    {
        let app_play = app.clone();
        play_button.connect_clicked(move |_| {
            crate::pages::servers::launch_default(&app_play);
        });
    }
    bottom_bar.append(&play_button);

    // Bottom log panel.
    let log_panel = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(6)
        .margin_top(8)
        .margin_bottom(8)
        .margin_start(14)
        .margin_end(14)
        .build();
    log_panel.add_css_class("log-panel");
    let log_header = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .build();
    let log_title = gtk4::Label::builder()
        .label("Activity log")
        .halign(gtk4::Align::Start)
        .build();
    log_title.add_css_class("title-4");
    log_header.append(&log_title);
    let log_count = gtk4::Label::builder()
        .label("0 lines")
        .halign(gtk4::Align::Start)
        .hexpand(true)
        .build();
    log_count.add_css_class("muted");
    log_header.append(&log_count);
    let clear_button = gtk4::Button::with_label("Clear");
    clear_button.add_css_class("flat");
    log_header.append(&clear_button);
    log_panel.append(&log_header);

    let log_buffer = gtk4::TextBuffer::new(None);
    for (name, color) in [
        ("log-success", "#4ADE80"),
        ("log-error", "#F87171"),
        ("log-warn", "#FBBF24"),
        ("log-step", "#93C5FD"),
        ("log-muted", "#8B93A3"),
    ] {
        log_buffer.create_tag(Some(name), &[("foreground", &color)]);
    }
    let log_view = gtk4::TextView::builder()
        .buffer(&log_buffer)
        .editable(false)
        .cursor_visible(false)
        .wrap_mode(gtk4::WrapMode::WordChar)
        .hexpand(true)
        .build();
    log_view.add_css_class("log-view");
    let log_scroll = gtk4::ScrolledWindow::builder()
        .child(&log_view)
        .hexpand(true)
        .height_request(104)
        .build();
    log_scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
    log_panel.append(&log_scroll);
    {
        let mut state = app.state.borrow_mut();
        state.log_buffer = Some(log_buffer);
        state.log_view = Some(log_view);
        state.log_count_label = Some(log_count);
    }

    let app_clear = app.clone();
    clear_button.connect_clicked(move |_| {
        app_clear.state.borrow_mut().clear_log();
    });

    // Assemble: sidebar (full height, capped width) beside a right
    // column holding only the header bar + page stack, then the
    // full-width bottom bar and log panel underneath both.
    let right = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .hexpand(true)
        .vexpand(true)
        .build();
    right.append(&header);
    right.append(&stack);

    let body = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .hexpand(true)
        .vexpand(true)
        .build();
    body.append(&sidebar);
    body.append(&right);

    let outer = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .hexpand(true)
        .vexpand(true)
        .build();
    outer.append(&body);
    outer.append(&bottom_bar);
    outer.append(&log_panel);
    window.set_content(Some(&outer));

    // Initial tab from RUNT_GUI_TAB (default Home).
    let initial = initial_tab();
    app.show_tab(initial);
    update_status_bar(&app);

    app.log_local("Runt ready.");

    // Drain worker events on the GTK thread.
    let app_drain = app.clone();
    gtk4::glib::timeout_add_local(Duration::from_millis(50), move || {
        drain_events(&app_drain, &events_rx);
        crate::widgets::tick_centered_columns();
        app_drain.tick_home_float();
        update_hud(&app_drain);
        gtk4::glib::ControlFlow::Continue
    });

    crate::pages::updates::refresh_status(&app);

    // Background update checks: once at startup, then every 6 hours.
    crate::pages::updates::background_check(&app);
    gtk4::glib::timeout_add_seconds_local(6 * 3600, {
        let app_p = app.clone();
        move || {
            crate::pages::updates::background_check(&app_p);
            gtk4::glib::ControlFlow::Continue
        }
    });

    window.present();
}
