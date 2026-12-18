// SPDX-License-Identifier: GPL-3.0-or-later
//! App handle, shared state and worker-to-UI events.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};

use gtk4::prelude::*;
use runt_core::config::Config;

use crate::backend::GuiUi;

/// Events from worker threads to the GTK thread.
pub enum GuiEvent {
    Line(String),
    StepStarted(String),
    StepFinished(String, bool),
    Confirm {
        prompt: String,
        reply: Sender<bool>,
    },
    Prompt {
        prompt: String,
        fallback: String,
        reply: Sender<String>,
    },
    Select {
        title: String,
        options: Vec<String>,
        reply: Sender<usize>,
    },
    UpdateChecked(String),
    PayloadChecked(String, bool),
    RobloxChecked(String, bool),
    RefreshInstances,
    RefreshFastFlags,
    ServersChanged,
    ServerInfo(runt_core::serverwatch::ServerInfo),
    ServerLeave,
    Done,
}

/// Player-facing game/graphics preferences edited on the Game and
/// Graphics pages. Persisted as pretty JSON to
/// `<install>/gui-settings.json`; missing/invalid files fall back to
/// the defaults. `fps_limit` (FastFlag), the present mode and render
/// scale/filter (Rosemary env vars), the ping overlay and the Discord
/// RPC settings take effect today.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct GameSettings {
    pub window_w: u32,
    pub window_h: u32,
    pub high_dpi: bool,
    pub window_title: String,
    pub system_cursor: bool,
    /// Stick deadzone as a 0..=1 fraction.
    pub stick_deadzone: f64,
    /// "Roblox" | "60" | "120" | "144" | "240" | "Unlimited".
    pub fps_limit: String,
    pub vsync: bool,
    /// "Auto" | "FIFO" | "Immediate".
    pub present_mode: String,
    pub render_scale: String,
    /// "Linear" | "Nearest" — present-blit filter for scaled rendering.
    pub present_filter: String,
    pub overlay_ping: bool,
    /// "Bottom left" | "Bottom right" | "Top left" | "Top right".
    pub overlay_position: String,
    /// "0.5 s" | "1 s" | "2 s".
    pub overlay_update: String,
    /// Discord Rich Presence (local IPC only; see core `discord_rpc`).
    pub discord_rpc: bool,
    /// Discord application id for the presence; defaults to Roblox's
    /// official app id, replaceable with your own Discord app's id.
    pub discord_client_id: String,
    /// `details` template — see `discord_rpc::RpcSettings`.
    pub discord_details: String,
    /// `state` template (empty omits the line).
    pub discord_state: String,
    /// Show elapsed play time from the join moment.
    pub discord_show_elapsed: bool,
    /// Use the game's icon thumbnail as the large presence image.
    pub discord_show_game_icon: bool,
    /// Use the player's Roblox avatar/name as the small presence image.
    pub discord_show_account: bool,
    /// Show "Join server" / "See game page" buttons.
    pub discord_show_buttons: bool,
}

impl Default for GameSettings {
    fn default() -> Self {
        Self {
            window_w: 1280,
            window_h: 720,
            high_dpi: false,
            window_title: "Roblox".to_string(),
            system_cursor: false,
            stick_deadzone: 0.0,
            fps_limit: "Roblox".to_string(),
            vsync: false,
            present_mode: "Auto".to_string(),
            render_scale: "Native (100%)".to_string(),
            present_filter: "Linear".to_string(),
            overlay_ping: true,
            overlay_position: "Bottom left".to_string(),
            overlay_update: "0.5 s".to_string(),
            discord_rpc: false,
            discord_client_id: runt_core::discord_rpc::OFFICIAL_CLIENT_ID.to_string(),
            discord_details: "{title} — {game}".to_string(),
            discord_state: "{location}".to_string(),
            discord_show_elapsed: true,
            discord_show_game_icon: true,
            discord_show_account: false,
            discord_show_buttons: true,
        }
    }
}

/// `<install>/gui-settings.json`
pub fn game_settings_path(cfg: &Config) -> std::path::PathBuf {
    std::path::Path::new(&cfg.install_dir).join("gui-settings.json")
}

/// Load game settings; missing/invalid file yields the defaults.
pub fn load_game_settings(cfg: &Config) -> GameSettings {
    match std::fs::read_to_string(game_settings_path(cfg)) {
        Ok(raw) => serde_json::from_str(&raw).unwrap_or_default(),
        Err(_) => GameSettings::default(),
    }
}

/// Save game settings (best-effort atomic tmp+rename, pretty JSON).
/// Failures are ignored: a settings page must never crash the GUI.
pub fn save_game_settings(cfg: &Config, settings: &GameSettings) {
    let path = game_settings_path(cfg);
    let Some(dir) = path.parent() else { return };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let Ok(body) = serde_json::to_string_pretty(settings) else {
        return;
    };
    let tmp = dir.join(".gui-settings.json.tmp");
    if std::fs::write(&tmp, body).is_err() {
        return;
    }
    let _ = std::fs::rename(&tmp, &path);
}

/// All mutable UI state living on the GTK thread. Widget references are
/// kept here so state refreshes (reset, busy toggles, log appends) can
/// reach the widgets that need them.
pub struct AppState {
    pub cfg: Config,
    pub check_opiumware: bool,
    pub check_vanilla_only: bool,
    pub busy_label: String,

    pub launch_targets: Vec<runt_core::launch::Target>,
    pub instances: Vec<runt_core::instances::Instance>,
    pub fastflags: runt_core::fastflags::FlagMap,
    /// Cancellation flag for the running server-watch thread, if any.
    /// Only touched on the GTK thread (App helpers below).
    pub serverwatch_cancel: Option<Arc<AtomicBool>>,
    pub instances_list: Option<gtk4::ListBox>,
    pub cached_versions_list: Option<gtk4::ListBox>,
    pub pin_label: Option<gtk4::Label>,
    pub last_installed_label: Option<gtk4::Label>,
    pub pin_current_button: Option<gtk4::Button>,
    pub fastflags_list: Option<gtk4::ListBox>,
    pub diagnostics_rows: Vec<(String, String)>,
    pub rosemary_status_text: String,
    pub update_status_text: String,

    /// Switches by setting key; the same setting appears on both the
    /// Install and Settings pages, hence a Vec per key.
    pub switch_refs: HashMap<&'static str, Vec<gtk4::Switch>>,
    pub no_base_warnings: Vec<gtk4::Label>,
    pub install_dir_entries: Vec<gtk4::Entry>,
    pub install_dir_syncing: bool,
    pub roblox_version_entry: Option<gtk4::Entry>,
    pub roblox_hint_label: Option<gtk4::Label>,
    pub rosemary_version_entry: Option<gtk4::Entry>,
    pub rosemary_ref_entry: Option<gtk4::Entry>,
    pub uninstall_dir_label: Option<gtk4::Label>,
    pub update_status_label: Option<gtk4::Label>,
    pub opiumware_payload_label: Option<gtk4::Label>,
    pub opiumware_update_button: Option<gtk4::Button>,
    pub roblox_update_label: Option<gtk4::Label>,
    pub roblox_update_button: Option<gtk4::Button>,
    pub home_update_banner: Option<gtk4::Box>,
    pub home_update_label: Option<gtk4::Label>,
    pub home_update_button: Option<gtk4::Button>,
    pub updates_dot: Option<gtk4::Label>,
    pub rosemary_status_label: Option<gtk4::Label>,
    pub launch_list: Option<gtk4::ListBox>,
    pub diagnostics_list: Option<gtk4::ListBox>,

    pub status_spinner: Option<gtk4::Spinner>,
    pub status_label: Option<gtk4::Label>,
    pub status_sublabel: Option<gtk4::Label>,
    pub status_dot: Option<gtk4::Label>,
    /// Bottom-bar "Download" link (visible only when nothing is
    /// installed) and the accent Play button, both refreshed by
    /// `window::update_status_bar`.
    pub status_download_button: Option<gtk4::Button>,
    pub bottom_play_button: Option<gtk4::Button>,
    /// Home hero primary buttons + note under them, toggled by
    /// `pages::home::refresh` from the installed-target list.
    pub home_primary_install: Option<gtk4::Button>,
    pub home_primary_play: Option<gtk4::Button>,
    pub home_primary_note: Option<gtk4::Label>,

    /// Whether launches should start the server-region watcher (the
    /// bottom-bar "Server region popup" switch; default on).
    pub server_watch_enabled: bool,
    /// Page stack and nav-row boxes, wired up by `window.rs` so any
    /// page can switch tabs via `App::show_tab`.
    pub nav_stack: Option<gtk4::Stack>,
    pub nav_row_boxes: Vec<(&'static str, gtk4::Widget)>,
    /// Sidebar nav icon images by tab id (+ Lucide name), retinted by
    /// `show_tab` between inactive/active states.
    pub nav_icons: Vec<(&'static str, &'static str, gtk4::Image)>,
    /// Home hero logo container, floated by the drain tick.
    pub home_logo_box: Option<gtk4::Box>,
    pub home_float_start: std::time::Instant,
    /// Servers page history list and Home page below-hero container,
    /// rebuilt by their `refresh` functions on tab switches.
    pub servers_list: Option<gtk4::ListBox>,
    pub home_below_box: Option<gtk4::Box>,

    pub log_buffer: Option<gtk4::TextBuffer>,
    pub log_view: Option<gtk4::TextView>,
    pub log_count_label: Option<gtk4::Label>,
    pub log_line_count: usize,
    pub step_stack: Vec<i32>,

    /// Game/Graphics page preferences (see `GameSettings`).
    pub game_settings: GameSettings,
    /// Most recent server sighting from the watcher (drives the HUD).
    pub last_server_info: Option<runt_core::serverwatch::ServerInfo>,
    /// Executor/client id for the active server watch (e.g. "vanilla", "opiumware").
    pub current_watch_executor: Option<String>,
    /// Floating ping HUD window and its label (built in window.rs).
    pub hud_window: Option<gtk4::Window>,
    pub hud_ping_label: Option<gtk4::Label>,
    pub hud_last_update: Option<std::time::Instant>,
    pub hud_position_applied: Option<String>,
    /// Sender to the Discord RPC service thread, while one is running.
    pub discord_rpc_tx: Option<std::sync::mpsc::Sender<runt_core::discord_rpc::Command>>,
}

impl AppState {
    pub fn new(cfg: Config) -> Self {
        let launch_targets = runt_core::launch::installed(&cfg);
        let instances = runt_core::instances::load_instances(&cfg);
        let fastflags = runt_core::fastflags::load_flags(&cfg);
        let game_settings = load_game_settings(&cfg);
        Self {
            cfg,
            game_settings,
            check_opiumware: true,
            check_vanilla_only: false,
            busy_label: String::new(),
            launch_targets,
            instances,
            fastflags,
            serverwatch_cancel: None,
            instances_list: None,
            cached_versions_list: None,
            pin_label: None,
            last_installed_label: None,
            pin_current_button: None,
            fastflags_list: None,
            diagnostics_rows: Vec::new(),
            rosemary_status_text: String::new(),
            update_status_text: "Not checked yet.".to_string(),
            switch_refs: HashMap::new(),
            no_base_warnings: Vec::new(),
            install_dir_entries: Vec::new(),
            install_dir_syncing: false,
            roblox_version_entry: None,
            roblox_hint_label: None,
            rosemary_version_entry: None,
            rosemary_ref_entry: None,
            uninstall_dir_label: None,
            update_status_label: None,
            opiumware_payload_label: None,
            opiumware_update_button: None,
            roblox_update_label: None,
            roblox_update_button: None,
            home_update_banner: None,
            home_update_label: None,
            home_update_button: None,
            updates_dot: None,
            rosemary_status_label: None,
            launch_list: None,
            diagnostics_list: None,
            status_spinner: None,
            status_label: None,
            status_sublabel: None,
            status_dot: None,
            status_download_button: None,
            bottom_play_button: None,
            home_primary_install: None,
            home_primary_play: None,
            home_primary_note: None,
            server_watch_enabled: true,
            nav_stack: None,
            nav_row_boxes: Vec::new(),
            nav_icons: Vec::new(),
            home_logo_box: None,
            home_float_start: std::time::Instant::now(),
            servers_list: None,
            home_below_box: None,
            log_buffer: None,
            log_view: None,
            log_count_label: None,
            log_line_count: 0,
            step_stack: Vec::new(),
            last_server_info: None,
            current_watch_executor: None,
            hud_window: None,
            hud_ping_label: None,
            hud_last_update: None,
            hud_position_applied: None,
            discord_rpc_tx: None,
        }
    }

    /// Clone of the session config for a worker thread. Interactive runs
    /// never assume a destructive yes.
    pub fn cfg_snapshot(&self) -> Config {
        let mut cfg = self.cfg.clone();
        cfg.assume_yes = false;
        cfg.interactive = true;
        cfg
    }

    pub fn install_executors(&self) -> Vec<String> {
        if self.check_vanilla_only {
            return vec!["vanilla".to_string()];
        }
        if self.check_opiumware {
            return vec!["opiumware".to_string()];
        }
        vec!["opiumware".to_string()]
    }

    fn roblox_hint(cfg: &Config) -> String {
        if cfg.roblox_version_explicit {
            cfg.roblox_version.clone()
        } else {
            format!("latest (vanilla), {} (executors)", cfg.roblox_version)
        }
    }

    /// Push cfg-derived values into every registered widget. Used after a
    /// settings reset. Switch handlers assign absolutes, so programmatic
    /// `set_active` re-entry converges harmlessly.
    pub fn refresh_mirrored(&mut self) {
        let install_dir = self.cfg.install_dir.clone();
        self.install_dir_syncing = true;
        for entry in &self.install_dir_entries {
            if entry.text() != install_dir.as_str() {
                entry.set_text(&install_dir);
            }
        }
        self.install_dir_syncing = false;
        if let Some(entry) = &self.roblox_version_entry {
            entry.set_text(&self.cfg.roblox_version.clone());
        }
        if let Some(label) = &self.roblox_hint_label {
            label.set_text(&format!(
                "Roblox version \u{00b7} {}",
                Self::roblox_hint(&self.cfg)
            ));
        }
        if let Some(entry) = &self.rosemary_version_entry {
            entry.set_text(&self.cfg.rosemary_version.clone());
        }
        if let Some(entry) = &self.rosemary_ref_entry {
            entry.set_text(&self.cfg.rosemary_ref.clone());
        }
        if let Some(label) = &self.uninstall_dir_label {
            label.set_text(&format!("Install directory: {}", self.cfg.install_dir));
        }
        let no_base = self.cfg.no_base;
        for warning in &self.no_base_warnings {
            warning.set_visible(no_base);
        }
        let values: [(&str, bool); 5] = [
            ("launch_after", !self.cfg.no_launch),
            ("create_shortcuts", !self.cfg.no_shortcuts),
            ("download_base", !self.cfg.no_base),
            ("build_rosemary", self.cfg.build_rosemary),
            ("allow_stock_rosemary", self.cfg.allow_stock_rosemary),
        ];
        for (key, value) in values {
            if let Some(switches) = self.switch_refs.get(key) {
                for switch in switches {
                    switch.set_active(value);
                }
            }
        }
    }

    pub fn sync_switch(&self, key: &str, value: bool) {
        if let Some(switches) = self.switch_refs.get(key) {
            for switch in switches {
                if switch.is_active() != value {
                    switch.set_active(value);
                }
            }
        }
    }

    fn log_tag_for(line: &str) -> Option<&'static str> {
        if line.starts_with('\u{2713}') {
            Some("log-success")
        } else if line.starts_with("x ") || line == "x" {
            Some("log-error")
        } else if line.starts_with('!') {
            Some("log-warn")
        } else if line.starts_with("->") {
            Some("log-step")
        } else if line.starts_with("==") {
            Some("log-muted")
        } else {
            None
        }
    }

    pub fn append_log(&mut self, line: &str) {
        let Some(buffer) = self.log_buffer.clone() else {
            return;
        };
        let text = format!("{line}\n");
        let mut iter = buffer.end_iter();
        match Self::log_tag_for(line) {
            Some(tag) => buffer.insert_with_tags_by_name(&mut iter, &text, &[tag]),
            None => buffer.insert(&mut iter, &text),
        }
        self.log_line_count += 1;
        self.update_log_count();
        self.scroll_log_to_end();
    }

    /// Append a step line, recording its start offset for in-place
    /// replacement when the step finishes.
    pub fn append_step_started(&mut self, message: &str) {
        let Some(buffer) = self.log_buffer.clone() else {
            return;
        };
        let mut iter = buffer.end_iter();
        let offset = iter.offset();
        buffer.insert_with_tags_by_name(&mut iter, &format!("-> {message}\n"), &["log-step"]);
        self.step_stack.push(offset);
        self.log_line_count += 1;
        self.update_log_count();
        self.scroll_log_to_end();
    }

    pub fn finish_step(&mut self, message: &str, ok: bool) {
        let Some(buffer) = self.log_buffer.clone() else {
            return;
        };
        let mark = if ok { "\u{2713}" } else { "x" };
        let replacement = format!("{mark} {message}");
        let tag = if ok { "log-success" } else { "log-error" };
        if let Some(offset) = self.step_stack.pop() {
            let mut start = buffer.iter_at_offset(offset);
            let mut end = start.clone();
            end.forward_to_line_end();
            buffer.delete(&mut start, &mut end);
            buffer.insert_with_tags_by_name(&mut start, &replacement, &[tag]);
        } else {
            self.append_log(&replacement);
            return;
        }
        self.scroll_log_to_end();
    }

    pub fn clear_log(&mut self) {
        if let Some(buffer) = &self.log_buffer {
            buffer.set_text("");
        }
        self.step_stack.clear();
        self.log_line_count = 0;
        self.update_log_count();
    }

    fn update_log_count(&self) {
        if let Some(label) = &self.log_count_label {
            label.set_text(&if self.log_line_count == 1 {
                "1 line".to_string()
            } else {
                format!("{} lines", self.log_line_count)
            });
        }
    }

    fn scroll_log_to_end(&self) {
        if let (Some(buffer), Some(view)) = (&self.log_buffer, &self.log_view) {
            let mut iter = buffer.end_iter();
            view.scroll_to_iter(&mut iter, 0.0, false, 0.0, 1.0);
        }
    }
}

/// Handle to the whole application, cloned into every closure.
#[derive(Clone)]
pub struct App {
    pub window: adw::ApplicationWindow,
    pub state: Rc<RefCell<AppState>>,
    pub events_tx: Sender<GuiEvent>,
    pub busy: std::sync::Arc<AtomicBool>,
    pub sensitive: Rc<RefCell<Vec<gtk4::Widget>>>,
}

/// Short human label for the installed/pinned Roblox client: the last
/// installed human version when recorded, else the pinned upload with
/// its `version-` prefix stripped (truncated), else the built-in pin.
pub fn roblox_version_display(cfg: &Config) -> String {
    fn short_upload(upload: &str) -> String {
        let stripped = upload
            .trim()
            .strip_prefix("version-")
            .unwrap_or(upload.trim());
        stripped.chars().take(12).collect()
    }
    if let Some(last) = runt_core::versions::load_last_installed(cfg) {
        if !last.version.trim().is_empty() {
            return last.version.trim().to_string();
        }
    }
    let pinned = cfg.roblox_version.trim();
    if !pinned.is_empty() && pinned != "latest" {
        return short_upload(pinned);
    }
    short_upload(runt_core::config::DEFAULT_ROBLOX_VERSION)
}

impl App {
    /// Switch the visible page, restyle the active nav row, and refresh
    /// the Home / Servers pages so their cards reflect fresh state.
    pub fn show_tab(&self, id: &str) {
        let (stack, row_boxes, nav_icons) = {
            let state = self.state.borrow();
            (
                state.nav_stack.clone(),
                state.nav_row_boxes.clone(),
                state.nav_icons.clone(),
            )
        };
        if let Some(stack) = &stack {
            stack.set_visible_child_name(id);
        }
        for (entry_id, row_box) in &row_boxes {
            if *entry_id == id {
                row_box.add_css_class("active");
            } else {
                row_box.remove_css_class("active");
            }
        }
        for (entry_id, icon_name, icon) in &nav_icons {
            crate::icons::set_nav_tint(icon, icon_name, *entry_id == id);
        }
        match id {
            "home" => {
                crate::pages::home::refresh(self);
                crate::window::update_status_bar(self);
            }
            "servers" => crate::pages::servers::refresh(self),
            _ => {}
        }
    }

    pub fn gui_ui(&self) -> GuiUi {
        GuiUi {
            tx: self.events_tx.clone(),
        }
    }

    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    pub fn set_busy(&self, busy: bool) {
        self.busy.store(busy, Ordering::SeqCst);
        {
            let state = self.state.borrow();
            if let Some(spinner) = &state.status_spinner {
                spinner.set_spinning(busy);
                spinner.set_visible(busy);
            }
            if let Some(dot) = &state.status_dot {
                dot.set_visible(!busy);
            }
            if busy {
                // The not-installed subline/download link yield to the
                // spinner; `update_status_bar` restores them on Done.
                if let Some(sub) = &state.status_sublabel {
                    sub.set_visible(false);
                }
                if let Some(button) = &state.status_download_button {
                    button.set_visible(false);
                }
            }
            if let Some(label) = &state.status_label {
                if busy {
                    let name = if state.busy_label.is_empty() {
                        "Working".to_string()
                    } else {
                        state.busy_label.clone()
                    };
                    label.set_text(&format!("{name}\u{2026}"));
                } else {
                    label.set_text("Ready to play");
                }
            }
            // status_sublabel / download link are restored by
            // `window::update_status_bar` (called right after
            // `set_busy(false)` on Done, and at build).
        }
        for widget in self.sensitive.borrow().iter() {
            widget.set_sensitive(!busy);
        }
    }

    pub fn register_sensitive(&self, w: &impl gtk4::glib::object::IsA<gtk4::Widget>) {
        let widget: gtk4::Widget = w.as_ref().clone();
        self.sensitive.borrow_mut().push(widget);
    }

    /// Run `job` on a worker thread with a `GuiUi`, marking the UI busy
    /// until the `Done` event drains. No-op while another job runs.
    pub fn spawn_worker<F: FnOnce(GuiUi) + Send + 'static>(&self, job: F) {
        if self.is_busy() {
            return;
        }
        self.set_busy(true);
        let gui = self.gui_ui();
        let tx = self.events_tx.clone();
        std::thread::spawn(move || {
            job(gui);
            let _ = tx.send(GuiEvent::Done);
        });
    }

    /// Like `spawn_worker`, but the job returns a result which is logged
    /// as `{label} complete.` / `{label} failed: ...`.
    pub fn spawn_result<F>(&self, label: &str, job: F)
    where
        F: FnOnce(&GuiUi) -> anyhow::Result<()> + Send + 'static,
    {
        if self.is_busy() {
            return;
        }
        self.state.borrow_mut().busy_label = label.to_string();
        let label = label.to_string();
        self.spawn_worker(move |gui| match job(&gui) {
            Ok(()) => gui.success(&format!("{label} complete.")),
            Err(err) => gui.error(&format!("{label} failed: {err:#}")),
        });
    }

    /// Gentle home-hero float, driven by the 50 ms drain tick in
    /// `window.rs`: while Home is the visible page, shift the logo
    /// container by a few px on a ~3 s sine. Off-Home this is a no-op
    /// (and costs nothing beyond the visible-child check).
    pub fn tick_home_float(&self) {
        let (logo, start) = {
            let state = self.state.borrow();
            let Some(logo) = state.home_logo_box.clone() else {
                return;
            };
            let is_home = state
                .nav_stack
                .as_ref()
                .and_then(|stack| stack.visible_child_name())
                .map(|name| name.as_str() == "home")
                .unwrap_or(false);
            if !is_home {
                return;
            }
            (logo, state.home_float_start)
        };
        let elapsed = start.elapsed().as_secs_f64();
        // 4px baseline keeps the margin non-negative (a negative
        // margin makes GtkBox warn about shrinking below minimum).
        let offset = 4.0 + (elapsed * std::f64::consts::TAU / 3.0).sin() * 4.0;
        logo.set_margin_top(offset.round() as i32);
    }

    /// Append a log line directly. GTK thread only.
    pub fn log_local(&self, line: &str) {
        self.state.borrow_mut().append_log(line);
    }

    pub fn cfg_snapshot(&self) -> Config {
        self.state.borrow().cfg_snapshot()
    }

    /// Persist the current game settings to `gui-settings.json`.
    /// Clones under a short borrow so page handlers never hold the
    /// state lock across file I/O.
    pub fn save_game_settings(&self) {
        let (cfg, settings) = {
            let state = self.state.borrow();
            (state.cfg.clone(), state.game_settings.clone())
        };
        save_game_settings(&cfg, &settings);
    }

    /// Mutate one game-settings field and persist immediately.
    pub fn update_game_settings(&self, mutate: impl FnOnce(&mut GameSettings)) {
        {
            let mut state = self.state.borrow_mut();
            mutate(&mut state.game_settings);
        }
        self.save_game_settings();
    }

    /// Reflect the VSync / present-mode settings in the
    /// `ROSEMARY_METAL_PRESENTATION_MODE` env var inherited by
    /// launches from this process. VSync forces FIFO; otherwise the
    /// present-mode choice maps FIFO/Immediate, and Auto clears the
    /// variable (launcher defaults apply).
    pub fn apply_present_mode(&self) {
        let effective = {
            let settings = &self.state.borrow().game_settings;
            if settings.vsync {
                "fifo".to_string()
            } else {
                match settings.present_mode.as_str() {
                    "FIFO" => "fifo".to_string(),
                    "Immediate" => "immediate".to_string(),
                    _ => String::new(),
                }
            }
        };
        // SAFETY: called from the GTK main thread (startup and dropdown
        // handlers); the mutation is inherited by launcher spawns.
        unsafe {
            if effective.is_empty() {
                std::env::remove_var("ROSEMARY_METAL_PRESENTATION_MODE");
            } else {
                std::env::set_var("ROSEMARY_METAL_PRESENTATION_MODE", effective);
            }
        }
    }

    /// Push the render-scale / present-filter settings into the
    /// environment launches inherit (`ROSEMARY_RENDER_SCALE` scales
    /// the guest's backing store in Rosemary; the presenter blits it
    /// back up with the chosen filter). Native scale unsets both.
    pub fn apply_render_scale(&self) {
        let (scale, filter) = {
            let settings = &self.state.borrow().game_settings;
            let scale = match settings.render_scale.as_str() {
                "Balanced (77%)" => "0.77",
                "Quality (67%)" => "0.67",
                "Performance (50%)" => "0.5",
                "Ultra Performance (33%)" => "0.33",
                _ => "",
            };
            let filter = if settings.present_filter == "Nearest" {
                "nearest"
            } else {
                ""
            };
            (scale, filter)
        };
        // SAFETY: same call sites as `apply_present_mode`.
        unsafe {
            if scale.is_empty() {
                std::env::remove_var("ROSEMARY_RENDER_SCALE");
            } else {
                std::env::set_var("ROSEMARY_RENDER_SCALE", scale);
            }
            if filter.is_empty() {
                std::env::remove_var("ROSEMARY_PRESENT_FILTER");
            } else {
                std::env::set_var("ROSEMARY_PRESENT_FILTER", filter);
            }
        }
    }

    /// Snapshot the Discord RPC settings from `GameSettings`.
    fn discord_rpc_settings(&self) -> runt_core::discord_rpc::RpcSettings {
        let s = &self.state.borrow().game_settings;
        runt_core::discord_rpc::RpcSettings {
            enabled: s.discord_rpc,
            client_id: s.discord_client_id.clone(),
            details: s.discord_details.clone(),
            state: s.discord_state.clone(),
            show_elapsed: s.discord_show_elapsed,
            show_game_icon: s.discord_show_game_icon,
            show_account: s.discord_show_account,
            show_buttons: s.discord_show_buttons,
        }
    }

    /// Start, reconfigure or stop the Discord RPC service thread to
    /// match the persisted settings. Safe to call on every settings
    /// change and once at startup. GTK thread only.
    pub fn sync_discord_rpc(&self) {
        let settings = self.discord_rpc_settings();
        let existing = self.state.borrow().discord_rpc_tx.clone();
        match (settings.enabled, existing) {
            (true, Some(tx)) => {
                let _ = tx.send(runt_core::discord_rpc::Command::SetSettings(settings));
                self.replay_discord_join(&tx);
            }
            (true, None) => {
                let tx = runt_core::discord_rpc::spawn(self.cfg_snapshot());
                let _ = tx.send(runt_core::discord_rpc::Command::SetSettings(settings));
                self.replay_discord_join(&tx);
                self.state.borrow_mut().discord_rpc_tx = Some(tx);
            }
            (false, Some(tx)) => {
                let _ = tx.send(runt_core::discord_rpc::Command::Clear);
                // Dropping our sender ends the service thread.
                self.state.borrow_mut().discord_rpc_tx = None;
            }
            (false, None) => {}
        }
    }

    /// Re-send the server currently being played (if any) so enabling
    /// RPC mid-game shows presence immediately instead of waiting for
    /// the next join. The service dedupes identical joins, so this
    /// is a no-op when the presence is already up. GTK thread only.
    fn replay_discord_join(&self, tx: &std::sync::mpsc::Sender<runt_core::discord_rpc::Command>) {
        if let Some(info) = self.state.borrow().last_server_info.clone() {
            let executor = self.state.borrow().current_watch_executor.clone();
            let _ = tx.send(runt_core::discord_rpc::Command::Join(discord_join_info(
                &info,
                executor.as_deref(),
            )));
        }
    }

    /// Clear the shown Discord presence (the game session ended).
    /// GTK thread only.
    pub fn clear_discord_rpc(&self) {
        if let Some(tx) = self.state.borrow().discord_rpc_tx.clone() {
            let _ = tx.send(runt_core::discord_rpc::Command::Clear);
        }
    }

    /// Start (or restart) the server-watch thread for `prefix_dir`.
    /// Any previous watcher is cancelled first. GTK thread only.
    pub fn start_server_watch(&self, cfg: Config, prefix_dir: String, executor: Option<String>) {
        self.clear_discord_rpc();
        if let Some(previous) = self.state.borrow().serverwatch_cancel.clone() {
            previous.store(true, Ordering::SeqCst);
        }
        {
            let mut state = self.state.borrow_mut();
            state.current_watch_executor = executor.clone();
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let tx = self.events_tx.clone();
        let tx_leave = self.events_tx.clone();
        // Detach: dropping the JoinHandle lets the thread run on; the
        // cancel flag above is how it is stopped.
        let _handle = runt_core::serverwatch::spawn_with_events(
            cfg,
            prefix_dir,
            cancel.clone(),
            move |info| {
                let _ = tx.send(GuiEvent::ServerInfo(info));
            },
            move || {
                let _ = tx_leave.send(GuiEvent::ServerLeave);
            },
        );
        self.state.borrow_mut().serverwatch_cancel = Some(cancel);
    }

    /// Cancel the running server-watch thread, if any. GTK thread only.
    pub fn stop_server_watch(&self) {
        self.clear_discord_rpc();
        if let Some(cancel) = self.state.borrow().serverwatch_cancel.clone() {
            cancel.store(true, Ordering::SeqCst);
        }
        self.state.borrow_mut().current_watch_executor = None;
    }

    /// Reload the instance registry from core into state. GTK thread only;
    /// page builders read `state.instances` when rebuilding their rows.
    pub fn reload_instances(&self) {
        let instances = {
            let state = self.state.borrow();
            runt_core::instances::load_instances(&state.cfg)
        };
        self.state.borrow_mut().instances = instances;
    }

    /// Reload the persistent FastFlags map from core into state.
    pub fn reload_fastflags(&self) {
        let flags = {
            let state = self.state.borrow();
            runt_core::fastflags::load_flags(&state.cfg)
        };
        self.state.borrow_mut().fastflags = flags;
    }
}

/// Map a watcher sighting onto the RPC service's join record.
fn discord_join_info(
    info: &runt_core::serverwatch::ServerInfo,
    executor: Option<&str>,
) -> runt_core::discord_rpc::JoinInfo {
    runt_core::discord_rpc::JoinInfo {
        place_id: info.place_id.clone(),
        job_id: info.job_id.clone(),
        user_id: info.user_id.clone(),
        ip: info.ip.clone(),
        city: info.city.clone(),
        country: info.country.clone(),
        ping_ms: info.ping_ms,
        executor: executor.unwrap_or("").to_string(),
    }
}

/// Drain every pending event. GTK thread only; called from the window's
/// glib timeout and the dialog presenters.
pub fn drain_events(app: &App, rx: &Receiver<GuiEvent>) {
    while let Ok(event) = rx.try_recv() {
        match event {
            GuiEvent::Line(text) => app.log_local(&text),
            GuiEvent::StepStarted(message) => {
                app.state.borrow_mut().append_step_started(&message);
            }
            GuiEvent::StepFinished(message, ok) => {
                app.state.borrow_mut().finish_step(&message, ok);
            }
            GuiEvent::Confirm { prompt, reply } => {
                let parent: gtk4::Widget = app.window.clone().upcast();
                crate::dialogs::present_confirm(&parent, &prompt, reply);
            }
            GuiEvent::Prompt {
                prompt,
                fallback,
                reply,
            } => {
                let parent: gtk4::Widget = app.window.clone().upcast();
                crate::dialogs::present_prompt(&parent, &prompt, &fallback, reply);
            }
            GuiEvent::Select {
                title,
                options,
                reply,
            } => {
                let parent: gtk4::Widget = app.window.clone().upcast();
                crate::dialogs::present_select(&parent, &title, &options, reply);
            }
            GuiEvent::UpdateChecked(text) => {
                app.state.borrow_mut().update_status_text = text;
                crate::pages::updates::refresh_status(app);
            }
            GuiEvent::PayloadChecked(text, available) => {
                let state = app.state.borrow_mut();
                if let Some(label) = &state.opiumware_payload_label {
                    label.set_text(&text);
                    if available {
                        label.add_css_class("update-available");
                    } else {
                        label.remove_css_class("update-available");
                    }
                }
                if let Some(button) = &state.opiumware_update_button {
                    button.set_sensitive(available);
                }
            }
            GuiEvent::RobloxChecked(text, available) => {
                let state = app.state.borrow_mut();
                if let Some(label) = &state.roblox_update_label {
                    label.set_text(&text);
                    if available {
                        label.add_css_class("update-available");
                    } else {
                        label.remove_css_class("update-available");
                    }
                }
                if let Some(button) = &state.roblox_update_button {
                    button.set_sensitive(available);
                }
                if let Some(label) = &state.home_update_label {
                    label.set_text(&text);
                }
                if let Some(banner) = &state.home_update_banner {
                    banner.set_visible(available);
                }
                if let Some(button) = &state.home_update_button {
                    button.set_sensitive(available);
                }
            }
            GuiEvent::RefreshInstances => {
                app.reload_instances();
                let cfg = app.state.borrow().cfg.clone();
                app.state.borrow_mut().launch_targets = runt_core::launch::installed(&cfg);
                crate::pages::instances::refresh_instances(app);
            }
            GuiEvent::RefreshFastFlags => {
                app.reload_fastflags();
                crate::pages::fastflags::refresh_fastflags(app);
            }
            GuiEvent::ServersChanged => {
                crate::pages::servers::refresh(app);
                crate::pages::home::refresh(app);
            }
            GuiEvent::ServerInfo(info) => {
                let tx = app.state.borrow().discord_rpc_tx.clone();
                let executor = app.state.borrow().current_watch_executor.clone();
                if let Some(tx) = tx {
                    let _ = tx.send(runt_core::discord_rpc::Command::Join(discord_join_info(
                        &info,
                        executor.as_deref(),
                    )));
                }
                app.state.borrow_mut().last_server_info = Some(info);
                crate::window::update_hud(app);
            }
            GuiEvent::ServerLeave => {
                app.state.borrow_mut().last_server_info = None;
                app.clear_discord_rpc();
                crate::window::update_hud(app);
            }
            GuiEvent::Done => {
                app.state.borrow_mut().busy_label.clear();
                app.set_busy(false);
                crate::window::update_status_bar(app);
            }
        }
    }
}
