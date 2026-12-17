# AGENTS.md

Notes for maintainers (human or AI) working on Runt.

## What this project is

**Runt** is *"Run the macOS Roblox client on Linux — in Rust."*
Runt does not reimplement Roblox or an executor; it downloads the original
macOS payloads and runs them through
[Rosemary](https://github.com/microlift/rosemary), a macOS compatibility
layer and x86-64 emulator.

**Runt is pure GUI.** The only shipped binary is `runt`, a GTK4 +
libadwaita application (`crates/runt-gui`, modular `src/`:
`window/state/backend/dialogs/style/widgets` + `pages/*`). There is no
CLI and no TUI — do not add
one.

This is an educational project. Its intended use is own/authorized games,
and its stated position is that anti-cheat belongs server-side. Keep that
framing in user-facing text; do not present it as a cheating tool.

Remote: `git@github.com:earthrabbitalpha/runt.git`.

## Runtime choice: Rosemary, not Darling

Rosemary was chosen after evaluating Darling. Darling's own documentation
says GUI applications do not work ("very few exceptions", "any complex GUI
application in general will not work"), its known-working list is CLI tools
and a calculator, and it ships Debian-only packages. Rosemary already runs
vanilla Roblox, reimplements AppKit over SDL3, translates Metal to Vulkan,
and publishes x86-64 releases plus a Nix flake.

Do not add a second runtime or Darling support without a concrete reason
and a test that it runs the Roblox client.

## Non-negotiables

- **Linux only.** Do not reintroduce macOS commands (`codesign`, `xattr`,
  `/Applications` on the host, `open`, `killall`, `lsof`, `launchctl`,
  `hdiutil`).
- **The guest is macOS.** Apps run inside a Rosemary prefix. Anything
  passed to Rosemary as an app to launch must use the guest path
  (`/Applications/...`), not the host path. File arguments for host-side
  tools are the opposite: use host paths.
- **Do not use the macOS Injector under Rosemary.** `Resources/Injector`
  is a build of `insert_dylib` and imports `_copyfile`; Rosemary does not
  implement it, so the process dies with `SIGSEGV at 0x0` on the null
  import slot. The installer patches the Mach-O itself (`macho::patch`).
- **Keep the injected path in sync with the install layout.** The
  `LC_LOAD_DYLIB` string is
  `/Applications/Roblox.app/Contents/Resources/libOpiumware.dylib`
  (`executor_opiumware::GUEST_LIBRARY_PATH`). If the guest apps dir
  changes, update both the patch call and the launchers. Opiumware's UI
  hard-codes `Roblox.app` for port scanning and multi-instance copies; an
  executor bundle at any other name is invisible to it.
- **Do not commit downloaded payloads or extracted apps.** Roblox is
  downloaded from the pinned compatible archive (or `latest` in the GUI's
  Roblox-version setting); executor payloads are fetched from the pinned
  URLs in `crates/runt-core/src/config.rs`.
- **Warn about ToS/account risk** in user-facing docs. Do not present
  this as officially supported by Roblox, Opiumware or any
  other executor, or by Rosemary. State clearly that Runt is not
  affiliated with any of them.
- **License:** GPL-3.0-or-later. Do not relicense the project or add code
  that cannot be distributed under the GPL. Distributed forks must stay
  open source and keep the patch-series attribution in `patches/`. The
  Rosemary patch follows
  Rosemary's GPL-3.0.
- **Educational framing:** keep the README's intended-use statement (own
  or authorized games) and the server-side anti-cheat rationale. Do not
  advertise or optimize the project for cheating in other games.
- **Do not stub TLS or certificate verification.** HTTP goes through ureq
  with rustls; keep real chain and hostname verification.

## Repository layout

```text
crates/
├── runt-core/src/
│   ├── config.rs          # Config, env (RUNT_*), file parser, pins
│   ├── ui.rs              # Ui trait — the ONLY presentation boundary
│   ├── download.rs        # fetch (file:// + HTTP), sha256, strict zip extraction
│   ├── upstream.rs        # Opiumware vendor-script resolution + payload record
│   ├── payload.rs         # payload drift doctor
│   ├── roblox.rs          # deployment API, cache/hardlinks, executor copies
│   ├── rosemary.rs        # resolve, download AppImage, build patched from source
│   ├── rosemary_runtime.rs# distro runtime/build dependency tables, ELF probing
│   ├── executor.rs        # Executor trait + Context + registry
│   ├── executor_opiumware.rs / executor_vanilla.rs
│   ├── macho.rs           # LC_LOAD_DYLIB injection
│   ├── launcher.rs        # launcher scripts, desktop entries, shortcuts
│   ├── launch.rs          # launch target discovery, detached launch, diagnostics
│   ├── pathsetup.rs       # ~/.local/bin/runt link management
│   ├── proc.rs            # /proc scanning + prefix process killing
│   ├── installer.rs       # orchestration (installer::run)
│   ├── uninstall.rs       # safe removal (marker-checked)
│   ├── update.rs          # release check + SHA-verified self-update
│   ├── patches.rs         # embedded Rosemary patch series (include_str!)
│   └── version.rs         # RUNT_VERSION/COMMIT/BUILD_DATE via option_env!
└── runt-gui/src/          # GTK4/libadwaita app (binary `runt`), modular:
                           # main/window/state/backend/dialogs/style/widgets/pages/*
patches/                   # Rosemary patch series + series file (embedded)
.cargo/config.toml         # mold + sccache fast-build config (see below)
rust-toolchain.toml        # stable toolchain pin (rustup users)
scripts/fast-build.sh      # fast-path detection + plain-build fallback
.github/workflows/          # CI and tagged release workflows
flake.nix, Cargo.toml/lock, Makefile, install.sh
docs/maintainers/          # runtime deep dives (mostly still accurate)
```

The `ui::Ui` trait in `runt-core` is the presentation boundary. The GTK
`GuiUi` (`backend.rs`) is its only implementation: log lines/step events
go over an mpsc channel to the GTK main loop (50 ms drain); `confirm`/
`prompt`/`select` block the *worker* thread on a reply channel while the
modal `AdwAlertDialog` is answered on the main loop. Core code must never
print directly — use `u.info(...)` (with
`format!` at the call site), `u.step(msg, &mut || ...)` etc. Do not move
installer logic into the GUI crate; the GUI calls
`installer::run/uninstall::run/rosemary::*/launch::*` on worker threads.

## Install-time layout

```text
~/.local/share/runt/                        # RUNT_DIR
├── bin/runt-roblox{,-vanilla}, runt-ui
├── config.toml                             # GUI-saved defaults (UI thread writes)
├── rosemary/AppRun, rosemary-patched/rosemary, rosemary-src/
├── cache/roblox/<upload>/RobloxVanilla.app # shared download cache (hard-linked)
├── prefix/                                 # base ROSEMARY_PREFIX (vanilla)
└── prefixes/opiumware/                    # Opiumware ROSEMARY_PREFIX
    └── root/Applications/{RobloxVanilla.app, Roblox.app, <executor>.app}
```

`RobloxVanilla.app` is the pristine base in every prefix and the target of
the vanilla launcher. Opiumware's UI copies and scans
`/Applications/Roblox.app` by name, so the executor clone must live
there: `roblox::executor_copy` sources that prefix's `RobloxVanilla.app`
and writes `Roblox.app`, then `macho::patch` edits only that copy. Never
patch `RobloxVanilla.app`. The install dir's `.runt` marker is what
uninstall checks before deleting anything.

## Installation flow (`installer::run`)

1. `preflight`: Linux check, create install dir + `.runt` marker, reject
   non-x86-64 hosts unless a custom/patched/system Rosemary or a build is
   available.
2. `executor::select`: resolve executor IDs (default `opiumware`).
3. `rosemary::resolve`: explicit path → remembered patched build → stock
   bundled → system `rosemary` → download. If an executor needs patches
   and none exist, offer to build (GUI confirm dialog); non-interactive
   `Ui` implementations answer `false` and the run fails with instructions
   instead of installing a broken executor, unless
   `allow_stock_rosemary` is set.
4. `migrate_legacy_prefix`, `ensure_prefix` (`rosemary prefix create`,
   exact Rosemary args incl. `--arch x86_64` on non-x86-64 and `--no-base`).
5. Base vanilla install via `roblox::install` (cache-by-upload, hard
   links); then per-executor: own prefix, `executor_copy`, Mach-O patch,
   payload install into that prefix.
6. `proc::kill_prefix` before replacing a prefix's contents (only
   processes whose `/proc/<pid>/environ` contains the exact
   `ROSEMARY_PREFIX=<prefix>` entry — never `pkill -f`).
7. `launcher::write` for every spec; shortcuts unless disabled; summary;
   launch unless disabled (prefer executor UI on patched Rosemary).
   Detached launches log to `<install>/logs/<launcher>.log`.

## Roblox versioning

Vanilla installs the live production client unless a version is set.
Opiumware uses the pinned client in `config.rs`
(`DEFAULT_ROBLOX_VERSION`/`DEFAULT_ROBLOX_SHA256` — update them together
with the payload; a newer client loads the dylib but its hooks never open
the executor listener).
`latest` forces the live client for vanilla. An
explicitly empty checksum disables verification; `file://` URLs (GUI
Roblox URL field / `RUNT_ROBLOX_URL`) skip the deployment API for offline
tests.

## Adding an executor

1. Add `crates/runt-core/src/executor_<name>.rs` implementing
   `executor::Executor`.
2. Add a `static` instance and include it in `executor::all()`'
   registry list.
3. Clone the pristine bundle with `roblox::executor_copy(ec.apps(), ...)`
   and patch only that copy. Use `ec.prefix()/apps()/home()` — never the
   base config paths.
4. For a payload whose vendor only ships a shell installer, mirror the
   script's steps in Rust (download/verify, run helpers *through
   Rosemary with guest paths* — see `executor_opiumware.rs`), never on
   the host.

## Launcher environment

Generated by `launcher::render` — keep the env blocks byte-identical to
the established launcher environment unless there is a tested reason to change them
(`ROSEMARY_SERVER=on` so UI+game share one process server;
`ROSEMARY_DECORATIONS=client` + menu derivation;
`ROSEMARY_CONTROL_EDIT_KEYS=1` — do **not** also set
`ROSEMARY_COMMAND_KEY`/`ROSEMARY_SWAP_CTRL_CMD`; Roblox-only
`ROSEMARY_PLAIN_CTRL_CLICK=1` and `ROSEMARY_METAL_PRESENTATION_MODE=mailbox`).

## Mach-O patching details

`macho::patch(path, dylib)` adds one `LC_LOAD_DYLIB` into header padding
(64-bit LE assumption, idempotent, clear error when padding is short —
never fall back to the Injector). Unit tests build synthetic Mach-Os in
`macho::tests`. Verify a patched file with
`rosemary --analyze <host path>` (imports should mention the executor
dylib; `--analyze` resolves host paths, `run` resolves guest paths).

## Rust conventions and pitfalls

- Synchronous code only: ureq (rustls) blocking HTTP, no tokio/async.
  The whole design (blocking `Ui::confirm`, `Ui::step` closures) assumes
  it. Async would be a redesign, not a refactor.
- Errors: `anyhow::Result` with `bail!`/`anyhow!`/`Context`; no `unwrap`
  outside tests. Keep error wording stable where users/tests see it.
- Every source file starts with
  `// SPDX-License-Identifier: GPL-3.0-or-later`.
- Never trust archive paths: `download::extract_zip` rejects traversal,
  duplicates (central-directory pre-scan — the zip crate's index hides
  duplicate names), absolute/non-clean names, and defers symlink creation
  until after regular files. It also requires a real empty destination.
- Host paths via `std::path`; guest paths are plain strings — never
  `Path::join` a guest path into a host path by accident.
- Do not add runtime dependencies on curl/unzip/python/7z. Crates in
  `Cargo.toml` are the whole dependency surface; prefer std where it
  exists (hand-rolled TOML-ish config parser, ELF parser, CRC32 in tests).
- GUI thread rules: core work happens on spawned worker threads; the
  GTK main loop only drains `GuiEvent`s and renders. `GuiUi::confirm`
  etc. block the worker, never the main loop. GUI code is modular
  (`crates/runt-gui/src/`, one file per page) — keep new pages/controls
  in their own module instead of growing `window.rs`.

## Fast builds

`.cargo/config.toml` (repo-local) selects mold (via clang) on
x86_64-linux and sccache as rustc wrapper. `scripts/fast-build.sh`
(used by the Makefile) detects clang+mold+sccache and falls back to a
plain build from a scratch directory (so the repo config is not read)
when anything is missing. The Nix package moves `.cargo/config.toml`
aside in `preBuild` and links with mold via env instead (no sccache
server guarantees in the sandbox), and wraps the binary with the
dlopen'd Wayland/X11/GL runtime libraries on `LD_LIBRARY_PATH`.
Dev profile: incremental, 256 codegen units, no debuginfo. Release:
opt-3, thin LTO, 16 units, stripped.

Cranelift was evaluated for `profile.dev` and **removed**: it compiles
but panics at runtime on AVX intrinsics (`fearless_simd`/`vello_common`
via epaint's glyph rasteriser, rustc_codegen_cranelift#171) the moment
text is laid out; per-package LLVM overrides in `.cargo/config.toml`
did not take effect. Do not re-enable it without re-testing a launch
with fonts. (Historical note in `.cargo/config.toml` has details.)

## Testing

```sh
make test          # fast path if available, plain fallback otherwise
make ci            # fmt-check + clippy + test + build + shell checks
cargo test --workspace   # plain stable build (no repo .cargo config if run outside the repo dir)
```

Fallback recipe used by agents/CI sandboxes without mold/nightly: run
cargo from `/tmp` with `--manifest-path <repo>/Cargo.toml` and a private
`CARGO_TARGET_DIR` — Cargo reads `.cargo/config.toml` from the *working
directory* hierarchy, so this skips the fast config entirely.

Real runtime checks require a graphical session: launch each
`bin/runt-*` launcher from an installed prefix and confirm the Roblox
window / executor UI comes up. A fault naming a missing import is a
Rosemary gap, not an installer failure — record it in the README status.

## CI and releases

- `.github/workflows/ci.yml`: `ubuntu-latest` runs rustup nightly +
  rustfmt/clippy components, mold/sccache via apt, `make ci`, `make dist`,
  checksum verification. The Nix job (also `ubuntu-latest`, with Nix
  installed by the Determinate installer) builds `.#default`,
  flake-checks, and tests in the dev shell via `scripts/fast-build.sh`.
- `.github/workflows/release.yml` runs on `v*` tags: `make dist`
  (host-arch `runt-linux-<arch>` + `SHA256SUMS`), then publishes them
  as GitHub release assets (`softprops/action-gh-release`).
- `flake.nix` builds `runt-gui` with `buildRustPackage` +
  `cargoLock.lockFile = ./Cargo.lock`. When dependencies change, refresh
  `Cargo.lock` (`cargo update`/`cargo generate-lockfile`) and commit it —
  Nix refuses an untracked lockfile (`git add -N Cargo.lock` locally).
  Never commit `dist/`, `build/`, `target/` or `result-runt`.
- Follow `RELEASING.md` for the release checklist.

## Versioning

`MAJOR.MINOR.PATCH`, decided by scope (versioning restarted at 0.1.0
for the Rust implementation):

- **`x` (major)** — rewrite/refactor of most of the project or a core
  part (e.g. a ground-up rewrite).
- **`y` (minor)** — a big change (e.g. adding a new executor).
- **`z` (patch)** — diagnostics, enhancements, bug fixes.

Bump workspace `version` in the root `Cargo.toml`, `version` in
`flake.nix`, and the `CHANGELOG.md` heading together.

## Version pins

All in `config.rs`: `DEFAULT_ROSEMARY_VERSION`/`DEFAULT_ROSEMARY_REF`,
the three Opiumware `*.ufs.sh` URLs + SHA-256s,
`DEFAULT_ROBLOX_VERSION`/`DEFAULT_ROBLOX_SHA256`,
`DEFAULT_APP_IMAGE_SHA256`. Bumping a payload means recomputing its
hash and updating the matching constant (or documenting the env
override); bumping Rosemary means re-checking the AppImage asset name
and `SHA256SUMS`; bumping Roblox means re-running injection verification
(libmimalloc header padding + executor listener 127.0.0.1:8390-8420).

## Deep dives

`docs/maintainers/` still holds the runtime investigations
(`rosemary-patches.md`, `compatibility.md`,
`opiumware-ui.md`, `rosemary-build.md`). They describe Rosemary/executor
runtime behaviour; file paths in them may still reference superseded
layouts — the behaviour notes remain valid, the paths are history.
