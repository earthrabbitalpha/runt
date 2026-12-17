// SPDX-License-Identifier: GPL-3.0-or-later
//! Diagnostics page: a label/value report built on Refresh.

use std::path::{Path, PathBuf};

use gtk4::prelude::*;
use runt_core::config::Config;

use crate::state::App;
use crate::widgets;

fn which(prog: &str) -> Option<String> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(prog);
        if is_executable_file(&candidate) {
            return Some(candidate.display().to_string());
        }
    }
    None
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable_file(path: &Path) -> bool {
    path.is_file()
}

fn report_parts(label: &str, path: &Path) -> (String, String) {
    match std::fs::metadata(path) {
        Ok(meta) => {
            let kind = if meta.is_dir() { "dir" } else { "file" };
            (label.to_string(), format!("{} ({kind})", path.display()))
        }
        Err(_) => (label.to_string(), format!("{} (missing)", path.display())),
    }
}

pub(crate) fn report_line(label: &str, path: &Path) -> String {
    let (label, value) = report_parts(label, path);
    format!("{label}: {value}")
}

fn executor_bundles(id: &str) -> Vec<(&'static str, &'static str)> {
    match id {
        "opiumware" => vec![
            ("Opiumware", "Opiumware.app"),
            ("Roblox (Opiumware)", "Roblox.app"),
        ],
        _ => Vec::new(),
    }
}

pub(crate) fn build_diagnostics_rows(cfg: &Config) -> Vec<(String, String)> {
    let mut rows: Vec<(String, String)> = Vec::new();
    rows.push((
        "Host".to_string(),
        format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH),
    ));
    rows.push(("Install directory".to_string(), cfg.install_dir.clone()));

    let vanilla_prefix = PathBuf::from(cfg.prefix_for("vanilla"));
    rows.push(report_parts("Vanilla prefix", &vanilla_prefix));
    rows.push(report_parts(
        "RobloxVanilla.app",
        &vanilla_prefix.join("root/Applications/RobloxVanilla.app"),
    ));
    for executor in runt_core::executor::all() {
        let id = executor.id();
        if id == "vanilla" {
            continue;
        }
        let prefix = PathBuf::from(cfg.prefix_for(id));
        rows.push(report_parts(
            &format!("{} prefix", executor.name()),
            &prefix,
        ));
        let apps = prefix.join("root/Applications");
        for (label, bundle) in executor_bundles(id) {
            rows.push(report_parts(label, &apps.join(bundle)));
        }
    }

    let bundled = PathBuf::from(cfg.bundled_rosemary_dir()).join("AppRun");
    rows.push(report_parts("Stock Rosemary", &bundled));
    if let Some(shipped) = runt_core::rosemary::shipped_dir() {
        let appimage_rosemary = PathBuf::from(shipped).join("AppRun");
        rows.push(report_parts("AppImage Rosemary", &appimage_rosemary));
    }
    let patched = PathBuf::from(cfg.patched_rosemary_path());
    rows.push(report_parts("Patched Rosemary", &patched));

    match which("rosemary") {
        Some(path) => rows.push(("System Rosemary".to_string(), path)),
        None => rows.push(("System Rosemary".to_string(), "none on PATH".to_string())),
    }
    match runt_core::rosemary::can_build() {
        Ok(()) => rows.push((
            "Rosemary build toolchain".to_string(),
            "available".to_string(),
        )),
        Err(err) => rows.push(("Rosemary build toolchain".to_string(), format!("{err:#}"))),
    }
    if std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some() {
        rows.push(("Graphical session".to_string(), "detected".to_string()));
    } else {
        rows.push((
            "Graphical session".to_string(),
            "No DISPLAY or WAYLAND_DISPLAY; apps cannot start here".to_string(),
        ));
    }
    rows.push(("Logs".to_string(), cfg.log_dir()));
    rows
}

pub(crate) fn build_rosemary_status(cfg: &Config) -> String {
    let mut lines = Vec::new();
    let bundled = PathBuf::from(cfg.bundled_rosemary_dir()).join("AppRun");
    lines.push(report_line("Bundled AppImage", &bundled));
    if let Some(shipped) = runt_core::rosemary::shipped_dir() {
        let appimage_rosemary = PathBuf::from(shipped).join("AppRun");
        lines.push(report_line("AppImage Rosemary", &appimage_rosemary));
    }
    let patched = PathBuf::from(cfg.patched_rosemary_path());
    lines.push(report_line("Patched build", &patched));
    match which("rosemary") {
        Some(path) => lines.push(format!("System Rosemary: {path}")),
        None => lines.push("No system Rosemary on PATH".to_string()),
    }
    match runt_core::rosemary::plan(cfg) {
        Err(err) => lines.push(format!("Next: {err:#}")),
        Ok(choice) => {
            lines.push(format!("Next: {} ({})", choice.branch, choice.reason));
            let path = choice.path.clone();
            if !path.is_empty() {
                lines.push(format!("Selected executable: {path}"));
                if let Ok(resolved) = std::fs::canonicalize(&path) {
                    let resolved = resolved.display().to_string();
                    if resolved != path {
                        lines.push(format!("Resolved executable: {resolved}"));
                    }
                }
            }
            if !choice.note.is_empty() {
                lines.push(format!("Note: {}", choice.note));
            }
            if choice.patched {
                lines.push(format!("Next: {} carries the Runt patches", choice.branch));
            }
        }
    }
    match runt_core::rosemary::can_build() {
        Ok(()) => lines.push("Build toolchain: available".to_string()),
        Err(err) => lines.push(format!("Build toolchain: {err:#}")),
    }
    lines.join("\n")
}

fn diag_row(label_text: &str, value_text: &str) -> gtk4::ListBoxRow {
    let row = gtk4::ListBoxRow::new();
    row.set_selectable(false);
    row.set_activatable(false);
    let inner = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .margin_top(5)
        .margin_bottom(5)
        .margin_start(4)
        .margin_end(4)
        .hexpand(true)
        .build();
    let label = gtk4::Label::builder()
        .label(label_text)
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .width_request(230)
        .wrap(true)
        .build();
    label.add_css_class("mono");
    inner.append(&label);
    let value = gtk4::Label::builder()
        .label(value_text)
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .hexpand(true)
        .wrap(true)
        .selectable(true)
        .build();
    value.add_css_class("mono");
    inner.append(&value);
    row.set_child(Some(&inner));
    row
}

fn rebuild(app: &App, list: &gtk4::ListBox, placeholder: &gtk4::Label) {
    list.remove_all();
    let rows = app.state.borrow().diagnostics_rows.clone();
    if rows.is_empty() {
        placeholder.set_visible(true);
        return;
    }
    placeholder.set_visible(false);
    for (label, value) in &rows {
        list.append(&diag_row(label, value));
    }
}

pub fn build(app: &App) -> gtk4::Widget {
    let (outer, content) = widgets::page_scaffold(
        "Diagnostics",
        "Report on the install, prefixes and runtime availability.",
    );

    let header_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .build();
    let spacer = gtk4::Box::builder().hexpand(true).build();
    header_row.append(&spacer);
    let refresh = crate::icons::labeled_button("Refresh", "refresh-ccw", crate::icons::BRIGHT, 16);
    header_row.append(&refresh);
    content.append(&header_row);

    let card = widgets::card();
    let placeholder = widgets::muted_label("Press Refresh to build the diagnostics report.");
    card.append(&placeholder);
    let list = gtk4::ListBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .hexpand(true)
        .build();
    list.add_css_class("row-list");
    card.append(&list);
    content.append(&card);
    app.state.borrow_mut().diagnostics_list = Some(list.clone());

    let app_refresh = app.clone();
    refresh.connect_clicked(move |_| {
        let cfg = app_refresh.state.borrow().cfg.clone();
        app_refresh.state.borrow_mut().diagnostics_rows = build_diagnostics_rows(&cfg);
        rebuild(&app_refresh, &list, &placeholder);
    });

    outer.upcast()
}
