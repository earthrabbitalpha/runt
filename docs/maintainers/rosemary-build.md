## Rosemary resolution and building

`rosemary::resolve` precedence:

1. `--rosemary PATH` (normalised to the executable; remembered at the stable
   path via a symlink).
2. `rosemary-patched/rosemary` if it exists and `--update-rosemary` was not used.
3. Bundled AppImage at `rosemary/AppRun` if its `.version` matches.
4. System `rosemary` on `PATH`.
5. Download the pinned AppImage and extract with `--appimage-extract` (no FUSE).

`rosemary.Normalize` accepts an executable or a directory whose executable is
`bin/rosemary` (Nix result directories). Launchers always exec a file, never a
directory.

`rosemary.Build`:

1. Require `git` and either `cargo` or `nix`.
2. Fetch the pinned commit (`DefaultRosemaryRef`, a SHA) from
   `https://github.com/microlift/rosemary` into `rosemary-src` (or use
   `--rosemary-src` as-is; never reset/clean a caller-provided checkout).
   `--rosemary-ref` / `RUNT_ROSEMARY_REF` override the pin for development.
   Managed checkouts are fetched, reset and cleaned.
3. Read the embedded series from `crates/runt-core/src/patches.rs` and apply
   each patch with `git apply`. If a patch is already applied (reverse check
   succeeds), skip it, so repeated builds are idempotent.
4. Before Cargo runs, check the build prerequisites: `pkg-config`, a C
   compiler, the libcurl, zlib, `libxkbcommon` and Wayland client
   development files. The list mirrors Rosemary's `buildLibs`. If entries
   are missing and `nix` is present, skip Cargo and build with Nix; without
   Nix, fail with an install hint instead of starting a compile that cannot
   link.
5. Build with `cargo build --release --bin rosemary`; if Cargo is missing or
   its build fails, fall back to
   `nix --extra-experimental-features 'nix-command flakes' build path:. -o
   result-runt`. The explicit feature flags keep this working on a stock
   NixOS. If the Cargo binary cannot find its runtime libraries, try the Nix
   build even when Cargo succeeded: SDL3, Vulkan, OpenAL and WebKitGTK are
   `dlopen`ed by soname, and only the Nix package records their paths in
   `RUNPATH`. The runtime-library check reports them and prints the
   distribution's install command;
   the Diagnostics tab reports the same list. Keep that table in sync with the Nix
   package's `runtimeLibs`.
6. Normalise the binary, symlink it at `rosemary-patched/rosemary`, and run
   `--version` as a smoke test.

Cargo is the portable path. Nix is a fallback, not a requirement.

