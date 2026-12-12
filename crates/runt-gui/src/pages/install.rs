// SPDX-License-Identifier: GPL-3.0-or-later
//! Install / update page.

use gtk4::prelude::*;

use crate::state::App;
use crate::widgets;

struct ExecutorButton {
    button: gtk4::Button,
    check: gtk4::Image,
}

fn executor_button(
    mark_image: gtk4::Image,
    tile_class: &str,
    title: &str,
    line1: &str,
    line2: &str,
    selected: bool,
) -> ExecutorButton {
    let button = gtk4::Button::builder().hexpand(true).build();
    button.add_css_class("executor-card");
    if selected {
        button.add_css_class("selected");
    }
    let inner = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(4)
        .build();
    let head = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .build();
    // Executor mark centred in a 44px tile (dark for Opiumware's
    // white logo, orange-tinted dark for Vanilla's orange logo).
    let mark_tile = widgets::icon_tile(&mark_image, 44, tile_class);
    head.append(&mark_tile);
    let title_label = gtk4::Label::builder()
        .label(title)
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .valign(gtk4::Align::Center)
        .hexpand(true)
        .build();
    title_label.add_css_class("title-3");
    head.append(&title_label);
    let check = crate::icons::icon_image("check", "#F97316", 20);
    check.set_visible(selected);
    check.set_halign(gtk4::Align::Center);
    check.set_valign(gtk4::Align::Center);
    head.append(&check);
    inner.append(&head);
    inner.append(&widgets::muted_label(line1));
    inner.append(&widgets::muted_label(line2));
    button.set_child(Some(&inner));
    ExecutorButton { button, check }
}

fn apply_selection(buttons: &[ExecutorButton], opiumware: bool, vanilla: bool) {
    for (selected, card) in [(opiumware, &buttons[0]), (vanilla, &buttons[1])] {
        if selected {
            card.button.add_css_class("selected");
        } else {
            card.button.remove_css_class("selected");
        }
        card.check.set_visible(selected);
    }
}

pub fn build(app: &App) -> gtk4::Widget {
    let (outer, content) = widgets::page_scaffold(
        "Install / update",
        "Install vanilla Roblox and your chosen executor into the Runt prefix.",
    );

    let card = widgets::card();
    card.append(&widgets::field_label("Executor"));
    let row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .build();
    let opiumware = executor_button(
        crate::style::opiumware_image(30),
        "executor-tile-dark",
        "Opiumware",
        "Patched executor in its own",
        "prefix, with launcher shortcuts.",
        true,
    );
    let vanilla = executor_button(
        crate::style::vanilla_image(30),
        "executor-tile-vanilla",
        "Vanilla only",
        "Pristine Roblox base only \u{2014}",
        "no executor injection.",
        false,
    );
    row.append(&opiumware.button);
    row.append(&vanilla.button);
    card.append(&row);
    card.append(&widgets::muted_label(
        "Vanilla Roblox is always installed as the pristine base, so it keeps \
         working even when an executor is selected. If both are selected, vanilla \
         takes precedence; if nothing is checked, Opiumware (the Runt default) \
         is installed.",
    ));
    card.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));

    widgets::install_dir_block(app, &card);

    let install_button =
        crate::icons::labeled_button("Install / update", "download", crate::icons::ON_ACCENT, 16);
    install_button.add_css_class("accent");
    install_button.set_halign(gtk4::Align::Start);
    install_button.set_size_request(240, 40);
    card.append(&install_button);
    content.append(&card);

    let buttons = std::rc::Rc::new(vec![opiumware, vanilla]);
    app.register_sensitive(&buttons[0].button);
    app.register_sensitive(&buttons[1].button);
    app.register_sensitive(&install_button);
    for index in 0..2 {
        let app_click = app.clone();
        let buttons_click = buttons.clone();
        buttons[index].button.connect_clicked(move |_| {
            {
                let mut state = app_click.state.borrow_mut();
                if index == 0 {
                    state.check_opiumware = !state.check_opiumware;
                } else {
                    state.check_vanilla_only = !state.check_vanilla_only;
                }
            }
            let state = app_click.state.borrow();
            apply_selection(
                &buttons_click,
                state.check_opiumware,
                state.check_vanilla_only,
            );
        });
    }

    let app_install = app.clone();
    install_button.connect_clicked(move |_| {
        let mut cfg = app_install.cfg_snapshot();
        cfg.executors = app_install.state.borrow().install_executors();
        app_install.spawn_result("Install", move |gui| runt_core::installer::run(&cfg, gui));
    });

    let options = widgets::card();
    options.append(&widgets::card_title("Options"));
    widgets::main_option_switches(app, &options);
    let spacer = gtk4::Box::builder().height_request(6).build();
    options.append(&spacer);
    widgets::rosemary_option_switches(app, &options);
    content.append(&options);

    outer.upcast()
}
