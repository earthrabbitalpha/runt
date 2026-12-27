# Changelog

All notable changes to Runt are documented here.

## Unreleased

### Added

- AppImage packaging (`make appimage`, `scripts/build-appimage.sh`):
  `dist/runt-linux-amd64.AppImage` bundles the GTK4/libadwaita GUI, its
  shared libraries, GSettings schemas and gdk-pixbuf loaders, plus the full
  stock Rosemary build extracted from the pinned upstream AppImage (SHA-256
  verified). Roblox and executor payloads are still downloaded on install.
  Runt copies the shipped Rosemary into its install directory on first use,
  updates from the `.AppImage` release asset when running as an AppImage,
  and registers `roblox-player:` handlers with the AppImage path.

### Changed

- Opiumware Roblox pin bumped to `version-946bb971ab374656`
  (SHA-256 `20cf49ec…`), matching the vendor install script, along with the
  updated DYLIB and UI payload pins and checksums. Injection verification:
  `libmimalloc.3.dylib` has 3230 bytes of header padding (88 needed).
  Runtime script execution on this build still needs a graphical check.

## 0.1.0 - 2026-12-12

### Changed

- Opiumware Roblox pin follows the vendor install script:
  0.748.0.7481526 (`version-445548190fe44ee2`, SHA-256 `0d6be366…`) — the
  build Opiumware's offsets are made for, so script execution works.
  Known issue: leaving and rejoining in the same process still crashes in
  the dylib's teardown on this build; quit and relaunch between games.

- **Full rewrite in Rust.** A `runt-core` library plus a single GTK4 +
  libadwaita GUI binary (`runt`). There is no CLI or TUI.
- Environment variables use the `RUNT_` prefix (`RUNT_DIR`,
  `RUNT_ROBLOX_VERSION`, …). Installs live in `~/.local/share/runt` with
  a `.runt` marker, and launcher scripts are named `runt-roblox*` /
  `runt-ui`.
- **MacSploit support removed.** Opiumware is now the only executor
  (vanilla Roblox remains). The MacSploit executor, its config/env keys
  and licence flow are gone from the Rust implementation.
- Fast dev builds: mold linker + sccache (`.cargo/config.toml`,
  `scripts/fast-build.sh` falls back to a plain build when unavailable).
  The Cranelift dev backend was evaluated and removed before release: it
  panics at runtime on AVX intrinsics in epaint's font rasteriser.

### Added

- GTK4 + libadwaita front end (modular: `window/state/backend/dialogs/
  style/widgets` + one `pages/` file per tab) with Install, Launch,
  Rosemary, Settings, Diagnostics, Uninstall and Updates tabs over the
  same core installer: modal confirm/prompt/select
  dialogs, live step log, and SHA-256-verified self-update from the GUI.
  Themed around the bundled gear logo (window/sidebar icon, slate +
  orange CSS).
- 145 unit tests (config parser quirks, Mach-O
  patching, zip extraction hardening, executor/launcher/launch behaviour,
  Rosemary runtime tables, installer/uninstall/update).
- Native `GtkFileDialog` install-directory picker and Adwaita styling
  (cards, switches, sidebar) from the GTK revamp.
- **Instances / multi-account**: named profiles, each with its own
  Rosemary prefix (own guest home, so accounts stay signed in
  separately), its own Roblox copy, and optionally its own Opiumware
  `.dylib` file. Managed from the Instances tab; launcher scripts are
  generated per instance (`runt-<id>`).
- **Persistent FastFlags**: edit FFlag/FInt/FString values in the GUI
  (with FPS presets), stored in `fastflags.json` and applied to every
  installed prefix at each launch and on reinstall.
- **Version pinning / rollback**: pin a known-good Roblox client build
  and roll an instance back to it from the cached downloads.
- **`roblox-player:` browser integration**: registers a desktop handler
  so Play links on the Roblox website open Runt and launch the game.
- **Server region popup + history**: joining a server tails the client
  log, resolves the server IP via ip-api.com (city/country) with a
  ping estimate, shows a desktop notification, and records the join in
  server history (Servers tab: join by place ID/link, Rejoin, remove,
  clear). Home tab shows the latest session under “Jump back in” with a
  Play quick-launch in the bottom bar.

### Removed

- The Cobra CLI and the terminal menu. Use the GUI.
- MacSploit support (see Changed above).

