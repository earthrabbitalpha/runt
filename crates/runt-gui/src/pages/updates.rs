// SPDX-License-Identifier: GPL-3.0-or-later
//! Updates page: version card, check and self-update actions.

use gtk4::prelude::*;
use runt_core::ui::Ui;
use runt_core::version::VERSION;

use crate::state::{App, GuiEvent};
use crate::style;
use crate::widgets;

/// Refresh the status label (and the sidebar dot) from app state.
pub fn refresh_status(app: &App) {
    let state = app.state.borrow();
    let available = state.update_status_text.contains("is available");
    if let Some(label) = &state.update_status_label {
        label.set_text(&state.update_status_text);
        if available {
            label.add_css_class("update-available");
        } else {
            label.remove_css_class("update-available");
        }
    }
    if let Some(dot) = &state.updates_dot {
        dot.set_visible(available);
    }
}

/// Availability + status text for a resolved latest Roblox client.
/// Available when the latest upload differs from both the
/// last-installed upload (else the configured pin) and the
/// configured pin itself.
fn roblox_status(
    cfg: &runt_core::config::Config,
    latest: &runt_core::roblox::Version,
) -> (String, bool) {
    let installed = runt_core::versions::load_last_installed(cfg);
    let installed_upload = installed.as_ref().map(|l| l.upload.clone());
    let current = installed_upload
        .clone()
        .unwrap_or_else(|| cfg.roblox_version.clone());
    let available = latest.upload != current && latest.upload != cfg.roblox_version;
    let latest_display = if latest.version.trim().is_empty() {
        latest
            .upload
            .trim()
            .strip_prefix("version-")
            .unwrap_or(latest.upload.trim())
            .to_string()
    } else {
        latest.version.clone()
    };
    if available {
        let you_have = installed
            .as_ref()
            .and_then(|l| {
                if l.version.trim().is_empty() {
                    None
                } else {
                    Some(l.version.trim().to_string())
                }
            })
            .unwrap_or_else(|| crate::state::roblox_version_display(cfg));
        (
            format!("Roblox {latest_display} is available (you have {you_have})."),
            true,
        )
    } else {
        (format!("Roblox {latest_display} is up to date."), false)
    }
}

/// Resolve the vendor script and compare it with the installed
/// record. `Ok(None)` means no record (not installed); `Ok(Some)`
/// lists the changed payloads (empty when up to date). `suffix`
/// distinguishes the temp dir (manual checks vs the `-bg`
/// background check).
fn check_payload_changed(
    cfg: &runt_core::config::Config,
    suffix: &str,
) -> anyhow::Result<Option<Vec<String>>> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "runt-payload-check-{}{suffix}-{n}",
        std::process::id()
    ));
    let _ = std::fs::create_dir_all(&dir);
    let result =
        runt_core::upstream::resolve_opiumware(&cfg.opiumware_script_url, &dir.to_string_lossy());
    let _ = std::fs::remove_dir_all(&dir);
    let resolved = result?;
    match runt_core::upstream::load_record(&cfg.install_dir) {
        Ok((prev, true)) => Ok(Some(runt_core::upstream::changed_payloads(
            &prev, &resolved,
        ))),
        _ => Ok(None),
    }
}

/// One-click Roblox client update: resolve the latest production
/// client, reinstall base + Opiumware prefixes pinned to it, and
/// record the pin. No-op while another job is running.
pub fn spawn_roblox_update(app: &App) {
    if app.is_busy() {
        return;
    }
    let cfg = app.state.borrow().cfg.clone();
    app.state.borrow_mut().busy_label = "Update Roblox".to_string();
    let tx = app.events_tx.clone();
    app.spawn_worker(move |gui| {
        gui.info("Checking for the latest Roblox client\u{2026}");
        let latest = match runt_core::roblox::latest() {
            Ok(v) => v,
            Err(err) => {
                let message = format!("Roblox update check failed: {err:#}");
                gui.error(&message);
                let _ = tx.send(GuiEvent::RobloxChecked(message, false));
                return;
            }
        };
        gui.info(&format!(
            "Updating Roblox to {} ({})",
            latest.version, latest.upload
        ));
        let mut cfg2 = cfg;
        cfg2.set_roblox_version(&latest.upload);
        cfg2.roblox_version_explicit = true;
        cfg2.executors = vec!["opiumware".to_string()];
        if let Err(err) = runt_core::installer::run(&cfg2, &gui) {
            let message = format!("Roblox update failed: {err:#}");
            gui.error(&message);
            let _ = tx.send(GuiEvent::RobloxChecked(message, false));
            return;
        }
        let _ = runt_core::versions::save_pin(
            &cfg2,
            &runt_core::versions::Pin {
                upload: latest.upload.clone(),
                version: latest.version.clone(),
                sha256: String::new(),
                pinned_at: runt_core::versions::now_rfc3339_utc(),
            },
        );
        gui.success(
            "Roblox updated to the latest client. If Opiumware's UI can't \
             attach, roll back from the Instances tab.",
        );
        let _ = tx.send(GuiEvent::RobloxChecked(
            format!("Roblox {} is up to date.", latest.version),
            false,
        ));
        let _ = tx.send(GuiEvent::RefreshInstances);
    });
}

/// Background checks (startup + periodic, see `window.rs`): resolve
/// the Opiumware payload from the vendor script — auto-installing
/// it when the default instance is free — then resolve the latest
/// Roblox client for the Updates card / Home banner. Runs on a
/// plain thread (never sets busy); only Send clones are captured.
pub fn background_check(app: &App) {
    let gui = app.gui_ui();
    let cfg = app.state.borrow().cfg.clone();
    let tx = app.events_tx.clone();
    let busy = app.busy.clone();
    std::thread::spawn(move || {
        // 1) Opiumware payload auto-update.
        match check_payload_changed(&cfg, "-bg") {
            Err(err) => {
                gui.warn(&format!("Background Opiumware check failed: {err:#}"));
            }
            Ok(None) => {
                // Not installed; the manual Install flow covers it.
            }
            Ok(Some(changed)) => {
                if changed.is_empty() {
                    let _ = tx.send(GuiEvent::PayloadChecked(
                        "Opiumware payload is up to date.".to_string(),
                        false,
                    ));
                } else {
                    let available_msg =
                        format!("Newer Opiumware payload available: {}.", changed.join(", "));
                    let inst = runt_core::instances::load_instances(&cfg)
                        .into_iter()
                        .find(|i| i.id == "opiumware");
                    let deferred = match &inst {
                        None => true,
                        Some(inst) => {
                            inst.opiumware_lib.is_some()
                                || !runt_core::proc::running_prefixes(&inst.prefix_dir).is_empty()
                                || busy.load(std::sync::atomic::Ordering::SeqCst)
                        }
                    };
                    if deferred {
                        gui.warn(&format!(
                            "New Opiumware payload available ({}); will update \
                             when the instance is free \u{2014} use Update \
                             Opiumware on the Updates page.",
                            changed.join(", ")
                        ));
                        let _ = tx.send(GuiEvent::PayloadChecked(available_msg, true));
                    } else {
                        let inst = inst.expect("deferred=false implies an instance");
                        gui.warn(&format!(
                            "New Opiumware payload ({}); auto-updating\u{2026}",
                            changed.join(", ")
                        ));
                        match runt_core::installer::install_instance(&cfg, &inst, &gui) {
                            Ok(()) => {
                                gui.success("Opiumware auto-updated to the latest payload.");
                                let _ = tx.send(GuiEvent::PayloadChecked(
                                    "Opiumware payload is up to date.".to_string(),
                                    false,
                                ));
                                let _ = tx.send(GuiEvent::RefreshInstances);
                            }
                            Err(err) => {
                                gui.error(&format!("Opiumware auto-update failed: {err:#}"));
                                let _ = tx.send(GuiEvent::PayloadChecked(available_msg, true));
                            }
                        }
                    }
                }
            }
        }
        // 2) Roblox client availability.
        match runt_core::roblox::latest() {
            Ok(latest) => {
                let (status, available) = roblox_status(&cfg, &latest);
                let _ = tx.send(GuiEvent::RobloxChecked(status, available));
            }
            Err(err) => {
                gui.warn(&format!("Background Roblox check failed: {err:#}"));
            }
        }
    });
}

pub fn build(app: &App) -> gtk4::Widget {
    let (outer, content) = widgets::page_scaffold(
        "Updates",
        "Check for a newer Runt release and update in place.",
    );

    let card = widgets::card();
    let head = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .build();
    head.append(&style::brand_image(56));
    let version_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();
    version_box.append(&widgets::field_label("Current version"));
    let version = gtk4::Label::builder()
        .label(&format!("v{VERSION}"))
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .build();
    version.add_css_class("title-1");
    version_box.append(&version);
    head.append(&version_box);
    card.append(&head);

    let status = widgets::wrap_label(&app.state.borrow().update_status_text.clone());
    card.append(&status);
    app.state.borrow_mut().update_status_label = Some(status);

    let actions = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .build();
    let check =
        crate::icons::labeled_button("Check for updates", "refresh-ccw", crate::icons::BRIGHT, 16);
    actions.append(&check);
    let update = crate::icons::labeled_button(
        "Download and update",
        "download",
        crate::icons::ON_ACCENT,
        16,
    );
    update.add_css_class("accent");
    update.set_size_request(200, 36);
    actions.append(&update);
    card.append(&actions);

    card.append(&widgets::muted_label(
        "Set RUNT_UPDATE_SERVER or RUNT_UPDATE_REPO to use a mirror of the \
         release feed. After a successful update the running binary is \
         replaced on disk; restart Runt to use the new version.",
    ));
    content.append(&card);

    app.register_sensitive(&check);
    app.register_sensitive(&update);

    let app_check = app.clone();
    let tx = app.events_tx.clone();
    check.connect_clicked(move |_| {
        let tx = tx.clone();
        app_check.state.borrow_mut().busy_label = "Check for updates".to_string();
        app_check.spawn_worker(move |gui| match runt_core::update::check() {
            Ok((release, newer)) => {
                let message = if newer {
                    format!("Runt {} is available (you have {VERSION}).", release.tag)
                } else {
                    format!(
                        "Runt {VERSION} is up to date (newest release: {}).",
                        release.tag
                    )
                };
                gui.success(&message);
                let _ = tx.send(GuiEvent::UpdateChecked(message));
            }
            Err(err) => {
                let message = format!("Update check failed: {err:#}");
                gui.error(&message);
                let _ = tx.send(GuiEvent::UpdateChecked(message));
            }
        });
    });

    let app_update = app.clone();
    update.connect_clicked(move |_| {
        app_update.spawn_result("Update Runt", move |gui| {
            if !gui.confirm("Download and install the newest release?") {
                gui.info("Update cancelled.");
                return Ok(());
            }
            runt_core::update::self_update(gui)?;
            gui.success(
                "Updated Runt. Restart the application to use the new version \
                 (the running binary was replaced on disk).",
            );
            Ok(())
        });
    });

    // Roblox client card: compares the installed/pinned upload with
    // the latest production client from Roblox's deployment API.
    let rcard = widgets::card();
    rcard.append(&widgets::field_label("Roblox client"));
    let rstatus = widgets::wrap_label("Checking for a newer Roblox client\u{2026}");
    rcard.append(&rstatus);
    app.state.borrow_mut().roblox_update_label = Some(rstatus);

    let ractions = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .build();
    let check_roblox = crate::icons::labeled_button(
        "Check for Roblox update",
        "refresh-ccw",
        crate::icons::BRIGHT,
        16,
    );
    ractions.append(&check_roblox);
    let update_roblox =
        crate::icons::labeled_button("Update Roblox", "download", crate::icons::ON_ACCENT, 16);
    update_roblox.add_css_class("accent");
    update_roblox.set_sensitive(false);
    ractions.append(&update_roblox);
    rcard.append(&ractions);
    rcard.append(&widgets::muted_label(
        "Updates the client build in the base and Opiumware prefixes to \
         the latest production release (resolved from Roblox's \
         deployment API). The Opiumware payload itself is fetched \
         live from the vendor script.",
    ));
    content.append(&rcard);
    app.register_sensitive(&check_roblox);
    app.state.borrow_mut().roblox_update_button = Some(update_roblox.clone());

    let app_check_r = app.clone();
    let tx_check_r = app.events_tx.clone();
    check_roblox.connect_clicked(move |_| {
        if app_check_r.is_busy() {
            return;
        }
        let cfg = app_check_r.state.borrow().cfg.clone();
        app_check_r.state.borrow_mut().busy_label = "Check for Roblox update".to_string();
        let tx = tx_check_r.clone();
        app_check_r.spawn_worker(move |gui| match runt_core::roblox::latest() {
            Ok(latest) => {
                let (status, available) = roblox_status(&cfg, &latest);
                if available {
                    gui.warn(&status);
                } else {
                    gui.success(&status);
                }
                let _ = tx.send(GuiEvent::RobloxChecked(status, available));
            }
            Err(err) => {
                let message = format!("Roblox update check failed: {err:#}");
                gui.error(&message);
                let _ = tx.send(GuiEvent::RobloxChecked(message, false));
            }
        });
    });

    let app_update_r = app.clone();
    update_roblox.connect_clicked(move |_| {
        spawn_roblox_update(&app_update_r);
    });

    // Opiumware payload card: installs already resolve the vendor
    // script live, so this checks the installed record against the
    // script's current payloads and offers a reinstall when they moved.
    let pcard = widgets::card();
    pcard.append(&widgets::field_label("Opiumware payload"));
    let pstatus = widgets::wrap_label(
        "Check whether the Opiumware payload (library, UI and resources) \
         installed on this machine matches the latest vendor release.",
    );
    pcard.append(&pstatus);
    app.state.borrow_mut().opiumware_payload_label = Some(pstatus);

    let pactions = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .build();
    let check_payload = crate::icons::labeled_button(
        "Check Opiumware payload",
        "refresh-ccw",
        crate::icons::BRIGHT,
        16,
    );
    pactions.append(&check_payload);
    let update_payload =
        crate::icons::labeled_button("Update Opiumware", "download", crate::icons::ON_ACCENT, 16);
    update_payload.add_css_class("accent");
    update_payload.set_sensitive(false);
    pactions.append(&update_payload);
    pcard.append(&pactions);
    pcard.append(&widgets::muted_label(
        "Reinstalls the default Opiumware instance with the newest payloads \
         resolved live from the vendor installer script. Your Roblox client \
         build stays at the pinned version from Settings.",
    ));
    content.append(&pcard);
    app.register_sensitive(&check_payload);
    app.state.borrow_mut().opiumware_update_button = Some(update_payload.clone());

    let app_check_p = app.clone();
    let tx_check_p = app.events_tx.clone();
    check_payload.connect_clicked(move |_| {
        let cfg = app_check_p.state.borrow().cfg.clone();
        app_check_p.state.borrow_mut().busy_label = "Check Opiumware payload".to_string();
        let tx = tx_check_p.clone();
        app_check_p.spawn_worker(move |gui| match check_payload_changed(&cfg, "") {
            Err(err) => {
                let message = format!("Opiumware payload check failed: {err:#}");
                gui.error(&message);
                let _ = tx.send(GuiEvent::PayloadChecked(message, false));
            }
            Ok(Some(changed)) if changed.is_empty() => {
                let message = "Opiumware payload is up to date.".to_string();
                gui.success(&message);
                let _ = tx.send(GuiEvent::PayloadChecked(message, false));
            }
            Ok(Some(changed)) => {
                let message = format!("Newer Opiumware payload available: {}.", changed.join(", "));
                gui.warn(&message);
                let _ = tx.send(GuiEvent::PayloadChecked(message, true));
            }
            Ok(None) => {
                let message = "Opiumware is not installed yet (no payload \
                                   record). Use Install to fetch the latest \
                                   payload."
                    .to_string();
                gui.info(&message);
                let _ = tx.send(GuiEvent::PayloadChecked(message, false));
            }
        });
    });

    let app_update_p = app.clone();
    let tx_update_p = app.events_tx.clone();
    update_payload.connect_clicked(move |_| {
        if app_update_p.is_busy() {
            return;
        }
        let cfg = app_update_p.state.borrow().cfg.clone();
        let Some(inst) = runt_core::instances::load_instances(&cfg)
            .into_iter()
            .find(|i| i.id == "opiumware")
        else {
            app_update_p.log_local("x No default Opiumware instance found to update.");
            return;
        };
        let tx = tx_update_p.clone();
        app_update_p.spawn_worker(move |gui| {
            match runt_core::installer::install_instance(&cfg, &inst, &gui) {
                Ok(()) => {
                    gui.success("Opiumware updated to the latest payload.");
                    let _ = tx.send(GuiEvent::PayloadChecked(
                        "Opiumware payload is up to date.".to_string(),
                        false,
                    ));
                    let _ = tx.send(GuiEvent::RefreshInstances);
                }
                Err(err) => {
                    let message = format!("Opiumware update failed: {err:#}");
                    gui.error(&message);
                    let _ = tx.send(GuiEvent::PayloadChecked(message, true));
                }
            }
        });
    });

    outer.upcast()
}
