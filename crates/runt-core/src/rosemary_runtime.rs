// SPDX-License-Identifier: GPL-3.0-or-later
//! Runtime/build dependency tables and probing for Rosemary.
//!
//! Rust port of `internal/rosemary/runtime.go`. Rosemary dlopens several host
//! libraries (SDL3, Vulkan, OpenAL, WebKitGTK, X11/Wayland) rather than linking
//! them, so Cargo builds do not record these sonames and the loader has to find
//! them through its ordinary search paths. The helpers here reproduce the Go
//! probing: `LD_LIBRARY_PATH`/`NIX_PROFILES` (when enabled), the executable's
//! ELF `DT_RUNPATH`/`DT_RPATH` (with `$ORIGIN` expansion), the bundle sibling
//! `lib/` directory, the `ldconfig -p` cache, the standard library directories,
//! and -- on NixOS only -- the lib directories of the executable's Nix closure.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// Distribution families used by the package tables (Go `Family*` constants).
pub const FAMILY_DEBIAN: &str = "debian";
pub const FAMILY_FEDORA: &str = "fedora";
pub const FAMILY_ARCH: &str = "arch";
pub const FAMILY_SUSE: &str = "suse";
pub const FAMILY_ALPINE: &str = "alpine";
pub const FAMILY_NIXOS: &str = "nixos";
pub const FAMILY_UNKNOWN: &str = "";

/// A host library Rosemary opens with dlopen at run time.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RuntimeLibrary {
    /// Short display name, for example "SDL3".
    pub name: &'static str,
    /// Names the loader may be asked for, in order.
    pub sonames: &'static [&'static str],
    /// Why Rosemary needs it.
    pub purpose: &'static str,
    /// The main use case (a Roblox window) cannot work without it.
    pub required: bool,
    /// Restricts the check to a session: "x11" or "wayland"; empty = always.
    pub session: &'static str,
    /// Distribution family -> runtime package name.
    pub packages: &'static [(&'static str, &'static str)],
}

impl RuntimeLibrary {
    /// Runtime package name for `family`, or "" when none is known.
    pub fn package_for(&self, family: &str) -> &'static str {
        self.packages
            .iter()
            .find(|(f, _)| *f == family)
            .map(|(_, p)| *p)
            .unwrap_or("")
    }
}

/// A host tool/development library needed to compile Rosemary with Cargo.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BuildDependency {
    /// Display name, for example "libcurl development files".
    pub name: &'static str,
    /// What the build uses it for.
    pub purpose: &'static str,
    /// Acceptable executable names for a tool dependency.
    pub commands: &'static [&'static str],
    /// pkg-config module for a development dependency.
    pub pkg_config: &'static str,
    /// Linker names, used when pkg-config is unavailable.
    pub libs: &'static [&'static str],
    /// Distribution family -> development package.
    pub packages: &'static [(&'static str, &'static str)],
}

impl BuildDependency {
    /// Development package name for `family`, or "" when none is known.
    pub fn package_for(&self, family: &str) -> &'static str {
        self.packages
            .iter()
            .find(|(f, _)| *f == family)
            .map(|(_, p)| *p)
            .unwrap_or("")
    }
}

/// Everything Rosemary dlopens that a user may have to install.
pub const RUNTIME_LIBRARIES: &[RuntimeLibrary] = &[
    RuntimeLibrary {
        name: "SDL3",
        sonames: &["libSDL3.so.0", "libSDL3.so"],
        purpose: "window, input and the AppKit surface",
        required: true,
        session: "",
        packages: &[
            (FAMILY_DEBIAN, "libsdl3-0"),
            (FAMILY_FEDORA, "SDL3"),
            (FAMILY_ARCH, "sdl3"),
            (FAMILY_SUSE, "libSDL3-0"),
            (FAMILY_ALPINE, "sdl3"),
        ],
    },
    RuntimeLibrary {
        name: "Vulkan",
        sonames: &["libvulkan.so.1", "libvulkan.so"],
        purpose: "Roblox's Metal renderer",
        required: true,
        session: "",
        packages: &[
            (FAMILY_DEBIAN, "libvulkan1"),
            (FAMILY_FEDORA, "vulkan-loader"),
            (FAMILY_ARCH, "vulkan-icd-loader"),
            (FAMILY_SUSE, "libvulkan1"),
            (FAMILY_ALPINE, "vulkan-loader"),
        ],
    },
    RuntimeLibrary {
        name: "OpenAL",
        sonames: &["libopenal.so.1", "libopenal.so"],
        purpose: "game audio (Rosemary runs without sound when it is absent)",
        required: false,
        session: "",
        packages: &[
            (FAMILY_DEBIAN, "libopenal1"),
            (FAMILY_FEDORA, "openal-soft"),
            (FAMILY_ARCH, "openal"),
            (FAMILY_SUSE, "openal-soft"),
            (FAMILY_ALPINE, "openal-soft"),
        ],
    },
    RuntimeLibrary {
        name: "WebKitGTK",
        sonames: &["libwebkitgtk-6.0.so.4"],
        purpose: "the executor UI's web view",
        required: false,
        session: "",
        packages: &[
            (FAMILY_DEBIAN, "libwebkitgtk-6.0-4"),
            (FAMILY_FEDORA, "webkitgtk6.0"),
            (FAMILY_ARCH, "webkitgtk-6.0"),
        ],
    },
    RuntimeLibrary {
        name: "X11",
        sonames: &["libX11.so.6"],
        purpose: "an X11 session",
        required: false,
        session: "x11",
        packages: &[
            (FAMILY_DEBIAN, "libx11-6"),
            (FAMILY_FEDORA, "libX11"),
            (FAMILY_ARCH, "libx11"),
            (FAMILY_SUSE, "libX11-6"),
            (FAMILY_ALPINE, "libx11"),
        ],
    },
    RuntimeLibrary {
        name: "Xext",
        sonames: &["libXext.so.6"],
        purpose: "X11 clipboard and cursor extensions",
        required: false,
        session: "x11",
        packages: &[
            (FAMILY_DEBIAN, "libxext6"),
            (FAMILY_FEDORA, "libXext"),
            (FAMILY_ARCH, "libxext"),
            (FAMILY_SUSE, "libXext6"),
            (FAMILY_ALPINE, "libxext"),
        ],
    },
    RuntimeLibrary {
        name: "Wayland",
        sonames: &["libwayland-client.so.0"],
        purpose: "a Wayland session",
        required: false,
        session: "wayland",
        packages: &[
            (FAMILY_DEBIAN, "libwayland-client0"),
            (FAMILY_FEDORA, "wayland-libs-client"),
            (FAMILY_ARCH, "wayland"),
            (FAMILY_SUSE, "libwayland-client0"),
            (FAMILY_ALPINE, "wayland-libs-client"),
        ],
    },
];

/// Cargo build prerequisites, following Rosemary's Nix `buildLibs` plus the
/// tools its derivation needs.
pub const BUILD_DEPENDENCIES: &[BuildDependency] = &[
    BuildDependency {
        name: "pkg-config",
        purpose: "locates the Wayland and library build files",
        commands: &["pkg-config", "pkgconf"],
        pkg_config: "",
        libs: &[],
        packages: &[
            (FAMILY_DEBIAN, "pkg-config"),
            (FAMILY_FEDORA, "pkgconf-pkg-config"),
            (FAMILY_ARCH, "pkgconf"),
            (FAMILY_SUSE, "pkg-config"),
            (FAMILY_ALPINE, "pkgconf"),
        ],
    },
    BuildDependency {
        name: "C compiler",
        purpose: "compiles Rosemary's C shims",
        commands: &["cc", "gcc", "clang"],
        pkg_config: "",
        libs: &[],
        packages: &[
            (FAMILY_DEBIAN, "build-essential"),
            (FAMILY_FEDORA, "gcc"),
            (FAMILY_ARCH, "base-devel"),
            (FAMILY_SUSE, "gcc"),
            (FAMILY_ALPINE, "build-base"),
        ],
    },
    BuildDependency {
        name: "libcurl development files",
        purpose: "links the host HTTP and WebSocket backend",
        commands: &[],
        pkg_config: "libcurl",
        libs: &["curl"],
        packages: &[
            (FAMILY_DEBIAN, "libcurl4-openssl-dev"),
            (FAMILY_FEDORA, "libcurl-devel"),
            (FAMILY_ARCH, "curl"),
            (FAMILY_SUSE, "libcurl-devel"),
            (FAMILY_ALPINE, "curl-dev"),
        ],
    },
    BuildDependency {
        name: "zlib development files",
        purpose: "compression support",
        commands: &[],
        pkg_config: "zlib",
        libs: &["z"],
        packages: &[
            (FAMILY_DEBIAN, "zlib1g-dev"),
            (FAMILY_FEDORA, "zlib-devel"),
            (FAMILY_ARCH, "zlib"),
            (FAMILY_SUSE, "zlib-devel"),
            (FAMILY_ALPINE, "zlib-dev"),
        ],
    },
    BuildDependency {
        name: "libxkbcommon development files",
        purpose: "keyboard layout support",
        commands: &[],
        pkg_config: "xkbcommon",
        libs: &["xkbcommon"],
        packages: &[
            (FAMILY_DEBIAN, "libxkbcommon-dev"),
            (FAMILY_FEDORA, "libxkbcommon-devel"),
            (FAMILY_ARCH, "libxkbcommon"),
            (FAMILY_SUSE, "libxkbcommon-devel"),
            (FAMILY_ALPINE, "libxkbcommon-dev"),
        ],
    },
    BuildDependency {
        name: "Wayland client development files",
        purpose: "the Wayland backend",
        commands: &[],
        pkg_config: "wayland-client",
        libs: &["wayland-client"],
        packages: &[
            (FAMILY_DEBIAN, "libwayland-dev"),
            (FAMILY_FEDORA, "wayland-devel"),
            (FAMILY_ARCH, "wayland"),
            (FAMILY_SUSE, "wayland-devel"),
            (FAMILY_ALPINE, "wayland-dev"),
        ],
    },
];

/// The full runtime-library table, in Go order (required entries first).
pub fn runtime_libraries() -> &'static [RuntimeLibrary] {
    RUNTIME_LIBRARIES
}

/// The full build-dependency table, in Go order.
pub fn build_dependencies() -> &'static [BuildDependency] {
    BUILD_DEPENDENCIES
}

/// Go `runtime.GOARCH` spelling for this host ("amd64", "arm64", ...).
pub(crate) fn go_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "x86" => "386",
        other => other,
    }
}

/// Reports the Cargo prerequisites this host lacks.
pub fn missing_build_dependencies() -> Vec<BuildDependency> {
    BUILD_DEPENDENCIES
        .iter()
        .filter(|dep| !build_dependency_present(dep))
        .cloned()
        .collect()
}

/// Renders a per-dependency explanation plus one install command for this host.
pub fn missing_build_dependencies_hint(missing: &[BuildDependency]) -> Vec<String> {
    missing_build_dependencies_hint_for(missing, &distro_family())
}

fn missing_build_dependencies_hint_for(missing: &[BuildDependency], family: &str) -> Vec<String> {
    if missing.is_empty() {
        return Vec::new();
    }
    let mut lines = Vec::new();
    if family == FAMILY_NIXOS {
        lines.push(
            "On NixOS these belong in a development shell or environment.systemPackages. \
             When Nix is available Runt builds Rosemary with it instead: runt rosemary build"
                .to_string(),
        );
    }
    let mut commands: Vec<&str> = Vec::new();
    for dep in missing {
        let mut line = format!("- {}: {}", dep.name, dep.purpose);
        let pkg = dep.package_for(family);
        if !pkg.is_empty() {
            line.push_str("; install ");
            line.push_str(pkg);
            commands.push(pkg);
        } else if family != FAMILY_NIXOS {
            line.push_str("; install the package that provides it");
        }
        lines.push(line);
    }
    if !commands.is_empty() {
        let cmd = install_command(family, &commands);
        if !cmd.is_empty() {
            lines.push(cmd);
        }
    }
    lines
}

pub(crate) fn build_dependency_present(dep: &BuildDependency) -> bool {
    build_dependency_present_in(dep, None)
}

fn build_dependency_present_in(dep: &BuildDependency, path_override: Option<&str>) -> bool {
    if !dep.commands.is_empty() {
        return !find_command_in(dep.commands, path_override).is_empty();
    }
    let tool = find_command_in(&["pkg-config", "pkgconf"], path_override);
    if !tool.is_empty() {
        return Command::new(&tool)
            .arg("--exists")
            .arg(dep.pkg_config)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
    }
    libs_linkable_in(dep.libs, path_override)
}

/// Fallback when pkg-config is absent: ask the C compiler (with the real
/// environment link flags, so Nix shells and `LIBRARY_PATH` work) whether the
/// linker can resolve the library names.
fn libs_linkable_in(names: &[&str], path_override: Option<&str>) -> bool {
    if names.is_empty() {
        return true;
    }
    let cc = find_command_in(&["cc", "gcc", "clang"], path_override);
    if cc.is_empty() {
        return false;
    }
    let output_path = match make_temp_path("runt-linkcheck-") {
        Some(p) => p,
        None => return false,
    };
    // Mirror Go: create the temp file (proving a writable dir), remove it so
    // the linker writes a fresh output, then clean up whatever it produced.
    let created = fs::File::create(&output_path);
    match created {
        Ok(f) => drop(f),
        Err(_) => return false,
    }
    let _ = fs::remove_file(&output_path);

    let mut cmd = Command::new(&cc);
    cmd.arg("-x").arg("c").arg("-").arg("-o").arg(&output_path);
    for name in names {
        cmd.arg(format!("-l{name}"));
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let ok = match cmd.spawn() {
        Ok(mut child) => {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(b"int main(void) { return 0; }\n");
            }
            child.wait().map(|s| s.success()).unwrap_or(false)
        }
        Err(_) => false,
    };
    let _ = fs::remove_file(&output_path);
    ok
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn make_temp_path(prefix: &str) -> Option<PathBuf> {
    let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some(std::env::temp_dir().join(format!("{prefix}{}-{}-{nanos}", std::process::id(), n)))
}

/// Finds the first of `names` on PATH (Go `exec.LookPath` semantics), or "".
pub(crate) fn find_command(names: &[&str]) -> String {
    find_command_in(names, None)
}

fn find_command_in(names: &[&str], path_override: Option<&str>) -> String {
    for name in names {
        if let Some(path) = look_path_in(name, path_override) {
            return path;
        }
    }
    String::new()
}

/// Go `exec.LookPath` for one name: slash-containing names are tried as-is,
/// otherwise each PATH entry is tried in order. An empty PATH means no search,
/// matching Go's `filepath.SplitList("")`.
pub(crate) fn look_path(name: &str) -> Option<String> {
    look_path_in(name, None)
}

fn look_path_in(name: &str, path_override: Option<&str>) -> Option<String> {
    if name.contains('/') {
        return if is_executable_file(name) {
            Some(name.to_string())
        } else {
            None
        };
    }
    let path_var = match path_override {
        Some(p) => p.to_string(),
        None => std::env::var("PATH").unwrap_or_default(),
    };
    if path_var.is_empty() {
        return None;
    }
    for dir in path_var.split(':') {
        let dir = if dir.is_empty() { "." } else { dir };
        let candidate = Path::new(dir).join(name);
        if is_executable_file(&candidate) {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

fn is_executable_file<P: AsRef<Path>>(path: P) -> bool {
    let path = path.as_ref();
    match fs::metadata(path) {
        Ok(info) => {
            if info.is_dir() {
                return false;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                info.permissions().mode() & 0o111 != 0
            }
            #[cfg(not(unix))]
            {
                info.is_file()
            }
        }
        Err(_) => false,
    }
}

fn is_regular_file(path: &str) -> bool {
    match fs::metadata(path) {
        Ok(info) => !info.is_dir(),
        Err(_) => false,
    }
}

fn nix_cache_init() -> &'static Mutex<HashMap<String, Vec<String>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Vec<String>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Lib directories of every store path in `exe`'s Nix closure, cached per
/// executable. Failures yield an empty list and callers keep their ordinary
/// search.
fn nix_closure_lib_dirs(exe: &str) -> Vec<String> {
    let abs = match fs::canonicalize(exe) {
        Ok(p) => p.to_string_lossy().into_owned(),
        Err(_) => exe.to_string(),
    };
    let cache = nix_cache_init();
    {
        let guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(dirs) = guard.get(&abs) {
            return dirs.clone();
        }
    }
    let nix = find_command(&["nix-store", "/run/current-system/sw/bin/nix-store"]);
    let mut dirs = Vec::new();
    if !nix.is_empty() {
        if let Ok(out) = Command::new(&nix).arg("-qR").arg(&abs).output() {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                for line in text.lines() {
                    let path = line.trim();
                    if path.is_empty() {
                        continue;
                    }
                    dirs.push(Path::new(path).join("lib").to_string_lossy().into_owned());
                }
            }
        }
    }
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    guard.insert(abs, dirs.clone());
    dirs
}

fn ldconfig_cache() -> &'static HashSet<String> {
    static CACHE: OnceLock<HashSet<String>> = OnceLock::new();
    CACHE.get_or_init(|| {
        let mut names = HashSet::new();
        if let Ok(out) = Command::new("ldconfig").arg("-p").output() {
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                // Entries look like:
                //   libSDL3.so.0 (libc6,x86-64) => /usr/lib/.../libSDL3.so.0
                if !line.contains("=>") {
                    continue;
                }
                if let Some(first) = line.split_whitespace().next() {
                    names.insert(first.to_string());
                }
            }
        }
        names
    })
}

/// Whether `exe` can load SDL3 at run time, following the loader's persistent
/// search paths (RUNPATH/RPATH, ldconfig cache, standard dirs) and the
/// caller's `LD_LIBRARY_PATH`.
pub fn sdl3_available(exe: &str) -> bool {
    has_any_library(
        &library_search_dirs(exe, true),
        Some(ldconfig_cache()),
        &["libSDL3.so.0", "libSDL3.so"],
    )
}

/// Runtime libraries `exe` cannot find. Honours `LD_LIBRARY_PATH` and only
/// checks X11/Wayland when that session is in use.
pub fn missing_runtime_libraries(exe: &str) -> Vec<RuntimeLibrary> {
    missing_runtime_libraries_inner(exe, true)
}

/// As [`missing_runtime_libraries`], but optionally without the environment
/// search paths. Used for a freshly Cargo-built binary, whose loader search
/// must not be fooled by the caller's `LD_LIBRARY_PATH`.
pub(crate) fn missing_runtime_libraries_inner(exe: &str, include_env: bool) -> Vec<RuntimeLibrary> {
    let dirs = library_search_dirs(exe, include_env);
    let cache = ldconfig_cache();
    // On NixOS a Nix-built Rosemary carries its libraries in the store paths
    // of its closure even when they are not listed in RUNPATH, so the ordinary
    // search comes up empty for a working install. Probe the closure first.
    let closure: Vec<String> = if distro_family() == FAMILY_NIXOS {
        nix_closure_lib_dirs(exe)
    } else {
        Vec::new()
    };
    let mut missing: Vec<RuntimeLibrary> = Vec::new();
    for lib in RUNTIME_LIBRARIES {
        if !session_uses(lib.session) {
            continue;
        }
        if has_any_library(&dirs, Some(cache), lib.sonames) {
            continue;
        }
        if !closure.is_empty() && has_any_library(&closure, None, lib.sonames) {
            continue;
        }
        missing.push(lib.clone());
    }
    // Required entries first, stable for the rest (Go sort.SliceStable).
    missing.sort_by_key(|a| std::cmp::Reverse(a.required));
    missing
}

/// Renders a per-library explanation plus one install command for this host.
pub fn missing_runtime_libraries_hint(missing: &[RuntimeLibrary]) -> Vec<String> {
    missing_libraries_hint_for(missing, &distro_family())
}

fn missing_libraries_hint_for(missing: &[RuntimeLibrary], family: &str) -> Vec<String> {
    if missing.is_empty() {
        return Vec::new();
    }
    let mut lines = Vec::new();
    if family == FAMILY_NIXOS {
        lines.push(
            "On NixOS the system loader does not search the Nix store. \
             Add these packages to environment.systemPackages, or build Rosemary with Nix \
             so the library paths are recorded: runt rosemary build"
                .to_string(),
        );
    }
    let mut commands: Vec<&str> = Vec::new();
    for lib in missing {
        let soname = lib.sonames.first().copied().unwrap_or("");
        let mut line = format!("- {} ({}): {}", lib.name, soname, lib.purpose);
        let pkg = lib.package_for(family);
        if !pkg.is_empty() {
            line.push_str("; install ");
            line.push_str(pkg);
            commands.push(pkg);
        } else if family != FAMILY_NIXOS {
            line.push_str("; install the package that provides ");
            line.push_str(soname);
        }
        lines.push(line);
    }
    if !commands.is_empty() {
        let cmd = install_command(family, &commands);
        if !cmd.is_empty() {
            lines.push(cmd);
        }
    }
    lines
}

/// Package-manager invocation for `family`, packages sorted and deduplicated.
fn install_command(family: &str, packages: &[&str]) -> String {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut unique: Vec<&str> = Vec::new();
    for pkg in packages {
        for one in pkg.split_whitespace() {
            if seen.insert(one) {
                unique.push(one);
            }
        }
    }
    unique.sort_unstable();
    let joined = unique.join(" ");
    match family {
        FAMILY_DEBIAN => format!("sudo apt install {joined}"),
        FAMILY_FEDORA => format!("sudo dnf install {joined}"),
        FAMILY_ARCH => format!("sudo pacman -S {joined}"),
        FAMILY_SUSE => format!("sudo zypper install {joined}"),
        FAMILY_ALPINE => format!("sudo apk add {joined}"),
        _ => String::new(),
    }
}

/// Distribution family of this host, from /etc/os-release.
pub fn distro_family() -> String {
    match fs::read("/etc/os-release") {
        Ok(data) => distro_family_from_str(&String::from_utf8_lossy(&data)),
        Err(_) => FAMILY_UNKNOWN.to_string(),
    }
}

pub(crate) fn distro_family_from_str(os_release: &str) -> String {
    let mut id = String::new();
    let mut like = String::new();
    for line in os_release.split('\n') {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        // Go: strings.Trim(strings.TrimSpace(value), `"'`)
        let value = value.trim().trim_matches(|c| c == '"' || c == '\'');
        match key {
            "ID" => id = value.to_lowercase(),
            "ID_LIKE" => like = value.to_lowercase(),
            _ => {}
        }
    }
    let all = format!("{id} {like}");
    if all.contains("nixos") {
        FAMILY_NIXOS.to_string()
    } else if all.contains("debian") || all.contains("ubuntu") {
        FAMILY_DEBIAN.to_string()
    } else if all.contains("fedora") || all.contains("rhel") || all.contains("centos") {
        FAMILY_FEDORA.to_string()
    } else if all.contains("arch") || all.contains("manjaro") {
        FAMILY_ARCH.to_string()
    } else if all.contains("suse") || all.contains("opensuse") {
        FAMILY_SUSE.to_string()
    } else if all.contains("alpine") {
        FAMILY_ALPINE.to_string()
    } else {
        FAMILY_UNKNOWN.to_string()
    }
}

/// Whether a session-specific library is relevant: empty session always;
/// otherwise the matching display environment must be set.
fn session_uses(session: &str) -> bool {
    match session {
        "x11" => !std::env::var("DISPLAY").unwrap_or_default().is_empty(),
        "wayland" => !std::env::var("WAYLAND_DISPLAY")
            .unwrap_or_default()
            .is_empty(),
        _ => true,
    }
}

fn has_any_library(dirs: &[String], cache: Option<&HashSet<String>>, sonames: &[&str]) -> bool {
    for name in sonames {
        if cache.is_some_and(|c| c.contains(*name)) {
            return true;
        }
        for dir in dirs {
            if is_regular_file(&Path::new(dir).join(name).to_string_lossy()) {
                return true;
            }
        }
    }
    false
}

/// Lexical absolute form of `path` (Go `filepath.Abs` without symlink
/// resolution): relative paths join the working directory, then `.`/`..`
/// components are cleaned lexically.
pub(crate) fn abs_path(path: &str) -> String {
    let p = Path::new(path);
    let joined: PathBuf = if p.is_absolute() {
        p.to_path_buf()
    } else {
        match std::env::current_dir() {
            Ok(cwd) => cwd.join(p),
            Err(_) => p.to_path_buf(),
        }
    };
    clean_path(&joined).to_string_lossy().into_owned()
}

fn clean_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::RootDir => out.push("/"),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(s) => out.push(s),
            Component::Prefix(p) => out.push(p.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

/// Directories the dynamic loader would consult for `exe`, in a best-effort
/// approximation of its order.
pub(crate) fn library_search_dirs(exe: &str, include_env: bool) -> Vec<String> {
    let mut dirs: Vec<String> = Vec::new();
    if include_env {
        let ld = std::env::var("LD_LIBRARY_PATH").unwrap_or_default();
        if !ld.is_empty() {
            dirs.extend(ld.split(':').map(|s| s.to_string()));
        }
        let profiles = std::env::var("NIX_PROFILES").unwrap_or_default();
        if !profiles.is_empty() {
            for profile in profiles.split(':') {
                dirs.push(
                    Path::new(profile)
                        .join("lib")
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
    }

    // AppRun is a symlink into the bundle's bin/; resolve it so $ORIGIN and
    // the sibling lib/ directory are relative to the real executable.
    let abs = match fs::canonicalize(exe) {
        Ok(p) => abs_path(&p.to_string_lossy()),
        Err(_) => abs_path(exe),
    };
    let origin = Path::new(&abs)
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();

    // RUNPATH/RPATH from the executable. The portable AppImage bundle uses
    // $ORIGIN/../lib, which is also where a Cargo build's sibling lives when
    // someone copies it next to Rosemary's libraries.
    for entry in elf_runpaths(&abs) {
        for dir in entry.split(':') {
            let dir = expand_origin(dir, &origin);
            if !dir.is_empty() {
                dirs.push(dir);
            }
        }
    }

    // A binary placed in a bundle's bin/ or libexec/ finds the bundle's lib/.
    let origin_path = Path::new(&origin);
    dirs.push(origin.clone());
    dirs.push(
        origin_path
            .join("..")
            .join("lib")
            .to_string_lossy()
            .into_owned(),
    );
    dirs.push(
        origin_path
            .join("..")
            .join("lib64")
            .to_string_lossy()
            .into_owned(),
    );

    dirs.extend(
        ["/lib", "/lib64", "/usr/lib", "/usr/lib64", "/usr/local/lib"]
            .iter()
            .map(|s| s.to_string()),
    );
    match std::env::consts::ARCH {
        "x86_64" => dirs.extend(
            ["/lib/x86_64-linux-gnu", "/usr/lib/x86_64-linux-gnu"]
                .iter()
                .map(|s| s.to_string()),
        ),
        "aarch64" => dirs.extend(
            ["/lib/aarch64-linux-gnu", "/usr/lib/aarch64-linux-gnu"]
                .iter()
                .map(|s| s.to_string()),
        ),
        _ => {}
    }
    // NixOS keeps the system profile and the driver stack outside the paths a
    // stock loader searches.
    dirs.extend(
        [
            "/run/current-system/sw/lib",
            "/run/opengl-driver/lib",
            "/run/opengl-driver-32/lib",
        ]
        .iter()
        .map(|s| s.to_string()),
    );

    let mut seen: HashSet<String> = HashSet::new();
    let mut unique: Vec<String> = Vec::new();
    for dir in dirs {
        if dir.is_empty() {
            continue;
        }
        let dir = abs_path(&dir);
        if seen.insert(dir.clone()) {
            unique.push(dir);
        }
    }
    unique
}

/// Replaces the loader's $ORIGIN token with the executable's directory. Other
/// tokens ($LIB, $PLATFORM) are left alone.
pub(crate) fn expand_origin(dir: &str, origin: &str) -> String {
    dir.replace("${ORIGIN}", origin).replace("$ORIGIN", origin)
}

// --- ELF DT_RUNPATH/DT_RPATH extraction -------------------------------------
//
// Go uses debug/elf's DynString(DT_RUNPATH/DT_RPATH). Replicate that by hand:
// walk PT_LOAD and PT_DYNAMIC program headers (ELF32 and ELF64, either byte
// order), take DT_STRTAB (converting its virtual address to a file offset via
// PT_LOAD), then read the NUL-terminated strings DT_RUNPATH/DT_RPATH point at.

fn read_u16(data: &[u8], off: usize, little: bool) -> Option<u16> {
    let b = data.get(off..off + 2)?;
    Some(if little {
        u16::from_le_bytes([b[0], b[1]])
    } else {
        u16::from_be_bytes([b[0], b[1]])
    })
}

fn read_u32(data: &[u8], off: usize, little: bool) -> Option<u32> {
    let b = data.get(off..off + 4)?;
    Some(if little {
        u32::from_le_bytes([b[0], b[1], b[2], b[3]])
    } else {
        u32::from_be_bytes([b[0], b[1], b[2], b[3]])
    })
}

fn read_u64(data: &[u8], off: usize, little: bool) -> Option<u64> {
    let b = data.get(off..off + 8)?;
    Some(if little {
        u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
    } else {
        u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
    })
}

fn read_i64(data: &[u8], off: usize, little: bool) -> Option<i64> {
    read_u64(data, off, little).map(|v| v as i64)
}

fn read_i32(data: &[u8], off: usize, little: bool) -> Option<i32> {
    read_u32(data, off, little).map(|v| v as i32)
}

fn elf_runpaths(exe: &str) -> Vec<String> {
    let data = match fs::read(exe) {
        Ok(d) => d,
        Err(_) => return Vec::new(),
    };
    if data.len() < 16 || data[0] != 0x7f || data[1] != b'E' || data[2] != b'L' || data[3] != b'F' {
        return Vec::new();
    }
    let little = match data[5] {
        1 => true,
        2 => false,
        _ => return Vec::new(),
    };
    // (p_offset, p_vaddr, p_filesz) for PT_LOAD; (d_tag, d_val) for PT_DYNAMIC.
    let mut loads: Vec<(u64, u64, u64)> = Vec::new();
    let mut dynamic: Vec<(i64, u64)> = Vec::new();

    match data[4] {
        2 => {
            // ELF64
            if data.len() < 64 {
                return Vec::new();
            }
            let phoff = match read_u64(&data, 32, little) {
                Some(v) => v,
                None => return Vec::new(),
            };
            let mut phentsize = match read_u16(&data, 54, little) {
                Some(v) => v as usize,
                None => return Vec::new(),
            };
            if phentsize == 0 {
                phentsize = 56;
            }
            let phnum = match read_u16(&data, 56, little) {
                Some(v) => v as usize,
                None => return Vec::new(),
            };
            if phentsize < 56 {
                return Vec::new();
            }
            for i in 0..phnum {
                let off = match usize::try_from(phoff)
                    .ok()
                    .and_then(|p| p.checked_add(i.saturating_mul(phentsize)))
                {
                    Some(o) => o,
                    None => break,
                };
                let p_type = match read_u32(&data, off, little) {
                    Some(v) => v,
                    None => break,
                };
                let p_offset = match read_u64(&data, off + 8, little) {
                    Some(v) => v,
                    None => break,
                };
                let p_vaddr = match read_u64(&data, off + 16, little) {
                    Some(v) => v,
                    None => break,
                };
                let p_filesz = match read_u64(&data, off + 32, little) {
                    Some(v) => v,
                    None => break,
                };
                match p_type {
                    1 => loads.push((p_offset, p_vaddr, p_filesz)),
                    2 => {
                        let base = match usize::try_from(p_offset) {
                            Ok(v) => v,
                            Err(_) => continue,
                        };
                        let count = (p_filesz / 16) as usize;
                        for j in 0..count {
                            let eoff = base + j * 16;
                            let tag = match read_i64(&data, eoff, little) {
                                Some(v) => v,
                                None => break,
                            };
                            let val = match read_u64(&data, eoff + 8, little) {
                                Some(v) => v,
                                None => break,
                            };
                            dynamic.push((tag, val));
                            if tag == 0 {
                                break;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        1 => {
            // ELF32
            if data.len() < 52 {
                return Vec::new();
            }
            let phoff = match read_u32(&data, 28, little) {
                Some(v) => v as u64,
                None => return Vec::new(),
            };
            let mut phentsize = match read_u16(&data, 42, little) {
                Some(v) => v as usize,
                None => return Vec::new(),
            };
            if phentsize == 0 {
                phentsize = 32;
            }
            let phnum = match read_u16(&data, 44, little) {
                Some(v) => v as usize,
                None => return Vec::new(),
            };
            if phentsize < 32 {
                return Vec::new();
            }
            for i in 0..phnum {
                let off = match usize::try_from(phoff)
                    .ok()
                    .and_then(|p| p.checked_add(i.saturating_mul(phentsize)))
                {
                    Some(o) => o,
                    None => break,
                };
                let p_type = match read_u32(&data, off, little) {
                    Some(v) => v,
                    None => break,
                };
                let p_offset = match read_u32(&data, off + 4, little) {
                    Some(v) => v as u64,
                    None => break,
                };
                let p_vaddr = match read_u32(&data, off + 8, little) {
                    Some(v) => v as u64,
                    None => break,
                };
                let p_filesz = match read_u32(&data, off + 16, little) {
                    Some(v) => v as u64,
                    None => break,
                };
                match p_type {
                    1 => loads.push((p_offset, p_vaddr, p_filesz)),
                    2 => {
                        let base = match usize::try_from(p_offset) {
                            Ok(v) => v,
                            Err(_) => continue,
                        };
                        let count = (p_filesz / 8) as usize;
                        for j in 0..count {
                            let eoff = base + j * 8;
                            let tag = match read_i32(&data, eoff, little) {
                                Some(v) => v as i64,
                                None => break,
                            };
                            let val = match read_u32(&data, eoff + 4, little) {
                                Some(v) => v as u64,
                                None => break,
                            };
                            dynamic.push((tag, val));
                            if tag == 0 {
                                break;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => return Vec::new(),
    }

    let strtab_addr = match dynamic.iter().find(|(tag, _)| *tag == 5) {
        Some((_, v)) => *v,
        None => return Vec::new(),
    };
    let strtab_off = match vaddr_to_offset(&loads, strtab_addr, data.len()) {
        Some(o) => o,
        None => return Vec::new(),
    };

    // Go iterates DT_RUNPATH before DT_RPATH.
    let mut out = Vec::new();
    for wanted in [29i64, 15i64] {
        for (tag, val) in &dynamic {
            if *tag != wanted {
                continue;
            }
            let off = match usize::try_from(*val)
                .ok()
                .and_then(|v| strtab_off.checked_add(v))
            {
                Some(o) => o,
                None => continue,
            };
            if let Some(s) = read_c_string(&data, off) {
                out.push(s);
            }
        }
    }
    out
}

fn vaddr_to_offset(loads: &[(u64, u64, u64)], addr: u64, data_len: usize) -> Option<usize> {
    for (offset, vaddr, filesz) in loads {
        if addr >= *vaddr && addr - *vaddr < *filesz {
            return usize::try_from(offset + (addr - *vaddr)).ok();
        }
    }
    // Some images carry vaddr == offset verbatim.
    match usize::try_from(addr) {
        Ok(off) if off < data_len => Some(off),
        _ => None,
    }
}

fn read_c_string(data: &[u8], off: usize) -> Option<String> {
    let slice = data.get(off..)?;
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    Some(String::from_utf8_lossy(&slice[..end]).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "runt-runtime-test-{tag}-{}-{n}-{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn write_exe(path: &Path, body: &[u8], mode: u32) {
        fs::write(path, body).expect("write exe");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("chmod exe");
        }
        #[cfg(not(unix))]
        {
            let _ = mode;
        }
    }

    #[test]
    fn sdl3_available_finds_sibling_lib() {
        let root = temp_root("sdl3");
        let bin = root.join("bin");
        let lib = root.join("lib");
        fs::create_dir_all(&bin).expect("bin");
        fs::create_dir_all(&lib).expect("lib");
        let exe = bin.join("rosemary");
        write_exe(&exe, b"not an ELF", 0o755);
        fs::write(lib.join("libSDL3.so.0"), b"").expect("libSDL3");

        let exe_str = exe.to_string_lossy().into_owned();
        assert!(
            sdl3_available(&exe_str),
            "SDL3 next to the bundle was not found in {:?}",
            library_search_dirs(&exe_str, true)
        );
        for lib in missing_runtime_libraries_inner(&exe_str, false) {
            assert_ne!(lib.name, "SDL3");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn expand_origin_cases() {
        let origin = "/opt/rosemary/bin";
        for (input, want) in [
            ("$ORIGIN/../lib", "/opt/rosemary/bin/../lib"),
            ("${ORIGIN}/../lib", "/opt/rosemary/bin/../lib"),
            ("$ORIGIN", "/opt/rosemary/bin"),
        ] {
            assert_eq!(expand_origin(input, origin), want);
        }
    }

    #[test]
    fn distro_family_cases() {
        let cases: &[(&str, &str)] = &[
            ("ID=ubuntu\nID_LIKE=debian\n", FAMILY_DEBIAN),
            ("ID=\"nixos\"\n", FAMILY_NIXOS),
            ("ID=fedora\n", FAMILY_FEDORA),
            ("ID=manjaro\nID_LIKE=arch\n", FAMILY_ARCH),
            (
                "ID=\"opensuse-tumbleweed\"\nID_LIKE=\"opensuse suse\"\n",
                FAMILY_SUSE,
            ),
            ("ID=alpine\n", FAMILY_ALPINE),
            ("ID=void\n", FAMILY_UNKNOWN),
        ];
        for (os_release, want) in cases {
            assert_eq!(distro_family_from_str(os_release), *want, "{os_release:?}");
        }
    }

    #[test]
    fn missing_libraries_hint_names_packages() {
        let lines = missing_libraries_hint_for(
            &[RUNTIME_LIBRARIES[0].clone(), RUNTIME_LIBRARIES[2].clone()],
            FAMILY_DEBIAN,
        );
        let joined = lines.join("\n");
        for want in [
            "SDL3",
            "libsdl3-0",
            "OpenAL",
            "libopenal1",
            "sudo apt install",
        ] {
            assert!(
                joined.contains(want),
                "hint does not mention {want:?}:\n{joined}"
            );
        }
    }

    #[test]
    fn missing_build_dependencies_hint_names_dev_packages() {
        let libs = [BUILD_DEPENDENCIES[2].clone(), BUILD_DEPENDENCIES[3].clone()];
        let lines = missing_build_dependencies_hint_for(&libs, FAMILY_DEBIAN);
        let joined = lines.join("\n");
        for want in ["libcurl4-openssl-dev", "zlib1g-dev", "sudo apt install"] {
            assert!(
                joined.contains(want),
                "build hint does not mention {want:?}:\n{joined}"
            );
        }
    }

    #[test]
    fn build_dependency_pkg_config_probe() {
        let dir = temp_root("pkgconfig");
        let tool = dir.join("pkg-config");
        let path_str = dir.to_string_lossy().into_owned();
        let dep = BuildDependency {
            name: "libcurl",
            pkg_config: "libcurl",
            ..Default::default()
        };

        write_exe(&tool, b"#!/bin/sh\nexit 1\n", 0o755);
        assert!(
            !build_dependency_present_in(&dep, Some(&path_str)),
            "a failing pkg-config was treated as present"
        );
        write_exe(&tool, b"#!/bin/sh\nexit 0\n", 0o755);
        assert!(
            build_dependency_present_in(&dep, Some(&path_str)),
            "a succeeding pkg-config was treated as missing"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_dependency_tool_probe() {
        let present = BuildDependency {
            commands: &["sh"],
            ..Default::default()
        };
        assert!(build_dependency_present(&present));
        let absent = BuildDependency {
            commands: &["runt-no-such-tool"],
            ..Default::default()
        };
        assert!(!build_dependency_present(&absent));
    }

    #[test]
    fn install_command_cases() {
        let got = install_command(FAMILY_DEBIAN, &["libsdl3-0", "libopenal1 libsdl3-0"]);
        assert!(
            got.starts_with("sudo apt install "),
            "unexpected command: {got:?}"
        );
        assert_eq!(
            got.matches("libsdl3-0").count(),
            1,
            "duplicate not removed: {got:?}"
        );
        assert_eq!(install_command(FAMILY_NIXOS, &["libsdl3-0"]), "");
    }

    #[test]
    fn tables_are_complete() {
        assert_eq!(RUNTIME_LIBRARIES.len(), 7);
        assert_eq!(RUNTIME_LIBRARIES[0].name, "SDL3");
        assert!(RUNTIME_LIBRARIES[0].required);
        assert_eq!(RUNTIME_LIBRARIES[1].name, "Vulkan");
        assert!(RUNTIME_LIBRARIES[1].required);
        assert_eq!(RUNTIME_LIBRARIES[2].name, "OpenAL");
        for lib in RUNTIME_LIBRARIES {
            assert!(!lib.sonames.is_empty(), "{} has sonames", lib.name);
            assert!(!lib.purpose.is_empty());
            assert!(!lib.packages.is_empty(), "{} has packages", lib.name);
        }
        // WebKitGTK deliberately has no SUSE/Alpine package in the Go table.
        assert_eq!(RUNTIME_LIBRARIES[3].package_for(FAMILY_SUSE), "");
        assert_eq!(RUNTIME_LIBRARIES[3].package_for(FAMILY_ALPINE), "");

        assert_eq!(BUILD_DEPENDENCIES.len(), 6);
        assert!(!BUILD_DEPENDENCIES[0].commands.is_empty());
        assert!(!BUILD_DEPENDENCIES[1].commands.is_empty());
        for dep in &BUILD_DEPENDENCIES[2..] {
            assert!(!dep.pkg_config.is_empty(), "{}", dep.name);
            assert!(!dep.libs.is_empty(), "{}", dep.name);
        }
        for dep in BUILD_DEPENDENCIES {
            assert!(!dep.packages.is_empty(), "{}", dep.name);
        }
    }

    #[test]
    fn elf_runpath_is_parsed_and_expanded() {
        // Minimal synthetic ELF64 LE: one PT_LOAD covering the whole file at
        // vaddr 0x400000, one PT_DYNAMIC pointing at DT_STRTAB/DT_RUNPATH.
        let root = temp_root("elf");
        let exe = root.join("bin").join("fake-rosemary");
        fs::create_dir_all(exe.parent().expect("parent")).expect("bin dir");
        let mut data = vec![0u8; 0x200];
        data[0] = 0x7f;
        data[1] = b'E';
        data[2] = b'L';
        data[3] = b'F';
        data[4] = 2; // ELF64
        data[5] = 1; // little endian
        data[6] = 1;
        let put_u16 = |data: &mut [u8], off: usize, v: u16| {
            data[off..off + 2].copy_from_slice(&v.to_le_bytes());
        };
        let put_u32 = |data: &mut [u8], off: usize, v: u32| {
            data[off..off + 4].copy_from_slice(&v.to_le_bytes());
        };
        let put_u64 = |data: &mut [u8], off: usize, v: u64| {
            data[off..off + 8].copy_from_slice(&v.to_le_bytes());
        };
        put_u16(&mut data, 16, 2); // ET_EXEC
        put_u16(&mut data, 18, 62); // EM_X86_64
        put_u32(&mut data, 20, 1);
        put_u64(&mut data, 32, 64); // e_phoff
        put_u16(&mut data, 52, 64); // e_ehsize
        put_u16(&mut data, 54, 56); // e_phentsize
        put_u16(&mut data, 56, 2); // e_phnum
                                   // Phdr 0: PT_LOAD, whole file at 0x400000.
        let ph0 = 64usize;
        put_u32(&mut data, ph0, 1);
        put_u32(&mut data, ph0 + 4, 5);
        put_u64(&mut data, ph0 + 8, 0);
        put_u64(&mut data, ph0 + 16, 0x400000);
        put_u64(&mut data, ph0 + 24, 0x400000);
        put_u64(&mut data, ph0 + 32, 0x200);
        put_u64(&mut data, ph0 + 40, 0x200);
        put_u64(&mut data, ph0 + 48, 0x1000);
        // Phdr 1: PT_DYNAMIC at file offset 0x120.
        let ph1 = 64 + 56;
        put_u32(&mut data, ph1, 2);
        put_u32(&mut data, ph1 + 4, 4);
        put_u64(&mut data, ph1 + 8, 0x120);
        put_u64(&mut data, ph1 + 16, 0x400120);
        put_u64(&mut data, ph1 + 24, 0x400120);
        put_u64(&mut data, ph1 + 32, 48);
        put_u64(&mut data, ph1 + 40, 48);
        put_u64(&mut data, ph1 + 48, 8);
        // Dynamic entries at 0x120: DT_STRTAB, DT_RUNPATH, DT_NULL.
        let dyn0 = 0x120usize;
        put_u64(&mut data, dyn0, 5);
        put_u64(&mut data, dyn0 + 8, 0x400180);
        put_u64(&mut data, dyn0 + 16, 29);
        put_u64(&mut data, dyn0 + 24, 1);
        put_u64(&mut data, dyn0 + 32, 0);
        put_u64(&mut data, dyn0 + 40, 0);
        // String table at 0x180: "\0$ORIGIN/../lib\0"
        let strtab = b"\0$ORIGIN/../lib\0";
        data[0x180..0x180 + strtab.len()].copy_from_slice(strtab);

        write_exe(&exe, &data, 0o755);
        let exe_str = exe.to_string_lossy().into_owned();
        assert_eq!(elf_runpaths(&exe_str), vec!["$ORIGIN/../lib".to_string()]);
        let dirs = library_search_dirs(&exe_str, false);
        let expect_lib = root
            .canonicalize()
            .unwrap_or_else(|_| root.clone())
            .join("lib")
            .to_string_lossy()
            .into_owned();
        assert!(
            dirs.iter().any(|d| d == &expect_lib),
            "expanded $ORIGIN/../lib {expect_lib:?} not in {dirs:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }
}
