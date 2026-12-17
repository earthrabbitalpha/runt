# SPDX-License-Identifier: GPL-3.0-or-later
#
# Runt build. The product is the GTK4/libadwaita GUI binary `runt` (crates/runt-gui)
# on the `runt-core` library; there is no CLI/TUI binary.
#
# Builds go through scripts/fast-build.sh, which uses mold + sccache
# from .cargo/config.toml when those tools are present and falls back
# to a plain build otherwise. (Cranelift dev backend: evaluated and
# removed — it crashes epaint's font rasteriser at runtime.)

VERSION_RAW ?= $(shell git describe --tags --always --dirty 2>/dev/null || echo dev)
VERSION     := $(patsubst v%,%,$(VERSION_RAW))
COMMIT      ?= $(shell git rev-parse --short HEAD 2>/dev/null || echo unknown)
DATE        ?= $(shell date -u +%Y-%m-%dT%H:%M:%SZ)
PREFIX      ?= /usr/local

# Version metadata is baked in at compile time (crates/runt-core/src/version.rs
# reads RUNT_VERSION/RUNT_COMMIT/RUNT_BUILD_DATE via option_env!).
export RUNT_VERSION    := $(VERSION)
export RUNT_COMMIT     := $(COMMIT)
export RUNT_BUILD_DATE := $(DATE)

FAST := ./scripts/fast-build.sh

.PHONY: all build test vet fmt fmt-check ci install uninstall clean dist appimage release

all: build

build:
	mkdir -p build
	$(FAST) build -p runt-gui
	install -Dm755 target/debug/runt build/runt

test:
	$(FAST) test --workspace

vet:
	$(FAST) clippy --workspace --all-targets

fmt:
	cargo fmt --all

fmt-check:
	cargo fmt --all -- --check

# Local equivalent of the Ubuntu CI job. `make dist` + checksum
# verification stay in CI only because they are slow.
ci: fmt-check vet test build
	bash -n install.sh scripts/fast-build.sh scripts/build-appimage.sh
	@if command -v shellcheck >/dev/null 2>&1; then \
		shellcheck install.sh scripts/fast-build.sh scripts/build-appimage.sh; \
	else \
		echo "shellcheck not installed; skipping shell lint"; \
	fi

install: build
	install -Dm755 build/runt "$(DESTDIR)$(PREFIX)/bin/runt"
	install -Dm644 packaging/dev.runt.Runt.desktop "$(DESTDIR)$(PREFIX)/share/applications/dev.runt.Runt.desktop"
	install -Dm644 crates/runt-gui/assets/logo.png "$(DESTDIR)$(PREFIX)/share/icons/hicolor/512x512/apps/dev.runt.Runt.png"

uninstall:
	rm -f "$(DESTDIR)$(PREFIX)/bin/runt"

clean:
	rm -rf build dist target result-runt

# Release binary and checksum for the host architecture. Cross-building
# the GTK GUI for another arch needs a matching Rust target + sysroot;
# build on that arch (or in the Nix package) for an arm64 artifact.
dist:
	mkdir -p dist
	$(FAST) build --release -p runt-gui
	@arch=$$(uname -m); \
	case $$arch in \
		x86_64)  asset=runt-linux-amd64 ;; \
		aarch64) asset=runt-linux-arm64 ;; \
		*) echo "unsupported dist arch: $$arch" >&2; exit 1 ;; \
	esac; \
	install -Dm755 target/release/runt dist/$$asset; \
	cd dist && sha256sum runt-linux-* > SHA256SUMS

# Self-contained x86-64 AppImage: Runt + libraries + stock Rosemary.
appimage:
	mkdir -p dist
	./scripts/build-appimage.sh dist/runt-linux-amd64.AppImage
	@cd dist && sha256sum runt-linux-* > SHA256SUMS

release: dist appimage
