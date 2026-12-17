// SPDX-License-Identifier: GPL-3.0-or-later
//! Server-region popup: tail the newest Roblox log inside a prefix,
//! spot the game-server address when the client joins a server, and
//! show a desktop notification with its approximate location.
//!
//! Location comes from the ip-api.com free endpoint (no key, HTTP,
//! 45 requests/minute — the watcher looks up at most once per newly
//! seen server address, far below the limit). Everything here is
//! best-effort: a failed lookup, an unreachable server or a missing
//! notification daemon must never disturb a launch. Joins are also
//! recorded to `server-history.json` in the install dir for the
//! GUI's Servers page.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// A game server resolved from one log line.
#[derive(Clone, Debug)]
pub struct ServerInfo {
    /// Place id from the log line preceding the join, if any was seen.
    pub place_id: String,
    /// Job (server instance) id from the `! Joining game` line, if seen.
    pub job_id: String,
    /// Roblox user id from the GameJoinLoadTime line, if seen.
    pub user_id: String,
    pub ip: String,
    pub city: Option<String>,
    pub country: Option<String>,
    pub ping_ms: Option<u128>,
}

/// Extract a game-server IPv4 address from a log line. A candidate
/// counts when a connection keyword appears in the 60 characters
/// before it (or it follows an `ip=`/`ip:` marker); unrelated
/// addresses in the same line are ignored. Octets must be <= 255.
pub fn extract_server_ip(line: &str) -> Option<String> {
    let bytes = line.as_bytes();
    // ASCII-only lowering keeps byte indices aligned with `bytes`.
    let lower = line.to_ascii_lowercase();
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        // Not the middle of a longer dotted run.
        if i > 0 && (bytes[i - 1].is_ascii_digit() || bytes[i - 1] == b'.') {
            i += 1;
            continue;
        }
        match parse_ipv4_at(bytes, i) {
            Some((ip, end)) => {
                let is_five_part = end < bytes.len()
                    && bytes[end] == b'.'
                    && end + 1 < bytes.len()
                    && bytes[end + 1].is_ascii_digit();
                if !is_five_part && !is_nonpublic_ip(&ip) && has_server_keyword_before(&lower, i) {
                    return Some(ip);
                }
                i = end;
            }
            None => {
                i += 1;
            }
        }
    }
    None
}

/// Parse `a.b.c.d` starting at `start`; returns the normalized
/// address and the index just past it.
fn parse_ipv4_at(bytes: &[u8], start: usize) -> Option<(String, usize)> {
    let mut idx = start;
    let mut octets: Vec<u8> = Vec::with_capacity(4);
    for part in 0..4 {
        let begin = idx;
        let mut value: u32 = 0;
        while idx < bytes.len() && bytes[idx].is_ascii_digit() && idx - begin < 3 {
            value = value * 10 + u32::from(bytes[idx] - b'0');
            idx += 1;
        }
        // 1-3 digits, and a 4th digit would mean this is not an octet.
        if idx == begin || (idx < bytes.len() && bytes[idx].is_ascii_digit()) || value > 255 {
            return None;
        }
        octets.push(value as u8);
        if part < 3 {
            if idx >= bytes.len() || bytes[idx] != b'.' {
                return None;
            }
            idx += 1;
        }
    }
    Some((
        format!("{}.{}.{}.{}", octets[0], octets[1], octets[2], octets[3]),
        idx,
    ))
}

const SERVER_KEYWORDS: [&str; 8] = [
    "join", "server", "connect", "udp", "raknet", "peer", "session", "udmux",
];

/// True for private/loopback/link-local/CGNAT/unspecified addresses.
/// Roblox logs interleave the RCC internal address (e.g. `10.33.0.6`)
/// with the real public server IP; only the latter is worth a popup.
fn is_nonpublic_ip(ip: &str) -> bool {
    let mut parts = ip.split('.');
    let a = parts.next().and_then(|s| s.parse::<u16>().ok());
    let b = parts.next().and_then(|s| s.parse::<u16>().ok());
    let (a, b) = match (a, b) {
        (Some(a), Some(b)) => (a, b),
        _ => return true,
    };
    a == 0
        || a == 10
        || a == 127
        || (a == 172 && (16..=31).contains(&b))
        || (a == 192 && b == 168)
        || (a == 169 && b == 254)
        || (a == 100 && (64..=127).contains(&b))
}

fn has_server_keyword_before(lower: &str, ip_start: usize) -> bool {
    // 60 characters of context, on a char boundary.
    let mut begin = ip_start.saturating_sub(60);
    while begin > 0 && !lower.is_char_boundary(begin) {
        begin += 1;
    }
    let before = &lower[begin..ip_start];
    if before.contains("ip=") || before.contains("ip:") {
        return true;
    }
    SERVER_KEYWORDS.iter().any(|k| before.contains(k))
}

/// One-line notification body: `City, Country · 1.2.3.4 · ~42 ms`,
/// with missing pieces omitted.
pub fn format_notification(info: &ServerInfo) -> String {
    let mut parts: Vec<String> = Vec::new();
    let location = match (&info.city, &info.country) {
        (Some(city), Some(country)) => Some(format!("{city}, {country}")),
        (Some(city), None) => Some(city.clone()),
        (None, Some(country)) => Some(country.clone()),
        (None, None) => None,
    };
    if let Some(location) = location {
        if !location.is_empty() {
            parts.push(location);
        }
    }
    if !info.ip.is_empty() {
        parts.push(info.ip.clone());
    }
    if let Some(ping) = info.ping_ms {
        parts.push(format!("~{ping} ms"));
    }
    parts.join(" · ")
}

/// Look up the city/country for `ip` via ip-api.com's free JSON
/// endpoint (`http://ip-api.com/json/<ip>` — no key required;
/// 45 requests/minute, and the watcher dedupes to one lookup per
/// newly seen server). Private/loopback addresses short-circuit to
/// `None` without a network call, as do lookup failures.
pub fn lookup_geo(
    _cfg: &crate::config::Config,
    ip: &str,
) -> Option<(Option<String>, Option<String>)> {
    let addr: IpAddr = ip.parse().ok()?;
    let is_local = match addr {
        IpAddr::V4(v4) => v4.is_private() || v4.is_loopback() || v4.is_unspecified(),
        IpAddr::V6(v6) => v6.is_unique_local() || v6.is_loopback() || v6.is_unspecified(),
    };
    if is_local {
        return None;
    }
    let url = format!("http://ip-api.com/json/{ip}?fields=status,country,city");
    let body = crate::download::get_text(&url, 64 * 1024).ok()?;
    let v: serde_json::Value = serde_json::from_str(&body).ok()?;
    if v.get("status")?.as_str()? != "success" {
        return None;
    }
    let city = v.get("city").and_then(|x| x.as_str()).map(str::to_string);
    let country = v
        .get("country")
        .and_then(|x| x.as_str())
        .map(str::to_string);
    Some((city, country))
}

/// Extract a numeric place id from a log line (`placeId=1234`,
/// `placeId: 1234`, `"placeId":1234`, `PlaceID 1234`, …).
pub fn extract_place_id(line: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    let start = lower.find("placeid")? + "placeid".len();
    let rest = &line[start..];
    let mut digits = String::new();
    let mut seen_digit = false;
    for ch in rest.chars() {
        if ch.is_ascii_digit() {
            seen_digit = true;
            digits.push(ch);
        } else if seen_digit {
            break;
        } else if digits.is_empty() && !"=:\"' \t".contains(ch) {
            // Allow only separator/space between key and value.
            if !ch.is_ascii() {
                continue;
            }
            return None;
        }
        if digits.len() > 19 {
            break;
        }
    }
    if digits.is_empty() {
        None
    } else {
        Some(digits)
    }
}

/// Extract the job (server instance) id from a log line: either the
/// `! Joining game '<uuid>' place …` entry or the join-script status
/// JSON (`"jobId":"<uuid>"`, present on joins where the Joining line
/// is not emitted). Only the canonical 36-char dashed-hex uuid shape
/// is accepted.
pub fn extract_job_id(line: &str) -> Option<String> {
    fn uuid_at(line: &str, start: usize) -> Option<String> {
        let token: String = line[start..]
            .chars()
            .take_while(|c| c.is_ascii_hexdigit() || *c == '-')
            .collect();
        (token.len() == 36 && token.matches('-').count() == 4).then_some(token)
    }
    if let Some(pos) = line.find("Joining game '") {
        if let Some(token) = uuid_at(line, pos + "Joining game '".len()) {
            return Some(token);
        }
    }
    let pos = line.find("\"jobId\":\"")? + "\"jobId\":\"".len();
    uuid_at(line, pos)
}

/// Extract the Roblox user id from a GameJoinLoadTime log line
/// (`… userid:1868287044, …`).
pub fn extract_user_id(line: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    let start = lower.find("userid:")? + "userid:".len();
    let digits: String = line[start..]
        .chars()
        .skip_while(|c| *c == ' ')
        .take_while(|c| c.is_ascii_digit())
        .collect();
    (!digits.is_empty()).then_some(digits)
}

/// True for log lines emitted when leaving a game server: back to
/// the desktop app (`leaveUGCGameInternal`) and replication
/// teardown (`Time to disconnect replication data:`). Either may
/// appear without the other depending on how the session ended.
pub fn is_leave_line(line: &str) -> bool {
    line.contains("leaveUGCGameInternal") || line.contains("Time to disconnect replication data")
}

/// One recorded server join for the GUI's Servers page.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct ServerHistoryEntry {
    pub place_id: String,
    /// Job (server instance) id of the most recent join, when the
    /// watcher saw one. Empty for rows recorded before job capture.
    #[serde(default)]
    pub job_id: String,
    pub ip: String,
    pub city: Option<String>,
    pub country: Option<String>,
    /// Roblox game name for `place_id`, once enrichment resolved it.
    #[serde(default)]
    pub name: Option<String>,
    /// Roblox universe id for `place_id`, once enrichment resolved it.
    #[serde(default)]
    pub universe_id: Option<String>,
    /// RFC 3339 UTC timestamps.
    pub joined_at: String,
    pub last_seen_at: String,
}

/// `<install>/server-history.json`
pub fn history_path(cfg: &crate::config::Config) -> String {
    Path::new(&cfg.install_dir)
        .join("server-history.json")
        .to_string_lossy()
        .into_owned()
}

/// Collapse duplicate history entries to one row per place:
/// entries with a non-empty `place_id` are keyed by place alone
/// (the same game joined from servers in different regions is one
/// row), keeping the entry with the maximum `last_seen_at` (string
/// comparison works for RFC 3339; a tie keeps the later entry in
/// the vec). Place-less entries with no job id are IP sightings that
/// never became joins and are dropped. The result is sorted newest
/// `last_seen_at` first.
fn dedupe_history(entries: Vec<ServerHistoryEntry>) -> Vec<ServerHistoryEntry> {
    fn key_for(entry: &ServerHistoryEntry) -> (bool, String) {
        if !entry.place_id.is_empty() {
            (true, entry.place_id.clone())
        } else {
            (false, entry.ip.clone())
        }
    }
    let mut out: Vec<ServerHistoryEntry> = Vec::new();
    let mut index_by_key: HashMap<(bool, String), usize> = HashMap::new();
    for entry in entries {
        // Place-less, job-less rows are IP sightings that never became a
        // join (probe/transport addresses); they have no rejoin target.
        if entry.place_id.is_empty() && entry.job_id.is_empty() {
            continue;
        }
        let key = key_for(&entry);
        match index_by_key.get(&key) {
            Some(&idx) => {
                // `>=` so equal timestamps keep the later entry.
                if entry.last_seen_at >= out[idx].last_seen_at {
                    out[idx] = entry;
                }
            }
            None => {
                index_by_key.insert(key, out.len());
                out.push(entry);
            }
        }
    }
    out.sort_by(|a, b| b.last_seen_at.cmp(&a.last_seen_at));
    out
}

/// Load join history, deduped to one entry per place (see
/// [`dedupe_history`]) and sorted newest first; missing/invalid →
/// empty.
pub fn load_history(cfg: &crate::config::Config) -> Vec<ServerHistoryEntry> {
    let raw = match std::fs::read_to_string(history_path(cfg)) {
        Ok(raw) => raw,
        Err(_) => return Vec::new(),
    };
    let entries: Vec<ServerHistoryEntry> = serde_json::from_str(&raw).unwrap_or_default();
    dedupe_history(entries)
}

fn save_history(cfg: &crate::config::Config, entries: &[ServerHistoryEntry]) -> anyhow::Result<()> {
    use anyhow::Context as _;
    let path = history_path(cfg);
    let dir = Path::new(&path)
        .parent()
        .ok_or_else(|| anyhow::anyhow!("history path has no parent"))?
        .to_path_buf();
    std::fs::create_dir_all(&dir).context("create install dir for server history")?;
    let body = serde_json::to_string_pretty(entries)?;
    let tmp = dir.join(".server-history.json.tmp");
    std::fs::write(&tmp, body).context("write server history")?;
    std::fs::rename(&tmp, &path).context("save server history")?;
    Ok(())
}

/// Record (or refresh) one join, keyed by `place_id` (so the same
/// game on a different server IP updates the existing row,
/// preserving its enriched `name`/`universe_id`). Place-less
/// sightings are not recorded. Keeps at most 50 entries, newest
/// `last_seen_at` first.
pub fn record_join(cfg: &crate::config::Config, info: &ServerInfo, place_id: &str) {
    // Place-less sightings are not joins: without a place there is no
    // rejoin target, and recording them keyed by IP filled history with
    // probe/transport addresses. The watcher only calls this with a
    // known place.
    if place_id.is_empty() {
        return;
    }
    let now = crate::versions::now_rfc3339_utc();
    let mut entries = load_history(cfg);
    if let Some(existing) = entries.iter_mut().find(|e| e.place_id == place_id) {
        existing.ip = info.ip.clone();
        if !info.job_id.is_empty() {
            existing.job_id = info.job_id.clone();
        }
        existing.city = info.city.clone();
        existing.country = info.country.clone();
        existing.last_seen_at = now.clone();
    } else {
        entries.push(ServerHistoryEntry {
            place_id: place_id.to_string(),
            job_id: info.job_id.clone(),
            ip: info.ip.clone(),
            city: info.city.clone(),
            country: info.country.clone(),
            name: None,
            universe_id: None,
            joined_at: now.clone(),
            last_seen_at: now,
        });
    }
    // Defensive collapse (load already dedupes) in case the file
    // changed under us, then newest first and capped at 50.
    let mut entries = dedupe_history(entries);
    entries.sort_by(|a, b| b.last_seen_at.cmp(&a.last_seen_at));
    entries.truncate(50);
    let _ = save_history(cfg, &entries);
}

/// Remove one history entry by (place_id, ip).
pub fn remove_history_entry(
    cfg: &crate::config::Config,
    place_id: &str,
    ip: &str,
) -> anyhow::Result<()> {
    let mut entries = load_history(cfg);
    entries.retain(|e| !(e.place_id == place_id && e.ip == ip));
    save_history(cfg, &entries)
}

/// Clear all recorded joins.
pub fn clear_history(cfg: &crate::config::Config) -> anyhow::Result<()> {
    save_history(cfg, &[])
}

/// Rough reachability timing: a TCP connect to port 443, capped at
/// 3 s. This is not a game-protocol ping — Roblox servers speak UDP,
/// and a server with nothing listening on 443 reports `None` — but a
/// completed handshake still distinguishes nearby from far-away.
pub fn measure_ping(ip: &str) -> Option<u128> {
    let addr: IpAddr = ip.parse().ok()?;
    let socket = SocketAddr::new(addr, 443);
    let start = Instant::now();
    TcpStream::connect_timeout(&socket, Duration::from_secs(3)).ok()?;
    Some(start.elapsed().as_millis())
}

/// The newest `.log` file in the guest home of `prefix_dir`:
/// `Library/Logs/Roblox` (current clients), `Library/Logs/RobloxPlayer`
/// (older clients), top-level `Library/Logs`, then `Documents`.
pub fn latest_log_file(cfg: &crate::config::Config, prefix_dir: &str) -> Option<PathBuf> {
    let _ = cfg;
    let guest_home = crate::config::guest_home_for(prefix_dir);
    let home = Path::new(&guest_home);
    let dirs = [
        home.join("Library/Logs/Roblox"),
        home.join("Library/Logs/RobloxPlayer"),
        home.join("Library/Logs"),
        home.join("Documents"),
    ];
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for dir in &dirs {
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let is_log = path.extension().map(|ext| ext == "log").unwrap_or(false);
            if !is_log {
                continue;
            }
            let meta = match entry.metadata() {
                Ok(meta) if meta.is_file() => meta,
                _ => continue,
            };
            let modified = match meta.modified() {
                Ok(t) => t,
                Err(_) => continue,
            };
            let replace = match &best {
                None => true,
                Some((best_time, best_path)) => {
                    modified > *best_time || (modified == *best_time && path < *best_path)
                }
            };
            if replace {
                best = Some((modified, path));
            }
        }
    }
    best.map(|(_, path)| path)
}

/// Watch the newest log in `prefix_dir` on a background thread until
/// `cancel` is set, notifying once per newly seen server address.
/// The log is re-discovered every poll and a shrunk file (rotation)
/// restarts the read at offset zero. Adopted files are rescanned in
/// catch-up mode (see `spawn_with_events`).
pub fn spawn(
    cfg: crate::config::Config,
    prefix_dir: String,
    cancel: Arc<AtomicBool>,
) -> std::thread::JoinHandle<()> {
    spawn_with_callback(cfg, prefix_dir, cancel, |_| {})
}

/// Like [`spawn`], but `cb` receives a [`ServerInfo`] clone for every
/// newly seen server address (so a GUI overlay can track ping live).
pub fn spawn_with_callback(
    cfg: crate::config::Config,
    prefix_dir: String,
    cancel: Arc<AtomicBool>,
    cb: impl Fn(ServerInfo) + Send + 'static,
) -> std::thread::JoinHandle<()> {
    spawn_with_events(cfg, prefix_dir, cancel, cb, || {})
}

/// Like [`spawn_with_callback`], plus `on_leave`, invoked once per
/// game session when the client leaves a server (see
/// [`is_leave_line`]), so overlays/RPC can clear stale presence.
/// Join state resets on leave, so rejoining the same server emits a
/// fresh join.
///
/// When a log file is (re)adopted — watcher start, switch to a new
/// launch's file, rotation — it is rescanned from the start in
/// catch-up mode: joins are buffered and only the candidate still
/// open at EOF (no later leave line) is emitted, once, and only
/// when the file was freshly modified at adoption. This surfaces
/// sessions that joined before the watcher adopted their file
/// (cold browser launches join seconds after spawn, routinely
/// inside the old adopt-at-EOF skip window) without replaying
/// finished sessions as stale joins.
/// A join sighted while (re)adopting a log file, held back until
/// the adoption scan reaches EOF: emitted only if the file ends
/// mid-session. See [`spawn_with_events`].
struct ReplayJoin {
    place_id: String,
    job_id: String,
    user_id: String,
    ip: String,
}

pub fn spawn_with_events(
    cfg: crate::config::Config,
    prefix_dir: String,
    cancel: Arc<AtomicBool>,
    on_join: impl Fn(ServerInfo) + Send + 'static,
    on_leave: impl Fn() + Send + 'static,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut current: Option<PathBuf> = None;
        let mut offset: u64 = 0;
        let mut pending_ip: Option<String> = None;
        let mut pending_place: Option<String> = None;
        let mut pending_job: Option<String> = None;
        let mut pending_user: Option<String> = None;
        let mut emitted_jobs: HashSet<String> = HashSet::new();
        let mut emitted_this_session = false;
        let mut enriched_places: HashSet<String> = HashSet::new();
        // Adoption-scan state: while `catch_up`, anchored joins are
        // buffered in `replay_candidate` instead of emitted.
        let mut catch_up = false;
        let mut adopt_fresh = false;
        let mut replay_candidate: Option<ReplayJoin> = None;
        while !cancel.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_secs(1));
            if cancel.load(Ordering::SeqCst) {
                break;
            }
            // Re-discover every poll (a few directory reads): a
            // client launched a second ago must be adopted before
            // its join sequence scrolls past. The old
            // every-fifth-poll cadence plus adopt-at-EOF routinely
            // skipped cold browser launches, whose join lands
            // seconds after spawn — GUI launches join later, from
            // the executor UI, with the watcher already settled.
            if let Some(found) = latest_log_file(&cfg, &prefix_dir) {
                if current.as_deref() != Some(found.as_path()) {
                    offset = 0;
                    catch_up = true;
                    adopt_fresh = std::fs::metadata(&found)
                        .and_then(|m| m.modified())
                        .map(|t| {
                            t.elapsed()
                                .map(|d| d <= Duration::from_secs(120))
                                .unwrap_or(true)
                        })
                        .unwrap_or(false);
                    replay_candidate = None;
                    pending_ip = None;
                    pending_place = None;
                    pending_job = None;
                    pending_user = None;
                    emitted_jobs.clear();
                    emitted_this_session = false;
                    current = Some(found);
                }
            }
            let Some(path) = &current else {
                continue;
            };
            let len = match std::fs::metadata(path) {
                Ok(meta) => meta.len(),
                Err(_) => continue,
            };
            if len < offset {
                // Rotation (truncated/recreated file): rescan from
                // the start in catch-up mode, so a join written
                // right after truncation is not skipped either.
                offset = 0;
                catch_up = true;
                adopt_fresh = true;
                replay_candidate = None;
                pending_ip = None;
                pending_place = None;
                pending_job = None;
                pending_user = None;
                emitted_jobs.clear();
                emitted_this_session = false;
            }
            if len <= offset {
                continue;
            }
            let mut file = match std::fs::File::open(path) {
                Ok(file) => file,
                Err(_) => continue,
            };
            if file.seek(SeekFrom::Start(offset)).is_err() {
                continue;
            }
            let mut bytes = Vec::new();
            if file.read_to_end(&mut bytes).is_err() {
                continue;
            }
            offset += bytes.len() as u64;
            let text = String::from_utf8_lossy(&bytes);
            for line in text.lines() {
                if let Some(place) = extract_place_id(line) {
                    pending_place = Some(place);
                }
                if let Some(job) = extract_job_id(line) {
                    pending_job = Some(job);
                }
                if let Some(user) = extract_user_id(line) {
                    pending_user = Some(user);
                }
                if is_leave_line(line) {
                    // During a catch-up scan the leave only drops
                    // the buffered candidate; the GUI never showed
                    // that session, so no leave event.
                    if emitted_this_session && !catch_up {
                        on_leave();
                    }
                    emitted_this_session = false;
                    emitted_jobs.clear();
                    replay_candidate = None;
                    pending_ip = None;
                    pending_place = None;
                    pending_job = None;
                    pending_user = None;
                    continue;
                }
                if let Some(ip) = extract_server_ip(line) {
                    pending_ip = Some(ip);
                }
                // Emit exactly once per join, anchored on the
                // connection-accepted line. Other lines in a join
                // sequence (UDMUX, transport probes, join bodies) carry
                // IPs too; emitting on each sighting filled history and
                // RPC with duplicates and unrelated addresses.
                if !line.contains("Connection accepted") {
                    continue;
                }
                let ip = match extract_server_ip(line).or_else(|| pending_ip.clone()) {
                    Some(ip) => ip,
                    None => continue,
                };
                let place_id = pending_place.clone().unwrap_or_default();
                let job_id = pending_job.clone().unwrap_or_default();
                let key = if !job_id.is_empty() {
                    job_id.clone()
                } else {
                    format!("{place_id}|{ip}")
                };
                if !emitted_jobs.insert(key) {
                    continue;
                }
                emitted_this_session = true;
                if catch_up {
                    // Buffer until the adoption scan reaches EOF
                    // (below): emitted only if this session is
                    // still open there; a later leave line drops it.
                    replay_candidate = Some(ReplayJoin {
                        place_id: place_id.clone(),
                        job_id: job_id.clone(),
                        user_id: pending_user.clone().unwrap_or_default(),
                        ip,
                    });
                    continue;
                }
                let (city, country) = lookup_geo(&cfg, &ip).unwrap_or((None, None));
                let ping_ms = measure_ping(&ip);
                let info = ServerInfo {
                    place_id: place_id.clone(),
                    job_id: job_id.clone(),
                    user_id: pending_user.clone().unwrap_or_default(),
                    ip,
                    city,
                    country,
                    ping_ms,
                };
                if !place_id.is_empty() {
                    record_join(&cfg, &info, &place_id);
                }
                on_join(info.clone());
                let body = format_notification(&info);
                let _ = notify_rust::Notification::new()
                    .summary("Runt — server region")
                    .body(&body)
                    .show();
                // Enrich the just-recorded row with the game's name
                // and universe id on a detached thread: the network
                // lookups must never block this watcher loop. At
                // most once per place per watcher session — even
                // when the row already carries a name, the first
                // call still runs `resolve_game`'s cheap cache path
                // (fetching a missing thumbnail when needed).
                if !place_id.is_empty() && enriched_places.insert(place_id.clone()) {
                    let enrich_cfg = cfg.clone();
                    let place = place_id.clone();
                    std::thread::spawn(move || {
                        if let Some(game) = crate::games::resolve_game(&enrich_cfg, &place) {
                            let mut entries = load_history(&enrich_cfg);
                            if let Some(entry) = entries.iter_mut().find(|e| e.place_id == place) {
                                if !game.name.is_empty() {
                                    entry.name = Some(game.name.clone());
                                }
                                if !game.universe_id.is_empty() {
                                    entry.universe_id = Some(game.universe_id.clone());
                                }
                                let _ = save_history(&enrich_cfg, &entries);
                            }
                        }
                    });
                }
            }

            if catch_up {
                catch_up = false;
                // Catch-up emit: the adopted file ended mid-session
                // (no leave after the candidate join) and was fresh
                // at adoption, so that session is live — surface it
                // once. Record + on_join only: no desktop
                // notification or enrichment for a session that was
                // already running when its file was adopted.
                if adopt_fresh {
                    if let Some(candidate) = replay_candidate.take() {
                        let place_id = candidate.place_id.clone();
                        let (city, country) =
                            lookup_geo(&cfg, &candidate.ip).unwrap_or((None, None));
                        let ping_ms = measure_ping(&candidate.ip);
                        let info = ServerInfo {
                            place_id: candidate.place_id,
                            job_id: candidate.job_id,
                            user_id: candidate.user_id,
                            ip: candidate.ip,
                            city,
                            country,
                            ping_ms,
                        };
                        if !place_id.is_empty() {
                            record_join(&cfg, &info, &place_id);
                        }
                        on_join(info);
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;
    use std::time::{SystemTime, UNIX_EPOCH};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(tag: &str) -> TestDir {
            let n = COUNTER.fetch_add(1, Ordering::SeqCst);
            let unique = format!(
                "runt-serverwatch-test-{tag}-{}-{n}-{}",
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

    #[test]
    fn extract_keyword_lines() {
        assert_eq!(
            extract_server_ip("Joining server at 203.0.113.7 now"),
            Some("203.0.113.7".to_string())
        );
        assert_eq!(
            extract_server_ip("UDP connect to peer 198.51.100.23:5361"),
            Some("198.51.100.23".to_string())
        );
        assert_eq!(
            extract_server_ip("raknet session established 192.0.2.44"),
            Some("192.0.2.44".to_string())
        );
        assert_eq!(
            extract_server_ip("launch ip=203.0.113.99 end"),
            Some("203.0.113.99".to_string())
        );
        assert_eq!(
            extract_server_ip("address ip:198.51.100.4"),
            Some("198.51.100.4".to_string())
        );
    }

    #[test]
    fn extract_rejects_unrelated_and_invalid() {
        // An address with no connection keyword nearby is not a server.
        assert_eq!(
            extract_server_ip("Your public address is 203.0.113.7"),
            None
        );
        assert_eq!(extract_server_ip("version 1.2.3.4 released"), None);
        assert_eq!(extract_server_ip("no address here"), None);
        // Invalid octet.
        assert_eq!(extract_server_ip("join server 999.0.113.7"), None);
        assert_eq!(extract_server_ip("join server 203.0.113.256"), None);
        assert_eq!(extract_server_ip("join server 203.0.113"), None);
    }

    #[test]
    fn extract_keyword_must_be_within_60_chars() {
        let far = format!("join {} 203.0.113.7", "x".repeat(70));
        assert_eq!(extract_server_ip(&far), None);
        let near = "x".repeat(50) + " join 203.0.113.7";
        assert_eq!(extract_server_ip(&near), Some("203.0.113.7".to_string()));
    }

    #[test]
    fn format_notification_variants() {
        let full = ServerInfo {
            ip: "1.2.3.4".to_string(),
            place_id: String::new(),
            job_id: String::new(),
            user_id: String::new(),
            city: Some("Frankfurt".to_string()),
            country: Some("Germany".to_string()),
            ping_ms: Some(42),
        };
        assert_eq!(
            format_notification(&full),
            "Frankfurt, Germany · 1.2.3.4 · ~42 ms"
        );

        let no_geo = ServerInfo {
            ping_ms: Some(7),
            ..full.clone()
        };
        let no_geo = ServerInfo {
            city: None,
            country: None,
            ..no_geo
        };
        assert_eq!(format_notification(&no_geo), "1.2.3.4 · ~7 ms");

        let city_only = ServerInfo {
            country: None,
            ping_ms: None,
            ..full.clone()
        };
        assert_eq!(format_notification(&city_only), "Frankfurt · 1.2.3.4");

        let ping_only = ServerInfo {
            ip: String::new(),
            place_id: String::new(),
            job_id: String::new(),
            user_id: String::new(),
            city: None,
            country: None,
            ping_ms: Some(1),
        };
        assert_eq!(format_notification(&ping_only), "~1 ms");
    }

    #[test]
    fn lookup_geo_invalid_and_private_are_none() {
        let dir = TestDir::new("geo-none");
        let cfg = dir.cfg();
        // Invalid and private/loopback addresses short-circuit before
        // any network call.
        assert_eq!(lookup_geo(&cfg, "not-an-ip"), None);
        assert_eq!(lookup_geo(&cfg, "192.168.1.1"), None);
        assert_eq!(lookup_geo(&cfg, "127.0.0.1"), None);
        assert_eq!(lookup_geo(&cfg, "10.0.0.5"), None);
    }

    #[test]
    fn extract_place_id_variants() {
        assert_eq!(
            extract_place_id("Joining placeId=1818 now"),
            Some("1818".to_string())
        );
        assert_eq!(
            extract_place_id("\"placeId\": 92058734"),
            Some("92058734".to_string())
        );
        assert_eq!(extract_place_id("PlaceID 12345"), Some("12345".to_string()));
        assert_eq!(extract_place_id("no id here"), None);
        assert_eq!(extract_place_id("placeId=abc"), None);
    }

    #[test]
    fn history_roundtrip_upsert_and_remove() {
        let dir = TestDir::new("history");
        let cfg = dir.cfg();
        assert!(load_history(&cfg).is_empty());
        let info = ServerInfo {
            ip: "203.0.113.7".to_string(),
            place_id: String::new(),
            job_id: String::new(),
            user_id: String::new(),
            city: Some("Frankfurt".to_string()),
            country: Some("Germany".to_string()),
            ping_ms: Some(42),
        };
        record_join(&cfg, &info, "1818");
        let loaded = load_history(&cfg);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].place_id, "1818");
        assert_eq!(loaded[0].city.as_deref(), Some("Frankfurt"));
        assert!(!loaded[0].joined_at.is_empty());
        // Upsert: same place+ip updates in place, still one entry.
        let mut info2 = info.clone();
        info2.city = Some("Ashburn".to_string());
        record_join(&cfg, &info2, "1818");
        let loaded = load_history(&cfg);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].city.as_deref(), Some("Ashburn"));
        // Remove + clear.
        remove_history_entry(&cfg, "1818", "203.0.113.7").unwrap();
        assert!(load_history(&cfg).is_empty());
        record_join(&cfg, &info, "92058734");
        clear_history(&cfg).unwrap();
        assert!(load_history(&cfg).is_empty());
    }

    #[test]
    fn load_history_dedupes_same_place_across_ips() {
        let dir = TestDir::new("history-dedupe-load");
        let cfg = dir.cfg();
        // Duplicates for one place from different regions (Dallas /
        // Barueri / Kuala Lumpur), a same-timestamp pair where the
        // later row wins, and place-less/job-less junk rows that must
        // be dropped. The newest row for place 1818 carries enriched
        // fields; the others omit them entirely (serde defaults).
        let body = r#"[
            {"place_id":"1818","ip":"1.1.1.1","city":"Dallas","country":"United States","joined_at":"2026-01-01T00:00:00Z","last_seen_at":"2026-01-01T00:00:00Z"},
            {"place_id":"1818","ip":"2.2.2.2","city":"Barueri","country":"Brazil","name":"Natural Disaster Survival","universe_id":"4879497","joined_at":"2026-01-01T00:00:00Z","last_seen_at":"2026-01-03T00:00:00Z"},
            {"place_id":"1818","ip":"3.3.3.3","city":"Kuala Lumpur","country":"Malaysia","joined_at":"2026-01-01T00:00:00Z","last_seen_at":"2026-01-02T00:00:00Z"},
            {"place_id":"92058734","ip":"4.4.4.4","city":"Frankfurt","country":"Germany","joined_at":"2026-01-04T00:00:00Z","last_seen_at":"2026-01-04T00:00:00Z"},
            {"place_id":"","ip":"9.9.9.9","city":"Ashburn","country":"United States","joined_at":"2026-01-05T00:00:00Z","last_seen_at":"2026-01-05T00:00:00Z"},
            {"place_id":"555","ip":"5.5.5.5","city":"First","country":"X","joined_at":"2026-01-02T00:00:00Z","last_seen_at":"2026-01-02T00:00:00Z"},
            {"place_id":"555","ip":"6.6.6.6","city":"Second","country":"Y","joined_at":"2026-01-02T00:00:00Z","last_seen_at":"2026-01-02T00:00:00Z"}
        ]"#;
        let path = history_path(&cfg);
        std::fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
        std::fs::write(&path, body).unwrap();

        let loaded = load_history(&cfg);
        assert_eq!(
            loaded.len(),
            3,
            "one row per place; place-less/job-less rows dropped: {loaded:?}"
        );
        // Sorted newest last_seen_at first.
        assert_eq!(loaded[0].place_id, "92058734");
        assert_eq!(loaded[1].place_id, "1818");
        // Newest duplicate wins wholesale, enriched fields included.
        assert_eq!(loaded[1].ip, "2.2.2.2");
        assert_eq!(loaded[1].city.as_deref(), Some("Barueri"));
        assert_eq!(loaded[1].name.as_deref(), Some("Natural Disaster Survival"));
        assert_eq!(loaded[1].universe_id.as_deref(), Some("4879497"));
        // Tie on last_seen_at: the later entry in the file wins.
        assert_eq!(loaded[2].place_id, "555");
        assert_eq!(loaded[2].city.as_deref(), Some("Second"));
        assert_eq!(loaded[2].ip, "6.6.6.6");
    }

    #[test]
    fn record_join_upserts_across_ips_preserving_name() {
        let dir = TestDir::new("history-upsert-ips");
        let cfg = dir.cfg();
        let dallas = ServerInfo {
            ip: "1.1.1.1".to_string(),
            place_id: String::new(),
            job_id: String::new(),
            user_id: String::new(),
            city: Some("Dallas".to_string()),
            country: Some("United States".to_string()),
            ping_ms: None,
        };
        record_join(&cfg, &dallas, "1818");
        // Simulate watcher enrichment having landed on the row.
        let mut entries = load_history(&cfg);
        entries[0].name = Some("Natural Disaster Survival".to_string());
        entries[0].universe_id = Some("4879497".to_string());
        save_history(&cfg, &entries).unwrap();

        let kl = ServerInfo {
            ip: "3.3.3.3".to_string(),
            place_id: String::new(),
            job_id: String::new(),
            user_id: String::new(),
            city: Some("Kuala Lumpur".to_string()),
            country: Some("Malaysia".to_string()),
            ping_ms: None,
        };
        record_join(&cfg, &kl, "1818");
        let loaded = load_history(&cfg);
        assert_eq!(
            loaded.len(),
            1,
            "same place, new ip must upsert: {loaded:?}"
        );
        assert_eq!(loaded[0].ip, "3.3.3.3");
        assert_eq!(loaded[0].city.as_deref(), Some("Kuala Lumpur"));
        assert_eq!(loaded[0].country.as_deref(), Some("Malaysia"));
        assert_eq!(loaded[0].name.as_deref(), Some("Natural Disaster Survival"));
        assert_eq!(loaded[0].universe_id.as_deref(), Some("4879497"));
    }

    #[test]
    fn record_join_without_place_is_not_recorded() {
        let dir = TestDir::new("history-empty-place");
        let cfg = dir.cfg();
        let info = ServerInfo {
            ip: "9.9.9.9".to_string(),
            place_id: String::new(),
            job_id: String::new(),
            user_id: String::new(),
            city: Some("Ashburn".to_string()),
            country: None,
            ping_ms: None,
        };
        record_join(&cfg, &info, "");
        let loaded = load_history(&cfg);
        assert!(
            loaded.is_empty(),
            "place-less sighting recorded: {loaded:?}"
        );
    }

    #[test]
    fn latest_log_file_none_on_empty_prefix() {
        let dir = TestDir::new("log-none");
        let cfg = dir.cfg();
        let prefix = dir.0.join("prefix");
        assert_eq!(
            latest_log_file(&cfg, prefix.to_string_lossy().as_ref()),
            None
        );
    }

    #[test]
    fn latest_log_file_picks_newest_log() {
        let dir = TestDir::new("log-newest");
        let cfg = dir.cfg();
        let prefix = dir.0.join("prefix");
        let home = crate::config::guest_home_for(prefix.to_string_lossy().as_ref());
        let roblox_logs = Path::new(&home).join("Library/Logs/RobloxPlayer");
        std::fs::create_dir_all(&roblox_logs).unwrap();
        std::fs::write(roblox_logs.join("old.log"), "old").unwrap();
        let newest = roblox_logs.join("new.log");
        std::fs::write(&newest, "new").unwrap();
        std::fs::write(roblox_logs.join("ignored.txt"), "x").unwrap();
        assert_eq!(
            latest_log_file(&cfg, prefix.to_string_lossy().as_ref()),
            Some(newest)
        );
    }

    #[test]
    fn extract_skips_private_rcc_address() {
        // Real 0.748 client lines: the internal RCC address must not be
        // picked, and the public UDMUX/server address must be.
        let joining = "2026-12-11T08:01:21.404Z,67.404655,f1480000,6 [FLog::Output] ! Joining game 'b90be3f3' place 142823291 at 10.33.0.6";
        assert_eq!(extract_server_ip(joining), None);
        let udmux = "2026-12-11T08:01:21.414Z,67.414192,f1f90000,7 [FLog::Network] UDMUX Address = 128.116.86.33, Port = 56007 | RCC Server Address = 10.33.0.6, Port = 56007";
        assert_eq!(extract_server_ip(udmux), Some("128.116.86.33".to_string()));
        let creating = "2026-12-11T08:01:21.414Z,67.414780,f1f90000,6,Info [DFLog::RbxTransportRnaExp] Creating connection to 128.116.86.33:56007";
        assert_eq!(
            extract_server_ip(creating),
            Some("128.116.86.33".to_string())
        );
        assert_eq!(
            extract_place_id("Joining game 'x' place 142823291 at 10.33.0.6"),
            None
        );
        assert_eq!(
            extract_place_id("body {\"placeId\":142823291,\"gameJoinAttemptId\":\"x\"}"),
            Some("142823291".to_string())
        );
    }

    #[test]
    fn latest_log_file_finds_roblox_subdir() {
        let dir = TestDir::new("log-roblox-subdir");
        let cfg = dir.cfg();
        let prefix = dir.0.join("prefix");
        let home = crate::config::guest_home_for(prefix.to_string_lossy().as_ref());
        let roblox_logs = Path::new(&home).join("Library/Logs/Roblox");
        std::fs::create_dir_all(&roblox_logs).unwrap();
        let newest = roblox_logs.join("0.748.0_Player_last.log");
        std::fs::write(&newest, "x").unwrap();
        assert_eq!(
            latest_log_file(&cfg, prefix.to_string_lossy().as_ref()),
            Some(newest)
        );
    }

    #[test]
    fn extract_job_and_user_id_variants() {
        assert_eq!(
            extract_job_id(
                "! Joining game 'e918b0c6-befc-47b4-81c0-f5f25a247f02' place 142823291 at 10.33.0.6"
            ),
            Some("e918b0c6-befc-47b4-81c0-f5f25a247f02".to_string())
        );
        assert_eq!(extract_job_id("! Joining game 'job' place 1"), None);
        assert_eq!(
            extract_job_id(
                "status code: {\"jobId\":\"a6fa7460-61f9-401d-81e5-e1ebcf6b7c78\",\"status\":2}"
            ),
            Some("a6fa7460-61f9-401d-81e5-e1ebcf6b7c78".to_string())
        );
        assert_eq!(extract_job_id("no join here"), None);
        assert_eq!(
            extract_user_id(
                "Report game_join_loadtime: placeid:142823291, userid:1868287044, sid:x"
            ),
            Some("1868287044".to_string())
        );
        assert_eq!(extract_user_id("userid: 42"), Some("42".to_string()));
        assert_eq!(extract_user_id("FollowUserId:null"), None);
        assert_eq!(extract_user_id("nothing here"), None);
        assert!(is_leave_line(
            "[FLog::SingleSurfaceApp] leaveUGCGameInternal"
        ));
        assert!(is_leave_line(
            "[FLog::Network] Time to disconnect replication data: 0.468400"
        ));
        assert!(!is_leave_line(
            "[FLog::Network] UDMUX Address = 128.116.86.33"
        ));
    }

    #[test]
    fn watcher_catch_up_emits_open_session_once() {
        let dir = TestDir::new("watch-e2e");
        let cfg = dir.cfg();
        let prefix = dir.0.join("prefix");
        let home = crate::config::guest_home_for(prefix.to_string_lossy().as_ref());
        let roblox_logs = Path::new(&home).join("Library/Logs/Roblox");
        std::fs::create_dir_all(&roblox_logs).unwrap();
        let log_path = roblox_logs.join("game.log");
        // A complete join sequence already in the file before the
        // watcher starts, with no leave after it: the session is
        // still open, so adoption catches it up exactly once.
        std::fs::write(
            &log_path,
            "2026-12-11T08:01:20.850Z,66.8,abc,6,Info [FLog::GameJoinUtil] BODY: {\"placeId\":142823291}\n\
             2026-12-11T08:01:21.404Z,67.4,def,6 [FLog::Output] ! Joining game '11111111-2222-3333-4444-555555555555' place 142823291 at 10.33.0.6\n\
             2026-12-11T08:01:21.414Z,67.4,def,7 [FLog::Network] UDMUX Address = 128.116.86.33, Port = 56007 | RCC Server Address = 10.33.0.6, Port = 56007\n\
             2026-12-11T08:01:21.420Z,67.4,def,6 [FLog::NetworkClient] Connection accepted from 128.116.86.33|56007\n",
        )
        .unwrap();
        let append = |text: &str| {
            use std::io::Write as _;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&log_path)
                .unwrap();
            f.write_all(text.as_bytes()).unwrap();
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(std::sync::Mutex::new(Vec::<ServerInfo>::new()));
        let seen_cb = seen.clone();
        let leaves = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let leaves_cb = leaves.clone();
        let handle = spawn_with_events(
            cfg.clone(),
            prefix.to_string_lossy().into_owned(),
            cancel.clone(),
            move |info| {
                seen_cb.lock().unwrap().push(info);
            },
            move || {
                leaves_cb.fetch_add(1, Ordering::SeqCst);
            },
        );
        // Catch-up: the pre-existing still-open join emits exactly
        // once (geo/ping lookups make this asynchronous).
        let mut caught_up = false;
        for _ in 0..60 {
            std::thread::sleep(Duration::from_millis(250));
            if !seen.lock().unwrap().is_empty() {
                caught_up = true;
                break;
            }
        }
        assert!(caught_up, "watcher did not catch up the open session");
        assert_eq!(
            seen.lock().unwrap().len(),
            1,
            "catch-up must emit exactly once: {:?}",
            seen.lock().unwrap()
        );
        assert_eq!(
            seen.lock().unwrap()[0].job_id,
            "11111111-2222-3333-4444-555555555555",
            "catch-up emit should carry the pre-existing job: {:?}",
            seen.lock().unwrap()
        );
        // A live join sequence emits exactly once, anchored on the
        // connection-accepted line.
        append(
            "2026-12-11T08:03:20.850Z,66.8,abc,6,Info [FLog::GameJoinUtil] BODY: {\"placeId\":142823291}\n\
             2026-12-11T08:03:21.404Z,67.4,def,6 [FLog::Output] ! Joining game 'e918b0c6-befc-47b4-81c0-f5f25a247f02' place 142823291 at 10.33.0.6\n\
             2026-12-11T08:03:21.410Z,67.4,def,6 [FLog::GameJoinLoadTime] Report game_join_loadtime: placeid:142823291, userid:1868287044, sid:x\n\
             2026-12-11T08:03:21.414Z,67.4,def,7 [FLog::Network] UDMUX Address = 128.116.86.33, Port = 56007 | RCC Server Address = 10.33.0.6, Port = 56007\n\
             2026-12-11T08:03:21.420Z,67.4,def,6 [FLog::NetworkClient] Connection accepted from 128.116.86.33|56007\n",
        );
        let mut found = false;
        for _ in 0..60 {
            std::thread::sleep(Duration::from_millis(250));
            if seen.lock().unwrap().len() >= 2 {
                found = true;
                break;
            }
        }
        assert!(found, "watcher should emit the live join");
        // Junk sightings (another UDMUX address with no anchor line, a
        // duplicate anchor for the same job) must not emit again.
        append(
            "2026-12-11T08:03:25.414Z,67.4,def,7 [FLog::Network] UDMUX Address = 128.116.44.33, Port = 56007 | RCC Server Address = 10.33.0.6, Port = 56007\n\
             2026-12-11T08:03:26.420Z,67.4,def,6 [FLog::NetworkClient] Connection accepted from 128.116.86.33|56007\n",
        );
        std::thread::sleep(Duration::from_millis(2500));
        assert_eq!(
            seen.lock().unwrap().len(),
            2,
            "junk/duplicate lines must not emit: {:?}",
            seen.lock().unwrap()
        );
        // Leave fires once for both leave lines; rejoining the same
        // place (new job) afterwards emits a fresh join.
        append(
            "2026-12-11T08:04:21.414Z,127.4,def,6 [FLog::SingleSurfaceApp] leaveUGCGameInternal\n\
             2026-12-11T08:04:21.464Z,127.4,def,7 [FLog::Network] Time to disconnect replication data: 0.468400\n",
        );
        append(
            "2026-12-11T08:04:30.850Z,136.8,abc,6,Info [FLog::GameJoinUtil] BODY: {\"placeId\":142823291}\n\
             2026-12-11T08:04:31.404Z,137.4,def,6 [FLog::Output] ! Joining game 'a6fa7460-61f9-401d-81e5-e1ebcf6b7c78' place 142823291 at 10.33.0.6\n\
             2026-12-11T08:04:31.414Z,137.4,def,7 [FLog::Network] UDMUX Address = 128.116.86.33, Port = 56007 | RCC Server Address = 10.33.0.6, Port = 56007\n\
             2026-12-11T08:04:31.420Z,137.4,def,6 [FLog::NetworkClient] Connection accepted from 128.116.86.33|56007\n",
        );
        let mut rejoined = false;
        for _ in 0..60 {
            std::thread::sleep(Duration::from_millis(250));
            if seen.lock().unwrap().len() >= 3 {
                rejoined = true;
                break;
            }
        }
        cancel.store(true, Ordering::SeqCst);
        let _ = handle.join();
        assert!(rejoined, "rejoin after leave should re-emit");
        let seen = seen.lock().unwrap();
        assert_eq!(leaves.load(Ordering::SeqCst), 1);
        assert_eq!(
            seen[0].job_id, "11111111-2222-3333-4444-555555555555",
            "first emit should be the catch-up of the pre-existing job: {seen:?}"
        );
        assert_eq!(
            seen[1].job_id, "e918b0c6-befc-47b4-81c0-f5f25a247f02",
            "second emit should carry the first live job: {seen:?}"
        );
        assert_eq!(seen[1].user_id, "1868287044");
        assert_eq!(
            seen[2].job_id, "a6fa7460-61f9-401d-81e5-e1ebcf6b7c78",
            "third emit should carry the rejoin job: {seen:?}"
        );
        // History holds exactly the one place row, updated by the
        // rejoin; no place-less junk rows.
        let history = load_history(&cfg);
        assert_eq!(history.len(), 1, "history: {history:?}");
        assert_eq!(history[0].place_id, "142823291");
        assert_eq!(history[0].ip, "128.116.86.33");
        assert_eq!(history[0].job_id, "a6fa7460-61f9-401d-81e5-e1ebcf6b7c78");
    }

    #[test]
    fn watcher_no_emit_for_finished_session_in_existing_log() {
        // A pre-existing log whose session ended (leave lines after
        // the join) must not catch up: replaying it would resurrect
        // a stale presence. Live tailing works afterwards.
        let dir = TestDir::new("watch-finished");
        let cfg = dir.cfg();
        let prefix = dir.0.join("prefix");
        let home = crate::config::guest_home_for(prefix.to_string_lossy().as_ref());
        let roblox_logs = Path::new(&home).join("Library/Logs/Roblox");
        std::fs::create_dir_all(&roblox_logs).unwrap();
        let log_path = roblox_logs.join("game.log");
        std::fs::write(
            &log_path,
            "2026-12-11T08:01:20.850Z,66.8,abc,6,Info [FLog::GameJoinUtil] BODY: {\"placeId\":142823291}\n\
             2026-12-11T08:01:21.404Z,67.4,def,6 [FLog::Output] ! Joining game '11111111-2222-3333-4444-555555555555' place 142823291 at 10.33.0.6\n\
             2026-12-11T08:01:21.414Z,67.4,def,7 [FLog::Network] UDMUX Address = 128.116.86.33, Port = 56007 | RCC Server Address = 10.33.0.6, Port = 56007\n\
             2026-12-11T08:01:21.420Z,67.4,def,6 [FLog::NetworkClient] Connection accepted from 128.116.86.33|56007\n\
             2026-12-11T08:05:21.414Z,307.4,def,6 [FLog::SingleSurfaceApp] leaveUGCGameInternal\n\
             2026-12-11T08:05:21.464Z,307.4,def,7 [FLog::Network] Time to disconnect replication data: 0.468400\n",
        )
        .unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(std::sync::Mutex::new(Vec::<ServerInfo>::new()));
        let seen_cb = seen.clone();
        let leaves = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let leaves_cb = leaves.clone();
        let handle = spawn_with_events(
            cfg.clone(),
            prefix.to_string_lossy().into_owned(),
            cancel.clone(),
            move |info| {
                seen_cb.lock().unwrap().push(info);
            },
            move || {
                leaves_cb.fetch_add(1, Ordering::SeqCst);
            },
        );
        std::thread::sleep(Duration::from_millis(2500));
        assert!(
            seen.lock().unwrap().is_empty(),
            "finished session must not catch up: {:?}",
            seen.lock().unwrap()
        );
        assert_eq!(
            leaves.load(Ordering::SeqCst),
            0,
            "replayed leave must not fire on_leave"
        );
        // A live join appended afterwards emits normally.
        {
            use std::io::Write as _;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&log_path)
                .unwrap();
            f.write_all(
                "2026-12-11T08:10:20.850Z,400.8,abc,6,Info [FLog::GameJoinUtil] BODY: {\"placeId\":142823291}\n\
                 2026-12-11T08:10:21.404Z,401.4,def,6 [FLog::Output] ! Joining game 'e918b0c6-befc-47b4-81c0-f5f25a247f02' place 142823291 at 10.33.0.6\n\
                 2026-12-11T08:10:21.414Z,401.4,def,7 [FLog::Network] UDMUX Address = 128.116.86.33, Port = 56007 | RCC Server Address = 10.33.0.6, Port = 56007\n\
                 2026-12-11T08:10:21.420Z,401.4,def,6 [FLog::NetworkClient] Connection accepted from 128.116.86.33|56007\n"
                    .as_bytes(),
            )
            .unwrap();
        }
        let mut found = false;
        for _ in 0..60 {
            std::thread::sleep(Duration::from_millis(250));
            if !seen.lock().unwrap().is_empty() {
                found = true;
                break;
            }
        }
        cancel.store(true, Ordering::SeqCst);
        let _ = handle.join();
        assert!(found, "live join after adoption should emit");
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1, "exactly one live emit: {seen:?}");
        assert_eq!(seen[0].job_id, "e918b0c6-befc-47b4-81c0-f5f25a247f02");
    }

    #[test]
    fn ping_invalid_ip_is_none() {
        assert_eq!(measure_ping("not-an-ip"), None);
    }
}
