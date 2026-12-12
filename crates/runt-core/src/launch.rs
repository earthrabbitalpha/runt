// SPDX-License-Identifier: GPL-3.0-or-later
//! Installed-launcher discovery and starting (Rust port of
//! `internal/launch`). By default a launcher runs detached and its output
//! goes to a log file, so the CLI and TUI stay clean.

use anyhow::{bail, Context as _, Result};
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// One launcher known to the registered executors.
#[derive(Clone, Debug, Default)]
pub struct Target {
    pub name: String,
    pub label: String,
    pub bundle: String,
    pub prefix: String,
    pub mode: crate::launcher::Mode,
}

impl Target {
    /// Menu label, adding "UI" where needed to distinguish an executor
    /// interface from its Roblox client.
    pub fn display(&self) -> String {
        if self.mode == crate::launcher::Mode::Ui && !self.label.is_empty() {
            let label = self.label.trim();
            let lower = label.to_lowercase();
            if lower != "ui" && !lower.ends_with(" ui") {
                return format!("{label} UI");
            }
        }
        if !self.label.is_empty() {
            return self.label.clone();
        }
        self.name.clone()
    }

    /// Whether both the launcher script and its app bundle exist.
    pub fn installed(&self, cfg: &crate::config::Config) -> bool {
        let script = Path::new(&cfg.bin_dir).join(&self.name);
        match fs::metadata(&script) {
            Ok(info) => {
                if info.is_dir() || info.permissions().mode() & 0o111 == 0 {
                    return false;
                }
            }
            Err(_) => return false,
        }
        if !self.bundle.is_empty() {
            let apps = if !self.prefix.is_empty() {
                crate::config::apps_dir_for(&self.prefix)
            } else {
                cfg.apps_dir.clone()
            };
            match fs::metadata(Path::new(&apps).join(&self.bundle)) {
                Ok(info) if info.is_dir() => {}
                _ => return false,
            }
        }
        true
    }

    /// The unambiguous command-line name for a launcher.
    pub fn canonical_name(&self) -> String {
        match self.name.as_str() {
            "runt-roblox-vanilla" => "roblox-vanilla".to_string(),
            "runt-roblox" => "roblox-opiumware".to_string(),
            "runt-ui" => "opiumware-ui".to_string(),
            _ => self.name.clone(),
        }
    }
}

/// Lists every launcher declared by the registered executors, in a stable,
/// user-friendly order.
pub fn targets(cfg: &crate::config::Config) -> Vec<Target> {
    let ui = NoopUi;
    let ec = crate::executor::Context {
        cfg,
        ui: &ui,
        temp: String::new(),
        rosemary: String::new(),
        rosemary_patched: false,
        roblox_version: String::new(),
        prefix_dir: String::new(),
        apps_dir: String::new(),
        guest_home: String::new(),
        opiumware_lib_override: None,
    };
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<Target> = Vec::new();
    for e in crate::executor::all() {
        for spec in e.launchers(&ec) {
            if spec.name.is_empty() || !seen.insert(spec.name.clone()) {
                continue;
            }
            out.push(Target {
                name: spec.name,
                label: spec.desktop_name,
                bundle: spec.bundle,
                prefix: spec.prefix,
                mode: spec.mode,
            });
        }
    }
    // Custom instances (the vanilla/opiumware defaults are covered by
    // the registry targets above) get one target per launcher their
    // instance install wrote: `runt-<id>` and, for opiumware, its UI.
    for instance in crate::instances::load_instances(cfg) {
        if instance.id == "vanilla" || instance.id == "opiumware" {
            continue;
        }
        let roblox_name = format!("runt-{}", instance.id);
        if seen.insert(roblox_name.clone()) {
            out.push(Target {
                name: roblox_name,
                label: instance.name.clone(),
                bundle: if instance.executor == "opiumware" {
                    crate::roblox::PLAYER_BUNDLE.to_string()
                } else {
                    crate::roblox::PRISTINE_BUNDLE.to_string()
                },
                prefix: instance.prefix_dir.clone(),
                mode: crate::launcher::Mode::Roblox,
            });
        }
        if instance.executor == "opiumware" {
            let ui_name = format!("runt-{}-ui", instance.id);
            if seen.insert(ui_name.clone()) {
                out.push(Target {
                    name: ui_name,
                    label: format!("{} UI", instance.name),
                    bundle: "Opiumware.app".to_string(),
                    prefix: instance.prefix_dir.clone(),
                    mode: crate::launcher::Mode::Ui,
                });
            }
        }
    }
    out.sort_by(|a, b| {
        let (pa, pb) = (priority(&a.name), priority(&b.name));
        if pa != pb {
            return pa.cmp(&pb);
        }
        a.display().cmp(&b.display())
    });
    out
}

/// Lists only launchers that are actually present on disk.
pub fn installed(cfg: &crate::config::Config) -> Vec<Target> {
    targets(cfg)
        .into_iter()
        .filter(|t| t.installed(cfg))
        .collect()
}

/// Maps a canonical launch name, compatibility alias or display label to a
/// target.
pub fn resolve(cfg: &crate::config::Config, query: &str) -> Option<Target> {
    let mut q = query.trim().to_lowercase();
    match q.as_str() {
        "vanilla" | "roblox-vanilla" | "runt-roblox-vanilla" => {
            q = "runt-roblox-vanilla".to_string()
        }
        "opiumware" | "roblox" | "roblox-opiumware" | "opiumware-roblox" | "runt-roblox" => {
            q = "runt-roblox".to_string()
        }
        "ui" | "opiumware-ui" | "runt-ui" => q = "runt-ui".to_string(),
        _ => {}
    }
    targets(cfg).into_iter().find(|target| {
        target.name.eq_ignore_ascii_case(&q)
            || target.display().to_lowercase() == query.to_lowercase()
    })
}

/// Launcher names for error messages and --list output.
pub fn names(targets: &[Target]) -> Vec<String> {
    targets.iter().map(|t| t.canonical_name()).collect()
}

/// Resolves query and starts the target.
pub fn run(
    cfg: &crate::config::Config,
    query: &str,
    foreground: bool,
    u: &dyn crate::ui::Ui,
) -> Result<()> {
    match resolve(cfg, query) {
        Some(target) => run_target(cfg, &target, foreground, u),
        None => {
            let installed_names = names(&installed(cfg));
            let available = if installed_names.is_empty() {
                "no launchers are installed".to_string()
            } else {
                installed_names.join(", ")
            };
            bail!("unknown launcher {query:?} (installed: {available})")
        }
    }
}

/// Starts a resolved target. Missing launchers are rejected here too, so
/// callers cannot start a stale script by accident.
pub fn run_target(
    cfg: &crate::config::Config,
    target: &Target,
    foreground: bool,
    u: &dyn crate::ui::Ui,
) -> Result<()> {
    run_target_with_args(cfg, target, foreground, u, &[])
}

/// Starts a resolved target, passing `args` to the launcher script
/// after its path (for example a place id for a `roblox-player://`
/// join URI).
pub fn run_target_with_args(
    cfg: &crate::config::Config,
    target: &Target,
    foreground: bool,
    u: &dyn crate::ui::Ui,
    args: &[String],
) -> Result<()> {
    run_target_inner(cfg, target, foreground, u, None, args)
}

#[derive(Clone, Debug)]
struct DiagnosticProfile {
    name: String,
    env: Vec<String>,
}

fn run_target_inner(
    cfg: &crate::config::Config,
    target: &Target,
    foreground: bool,
    u: &dyn crate::ui::Ui,
    diagnostic: Option<DiagnosticProfile>,
    args: &[String],
) -> Result<()> {
    if !target.installed(cfg) {
        bail!(
            "{} is not installed; run 'runt install' first",
            target.display()
        );
    }
    // Persistent FastFlags are merged into the target prefix's bundles
    // just before spawning; a failure only warns, never blocks a launch.
    let target_prefix = if !target.prefix.is_empty() {
        target.prefix.clone()
    } else {
        cfg.prefix_dir.clone()
    };
    if let Err(err) = crate::fastflags::apply_to_prefix(cfg, &target_prefix) {
        u.warn(&format!("Could not apply FastFlags: {err:#}"));
    }
    // A channel assigned during a previous session makes the client
    // demand an update to that channel's build on launch (and, the
    // self-updater being removed at install time, shut down instead of
    // playing). Reset it before spawning a game client; warn-only,
    // like the FastFlags apply above.
    if target.mode == crate::launcher::Mode::Roblox {
        if let Err(err) = crate::roblox::reset_update_channel(&target_prefix) {
            u.warn(&format!(
                "Could not reset the Roblox update channel: {err:#}"
            ));
        }
    }
    let path = Path::new(&cfg.bin_dir).join(&target.name);

    let mut log_file: Option<File> = None;
    let mut log_path = String::new();
    if !foreground || diagnostic.is_some() {
        let log_dir = cfg.log_dir();
        mkdir_all_0755(Path::new(&log_dir)).context("create log directory")?;
        if let Some(profile) = &diagnostic {
            let (file, p) =
                create_diagnostic_log(&log_dir, &target.name).context("create diagnostic log")?;
            log_path = p.to_string_lossy().into_owned();
            let header = format!(
                "# Runt diagnostic target: {}\n# Launcher: {}\n# Started: {}\n# Trace settings:\n",
                profile.name,
                target.name,
                rfc3339_now()
            );
            write_diagnostic_header(&file, &header, &profile.env)
                .context("write diagnostic log header")?;
            u.warn("Diagnostic tracing is verbose and may affect performance. Review logs for private data before sharing.");
            u.info(&format!("Diagnostic log: {log_path}"));
            u.info(&format!(
                "Tracing enabled: {}",
                diagnostic_variables(profile).join(", ")
            ));
            log_file = Some(file);
        } else {
            let p = Path::new(&log_dir).join(format!("{}.log", target.name));
            log_path = p.to_string_lossy().into_owned();
            let file = OpenOptions::new()
                .create(true)
                .append(true)
                .mode(0o644)
                .open(&p)
                .context("open launch log")?;
            log_file = Some(file);
        }
    }

    let mut cmd = Command::new(&path);
    cmd.args(args);
    if let Some(profile) = &diagnostic {
        apply_env_overrides(&mut cmd, &profile.env);
    }

    if foreground {
        u.info(&format!(
            "Running {} in the foreground. Press Ctrl-C to stop it.",
            target.display()
        ));
        cmd.stdin(Stdio::inherit());
        return run_foreground(&mut cmd, log_file.as_ref());
    }

    // Detached: output to the log file, stdin closed, new session so the
    // app survives the terminal and the CLI exit.
    let log = match log_file {
        Some(f) => f,
        None => bail!("internal error: detached launch without a log file"),
    };
    let stdout_file = log.try_clone().context("open launch log")?;
    let stderr_file = log.try_clone().context("open launch log")?;
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::from(stdout_file));
    cmd.stderr(Stdio::from(stderr_file));
    // Start a new session so the app survives the terminal and the CLI exit.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    let child = cmd
        .spawn()
        .with_context(|| format!("start {}", target.name))?;
    // Detach: dropping the Child handle leaves the process running in its
    // own session; it is not waited for.
    drop(child);
    drop(log);

    if let Some(profile) = &diagnostic {
        u.success(&format!("Started {} in diagnostic mode", target.display()));
        u.info(&format!("Diagnostic log: {log_path}"));
        u.info(&format!(
            "Use 'runt launch {} --diagnostic --foreground' to see output live.",
            profile.name
        ));
    } else {
        u.success(&format!("Started {}", target.display()));
        u.info(&format!("Log: {log_path}"));
        u.info(&format!(
            "Use 'runt launch {} --foreground' to see output live.",
            target.canonical_name()
        ));
    }
    Ok(())
}

fn run_foreground(cmd: &mut Command, log_file: Option<&File>) -> Result<()> {
    let status = if let Some(log) = log_file {
        // Tee piped output to the terminal and the diagnostic log, as the
        // Go MultiWriter did.
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
        let mut child = cmd.spawn()?;
        let log_out = log.try_clone()?;
        let log_err = log.try_clone()?;
        let mut out_pipe = child.stdout.take();
        let mut err_pipe = child.stderr.take();
        let t_out = std::thread::spawn(move || {
            if let Some(pipe) = out_pipe.as_mut() {
                let _ = io::copy(pipe, &mut TeeWriter::new(log_out));
            }
        });
        let t_err = std::thread::spawn(move || {
            if let Some(pipe) = err_pipe.as_mut() {
                let _ = io::copy(pipe, &mut TeeWriter::new_err(log_err));
            }
        });
        let status = child.wait()?;
        let _ = t_out.join();
        let _ = t_err.join();
        status
    } else {
        cmd.stdout(Stdio::inherit());
        cmd.stderr(Stdio::inherit());
        cmd.status()?
    };
    if status.success() {
        return Ok(());
    }
    match status.code() {
        Some(code) => bail!("exit status {code}"),
        None => {
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                if let Some(sig) = status.signal() {
                    bail!("signal: {sig}");
                }
            }
            bail!("exit status {status}")
        }
    }
}

struct TeeWriter {
    file: File,
    to_stderr: bool,
}

impl TeeWriter {
    fn new(file: File) -> Self {
        TeeWriter {
            file,
            to_stderr: false,
        }
    }
    fn new_err(file: File) -> Self {
        TeeWriter {
            file,
            to_stderr: true,
        }
    }
}

impl Write for TeeWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.to_stderr {
            let mut err = io::stderr().lock();
            err.write_all(buf)?;
            err.flush()?;
        } else {
            let mut out = io::stdout().lock();
            out.write_all(buf)?;
            out.flush()?;
        }
        self.file.write_all(buf)?;
        self.file.flush()?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

fn apply_env_overrides(cmd: &mut Command, overrides: &[String]) {
    let replaced: HashSet<String> = overrides
        .iter()
        .filter_map(|e| e.split_once('=').map(|(k, _)| k.to_string()))
        .collect();
    for (key, value) in std::env::vars_os() {
        if replaced.contains(&key.to_string_lossy().into_owned()) {
            continue;
        }
        cmd.env(key, value);
    }
    for entry in overrides {
        if let Some((k, v)) = entry.split_once('=') {
            cmd.env(k, v);
        }
    }
}

fn create_diagnostic_log(log_dir: &str, target_name: &str) -> Result<(File, PathBuf)> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    for _ in 0..100 {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = Path::new(log_dir).join(format!(
            "{target_name}-diagnostic-{}-{nanos}-{n}.log",
            std::process::id()
        ));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(file) => return Ok((file, path)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    bail!("could not create a unique diagnostic log in {log_dir}")
}

fn write_diagnostic_header(file: &File, header: &str, env: &[String]) -> Result<()> {
    let mut f = file;
    f.write_all(header.as_bytes())?;
    for setting in env {
        f.write_all(format!("# {setting}\n").as_bytes())?;
    }
    f.write_all(b"\n")?;
    Ok(())
}

// -- Diagnostics -----------------------------------------------------------

const DIAGNOSTIC_CALLS: &str = "dyld_get_image_name,dyld_image_count,mach_error,mach_error_string,task_for_pid,task_threads,thread_suspend,thread_get_state,thread_set_state,mach_vm_region,mach_vm_region_recurse,mach_vm_protect,mach_vm_read_overwrite,mach_vm_write,vm_region_64,vm_protect,vm_read_overwrite,vm_write,mprotect";

/// A diagnostic launch action for an installed launcher.
#[derive(Clone, Debug)]
pub struct DiagnosticOption {
    pub label: String,
    pub target: Target,
}

/// Diagnostic actions for all installed launch targets.
pub fn diagnostic_options(cfg: &crate::config::Config) -> Vec<DiagnosticOption> {
    installed(cfg)
        .into_iter()
        .map(|target| {
            let label = format!("Start diagnostic: {}", target.display());
            DiagnosticOption { label, target }
        })
        .collect()
}

/// Starts any installed launcher with Rosemary tracing enabled, writing its
/// output to a unique log file under the install's logs directory.
pub fn run_diagnostic(
    cfg: &crate::config::Config,
    name: &str,
    foreground: bool,
    u: &dyn crate::ui::Ui,
) -> Result<()> {
    let target = match resolve(cfg, name) {
        Some(t) => t,
        None => {
            bail!(
                "unknown launcher {name:?} (installed: {})",
                names(&installed(cfg)).join(", ")
            )
        }
    };
    if !target.installed(cfg) {
        bail!(
            "{} is not installed; run 'runt install' first",
            target.display()
        );
    }
    let profile = DiagnosticProfile {
        name: target.canonical_name(),
        env: diagnostic_environment(&target),
    };
    run_target_inner(cfg, &target, foreground, u, Some(profile), &[])
}

/// Every mode captures VM, selected Mach calls, thread suspension and
/// unanswered Objective-C messages. Game clients additionally trace Metal;
/// UIs trace WebKit and CF.
fn diagnostic_environment(target: &Target) -> Vec<String> {
    let mut env = vec![
        "ROSEMARY_TRACE_VM=1".to_string(),
        format!("ROSEMARY_TRACE_CALL={DIAGNOSTIC_CALLS}"),
        "ROSEMARY_TRACE_THREAD_SUSPEND=1".to_string(),
        "ROSEMARY_LOG_UNRECOGNIZED=1".to_string(),
    ];
    match target.mode {
        crate::launcher::Mode::Ui => {
            env.push("ROSEMARY_TRACE_WEBKIT=1".to_string());
            env.push("ROSEMARY_TRACE_FOREIGN_CF=1".to_string());
        }
        crate::launcher::Mode::Roblox => {
            env.push("ROSEMARY_TRACE_METAL=1".to_string());
        }
    }
    env
}

fn diagnostic_variables(profile: &DiagnosticProfile) -> Vec<String> {
    profile
        .env
        .iter()
        .filter_map(|e| e.split_once('=').map(|(k, _)| k.to_string()))
        .collect()
}

#[allow(dead_code)] // exercised by tests; production uses the OsString form below
fn environment_with_overrides(base: &[String], overrides: &[String]) -> Vec<String> {
    let replaced: HashSet<String> = overrides
        .iter()
        .filter_map(|e| e.split_once('=').map(|(k, _)| k.to_string()))
        .collect();
    let mut env: Vec<String> = Vec::new();
    for entry in base {
        let skip = entry
            .split_once('=')
            .is_some_and(|(k, _)| replaced.contains(k));
        if !skip {
            env.push(entry.clone());
        }
    }
    env.extend(overrides.iter().cloned());
    env
}

fn priority(name: &str) -> i32 {
    match name {
        "runt-roblox-vanilla" => 0,
        "runt-roblox" => 1,
        "runt-ui" => 2,
        _ => 10,
    }
}

fn mkdir_all_0755(path: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(path)
        .with_context(|| format!("create {}", path.display()))
}

fn rfc3339_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    let (hour, minute, second) = (tod / 3600, (tod % 3600) / 60, tod % 60);
    // civil_from_days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// No-op UI used only to build discovery contexts for `launchers()`, which
/// never reports progress.
struct NoopUi;

impl crate::ui::Ui for NoopUi {
    fn banner(&self) {}
    fn section(&self, _title: &str) {}
    fn info(&self, _msg: &str) {}
    fn warn(&self, _msg: &str) {}
    fn error(&self, _msg: &str) {}
    fn success(&self, _msg: &str) {}
    fn step(
        &self,
        _message: &str,
        f: &mut dyn FnMut() -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        f()
    }
    fn confirm(&self, _prompt: &str) -> bool {
        false
    }
    fn prompt(&self, _prompt: &str, fallback: &str) -> String {
        fallback.to_string()
    }
    fn select(&self, _title: &str, _options: &[&str]) -> anyhow::Result<usize> {
        anyhow::bail!("no options")
    }
    fn is_interactive(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::SeqCst);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "runt-launch-test-{}-{}-{}-{}",
                label,
                std::process::id(),
                nanos,
                n
            ));
            fs::create_dir_all(&path).unwrap();
            TempDir(path)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct DiscardUi;
    impl crate::ui::Ui for DiscardUi {
        fn banner(&self) {}
        fn section(&self, _title: &str) {}
        fn info(&self, _msg: &str) {}
        fn warn(&self, _msg: &str) {}
        fn error(&self, _msg: &str) {}
        fn success(&self, _msg: &str) {}
        fn step(
            &self,
            _message: &str,
            f: &mut dyn FnMut() -> anyhow::Result<()>,
        ) -> anyhow::Result<()> {
            f()
        }
        fn confirm(&self, _prompt: &str) -> bool {
            false
        }
        fn prompt(&self, _prompt: &str, fallback: &str) -> String {
            fallback.to_string()
        }
        fn select(&self, _title: &str, _options: &[&str]) -> anyhow::Result<usize> {
            anyhow::bail!("no options in test UI")
        }
        fn is_interactive(&self) -> bool {
            false
        }
    }

    fn write_executable(path: &Path) {
        fs::write(path, "#!/bin/sh\n").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn test_config(root: &Path) -> crate::config::Config {
        let mut cfg = crate::config::Config::default();
        cfg.set_install_dir(root.join("install").to_string_lossy().as_ref());
        // Keep the install dir distinct from the temp root so log files do
        // not collide with the sandbox helpers.
        cfg.bin_dir = root.join("bin").to_string_lossy().into_owned();
        cfg
    }

    fn make_installed(root: &Path, names_list: &[&str], with_ui_bundles: bool) {
        let cfg = test_config(root);
        fs::create_dir_all(&cfg.bin_dir).unwrap();
        for name in names_list {
            write_executable(&Path::new(&cfg.bin_dir).join(name));
        }
        fs::create_dir_all(Path::new(&cfg.apps_dir).join("RobloxVanilla.app")).unwrap();
        let opium_apps = crate::config::apps_dir_for(&cfg.prefix_for("opiumware"));
        fs::create_dir_all(Path::new(&opium_apps).join("Roblox.app")).unwrap();
        if with_ui_bundles {
            fs::create_dir_all(Path::new(&opium_apps).join("Opiumware.app")).unwrap();
        }
    }

    const ALL_NAMES: &[&str] = &["runt-roblox-vanilla", "runt-roblox", "runt-ui"];

    #[test]
    fn installed_filters_missing_bundles() {
        let root = TempDir::new("installed");
        make_installed(root.path(), ALL_NAMES, false);
        let cfg = test_config(root.path());

        assert_eq!(targets(&cfg).len(), 3);
        let installed_names = names(&installed(&cfg));
        assert_eq!(
            installed_names.join(","),
            "roblox-vanilla,roblox-opiumware",
            "{installed_names:?}"
        );

        for (alias, want) in [
            ("vanilla", "runt-roblox-vanilla"),
            ("roblox-vanilla", "runt-roblox-vanilla"),
            ("runt-roblox-vanilla", "runt-roblox-vanilla"),
            ("roblox-opiumware", "runt-roblox"),
            ("opiumware", "runt-roblox"),
            ("runt-roblox", "runt-roblox"),
            ("opiumware-ui", "runt-ui"),
            ("ui", "runt-ui"),
            ("runt-ui", "runt-ui"),
        ] {
            let got = resolve(&cfg, alias);
            assert!(
                got.as_ref().is_some_and(|t| t.name == want),
                "{alias:?} resolved to {got:?}, want {want}"
            );
        }
        assert_eq!(
            resolve(&cfg, "opiumware-ui").unwrap().display(),
            "Opiumware UI"
        );
        assert_eq!(
            resolve(&cfg, "Roblox (Opiumware)").unwrap().name,
            "runt-roblox"
        );
        assert!(resolve(&cfg, "missing").is_none());

        // Add the UI bundle; now everything is installed.
        let opium_apps = crate::config::apps_dir_for(&cfg.prefix_for("opiumware"));
        fs::create_dir_all(Path::new(&opium_apps).join("Opiumware.app")).unwrap();
        assert_eq!(installed(&cfg).len(), 3);
    }

    #[test]
    fn run_rejects_uninstalled_target() {
        let root = TempDir::new("reject");
        let cfg = test_config(root.path());
        fs::create_dir_all(&cfg.bin_dir).unwrap();
        write_executable(&Path::new(&cfg.bin_dir).join("runt-ui"));
        // No Opiumware.app bundle, so the UI target must be rejected.
        let ui = DiscardUi;
        assert!(run(&cfg, "ui", false, &ui).is_err());
    }

    #[test]
    fn canonical_names() {
        let cases = [
            ("runt-roblox-vanilla", "roblox-vanilla"),
            ("runt-roblox", "roblox-opiumware"),
            ("runt-ui", "opiumware-ui"),
            ("something-else", "something-else"),
        ];
        for (name, want) in cases {
            let t = Target {
                name: name.to_string(),
                ..Default::default()
            };
            assert_eq!(t.canonical_name(), want, "{name}");
        }
    }

    #[test]
    fn display_adds_ui_suffix_once() {
        let ui_target = Target {
            name: "runt-ui".to_string(),
            label: "Opiumware".to_string(),
            mode: crate::launcher::Mode::Ui,
            ..Default::default()
        };
        assert_eq!(ui_target.display(), "Opiumware UI");
        let already = Target {
            label: "Opiumware UI".to_string(),
            mode: crate::launcher::Mode::Ui,
            ..Default::default()
        };
        assert_eq!(already.display(), "Opiumware UI");
        let plain_ui = Target {
            label: "ui".to_string(),
            mode: crate::launcher::Mode::Ui,
            ..Default::default()
        };
        assert_eq!(plain_ui.display(), "ui");
        let unnamed = Target {
            name: "runt-roblox".to_string(),
            ..Default::default()
        };
        assert_eq!(unnamed.display(), "runt-roblox");
    }

    #[test]
    fn diagnostic_options_only_include_installed_targets() {
        let root = TempDir::new("diag-opt");
        make_installed(root.path(), &["runt-roblox-vanilla", "runt-roblox"], false);
        let cfg = test_config(root.path());
        let got = diagnostic_options(&cfg);
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!(got[0].target.canonical_name(), "roblox-vanilla");
        assert_eq!(got[1].target.canonical_name(), "roblox-opiumware");
        assert_eq!(got[0].label, "Start diagnostic: Roblox (Vanilla)");
        assert_eq!(got[1].label, "Start diagnostic: Roblox (Opiumware)");
    }

    #[test]
    fn diagnostic_options_cover_all_launcher_types() {
        let root = TempDir::new("diag-all");
        make_installed(root.path(), ALL_NAMES, true);
        let cfg = test_config(root.path());
        let got = diagnostic_options(&cfg);
        let want = ["roblox-vanilla", "roblox-opiumware", "opiumware-ui"];
        assert_eq!(got.len(), want.len(), "{got:?}");
        for (i, w) in want.iter().enumerate() {
            assert_eq!(got[i].target.canonical_name(), *w, "index {i}");
        }
    }

    fn glob_logs(dir: &Path, prefix: &str) -> Vec<PathBuf> {
        let mut out = Vec::new();
        if let Ok(rd) = fs::read_dir(dir) {
            for entry in rd.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with(prefix) && name.ends_with(".log") {
                    out.push(entry.path());
                }
            }
        }
        out.sort();
        out
    }

    fn wait_for_log(path: &Path, needles: &[&str]) -> String {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut contents = String::new();
        while Instant::now() < deadline {
            if let Ok(s) = fs::read_to_string(path) {
                contents = s;
                if needles.iter().all(|n| contents.contains(n)) {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        contents
    }

    #[test]
    fn run_diagnostic_sets_tracing_and_writes_unique_log() {
        let root = TempDir::new("diag-run");
        make_installed(root.path(), &["runt-roblox"], false);
        let cfg = test_config(root.path());
        let script = Path::new(&cfg.bin_dir).join("runt-roblox");
        fs::write(
            &script,
            "#!/bin/sh\nprintf 'TRACE_VM=%s\\nTRACE_CALL=%s\\nTRACE_THREAD_SUSPEND=%s\\nLOG_UNRECOGNIZED=%s\\nTRACE_METAL=%s\\n' \"$ROSEMARY_TRACE_VM\" \"$ROSEMARY_TRACE_CALL\" \"$ROSEMARY_TRACE_THREAD_SUSPEND\" \"$ROSEMARY_LOG_UNRECOGNIZED\" \"$ROSEMARY_TRACE_METAL\"\n",
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let ui = DiscardUi;
        run_diagnostic(&cfg, "roblox-opiumware", false, &ui).unwrap();
        run_diagnostic(&cfg, "roblox-opiumware", false, &ui).unwrap();

        let logs = glob_logs(Path::new(&cfg.log_dir()), "runt-roblox-diagnostic-");
        assert_eq!(logs.len(), 2, "{logs:?}");
        assert_ne!(logs[0], logs[1]);

        let contents = wait_for_log(
            &logs[0],
            &[
                "TRACE_VM=1\nTRACE_CALL=",
                "TRACE_THREAD_SUSPEND=1\nLOG_UNRECOGNIZED=1\nTRACE_METAL=1\n",
            ],
        );
        assert!(contents.contains("TRACE_VM=1\nTRACE_CALL="), "{contents}");
        assert!(
            contents.contains("TRACE_THREAD_SUSPEND=1\nLOG_UNRECOGNIZED=1\nTRACE_METAL=1\n"),
            "{contents}"
        );
        assert!(contents.contains("mach_vm_protect"), "{contents}");
        assert!(
            contents.contains("# Runt diagnostic target: roblox-opiumware"),
            "{contents}"
        );
        let mode = fs::metadata(&logs[0]).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "diagnostic log permissions = {mode:o}");
    }

    #[test]
    fn run_diagnostic_adds_webkit_tracing_for_ui() {
        let root = TempDir::new("diag-ui");
        make_installed(root.path(), &["runt-ui"], true);
        let cfg = test_config(root.path());
        let script = Path::new(&cfg.bin_dir).join("runt-ui");
        fs::write(
            &script,
            "#!/bin/sh\nprintf 'TRACE_WEBKIT=%s\\nTRACE_FOREIGN_CF=%s\\nTRACE_METAL=%s\\n' \"$ROSEMARY_TRACE_WEBKIT\" \"$ROSEMARY_TRACE_FOREIGN_CF\" \"$ROSEMARY_TRACE_METAL\"\n",
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let ui = DiscardUi;
        run_diagnostic(&cfg, "opiumware-ui", false, &ui).unwrap();
        let logs = glob_logs(Path::new(&cfg.log_dir()), "runt-ui-diagnostic-");
        assert_eq!(logs.len(), 1, "{logs:?}");
        let contents = wait_for_log(&logs[0], &["TRACE_WEBKIT=1\nTRACE_FOREIGN_CF=1\n"]);
        assert!(
            contents.contains("TRACE_WEBKIT=1\nTRACE_FOREIGN_CF=1\n"),
            "{contents}"
        );
        assert!(contents.contains("TRACE_METAL="), "{contents}");
    }

    #[test]
    fn environment_with_overrides_replaces_existing_values() {
        let got = environment_with_overrides(
            &[
                "PATH=/bin".to_string(),
                "ROSEMARY_TRACE_VM=0".to_string(),
                "KEEP=yes".to_string(),
            ],
            &["ROSEMARY_TRACE_VM=1".to_string()],
        );
        let joined = got.join("\n");
        assert_eq!(joined.matches("ROSEMARY_TRACE_VM=").count(), 1, "{got:?}");
        let values: std::collections::HashMap<&str, &str> =
            got.iter().filter_map(|e| e.split_once('=')).collect();
        assert_eq!(values["ROSEMARY_TRACE_VM"], "1");
        assert_eq!(values["PATH"], "/bin");
        assert_eq!(values["KEEP"], "yes");
    }

    #[test]
    fn run_foreground_propagates_failure() {
        let root = TempDir::new("fg-fail");
        make_installed(root.path(), &["runt-roblox-vanilla"], false);
        let cfg = test_config(root.path());
        let script = Path::new(&cfg.bin_dir).join("runt-roblox-vanilla");
        fs::write(&script, "#!/bin/sh\nexit 7\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let ui = DiscardUi;
        let err = run(&cfg, "vanilla", true, &ui).unwrap_err();
        assert!(format!("{err}").contains("exit status 7"), "{err}");
    }

    #[test]
    fn run_detached_writes_normal_log() {
        let root = TempDir::new("detached");
        make_installed(root.path(), &["runt-roblox-vanilla"], false);
        let cfg = test_config(root.path());
        let script = Path::new(&cfg.bin_dir).join("runt-roblox-vanilla");
        fs::write(&script, "#!/bin/sh\necho hello-detached\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let ui = DiscardUi;
        run(&cfg, "vanilla", false, &ui).unwrap();
        let log = Path::new(&cfg.log_dir()).join("runt-roblox-vanilla.log");
        let contents = wait_for_log(&log, &["hello-detached"]);
        assert!(contents.contains("hello-detached"), "{contents}");
    }

    #[test]
    fn targets_include_custom_instances_after_defaults() {
        let root = TempDir::new("instance-targets");
        let cfg = test_config(root.path());
        let alt_prefix = crate::instances::instance_prefix_dir(&cfg, "alt");
        let side_prefix = crate::instances::instance_prefix_dir(&cfg, "side");
        let mut instances = crate::instances::default_instances(&cfg);
        instances.push(crate::instances::Instance {
            id: "alt".to_string(),
            name: "Alt".to_string(),
            executor: "opiumware".to_string(),
            prefix_dir: alt_prefix.clone(),
            opiumware_lib: None,
            created_at: String::new(),
            account: None,
        });
        instances.push(crate::instances::Instance {
            id: "side".to_string(),
            name: "Side".to_string(),
            executor: "vanilla".to_string(),
            prefix_dir: side_prefix.clone(),
            opiumware_lib: None,
            created_at: String::new(),
            account: None,
        });
        crate::instances::save_instances(&cfg, &instances).unwrap();

        let got = targets(&cfg);
        let names: Vec<&str> = got.iter().map(|t| t.name.as_str()).collect();
        // Registry defaults keep their priority at the front.
        assert_eq!(
            &names[..3],
            &["runt-roblox-vanilla", "runt-roblox", "runt-ui"]
        );
        let alt = got.iter().find(|t| t.name == "runt-alt").unwrap();
        assert_eq!(alt.label, "Alt");
        assert_eq!(alt.bundle, "Roblox.app");
        assert_eq!(alt.prefix, alt_prefix);
        assert_eq!(alt.mode, crate::launcher::Mode::Roblox);
        let alt_ui = got.iter().find(|t| t.name == "runt-alt-ui").unwrap();
        assert_eq!(alt_ui.label, "Alt UI");
        assert_eq!(alt_ui.bundle, "Opiumware.app");
        assert_eq!(alt_ui.mode, crate::launcher::Mode::Ui);
        let side = got.iter().find(|t| t.name == "runt-side").unwrap();
        assert_eq!(side.bundle, "RobloxVanilla.app");
        assert_eq!(side.prefix, side_prefix);
    }

    #[test]
    fn run_with_args_passes_them_to_detached_launcher() {
        let root = TempDir::new("args-detached");
        make_installed(root.path(), &["runt-roblox-vanilla"], false);
        let cfg = test_config(root.path());
        let script = Path::new(&cfg.bin_dir).join("runt-roblox-vanilla");
        fs::write(
            &script,
            "#!/bin/sh\nprintf 'args:%s|%s|%s\\n' \"$#\" \"$1\" \"$2\"\n",
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let target = resolve(&cfg, "vanilla").unwrap();
        let ui = DiscardUi;
        run_target_with_args(
            &cfg,
            &target,
            false,
            &ui,
            &["1818".to_string(), "extra".to_string()],
        )
        .unwrap();
        let log = Path::new(&cfg.log_dir()).join("runt-roblox-vanilla.log");
        let contents = wait_for_log(&log, &["args:2|1818|extra"]);
        assert!(contents.contains("args:2|1818|extra"), "{contents}");
    }
}
