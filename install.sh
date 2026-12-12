#!/usr/bin/env bash
#
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Runt bootstrap.
#
# Runt is a pure-GUI program (egui). This script only builds (or finds)
# the `runt` binary and launches it. Keep the real logic in Rust
# (crates/runt-core); there is no CLI/TUI front end any more.
#
set -euo pipefail

root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
cd "$root"

# Prefer a build from this checkout, so edits are picked up immediately.
# scripts/fast-build.sh selects mold/sccache/Cranelift when available and
# falls back to a plain build otherwise.
if command -v cargo >/dev/null 2>&1; then
    version_raw="$(git describe --tags --always --dirty 2>/dev/null || echo dev)"
    export RUNT_VERSION="${version_raw#v}"
    export RUNT_COMMIT="$(git rev-parse --short HEAD 2>/dev/null || echo unknown)"
    export RUNT_BUILD_DATE="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    ./scripts/fast-build.sh build --release -p runt-gui
    exec "$root/target/release/runt" "$@"
fi

# A release tarball can ship a prebuilt binary and no toolchain.
for candidate in "$root/build/runt" "$root/runt" "$root/target/release/runt"; do
    if [ -x "$candidate" ]; then
        exec "$candidate" "$@"
    fi
done

cat >&2 <<'EOF'
Runt needs Rust (cargo) to build from source, or a prebuilt `runt` binary.

  Install Rust:       https://rustup.rs
  Nix users:          nix --extra-experimental-features 'nix-command flakes' develop
                      (provides cargo plus mold/clang/sccache for fast builds)
  Prebuilt binary:    place it at ./runt or ./build/runt

Alternatively, install a release build and run `runt` directly.
EOF
exit 1
