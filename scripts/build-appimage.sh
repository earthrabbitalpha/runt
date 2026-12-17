#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Build a self-contained x86-64 Runt AppImage.
#
# The image contains the Runt GTK4/libadwaita GUI, its shared libraries,
# GSettings schemas and gdk-pixbuf loaders, plus the full stock Rosemary
# build extracted from the pinned upstream AppImage. It does NOT contain
# Roblox or executor payloads; Runt downloads those when the user installs.
#
# Usage: scripts/build-appimage.sh [OUTPUT.AppImage]
#
# Environment overrides:
#   RUNT_APPIMAGE_RUNTIME        pre-downloaded type-2 AppImage runtime
#   RUNT_APPIMAGE_RUNTIME_SHA256 expected runtime SHA-256 (empty skips check)
#   RUNT_APPIMAGE_RUNTIME_URL    runtime download URL
#   RUNT_ROSEMARY_APPIMAGE       pre-downloaded Rosemary AppImage
#   ROSEMARY_APPIMAGE_URL        Rosemary AppImage download URL
#   ROSEMARY_APPIMAGE_SHA256     expected Rosemary SHA-256 (empty skips check)
#   ROSEMARY_VERSION             Rosemary version to bundle
#   RUNT_APPIMAGE_BUILD_DIR      scratch directory (default build/appimage)
#   RUNT_APPIMAGE_COMPRESSION    squashfs compressor (default gzip)
#   RUNT_APPIMAGE_SQUASHFS_LEVEL gzip compression level (default 1, fastest)

set -euo pipefail

repo="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo"

die() {
    echo "build-appimage: $*" >&2
    exit 1
}

need() {
    if ! command -v "$1" >/dev/null 2>&1; then
        die "missing $1: $2"
    fi
}

case "$(uname -m)" in
    x86_64)
        asset_arch="amd64"
        ;;
    *)
        die "bundled Rosemary is x86-64 only; cannot build an AppImage on $(uname -m)"
        ;;
esac

config_value() {
    tr '\n' ' ' < crates/runt-core/src/config.rs \
        | sed -n "s/.*pub const $1: &str[[:space:]]*=[[:space:]]*\"\([^\"]*\)\".*/\1/p" \
        | head -n 1
}

rosemary_version="${ROSEMARY_VERSION:-$(config_value DEFAULT_ROSEMARY_VERSION)}"
[ -n "$rosemary_version" ] || die "could not read DEFAULT_ROSEMARY_VERSION from config.rs"
rosemary_url="${ROSEMARY_APPIMAGE_URL:-https://github.com/microlift/rosemary/releases/download/v${rosemary_version}/Rosemary-${rosemary_version}-x86_64.AppImage}"
rosemary_sha="${ROSEMARY_APPIMAGE_SHA256-$(config_value DEFAULT_APP_IMAGE_SHA256)}"
runtime_url="${RUNT_APPIMAGE_RUNTIME_URL:-https://github.com/AppImage/type2-runtime/releases/download/continuous/runtime-x86_64}"
runtime_sha="${RUNT_APPIMAGE_RUNTIME_SHA256-617aa77314d57c8b8e4fae9c3f0b35af7b30d5529cb69e98f64f92510ed98a46}"
compression="${RUNT_APPIMAGE_COMPRESSION:-gzip}"

out="${1:-dist/runt-linux-${asset_arch}.AppImage}"
build_dir="${RUNT_APPIMAGE_BUILD_DIR:-build/appimage}"
mkdir -p "$build_dir" "$(dirname -- "$out")"
build_dir="$(cd -- "$build_dir" && pwd)"
cache_dir="$build_dir/cache"
appdir="$build_dir/AppDir"
sqfs="$build_dir/runt.squashfs"
mkdir -p "$cache_dir"

need cargo "install Rust from https://rustup.rs"
need mksquashfs "install squashfs-tools"
need pkg-config "install pkg-config"
need glib-compile-schemas "install libglib2.0-bin (Debian/Ubuntu) or glib (Nix)"
need ldd "install libc-bin (Debian/Ubuntu)"
need sha256sum "install coreutils"

download() {
    local url="$1" dest="$2" tmp
    if [ -f "$dest" ]; then
        return 0
    fi
    tmp="${dest}.part"
    rm -f "$tmp"
    echo "build-appimage: downloading $url" >&2
    if command -v curl >/dev/null 2>&1; then
        curl -fL --retry 3 --connect-timeout 20 -o "$tmp" "$url" \
            || { rm -f "$tmp"; die "download failed: $url"; }
    elif command -v wget >/dev/null 2>&1; then
        wget -O "$tmp" "$url" || { rm -f "$tmp"; die "download failed: $url"; }
    else
        die "curl or wget is required to download $url"
    fi
    mv "$tmp" "$dest"
}

verify_sha256() {
    local path="$1" expected="$2" label="$3" actual
    if [ -z "$expected" ]; then
        return 0
    fi
    actual="$(sha256sum "$path" | cut -d' ' -f1)"
    if [ "$actual" != "$expected" ]; then
        die "$label checksum mismatch for $path: expected $expected, got $actual"
    fi
}

# --- Build Runt -----------------------------------------------------------

if [ -z "${RUNT_VERSION:-}" ]; then
    version_raw="$(git describe --tags --always --dirty 2>/dev/null || echo dev)"
    RUNT_VERSION="${version_raw#v}"
fi
export RUNT_VERSION
export RUNT_COMMIT="${RUNT_COMMIT:-$(git rev-parse --short HEAD 2>/dev/null || echo unknown)}"
export RUNT_BUILD_DATE="${RUNT_BUILD_DATE:-$(date -u +%Y-%m-%dT%H:%M:%SZ)}"

# RUNT_BUILD_DATE changes on every make invocation, which would force Cargo
# to rebuild the workspace even when nothing else changed. Keep a stamp and
# skip Cargo when the release binary is already current.
stamp="$build_dir/runt.stamp"
should_build_runt() {
    local exe="target/release/runt" newer
    [ -x "$exe" ] || return 0
    [ -f "$stamp" ] || return 0
    [ "$(cat "$stamp")" = "${RUNT_VERSION}|${RUNT_COMMIT}" ] || return 0
    newer="$(find crates Cargo.toml Cargo.lock .cargo/config.toml \
        rust-toolchain.toml -type f -newer "$exe" -print -quit 2>/dev/null)"
    [ -z "$newer" ] && return 1
    return 0
}

if should_build_runt; then
    echo "build-appimage: building runt (release)" >&2
    ./scripts/fast-build.sh build --release -p runt-gui
    [ -x target/release/runt ] || die "target/release/runt was not built"
    printf '%s\n' "${RUNT_VERSION}|${RUNT_COMMIT}" > "$stamp"
else
    echo "build-appimage: release binary is up to date" >&2
fi

rm -rf "$appdir"
mkdir -p "$appdir/usr/bin" "$appdir/usr/lib" \
    "$appdir/usr/share/icons/hicolor/512x512/apps"
install -m 0755 target/release/runt "$appdir/usr/bin/runt"
install -m 0644 packaging/dev.runt.Runt.desktop "$appdir/dev.runt.Runt.desktop"
install -m 0644 crates/runt-gui/assets/logo.png "$appdir/dev.runt.Runt.png"
install -m 0644 crates/runt-gui/assets/logo.png \
    "$appdir/usr/share/icons/hicolor/512x512/apps/dev.runt.Runt.png"
ln -s dev.runt.Runt.png "$appdir/.DirIcon"

# --- Bundle shared libraries ---------------------------------------------

declare -A bundled_libs=()
declare -a pkg_libdirs=()
# Use the host GL/Vulkan drivers and loaders. The bundled glibc/core
# libraries are included and run through the bundled dynamic loader.
declare -a excluded_libs=(
    "libGL.so.1" "libEGL.so.1" "libGLX.so.0" "libOpenGL.so.0"
    "libGLdispatch.so.0" "libGLESv2.so.2" "libgbm.so.1" "libdrm.so.2"
    "libglapi.so.0" "libvulkan.so.1"
)

is_excluded_lib() {
    local name="$1" item
    for item in "${excluded_libs[@]}"; do
        if [ "$name" = "$item" ]; then
            return 0
        fi
    done
    return 1
}

bundle_library() {
    local name="$1" src="$2"
    if [ -z "$name" ] || [ -z "$src" ] || [ ! -e "$src" ]; then
        return 0
    fi
    if is_excluded_lib "$name" || [ -n "${bundled_libs[$name]:-}" ]; then
        return 0
    fi
    cp -L "$src" "$appdir/usr/lib/$name"
    if [ "$name" = "ld-linux-x86-64.so.2" ] || [ "$name" = "ld-linux-aarch64.so.1" ]; then
        chmod 0755 "$appdir/usr/lib/$name"
    else
        chmod 0644 "$appdir/usr/lib/$name"
    fi
    bundled_libs["$name"]="$src"
}

bundle_glibc_libs() {
    local libc_src glibc_dir lib
    libc_src="${bundled_libs[libc.so.6]:-}"
    [ -n "$libc_src" ] || return 0
    glibc_dir="$(dirname -- "$libc_src")"
    for lib in ld-linux-x86-64.so.2 libm.so.6 libmvec.so.1 libdl.so.2 \
        libpthread.so.0 librt.so.1 libresolv.so.2 libutil.so.1 libnsl.so.1 \
        libanl.so.1 libBrokenLocale.so.1 libnss_compat.so.2 libnss_db.so.2 \
        libnss_dns.so.2 libnss_files.so.2 libnss_hesiod.so.2; do
        if [ -e "$glibc_dir/$lib" ]; then
            bundle_library "$lib" "$glibc_dir/$lib"
        fi
    done
}

bundle_elf_deps() {
    local src="$1" output line path name
    if ! output="$(LC_ALL=C ldd "$src" 2>/dev/null)"; then
        return 0
    fi
    while IFS= read -r line; do
        case "$line" in
            *"=> not found"*)
                die "missing shared library for $src: $line"
                ;;
        esac
        if [[ "$line" =~ ^[[:space:]]*([^[:space:]]+)[[:space:]]*=\>[[:space:]]*([^[:space:]]+) ]]; then
            name="${BASH_REMATCH[1]##*/}"
            path="${BASH_REMATCH[2]}"
            bundle_library "$name" "$path"
        elif [[ "$line" =~ ^[[:space:]]*(/[^[:space:]]+) ]]; then
            path="${BASH_REMATCH[1]}"
            name="${path##*/}"
            bundle_library "$name" "$path"
        fi
    done <<< "$output"
}

load_pkg_libdirs() {
    local pkg libdir existing seen
    for pkg in gtk4 libadwaita-1 gtk4-layer-shell-0 wayland-client \
        wayland-egl xkbcommon x11 xcb gdk-pixbuf-2.0 glib-2.0 gobject-2.0 \
        gio-2.0 pango cairo librsvg-2.0; do
        libdir="$(pkg-config --variable=libdir "$pkg" 2>/dev/null || true)"
        [ -n "$libdir" ] || continue
        seen=0
        for existing in "${pkg_libdirs[@]:-}"; do
            if [ "$existing" = "$libdir" ]; then
                seen=1
                break
            fi
        done
        if [ "$seen" -eq 0 ]; then
            pkg_libdirs+=("$libdir")
        fi
    done
}

find_library_path() {
    local soname="$1" dir
    for dir in "${pkg_libdirs[@]:-}"; do
        if [ -n "$dir" ] && [ -e "$dir/$soname" ]; then
            printf '%s\n' "$dir/$soname"
            return 0
        fi
    done
    for dir in "/usr/lib/$(uname -m)-linux-gnu" /usr/lib64 /usr/lib \
        "/lib/$(uname -m)-linux-gnu" /lib64 /lib; do
        if [ -e "$dir/$soname" ]; then
            printf '%s\n' "$dir/$soname"
            return 0
        fi
    done
    return 1
}

bundle_always_libs() {
    local soname path
    for soname in libwayland-client.so.0 libwayland-egl.so.1 \
        libwayland-cursor.so.0 libxkbcommon.so.0 libX11.so.6 libX11-xcb.so.1 \
        libxcb.so.1 libXext.so.6 libXcursor.so.1 libXrandr.so.2 libXi.so.6 \
        libXfixes.so.3 libXdamage.so.1 libXinerama.so.1; do
        [ -n "${bundled_libs[$soname]:-}" ] && continue
        if path="$(find_library_path "$soname")"; then
            bundle_library "$soname" "$path"
            bundle_elf_deps "$path"
        fi
    done
}

bundle_elf_deps "$appdir/usr/bin/runt"
bundle_glibc_libs
load_pkg_libdirs
bundle_always_libs

# --- Bundle GTK4 loadable modules ----------------------------------------

gtk_libdir="$(pkg-config --variable=libdir gtk4 2>/dev/null || true)"
if [ -n "$gtk_libdir" ] && [ -d "$gtk_libdir/gtk-4.0" ]; then
    cp -a "$gtk_libdir/gtk-4.0" "$appdir/usr/lib/gtk-4.0"
    while IFS= read -r -d '' so; do
        bundle_elf_deps "$so"
    done < <(find "$appdir/usr/lib/gtk-4.0" \( -type f -o -type l \) -name '*.so' -print0)
fi

# --- Bundle gdk-pixbuf loaders (including SVG from librsvg) --------------

loader_dirs=()
add_loader_dir() {
    local dir="$1" existing
    [ -n "$dir" ] && [ -d "$dir" ] || return 0
    if [ "${#loader_dirs[@]}" -gt 0 ]; then
        for existing in "${loader_dirs[@]}"; do
            if [ "$existing" = "$dir" ]; then
                return 0
            fi
        done
    fi
    loader_dirs+=("$dir")
}

add_loader_dir "$(pkg-config --variable=gdk_pixbuf_moduledir gdk-pixbuf-2.0 2>/dev/null || true)"
if [ -n "${GDK_PIXBUF_MODULEDIR:-}" ]; then
    IFS=: read -r -a env_loader_dirs <<< "$GDK_PIXBUF_MODULEDIR"
    for dir in "${env_loader_dirs[@]}"; do
        add_loader_dir "$dir"
    done
fi
rs_prefix="$(pkg-config --variable=prefix librsvg-2.0 2>/dev/null || true)"
if [ -n "$rs_prefix" ] && [ -d "$rs_prefix" ]; then
    while IFS= read -r dir; do
        add_loader_dir "$dir"
    done < <(find "$rs_prefix" -type d -name loaders 2>/dev/null)
fi

loader_rel="lib/gdk-pixbuf-2.0/2.10.0/loaders"
pixbuf_loader_out="$appdir/usr/$loader_rel"
mkdir -p "$pixbuf_loader_out"
loader_count=0
for dir in "${loader_dirs[@]:-}"; do
    [ -n "$dir" ] || continue
    while IFS= read -r -d '' loader; do
        base="$(basename -- "$loader")"
        if [ ! -e "$pixbuf_loader_out/$base" ]; then
            cp -L "$loader" "$pixbuf_loader_out/$base"
            chmod 0644 "$pixbuf_loader_out/$base"
            bundle_elf_deps "$pixbuf_loader_out/$base"
            loader_count=$((loader_count + 1))
        fi
    done < <(find "$dir" -maxdepth 1 \( -type f -o -type l \) -name '*.so' -print0 2>/dev/null)
done

loaders_cache="$appdir/usr/lib/gdk-pixbuf-2.0/2.10.0/loaders.cache"
rewrite_loader_paths() {
    sed -E 's|^"([^"]*/)?([^/"]+)"$|"\2"|'
}
if command -v gdk-pixbuf-query-loaders >/dev/null 2>&1 && [ "$loader_count" -gt 0 ]; then
    if ! (cd "$pixbuf_loader_out" && gdk-pixbuf-query-loaders ./*.so) 2>/dev/null \
        | rewrite_loader_paths > "$loaders_cache"; then
        rm -f "$loaders_cache"
    fi
fi
if [ ! -s "$loaders_cache" ]; then
    host_cache="$(pkg-config --variable=gdk_pixbuf_cache_file gdk-pixbuf-2.0 2>/dev/null || true)"
    if [ -z "$host_cache" ] || [ ! -f "$host_cache" ]; then
        die "cannot generate gdk-pixbuf loaders.cache; install libgdk-pixbuf-2.0-dev and librsvg2-common"
    fi
    rewrite_loader_paths < "$host_cache" > "$loaders_cache"
fi
chmod 0644 "$loaders_cache"
if ! find "$pixbuf_loader_out" -maxdepth 1 -iname '*svg*.so' | grep -q .; then
    echo "build-appimage: warning: no SVG gdk-pixbuf loader found; install librsvg2-common" >&2
fi

bundle_glibc_libs

# --- Bundle GSettings schemas --------------------------------------------

schema_dirs=()
add_schema_dir() {
    local dir="$1" existing
    [ -n "$dir" ] && [ -d "$dir" ] || return 0
    if [ "${#schema_dirs[@]}" -gt 0 ]; then
        for existing in "${schema_dirs[@]}"; do
            if [ "$existing" = "$dir" ]; then
                return 0
            fi
        done
    fi
    schema_dirs+=("$dir")
}

add_schema_dir "$(pkg-config --variable=schemasdir gio-2.0 2>/dev/null || true)"
if [ -n "${GSETTINGS_SCHEMA_DIR:-}" ]; then
    IFS=: read -r -a env_schema_dirs <<< "$GSETTINGS_SCHEMA_DIR"
    for dir in "${env_schema_dirs[@]}"; do
        add_schema_dir "$dir"
    done
fi
add_schema_dir "/usr/share/glib-2.0/schemas"
if [ -n "${XDG_DATA_DIRS:-}" ]; then
    IFS=: read -r -a data_dirs <<< "$XDG_DATA_DIRS"
    for dir in "${data_dirs[@]}"; do
        add_schema_dir "$dir/glib-2.0/schemas"
        for schema_dir in "$dir"/gsettings-schemas/*/glib-2.0/schemas; do
            add_schema_dir "$schema_dir"
        done
    done
fi

schema_out="$appdir/usr/share/glib-2.0/schemas"
mkdir -p "$schema_out"
declare -A seen_schema=()
for dir in "${schema_dirs[@]:-}"; do
    [ -n "$dir" ] || continue
    while IFS= read -r -d '' file; do
        base="$(basename -- "$file")"
        if [ -z "${seen_schema[$base]:-}" ]; then
            cp "$file" "$schema_out/$base"
            seen_schema["$base"]=1
        fi
    done < <(find "$dir" -maxdepth 1 -type f \
        \( -name '*.gschema.xml' -o -name '*.enums.xml' \) -print0 2>/dev/null)
done
if [ "${#seen_schema[@]}" -eq 0 ]; then
    die "no GSettings schemas found; install gsettings-desktop-schemas"
fi
if [ ! -f "$schema_out/org.gnome.desktop.interface.gschema.xml" ]; then
    echo "build-appimage: warning: org.gnome.desktop.interface schema missing; libadwaita may fail to start" >&2
fi
glib-compile-schemas "$schema_out"

# --- Bundle stock Rosemary ------------------------------------------------

rosemary_image=""
if [ -n "${RUNT_ROSEMARY_APPIMAGE:-}" ]; then
    [ -f "$RUNT_ROSEMARY_APPIMAGE" ] || die "RUNT_ROSEMARY_APPIMAGE not found: $RUNT_ROSEMARY_APPIMAGE"
    rosemary_image="$RUNT_ROSEMARY_APPIMAGE"
else
    rosemary_image="$cache_dir/Rosemary-${rosemary_version}-x86_64.AppImage"
    download "$rosemary_url" "$rosemary_image"
fi
case "$rosemary_image" in
    /*) ;;
    *) rosemary_image="$repo/$rosemary_image" ;;
esac
verify_sha256 "$rosemary_image" "$rosemary_sha" "Rosemary AppImage"

rosemary_run="$rosemary_image"
case "$rosemary_run" in
    "$cache_dir"/*)
        chmod 0755 "$rosemary_run" 2>/dev/null || true
        ;;
esac
if [ ! -x "$rosemary_run" ]; then
    rosemary_run="$cache_dir/Rosemary-run.AppImage"
    if [ ! -x "$rosemary_run" ] || [ "$rosemary_image" -nt "$rosemary_run" ]; then
        cp "$rosemary_image" "$rosemary_run"
        chmod 0755 "$rosemary_run"
    fi
fi

if [ -n "$rosemary_sha" ]; then
    rosemary_cache_key="${rosemary_sha:0:16}"
else
    rosemary_cache_key="$(stat -c '%s' "$rosemary_image")"
fi
rosemary_cache="$cache_dir/rosemary-${rosemary_version}-${rosemary_cache_key}"
if [ ! -e "$rosemary_cache/AppRun" ]; then
    extract_dir="$build_dir/rosemary-extract.tmp"
    rm -rf "$extract_dir"
    mkdir -p "$extract_dir"
    echo "build-appimage: extracting Rosemary $rosemary_version" >&2
    (cd "$extract_dir" && "$rosemary_run" --appimage-extract >/dev/null)
    [ -e "$extract_dir/squashfs-root/AppRun" ] || die "Rosemary AppImage did not extract as expected"
    rm -rf "$rosemary_cache"
    mv "$extract_dir/squashfs-root" "$rosemary_cache"
    rm -rf "$extract_dir"
else
    echo "build-appimage: using cached Rosemary $rosemary_version" >&2
fi

rm -rf "$appdir/usr/lib/runt/rosemary"
mkdir -p "$appdir/usr/lib/runt"
if ! cp -al "$rosemary_cache" "$appdir/usr/lib/runt/rosemary" 2>/dev/null; then
    rm -rf "$appdir/usr/lib/runt/rosemary"
    cp -a "$rosemary_cache" "$appdir/usr/lib/runt/rosemary"
fi
printf '%s\n' "$rosemary_version" > "$appdir/usr/lib/runt/rosemary/.version"
chmod 0644 "$appdir/usr/lib/runt/rosemary/.version"

payload_found="$(find "$appdir" \( -name 'Roblox*.app' -o -name 'Opiumware.app' \) -print -quit)"
if [ -n "$payload_found" ]; then
    die "AppDir unexpectedly contains a Roblox or executor bundle: $payload_found"
fi

# --- AppRun and desktop integration --------------------------------------

cat > "$appdir/AppRun" <<'APPRUN'
#!/usr/bin/env bash
# Generated by Runt's AppImage packaging.
set -euo pipefail

here="$(dirname "$(readlink -f "$0")")"
export APPDIR="$here"
export PATH="$APPDIR/usr/bin:$PATH"
lib_path="$APPDIR/usr/lib:$APPDIR/usr/lib/gdk-pixbuf-2.0/2.10.0/loaders${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
export LD_LIBRARY_PATH="$lib_path"
export GSETTINGS_SCHEMA_DIR="$APPDIR/usr/share/glib-2.0/schemas"
export GDK_PIXBUF_MODULE_FILE="$APPDIR/usr/lib/gdk-pixbuf-2.0/2.10.0/loaders.cache"
export XDG_DATA_DIRS="$APPDIR/usr/share:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"
if [ -d "$APPDIR/usr/lib/gtk-4.0" ]; then
    export GTK_EXE_PREFIX="$APPDIR/usr"
    export GTK_PATH="$APPDIR/usr/lib/gtk-4.0"
fi
# Run through the bundled loader so the image does not depend on the build
# machine's dynamic linker path (the bundled libraries are matched to it).
loader="$APPDIR/usr/lib/ld-linux-x86-64.so.2"
if [ -x "$loader" ]; then
    exec "$loader" --library-path "$lib_path" "$APPDIR/usr/bin/runt" "$@"
fi
exec "$APPDIR/usr/bin/runt" "$@"
APPRUN
chmod 0755 "$appdir/AppRun"

chmod -R a+rX "$appdir"
chmod 0755 "$appdir/AppRun" "$appdir/usr/bin/runt"

# --- Pack AppImage ---------------------------------------------------------

runtime=""
if [ -n "${RUNT_APPIMAGE_RUNTIME:-}" ]; then
    [ -f "$RUNT_APPIMAGE_RUNTIME" ] || die "RUNT_APPIMAGE_RUNTIME not found: $RUNT_APPIMAGE_RUNTIME"
    runtime="$RUNT_APPIMAGE_RUNTIME"
else
    runtime="$cache_dir/runtime-x86_64"
    download "$runtime_url" "$runtime"
fi
verify_sha256 "$runtime" "$runtime_sha" "AppImage runtime"
[ -s "$runtime" ] || die "AppImage runtime is empty: $runtime"
magic="$(head -c 11 "$runtime" | od -An -tx1 | tr -d ' \n')"
case "$magic" in
    7f454c46*414902) ;;
    *) die "not an AppImage type-2 runtime: $runtime" ;;
esac

rm -f "$sqfs"
if [ "$compression" = "gzip" ]; then
    squashfs_level="${RUNT_APPIMAGE_SQUASHFS_LEVEL:-1}"
    echo "build-appimage: packing squashfs (gzip level $squashfs_level)" >&2
    mksquashfs "$appdir" "$sqfs" -root-owned -noappend -quiet -no-progress \
        -comp gzip -Xcompression-level "$squashfs_level" >/dev/null
else
    echo "build-appimage: packing squashfs ($compression)" >&2
    mksquashfs "$appdir" "$sqfs" -root-owned -noappend -quiet -no-progress \
        -comp "$compression" >/dev/null
fi

tmp_out="${out}.tmp"
rm -f "$tmp_out"
cat "$runtime" "$sqfs" > "$tmp_out"
chmod 0755 "$tmp_out"
mv -f "$tmp_out" "$out"
rm -f "$sqfs"

offset="$("$out" --appimage-offset 2>/dev/null || true)"
runtime_size="$(stat -c '%s' "$runtime")"
if [ -n "$offset" ] && [ "$offset" != "$runtime_size" ]; then
    die "AppImage offset check failed: runtime size $runtime_size, reported offset $offset"
fi

size="$(du -h "$out" | cut -f1)"
echo "build-appimage: wrote $out ($size)" >&2
