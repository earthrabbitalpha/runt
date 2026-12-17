# Runt

Runt runs the macOS version of Roblox on Linux. You open the app, it
downloads what it needs and sets everything up in a sandbox using
[Rosemary](https://github.com/microlift/rosemary) — a compatibility layer
that translates macOS apps so they can run here. It doesn't rewrite Roblox
or the executor. It runs the real macOS builds, Opiumware included if you
want it.

It's a desktop app with one window for everything: installing, launching,
settings, your server history. There's no terminal version.

## Quick start

With Nix:

```sh
nix --extra-experimental-features 'nix-command flakes' build .#default --out-link result-runt
./result-runt/bin/runt
```

Or build it yourself:

```sh
make build    # produces build/runt
make test     # run the test suite
make ci       # format check + clippy + tests + build
make appimage # x86-64 AppImage with stock Rosemary bundled -> dist/runt-linux-amd64.AppImage
./install.sh  # build a release binary and launch it
```

`make appimage` produces a shareable `dist/runt-linux-amd64.AppImage` that
includes the full stock Rosemary build, so Rosemary does not need a separate
download. It does not include Roblox or Opiumware payloads; the app downloads
those when you install. Building it needs `squashfs-tools`, `pkg-config`,
`glib-compile-schemas`, gdk-pixbuf and the librsvg SVG loader on the host.

You'll need a Linux machine with a GPU driver and a display (X11 or
Wayland). x86-64 is the well-tested path; other architectures work if you
build Rosemary for them from the GUI's Rosemary tab. Budget about 3 GB of
disk. You don't need curl, unzip, or python lying around — downloads and
unpacking are built in.

## Before you touch an executor

Using an executor can get your account banned. That's on you. This project
exists to see how far a compatibility layer can be pushed, and to make a
simple point: if the anti-cheat runs on your computer, it can be bypassed,
so real protection has to live on the server. Use executors in games you
own or have permission to test in. Runt isn't affiliated with Roblox,
Opiumware, or Rosemary.

## The two modes

**Vanilla** just runs Roblox. It always uses the current live client.

**Opiumware** runs Roblox with the executor library injected. This one is
pinned to the exact client build from Opiumware's own install script
(0.748.0.7481526), because the executor's memory offsets are made for that
build and scripts simply don't run on others — we tried. There's one
annoying bug that comes with it: if you leave a game and join another
without closing Roblox first, the whole client crashes. That's in the
executor's own cleanup code, not something we can patch from here, so the
workaround is boring: quit Roblox between games. Scripts, at least, work.

Each mode gets its own separate prefix (its own little guest home), so
accounts stay signed in separately and the two don't interfere with each
other. You can also make named instances for multiple accounts.

## Settings worth knowing about

- The green/red stuff in the GUI is mostly self-explanatory. Install,
  Launch, Rosemary, Graphics, Servers, Instances, Settings, Diagnostics,
  Uninstall, Updates — that's the whole app.
- The frame-rate limit writes a real FastFlag into the client and applies
  on the next launch.
- Present mode, render scale and the present filter are handed to
  Rosemary through environment variables, also at next launch. Render
  scale renders the game at a smaller internal resolution and upscales it
  on present. Anti-aliasing is the client's business (in-game quality
  settings).
- Servers remembers where you've played, with the server's city and a
  rough ping. Rejoin hands the join to the Roblox window you already have
  open instead of starting a second one.

Settings are stored in `~/.local/share/runt/config.toml` when you save
them as defaults, and `RUNT_*` environment variables (like `RUNT_DIR` or
`RUNT_ROBLOX_VERSION`) override the file when set.

## How it works, briefly

1. The installer downloads the macOS Roblox client (SHA-256 checked against
   the pin in `crates/runt-core/src/config.rs`), unpacks it, and keeps a
   pristine `RobloxVanilla.app`.
2. For Opiumware, it copies that bundle to `Roblox.app`, downloads the
   executor payloads (URLs resolved from the vendor's install script, with
   pinned copies in the config as fallback), and adds one load command to
   `libmimalloc.3.dylib` so the executor library loads with the game. We
   edit the Mach-O header directly in Rust because the vendor's Injector
   tool can't run under Rosemary.
3. Launchers in `~/.local/share/runt/bin/` just start Rosemary on the
   right bundle in the right prefix. Everything game-side stays inside
   the prefix; nothing touches your actual `/Applications`.

Patched Rosemary builds come from the patch series in `patches/`, which
the binary carries embedded. The GUI's Rosemary tab builds it from source
when you need it.

## Where things live

Everything installs under `~/.local/share/runt/` by default: launchers in
`bin/`, downloaded clients in `cache/`, the vanilla prefix in `prefix/`,
and executor prefixes under `prefixes/` (Opiumware's is
`prefixes/opiumware/`, containing the pristine bundle, the patched clone,
and the Opiumware UI app). A `.runt` marker file in that directory is what
the uninstaller checks before deleting anything.

## License

Runt's code came from Briar (https://git.miguvt.com/MiguVT/Briar),
reimplemented in Rust under GPL-3.0-or-later — see `LICENSE`. The Rosemary
patch series in `patches/` also came from Briar; see `patches/README.md`.
