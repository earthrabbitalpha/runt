// SPDX-License-Identifier: GPL-3.0-or-later
//! Orchestrate a complete Runt install: Rosemary, the Roblox client and one
//! or more executor payloads.

use anyhow::Context as _;
use anyhow::{anyhow, bail, Result};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Perform an install with the given configuration.
///
/// Vanilla Roblox lives in the base prefix; every other executor gets its own
/// prefix under `prefixes_dir`. That lets Opiumware coexist with vanilla even
/// though its UI expects `/Applications/Roblox.app`, and lets each executor
/// use the Roblox client its payload targets.
pub fn run(cfg: &crate::config::Config, u: &dyn crate::ui::Ui) -> Result<()> {
    // `resolve_rosemary` may flag the config for a build, mirroring the Go
    // code's mutation through its config pointer.
    let mut owned_cfg = cfg.clone();
    let cfg: &crate::config::Config = &owned_cfg;

    let chosen = crate::executor::select(&cfg.executors)?;
    let needs_patched = chosen.iter().any(|e| e.needs_patched_rosemary());

    preflight(cfg)?;

    let temp_path = make_temp_dir(&cfg.install_dir, ".tmp.")?;
    let temp = temp_path.to_string_lossy().into_owned();
    let _temp_guard = TempCleanup {
        path: temp_path.clone(),
        keep: cfg.keep_temp,
        u,
    };

    let (rosemary_path, rosemary_patched) =
        resolve_rosemary(&mut owned_cfg, &temp, u, needs_patched)?;
    let cfg: &crate::config::Config = &owned_cfg;

    u.info(&format!("Rosemary: {}", rosemary_version(&rosemary_path)));

    let all = crate::executor::all();
    migrate_legacy_prefix(cfg, &all, u);

    // The vanilla prefix is always installed: it is the pristine base every
    // executor copies from and the target of `runt-roblox-vanilla`.
    ensure_prefix(cfg, &rosemary_path, &cfg.prefix_dir, u)?;
    u.section("Cleaning up previous runs");
    {
        let prefix = cfg.prefix_dir.clone();
        do_step(u, "Stopping processes in the vanilla prefix", || {
            crate::proc::kill_prefix(&prefix);
            Ok(())
        })?;
    }

    // Vanilla tracks the live production client; executors stay on the pinned
    // build their payload supports.
    let mut vanilla_cfg = crate::roblox::vanilla_config(cfg);
    let base_version = crate::roblox::resolve_version(&mut vanilla_cfg, u)?;
    u.section("Installing vanilla Roblox");
    u.info(&format!(
        "Roblox: {}; macOS client, roughly 150 MB",
        display_version(&base_version)
    ));
    do_step(u, "Downloading and unpacking Roblox", || {
        crate::roblox::install(&vanilla_cfg, &temp, &base_version, &cfg.apps_dir)
    })?;

    let mut base_ctx = crate::executor::Context {
        cfg: &vanilla_cfg,
        ui: u,
        temp: temp.clone(),
        rosemary: rosemary_path.clone(),
        rosemary_patched,
        roblox_version: base_version.upload.clone(),
        prefix_dir: cfg.prefix_dir.clone(),
        apps_dir: cfg.apps_dir.clone(),
        guest_home: guest_home_for(&cfg.prefix_dir),
        opiumware_lib_override: None,
    };
    // The base prefix is vanilla-only. Remove stale executor bundles left by
    // a pre-per-executor install when that executor already has its own
    // prefix.
    cleanup_base_prefix(cfg, u);

    let mut specs: Vec<crate::launcher::Spec> = Vec::new();
    append_unique_specs(&mut specs, vec![vanilla_spec(cfg)]);

    for e in &chosen {
        if e.id() == "vanilla" {
            e.install(&mut base_ctx)
                .with_context(|| format!("install {}", e.name()))?;
            append_unique_specs(&mut specs, e.launchers(&base_ctx));
            continue;
        }

        let prefix = cfg.prefix_for(e.id());
        let apps = apps_dir_for(&prefix);
        let home = guest_home_for(&prefix);
        u.section(&format!("Installing {}", e.name()));
        ensure_prefix(cfg, &rosemary_path, &prefix, u)?;
        do_step(
            u,
            &format!("Stopping processes in the {} prefix", e.name()),
            || {
                crate::proc::kill_prefix(&prefix);
                Ok(())
            },
        )?;

        let (exec_cfg, version) = executor_version(cfg, u)?;
        u.info(&format!("Roblox: {}", display_version(&version)));
        do_step(
            u,
            &format!("Downloading and unpacking Roblox for {}", e.name()),
            || crate::roblox::install(&exec_cfg, &temp, &version, &apps),
        )?;

        let mut ec = crate::executor::Context {
            cfg: &exec_cfg,
            ui: u,
            temp: temp.clone(),
            rosemary: rosemary_path.clone(),
            rosemary_patched,
            roblox_version: version.upload.clone(),
            prefix_dir: prefix.clone(),
            apps_dir: apps.clone(),
            guest_home: home.clone(),
            opiumware_lib_override: None,
        };
        e.install(&mut ec)
            .with_context(|| format!("install {}", e.name()))?;
        append_unique_specs(&mut specs, e.launchers(&ec));
    }

    u.section("Creating launchers");
    do_step(u, "Writing launcher scripts", || {
        for spec in &specs {
            crate::launcher::write(cfg, spec, &rosemary_path)?;
        }
        Ok(())
    })?;
    if !cfg.no_shortcuts {
        crate::launcher::shortcuts(cfg, &specs, u)?;
        u.success("Created PATH links and desktop entries");
    }

    print_summary(cfg, u, &specs, rosemary_patched);
    launch_app(cfg, u, &chosen, rosemary_patched);
    Ok(())
}

/// Install or reinstall a single instance into its own prefix.
///
/// This is the per-instance counterpart of [`run`]: it resolves
/// Rosemary for the instance's executor, creates the prefix, installs
/// Roblox (the version `cfg` asks for — an explicit version wins, and
/// any version pin is applied by the caller through `cfg`, never
/// loaded here), installs the executor payload unless the instance
/// is vanilla, then writes the instance's launchers and shortcuts.
///
/// Launcher names follow the instance: the Roblox spec is
/// `runt-<id>` and the UI spec `runt-<id>-ui`, except for the two
/// default instances, which keep their canonical names
/// (`runt-roblox-vanilla`, `runt-roblox`, `runt-ui`) so the registry
/// targets in `launch` still find them. The separate vanilla base
/// launcher is only written for the default vanilla instance.
pub fn install_instance(
    cfg: &crate::config::Config,
    instance: &crate::instances::Instance,
    u: &dyn crate::ui::Ui,
) -> Result<()> {
    let executor = crate::executor::get(&instance.executor).ok_or_else(|| {
        anyhow!(
            "unknown executor {:?} (available: [{}])",
            instance.executor,
            crate::executor::ids().join(" ")
        )
    })?;
    let needs_patched = executor.needs_patched_rosemary();

    let mut owned_cfg = cfg.clone();
    preflight(&owned_cfg)?;

    let temp_path = make_temp_dir(&owned_cfg.install_dir, ".tmp.")?;
    let temp = temp_path.to_string_lossy().into_owned();
    let _temp_guard = TempCleanup {
        path: temp_path.clone(),
        keep: owned_cfg.keep_temp,
        u,
    };

    let (rosemary_path, rosemary_patched) =
        resolve_rosemary(&mut owned_cfg, &temp, u, needs_patched)?;
    let cfg: &crate::config::Config = &owned_cfg;

    u.info(&format!("Rosemary: {}", rosemary_version(&rosemary_path)));

    let prefix = instance.prefix_dir.clone();
    let apps = crate::config::apps_dir_for(&prefix);
    let home = crate::config::guest_home_for(&prefix);
    u.section(&format!("Installing {}", instance.name));
    ensure_prefix(cfg, &rosemary_path, &prefix, u)?;
    do_step(
        u,
        &format!("Stopping processes in the {} prefix", instance.name),
        || {
            crate::proc::kill_prefix(&prefix);
            Ok(())
        },
    )?;

    // Vanilla instances track the live client unless an explicit
    // version was requested; executor instances use the configured
    // (pinned-by-default) build. `executor_version` clones `cfg`, so
    // version resolution never mutates the caller's config.
    let (exec_cfg, version) = if executor.id() == "vanilla" {
        let mut vanilla_cfg = crate::roblox::vanilla_config(cfg);
        let version = crate::roblox::resolve_version(&mut vanilla_cfg, u)?;
        (vanilla_cfg, version)
    } else {
        executor_version(cfg, u)?
    };
    u.info(&format!("Roblox: {}", display_version(&version)));
    do_step(
        u,
        &format!("Downloading and unpacking Roblox for {}", instance.name),
        || crate::roblox::install(&exec_cfg, &temp, &version, &apps),
    )?;

    let mut ec = crate::executor::Context {
        cfg: &exec_cfg,
        ui: u,
        temp: temp.clone(),
        rosemary: rosemary_path.clone(),
        rosemary_patched,
        roblox_version: version.upload.clone(),
        prefix_dir: prefix.clone(),
        apps_dir: apps.clone(),
        guest_home: home.clone(),
        opiumware_lib_override: instance.opiumware_lib.clone(),
    };
    if executor.id() != "vanilla" {
        executor
            .install(&mut ec)
            .with_context(|| format!("install {}", executor.name()))?;
    }

    let mut specs = customize_instance_specs(instance, executor.launchers(&ec));
    if instance.id == "vanilla" {
        // The canonical base vanilla launcher belongs to the default
        // instance only; custom instances already carry their own
        // `runt-<id>` Roblox spec.
        append_unique_specs(&mut specs, vec![vanilla_spec(cfg)]);
    }

    u.section("Creating launchers");
    do_step(u, "Writing launcher scripts", || {
        for spec in &specs {
            crate::launcher::write(cfg, spec, &rosemary_path)?;
        }
        Ok(())
    })?;
    if !cfg.no_shortcuts {
        crate::launcher::shortcuts(cfg, &specs, u)?;
        u.success("Created PATH links and desktop entries");
    }
    Ok(())
}

/// Retarget an executor's launcher specs at one instance: prefix and
/// desktop names come from the instance, the bundle stays whatever
/// the executor declared.
fn customize_instance_specs(
    instance: &crate::instances::Instance,
    specs: Vec<crate::launcher::Spec>,
) -> Vec<crate::launcher::Spec> {
    specs
        .into_iter()
        .map(|mut spec| {
            spec.prefix = instance.prefix_dir.clone();
            match spec.mode {
                crate::launcher::Mode::Ui => {
                    spec.name = if instance.id == "opiumware" {
                        "runt-ui".to_string()
                    } else {
                        format!("runt-{}-ui", instance.id)
                    };
                    spec.desktop_name = format!("Roblox ({}) UI", instance.name);
                }
                crate::launcher::Mode::Roblox => {
                    spec.name = match instance.id.as_str() {
                        "vanilla" => "runt-roblox-vanilla".to_string(),
                        "opiumware" => "runt-roblox".to_string(),
                        _ => format!("runt-{}", instance.id),
                    };
                    spec.desktop_name = format!("Roblox ({})", instance.name);
                }
            }
            spec
        })
        .collect()
}

/// Resolve the Roblox client for one executor from a clone of the base
/// config, so resolving it (which may clear an unpinned checksum) does
/// not mutate the caller's config. An explicitly requested version is
/// honoured by `roblox::resolve_version`.
fn executor_version(
    cfg: &crate::config::Config,
    u: &dyn crate::ui::Ui,
) -> Result<(crate::config::Config, crate::roblox::Version)> {
    let mut exec_cfg = cfg.clone();
    let version = crate::roblox::resolve_version(&mut exec_cfg, u)?;
    Ok((exec_cfg, version))
}

/// Move a pre-per-executor install into its executor prefix. The old layout
/// kept `/Applications/Roblox.app` and the executor UI in one prefix; the new
/// layout needs that prefix for the executor, and a fresh one for vanilla.
fn migrate_legacy_prefix(
    cfg: &crate::config::Config,
    all: &[&'static dyn crate::executor::Executor],
    u: &dyn crate::ui::Ui,
) {
    let base_apps = Path::new(&cfg.prefix_dir).join("root/Applications");
    if !base_apps.exists() {
        return;
    }
    crate::proc::kill_prefix(&cfg.prefix_dir);
    for e in all {
        if e.id() == "vanilla" {
            continue;
        }
        let ctx = discovery_context(cfg, u);
        let specs = e.launchers(&ctx);
        if specs.is_empty() {
            continue;
        }
        let mut marker: &str = "";
        for spec in &specs {
            if spec.mode == crate::launcher::Mode::Ui && !spec.bundle.is_empty() {
                marker = &spec.bundle;
                break;
            }
        }
        if marker.is_empty() {
            continue;
        }
        if !Path::new(&cfg.apps_dir).join(marker).exists() {
            continue;
        }
        let dest = cfg.prefix_for(e.id());
        if Path::new(&dest).join("root/Applications").exists() {
            continue;
        }
        if let Err(err) = std::fs::create_dir_all(&cfg.prefixes_dir) {
            u.warn(&format!("Could not create {}: {}", cfg.prefixes_dir, err));
            return;
        }
        if let Err(err) = std::fs::rename(&cfg.prefix_dir, &dest) {
            u.warn(&format!(
                "Could not move the legacy prefix to {dest}: {err}"
            ));
            return;
        }
        let moved_ctx = crate::executor::Context {
            cfg,
            ui: u,
            temp: String::new(),
            rosemary: String::new(),
            rosemary_patched: false,
            roblox_version: String::new(),
            prefix_dir: dest.clone(),
            apps_dir: apps_dir_for(&dest),
            guest_home: guest_home_for(&dest),
            opiumware_lib_override: None,
        };
        let moved_specs = e.launchers(&moved_ctx);
        crate::launcher::remove_shortcuts(cfg, &moved_specs);
        for spec in &moved_specs {
            let _ = std::fs::remove_file(Path::new(&cfg.bin_dir).join(&spec.name));
        }
        u.info(&format!(
            "Moved the legacy {} install to its own prefix.",
            e.name()
        ));
        return;
    }
}

fn cleanup_base_prefix(cfg: &crate::config::Config, u: &dyn crate::ui::Ui) {
    for e in crate::executor::all() {
        if e.id() == "vanilla" {
            continue;
        }
        if !Path::new(&cfg.prefix_for(e.id())).exists() {
            continue;
        }
        let ctx = discovery_context(cfg, u);
        for spec in e.launchers(&ctx) {
            if !spec.bundle.is_empty() {
                let _ = std::fs::remove_dir_all(Path::new(&cfg.apps_dir).join(&spec.bundle));
            }
        }
    }
}

fn preflight(cfg: &crate::config::Config) -> Result<()> {
    if cfg!(not(target_os = "linux")) {
        bail!("Runt targets Linux; this host is {}", std::env::consts::OS);
    }
    std::fs::create_dir_all(&cfg.install_dir)
        .map_err(|e| anyhow!("create install directory: {e}"))?;
    std::fs::write(cfg.marker_file(), "runt\n")
        .map_err(|e| anyhow!("write install marker: {e}"))?;
    if std::env::consts::ARCH != "x86_64"
        && cfg.custom_rosemary.is_empty()
        && !cfg.build_rosemary
        && !patched_exists(cfg)
        && look_path("rosemary").is_none()
    {
        bail!(
            "prebuilt Rosemary releases are x86-64 only and this host is {}.\n\
Build a patched Rosemary for this architecture first:\n\n    \
runt rosemary build\n\nor pass an existing binary with --rosemary PATH",
            std::env::consts::ARCH
        );
    }
    Ok(())
}

fn resolve_rosemary(
    cfg: &mut crate::config::Config,
    temp: &str,
    u: &dyn crate::ui::Ui,
    needs_patched: bool,
) -> Result<(String, bool)> {
    // Build explicitly when asked.
    if cfg.build_rosemary {
        let path = crate::rosemary::build(cfg, u)?;
        return Ok((path, true));
    }

    // An explicit path always wins.
    if !cfg.custom_rosemary.is_empty() {
        let resolved = crate::rosemary::resolve(cfg, temp, u)?;
        return Ok((resolved.path, resolved.patched));
    }

    if needs_patched {
        if cfg.update_rosemary && !cfg.allow_stock_rosemary {
            bail!(
                "--update-rosemary selects stock Rosemary, which the selected executor cannot use.\n\
Run 'runt rosemary build' instead, or pass --allow-stock-rosemary to proceed anyway"
            );
        }
        if !patched_exists(cfg) {
            let can_build_result = crate::rosemary::can_build();
            let can_build = can_build_result.is_ok();
            let mut build = false;
            if can_build && cfg.assume_yes {
                build = true;
            } else if can_build && cfg.interactive {
                build = u.confirm("No patched Rosemary found. Build one from source now?");
            }
            if build {
                cfg.build_rosemary = true;
                let path = crate::rosemary::build(cfg, u)?;
                return Ok((path, true));
            }
            if !cfg.allow_stock_rosemary {
                match can_build_result {
                    Ok(()) => {
                        bail!(
                            "no patched Rosemary found and the selected executor needs it.\n\
Run 'runt install --build-rosemary' (or 'runt rosemary build'), pass --rosemary PATH, \
or add --allow-stock-rosemary to proceed anyway"
                        );
                    }
                    Err(err) => {
                        bail!(
                            "no patched Rosemary found and the build prerequisites are unavailable:\n{err}\n\
Run 'runt rosemary build' after installing them, pass --rosemary PATH, \
or add --allow-stock-rosemary to proceed anyway"
                        );
                    }
                }
            }
            u.warn(
                "Continuing with stock Rosemary because --allow-stock-rosemary was given; the executor may not start.",
            );
        }
    }
    let resolved = crate::rosemary::resolve(cfg, temp, u)?;
    Ok((resolved.path, resolved.patched))
}

fn patched_exists(cfg: &crate::config::Config) -> bool {
    Path::new(&cfg.patched_rosemary_path()).exists()
}

fn ensure_prefix(
    cfg: &crate::config::Config,
    rosemary_path: &str,
    prefix_dir: &str,
    u: &dyn crate::ui::Ui,
) -> Result<()> {
    if Path::new(prefix_dir).join("root/Applications").exists() {
        return Ok(());
    }
    do_step(u, "Creating the Rosemary prefix", || {
        let mut args: Vec<String> = vec![
            "prefix".to_string(),
            "create".to_string(),
            prefix_dir.to_string(),
        ];
        if std::env::consts::ARCH != "x86_64" {
            args.push("--arch".to_string());
            args.push("x86_64".to_string());
        }
        if cfg.no_base {
            args.push("--no-base".to_string());
        }
        let mut cmd = std::process::Command::new(rosemary_path);
        cmd.args(&args);
        if !cfg.no_base {
            cmd.env("ROSEMARY_PREFIX_SETUP", "download");
        }
        match cmd.output() {
            Ok(output) => {
                if output.status.success() {
                    Ok(())
                } else {
                    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
                    text.push_str(&String::from_utf8_lossy(&output.stderr));
                    bail!(
                        "rosemary prefix create: process exited with {}\n{}",
                        output.status,
                        text.trim()
                    );
                }
            }
            Err(err) => Err(anyhow!("rosemary prefix create: {err}")),
        }
    })
}

fn rosemary_version(path: &str) -> String {
    let output = match std::process::Command::new(path).arg("--version").output() {
        Ok(o) => o,
        Err(_) => return "unknown".to_string(),
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().next().unwrap_or("").trim();
    if line.is_empty() {
        "unknown".to_string()
    } else {
        line.to_string()
    }
}

fn display_version(v: &crate::roblox::Version) -> String {
    if !v.version.is_empty() && v.version != v.upload {
        format!("{} ({})", v.version, v.upload)
    } else {
        v.upload.clone()
    }
}

fn vanilla_spec(cfg: &crate::config::Config) -> crate::launcher::Spec {
    crate::launcher::Spec {
        name: "runt-roblox-vanilla".to_string(),
        bundle: crate::roblox::PRISTINE_BUNDLE.to_string(),
        prefix: cfg.prefix_dir.clone(),
        mode: crate::launcher::Mode::Roblox,
        desktop_name: "Roblox (Vanilla)".to_string(),
        comment: "Unmodified Roblox through Rosemary, without an executor payload".to_string(),
        startup_wm_class: "RobloxPlayer".to_string(),
        data_link: String::new(),
    }
}

fn append_unique_specs(specs: &mut Vec<crate::launcher::Spec>, add: Vec<crate::launcher::Spec>) {
    let mut seen: HashSet<String> = specs.iter().map(|s| s.name.clone()).collect();
    for spec in add {
        if seen.insert(spec.name.clone()) {
            specs.push(spec);
        }
    }
}

fn print_summary(
    cfg: &crate::config::Config,
    u: &dyn crate::ui::Ui,
    specs: &[crate::launcher::Spec],
    patched: bool,
) {
    u.success("Installation complete.");
    u.info(&format!("Installed in:   {}", cfg.install_dir));
    let mut width = 0usize;
    for spec in specs {
        if spec.name.len() + 1 > width {
            width = spec.name.len() + 1;
        }
    }
    for spec in specs {
        let label = format!("{}:", spec.name);
        let path = Path::new(&cfg.bin_dir).join(&spec.name);
        u.info(&format!(
            "{label:<width$} {}",
            path.display(),
            width = width
        ));
    }
    for spec in specs {
        if spec.data_link.is_empty() {
            continue;
        }
        let autoexec = Path::new(&spec.data_link).join("autoexec");
        if autoexec.exists() {
            u.info(&format!("Scripts:        {}", autoexec.display()));
            break;
        }
    }
    if !patched {
        u.warn("Rosemary is the stock build; executor payloads need the Runt patch series.");
        u.warn("Build it with: runt rosemary build");
    }
    if !cfg.no_shortcuts {
        let path_env = std::env::var("PATH").unwrap_or_default();
        let wrapped = format!(":{path_env}:");
        if !wrapped.contains(&format!(":{}:", cfg.local_bin)) {
            u.warn(&format!(
                "{} is not in PATH; use the full paths above or add it.",
                cfg.local_bin
            ));
        }
    }
}

fn launch_app(
    cfg: &crate::config::Config,
    u: &dyn crate::ui::Ui,
    chosen: &[&'static dyn crate::executor::Executor],
    patched: bool,
) {
    if cfg.no_launch {
        return;
    }
    if std::env::var("DISPLAY").unwrap_or_default().is_empty()
        && std::env::var("WAYLAND_DISPLAY")
            .unwrap_or_default()
            .is_empty()
    {
        u.warn("No graphical session detected; skipping automatic launch.");
        return;
    }

    let mut name = "runt-roblox-vanilla".to_string();
    if patched {
        for e in chosen {
            if e.needs_patched_rosemary() {
                // Prefer the UI for a UI-bearing executor, otherwise its client.
                let ctx = discovery_context(cfg, u);
                for spec in e.launchers(&ctx) {
                    if spec.mode == crate::launcher::Mode::Ui {
                        name = spec.name.clone();
                        break;
                    }
                    name = spec.name.clone();
                }
                break;
            }
        }
    }

    let installed = crate::launch::installed(cfg);
    match installed.iter().find(|target| target.name == name) {
        Some(target) => {
            if let Err(err) = crate::launch::run_target(cfg, target, false, u) {
                u.warn(&format!("Could not start {name}: {err:#}"));
            }
        }
        None => {
            u.warn(&format!("Could not start {name}: not installed"));
        }
    }
}

fn do_step(u: &dyn crate::ui::Ui, msg: &str, mut f: impl FnMut() -> Result<()>) -> Result<()> {
    u.step(msg, &mut f as &mut dyn FnMut() -> Result<()>)
}

fn discovery_context<'a>(
    cfg: &'a crate::config::Config,
    u: &'a dyn crate::ui::Ui,
) -> crate::executor::Context<'a> {
    crate::executor::Context {
        cfg,
        ui: u,
        temp: String::new(),
        rosemary: String::new(),
        rosemary_patched: false,
        roblox_version: String::new(),
        prefix_dir: String::new(),
        apps_dir: String::new(),
        guest_home: String::new(),
        opiumware_lib_override: None,
    }
}

fn apps_dir_for(prefix: &str) -> String {
    Path::new(prefix)
        .join("root/Applications")
        .to_string_lossy()
        .into_owned()
}

fn guest_home_for(prefix: &str) -> String {
    Path::new(prefix)
        .join("root/Users")
        .join(current_user())
        .to_string_lossy()
        .into_owned()
}

fn current_user() -> String {
    for key in ["USER", "LOGNAME"] {
        if let Ok(v) = std::env::var(key) {
            if !v.is_empty() {
                return v;
            }
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if let Some(name) = Path::new(&home).file_name() {
            if !name.is_empty() {
                return name.to_string_lossy().into_owned();
            }
        }
    }
    "user".to_string()
}

fn look_path(name: &str) -> Option<PathBuf> {
    if name.contains('/') {
        let path = PathBuf::from(name);
        return if is_executable(&path) {
            Some(path)
        } else {
            None
        };
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .map(|m| !m.is_dir() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn make_temp_dir(parent: &str, prefix: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(parent).map_err(|e| anyhow!("create temporary directory: {e}"))?;
    for _ in 0..100 {
        let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path =
            Path::new(parent).join(format!("{}{}-{}-{}", prefix, std::process::id(), n, nanos));
        match std::fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(anyhow!("create temporary directory: {e}")),
        }
    }
    bail!("create temporary directory")
}

struct TempCleanup<'a> {
    path: PathBuf,
    keep: bool,
    u: &'a dyn crate::ui::Ui,
}

impl Drop for TempCleanup<'_> {
    fn drop(&mut self) {
        if self.keep {
            self.u
                .info(&format!("Temporary files kept in {}", self.path.display()));
        } else {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoopUi;

    impl crate::ui::Ui for NoopUi {
        fn banner(&self) {}
        fn section(&self, _msg: &str) {}
        fn info(&self, _msg: &str) {}
        fn warn(&self, _msg: &str) {}
        fn error(&self, _msg: &str) {}
        fn success(&self, _msg: &str) {}
        fn confirm(&self, _prompt: &str) -> bool {
            false
        }
        fn prompt(&self, _prompt: &str, fallback: &str) -> String {
            fallback.to_string()
        }
        fn select(&self, _title: &str, _options: &[&str]) -> Result<usize> {
            Ok(0)
        }
        fn is_interactive(&self) -> bool {
            false
        }
        fn step(&self, _msg: &str, f: &mut dyn FnMut() -> Result<()>) -> Result<()> {
            f()
        }
    }

    fn test_cfg() -> (crate::config::Config, PathBuf) {
        let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "runt-installer-test-{}-{n}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create test dir");
        let mut cfg = crate::config::Config::default();
        cfg.set_install_dir(dir.to_str().expect("utf8 path"));
        cfg.local_bin = dir.join("links").to_string_lossy().into_owned();
        cfg.desktop_dir = dir.join("desktop").to_string_lossy().into_owned();
        (cfg, dir)
    }

    #[test]
    fn test_executor_version_uses_base_config_without_mutating_it() {
        let (mut cfg, dir) = test_cfg();
        cfg.set_roblox_version(crate::config::DEFAULT_ROBLOX_VERSION);
        let ui = NoopUi;
        let (exec_cfg, version) = executor_version(&cfg, &ui).expect("executor_version");
        assert_eq!(version.upload, crate::config::DEFAULT_ROBLOX_VERSION);
        assert_eq!(
            exec_cfg.roblox_version,
            crate::config::DEFAULT_ROBLOX_VERSION
        );
        assert_eq!(exec_cfg.roblox_sha, crate::config::DEFAULT_ROBLOX_SHA256);
        assert_eq!(cfg.roblox_version, crate::config::DEFAULT_ROBLOX_VERSION);

        // An explicitly requested version is honoured as-is.
        cfg.set_roblox_version("version-custom");
        let (exec_cfg, version) = executor_version(&cfg, &ui).expect("executor_version");
        assert_eq!(version.upload, "version-custom");
        assert_eq!(exec_cfg.roblox_version, "version-custom");
        assert_eq!(exec_cfg.roblox_sha, "");
        assert_eq!(cfg.roblox_version, "version-custom");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_vanilla_spec_uses_base_prefix() {
        let (cfg, dir) = test_cfg();
        let spec = vanilla_spec(&cfg);
        assert_eq!(spec.prefix, cfg.prefix_dir);
        assert_eq!(spec.bundle, crate::roblox::PRISTINE_BUNDLE);
        assert_eq!(spec.name, "runt-roblox-vanilla");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_migrate_legacy_prefix_moves_executor_and_removes_old_launchers() {
        let (cfg, dir) = test_cfg();
        let all = crate::executor::all();
        let opiumware = match all.iter().find(|e| e.id() == "opiumware") {
            Some(e) => *e,
            None => {
                let _ = std::fs::remove_dir_all(&dir);
                return;
            }
        };
        let ui = NoopUi;
        let ctx = discovery_context(&cfg, &ui);
        let specs = opiumware.launchers(&ctx);
        let ui_bundle = specs
            .iter()
            .find(|s| s.mode == crate::launcher::Mode::Ui && !s.bundle.is_empty())
            .map(|s| s.bundle.clone());
        let ui_bundle = match ui_bundle {
            Some(b) => b,
            None => {
                let _ = std::fs::remove_dir_all(&dir);
                return;
            }
        };
        std::fs::create_dir_all(Path::new(&cfg.apps_dir).join(&ui_bundle))
            .expect("create legacy bundle");
        std::fs::create_dir_all(&cfg.bin_dir).expect("create bin dir");
        for spec in &specs {
            std::fs::write(Path::new(&cfg.bin_dir).join(&spec.name), "old")
                .expect("write old launcher");
        }

        migrate_legacy_prefix(&cfg, &all, &ui);

        let moved = cfg.prefix_for("opiumware");
        assert!(
            Path::new(&moved)
                .join("root/Applications")
                .join(&ui_bundle)
                .exists(),
            "legacy prefix was not moved"
        );
        assert!(
            !Path::new(&cfg.prefix_dir).exists(),
            "base prefix still exists after migration"
        );
        for spec in &specs {
            assert!(
                !Path::new(&cfg.bin_dir).join(&spec.name).exists(),
                "old launcher {} still exists",
                spec.name
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn test_preflight_writes_marker() {
        let (cfg, dir) = test_cfg();
        preflight(&cfg).expect("preflight on x86_64 host");
        let marker = std::fs::read_to_string(cfg.marker_file()).expect("read marker");
        assert_eq!(marker, "runt\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_append_unique_specs() {
        let (cfg, dir) = test_cfg();
        let mut specs = vec![vanilla_spec(&cfg)];
        append_unique_specs(&mut specs, vec![vanilla_spec(&cfg)]);
        assert_eq!(specs.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_customize_instance_specs_custom_instance() {
        let instance = crate::instances::Instance {
            id: "alt".to_string(),
            name: "Alt".to_string(),
            executor: "opiumware".to_string(),
            prefix_dir: "/tmp/instances/alt".to_string(),
            opiumware_lib: None,
            created_at: String::new(),
            account: None,
        };
        let specs = vec![
            crate::launcher::Spec {
                name: "runt-ui".to_string(),
                bundle: "Opiumware.app".to_string(),
                prefix: "/old/prefix".to_string(),
                mode: crate::launcher::Mode::Ui,
                desktop_name: "Opiumware".to_string(),
                comment: String::new(),
                startup_wm_class: String::new(),
                data_link: "/data/Opiumware".to_string(),
            },
            crate::launcher::Spec {
                name: "runt-roblox".to_string(),
                bundle: "Roblox.app".to_string(),
                prefix: "/old/prefix".to_string(),
                mode: crate::launcher::Mode::Roblox,
                desktop_name: "Roblox (Opiumware)".to_string(),
                comment: String::new(),
                startup_wm_class: String::new(),
                data_link: String::new(),
            },
        ];
        let got = customize_instance_specs(&instance, specs);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].name, "runt-alt-ui");
        assert_eq!(got[0].desktop_name, "Roblox (Alt) UI");
        assert_eq!(got[0].bundle, "Opiumware.app");
        assert_eq!(got[0].data_link, "/data/Opiumware");
        assert_eq!(got[1].name, "runt-alt");
        assert_eq!(got[1].desktop_name, "Roblox (Alt)");
        assert_eq!(got[1].bundle, "Roblox.app");
        for spec in &got {
            assert_eq!(spec.prefix, "/tmp/instances/alt");
        }
    }

    #[test]
    fn test_customize_instance_specs_defaults_keep_canonical_names() {
        for (id, executor, roblox_name) in [
            ("vanilla", "vanilla", "runt-roblox-vanilla"),
            ("opiumware", "opiumware", "runt-roblox"),
        ] {
            let instance = crate::instances::Instance {
                id: id.to_string(),
                name: id.to_string(),
                executor: executor.to_string(),
                prefix_dir: "/tmp/prefix".to_string(),
                opiumware_lib: None,
                created_at: String::new(),
                account: None,
            };
            let got = customize_instance_specs(
                &instance,
                vec![crate::launcher::Spec {
                    name: "whatever".to_string(),
                    bundle: "Roblox.app".to_string(),
                    mode: crate::launcher::Mode::Roblox,
                    ..Default::default()
                }],
            );
            assert_eq!(got[0].name, roblox_name, "{id}");
        }
    }

    #[test]
    fn test_display_version() {
        let v = crate::roblox::Version {
            upload: "version-abc".to_string(),
            version: "0.748.0.7481526".to_string(),
        };
        assert_eq!(display_version(&v), "0.748.0.7481526 (version-abc)");
        let v2 = crate::roblox::Version {
            upload: "version-abc".to_string(),
            version: "version-abc".to_string(),
        };
        assert_eq!(display_version(&v2), "version-abc");
    }
}
