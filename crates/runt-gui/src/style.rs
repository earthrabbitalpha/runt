// SPDX-License-Identifier: GPL-3.0-or-later
//! Theme and logo. OLED dark theme: pure-black surfaces (#000000
//! window/bottom/log, #050505 sidebar), near-black cards (#0A0A0C)
//! with hairline borders (#23262E), light text (#EDF2F7), muted
//! #8B93A3, and the app logo's orange (#F97316 family) as accent.

use gtk4::prelude::*;

/// The app logo artwork (512x512 PNG: orange tilted square with a white
/// centre on transparency), embedded so brand marks always match.
const LOGO_BYTES: &[u8] = include_bytes!("../assets/logo.png");

const CSS: &str = r#"
window, .app-window { background-color: #000000; color: #EDF2F7; }
.sidebar { background-color: #050505; border-right: 1px solid #1E242E; }
.menu-caption { font-size: 11px; font-weight: bold; color: #8B93A3; }
.nav-box { background: transparent; }
.nav-row { background: transparent; border: none; box-shadow: none; border-radius: 10px; padding: 6px 12px; transition: background-color 150ms ease; }
.nav-row label { font-size: 13.5px; }
.nav-row:hover { background-color: #16181D; }
.nav-row.active { background-color: rgba(249,115,22,0.16); }
.nav-row.active label { color: #FDBA74; font-weight: bold; }
.brand-title { font-size: 16px; font-weight: bold; }
.tagline { font-size: 13px; color: #8B93A3; }
.nav-caption { font-size: 11px; font-weight: bold; letter-spacing: 0.08em; color: #8B93A3; }
.nav-search { background-color: #101014; border: 1px solid #23262E; border-radius: 10px; padding: 6px 56px 6px 10px; }
.kbd { font-size: 10px; color: #8B93A3; background-color: #16181D; border: 1px solid #2A2E38; border-radius: 4px; padding: 1px 5px; }
.status-ready { color: #4ADE80; }
.status-dot { color: #4ADE80; font-size: 15px; }
.status-notready { color: #F87171; }
.status-text { font-weight: bold; }
.status-sub { font-size: 12px; color: #8B93A3; }
button.download-link { background: transparent; border: none; box-shadow: none; color: #FDBA74; font-weight: bold; padding: 0px 2px; min-height: 0px; }
button.download-link:hover { background: transparent; }
button.download-link label { text-decoration: underline; }
.updates-dot { color: #F97316; font-size: 9px; }
.hero-title { font-size: 40px; font-weight: 800; }
.hero-subtitle { font-size: 14px; color: #8B93A3; }
.bottom-bar { background-color: #000000; border-top: 1px solid #1E242E; padding: 10px 14px; min-height: 56px; }
.header-tile { background-color: #1A120B; border: 1px solid #3B2513; border-radius: 12px; }
.page-column { }
.game-tile { background-color: #101014; border: 1px solid #23262E; border-radius: 10px; }
button.ghost { background: transparent; border-color: transparent; box-shadow: none; }
button.ghost:hover { background-color: #16181D; }
.tile { border-radius: 10px; }
.tile-0 { background-color: #3B82F6; }
.tile-1 { background-color: #EF4444; }
.tile-2 { background-color: #8B5CF6; }
.tile-3 { background-color: #22C55E; }
.tile label { color: #FFFFFF; font-weight: bold; font-size: 18px; }
label.tile { color: #FFFFFF; font-weight: bold; font-size: 18px; }

label.muted, .muted { color: #8B93A3; }
label.caption, .caption { font-size: 11px; font-weight: bold; color: #8B93A3; }
label.section-caption, .section-caption { font-size: 15px; font-weight: bold; color: #EDF2F7; }
label.accent-text, .accent-text { color: #FDBA74; font-weight: bold; }
label.help-label, .help-label { color: #8B93A3; font-weight: bold; }
.row-separator { background-color: #23262E; min-height: 1px; }
window.hud-window { background: transparent; }
label.warn-text, .warn-text { color: #FBBF24; }
label.danger-title, .danger-title { color: #F87171; font-weight: bold; font-size: 16px; }
label.update-available, .update-available { color: #FDBA74; }
.mono, textview.mono text { font-family: monospace; font-size: 12.5px; }

.card { background-color: #0A0A0C; border: 1px solid #23262E; border-radius: 12px; padding: 16px; box-shadow: 0 1px 3px rgba(0,0,0,0.45); transition: border-color 150ms ease; }
.card:hover { border-color: #333845; }
.card.danger { background-color: #140A0D; border-color: #B91C1C; }
.card-title { font-size: 16px; font-weight: bold; }

button.accent { background-color: #F97316; background-image: linear-gradient(to bottom, #FB923C, #F97316); color: #201003; border-color: #F97316; border-radius: 10px; font-weight: bold; padding: 8px 16px; }
button.accent:hover { background-color: #FB923C; }
button.accent:disabled { background-color: #2A180B; background-image: none; color: #8B93A3; border-color: #2A180B; }
button.play-button { padding: 12px 22px; font-size: 15px; animation: play-pulse 2.4s ease-in-out infinite; }
@keyframes play-pulse {
  0%, 100% { box-shadow: 0 0 0 0 rgba(249,115,22,0); }
  50% { box-shadow: 0 0 18px 2px rgba(249,115,22,0.35); }
}
button.destructive-action { background-color: #B91C1C; color: #FFFFFF; border-color: #B91C1C; border-radius: 10px; font-weight: bold; padding: 8px 16px; }
button.destructive-action:hover { background-color: #DC2626; }

button.executor-card { background-color: #101014; border: 1px solid #23262E; border-radius: 12px; padding: 14px; }
button.executor-card:hover { background-color: #16181D; border-color: #333845; }
button.executor-card.selected { background-color: #331E0C; border-color: #F97316; }
.executor-tile-dark { background-color: #1A1D26; border: 1px solid #23262E; border-radius: 10px; }
.executor-tile-vanilla { background-color: #1A120B; border: 1px solid #3B2513; border-radius: 10px; }
.executor-mark { font-size: 16px; font-weight: bold; }
.executor-check { color: #F97316; font-size: 16px; font-weight: bold; }

switch:checked { background-color: #F97316; border-color: #F97316; }
switch:checked slider { background-color: #FFFFFF; }

list.nav-listbox { background: transparent; }
list.nav-listbox row { background: transparent; padding: 0px 0px; }
list.row-list { background-color: transparent; }
list.row-list > row { background-color: transparent; }
list.row-list > row:focus { background-color: transparent; }
list.row-list row { background: transparent; border-bottom: 1px solid #1E242E; padding: 4px 0px; }
list.plain-list { background: transparent; }
list.plain-list row { background: transparent; padding: 0px; }

.log-panel { background-color: #000000; border-top: 1px solid #1E242E; }
.log-view { background-color: #000000; }
textview.log-view text { background-color: #000000; color: #EDF2F7; font-family: monospace; font-size: 12.5px; }
headerbar { background-color: #000000; border-bottom: 1px solid #1E242E; }
entry, button { border-radius: 8px; }
"#;

/// Install the Runt stylesheet on the default display.
pub fn apply() {
    let Some(display) = gtk4::gdk::Display::default() else {
        return;
    };
    let provider = gtk4::CssProvider::new();
    provider.load_from_string(CSS);
    gtk4::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

/// The logo as a paintable texture, for brand images and the header.
pub fn logo_texture() -> Option<gtk4::gdk::Texture> {
    let bytes = gtk4::glib::Bytes::from_static(LOGO_BYTES);
    gtk4::gdk::Texture::from_bytes(&bytes).ok()
}

/// Per-executor brand artwork embedded in the binary.
const OPIUMWARE_LOGO_BYTES: &[u8] = include_bytes!("../assets/opiumware-logo.png");
const VANILLA_LOGO_BYTES: &[u8] = include_bytes!("../assets/vanilla-logo.png");

/// Any embedded PNG asset as a `size`px image (symbolic fallback).
pub fn asset_image(bytes: &'static [u8], size: i32) -> gtk4::Image {
    asset_image_from_bytes(bytes, size).unwrap_or_else(|| {
        let image = gtk4::Image::from_icon_name("image-missing-symbolic");
        image.set_pixel_size(size);
        image.set_halign(gtk4::Align::Center);
        image.set_valign(gtk4::Align::Center);
        image
    })
}

/// PNG bytes held by the caller (e.g. a cached game thumbnail read
/// from disk) as a `size`px image, or `None` when the bytes are not
/// a loadable image so callers can fall back to another tile.
///
/// The image does not expand: inside `widgets::icon_tile` the tile
/// asks it to expand vertically (`vexpand`), which is what centres
/// the pictogram in the tile under GtkBox's main-axis packing.
pub fn asset_image_from_bytes(bytes: &[u8], size: i32) -> Option<gtk4::Image> {
    let glib_bytes = gtk4::glib::Bytes::from(bytes);
    let texture = gtk4::gdk::Texture::from_bytes(&glib_bytes).ok()?;
    let image = gtk4::Image::from_paintable(Some(&texture));
    image.set_pixel_size(size);
    image.set_halign(gtk4::Align::Center);
    image.set_valign(gtk4::Align::Center);
    image.set_hexpand(false);
    image.set_vexpand(false);
    Some(image)
}

/// Opiumware executor mark (white swoosh-star on transparency).
pub fn opiumware_image(size: i32) -> gtk4::Image {
    asset_image(OPIUMWARE_LOGO_BYTES, size)
}

/// Vanilla Roblox mark (orange tilted square on transparency).
pub fn vanilla_image(size: i32) -> gtk4::Image {
    asset_image(VANILLA_LOGO_BYTES, size)
}

/// Brand mark: logo image at `size`px, shown full-frame (the tilted
/// square's rotated bounding box fills nearly the whole canvas, so
/// any crop would clip its corners). Falls back to a symbolic image.
pub fn brand_image(size: i32) -> gtk4::Image {
    match logo_texture() {
        Some(texture) => {
            let image = gtk4::Image::from_paintable(Some(&texture));
            image.set_pixel_size(size);
            image.set_halign(gtk4::Align::Center);
            image.set_valign(gtk4::Align::Center);
            image
        }
        None => {
            let image = gtk4::Image::from_icon_name("image-missing-symbolic");
            image.set_pixel_size(size);
            image.set_halign(gtk4::Align::Center);
            image.set_valign(gtk4::Align::Center);
            image
        }
    }
}
