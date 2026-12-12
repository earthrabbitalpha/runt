// SPDX-License-Identifier: GPL-3.0-or-later
//! Runt core library: installs and launches the macOS Roblox client on
//! Linux through Rosemary (GPL-3.0-or-later); behaviour and
//! invariants are covered by the unit tests in each module.
//!
//! Layering: the GUI front end depends on
//! `installer`/`uninstall`/`rosemary`/`roblox`, which depend on the
//! executor, launcher and download helpers. `config` and `ui` depend on
//! nothing else from this crate. Runt is pure GUI: there is no CLI or TUI.

pub mod accounts;
pub mod config;
pub mod discord_rpc;
pub mod download;
pub mod executor;
pub mod executor_opiumware;
pub mod executor_vanilla;
pub mod fastflags;
pub mod games;
pub mod installer;
pub mod instances;
pub mod launch;
pub mod launcher;
pub mod macho;
pub mod patches;
pub mod pathsetup;
pub mod payload;
pub mod proc;
pub mod roblox;
pub mod rosemary;
pub mod rosemary_runtime;
pub mod serverwatch;
pub mod ui;
pub mod uninstall;
pub mod update;
pub mod upstream;
pub mod uri_handler;
pub mod version;
pub mod versions;
