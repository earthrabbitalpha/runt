// SPDX-License-Identifier: GPL-3.0-or-later
//! Uninstall page: danger card behind a destructive confirm.

use gtk4::prelude::*;

use crate::dialogs;
use crate::state::App;
use crate::widgets;

pub fn build(app: &App) -> gtk4::Widget {
    let (outer, content) = widgets::page_scaffold(
        "Uninstall",
        "Remove the Runt install directory and its shortcuts.",
    );

    let card = widgets::danger_card();
    let title = gtk4::Label::builder()
        .label("Remove Runt")
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .build();
    title.add_css_class("danger-title");
    card.append(&title);
    card.append(&widgets::wrap_label(
        "Remove the install directory and every shortcut? This deletes the \
         Rosemary prefixes, downloaded payloads and launchers under the \
         install directory. It refuses to touch a directory without a \
         Runt install marker.",
    ));
    let dir_label = gtk4::Label::builder()
        .label(&format!(
            "Install directory: {}",
            app.state.borrow().cfg.install_dir
        ))
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .wrap(true)
        .selectable(true)
        .build();
    dir_label.add_css_class("mono");
    dir_label.add_css_class("muted");
    card.append(&dir_label);
    app.state.borrow_mut().uninstall_dir_label = Some(dir_label);

    let button = crate::icons::labeled_button("Uninstall Runt", "trash-2", "#FFFFFF", 16);
    button.add_css_class("destructive-action");
    button.set_halign(gtk4::Align::Start);
    button.set_size_request(200, 38);
    card.append(&button);
    content.append(&card);

    app.register_sensitive(&button);
    let app_click = app.clone();
    button.connect_clicked(move |_| {
        let parent: gtk4::Widget = app_click.window.clone().upcast();
        let app_confirm = app_click.clone();
        dialogs::present_uninstall_confirm(&parent, move || {
            let mut cfg = app_confirm.cfg_snapshot();
            cfg.assume_yes = true;
            app_confirm.spawn_result("Uninstall", move |gui| runt_core::uninstall::run(&cfg, gui));
        });
    });

    outer.upcast()
}
