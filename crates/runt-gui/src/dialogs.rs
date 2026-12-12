// SPDX-License-Identifier: GPL-3.0-or-later
//! Modal dialogs presented on the GTK thread. Each presenter hands the
//! worker's reply sender to the dialog's response handler, so the worker
//! thread stays blocked until the user answers.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::Sender;

use adw::prelude::*;

/// Respond to a worker confirm prompt with an AlertDialog.
pub fn present_confirm(parent: &gtk4::Widget, prompt: &str, reply: Sender<bool>) {
    let dialog = adw::AlertDialog::builder()
        .heading("Runt")
        .body(prompt)
        .close_response("no")
        .default_response("no")
        .build();
    dialog.add_response("no", "No");
    dialog.add_response("yes", "Yes");
    dialog.set_response_appearance("yes", adw::ResponseAppearance::Suggested);
    let reply = Rc::new(RefCell::new(Some(reply)));
    let reply_response = reply.clone();
    dialog.connect_response(None, move |_, response| {
        if let Some(reply) = reply_response.borrow_mut().take() {
            let _ = reply.send(response == "yes");
        }
    });
    dialog.present(Some(parent));
}

/// Respond to a worker prompt with an AlertDialog carrying a text entry.
pub fn present_prompt(parent: &gtk4::Widget, prompt: &str, fallback: &str, reply: Sender<String>) {
    let entry = gtk4::Entry::builder()
        .text(fallback)
        .hexpand(true)
        .activates_default(true)
        .build();
    let dialog = adw::AlertDialog::builder()
        .heading("Runt")
        .body(prompt)
        .close_response("cancel")
        .default_response("ok")
        .extra_child(&entry)
        .build();
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("ok", "OK");
    dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);

    let fallback = fallback.to_string();
    let reply = Rc::new(RefCell::new(Some(reply)));
    let send =
        move |reply: &Rc<RefCell<Option<Sender<String>>>>, entry: &gtk4::Entry, accepted: bool| {
            if let Some(reply) = reply.borrow_mut().take() {
                let text = entry.text().to_string();
                let value = if accepted && !text.is_empty() {
                    text
                } else {
                    fallback.clone()
                };
                let _ = reply.send(value);
            }
        };
    let reply_response = reply.clone();
    let entry_response = entry.clone();
    let send_response = Rc::new(send);
    let send_for_response = send_response.clone();
    dialog.connect_response(None, move |_, response| {
        send_for_response(&reply_response, &entry_response, response == "ok");
    });
    let reply_activate = reply.clone();
    let send_for_activate = send_response.clone();
    entry.connect_activate(move |entry| {
        send_for_activate(&reply_activate, entry, true);
    });
    dialog.present(Some(parent));
}

/// Respond to a worker select request. One button per option lives in the
/// dialog's extra child; Cancel (or closing) drops the reply.
pub fn present_select(
    parent: &gtk4::Widget,
    title: &str,
    options: &[String],
    reply: Sender<usize>,
) {
    let list = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(6)
        .build();
    let dialog = adw::AlertDialog::builder()
        .heading(title)
        .close_response("cancel")
        .extra_child(&list)
        .build();
    dialog.add_response("cancel", "Cancel");

    let reply = Rc::new(RefCell::new(Some(reply)));
    for (index, option) in options.iter().enumerate() {
        let button = gtk4::Button::with_label(option);
        button.set_halign(gtk4::Align::Start);
        button.set_hexpand(true);
        let reply_button = reply.clone();
        let dialog_button = dialog.clone();
        button.connect_clicked(move |_| {
            if let Some(reply) = reply_button.borrow_mut().take() {
                let _ = reply.send(index);
            }
            dialog_button.force_close();
        });
        list.append(&button);
    }
    let reply_response = reply.clone();
    dialog.connect_response(None, move |_, _| {
        // Dropping the sender unblocks the worker with an error.
        let _ = reply_response.borrow_mut().take();
    });
    dialog.present(Some(parent));
}

/// Confirm an uninstall (triggered directly on the GTK thread, not from a
/// worker). Runs `on_confirm` on the destructive response.
pub fn present_uninstall_confirm(parent: &gtk4::Widget, on_confirm: impl FnOnce() + 'static) {
    let dialog = adw::AlertDialog::builder()
        .heading("Uninstall Runt")
        .body("Remove the install directory and every shortcut?")
        .close_response("cancel")
        .default_response("cancel")
        .build();
    dialog.add_response("cancel", "No");
    dialog.add_response("uninstall", "Yes, uninstall");
    dialog.set_response_appearance("uninstall", adw::ResponseAppearance::Destructive);
    let callback = Rc::new(RefCell::new(Some(on_confirm)));
    dialog.connect_response(None, move |_, response| {
        if response == "uninstall" {
            if let Some(callback) = callback.borrow_mut().take() {
                callback();
            }
        }
    });
    dialog.present(Some(parent));
}
