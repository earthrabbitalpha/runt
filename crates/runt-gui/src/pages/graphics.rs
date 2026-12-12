// SPDX-License-Identifier: GPL-3.0-or-later
//! Graphics page: frame-rate limit, present mode, render scale and
//! present filter — all of which really apply (via the FastFlags map
//! and Rosemary launcher env vars), at the next launch.

use gtk4::prelude::*;
use runt_core::ui::Ui as _;

use crate::state::App;
use crate::widgets;

const FPS_KEY: &str = "DFIntTaskSchedulerTargetFps";
const FPS_LIMITS: [&str; 6] = ["Roblox", "60", "120", "144", "240", "Unlimited"];
const PRESENT_MODES: [&str; 3] = ["Auto", "FIFO", "Immediate"];
const RENDER_SCALES: [&str; 5] = [
    "Native (100%)",
    "Balanced (77%)",
    "Quality (67%)",
    "Performance (50%)",
    "Ultra Performance (33%)",
];
const PRESENT_FILTERS: [&str; 2] = ["Linear", "Nearest"];

/// Apply an FPS-limit choice to the persistent FastFlags map and
/// push it to every installed prefix. Runs on a worker thread:
/// "Roblox" removes the flag, "Unlimited" writes a large sentinel
/// (the client hard-caps presentation itself), anything else is
/// the numeric cap.
fn apply_fps_limit(app: &App, limit: String) {
    let cfg = app.cfg_snapshot();
    app.spawn_worker(move |gui| {
        let mut flags = runt_core::fastflags::load_flags(&cfg);
        match limit.as_str() {
            "Roblox" => {
                flags.remove(FPS_KEY);
            }
            "Unlimited" => {
                flags.insert(
                    FPS_KEY.to_string(),
                    runt_core::fastflags::FlagValue::Int(9999),
                );
            }
            other => match other.parse::<i64>() {
                Ok(fps) => {
                    flags.insert(
                        FPS_KEY.to_string(),
                        runt_core::fastflags::FlagValue::Int(fps),
                    );
                }
                Err(_) => {
                    flags.remove(FPS_KEY);
                }
            },
        }
        if let Err(err) = runt_core::fastflags::save_flags(&cfg, &flags) {
            gui.error(&format!("Could not save the frame-rate limit: {err:#}"));
            return;
        }
        for instance in runt_core::instances::load_instances(&cfg) {
            match runt_core::fastflags::apply_to_prefix(&cfg, &instance.prefix_dir) {
                Ok(()) => gui.info(&format!(
                    "Frame-rate limit applied to {} ({})",
                    instance.name, instance.prefix_dir
                )),
                Err(err) => gui.warn(&format!(
                    "Could not apply the frame-rate limit to {}: {err:#}",
                    instance.name
                )),
            }
        }
        gui.success("Frame-rate limit saved \u{2014} applies at next launch");
        gui.refresh_fastflags();
    });
}

fn page_header() -> gtk4::Box {
    let header = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .build();
    let icon = crate::icons::icon_image("monitor", crate::icons::ACTIVE, 22);
    let tile = widgets::icon_tile(&icon, 40, "header-tile");
    header.append(&tile);

    let titles = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();
    let heading = gtk4::Label::builder()
        .label("Graphics")
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .build();
    heading.add_css_class("title-2");
    titles.append(&heading);
    titles.append(&widgets::muted_label(
        "Frame rate, image quality and performance",
    ));
    header.append(&titles);
    header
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

    // --- Frames -----------------------------------------------------
    outer.append(&widgets::section_caption("Frames"));
    let frames_card = widgets::card();
    frames_card.append(&widgets::card_header(
        "Frame rate",
        "Roblox setting leaves the cap to the in-game menu",
    ));
    frames_card.append(&widgets::row_separator());

    let limit_dropdown = widgets::string_dropdown(&FPS_LIMITS, &settings.fps_limit);
    app.register_sensitive(&limit_dropdown);
    let app_limit = app.clone();
    limit_dropdown.connect_selected_notify(move |dropdown| {
        if app_limit.state.try_borrow_mut().is_err() {
            return;
        }
        let value = widgets::dropdown_value(dropdown, &FPS_LIMITS);
        app_limit.update_game_settings(|s| s.fps_limit = value.clone());
        apply_fps_limit(&app_limit, value);
    });
    frames_card.append(&widgets::setting_row("Limit", None, &limit_dropdown));
    frames_card.append(&widgets::row_separator());

    let vsync_switch = widgets::game_switch(app, settings.vsync, |app, active| {
        app.update_game_settings(|s| s.vsync = active);
        app.apply_present_mode();
    });
    frames_card.append(&widgets::setting_row_help(
        "VSync",
        None,
        "Waits for the display refresh before presenting a frame. \
         Smoother, but held to your refresh rate.",
        &vsync_switch,
    ));
    frames_card.append(&widgets::row_separator());

    let present_dropdown = widgets::string_dropdown(&PRESENT_MODES, &settings.present_mode);
    app.register_sensitive(&present_dropdown);
    let app_present = app.clone();
    present_dropdown.connect_selected_notify(move |dropdown| {
        if app_present.state.try_borrow_mut().is_err() {
            return;
        }
        let value = widgets::dropdown_value(dropdown, &PRESENT_MODES);
        app_present.update_game_settings(|s| s.present_mode = value);
        app_present.apply_present_mode();
    });
    frames_card.append(&widgets::setting_row(
        "Present mode",
        None,
        &present_dropdown,
    ));
    outer.append(&frames_card);

    // --- Image quality: upscaling -----------------------------------
    outer.append(&widgets::section_caption("Image quality"));
    let upscaling_card = widgets::card();
    upscaling_card.append(&widgets::card_header(
        "Upscaling",
        "Draws the 3D world smaller for speed and rebuilds it at full size",
    ));
    upscaling_card.append(&widgets::row_separator());

    let render_scale_dropdown = widgets::string_dropdown(&RENDER_SCALES, &settings.render_scale);
    app.register_sensitive(&render_scale_dropdown);
    let app_scale = app.clone();
    render_scale_dropdown.connect_selected_notify(move |dropdown| {
        if app_scale.state.try_borrow_mut().is_err() {
            return;
        }
        let value = widgets::dropdown_value(dropdown, &RENDER_SCALES);
        app_scale.update_game_settings(|s| s.render_scale = value);
        app_scale.apply_render_scale();
    });
    let filter_dropdown = widgets::string_dropdown(&PRESENT_FILTERS, &settings.present_filter);
    app.register_sensitive(&filter_dropdown);
    let app_filter = app.clone();
    filter_dropdown.connect_selected_notify(move |dropdown| {
        if app_filter.state.try_borrow_mut().is_err() {
            return;
        }
        let value = widgets::dropdown_value(dropdown, &PRESENT_FILTERS);
        app_filter.update_game_settings(|s| s.present_filter = value);
        app_filter.apply_render_scale();
    });
    upscaling_card.append(&widgets::setting_row(
        "Present filter",
        Some("Smooth (linear) or crisp (nearest) upscale"),
        &filter_dropdown,
    ));
    upscaling_card.append(&widgets::row_separator());
    upscaling_card.append(&widgets::setting_row(
        "Render scale",
        None,
        &render_scale_dropdown,
    ));
    outer.append(&upscaling_card);

    outer.append(&widgets::muted_label(
        "Frame-rate limit applies via FastFlags at the next launch. \
         Present mode, render scale and present filter apply through \
         Rosemary's launcher environment at the next launch. \
         Anti-aliasing is controlled by the client's in-game quality \
         settings.",
    ));
    outer.upcast()
}
