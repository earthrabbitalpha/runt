// SPDX-License-Identifier: GPL-3.0-or-later
//! Paths, pinned payloads and environment-driven settings. Everything is
//! plain data so it can be shared by the core operations and the GUI.
//!
//! `RUNT_*` environment variables configure the install. The default
//! install directory is `$RUNT_DIR` else `~/.local/share/runt`, and the
//! install marker is `.runt`.

use anyhow::{Context, Result, bail};
use std::path::{Component, Path, PathBuf};

// Default payload locations. The Opiumware payloads are the same files the
// original macOS installer downloads.
pub const DEFAULT_ROSEMARY_VERSION: &str = "0.5.0";

/// DefaultRosemaryRef pins the Rosemary commit the patch series is rebased
/// and tested against. Update it when the series is rebased.
pub const DEFAULT_ROSEMARY_REF: &str = "119d8950c2b66a16b1a23a53c400736e70adf77d";

/// DefaultRobloxVersion is the macOS player build the pinned Opiumware
/// payload supports. Keep this in sync with the payload pins below.
/// "latest" (or an empty version) asks the deployment API for the current
/// production build instead.
pub const DEFAULT_ROBLOX_VERSION: &str = "version-b1d67a8b6a484cff";
pub const DEFAULT_ROBLOX_SHA256: &str =
    "f184028330b8f6c3069f1845a7bb7beace251c92119fdce32a48b400421c4444";

/// DefaultOpiumwareScriptURL is the vendor installer script whose DYLIB,
/// RESOURCES and UI assignments are resolved first at install time. The
/// pinned URLs below are the fallback. An explicitly empty value disables
/// the script lookup.
pub const DEFAULT_OPIUMWARE_SCRIPT_URL: &str =
    "https://gitlab.com/norbyv1/opiumware/-/raw/main/inst";

pub const DEFAULT_DYLIB_URL: &str =
    "https://anc4cpypjs.ufs.sh/f/fuloy9zwEAJtxFuvHNDiF4187wD6KvCZ2GAUsWXablo5SrcI";
pub const DEFAULT_RESOURCES_URL: &str =
    "https://anc4cpypjs.ufs.sh/f/fuloy9zwEAJtQbxnAk8GTUDFJnlqKox6tcMpYmEC9ueXfjaP";
pub const DEFAULT_UI_URL: &str =
    "https://anc4cpypjs.ufs.sh/f/fuloy9zwEAJtvE7eVgbncYl7dhxBGyMKF3U4o50piQgtJDnX";

pub const DEFAULT_DYLIB_SHA256: &str =
    "5d7cbb558146363282ea2737a47a69c719ae0f97ce81c59b4093a6f9e3c21959";
pub const DEFAULT_RESOURCES_SHA256: &str =
    "9ccaeefbe948d37ac1ac3afb609835a1606cfefa94bc82dc41553a4d81d61fab";
pub const DEFAULT_UI_SHA256: &str =
    "27f62bf2953b3548aa324d3275050069353cb753ad8f6c841b15c96ea6f21b4c";
pub const DEFAULT_APP_IMAGE_SHA256: &str =
    "04fbdae4d1052e2a65fa9442ded5117542da48a6022c36dd5c65e459c3adf108";
/// Alias for [`DEFAULT_APP_IMAGE_SHA256`] (Go: `DefaultAppImageSHA256`).
pub const DEFAULT_APPIMAGE_SHA256: &str = DEFAULT_APP_IMAGE_SHA256;

/// GuestAppsDir is the /Applications directory inside a Rosemary prefix.
pub const GUEST_APPS_DIR: &str = "/Applications";

/// RosemaryRepo is the upstream Rosemary source repository.
pub const ROSEMARY_REPO: &str = "https://github.com/microlift/rosemary";

/// User-Agent sent for payload downloads.
pub const USER_AGENT: &str = "Runt installer";

/// Config is the complete runtime configuration for a Runt operation.
#[derive(Debug, Clone, Default)]
pub struct Config {
    // Host paths.
    pub data_home: String,
    pub local_bin: String,
    pub desktop_dir: String,
    pub install_dir: String,
    /// PrefixDir is the base prefix used by vanilla Roblox. Each executor
    /// gets its own prefix under PrefixesDir so two executors can run
    /// side by side.
    pub prefix_dir: String,
    pub prefixes_dir: String,
    pub apps_dir: String,
    pub cache_dir: String,
    pub bin_dir: String,

    // Payload pins.
    pub rosemary_version: String,
    pub rosemary_repo: String,
    pub rosemary_ref: String,
    pub rosemary_src: String,

    /// RobloxVersion is the archive upload to install. "latest" (or an
    /// empty value) resolves the current macOS client from Roblox's
    /// deployment API.
    pub roblox_version: String,
    pub roblox_url: String,
    /// RobloxVersionExplicit records that the caller asked for a
    /// particular client (flag, file or environment).
    pub roblox_version_explicit: bool,

    pub rosemary_app_image_url: String,
    pub rosemary_app_image_sha: String,
    pub roblox_sha: String,
    /// RobloxSHAExplicit records that the caller set a checksum, so
    /// changing the Roblox version does not overwrite it.
    pub roblox_sha_explicit: bool,
    /// DylibURLExplicit, ResourcesURLExplicit and UIURLExplicit record
    /// that the caller set a payload URL, so the vendor-script lookup
    /// does not override it.
    pub dylib_url: String,
    pub dylib_url_explicit: bool,
    pub dylib_sha: String,
    pub resources_url: String,
    pub resources_url_explicit: bool,
    pub resources_sha: String,
    pub ui_url: String,
    pub ui_url_explicit: bool,
    pub ui_sha: String,

    /// OpiumwareScriptURL is the vendor installer script resolved before
    /// the pinned payload URLs. Empty disables the lookup entirely.
    pub opiumware_script_url: String,

    /// Whether the AppImage URL/hash came from the environment. Setting
    /// the Rosemary version must not overwrite an explicit value.
    pub rosemary_app_image_url_explicit: bool,
    pub rosemary_app_image_sha_explicit: bool,

    // Behaviour.
    pub no_launch: bool,
    pub no_base: bool,
    pub no_shortcuts: bool,
    pub keep_temp: bool,
    pub update_rosemary: bool,
    pub build_rosemary: bool,
    pub assume_yes: bool,
    /// AllowStockRosemary lets an executor install proceed with stock
    /// Rosemary, which usually means the executor will not start.
    pub allow_stock_rosemary: bool,
    pub custom_rosemary: String,

    /// Executors selected for install. Empty means the default set.
    pub executors: Vec<String>,

    /// Interactive forces the TUI/menu path.
    pub interactive: bool,
}

impl Config {
    /// Default builds a configuration from the config file, the
    /// environment and the current user. Precedence is defaults < file <
    /// env; flags are applied by the callers on top.
    pub fn from_env() -> Result<Self> {
        let file = load_file().context("read config file")?;
        Self::from_env_with_file(&file)
    }

    /// DefaultWithFile layers a parsed config file under the environment.
    pub fn from_env_with_file(file: &File) -> Result<Self> {
        let home = home_dir()
            .ok_or_else(|| anyhow::anyhow!("find home directory: $HOME is not defined"))?;

        let data_home = abs_path(&env_or_keys(
            &["XDG_DATA_HOME"],
            &join_path(&home, &[".local", "share"]),
        ));
        let local_bin = abs_path(&env_or_keys(
            &["XDG_BIN_HOME"],
            &join_path(&home, &[".local", "bin"]),
        ));
        let desktop_dir = join_path(&data_home, &["applications"]);

        let mut install_dir = first_env(&["RUNT_DIR"]);
        if install_dir.is_empty() {
            install_dir = file.install_dir.clone();
        }
        if install_dir.is_empty() {
            install_dir = join_path(&data_home, &["runt"]);
        }
        let install_dir = abs_path(&install_dir);

        let mut c = Config {
            data_home: data_home.clone(),
            local_bin,
            desktop_dir,
            install_dir: install_dir.clone(),

            prefix_dir: join_path(&install_dir, &["prefix"]),
            prefixes_dir: join_path(&install_dir, &["prefixes"]),
            apps_dir: join_path(&install_dir, &["prefix", "root", "Applications"]),
            cache_dir: join_path(&install_dir, &["cache"]),
            bin_dir: join_path(&install_dir, &["bin"]),

            rosemary_version: env_or_keys(
                &["RUNT_ROSEMARY_VERSION", "ROSEMARY_VERSION"],
                DEFAULT_ROSEMARY_VERSION,
            ),
            rosemary_repo: env_or_keys(
                &["RUNT_ROSEMARY_REPO"],
                &file_or(&file.rosemary_repo, ROSEMARY_REPO),
            ),
            rosemary_ref: env_or_keys(
                &["RUNT_ROSEMARY_REF"],
                &file_or(&file.rosemary_ref, DEFAULT_ROSEMARY_REF),
            ),
            rosemary_src: env_or_keys(&["RUNT_ROSEMARY_SRC"], &file.rosemary_src),

            roblox_version: first_env(&["RUNT_ROBLOX_VERSION", "ROBLOX_VERSION"]),
            roblox_url: first_env(&["RUNT_ROBLOX_URL", "ROBLOX_URL"]),

            rosemary_app_image_url: first_env(&[
                "RUNT_ROSEMARY_APPIMAGE_URL",
                "ROSEMARY_APPIMAGE_URL",
            ]),

            dylib_url: env_or_keys(
                &["RUNT_OPIUMWARE_DYLIB_URL", "DYLIB_URL"],
                DEFAULT_DYLIB_URL,
            ),
            dylib_sha: first_set_or(
                DEFAULT_DYLIB_SHA256,
                &["RUNT_OPIUMWARE_DYLIB_SHA256", "DYLIB_SHA256"],
            ),
            resources_url: env_or_keys(
                &["RUNT_OPIUMWARE_RESOURCES_URL", "RESOURCES_URL"],
                DEFAULT_RESOURCES_URL,
            ),
            resources_sha: first_set_or(
                DEFAULT_RESOURCES_SHA256,
                &["RUNT_OPIUMWARE_RESOURCES_SHA256", "RESOURCES_SHA256"],
            ),
            ui_url: env_or_keys(&["RUNT_OPIUMWARE_UI_URL", "UI_URL"], DEFAULT_UI_URL),
            ui_sha: first_set_or(
                DEFAULT_UI_SHA256,
                &["RUNT_OPIUMWARE_UI_SHA256", "UI_SHA256"],
            ),

            opiumware_script_url: DEFAULT_OPIUMWARE_SCRIPT_URL.to_string(),

            custom_rosemary: first_env(&["RUNT_ROSEMARY"]),

            ..Config::default()
        };

        // Environment first, then file, then the pinned default.
        if c.roblox_version.is_empty() {
            c.roblox_version = file.roblox_version.clone();
        }
        if c.roblox_version.is_empty() {
            c.roblox_version = DEFAULT_ROBLOX_VERSION.to_string();
        }
        c.roblox_version_explicit = env_present(&["RUNT_ROBLOX_VERSION", "ROBLOX_VERSION"])
            || !file.roblox_version.is_empty();
        c.dylib_url_explicit = env_present(&["RUNT_OPIUMWARE_DYLIB_URL", "DYLIB_URL"]);
        c.resources_url_explicit = env_present(&["RUNT_OPIUMWARE_RESOURCES_URL", "RESOURCES_URL"]);
        c.ui_url_explicit = env_present(&["RUNT_OPIUMWARE_UI_URL", "UI_URL"]);
        // An explicitly empty RUNT_OPIUMWARE_SCRIPT_URL disables the
        // vendor-script lookup.
        if let Some(v) = first_present_value(&["RUNT_OPIUMWARE_SCRIPT_URL"]) {
            c.opiumware_script_url = v;
        }
        c.roblox_sha_explicit = env_present(&["RUNT_ROBLOX_SHA256", "ROBLOX_SHA256"]);
        let roblox_default_sha = if c.roblox_version == DEFAULT_ROBLOX_VERSION {
            DEFAULT_ROBLOX_SHA256
        } else {
            ""
        };
        c.roblox_sha = first_set_or(roblox_default_sha, &["RUNT_ROBLOX_SHA256", "ROBLOX_SHA256"]);

        c.rosemary_app_image_url_explicit = !c.rosemary_app_image_url.is_empty();
        c.rosemary_app_image_sha_explicit =
            env_present(&["RUNT_ROSEMARY_APPIMAGE_SHA256", "ROSEMARY_APPIMAGE_SHA256"]);

        // The AppImage URL depends on the selected version unless overridden.
        if c.rosemary_app_image_url.is_empty() {
            c.rosemary_app_image_url = rosemary_app_image_url(&c.rosemary_version);
        }
        // The pinned AppImage hash belongs to the default version.
        let app_image_default = if c.rosemary_version == DEFAULT_ROSEMARY_VERSION {
            DEFAULT_APP_IMAGE_SHA256
        } else {
            ""
        };
        c.rosemary_app_image_sha = first_set_or(
            app_image_default,
            &["RUNT_ROSEMARY_APPIMAGE_SHA256", "ROSEMARY_APPIMAGE_SHA256"],
        );

        // Behaviour flags: file values only apply when no environment
        // variable spoke. These variables are plain booleans, so env
        // presence is the check.
        c.no_launch = apply_env_bool(&["RUNT_NO_LAUNCH"], file.no_launch);
        c.no_base = apply_env_bool(&["RUNT_NO_BASE"], file.no_base);
        c.no_shortcuts = apply_env_bool(&["RUNT_NO_SHORTCUTS"], file.no_shortcuts);
        c.keep_temp = apply_env_bool(&["RUNT_KEEP_TEMP"], file.keep_temp);
        c.assume_yes = apply_env_bool(&["RUNT_ASSUME_YES"], file.assume_yes);
        match first_present_value(&["RUNT_EXECUTORS"]) {
            Some(v) => {
                if !v.is_empty() {
                    c.executors = split_list(&v);
                }
            }
            None => {
                if !file.executors.is_empty() {
                    c.executors = file.executors.clone();
                }
            }
        }
        if !env_present(&["RUNT_ROSEMARY"]) && !file.custom_rosemary.is_empty() {
            c.custom_rosemary = file.custom_rosemary.clone();
        }
        Ok(c)
    }

    /// SetInstallDir relocates the install and recomputes every derived path.
    pub fn set_install_dir(&mut self, dir: &str) {
        self.install_dir = abs_path(dir);
        self.prefix_dir = join_path(&self.install_dir, &["prefix"]);
        self.prefixes_dir = join_path(&self.install_dir, &["prefixes"]);
        self.apps_dir = join_path(&self.prefix_dir, &["root", "Applications"]);
        self.cache_dir = join_path(&self.install_dir, &["cache"]);
        self.bin_dir = join_path(&self.install_dir, &["bin"]);
    }

    /// SetLocalBin overrides the directory used for the `runt` command link.
    pub fn set_local_bin(&mut self, dir: &str) {
        self.local_bin = abs_path(dir);
    }

    /// SetRosemaryVersion changes the stock release and rebuilds the
    /// derived AppImage URL and checksum. Explicit environment overrides win.
    pub fn set_rosemary_version(&mut self, version: &str) {
        self.rosemary_version = version.to_string();
        if !self.rosemary_app_image_url_explicit {
            self.rosemary_app_image_url = rosemary_app_image_url(version);
        }
        if !self.rosemary_app_image_sha_explicit {
            self.rosemary_app_image_sha = if version == DEFAULT_ROSEMARY_VERSION {
                DEFAULT_APP_IMAGE_SHA256.to_string()
            } else {
                String::new()
            };
        }
    }

    /// SetRobloxVersion changes the client upload and keeps the default
    /// checksum in step. An explicit checksum always wins.
    pub fn set_roblox_version(&mut self, version: &str) {
        self.roblox_version = version.trim().to_string();
        if self.roblox_version.is_empty() {
            self.roblox_version = DEFAULT_ROBLOX_VERSION.to_string();
        }
        if self.roblox_sha_explicit {
            return;
        }
        if self.roblox_version == DEFAULT_ROBLOX_VERSION {
            self.roblox_sha = DEFAULT_ROBLOX_SHA256.to_string();
            return;
        }
        self.roblox_sha = String::new();
    }

    /// PrefixFor returns the prefix an executor uses. Vanilla keeps the
    /// original base prefix; every other executor gets an isolated prefix
    /// named after its stable ID.
    pub fn prefix_for(&self, executor_id: &str) -> String {
        if executor_id.is_empty() || executor_id == "vanilla" {
            return self.prefix_dir.clone();
        }
        join_path(&self.prefixes_dir, &[executor_id])
    }

    /// GuestHome is the host path of the macOS user's home inside the
    /// base prefix.
    pub fn guest_home(&self) -> String {
        guest_home_for(&self.prefix_dir)
    }

    /// LogDir is where detached launchers write their output.
    pub fn log_dir(&self) -> String {
        join_path(&self.install_dir, &["logs"])
    }

    /// PatchedRosemaryPath is the stable location of a patched build.
    pub fn patched_rosemary_path(&self) -> String {
        join_path(&self.install_dir, &["rosemary-patched", "rosemary"])
    }

    /// BundledRosemaryDir is where the extracted stock AppImage lives.
    pub fn bundled_rosemary_dir(&self) -> String {
        join_path(&self.install_dir, &["rosemary"])
    }

    /// RosemarySourceDir is the checkout used by `runt rosemary build`.
    pub fn rosemary_source_dir(&self) -> String {
        join_path(&self.install_dir, &["rosemary-src"])
    }

    /// MarkerFile identifies an install directory as belonging to Runt.
    pub fn marker_file(&self) -> String {
        join_path(&self.install_dir, &[".runt"])
    }
}

fn rosemary_app_image_url(version: &str) -> String {
    format!(
        "https://github.com/microlift/rosemary/releases/download/v{version}/Rosemary-{version}-x86_64.AppImage"
    )
}

/// Path of the running AppImage file when Runt is packaged as one. The
/// AppImage runtime sets `APPIMAGE`; inside the mount `current_exe()` is a
/// temporary path that does not survive this process.
pub fn appimage_path() -> Option<String> {
    let value = std::env::var("APPIMAGE").ok()?;
    let value = value.trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

/// AppsDirFor is the /Applications directory inside prefix.
pub fn apps_dir_for(prefix: &str) -> String {
    join_path(prefix, &["root", "Applications"])
}

/// GuestHomeFor is the macOS user's home inside prefix.
pub fn guest_home_for(prefix: &str) -> String {
    join_path(prefix, &["root", "Users", &current_user()])
}

fn current_user() -> String {
    if let Ok(u) = std::env::var("USER") {
        if !u.is_empty() {
            return u;
        }
    }
    if let Ok(u) = std::env::var("LOGNAME") {
        if !u.is_empty() {
            return u;
        }
    }
    if let Some(home) = home_dir() {
        if let Some(base) = Path::new(&home).file_name() {
            let base = base.to_string_lossy().into_owned();
            if !base.is_empty() {
                return base;
            }
        }
    }
    "user".to_string()
}

fn home_dir() -> Option<String> {
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() => Some(home),
        _ => None,
    }
}

/// env_present reports whether any of the keys exists, even with an empty
/// value.
fn env_present(keys: &[&str]) -> bool {
    first_present_value(keys).is_some()
}

/// first_present_value returns the value of the first key that is set,
/// even if its value is empty.
fn first_present_value(keys: &[&str]) -> Option<String> {
    for &key in keys {
        if let Ok(v) = std::env::var(key) {
            return Some(v);
        }
    }
    None
}

/// first_env returns the first key with a non-empty value.
fn first_env(keys: &[&str]) -> String {
    for &key in keys {
        if let Ok(v) = std::env::var(key) {
            if !v.is_empty() {
                return v;
            }
        }
    }
    String::new()
}

/// env_or_keys returns the first key with a non-empty value, or the
/// fallback when none is set.
fn env_or_keys(keys: &[&str], fallback: &str) -> String {
    let v = first_env(keys);
    if v.is_empty() {
        fallback.to_string()
    } else {
        v
    }
}

/// first_set_or returns the first variable that is set, even if
/// its value is empty, else the fallback. This preserves the ability to
/// disable a checksum with an explicitly empty variable.
fn first_set_or(fallback: &str, keys: &[&str]) -> String {
    match first_present_value(keys) {
        Some(v) => v,
        None => fallback.to_string(),
    }
}

/// apply_env_bool layers a boolean setting: an environment variable that
/// is set (even to "0") overrides the file value and the default.
fn apply_env_bool(keys: &[&str], file_value: bool) -> bool {
    match first_present_value(keys) {
        Some(v) => !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false"),
        None => file_value,
    }
}

fn join_path(base: &str, parts: &[&str]) -> String {
    let mut path = PathBuf::from(base);
    for part in parts {
        path.push(part);
    }
    path.to_string_lossy().into_owned()
}

fn abs_path(path: &str) -> String {
    let expanded: String = if let Some(rest) = path.strip_prefix("~/") {
        match home_dir() {
            Some(home) => Path::new(&home).join(rest).to_string_lossy().into_owned(),
            None => path.to_string(),
        }
    } else {
        path.to_string()
    };
    let p = Path::new(&expanded);
    if p.is_absolute() {
        return clean_path(&expanded);
    }
    match std::env::current_dir() {
        Ok(cwd) => clean_path(&cwd.join(p).to_string_lossy()),
        Err(_) => expanded,
    }
}

/// Lexically clean a path the way Go's `filepath.Abs`/`Clean` does for the
/// cases this program produces (no symlink resolution).
fn clean_path(path: &str) -> String {
    let path = Path::new(path);
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::RootDir => {
                out.push("/");
            }
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => {
                out.push(part);
            }
            Component::Prefix(_) => {
                out.push(component.as_os_str());
            }
        }
    }
    if out.as_os_str().is_empty() {
        return "/".to_string();
    }
    out.to_string_lossy().into_owned()
}

// ---------------------------------------------------------------------
// Config file support. Precedence is defaults < config file < environment
// < command-line flags. The file lives at $RUNT_DIR/config.toml and
// holds a flat set of key = "value"
// settings (top-level TOML only; no tables, no arrays). Comments start
// with # or ;.
// ---------------------------------------------------------------------

/// File is the set of settings a user can put in the config file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct File {
    pub install_dir: String,
    pub executors: Vec<String>,
    pub roblox_version: String,
    pub rosemary_ref: String,
    pub rosemary_src: String,
    pub rosemary_repo: String,
    pub custom_rosemary: String,
    pub no_launch: bool,
    pub no_base: bool,
    pub no_shortcuts: bool,
    pub keep_temp: bool,
    pub assume_yes: bool,
}

/// ParseFile reads a flat key = "value" config file.
pub fn parse_file(path: &Path) -> Result<File> {
    let body = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    parse_body(&body, path)
}

fn parse_body(body: &str, path: &Path) -> Result<File> {
    let mut f = File::default();
    for (i, raw) in body.split('\n').enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let eq = match line.find('=') {
            Some(eq) => eq,
            None => bail!("{}:{}: expected key = value", path.display(), i + 1),
        };
        let key = line[..eq].trim();
        let value = line[eq + 1..].trim();
        f.apply(key, value)
            .map_err(|e| anyhow::anyhow!("{}:{}: {e}", path.display(), i + 1))?;
    }
    Ok(f)
}

impl File {
    fn apply(&mut self, key: &str, value: &str) -> Result<()> {
        match key {
            "install_dir" => {
                self.install_dir = unquote(value);
            }
            "executors" => {
                self.executors = split_list(&unquote(value));
            }
            "roblox_version" => {
                self.roblox_version = unquote(value);
            }
            "rosemary_ref" => {
                self.rosemary_ref = unquote(value);
            }
            "rosemary_src" => {
                self.rosemary_src = unquote(value);
            }
            "rosemary_repo" => {
                self.rosemary_repo = unquote(value);
            }
            "custom_rosemary" => {
                self.custom_rosemary = unquote(value);
            }
            "no_launch" | "no_base" | "no_shortcuts" | "keep_temp" | "assume_yes" => {
                let b = parse_bool(value)?;
                match key {
                    "no_launch" => self.no_launch = b,
                    "no_base" => self.no_base = b,
                    "no_shortcuts" => self.no_shortcuts = b,
                    "keep_temp" => self.keep_temp = b,
                    // Only "assume_yes" remains.
                    _ => self.assume_yes = b,
                }
            }
            _ => bail!("unknown setting {key:?}"),
        }
        Ok(())
    }

    /// Lines renders the settings as config file lines. Empty values are
    /// omitted.
    pub fn lines(&self) -> Vec<String> {
        let mut out: Vec<String> = vec![
            "# Runt configuration file.".to_string(),
            "# Precedence: defaults < this file < environment < command-line flags.".to_string(),
            "# Install directory: defaults to $XDG_DATA_HOME/runt.".to_string(),
            "# Executors: comma-separated list, e.g. \"opiumware, vanilla\".".to_string(),
            "# See 'runt doctor' and the README for the full list of settings.".to_string(),
            String::new(),
        ];
        if !self.install_dir.is_empty() {
            out.push(format!("install_dir = {}", quote(&self.install_dir)));
        }
        if !self.executors.is_empty() {
            out.push(format!("executors = {}", quote(&self.executors.join(", "))));
        }
        if !self.roblox_version.is_empty() {
            out.push(format!("roblox_version = {}", quote(&self.roblox_version)));
        }
        if !self.rosemary_ref.is_empty() {
            out.push(format!("rosemary_ref = {}", quote(&self.rosemary_ref)));
        }
        if !self.rosemary_src.is_empty() {
            out.push(format!("rosemary_src = {}", quote(&self.rosemary_src)));
        }
        if !self.rosemary_repo.is_empty() {
            out.push(format!("rosemary_repo = {}", quote(&self.rosemary_repo)));
        }
        if !self.custom_rosemary.is_empty() {
            out.push(format!(
                "custom_rosemary = {}",
                quote(&self.custom_rosemary)
            ));
        }
        if self.no_launch {
            out.push("no_launch = true".to_string());
        }
        if self.no_base {
            out.push("no_base = true".to_string());
        }
        if self.no_shortcuts {
            out.push("no_shortcuts = true".to_string());
        }
        if self.keep_temp {
            out.push("keep_temp = true".to_string());
        }
        if self.assume_yes {
            out.push("assume_yes = true".to_string());
        }
        out.push(String::new());
        out
    }
}

fn quote(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\\\""))
}

/// FilePath is the config file location for an install directory.
pub fn file_path(install_dir: &str) -> String {
    join_path(install_dir, &["config.toml"])
}

/// SaveFile writes the settings as a config file. The generated file
/// always documents the precedence: defaults < file < env < flags.
pub fn save_file(install_dir: &str, file: &File) -> Result<()> {
    let body = file.lines().join("\n");
    let path = file_path(install_dir);
    std::fs::write(&path, body).with_context(|| format!("write {path}"))?;
    Ok(())
}

/// DefaultFilePath resolves where the config file lives for this
/// invocation. RUNT_DIR selects
/// the install directory; otherwise the default install directory
/// ($XDG_DATA_HOME/runt) is used.
pub fn default_file_path() -> String {
    let dir = first_env(&["RUNT_DIR"]);
    if !dir.is_empty() {
        return file_path(&dir);
    }
    if let Some(home) = home_dir() {
        let data_home = env_or_keys(&["XDG_DATA_HOME"], &join_path(&home, &[".local", "share"]));
        return file_path(&join_path(&data_home, &["runt"]));
    }
    file_path("")
}

/// LoadFile reads the config file for this invocation. A missing file is
/// not an error; it simply means no file-level settings exist.
pub fn load_file() -> Result<File> {
    let path = default_file_path();
    match std::fs::metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(File::default()),
        Err(e) => Err(e.into()),
        Ok(_) => parse_file(Path::new(&path)),
    }
}

/// FileFrom captures the settings a user can change in the TUI into a
/// File. Values that match the pinned defaults are omitted so the file
/// stays small.
pub fn file_from(c: &Config) -> File {
    let mut f = File::default();
    if c.roblox_version_explicit && !c.roblox_version.is_empty() {
        f.roblox_version = c.roblox_version.clone();
    }
    if c.rosemary_ref != DEFAULT_ROSEMARY_REF {
        f.rosemary_ref = c.rosemary_ref.clone();
    }
    if c.no_launch {
        f.no_launch = true;
    }
    if c.no_base {
        f.no_base = true;
    }
    if c.no_shortcuts {
        f.no_shortcuts = true;
    }
    if !c.executors.is_empty() {
        f.executors = c.executors.clone();
    }
    f.install_dir = c.install_dir.clone();
    f
}

/// file_or returns the file value when set, else the default.
fn file_or(file_value: &str, fallback: &str) -> String {
    if !file_value.is_empty() {
        file_value.to_string()
    } else {
        fallback.to_string()
    }
}

/// unquote strips a single or double pair of quotes from a TOML value.
fn unquote(value: &str) -> String {
    if value.len() >= 2 {
        let first = value.as_bytes()[0];
        let last = value.as_bytes()[value.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            // Both quotes are ASCII, so byte-slicing at 1 and len-1 is on
            // char boundaries.
            return value[1..value.len() - 1].to_string();
        }
    }
    value.to_string()
}

/// splitList splits a comma-separated list setting.
fn split_list(value: &str) -> Vec<String> {
    if value.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for part in value.split(',') {
        let part = part.trim();
        if !part.is_empty() {
            out.push(part.to_string());
        }
    }
    out
}

/// parseBool accepts the TOML boolean spellings (plus Go's strconv forms).
fn parse_bool(value: &str) -> Result<bool> {
    match value.to_lowercase().as_str() {
        "true" => return Ok(true),
        "false" => return Ok(false),
        _ => {}
    }
    match value {
        "1" | "t" | "T" => Ok(true),
        "0" | "f" | "F" => Ok(false),
        _ => bail!("expected true or false, got {value:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};

    // Environment-mutating tests must not run concurrently: process env
    // is global. Every test that reads env via from_env* holds this lock.
    static ENV_LOCK: Mutex<()> = Mutex::new(());
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    const RUNT_KEYS: &[&str] = &[
        "APPIMAGE",
        "RUNT_DIR",
        "RUNT_ROSEMARY_VERSION",
        "ROSEMARY_VERSION",
        "RUNT_ROSEMARY_REPO",
        "RUNT_ROSEMARY_REF",
        "RUNT_ROSEMARY_SRC",
        "RUNT_ROBLOX_VERSION",
        "ROBLOX_VERSION",
        "RUNT_ROBLOX_URL",
        "ROBLOX_URL",
        "RUNT_ROBLOX_SHA256",
        "ROBLOX_SHA256",
        "RUNT_ROSEMARY_APPIMAGE_URL",
        "ROSEMARY_APPIMAGE_URL",
        "RUNT_ROSEMARY_APPIMAGE_SHA256",
        "ROSEMARY_APPIMAGE_SHA256",
        "RUNT_OPIUMWARE_DYLIB_URL",
        "DYLIB_URL",
        "RUNT_OPIUMWARE_DYLIB_SHA256",
        "DYLIB_SHA256",
        "RUNT_OPIUMWARE_RESOURCES_URL",
        "RESOURCES_URL",
        "RUNT_OPIUMWARE_RESOURCES_SHA256",
        "RESOURCES_SHA256",
        "RUNT_OPIUMWARE_UI_URL",
        "UI_URL",
        "RUNT_OPIUMWARE_UI_SHA256",
        "UI_SHA256",
        "RUNT_OPIUMWARE_SCRIPT_URL",
        "RUNT_ROSEMARY",
        "RUNT_NO_LAUNCH",
        "RUNT_NO_BASE",
        "RUNT_NO_SHORTCUTS",
        "RUNT_KEEP_TEMP",
        "RUNT_ASSUME_YES",
        "RUNT_EXECUTORS",
    ];

    /// Set an env var for a test. SAFETY: env-mutating tests hold
    /// `ENV_LOCK` (see above), serializing all env access.
    fn set_env(key: &str, value: impl AsRef<std::ffi::OsStr>) {
        // SAFETY: serialized by ENV_LOCK in every caller.
        unsafe { std::env::set_var(key, value) }
    }

    /// Remove an env var for a test. SAFETY: see `set_env`.
    fn remove_env(key: &str) {
        // SAFETY: serialized by ENV_LOCK in every caller.
        unsafe { std::env::remove_var(key) }
    }

    /// Snapshot the listed vars, clear them, and restore them on drop.
    struct EnvGuard {
        saved: Vec<(String, Option<String>)>,
    }

    impl EnvGuard {
        fn cleared(keys: &[&str]) -> Self {
            let saved = keys
                .iter()
                .map(|k| ((*k).to_string(), std::env::var(k).ok()))
                .collect::<Vec<_>>();
            for key in keys {
                remove_env(key);
            }
            EnvGuard { saved }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for (key, value) in &self.saved {
                match value {
                    Some(value) => set_env(key, value),
                    None => remove_env(key),
                }
            }
        }
    }

    fn env_lock() -> std::sync::MutexGuard<'static, ()> {
        match ENV_LOCK.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("runt-config-test-{tag}-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn write_config(body: &str) -> PathBuf {
        let dir = temp_dir("parse");
        let path = dir.join("config.toml");
        std::fs::write(&path, body).expect("write temp config");
        path
    }

    /// Point the config-file lookup at an empty temp dir (no file), as
    /// Go's tests effectively did with a clean environment.
    fn point_at_empty_dir() -> PathBuf {
        let dir = temp_dir("empty");
        set_env("RUNT_DIR", &dir);
        dir
    }

    #[test]
    fn test_set_install_dir() {
        let mut c = Config::default();
        c.set_install_dir("/tmp/runt-test");
        assert_eq!(c.install_dir, "/tmp/runt-test");
        assert_eq!(c.prefix_dir, "/tmp/runt-test/prefix");
        assert_eq!(c.apps_dir, "/tmp/runt-test/prefix/root/Applications");
        assert_eq!(c.bin_dir, "/tmp/runt-test/bin");
    }

    #[test]
    fn test_appimage_path() {
        let _lock = env_lock();
        let _guard = EnvGuard::cleared(RUNT_KEYS);
        assert_eq!(appimage_path(), None);
        set_env("APPIMAGE", "/tmp/Runt.AppImage");
        assert_eq!(appimage_path().as_deref(), Some("/tmp/Runt.AppImage"));
        set_env("APPIMAGE", "  ");
        assert_eq!(appimage_path(), None);
    }

    #[test]
    fn test_executor_prefixes_are_separate() {
        let mut c = Config::default();
        c.set_install_dir("/tmp/runt-test");
        assert_eq!(c.prefix_for("vanilla"), c.prefix_dir);
        assert_eq!(c.prefix_for(""), c.prefix_dir);
        assert_ne!(c.prefix_for("opiumware"), c.prefix_for("vanilla"));
        assert_eq!(
            c.prefix_for("opiumware"),
            join_path(&c.prefixes_dir, &["opiumware"])
        );
        assert_eq!(c.cache_dir, join_path(&c.install_dir, &["cache"]));
    }

    #[test]
    fn test_set_rosemary_version() {
        let mut c = Config {
            rosemary_version: DEFAULT_ROSEMARY_VERSION.to_string(),
            ..Config::default()
        };
        c.set_rosemary_version("0.6.0");
        assert_eq!(c.rosemary_version, "0.6.0");
        assert!(!c.rosemary_app_image_url.is_empty(), "AppImage URL rebuilt");
        assert!(
            c.rosemary_app_image_sha.is_empty(),
            "non-default version kept a default checksum: {:?}",
            c.rosemary_app_image_sha
        );

        let mut c = Config {
            rosemary_app_image_url_explicit: true,
            rosemary_app_image_url: "https://example.invalid/rosemary.AppImage".to_string(),
            rosemary_app_image_sha_explicit: true,
            rosemary_app_image_sha: "abc123".to_string(),
            ..Config::default()
        };
        c.set_rosemary_version("0.6.0");
        assert_eq!(
            c.rosemary_app_image_url,
            "https://example.invalid/rosemary.AppImage"
        );
        assert_eq!(c.rosemary_app_image_sha, "abc123");
    }

    #[test]
    fn test_rosemary_ref_default_and_override() {
        let _lock = env_lock();
        let _guard = EnvGuard::cleared(RUNT_KEYS);
        point_at_empty_dir();

        set_env("RUNT_ROSEMARY_REF", "");
        let cfg = Config::from_env().expect("from_env");
        assert_eq!(cfg.rosemary_ref, DEFAULT_ROSEMARY_REF);

        set_env("RUNT_ROSEMARY_REF", "main");
        let cfg = Config::from_env().expect("from_env");
        assert_eq!(cfg.rosemary_ref, "main");
    }

    #[test]
    fn test_roblox_defaults_to_pinned_executor_build() {
        let _lock = env_lock();
        let _guard = EnvGuard::cleared(RUNT_KEYS);
        point_at_empty_dir();
        set_env("RUNT_ROBLOX_VERSION", "");

        let mut cfg = Config::from_env().expect("from_env");
        assert_eq!(cfg.roblox_version, DEFAULT_ROBLOX_VERSION);
        assert_eq!(cfg.roblox_sha, DEFAULT_ROBLOX_SHA256);

        cfg.set_roblox_version("latest");
        assert!(cfg.roblox_sha.is_empty(), "latest kept a pinned checksum");

        cfg.set_roblox_version(DEFAULT_ROBLOX_VERSION);
        assert_eq!(cfg.roblox_sha, DEFAULT_ROBLOX_SHA256);
    }

    #[test]
    fn test_explicit_empty_checksum_disables_verification() {
        let _lock = env_lock();
        let _guard = EnvGuard::cleared(RUNT_KEYS);
        point_at_empty_dir();
        set_env("RUNT_OPIUMWARE_DYLIB_SHA256", "");
        set_env("RUNT_ROSEMARY_APPIMAGE_SHA256", "");
        let cfg = Config::from_env().expect("from_env");
        assert!(cfg.dylib_sha.is_empty(), "DylibSHA = {:?}", cfg.dylib_sha);
        assert!(cfg.rosemary_app_image_sha.is_empty());
        assert!(cfg.rosemary_app_image_sha_explicit);
    }

    #[test]
    fn test_parse_file() {
        let path = write_config(
            r#"
# a comment
install_dir = "/tmp/runt"
executors = "opiumware, vanilla"
roblox_version = "version-deadbeef"
no_launch = true
no_shortcuts = true
no_base = false
keep_temp = true
assume_yes = true
rosemary_ref = "abc123"
custom_rosemary = "/opt/rosemary"
"#,
        );
        let f = parse_file(&path).expect("parseFile");
        assert_eq!(f.install_dir, "/tmp/runt");
        assert_eq!(
            f.executors,
            vec!["opiumware".to_string(), "vanilla".to_string()]
        );
        assert_eq!(f.roblox_version, "version-deadbeef");
        assert!(f.no_launch && f.no_shortcuts && f.keep_temp && f.assume_yes);
        assert!(!f.no_base);
        assert_eq!(f.rosemary_ref, "abc123");
        assert_eq!(f.custom_rosemary, "/opt/rosemary");
    }

    #[test]
    fn test_parse_file_rejects_unknown_key() {
        let path = write_config("wat = true\n");
        assert!(
            parse_file(&path).is_err(),
            "expected error for unknown setting"
        );
    }

    #[test]
    fn test_parse_file_rejects_missing_value() {
        let path = write_config("install_dir\n");
        assert!(
            parse_file(&path).is_err(),
            "expected an error for a key without a value"
        );
    }

    #[test]
    fn test_parse_file_accepts_semicolon_comments() {
        let path = write_config("; comment\ninstall_dir = \"/tmp/x\"\n");
        let f = parse_file(&path).expect("parseFile");
        assert_eq!(f.install_dir, "/tmp/x");
    }

    #[test]
    fn test_parse_file_accepts_bare_booleans() {
        let path = write_config("no_launch = false\n");
        let f = parse_file(&path).expect("parseFile");
        assert!(!f.no_launch);
    }

    #[test]
    fn test_parse_file_double_quotes() {
        let path = write_config(r#"install_dir = "~/custom""#);
        let f = parse_file(&path).expect("parseFile");
        assert_eq!(f.install_dir, "~/custom");
    }

    #[test]
    fn test_default_with_file_layering() {
        let _lock = env_lock();
        let _guard = EnvGuard::cleared(RUNT_KEYS);
        let file = File {
            executors: vec!["opiumware".to_string()],
            roblox_version: "version-file".to_string(),
            no_launch: true,
            no_shortcuts: true,
            ..File::default()
        };
        let cfg = Config::from_env_with_file(&file).expect("from_env_with_file");
        assert_eq!(cfg.roblox_version, "version-file");
        assert!(cfg.roblox_version_explicit);
        assert!(
            cfg.roblox_sha.is_empty(),
            "RobloxSHA = {:?}, want empty for a non-pinned version",
            cfg.roblox_sha
        );
        assert_eq!(cfg.executors, vec!["opiumware".to_string()]);
        assert!(cfg.no_launch && cfg.no_shortcuts);
    }

    #[test]
    fn test_default_with_file_pinned_version_keeps_checksum() {
        let _lock = env_lock();
        let _guard = EnvGuard::cleared(RUNT_KEYS);
        let file = File {
            roblox_version: DEFAULT_ROBLOX_VERSION.to_string(),
            ..File::default()
        };
        let cfg = Config::from_env_with_file(&file).expect("from_env_with_file");
        assert_eq!(cfg.roblox_sha, DEFAULT_ROBLOX_SHA256);
    }

    #[test]
    fn test_default_with_file_env_overrides_file() {
        let _lock = env_lock();
        let _guard = EnvGuard::cleared(RUNT_KEYS);
        set_env("RUNT_ROBLOX_VERSION", "version-env");
        let file = File {
            roblox_version: "version-file".to_string(),
            ..File::default()
        };
        let cfg = Config::from_env_with_file(&file).expect("from_env_with_file");
        assert_eq!(cfg.roblox_version, "version-env");
    }

    #[test]
    fn test_default_with_file_install_dir() {
        let _lock = env_lock();
        let _guard = EnvGuard::cleared(RUNT_KEYS);
        let file = File {
            install_dir: "/tmp/runt-file".to_string(),
            ..File::default()
        };
        let cfg = Config::from_env_with_file(&file).expect("from_env_with_file");
        assert_eq!(cfg.install_dir, "/tmp/runt-file");
    }

    #[test]
    fn test_default_with_file_rosemary_ref() {
        let _lock = env_lock();
        let _guard = EnvGuard::cleared(RUNT_KEYS);
        let file = File {
            rosemary_ref: "ref-from-file".to_string(),
            ..File::default()
        };
        let cfg = Config::from_env_with_file(&file).expect("from_env_with_file");
        assert_eq!(cfg.rosemary_ref, "ref-from-file");
    }

    #[test]
    fn test_default_with_file_rosemary_ref_env_wins() {
        let _lock = env_lock();
        let _guard = EnvGuard::cleared(RUNT_KEYS);
        set_env("RUNT_ROSEMARY_REF", "ref-from-env");
        let file = File {
            rosemary_ref: "ref-from-file".to_string(),
            ..File::default()
        };
        let cfg = Config::from_env_with_file(&file).expect("from_env_with_file");
        assert_eq!(cfg.rosemary_ref, "ref-from-env");
    }

    #[test]
    fn test_env_boolean_flags() {
        let _lock = env_lock();
        let _guard = EnvGuard::cleared(RUNT_KEYS);
        point_at_empty_dir();
        set_env("RUNT_NO_LAUNCH", "1");
        set_env("RUNT_NO_SHORTCUTS", "1");
        let cfg = Config::from_env().expect("from_env");
        assert!(cfg.no_launch);
        assert!(cfg.no_shortcuts);
    }

    #[test]
    fn test_env_boolean_flags_disabled() {
        let _lock = env_lock();
        let _guard = EnvGuard::cleared(RUNT_KEYS);
        point_at_empty_dir();
        set_env("RUNT_NO_LAUNCH", "0");
        set_env("RUNT_NO_BASE", "1");
        let cfg = Config::from_env().expect("from_env");
        assert!(!cfg.no_launch);
        assert!(cfg.no_base);
    }

    #[test]
    fn test_env_boolean_flags_override_file() {
        let _lock = env_lock();
        let _guard = EnvGuard::cleared(RUNT_KEYS);
        set_env("RUNT_NO_LAUNCH", "1");
        let file = File {
            no_launch: false,
            ..File::default()
        };
        let cfg = Config::from_env_with_file(&file).expect("from_env_with_file");
        assert!(cfg.no_launch, "RUNT_NO_LAUNCH=1 should override the file");
    }

    #[test]
    fn test_env_executors() {
        let _lock = env_lock();
        let _guard = EnvGuard::cleared(RUNT_KEYS);
        point_at_empty_dir();
        set_env("RUNT_EXECUTORS", "opiumware, vanilla");
        let cfg = Config::from_env().expect("from_env");
        assert_eq!(
            cfg.executors,
            vec!["opiumware".to_string(), "vanilla".to_string()]
        );
    }

    #[test]
    fn test_env_executors_override_file() {
        let _lock = env_lock();
        let _guard = EnvGuard::cleared(RUNT_KEYS);
        set_env("RUNT_EXECUTORS", "vanilla");
        let file = File {
            executors: vec!["opiumware".to_string()],
            ..File::default()
        };
        let cfg = Config::from_env_with_file(&file).expect("from_env_with_file");
        assert_eq!(cfg.executors, vec!["vanilla".to_string()]);
    }

    #[test]
    fn test_save_file_round_trip() {
        let dir = temp_dir("save");
        let dir_str = dir.to_str().expect("utf8 dir");
        let f = File {
            install_dir: "/tmp/runt-custom".to_string(),
            executors: vec!["opiumware".to_string(), "vanilla".to_string()],
            roblox_version: "version-abc".to_string(),
            no_launch: true,
            ..File::default()
        };
        save_file(dir_str, &f).expect("SaveFile");
        let loaded = parse_file(Path::new(&file_path(dir_str))).expect("ParseFile");
        assert_eq!(loaded.install_dir, f.install_dir);
        assert_eq!(loaded.executors.len(), 2);
        assert_eq!(loaded.executors[0], "opiumware");
        assert_eq!(loaded.roblox_version, f.roblox_version);
        assert!(loaded.no_launch);
    }

    #[test]
    fn test_file_from() {
        let mut cfg = Config::default();
        cfg.set_install_dir(&temp_dir("from").to_string_lossy());
        cfg.roblox_version = "version-custom".to_string();
        cfg.roblox_version_explicit = true;
        cfg.no_launch = true;
        cfg.executors = vec!["opiumware".to_string()];

        let f = file_from(&cfg);
        assert_eq!(f.install_dir, cfg.install_dir);
        assert_eq!(f.roblox_version, cfg.roblox_version);
        assert!(f.no_launch);
        assert_eq!(f.executors, vec!["opiumware".to_string()]);
    }

    #[test]
    fn test_load_file_missing() {
        let _lock = env_lock();
        let _guard = EnvGuard::cleared(RUNT_KEYS);
        point_at_empty_dir();
        let f = load_file().expect("LoadFile with no file");
        assert!(f.install_dir.is_empty());
        assert!(f.executors.is_empty());
    }

    #[test]
    fn test_load_file_reads_runt_dir() {
        let _lock = env_lock();
        let _guard = EnvGuard::cleared(RUNT_KEYS);
        let dir = temp_dir("load");
        set_env("RUNT_DIR", &dir);
        save_file(
            dir.to_str().expect("utf8 dir"),
            &File {
                install_dir: "/tmp/runt-load".to_string(),
                ..File::default()
            },
        )
        .expect("SaveFile");
        let f = load_file().expect("LoadFile");
        assert_eq!(f.install_dir, "/tmp/runt-load");
    }

    #[test]
    fn test_default_with_bad_file() {
        let _lock = env_lock();
        let _guard = EnvGuard::cleared(RUNT_KEYS);
        let dir = temp_dir("bad");
        set_env("RUNT_DIR", &dir);
        std::fs::write(dir.join("config.toml"), "bogus = true\n").expect("write bad config");
        assert!(
            Config::from_env().is_err(),
            "expected an error for an unknown setting"
        );
    }
}
