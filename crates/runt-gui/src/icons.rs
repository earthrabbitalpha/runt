// SPDX-License-Identifier: GPL-3.0-or-later
//! Lucide icons (lucide.dev, ISC-licensed lucide-static SVGs in
//! `assets/icons/`), rendered as tinted GDK textures. The SVGs use
//! `stroke="currentColor"`; we substitute the requested hex colour
//! before handing the bytes to `gdk::Texture::from_bytes` (rsvg via
//! gdk-pixbuf), so one artwork serves inactive/active/accent tints.
//! Textures are cached per (name, colour) on the GTK thread. If a
//! texture ever fails to load we fall back to the nearest Adwaita
//! symbolic name so a control is never blank.

use std::cell::RefCell;
use std::collections::HashMap;

use gtk4::prelude::*;

/// Inactive nav tint.
pub const INACTIVE: &str = "#AEB9CC";
/// Active nav / accent tint.
pub const ACTIVE: &str = "#FDBA74";
/// Bright foreground (icons on ordinary buttons).
pub const BRIGHT: &str = "#EDF2F7";
/// Muted foreground (entry prefix icons).
pub const MUTED: &str = "#8B93A3";
/// Dark foreground baked into accent (orange) buttons.
pub const ON_ACCENT: &str = "#201003";

const ICONS: &[(&str, &[u8])] = &[
    ("home", include_bytes!("../assets/icons/home.svg")),
    ("server", include_bytes!("../assets/icons/server.svg")),
    ("download", include_bytes!("../assets/icons/download.svg")),
    ("play", include_bytes!("../assets/icons/play.svg")),
    ("users", include_bytes!("../assets/icons/users.svg")),
    ("flag", include_bytes!("../assets/icons/flag.svg")),
    ("cpu", include_bytes!("../assets/icons/cpu.svg")),
    ("activity", include_bytes!("../assets/icons/activity.svg")),
    ("settings", include_bytes!("../assets/icons/settings.svg")),
    (
        "refresh-ccw",
        include_bytes!("../assets/icons/refresh-ccw.svg"),
    ),
    ("trash-2", include_bytes!("../assets/icons/trash-2.svg")),
    ("search", include_bytes!("../assets/icons/search.svg")),
    ("x", include_bytes!("../assets/icons/x.svg")),
    ("plus", include_bytes!("../assets/icons/plus.svg")),
    (
        "folder-open",
        include_bytes!("../assets/icons/folder-open.svg"),
    ),
    ("check", include_bytes!("../assets/icons/check.svg")),
    ("rocket", include_bytes!("../assets/icons/rocket.svg")),
    ("gamepad-2", include_bytes!("../assets/icons/gamepad-2.svg")),
    ("monitor", include_bytes!("../assets/icons/monitor.svg")),
];

fn icon_bytes(name: &str) -> Option<&'static [u8]> {
    ICONS.iter().find(|(n, _)| *n == name).map(|(_, b)| *b)
}

thread_local! {
    /// Successful textures AND failures (`None`), keyed by
    /// (name, colour): negative caching means a host without an SVG
    /// loader logs each icon at most once per session instead of
    /// once per widget rebuild.
    static TEXTURE_CACHE: RefCell<HashMap<(String, String), Option<gtk4::gdk::Texture>>> =
        RefCell::new(HashMap::new());
    /// Icon names already reported failed, so the same failure in
    /// several tints still logs only once per name per session.
    static LOGGED_FAILURES: RefCell<std::collections::HashSet<String>> =
        RefCell::new(std::collections::HashSet::new());
}

/// Tinted texture for a Lucide icon by name, or `None` if the name is
/// unknown / the SVG loader refuses it.
pub fn icon_texture(name: &str, color: &str) -> Option<gtk4::gdk::Texture> {
    let key = (name.to_string(), color.to_string());
    if let Some(cached) = TEXTURE_CACHE.with(|cache| cache.borrow().get(&key).cloned()) {
        return cached;
    }
    let loaded: Result<gtk4::gdk::Texture, String> = (|| {
        let svg = std::str::from_utf8(icon_bytes(name).ok_or_else(|| "unknown icon".to_string())?)
            .map_err(|err| err.to_string())?;
        let tinted = svg.replace("currentColor", color);
        let bytes = gtk4::glib::Bytes::from(tinted.as_bytes());
        gtk4::gdk::Texture::from_bytes(&bytes).map_err(|err| err.to_string())
    })();
    match loaded {
        Ok(texture) => {
            TEXTURE_CACHE.with(|cache| cache.borrow_mut().insert(key, Some(texture.clone())));
            Some(texture)
        }
        Err(err) => {
            // Cache the failure before logging so retries are silent.
            TEXTURE_CACHE.with(|cache| cache.borrow_mut().insert(key, None));
            let first_for_name =
                LOGGED_FAILURES.with(|logged| logged.borrow_mut().insert(name.to_string()));
            if err != "unknown icon" && first_for_name {
                eprintln!("runt: Lucide icon '{name}' failed to load: {err}");
            }
            None
        }
    }
}

/// Adwaita symbolic fallback for each Lucide name (only used if the
/// SVG texture cannot be created on this host).
fn fallback_icon_name(name: &str) -> &'static str {
    match name {
        "home" => "home-symbolic",
        "server" => "network-server-symbolic",
        "download" => "system-software-install-symbolic",
        "play" => "media-playback-start-symbolic",
        "rocket" => "media-playback-start-symbolic",
        "users" => "system-users-symbolic",
        "flag" => "flag-symbolic",
        "cpu" => "system-run-symbolic",
        "activity" => "system-search-symbolic",
        "settings" => "preferences-system-symbolic",
        "refresh-ccw" => "software-update-available-symbolic",
        "trash-2" => "user-trash-symbolic",
        "search" => "system-search-symbolic",
        "x" => "window-close-symbolic",
        "plus" => "list-add-symbolic",
        "folder-open" => "folder-open-symbolic",
        "check" => "object-select-symbolic",
        "gamepad-2" => "input-gaming-symbolic",
        "monitor" => "display-symbolic",
        _ => "image-missing-symbolic",
    }
}

/// Lucide icon image at `size`px in `color`, with the symbolic
/// fallback described above.
pub fn icon_image(name: &str, color: &str, size: i32) -> gtk4::Image {
    let image = match icon_texture(name, color) {
        Some(texture) => {
            let image = gtk4::Image::from_paintable(Some(&texture));
            image.set_pixel_size(size);
            image
        }
        None => {
            let image = gtk4::Image::from_icon_name(fallback_icon_name(name));
            image.set_pixel_size(size);
            image
        }
    };
    // Centre inside whatever container holds the icon (tile, button
    // row, nav slot) instead of relying on each call site.
    image.set_halign(gtk4::Align::Center);
    image.set_valign(gtk4::Align::Center);
    image.set_hexpand(false);
    image.set_vexpand(false);
    image
}

/// Sidebar nav icon: inactive tint at 18px in a 24px slot (see
/// `set_nav_tint` and the nav-row builder in `window.rs`).
pub fn nav_icon(name: &str) -> gtk4::Image {
    let image = icon_image(name, INACTIVE, 18);
    // The slot is a horizontal box: along its main axis a
    // non-expanding 18px icon would sit at the slot's left edge
    // (GtkBox does not honour halign there), so expand to fill the
    // 24px slot and let GtkImage centre the pictogram in it.
    image.set_hexpand(true);
    image
}

/// Retint an existing nav icon image (swap its paintable texture).
pub fn set_nav_tint(image: &gtk4::Image, name: &str, active: bool) {
    let color = if active { ACTIVE } else { INACTIVE };
    match icon_texture(name, color) {
        Some(texture) => image.set_paintable(Some(&texture)),
        None => {
            // Texture path failed at creation time too; keep the
            // symbolic fallback created by `icon_image`. Only the
            // pixel size matters here, and it is already set.
            image.set_icon_name(Some(fallback_icon_name(name)));
        }
    }
    image.set_pixel_size(18);
    image.set_halign(gtk4::Align::Center);
    image.set_valign(gtk4::Align::Center);
    image.set_hexpand(true);
}

/// Button whose child is `icon` + `label` side by side. Caller adds
/// CSS classes / sizing / sensitivity as usual.
pub fn labeled_button(
    label: &str,
    icon_name: &str,
    icon_color: &str,
    icon_size: i32,
) -> gtk4::Button {
    let button = gtk4::Button::builder().build();
    let row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .halign(gtk4::Align::Center)
        .valign(gtk4::Align::Center)
        .build();
    let icon = icon_image(icon_name, icon_color, icon_size);
    icon.set_halign(gtk4::Align::Center);
    icon.set_valign(gtk4::Align::Center);
    row.append(&icon);
    let text = gtk4::Label::new(Some(label));
    text.set_valign(gtk4::Align::Center);
    row.append(&text);
    button.set_child(Some(&row));
    button
}

/// Set a `GtkEntry` primary prefix icon from a Lucide texture,
/// falling back to the symbolic name when textures are unavailable.
pub fn set_entry_prefix(entry: &gtk4::Entry, name: &str) {
    match icon_texture(name, MUTED) {
        Some(texture) => {
            entry.set_icon_from_paintable(gtk4::EntryIconPosition::Primary, Some(&texture))
        }
        None => entry.set_icon_from_icon_name(
            gtk4::EntryIconPosition::Primary,
            Some(fallback_icon_name(name)),
        ),
    }
}
