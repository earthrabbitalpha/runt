// SPDX-License-Identifier: GPL-3.0-or-later
//! Process lookup by Rosemary prefix (Rust port of `internal/proc`).
//!
//! Finds and stops processes that belong to a Runt prefix by reading
//! `/proc/PID/environ`, avoiding an unsafe `pkill -f` match on guest paths.

use std::path::Path;

/// RunningPrefixes returns the PIDs whose environment names the given
/// Rosemary prefix. Reading `/proc/PID/environ` avoids the unsafe
/// `pkill -f` match on guest paths, which can hit an unrelated shell.
pub fn running_prefixes(prefix: &str) -> Vec<i32> {
    let entries = match std::fs::read_dir("/proc") {
        Ok(entries) => entries,
        Err(_) => return Vec::new(),
    };
    let token = format!("ROSEMARY_PREFIX={prefix}");
    let self_pid = std::process::id() as i32;
    let parent = unsafe { libc::getppid() };
    let mut pids = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => continue,
        };
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if !is_dir {
            continue;
        }
        let pid: i32 = match entry.file_name().to_str().and_then(|n| n.parse().ok()) {
            Some(pid) => pid,
            None => continue,
        };
        if pid == self_pid || pid == parent {
            continue;
        }
        let environ = match std::fs::read(entry.path().join("environ")) {
            Ok(environ) => environ,
            Err(_) => continue,
        };
        for field in environ.split(|b| *b == 0) {
            if field == token.as_bytes() {
                pids.push(pid);
                break;
            }
        }
    }
    pids
}

/// KillPrefix stops every process that runs inside `prefix` with `SIGTERM`.
/// It returns the number of processes signalled.
pub fn kill_prefix(prefix: &str) -> i32 {
    let mut killed: i32 = 0;
    for pid in running_prefixes(prefix) {
        let rc = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
        if rc == 0 {
            killed += 1;
        }
    }
    killed
}

/// IsPrefixProcess reports whether `pid` belongs to our prefix. Used by
/// diagnostics.
pub fn is_prefix_process(pid: i32, prefix: &str) -> bool {
    let environ = match std::fs::read(Path::new("/proc").join(pid.to_string()).join("environ")) {
        Ok(environ) => environ,
        Err(_) => return false,
    };
    let token = format!("ROSEMARY_PREFIX={prefix}");
    contains_bytes(&environ, token.as_bytes())
}

fn contains_bytes(data: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > data.len() {
        return false;
    }
    data.windows(needle.len()).any(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_prefix_process_missing_pid_is_false() {
        assert!(!is_prefix_process(
            i32::MAX,
            "/nonexistent/runt-test-prefix"
        ));
    }

    #[test]
    fn test_running_prefixes_unknown_prefix_is_empty() {
        assert!(running_prefixes("/nonexistent/runt-test-prefix-does-not-exist").is_empty());
    }

    #[test]
    fn test_kill_prefix_unknown_prefix_signals_none() {
        assert_eq!(
            kill_prefix("/nonexistent/runt-test-prefix-does-not-exist"),
            0
        );
    }
}
