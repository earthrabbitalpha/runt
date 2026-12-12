// SPDX-License-Identifier: GPL-3.0-or-later
//! Detect the Roblox account a prefix is logged in as.
//!
//! Order: (1) scan the newest guest-home player logs, (2) fall back to
//! the `.ROBLOSECURITY` cookie in the guest cookie stores, validated
//! with one authenticated-users request. The cookie token is a
//! credential: it is never logged, formatted into an error, returned,
//! or persisted, and every cookie-path failure maps silently to `None`.

use std::collections::HashSet;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// A username found for a prefix and where it came from
/// (`"log"` or `"cookie"`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetectedAccount {
    pub username: String,
    pub source: &'static str,
}

const LOG_TAIL_BYTES: u64 = 512 * 1024;
const MAX_LOG_FILES: usize = 5;
const MAX_COOKIE_FILE_BYTES: u64 = 10 * 1024 * 1024;
const BLOCKLIST: [&str; 8] = [
    "the", "a", "player", "user", "guest", "server", "loading", "joining",
];

static LOG_PATTERNS: OnceLock<Vec<regex::Regex>> = OnceLock::new();

fn log_patterns() -> &'static [regex::Regex] {
    LOG_PATTERNS.get_or_init(|| {
        [
            r#"(?i)(?:logged in as|login as|account name|player name|username)["']?\s*[:=]\s*["']?([A-Za-z0-9_]{3,20})"#,
            // Bare "logged in as <name>" form: the pattern above requires
            // a `:`/`=` separator, so it cannot match that phrasing.
            r#"(?i)(?:logged in as|login as)\s+["']?([A-Za-z0-9_]{3,20})"#,
            r#"([A-Za-z0-9_]{3,20}) (?:joined the game|has joined|entered the game)"#,
        ]
        .iter()
        .filter_map(|pattern| regex::Regex::new(pattern).ok())
        .collect()
    })
}

/// A plausible Roblox username: 3-20 chars of `[A-Za-z0-9_]` and not a
/// common non-name word matched by the log patterns.
fn valid_username(name: &str) -> bool {
    (3..=20).contains(&name.chars().count())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !BLOCKLIST
            .iter()
            .any(|blocked| name.eq_ignore_ascii_case(blocked))
}

/// Detect the account for `instance`: guest player logs first, then
/// the cookie fallback. `cfg` is unused because the guest home derives
/// from the instance prefix alone.
pub fn detect_account(
    cfg: &crate::config::Config,
    instance: &crate::instances::Instance,
) -> Option<DetectedAccount> {
    let _ = cfg;
    let guest_home = PathBuf::from(crate::config::guest_home_for(&instance.prefix_dir));
    if let Some(username) = detect_from_logs(&guest_home) {
        return Some(DetectedAccount {
            username,
            source: "log",
        });
    }
    if let Some(username) = detect_from_cookie(&guest_home) {
        return Some(DetectedAccount {
            username,
            source: "cookie",
        });
    }
    None
}

/// Detect the account and, only when one was found, persist it on the
/// stored record for `instance`. A `None` detection keeps any
/// previously recorded account. Returns the detection, if any.
pub fn refresh_instance_account(
    cfg: &crate::config::Config,
    instance: &crate::instances::Instance,
) -> Option<DetectedAccount> {
    let detected = detect_account(cfg, instance)?;
    let mut instances = crate::instances::load_instances(cfg);
    if let Some(stored) = instances.iter_mut().find(|i| i.id == instance.id) {
        stored.account = Some(detected.username.clone());
        let _ = crate::instances::save_instances(cfg, &instances);
    }
    Some(detected)
}

fn detect_from_logs(guest_home: &Path) -> Option<String> {
    let roots = [
        guest_home.join("Library/Logs/RobloxPlayer"),
        guest_home.join("Library/Logs"),
    ];
    let mut files: Vec<PathBuf> = collect_files(&roots, None)
        .into_iter()
        .filter(|path| path.extension().map(|ext| ext == "log").unwrap_or(false))
        .collect();
    files.sort_by(|a, b| modified(b).cmp(&modified(a)).then_with(|| a.cmp(b)));
    for path in files.iter().take(MAX_LOG_FILES) {
        let Some(text) = read_tail(path) else {
            continue;
        };
        if let Some(username) = username_in_log(&text) {
            return Some(username);
        }
    }
    None
}

fn username_in_log(text: &str) -> Option<String> {
    // Join tickets in the log are percent-encoded JSON
    // (`UserName%3a%22<SShReL>%22` with escaped quotes), which the
    // plain patterns cannot match. Decode percent-escapes and JSON
    // quote escapes first so the ticket reads as plain JSON.
    let decoded = crate::uri_handler::percent_decode(text).replace("\\\"", "\"");
    let text = decoded.as_str();
    for pattern in log_patterns() {
        for captures in pattern.captures_iter(text) {
            let Some(name) = captures.get(1) else {
                continue;
            };
            if valid_username(name.as_str()) {
                return Some(name.as_str().to_string());
            }
        }
    }
    None
}

/// Read only the last 512 KiB of `path`, lossily decoded.
fn read_tail(path: &Path) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(LOG_TAIL_BYTES)))
        .ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn detect_from_cookie(guest_home: &Path) -> Option<String> {
    let mut best: Option<String> = None;
    for path in cookie_candidates(guest_home) {
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if let Some(token) = extract_security_token(&bytes) {
            if best
                .as_ref()
                .map_or(true, |current| token.len() > current.len())
            {
                best = Some(token);
            }
        }
    }
    let token = best?;
    username_from_token(&token)
}

fn cookie_candidates(guest_home: &Path) -> Vec<PathBuf> {
    let cookies_dir = guest_home.join("Library/Cookies");
    let mut out: Vec<PathBuf> = vec![
        cookies_dir.join("com.roblox.RobloxPlayer.binarycookies"),
        cookies_dir.join("RobloxCookies.binarycookies"),
        guest_home.join("Library/Application Support/RobloxPlayer/Default/Cookies"),
        guest_home.join("Library/Application Support/Roblox/Cookies"),
    ];
    let mut seen: HashSet<PathBuf> = out.iter().cloned().collect();
    for path in collect_files(
        std::slice::from_ref(&cookies_dir),
        Some(MAX_COOKIE_FILE_BYTES),
    ) {
        if seen.insert(path.clone()) {
            out.push(path);
        }
    }
    out
}

/// The longest token-char run of length 80..=2000 that starts within
/// 4096 bytes after a `.ROBLOSECURITY` marker, immediately following
/// a NUL separator (binarycookies stores `name\0value`).
fn extract_security_token(bytes: &[u8]) -> Option<String> {
    const MARKER: &[u8] = b".ROBLOSECURITY";
    let mut best: Option<String> = None;
    let mut search_from = 0usize;
    while search_from < bytes.len() {
        let Some(relative) = find_subslice(&bytes[search_from..], MARKER) else {
            break;
        };
        let marker_at = search_from + relative;
        let window_end = usize::min(bytes.len(), marker_at.saturating_add(4096));
        let mut i = marker_at + MARKER.len();
        while i < window_end {
            // binarycookies separates name and value with a NUL; the
            // TSV cookie store the current client writes uses a tab,
            // and its token may carry `|`/`:`/`=` bytes.
            let tsv = bytes[i] == b'\t';
            if bytes[i] == 0 || tsv {
                let run_start = i + 1;
                let is_tok = |b: u8| {
                    if tsv {
                        is_tsv_token_byte(b)
                    } else {
                        is_token_byte(b)
                    }
                };
                if run_start < window_end && is_tok(bytes[run_start]) {
                    let mut end = run_start + 1;
                    while end < bytes.len() && is_tok(bytes[end]) {
                        end += 1;
                    }
                    let run_len = end - run_start;
                    if (80..=2000).contains(&run_len)
                        && best
                            .as_ref()
                            .map_or(true, |current| run_len > current.len())
                    {
                        best = Some(String::from_utf8_lossy(&bytes[run_start..end]).into_owned());
                    }
                    i = end;
                    continue;
                }
            }
            i += 1;
        }
        search_from = marker_at + 1;
    }
    best
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'%' | b'.')
}

/// Token bytes as found in the TSV cookie store, where the value may
/// carry the `.ROBLOSECURITY` warning prefix punctuation.
fn is_tsv_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'_' | b'-' | b'%' | b'.' | b'|' | b':' | b'=' | b'/' | b'+'
        )
}

/// Exchange a `.ROBLOSECURITY` token for the authenticated username
/// with a single request. Every failure is a silent `None`; the token
/// stays in this local scope and is never part of an error or log.
fn username_from_token(token: &str) -> Option<String> {
    let agent = ureq::Agent::new_with_config(
        ureq::config::Config::builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(5)))
            .build(),
    );
    let mut response = agent
        .get("https://users.roblox.com/v1/users/authenticated")
        .header("Cookie", format!(".ROBLOSECURITY={token}"))
        .call()
        .ok()?;
    if !(200..300).contains(&response.status().as_u16()) {
        return None;
    }
    let mut bytes = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(64 * 1024)
        .read_to_end(&mut bytes)
        .ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let name = value.get("name")?.as_str()?;
    valid_username(name).then(|| name.to_string())
}

/// All files under `roots`, recursively. When `max_file_size` is set,
/// only files strictly smaller than it are collected. Directory
/// cycles (via symlinks) are cut by canonical-path tracking.
fn collect_files(roots: &[PathBuf], max_file_size: Option<u64>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut seen_files: HashSet<PathBuf> = HashSet::new();
    let mut seen_dirs: HashSet<PathBuf> = HashSet::new();
    let mut stack: Vec<PathBuf> = roots.to_vec();
    while let Some(dir) = stack.pop() {
        let key = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if !seen_dirs.insert(key) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if metadata.is_dir() {
                stack.push(path);
            } else if metadata.is_file() {
                if let Some(limit) = max_file_size {
                    if metadata.len() >= limit {
                        continue;
                    }
                }
                if seen_files.insert(path.clone()) {
                    out.push(path);
                }
            }
        }
    }
    out
}

fn modified(path: &Path) -> SystemTime {
    std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .unwrap_or(UNIX_EPOCH)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(tag: &str) -> TestDir {
            let n = COUNTER.fetch_add(1, Ordering::SeqCst);
            let unique = format!(
                "runt-accounts-test-{tag}-{}-{n}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            );
            let path = std::env::temp_dir().join(unique);
            std::fs::create_dir_all(&path).unwrap();
            TestDir(path)
        }

        fn cfg(&self) -> crate::config::Config {
            let mut cfg = crate::config::Config::default();
            cfg.set_install_dir(self.0.join("install").to_string_lossy().as_ref());
            cfg
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn test_instance(prefix_dir: &str) -> crate::instances::Instance {
        crate::instances::Instance {
            id: "alt".to_string(),
            name: "Alt".to_string(),
            executor: "vanilla".to_string(),
            prefix_dir: prefix_dir.to_string(),
            opiumware_lib: None,
            created_at: String::new(),
            account: None,
        }
    }

    fn write_player_log(prefix_dir: &str, name: &str, contents: &str) -> PathBuf {
        let home = crate::config::guest_home_for(prefix_dir);
        let logs = Path::new(&home).join("Library/Logs/RobloxPlayer");
        std::fs::create_dir_all(&logs).unwrap();
        let path = logs.join(name);
        std::fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn log_scan_logged_in_as() {
        let dir = TestDir::new("logged-in");
        let cfg = dir.cfg();
        let prefix_dir = dir.0.join("prefix").to_string_lossy().into_owned();
        write_player_log(
            &prefix_dir,
            "player.log",
            "2026-01-01 INFO logged in as Builderman99\n",
        );
        let got = detect_account(&cfg, &test_instance(&prefix_dir)).expect("detected from log");
        assert_eq!(got.username, "Builderman99");
        assert_eq!(got.source, "log");
    }

    #[test]
    fn log_scan_percent_encoded_join_ticket() {
        let dir = TestDir::new("encoded-ticket");
        let cfg = dir.cfg();
        let prefix_dir = dir.0.join("prefix").to_string_lossy().into_owned();
        // Real client join tickets are percent-encoded JSON with
        // escaped quotes; the username must still be found.
        write_player_log(
            &prefix_dir,
            "player.log",
            "2026-01-01 INFO [FLog::GameJoinUtil] BODY: {\"joinScriptUrl\":\"https://assetgame.roblox.com/Game/Join.ashx?ticket={\\\"UserId\\\"%3a42%2c\\\"UserName\\\"%3a\\\"Builderman99\\\"%2c\\\"IsMale\\\":true}\"}",
        );
        let got = detect_account(&cfg, &test_instance(&prefix_dir)).expect("detected from log");
        assert_eq!(got.username, "Builderman99");
        assert_eq!(got.source, "log");
    }

    #[test]
    fn log_scan_joined_the_game() {
        let dir = TestDir::new("joined");
        let cfg = dir.cfg();
        let prefix_dir = dir.0.join("prefix").to_string_lossy().into_owned();
        write_player_log(&prefix_dir, "player.log", "Builderman99 joined the game\n");
        let got = detect_account(&cfg, &test_instance(&prefix_dir)).expect("detected from log");
        assert_eq!(got.username, "Builderman99");
        assert_eq!(got.source, "log");
    }

    #[test]
    fn log_scan_blocklisted_name_rejected() {
        let dir = TestDir::new("blocklisted");
        let cfg = dir.cfg();
        let prefix_dir = dir.0.join("prefix").to_string_lossy().into_owned();
        write_player_log(&prefix_dir, "player.log", "Player joined the game\n");
        assert_eq!(detect_account(&cfg, &test_instance(&prefix_dir)), None);
    }

    #[test]
    fn no_logs_no_cookies_is_none() {
        let dir = TestDir::new("empty");
        let cfg = dir.cfg();
        let prefix_dir = dir.0.join("prefix").to_string_lossy().into_owned();
        assert_eq!(detect_account(&cfg, &test_instance(&prefix_dir)), None);
    }

    #[test]
    fn cookie_file_without_marker_is_none() {
        let dir = TestDir::new("cookie-no-marker");
        let cfg = dir.cfg();
        let prefix_dir = dir.0.join("prefix").to_string_lossy().into_owned();
        let home = crate::config::guest_home_for(&prefix_dir);
        let cookies = Path::new(&home).join("Library/Cookies");
        std::fs::create_dir_all(cookies.join("nested")).unwrap();
        std::fs::write(
            cookies.join("com.roblox.RobloxPlayer.binarycookies"),
            b"a cookie store with no marker in it at all",
        )
        .unwrap();
        std::fs::write(cookies.join("nested/random.dat"), b"also nothing here").unwrap();
        assert_eq!(detect_account(&cfg, &test_instance(&prefix_dir)), None);
    }

    #[test]
    fn extract_token_after_nul_longest_run() {
        // Direct extractor test on synthetic bytes; no network involved.
        let token = "A".repeat(120);
        let mut bytes = b"\0.ROBLOSECURITY\0".to_vec();
        bytes.extend_from_slice(token.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(b"short");
        assert_eq!(
            extract_security_token(&bytes).as_deref(),
            Some(token.as_str())
        );

        // A run not following a NUL separator does not count.
        let mut bytes = b".ROBLOSECURITY".to_vec();
        bytes.extend_from_slice("B".repeat(120).as_bytes());
        assert_eq!(extract_security_token(&bytes), None);

        // A run shorter than 80 chars does not count.
        let mut bytes = b".ROBLOSECURITY\0".to_vec();
        bytes.extend_from_slice("C".repeat(40).as_bytes());
        assert_eq!(extract_security_token(&bytes), None);
    }

    #[test]
    fn extract_token_after_tab_in_tsv_store() {
        // Direct extractor test on synthetic TSV bytes; no network.
        let token = format!("_|WARNING:-{}", "A".repeat(100));
        let mut bytes = b".roblox.com\t.ROBLOSECURITY\t".to_vec();
        bytes.extend_from_slice(token.as_bytes());
        bytes.extend_from_slice(b"\t/\tTRUE\t0\t1800000000");
        assert_eq!(
            extract_security_token(&bytes).as_deref(),
            Some(token.as_str())
        );
    }

    #[test]
    fn instance_serde_without_and_with_account() {
        use crate::instances::Instance;

        // Old records have no `account` field and must still load.
        let old = r#"{"id":"alt","name":"Alt","executor":"vanilla","prefix_dir":"/tmp/alt","opiumware_lib":null,"created_at":"2026-01-01T00:00:00Z"}"#;
        let parsed: Instance = serde_json::from_str(old).unwrap();
        assert_eq!(parsed.account, None);

        // Same through the on-disk loader used for instances.json.
        let dir = TestDir::new("serde-file");
        let cfg = dir.cfg();
        let path = crate::instances::instances_path(&cfg);
        std::fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
        std::fs::write(&path, format!("[{old}]")).unwrap();
        let loaded = crate::instances::load_instances(&cfg);
        assert_eq!(loaded[0].account, None);

        // Round-trip with an account keeps it.
        let mut with = parsed;
        with.account = Some("Builderman99".to_string());
        let body = serde_json::to_string(&with).unwrap();
        let round_tripped: Instance = serde_json::from_str(&body).unwrap();
        assert_eq!(round_tripped.account.as_deref(), Some("Builderman99"));
        assert_eq!(round_tripped, with);
    }

    #[test]
    fn refresh_persists_and_keeps_previous_on_none() {
        let dir = TestDir::new("refresh");
        let cfg = dir.cfg();
        let prefix_dir = dir.0.join("prefix").to_string_lossy().into_owned();
        write_player_log(&prefix_dir, "player.log", "logged in as Builderman99\n");
        let instance = test_instance(&prefix_dir);
        crate::instances::save_instances(&cfg, std::slice::from_ref(&instance)).unwrap();

        // Plain detection must not persist anything.
        assert!(detect_account(&cfg, &instance).is_some());
        let loaded = crate::instances::load_instances(&cfg);
        let stored = crate::instances::instance_by_id(&loaded, "alt").unwrap();
        assert_eq!(stored.account, None);

        let got = refresh_instance_account(&cfg, &instance).expect("refreshed");
        assert_eq!(got.username, "Builderman99");
        assert_eq!(got.source, "log");
        let loaded = crate::instances::load_instances(&cfg);
        let stored = crate::instances::instance_by_id(&loaded, "alt").unwrap();
        assert_eq!(stored.account.as_deref(), Some("Builderman99"));

        // An undetected refresh keeps the previously recorded account.
        let mut empty = instance.clone();
        empty.prefix_dir = dir.0.join("empty-prefix").to_string_lossy().into_owned();
        assert_eq!(refresh_instance_account(&cfg, &empty), None);
        let loaded = crate::instances::load_instances(&cfg);
        let stored = crate::instances::instance_by_id(&loaded, "alt").unwrap();
        assert_eq!(stored.account.as_deref(), Some("Builderman99"));
    }
}
