// SPDX-License-Identifier: GPL-3.0-or-later
//! Servers page: join-by-link entry and the recorded server-join
//! history (from the server watcher), plus the pure time/format
//! helpers the Home page reuses.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};

use adw::prelude::*;
use runt_core::config::Config;

use crate::state::{App, GuiEvent};
use crate::widgets;

// ---------------------------------------------------------------------
// Time helpers (pure, unit-tested below). Timestamps come from the
// server watcher as RFC 3339 UTC (`YYYY-MM-DDTHH:MM:SSZ`).
// ---------------------------------------------------------------------

/// Days from civil date (Howard Hinnant's algorithm, inverse form).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Parse `YYYY-MM-DDTHH:MM:SSZ` (seconds field required, trailing
/// fractional/offset text ignored past position 19) to epoch seconds.
pub fn parse_rfc3339_epoch(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() < 19 {
        return None;
    }
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let parse =
        |range: std::ops::Range<usize>| -> Option<i64> { text.get(range)?.parse::<i64>().ok() };
    let year = parse(0..4)?;
    let month = parse(5..7)?;
    let day = parse(8..10)?;
    let hour = parse(11..13)?;
    let minute = parse(14..16)?;
    let second = parse(17..19)?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + hour * 3_600 + minute * 60 + second)
}

/// Current time as epoch seconds.
pub fn now_epoch() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Relative label: "just now", "N min ago", "N h ago", "Yesterday"
/// (one day), else "N days ago".
pub fn relative_time_from(then: i64, now: i64) -> String {
    let diff = now - then;
    if diff < 60 {
        "just now".to_string()
    } else if diff < 3_600 {
        format!("{} min ago", diff / 60)
    } else if diff < 86_400 {
        format!("{} h ago", diff / 3_600)
    } else if diff < 48 * 3_600 {
        "Yesterday".to_string()
    } else {
        format!("{} days ago", diff / 86_400)
    }
}

/// Format a join span: "N min played", "H h MM min played" or
/// "N h played"; `None` when there is nothing to report (<= 0 min).
pub fn format_duration_secs(secs: i64) -> Option<String> {
    if secs <= 0 {
        return None;
    }
    let mins = secs / 60;
    if mins == 0 {
        return None;
    }
    if mins < 60 {
        return Some(format!("{mins} min played"));
    }
    let hours = mins / 60;
    let rem = mins % 60;
    if rem == 0 {
        Some(format!("{hours} h played"))
    } else {
        Some(format!("{hours} h {rem} min played"))
    }
}

/// Duration between two RFC 3339 timestamps, if both parse.
pub fn duration_between(joined_at: &str, last_seen_at: &str) -> Option<String> {
    let start = parse_rfc3339_epoch(joined_at)?;
    let end = parse_rfc3339_epoch(last_seen_at)?;
    format_duration_secs(end - start)
}

// ---------------------------------------------------------------------
// History entry presentation (shared with the Home page).
// ---------------------------------------------------------------------

pub type HistoryEntry = runt_core::serverwatch::ServerHistoryEntry;

/// The game's name when enrichment recorded one, else
/// "Place <id>", falling back to "Server <ip>".
pub fn entry_display_name(entry: &HistoryEntry) -> String {
    if let Some(name) = entry.name.as_deref() {
        let name = name.trim();
        if !name.is_empty() {
            return name.to_string();
        }
    }
    if !entry.place_id.trim().is_empty() {
        format!("Place {}", entry.place_id)
    } else {
        format!("Server {}", entry.ip)
    }
}

/// Name from the core games cache (`cache/games/<place>.json`,
/// written by `runt_core::games::resolve_game`) when the history
/// entry itself has none yet. Mirrors the core cache-root choice
/// (install dir, else cache dir) so enrichment shows a name even
/// before the history file write lands/races the watcher.
pub fn cached_game_name(cfg: &Config, place_id: &str) -> Option<String> {
    let digits: String = place_id.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    let root = if !cfg.install_dir.is_empty() {
        Path::new(&cfg.install_dir).join("cache")
    } else if !cfg.cache_dir.is_empty() {
        PathBuf::from(&cfg.cache_dir)
    } else {
        PathBuf::from("cache")
    };
    let path = root.join("games").join(format!("{digits}.json"));
    let info: runt_core::games::GameInfo =
        serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    let name = info.name.trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// Display name for an entry under `cfg`: recorded name first, then
/// the games-cache name, then the Place/Server fallback.
pub fn display_name_for(cfg: &Config, entry: &HistoryEntry) -> String {
    if entry
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .is_some()
    {
        return entry_display_name(entry);
    }
    if let Some(name) = cached_game_name(cfg, &entry.place_id) {
        return name;
    }
    entry_display_name(entry)
}

/// "City, Country", "City", "Country" or "".
pub fn entry_location(entry: &HistoryEntry) -> String {
    let city = entry.city.as_deref().map(str::trim).unwrap_or("");
    let country = entry.country.as_deref().map(str::trim).unwrap_or("");
    match (city.is_empty(), country.is_empty()) {
        (false, false) => format!("{city}, {country}"),
        (false, true) => city.to_string(),
        (true, false) => country.to_string(),
        (true, true) => String::new(),
    }
}

/// Status line: "Last joined · <relative> · <duration> · <City, Country>"
/// with unparseable/missing pieces omitted.
pub fn entry_status_text(entry: &HistoryEntry) -> String {
    let mut parts: Vec<String> = vec!["Last joined".to_string()];
    let anchor =
        parse_rfc3339_epoch(&entry.last_seen_at).or_else(|| parse_rfc3339_epoch(&entry.joined_at));
    if let Some(then) = anchor {
        parts.push(relative_time_from(then, now_epoch()));
    }
    if let Some(duration) = duration_between(&entry.joined_at, &entry.last_seen_at) {
        parts.push(duration);
    }
    let location = entry_location(entry);
    if !location.is_empty() {
        parts.push(location);
    }
    parts.join(" \u{00b7} ")
}

/// Palette index for a history entry's tile, by a simple string hash
/// of its place id (or ip when no place was recorded).
pub fn tile_index(entry: &HistoryEntry) -> usize {
    let key = if !entry.place_id.trim().is_empty() {
        entry.place_id.as_str()
    } else if !entry.ip.trim().is_empty() {
        entry.ip.as_str()
    } else {
        "server"
    };
    let mut hash: usize = 0;
    for byte in key.bytes() {
        hash = hash.wrapping_mul(31).wrapping_add(usize::from(byte));
    }
    hash % 4
}

/// Whether the entry was last seen within the last 24 hours
/// (drives the "Rejoin" vs "Play" button label).
pub fn seen_within_24h(entry: &HistoryEntry) -> bool {
    let anchor =
        parse_rfc3339_epoch(&entry.last_seen_at).or_else(|| parse_rfc3339_epoch(&entry.joined_at));
    match anchor {
        Some(then) => now_epoch() - then < 86_400,
        None => false,
    }
}

/// 44px coloured tile (a centred Lucide play icon on the coloured
/// background, filling the whole 44px square).
pub fn server_tile(entry: &HistoryEntry) -> gtk4::Box {
    let icon = crate::icons::icon_image("play", "#FFFFFF", 24);
    let tile = widgets::icon_tile(&icon, 44, "tile");
    tile.add_css_class(&format!("tile-{}", tile_index(entry)));
    tile
}

/// 44px tile for a history entry: the game's cached thumbnail
/// (36px, centred in the tile) when one exists under
/// `runt_core::games::thumbnail_path`, else the coloured play tile.
pub fn game_tile(cfg: &Config, entry: &HistoryEntry) -> gtk4::Box {
    let place_id = entry.place_id.trim();
    if !place_id.is_empty() {
        let path = runt_core::games::thumbnail_path(cfg, place_id);
        if path.is_file() {
            if let Ok(bytes) = std::fs::read(&path) {
                if let Some(image) = crate::style::asset_image_from_bytes(&bytes, 36) {
                    return widgets::icon_tile(&image, 44, "game-tile");
                }
            }
        }
    }
    server_tile(entry)
}

/// Places enrichment was already spawned for this session, so
/// refreshes (tab switches, `ServersChanged` drains) never spawn
/// duplicate network lookups — success or failure alike.
fn enriching_places() -> &'static Mutex<HashSet<String>> {
    static ENRICHING: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    ENRICHING.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Record a resolved game's name/universe id on its history rows
/// (best-effort atomic rewrite of `server-history.json`, mirroring
/// the server watcher's own enrichment write). Failures are silent:
/// the games cache still carries the name for `display_name_for`.
fn store_game_in_history(cfg: &Config, place_id: &str, info: &runt_core::games::GameInfo) {
    if info.name.trim().is_empty() && info.universe_id.trim().is_empty() {
        return;
    }
    let path = runt_core::serverwatch::history_path(cfg);
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return;
    };
    let Ok(mut entries) = serde_json::from_str::<Vec<HistoryEntry>>(&raw) else {
        return;
    };
    let mut changed = false;
    for entry in entries.iter_mut().filter(|e| e.place_id == place_id) {
        if !info.name.trim().is_empty() {
            entry.name = Some(info.name.clone());
            changed = true;
        }
        if !info.universe_id.trim().is_empty() {
            entry.universe_id = Some(info.universe_id.clone());
            changed = true;
        }
    }
    if !changed {
        return;
    }
    let Ok(body) = serde_json::to_string_pretty(&entries) else {
        return;
    };
    let path = Path::new(&path);
    let Some(dir) = path.parent() else { return };
    let tmp = dir.join(format!(".server-history.gui-{}.tmp", std::process::id()));
    if std::fs::write(&tmp, body).is_ok() && std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Spawn background enrichment (`runt_core::games::resolve_game`,
/// which populates the games cache + thumbnail file) for entries
/// missing a name or a thumbnail, at most once per place per
/// session. On completion the thread records the name on the
/// history rows and posts `GuiEvent::ServersChanged`, whose drain
/// refreshes the Servers + Home pages with the new branding.
pub fn enrich_history(app: &App, cfg: &Config, entries: &[HistoryEntry]) {
    let tx = app.events_tx.clone();
    for entry in entries {
        let place_id = entry.place_id.trim().to_string();
        if place_id.is_empty() {
            continue;
        }
        let name_missing = entry
            .name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .is_none()
            && cached_game_name(cfg, &place_id).is_none();
        let thumb_missing = !runt_core::games::thumbnail_path(cfg, &place_id).is_file();
        if !name_missing && !thumb_missing {
            continue;
        }
        let already = {
            let mut places = enriching_places()
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            !places.insert(place_id.clone())
        };
        if already {
            continue;
        }
        let thread_cfg = cfg.clone();
        let thread_tx = tx.clone();
        std::thread::spawn(move || {
            if let Some(info) = runt_core::games::resolve_game(&thread_cfg, &place_id) {
                store_game_in_history(&thread_cfg, &place_id, &info);
                let _ = thread_tx.send(GuiEvent::ServersChanged);
            }
        });
    }
}

/// Green dot + muted status text row.
pub fn status_row(entry: &HistoryEntry) -> gtk4::Box {
    let row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .build();
    let dot = gtk4::Label::builder().label("\u{25cf}").build();
    dot.add_css_class("status-dot");
    row.append(&dot);
    let text = widgets::muted_label(&entry_status_text(entry));
    text.set_hexpand(true);
    row.append(&text);
    row
}

// ---------------------------------------------------------------------
// Launching (shared by Home, Servers and the bottom-bar Play button).
// ---------------------------------------------------------------------

/// Guest deeplink for a place (and, when known, the exact server
/// instance). Passed to the launcher script after `--`, Rosemary
/// hands it to the guest client's `application:openURLs:` handler,
/// which joins using the client's logged-in session — verified
/// against the 0.748 client (deep link → `joinGamePostStandard` →
/// `! Joining game`). This is the form Bloxstrap's rejoin uses; the
/// reconstructed ticket-bearing `roblox-player://` forms in
/// `backend::spawn_launch_with_args` are a different, broken path.
pub fn join_deeplink(place_id: &str, job_id: &str) -> String {
    let mut url = format!("roblox://experiences/start?placeId={place_id}");
    if !job_id.trim().is_empty() {
        url.push_str(&format!("&gameInstanceId={}", job_id.trim()));
    }
    url
}

/// Launch the default Opiumware target, optionally into `place_id`
/// (empty = plain launch). Starts the server watcher when enabled;
/// when the target is not installed, warns and switches to Install.
pub fn launch_with_place(app: &App, place_id: &str) {
    launch_join(app, place_id, "");
}

/// The target for `executor` whose prefix already has a running
/// Roblox window, if any (the default prefix first, then named
/// instances). Rejoin/Play must hand its deeplink to that window —
/// Rosemary's LaunchServices hands the launch to the running instance —
/// instead of cold-launching a second copy in the default prefix while
/// e.g. a named-instance window is open.
fn running_target(
    cfg: &runt_core::config::Config,
    executor: &str,
) -> Option<runt_core::launch::Target> {
    let mut candidates: Vec<(String, String)> = Vec::new();
    if let Some(default) = runt_core::launch::resolve(cfg, executor) {
        let prefix = if !default.prefix.is_empty() {
            default.prefix.clone()
        } else {
            cfg.prefix_dir.clone()
        };
        candidates.push((default.name.clone(), prefix));
    }
    for instance in runt_core::instances::load_instances(cfg) {
        if instance.executor == executor && instance.id != "opiumware" && instance.id != "vanilla" {
            candidates.push((format!("runt-{}", instance.id), instance.prefix_dir));
        }
    }
    for (name, prefix) in candidates {
        if !runt_core::proc::running_prefixes(&prefix).is_empty() {
            if let Some(target) = runt_core::launch::resolve(cfg, &name) {
                return Some(target);
            }
        }
    }
    None
}

/// Any already-open Roblox window, Opiumware first, then vanilla.
fn running_any_target(cfg: &runt_core::config::Config) -> Option<runt_core::launch::Target> {
    running_target(cfg, "opiumware").or_else(|| running_target(cfg, "vanilla"))
}

/// Join a place (and a specific server instance when `job_id` is
/// known) by handing the guest client a deeplink; see
/// [`join_deeplink`]. An empty place is a plain cold launch.
pub fn launch_join(app: &App, place_id: &str, job_id: &str) {
    let place_id = place_id.trim();
    let cfg = app.cfg_snapshot();
    // A Roblox window is already open (either mode): hand the join to
    // that window instead of asking or starting a second copy.
    if let Some(target) = running_any_target(&cfg) {
        launch_at(app, cfg, target, place_id, job_id, true);
        return;
    }
    if place_id.is_empty() {
        // Plain launch (Play button): default Opiumware, no chooser.
        match runt_core::launch::resolve(&cfg, "opiumware") {
            Some(target) => launch_at(app, cfg, target, place_id, job_id, false),
            None => not_installed(app, "Roblox (Opiumware)"),
        }
        return;
    }
    // Nothing open: let the user pick the mode instead of assuming.
    present_mode_chooser(app, place_id.to_string(), job_id.to_string());
}

fn launch_at(
    app: &App,
    cfg: runt_core::config::Config,
    target: runt_core::launch::Target,
    place_id: &str,
    job_id: &str,
    already_running: bool,
) {
    if !target.installed(&cfg) {
        not_installed(app, &target.display());
        return;
    }
    if app.state.borrow().server_watch_enabled {
        let prefix = if !target.prefix.is_empty() {
            target.prefix.clone()
        } else {
            cfg.prefix_dir.clone()
        };
        let executor = if target.name.contains("vanilla") {
            "vanilla"
        } else {
            "opiumware"
        };
        app.start_server_watch(cfg.clone(), prefix, Some(executor.to_string()));
    }
    if place_id.is_empty() {
        crate::backend::spawn_launch_with_args(app, cfg, target, Vec::new());
        return;
    }
    if already_running {
        app.log_local(&format!(
            "Joining place {place_id} in the open Roblox window…"
        ));
    } else {
        app.log_local(&format!("Joining place {place_id}…"));
    }
    crate::backend::spawn_launch_with_args(app, cfg, target, vec![join_deeplink(place_id, job_id)]);
}

fn launch_into_mode(app: &App, query: &str, place_id: &str, job_id: &str) {
    let cfg = app.cfg_snapshot();
    match runt_core::launch::resolve(&cfg, query) {
        Some(target) => launch_at(app, cfg, target, place_id, job_id, false),
        None => not_installed(
            app,
            if query == "vanilla" {
                "Roblox (Vanilla)"
            } else {
                "Roblox (Opiumware)"
            },
        ),
    }
}

fn not_installed(app: &App, label: &str) {
    app.log_local(&format!(
        "! {label} isn't installed yet \u{2014} open the Install tab to install it."
    ));
    app.show_tab("install");
}

/// Ask Vanilla vs Opiumware before a cold join. Shown only when no
/// Roblox window is open; a running window always wins (see
/// `launch_join`).
fn present_mode_chooser(app: &App, place_id: String, job_id: String) {
    use adw::prelude::*;
    let dialog = adw::AlertDialog::builder()
        .heading("Open in which mode?")
        .body(format!(
            "Join place {place_id} in vanilla Roblox or with Opiumware?"
        ))
        .close_response("cancel")
        .default_response("opiumware")
        .build();
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("vanilla", "Vanilla");
    dialog.add_response("opiumware", "Opiumware");
    dialog.set_response_appearance("opiumware", adw::ResponseAppearance::Suggested);
    let app_resp = app.clone();
    let place_resp = place_id.clone();
    let job_resp = job_id.clone();
    dialog.connect_response(None, move |_, response| {
        if response == "vanilla" || response == "opiumware" {
            launch_into_mode(&app_resp, response, &place_resp, &job_resp);
        }
    });
    dialog.present(Some(&app.window));
}

/// Launch the default Opiumware target with no place arguments.
pub fn launch_default(app: &App) {
    launch_with_place(app, "");
}

/// Extract a place id from user input: bare digits, a
/// `roblox-player://…placeId=…` URI, or a roblox.com `/games/<id>` link.
pub fn parse_join_input(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Some(trimmed.to_string());
    }
    if let Some(place_id) = runt_core::uri_handler::parse_place_id(trimmed) {
        return Some(place_id);
    }
    let lower = trimmed.to_lowercase();
    if let Some(start) = lower.find("games/") {
        let rest = &trimmed[start + "games/".len()..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() {
            return Some(digits);
        }
    }
    None
}

// ---------------------------------------------------------------------
// Page.
// ---------------------------------------------------------------------

fn history_row(app: &App, cfg: &Config, entry: &HistoryEntry) -> gtk4::ListBoxRow {
    let row = gtk4::ListBoxRow::new();
    row.set_selectable(false);
    row.set_activatable(false);
    row.set_focusable(false);
    let inner = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .margin_top(8)
        .margin_bottom(8)
        .margin_start(4)
        .margin_end(4)
        .hexpand(true)
        .build();

    inner.append(&game_tile(cfg, entry));

    let labels = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();
    let name = gtk4::Label::builder()
        .label(&display_name_for(cfg, entry))
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .build();
    name.add_css_class("title-4");
    labels.append(&name);
    labels.append(&status_row(entry));
    inner.append(&labels);

    let buttons = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .valign(gtk4::Align::Center)
        .build();

    if !entry.place_id.trim().is_empty() {
        let label = if seen_within_24h(entry) {
            "Rejoin"
        } else {
            "Play"
        };
        let rejoin = gtk4::Button::with_label(label);
        app.register_sensitive(&rejoin);
        let app_launch = app.clone();
        let place_id = entry.place_id.clone();
        let job_id = entry.job_id.clone();
        rejoin.connect_clicked(move |_| {
            launch_join(&app_launch, &place_id, &job_id);
        });
        buttons.append(&rejoin);
    }

    let remove = gtk4::Button::builder()
        .tooltip_text("Remove from history")
        .build();
    let remove_icon = crate::icons::icon_image("x", crate::icons::INACTIVE, 16);
    remove_icon.set_halign(gtk4::Align::Center);
    remove_icon.set_valign(gtk4::Align::Center);
    remove.set_child(Some(&remove_icon));
    remove.add_css_class("ghost");
    app.register_sensitive(&remove);
    let app_remove = app.clone();
    let place_remove = entry.place_id.clone();
    let ip_remove = entry.ip.clone();
    remove.connect_clicked(move |_| {
        let cfg = app_remove.state.borrow().cfg.clone();
        match runt_core::serverwatch::remove_history_entry(&cfg, &place_remove, &ip_remove) {
            Ok(()) => {
                app_remove.log_local("\u{2713} Removed server from history.");
                refresh(&app_remove);
            }
            Err(err) => {
                app_remove.log_local(&format!("x Could not remove the server: {err:#}"));
            }
        }
    });
    buttons.append(&remove);

    inner.append(&buttons);
    row.set_child(Some(&inner));
    row
}

/// Rebuild the history list from `server-history.json`.
pub fn refresh(app: &App) {
    let Some(list) = app.state.borrow().servers_list.clone() else {
        return;
    };
    list.remove_all();
    let cfg = app.state.borrow().cfg.clone();
    let entries = runt_core::serverwatch::load_history(&cfg);
    enrich_history(app, &cfg, &entries);
    if entries.is_empty() {
        let row = gtk4::ListBoxRow::new();
        row.set_selectable(false);
        row.set_activatable(false);
        row.set_focusable(false);
        row.set_child(Some(&widgets::muted_label(
            "No servers yet \u{2014} join a game and it will show up here.",
        )));
        list.append(&row);
        return;
    }
    for entry in &entries {
        list.append(&history_row(app, &cfg, entry));
    }
}

/// Parse the join entry and launch into the place, or warn.
fn do_join(app: &App, entry: &gtk4::Entry) {
    let text = entry.text().to_string();
    match parse_join_input(&text) {
        Some(place_id) => {
            entry.set_text("");
            launch_with_place(app, &place_id);
        }
        None => {
            app.log_local("! Couldn't find a place id in that link.");
        }
    }
}

pub fn build(app: &App) -> gtk4::Widget {
    let outer = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .margin_top(16)
        .margin_bottom(16)
        .margin_start(20)
        .margin_end(20)
        .build();
    let column = widgets::centered_column(&outer, widgets::PAGE_COLUMN_MAX_WIDTH, 10);

    // Header: icon tile, title/subtitle, Clear history at the right.
    let header = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .build();
    let icon = crate::icons::icon_image("server", crate::icons::ACTIVE, 24);
    let icon_tile = widgets::icon_tile(&icon, 44, "header-tile");
    header.append(&icon_tile);

    let titles = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();
    let heading = gtk4::Label::builder()
        .label("Servers")
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .build();
    heading.add_css_class("title-2");
    titles.append(&heading);
    titles.append(&widgets::muted_label(
        "Where you played, and whether those servers still run",
    ));
    header.append(&titles);

    let clear = gtk4::Button::with_label("Clear history");
    clear.add_css_class("ghost");
    clear.set_valign(gtk4::Align::Start);
    header.append(&clear);
    column.append(&header);

    // Join card.
    let join_card = widgets::card();
    let join_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    let entry = gtk4::Entry::builder()
        .placeholder_text("Join a game by ID or roblox.com link")
        .hexpand(true)
        .valign(gtk4::Align::Center)
        .build();
    crate::icons::set_entry_prefix(&entry, "search");
    app.register_sensitive(&entry);
    join_row.append(&entry);
    let join = crate::icons::labeled_button("Join", "play", crate::icons::ON_ACCENT, 16);
    join.add_css_class("accent");
    join.set_valign(gtk4::Align::Center);
    app.register_sensitive(&join);
    join_row.append(&join);
    join_card.append(&join_row);
    column.append(&join_card);

    // History card.
    let history_card = widgets::card();
    let list = gtk4::ListBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .hexpand(true)
        .build();
    list.add_css_class("row-list");
    history_card.append(&list);
    app.state.borrow_mut().servers_list = Some(list);
    column.append(&history_card);

    {
        let app_click = app.clone();
        let entry_click = entry.clone();
        join.connect_clicked(move |_| {
            do_join(&app_click, &entry_click);
        });
    }
    {
        let app_activate = app.clone();
        entry.connect_activate(move |entry| {
            do_join(&app_activate, entry);
        });
    }

    // Clear history behind a destructive confirm (GTK-thread dialog,
    // following the uninstall page's pattern).
    {
        let app_clear = app.clone();
        clear.connect_clicked(move |_| {
            let parent: gtk4::Widget = app_clear.window.clone().upcast();
            let app_confirm = app_clear.clone();
            let dialog = adw::AlertDialog::builder()
                .heading("Clear server history?")
                .body("Every recorded join will be removed. This cannot be undone.")
                .close_response("cancel")
                .default_response("cancel")
                .build();
            dialog.add_response("cancel", "Cancel");
            dialog.add_response("clear", "Clear history");
            dialog.set_response_appearance("clear", adw::ResponseAppearance::Destructive);
            let applied = Rc::new(RefCell::new(false));
            let applied_response = applied.clone();
            dialog.connect_response(None, move |_, response| {
                if response == "clear" && !*applied_response.borrow() {
                    *applied_response.borrow_mut() = true;
                    let cfg = app_confirm.state.borrow().cfg.clone();
                    match runt_core::serverwatch::clear_history(&cfg) {
                        Ok(()) => {
                            app_confirm.log_local("\u{2713} Server history cleared.");
                        }
                        Err(err) => {
                            app_confirm
                                .log_local(&format!("x Could not clear server history: {err:#}"));
                        }
                    }
                    refresh(&app_confirm);
                }
            });
            dialog.present(Some(&parent));
        });
    }

    refresh(app);
    outer.upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_epoch_known_values() {
        assert_eq!(parse_rfc3339_epoch("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_epoch("2000-01-01T00:00:00Z"),
            Some(946_684_800)
        );
        assert_eq!(
            parse_rfc3339_epoch("2024-02-29T12:00:00Z"),
            Some(1_709_208_000)
        );
        assert_eq!(parse_rfc3339_epoch("2024-13-01T00:00:00Z"), None);
        assert_eq!(parse_rfc3339_epoch("garbage"), None);
        assert_eq!(parse_rfc3339_epoch(""), None);
    }

    #[test]
    fn relative_labels() {
        let now = 1_800_000_000;
        assert_eq!(relative_time_from(now - 30, now), "just now");
        assert_eq!(relative_time_from(now - 5 * 60, now), "5 min ago");
        assert_eq!(relative_time_from(now - 2 * 3_600, now), "2 h ago");
        assert_eq!(relative_time_from(now - 23 * 3_600, now), "23 h ago");
        assert_eq!(relative_time_from(now - 36 * 3_600, now), "Yesterday");
        assert_eq!(relative_time_from(now - 3 * 86_400, now), "3 days ago");
    }

    #[test]
    fn duration_labels() {
        assert_eq!(format_duration_secs(0), None);
        assert_eq!(format_duration_secs(30), None);
        assert_eq!(
            format_duration_secs(16 * 60).as_deref(),
            Some("16 min played")
        );
        assert_eq!(
            format_duration_secs(90 * 60).as_deref(),
            Some("1 h 30 min played")
        );
        assert_eq!(
            format_duration_secs(120 * 60).as_deref(),
            Some("2 h played")
        );
    }

    #[test]
    fn join_input_parsing() {
        assert_eq!(parse_join_input(" 1818 ").as_deref(), Some("1818"));
        assert_eq!(
            parse_join_input("roblox-player://placeId=92058734").as_deref(),
            Some("92058734")
        );
        assert_eq!(
            parse_join_input("https://www.roblox.com/games/1818/Some-Place").as_deref(),
            Some("1818")
        );
        assert_eq!(parse_join_input("https://example.com/nothing"), None);
        assert_eq!(parse_join_input("   "), None);
    }

    #[test]
    fn join_deeplink_variants() {
        assert_eq!(
            join_deeplink("142823291", ""),
            "roblox://experiences/start?placeId=142823291"
        );
        assert_eq!(
            join_deeplink("142823291", "e918b0c6-befc-47b4-81c0-f5f25a247f02"),
            "roblox://experiences/start?placeId=142823291&gameInstanceId=e918b0c6-befc-47b4-81c0-f5f25a247f02"
        );
        assert_eq!(
            join_deeplink("142823291", "  "),
            "roblox://experiences/start?placeId=142823291"
        );
    }

    #[test]
    fn status_text_assembly() {
        let now = now_epoch();
        let joined = parse_rfc3339_epoch(&runt_core::versions::now_rfc3339_utc()).unwrap_or(now);
        let _ = joined;
        let entry = HistoryEntry {
            place_id: "1818".to_string(),
            job_id: String::new(),
            ip: "203.0.113.7".to_string(),
            city: Some("Frankfurt".to_string()),
            country: Some("Germany".to_string()),
            name: None,
            universe_id: None,
            joined_at: "2000-01-01T00:00:00Z".to_string(),
            last_seen_at: "2000-01-01T01:30:00Z".to_string(),
        };
        assert_eq!(entry_display_name(&entry), "Place 1818");
        let mut named = entry.clone();
        named.name = Some("Natural Disaster Survival".to_string());
        assert_eq!(entry_display_name(&named), "Natural Disaster Survival");
        named.name = Some("  ".to_string());
        assert_eq!(entry_display_name(&named), "Place 1818");
        let text = entry_status_text(&entry);
        assert!(text.contains("1 h 30 min played"), "{text}");
        assert!(text.contains("Frankfurt, Germany"), "{text}");
        assert!(text.contains("days ago"), "{text}");
    }
}
