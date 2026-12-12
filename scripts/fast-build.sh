#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Build Runt as fast as this machine allows.
#
# The repo .cargo/config.toml selects, when the tools are present:
#   * mold as linker (via clang -fuse-ld=mold) on x86_64-linux,
#   * sccache as rustc wrapper.
# (The Cranelift dev backend was tried and removed: it compiles but
# panics at runtime on AVX intrinsics in epaint's font rasteriser —
# see the note in .cargo/config.toml.)
#
# This script runs plain `cargo` in the repo when clang+mold+sccache are
# on PATH. Otherwise it falls back to a plain build by running cargo
# from a scratch directory, so the repo config is not read, and prints
# what was missing. lld is used as the linker in fallback mode when
# available.
#
# Usage: scripts/fast-build.sh [cargo args...]   (default: build)
set -euo pipefail

repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo"

have() { command -v "$1" >/dev/null 2>&1; }

missing=()
have clang  || missing+=("clang")
have mold   || missing+=("mold (or install lld and set -fuse-ld=lld)")
have sccache || missing+=("sccache")

if [ "${#missing[@]}" -eq 0 ]; then
  echo "fast-build: clang + mold + sccache found; using .cargo/config.toml" >&2
  exec cargo "${@:-build}"
fi

echo "fast-build: fast toolchain incomplete (${missing[*]//,/;}); falling back to plain build" >&2
echo "fast-build: install the missing pieces (or enter 'nix develop', which provides clang/mold/lld/sccache) for mold + sccache builds" >&2

scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"
if have ld.lld; then
  export RUSTFLAGS="${RUSTFLAGS:-} -C link-arg=-fuse-ld=lld"
fi
exec cargo "${@:-build}" --manifest-path "$repo/Cargo.toml"
