// SPDX-License-Identifier: GPL-3.0-or-later
//! Small shared widget builders: cards, switch rows, the install-dir row
//! and page scaffolds.

use gtk4::prelude::*;

use crate::state::App;

/// Standard content card: `.card` styling with margins.
pub fn card() -> gtk4::Box {
    let card = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
        .build();
    card.add_css_class("card");
    card
}

/// Danger-tinted card for the Uninstall page.
pub fn danger_card() -> gtk4::Box {
    let card = card();
    card.add_css_class("danger");
    card
}

/// Fixed-size square tile with its child icon centred both ways.
/// `class` is the tile's CSS class (e.g. `header-tile`,
/// `executor-tile-dark`); callers add further classes as needed.
pub fn icon_tile(
    icon: &impl gtk4::glib::object::IsA<gtk4::Widget>,
    size: i32,
    class: &str,
) -> gtk4::Box {
    let tile = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .width_request(size)
        .height_request(size)
        .halign(gtk4::Align::Center)
        .valign(gtk4::Align::Center)
        .hexpand(false)
        .vexpand(false)
        .build();
    if !class.is_empty() {
        tile.add_css_class(class);
    }
    let icon_widget: gtk4::Widget = icon.as_ref().clone();
    icon_widget.set_halign(gtk4::Align::Center);
    icon_widget.set_valign(gtk4::Align::Center);
    icon_widget.set_hexpand(false);
    // GtkBox packs a vertical box's children from the top along its
    // main axis and does not honour valign there, so a non-expanding
    // child sits at the tile's top edge. Expanding lets the image
    // fill the tile vertically; GtkImage centres the pictogram in
    // its allocation (halign centres it horizontally).
    icon_widget.set_vexpand(true);
    tile.append(&icon_widget);
    tile
}

pub fn card_title(text: &str) -> gtk4::Label {
    let label = gtk4::Label::builder()
        .label(text)
        .halign(gtk4::Align::Start)
        .build();
    label.add_css_class("card-title");
    label
}

/// Muted text that wraps instead of running past the card edge.
pub fn muted_label(text: &str) -> gtk4::Label {
    let label = gtk4::Label::builder()
        .label(text)
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .wrap(true)
        .build();
    label.add_css_class("muted");
    label
}

pub fn wrap_label(text: &str) -> gtk4::Label {
    gtk4::Label::builder()
        .label(text)
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .wrap(true)
        .build()
}

/// Small muted uppercase field caption.
pub fn field_label(text: &str) -> gtk4::Label {
    let label = gtk4::Label::builder()
        .label(&text.to_uppercase())
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .wrap(false)
        .hexpand(true)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .build();
    label.add_css_class("caption");
    label
}

/// Maximum width of a page's content column (Nightcap-style centred
/// column instead of full-width cards trailing off into empty space
/// on wide windows).
pub const PAGE_COLUMN_MAX_WIDTH: i32 = 880;

/// Append a centred, width-clamped column to `parent` and return the
/// column box to append page content to. The column sits in a
/// horizontal row between two expanding spacers; its width request
/// is clamped to `min(max_width, available width)` (see
/// `register_width_clamp`), so it fills narrow windows and stops
/// growing (centred) on wide ones. CSS `max-width` alone does not
/// constrain GtkBox allocation reliably, hence the clamp.
pub fn centered_column(parent: &gtk4::Box, max_width: i32, spacing: i32) -> gtk4::Box {
    let row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .hexpand(true)
        .build();
    let spacer_left = gtk4::Box::builder().hexpand(true).build();
    row.append(&spacer_left);
    let column = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(spacing)
        .halign(gtk4::Align::Center)
        .hexpand(false)
        .build();
    column.add_css_class("page-column");
    row.append(&column);
    let spacer_right = gtk4::Box::builder().hexpand(true).build();
    row.append(&spacer_right);
    register_width_clamp(&row, &column, max_width);
    parent.append(&row);
    column
}

thread_local! {
    /// (source, target, max width) width clamps, polled by
    /// `tick_centered_columns` from the window's 50ms drain tick.
    /// GTK4 has no widget allocation-change signal to connect to
    /// (`size-allocate` is a class vfunc, not a signal), and pages
    /// live for the whole session, so the registry only grows at
    /// build time.
    static WIDTH_CLAMPS: std::cell::RefCell<
        Vec<(gtk4::Widget, gtk4::Box, i32)>,
    > = std::cell::RefCell::new(Vec::new());
}

/// Clamp `target`'s width request to `min(max_width, source's
/// allocated width)`, refreshed by `tick_centered_columns`.
pub fn register_width_clamp(
    source: &impl gtk4::glib::object::IsA<gtk4::Widget>,
    target: &gtk4::Box,
    max_width: i32,
) {
    let source_widget: gtk4::Widget = source.as_ref().clone();
    WIDTH_CLAMPS.with(|clamps| {
        clamps
            .borrow_mut()
            .push((source_widget, target.clone(), max_width));
    });
}

/// Apply every registered width clamp whose source width changed.
/// Called from the window's 50ms drain tick (GTK thread only); the
/// width-request writes are guarded so a resize this triggers
/// converges instead of looping.
pub fn tick_centered_columns() {
    WIDTH_CLAMPS.with(|clamps| {
        for (source, target, max_width) in clamps.borrow().iter() {
            let width = source.width();
            if width <= 0 {
                continue;
            }
            let clamped = width.min(*max_width);
            if target.width_request() != clamped {
                target.set_width_request(clamped);
            }
        }
    });
}

/// Page scaffold: outer box (page margins) plus a centred
/// max-width column holding the title, subtitle and the content box
/// the page appends its cards to.
pub fn page_scaffold(title: &str, subtitle: &str) -> (gtk4::Box, gtk4::Box) {
    let outer = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .margin_top(16)
        .margin_bottom(16)
        .margin_start(20)
        .margin_end(20)
        .build();
    let column = centered_column(&outer, PAGE_COLUMN_MAX_WIDTH, 10);
    let heading = gtk4::Label::builder()
        .label(title)
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .build();
    heading.add_css_class("title-1");
    column.append(&heading);
    let sub = muted_label(subtitle);
    column.append(&sub);
    let content = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(6)
        .build();
    column.append(&content);
    (outer, content)
}

/// Toggle row: labels left (hexpand), switch right. The switch is
/// registered under `key` in the app state so resets can restore it, and
/// desensitized while busy. `on_toggle` receives the new active value.
pub fn switch_row(
    app: &App,
    key: &'static str,
    title: &str,
    subtitle: &str,
    initial: bool,
    on_toggle: impl Fn(&App, bool) + 'static,
) -> gtk4::Box {
    let row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .build();
    let labels = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();
    let title_label = gtk4::Label::builder()
        .label(title)
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .wrap(true)
        .build();
    labels.append(&title_label);
    if !subtitle.is_empty() {
        labels.append(&muted_label(subtitle));
    }
    row.append(&labels);

    let switch = gtk4::Switch::builder().active(initial).build();
    switch.set_valign(gtk4::Align::Center);
    let app_handler = app.clone();
    switch.connect_active_notify(move |switch| {
        // Skip while state is borrowed (e.g. refresh_mirrored()/sync_switch
        // driving set_active programmatically): the value already comes
        // from cfg in that case, and re-entering would panic on RefCell.
        if app_handler.state.try_borrow_mut().is_err() {
            return;
        }
        let value = switch.is_active();
        on_toggle(&app_handler, value);
    });
    row.append(&switch);

    app.state
        .borrow_mut()
        .switch_refs
        .entry(key)
        .or_default()
        .push(switch.clone());
    app.register_sensitive(&switch);
    row
}

/// Warning label shown while the MiniDarwin base download is off. Stored
/// in the app state so any `download_base` switch (either page) toggles
/// every copy.
pub fn no_base_warning(app: &App) -> gtk4::Label {
    let label = gtk4::Label::builder()
        .label(
            "Roblox needs the MiniDarwin system libraries (libc++ and friends). \
             Leave this on unless a matching base is already cached or you manage \
             it yourself.",
        )
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .wrap(true)
        .visible(app.state.borrow().cfg.no_base)
        .build();
    label.add_css_class("warn-text");
    app.state.borrow_mut().no_base_warnings.push(label.clone());
    label
}

/// The three main install toggles, shared by Install and Settings.
pub fn main_option_switches(app: &App, parent: &gtk4::Box) {
    let initial = {
        let cfg = &app.state.borrow().cfg;
        (!cfg.no_launch, !cfg.no_shortcuts, !cfg.no_base)
    };
    parent.append(&switch_row(
        app,
        "launch_after",
        "Launch app after install",
        "Open Roblox when installation finishes.",
        initial.0,
        |app, active| {
            app.state.borrow_mut().cfg.no_launch = !active;
            app.state.borrow().sync_switch("launch_after", active);
        },
    ));
    parent.append(&switch_row(
        app,
        "create_shortcuts",
        "Create shortcuts after install",
        "Add desktop and menu launchers.",
        initial.1,
        |app, active| {
            app.state.borrow_mut().cfg.no_shortcuts = !active;
            app.state.borrow().sync_switch("create_shortcuts", active);
        },
    ));
    parent.append(&switch_row(
        app,
        "download_base",
        "Download MiniDarwin base (needed by Roblox)",
        "System libraries Roblox needs (libc++ and friends).",
        initial.2,
        |app, active| {
            {
                let mut state = app.state.borrow_mut();
                state.cfg.no_base = !active;
                for warning in &state.no_base_warnings {
                    warning.set_visible(!active);
                }
            }
            app.state.borrow().sync_switch("download_base", active);
        },
    ));
    let warning = no_base_warning(app);
    parent.append(&warning);
}

/// The two Rosemary toggles, shared by Install and Settings.
pub fn rosemary_option_switches(app: &App, parent: &gtk4::Box) {
    let initial = {
        let cfg = &app.state.borrow().cfg;
        (cfg.build_rosemary, cfg.allow_stock_rosemary)
    };
    parent.append(&switch_row(
        app,
        "build_rosemary",
        "Build patched Rosemary from source",
        "Compile the patched runtime instead of using a stock download.",
        initial.0,
        |app, active| {
            app.state.borrow_mut().cfg.build_rosemary = active;
            app.state.borrow().sync_switch("build_rosemary", active);
        },
    ));
    parent.append(&switch_row(
        app,
        "allow_stock_rosemary",
        "Allow stock Rosemary for executors",
        "Fall back to an unpatched Rosemary build when no patched one exists.",
        initial.1,
        |app, active| {
            app.state.borrow_mut().cfg.allow_stock_rosemary = active;
            app.state
                .borrow()
                .sync_switch("allow_stock_rosemary", active);
        },
    ));
}

/// Install-directory entry plus Browse button, shared by Install and
/// Settings. Typing keeps `cfg.install_dir` in sync (and mirrors the text
/// into the other page's entry); Browse uses a native folder picker.
pub fn install_dir_row(app: &App) -> (gtk4::Entry, gtk4::Button) {
    let initial = app.state.borrow().cfg.install_dir.clone();
    let entry = gtk4::Entry::builder().text(&initial).hexpand(true).build();
    let browse =
        crate::icons::labeled_button("Browse\u{2026}", "folder-open", crate::icons::BRIGHT, 16);
    app.register_sensitive(&entry);
    app.register_sensitive(&browse);
    app.state
        .borrow_mut()
        .install_dir_entries
        .push(entry.clone());

    let app_changed = app.clone();
    let entry_changed = entry.clone();
    entry.connect_changed(move |_| {
        // Skip while state is borrowed (refresh/browse syncing entry texts
        // programmatically): cfg is already being set by that code path.
        if app_changed.state.try_borrow_mut().is_err() {
            return;
        }
        let mut state = app_changed.state.borrow_mut();
        if state.install_dir_syncing {
            return;
        }
        let dir = entry_changed.text().to_string();
        if dir.trim().is_empty() {
            return;
        }
        state.cfg.set_install_dir(&dir);
        state.install_dir_syncing = true;
        let others: Vec<gtk4::Entry> = state.install_dir_entries.clone();
        for other in &others {
            if other != &entry_changed && other.text() != dir.as_str() {
                other.set_text(&dir);
            }
        }
        state.install_dir_syncing = false;
    });

    let app_browse = app.clone();
    let entry_browse = entry.clone();
    browse.connect_clicked(move |_| {
        let dialog = gtk4::FileDialog::builder()
            .title("Choose install directory")
            .build();
        let current = entry_browse.text().to_string();
        if !current.is_empty() {
            let folder = gtk4::gio::File::for_path(&current);
            dialog.set_initial_folder(Some(&folder));
        }
        let app_browse = app_browse.clone();
        let entry_browse = entry_browse.clone();
        let parent: gtk4::Window = app_browse.window.clone().upcast();
        dialog.select_folder(
            Some(&parent),
            None::<&gtk4::gio::Cancellable>,
            move |result| {
                if let Ok(file) = result {
                    if let Some(path) = file.path() {
                        let dir = path.display().to_string();
                        {
                            let mut state = app_browse.state.borrow_mut();
                            state.cfg.set_install_dir(&dir);
                            state.install_dir_syncing = true;
                            entry_browse.set_text(&dir);
                            let others: Vec<gtk4::Entry> = state.install_dir_entries.clone();
                            for other in &others {
                                if other != &entry_browse {
                                    other.set_text(&dir);
                                }
                            }
                            state.install_dir_syncing = false;
                        }
                        app_browse.log_local(&format!("\u{2713} Install directory: {dir}"));
                    }
                }
            },
        );
    });

    (entry, browse)
}

/// Bold muted section caption above a card (Game/Graphics pages).
pub fn section_caption(text: &str) -> gtk4::Label {
    let label = gtk4::Label::builder()
        .label(text)
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .margin_top(10)
        .margin_bottom(2)
        .build();
    label.add_css_class("section-caption");
    label
}

/// Card header: bold title over a muted subtitle.
pub fn card_header(title: &str, subtitle: &str) -> gtk4::Box {
    let header = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .build();
    header.append(&card_title(title));
    if !subtitle.is_empty() {
        header.append(&muted_label(subtitle));
    }
    header
}

/// Accent-coloured small subhead inside a card (e.g. "Smoothing").
pub fn card_subhead(text: &str) -> gtk4::Label {
    let label = gtk4::Label::builder()
        .label(text)
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .margin_top(4)
        .build();
    label.add_css_class("accent-text");
    label
}

/// Hairline separator between card header/rows.
pub fn row_separator() -> gtk4::Separator {
    let separator = gtk4::Separator::new(gtk4::Orientation::Horizontal);
    separator.add_css_class("row-separator");
    separator
}

/// One labelled setting row: title (+ optional muted sublabel) growing
/// on the left, the control right-aligned and vertically centred.
pub fn setting_row(
    title: &str,
    subtitle: Option<&str>,
    control: &impl gtk4::glib::object::IsA<gtk4::Widget>,
) -> gtk4::Box {
    setting_row_inner(title, subtitle, None, control)
}

/// Like [`setting_row`], plus a muted "?" help marker after the title
/// carrying `help_tooltip`.
pub fn setting_row_help(
    title: &str,
    subtitle: Option<&str>,
    help_tooltip: &str,
    control: &impl gtk4::glib::object::IsA<gtk4::Widget>,
) -> gtk4::Box {
    setting_row_inner(title, subtitle, Some(help_tooltip), control)
}

fn setting_row_inner(
    title: &str,
    subtitle: Option<&str>,
    help_tooltip: Option<&str>,
    control: &impl gtk4::glib::object::IsA<gtk4::Widget>,
) -> gtk4::Box {
    let row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .build();
    let labels = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();
    let title_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .build();
    let title_label = gtk4::Label::builder()
        .label(title)
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .wrap(true)
        .build();
    title_row.append(&title_label);
    if let Some(tooltip) = help_tooltip {
        let help = gtk4::Label::builder()
            .label("?")
            .halign(gtk4::Align::Start)
            .tooltip_text(tooltip)
            .build();
        help.add_css_class("help-label");
        title_row.append(&help);
    }
    labels.append(&title_row);
    if let Some(subtitle) = subtitle {
        if !subtitle.is_empty() {
            labels.append(&muted_label(subtitle));
        }
    }
    row.append(&labels);
    let control_widget: gtk4::Widget = control.as_ref().clone();
    control_widget.set_valign(gtk4::Align::Center);
    row.append(&control_widget);
    row
}

/// Plain app switch for the Game/Graphics pages (independent of the
/// cfg-mirrored `switch_row` key registry). Guarded with
/// `try_borrow_mut` so programmatic state syncs cannot re-enter, and
/// desensitized while a worker job runs.
pub fn game_switch(
    app: &App,
    initial: bool,
    on_toggle: impl Fn(&App, bool) + 'static,
) -> gtk4::Switch {
    let switch = gtk4::Switch::builder().active(initial).build();
    switch.set_valign(gtk4::Align::Center);
    let app_handler = app.clone();
    switch.connect_active_notify(move |switch| {
        if app_handler.state.try_borrow_mut().is_err() {
            return;
        }
        let value = switch.is_active();
        on_toggle(&app_handler, value);
    });
    app.register_sensitive(&switch);
    switch
}

/// Dropdown over string options with `selected` preselected (index 0
/// when the stored value is not among the options).
pub fn string_dropdown(options: &[&str], selected: &str) -> gtk4::DropDown {
    let dropdown = gtk4::DropDown::from_strings(options);
    let index = options.iter().position(|o| *o == selected).unwrap_or(0);
    dropdown.set_selected(index as u32);
    dropdown
}

/// Current dropdown value (empty string when nothing is selected).
pub fn dropdown_value(dropdown: &gtk4::DropDown, options: &[&str]) -> String {
    options
        .get(dropdown.selected() as usize)
        .map(|s| s.to_string())
        .unwrap_or_default()
}

/// A labeled install-directory block: caption + entry/Browse row.
pub fn install_dir_block(app: &App, parent: &gtk4::Box) {
    parent.append(&field_label("Install directory"));
    let row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    let (entry, browse) = install_dir_row(app);
    row.append(&entry);
    row.append(&browse);
    parent.append(&row);
}
