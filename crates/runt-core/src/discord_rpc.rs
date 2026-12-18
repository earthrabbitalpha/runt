// SPDX-License-Identifier: GPL-3.0-or-later
//! Discord Rich Presence over the local IPC socket (`discord-ipc-0`).
//!
//! Speaks Discord's local RPC protocol directly (8-byte little-endian
//! opcode/length framing over a Unix socket): handshake with a client id,
//! then `SET_ACTIVITY` frames. No external crate and no network beyond
//! the local Discord client; when Discord is not running the service
//! thread quietly retries a few seconds apart.
//!
//! The GUI owns one service thread per app session and drives it with
//! [`Command`]s: settings snapshots, game joins (from the server
//! watcher) and clears. Game-name resolution runs on a short-lived
//! thread per join so the socket loop never blocks on HTTP; the first
//! activity for a join uses the "Roblox" fallback and is replaced once
//! the name resolves.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::config::Config;

/// Roblox's official Discord application id. Activities sent with it
/// render with Roblox's own artwork/name on the profile.
pub const OFFICIAL_CLIENT_ID: &str = "363445589247131668";

/// `{title}` template variable: the headline this presence runs under.
pub const TITLE: &str = "Roblox on Linux, with Runt";

/// Reconnect cadence while Discord is unreachable.
const RETRY_DELAY: Duration = Duration::from_secs(5);
/// Handshake deadline.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(3);
/// Socket read timeout; the service loop polls at this cadence.
const READ_TIMEOUT: Duration = Duration::from_millis(100);
/// Sanity cap on one IPC frame (Discord frames here are tiny).
const MAX_FRAME: usize = 1 << 20;

const OP_HANDSHAKE: u32 = 0;
const OP_FRAME: u32 = 1;
const OP_CLOSE: u32 = 2;
const OP_PING: u32 = 3;
const OP_PONG: u32 = 4;

/// User-customisable presence settings (persisted by the GUI).
#[derive(Clone, Debug, PartialEq)]
pub struct RpcSettings {
    pub enabled: bool,
    /// Discord application id; empty/non-numeric falls back to
    /// [`OFFICIAL_CLIENT_ID`].
    pub client_id: String,
    /// `details` line template. Placeholders: `{game}`, `{place_id}`,
    /// `{place}`, `{job_id}`, `{job}`, `{universe_id}`, `{location}`,
    /// `{city}`, `{country}`, `{ping}`, `{server}`, `{ip}`, `{user_id}`,
    /// `{username}`, `{display_name}`, `{elapsed}`, `{title}`,
    /// `{platform}`, `{app_id}`/`{client_id}`, `{icon}`/`{game_icon}`,
    /// `{avatar}`/`{user_avatar}`.
    pub details: String,
    /// `state` line template (same placeholders). Empty renders omit
    /// the field entirely.
    pub state: String,
    /// Stamp the activity with the join time so Discord shows elapsed
    /// play time.
    pub show_elapsed: bool,
    /// Use the game's icon thumbnail as the large presence image.
    pub show_game_icon: bool,
    /// Use the player's Roblox avatar/name as the small presence image.
    pub show_account: bool,
    /// Show "Join server" / "See game page" buttons.
    pub show_buttons: bool,
}

impl Default for RpcSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            client_id: OFFICIAL_CLIENT_ID.to_string(),
            details: "{title} — {game}".to_string(),
            state: "{location}".to_string(),
            show_elapsed: true,
            show_game_icon: true,
            show_account: false,
            show_buttons: true,
        }
    }
}

impl RpcSettings {
    /// The effective client id: the configured one trimmed, or the
    /// official Roblox id when it is empty or not all digits.
    pub fn effective_client_id(&self) -> &str {
        let id = self.client_id.trim();
        if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) {
            id
        } else {
            OFFICIAL_CLIENT_ID
        }
    }
}

/// One game-server sighting, as reported by the server watcher.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct JoinInfo {
    pub place_id: String,
    /// Job (server instance) id, for the join-server button.
    pub job_id: String,
    /// Current player's Roblox user id, if the watcher saw one.
    pub user_id: String,
    pub ip: String,
    pub city: Option<String>,
    pub country: Option<String>,
    pub ping_ms: Option<u128>,
    /// Which executor/client launched this session (e.g. "vanilla", "opiumware").
    pub executor: String,
}

impl JoinInfo {
    /// "Amsterdam, Netherlands" / "Amsterdam" / "Netherlands" / "".
    pub fn location(&self) -> String {
        match (self.city.as_deref(), self.country.as_deref()) {
            (Some(city), Some(country)) => format!("{city}, {country}"),
            (Some(city), None) => city.to_string(),
            (None, Some(country)) => country.to_string(),
            (None, None) => String::new(),
        }
    }
}

/// Commands understood by the RPC service thread.
#[derive(Clone, Debug)]
pub enum Command {
    /// Replace the active settings (enable/disable, templates, client id).
    SetSettings(RpcSettings),
    /// A game server was sighted; show presence for it.
    Join(JoinInfo),
    /// The game session ended; clear the presence.
    Clear,
    /// Internal: a resolver thread finished looking up game/user
    /// profile data for a join.
    ProfileResolved {
        place_id: String,
        user_id: String,
        game_name: Option<String>,
        universe_id: Option<String>,
        icon_url: Option<String>,
        user_name: Option<String>,
        display_name: Option<String>,
        avatar_url: Option<String>,
    },
}

/// Activity currently being shown, with its template variables.
#[derive(Clone, Debug)]
struct Source {
    join: JoinInfo,
    game_name: Option<String>,
    universe_id: Option<String>,
    icon_url: Option<String>,
    user_name: Option<String>,
    display_name: Option<String>,
    avatar_url: Option<String>,
    started_epoch: u64,
}

fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Outcome of applying a [`JoinInfo`] to an existing [`Source`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JoinOutcome {
    /// Same session (or same game on a new server): the existing
    /// source was updated in place.
    Applied { changed: bool, needs_resolve: bool },
    /// A different game: the caller must replace the source.
    Replace,
}

impl Source {
    fn new(join: JoinInfo) -> Self {
        Source {
            join,
            game_name: None,
            universe_id: None,
            icon_url: None,
            user_name: None,
            display_name: None,
            avatar_url: None,
            started_epoch: now_epoch(),
        }
    }

    /// True when `join` describes the session already being shown:
    /// the same job id when both sides carry one, otherwise the same
    /// place on the same server.
    fn same_session(&self, join: &JoinInfo) -> bool {
        let cur = &self.join;
        if !cur.job_id.is_empty() && !join.job_id.is_empty() {
            cur.job_id == join.job_id && cur.place_id == join.place_id
        } else {
            cur.place_id == join.place_id && cur.ip == join.ip
        }
    }

    /// Fold a newly reported join into this source. Duplicate joins
    /// for the session already shown (watcher re-emits, the GUI
    /// replaying the current server on RPC enable) must not reset
    /// the elapsed clock, drop the resolved name/artwork, or trigger
    /// another profile resolution: they only refresh the mutable
    /// fields (ping, geo, late-arriving ids).
    fn apply_join(&mut self, join: &JoinInfo) -> JoinOutcome {
        if self.same_session(join) {
            let before = self.join.clone();
            let needs_resolve = !join.user_id.is_empty() && join.user_id != before.user_id;
            // Non-empty incoming fields win; missing ones keep what
            // is already known (a replayed join without a user id
            // must not blank out the avatar resolution).
            if !join.place_id.is_empty() {
                self.join.place_id = join.place_id.clone();
            }
            if !join.job_id.is_empty() {
                self.join.job_id = join.job_id.clone();
            }
            if !join.user_id.is_empty() {
                self.join.user_id = join.user_id.clone();
            }
            if !join.ip.is_empty() {
                self.join.ip = join.ip.clone();
            }
            if join.city.is_some() {
                self.join.city = join.city.clone();
            }
            if join.country.is_some() {
                self.join.country = join.country.clone();
            }
            if join.ping_ms.is_some() {
                self.join.ping_ms = join.ping_ms;
            }
            if !join.executor.is_empty() {
                self.join.executor = join.executor.clone();
            }
            return JoinOutcome::Applied {
                changed: self.join != before,
                needs_resolve,
            };
        }
        if !join.place_id.is_empty() && join.place_id == self.join.place_id {
            // Same game, new server (teleport or rejoin with no leave
            // in between): keep the resolved name/artwork, but the
            // elapsed clock restarts at the new join.
            let needs_resolve = join.user_id != self.join.user_id || self.game_name.is_none();
            self.join = join.clone();
            self.started_epoch = now_epoch();
            return JoinOutcome::Applied {
                changed: true,
                needs_resolve,
            };
        }
        JoinOutcome::Replace
    }
}

/// Store a resolved profile field, reporting whether it changed.
fn set_resolved<T: Clone + PartialEq>(slot: &mut Option<T>, value: Option<T>) -> bool {
    match value {
        Some(value) if slot.as_ref() != Some(&value) => {
            *slot = Some(value);
            true
        }
        _ => false,
    }
}

/// Spawn the RPC service thread. Dropping the returned sender ends
/// the loop (after any already-queued commands flush) and closes the
/// socket, which makes Discord clear the presence. Resolver results
/// travel on a separate channel: the service thread must never hold
/// a clone of the returned sender, or disconnect would never be
/// observed and every disable would leak a thread holding a socket.
pub fn spawn(cfg: Config) -> Sender<Command> {
    let (tx, rx) = mpsc::channel();
    let (resolver_tx, resolver_rx) = mpsc::channel();
    std::thread::spawn(move || run(cfg, rx, resolver_rx, resolver_tx));
    tx
}

fn run(
    cfg: Config,
    rx: Receiver<Command>,
    resolver_rx: Receiver<Command>,
    resolver_tx: Sender<Command>,
) {
    let mut settings = RpcSettings::default();
    let mut source: Option<Source> = None;
    let mut conn: Option<Conn> = None;
    let mut connected_id: Option<String> = None;
    let mut dirty = false;
    let mut next_connect = Instant::now();
    let mut nonce: u64 = 0;
    let mut last_sent: Option<Instant> = None;
    // Present only when this process was loader-launched (AppImage);
    // see `spawn_holder`. Dropped (with its stdin) when the loop
    // exits, which ends the holder.
    let mut holder = spawn_holder();

    loop {
        // Drain pending commands (all of them, in order) so bursts
        // like Join-then-Clear apply in one pass instead of one
        // command per poll cycle. Disconnect is only acted on after
        // every queued command has been applied, so a Clear sent
        // right before the sender drops still flushes below.
        let mut shutdown = false;
        loop {
            match rx.try_recv() {
                Ok(Command::SetSettings(new)) => {
                    let was_enabled = settings.enabled;
                    let changed = new != settings;
                    settings = new;
                    if settings.enabled
                        && connected_id.as_deref() != Some(settings.effective_client_id())
                    {
                        conn = None;
                        connected_id = None;
                        next_connect = Instant::now();
                    }
                    if was_enabled && !settings.enabled {
                        // Explicit clear before we drop the socket; Discord
                        // also clears on disconnect, belt and braces.
                        if let (Some(c), Some(_)) = (&mut conn, &source) {
                            let _ = send_activity(c, None, &mut nonce, holder_pid(&holder));
                        }
                        conn = None;
                        connected_id = None;
                    }
                    if changed {
                        dirty = true;
                    }
                }
                Ok(Command::Join(join)) => {
                    let place_id = join.place_id.clone();
                    let user_id = join.user_id.clone();
                    // Fold into the current source when it is the same
                    // session (or the same game on a new server); only a
                    // different game replaces it wholesale. This keeps
                    // duplicate joins from resetting the elapsed clock,
                    // flashing the fallback name, and re-resolving the
                    // profile over HTTP.
                    let outcome = match &mut source {
                        Some(cur) => Some(cur.apply_join(&join)),
                        None => None,
                    };
                    let (changed, needs_resolve) = match outcome {
                        Some(JoinOutcome::Applied {
                            changed,
                            needs_resolve,
                        }) => (changed, needs_resolve),
                        _ => {
                            source = Some(Source::new(join));
                            (true, true)
                        }
                    };
                    if changed {
                        dirty = true;
                    }
                    if needs_resolve && (!place_id.is_empty() || !user_id.is_empty()) {
                        let tx = resolver_tx.clone();
                        let cfg = cfg.clone();
                        std::thread::spawn(move || {
                            let resolved = resolve_profile(&cfg, &place_id, &user_id);
                            let _ = tx.send(Command::ProfileResolved {
                                place_id: place_id.clone(),
                                user_id: user_id.clone(),
                                game_name: resolved.game_name,
                                universe_id: resolved.universe_id,
                                icon_url: resolved.icon_url,
                                user_name: resolved.user_name,
                                display_name: resolved.display_name,
                                avatar_url: resolved.avatar_url,
                            });
                        });
                    }
                }
                Ok(Command::Clear) => {
                    source = None;
                    dirty = true;
                }
                Ok(Command::ProfileResolved { .. }) => {
                    // Resolver results arrive on the resolver channel
                    // (drained below); none are sent here any more.
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    shutdown = true;
                    break;
                }
            }
        }

        // Drain resolver results. A result only applies to the join
        // it was resolved for (place + user), and only marks the
        // activity dirty when it actually changes a displayed field.
        loop {
            match resolver_rx.try_recv() {
                Ok(Command::ProfileResolved {
                    place_id,
                    user_id,
                    game_name,
                    universe_id,
                    icon_url,
                    user_name,
                    display_name,
                    avatar_url,
                }) => {
                    if let Some(source) = &mut source {
                        if source.join.place_id == place_id
                            && (user_id.is_empty() || source.join.user_id == user_id)
                        {
                            let mut changed = set_resolved(&mut source.game_name, game_name);
                            changed |= set_resolved(&mut source.universe_id, universe_id);
                            changed |= set_resolved(&mut source.icon_url, icon_url);
                            changed |= set_resolved(&mut source.user_name, user_name);
                            changed |= set_resolved(&mut source.display_name, display_name);
                            changed |= set_resolved(&mut source.avatar_url, avatar_url);
                            if changed {
                                dirty = true;
                            }
                        }
                    }
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }

        // (Re)connect when enabled and due.
        if settings.enabled && conn.is_none() && Instant::now() >= next_connect {
            match connect(&settings) {
                Ok(c) => {
                    connected_id = Some(settings.effective_client_id().to_string());
                    conn = Some(c);
                    dirty = true;
                }
                Err(_) => next_connect = Instant::now() + RETRY_DELAY,
            }
        }

        // Service inbound frames (pings must be answered).
        if let Some(c) = &mut conn {
            match c.poll() {
                Ok(()) => {}
                Err(_) => {
                    conn = None;
                    connected_id = None;
                    next_connect = Instant::now() + Duration::from_secs(2);
                }
            }
        }

        // Reap a dead holder (e.g. it could not start under the
        // system loader on a mismatched-glibc host) and fall back
        // to our own pid from here on.
        let holder_dead = match &mut holder {
            Some((child, _)) => matches!(child.try_wait(), Ok(Some(_)) | Err(_)),
            None => false,
        };
        if holder_dead {
            holder = None;
        }

        // Templates using {elapsed} go stale; re-render about once a
        // minute (well inside Discord's presence update limits).
        if source.is_some()
            && (settings.details.contains("{elapsed}") || settings.state.contains("{elapsed}"))
            && last_sent.map_or(true, |t| t.elapsed() >= Duration::from_secs(60))
        {
            dirty = true;
        }

        // Send pending activity changes.
        if dirty && settings.enabled && conn.is_some() {
            let activity = source.as_ref().map(|s| build_activity(&settings, s));
            match send_activity(
                conn.as_mut().expect("checked above"),
                sendable(activity.as_ref()),
                &mut nonce,
                holder_pid(&holder),
            ) {
                Ok(()) => {
                    dirty = false;
                    last_sent = Some(Instant::now());
                }
                Err(_) => {
                    conn = None;
                    connected_id = None;
                    next_connect = Instant::now() + Duration::from_secs(2);
                }
            }
        } else if dirty && (!settings.enabled || conn.is_none()) && source.is_none() {
            // Nothing to show and nowhere (or no need) to tell.
            dirty = false;
        }

        if shutdown {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Profile data resolved off-thread for one join (game metadata plus,
/// when a user id was seen, the player's name/avatar).
#[derive(Default)]
struct ResolvedProfile {
    game_name: Option<String>,
    universe_id: Option<String>,
    icon_url: Option<String>,
    user_name: Option<String>,
    display_name: Option<String>,
    avatar_url: Option<String>,
}

fn fetch_thumbnail_url(api_url: &str) -> Option<String> {
    let body = crate::download::get_text(api_url, 1 << 20).ok()?;
    crate::games::parse_thumbnail_url(&body)
}

/// Resolve game name/icon and (when known) player name/avatar for a
/// join. Best-effort: every lookup may fail independently.
fn resolve_profile(cfg: &Config, place_id: &str, user_id: &str) -> ResolvedProfile {
    let mut out = ResolvedProfile::default();
    if !place_id.is_empty() {
        if let Some(game) = crate::games::resolve_game(cfg, place_id) {
            if !game.name.trim().is_empty() {
                out.game_name = Some(game.name);
            }
            if !game.universe_id.is_empty() {
                out.icon_url = fetch_thumbnail_url(&format!(
                    "https://thumbnails.roblox.com/v1/games/icons?universeIds={}&size=256x256&format=Png&isCircular=false",
                    game.universe_id
                ));
                out.universe_id = Some(game.universe_id);
            }
        }
    }
    if !user_id.is_empty() {
        if let Ok(body) = crate::download::get_text(
            &format!("https://users.roblox.com/v1/users/{user_id}"),
            1 << 20,
        ) {
            if let Ok(v) = serde_json::from_slice::<serde_json::Value>(body.as_bytes()) {
                out.user_name = v
                    .get("name")
                    .and_then(|x| x.as_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                out.display_name = v
                    .get("displayName")
                    .and_then(|x| x.as_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| out.user_name.clone());
            }
        }
        out.avatar_url = fetch_thumbnail_url(&format!(
            "https://thumbnails.roblox.com/v1/users/avatar-headshot?userIds={user_id}&size=100x100&format=Png&isCircular=false"
        ));
    }
    out
}

/// `45s` / `12m` / `1h 5m` / `2d 3h` for a join started at `started`
/// (epoch seconds) evaluated at `now`.
fn format_elapsed(started: u64, now: u64) -> String {
    let secs = now.saturating_sub(started);
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else if secs < 86_400 {
        let h = secs / 3600;
        let m = (secs % 3600) / 60;
        if m == 0 {
            format!("{h}h")
        } else {
            format!("{h}h {m}m")
        }
    } else {
        let d = secs / 86_400;
        let h = (secs % 86_400) / 3600;
        if h == 0 {
            format!("{d}d")
        } else {
            format!("{d}d {h}h")
        }
    }
}

/// Render a template: substitutes the known placeholders, then tidies
/// whitespace and any separator left dangling by an empty variable
/// (e.g. `"Playing {game} — {location}"` with no location known).
fn render_template(template: &str, source: &Source, settings: &RpcSettings) -> String {
    let ping = match source.join.ping_ms {
        Some(ms) => format!("~{ms} ms"),
        None => String::new(),
    };
    let executor_label = match source.join.executor.as_str() {
        "opiumware" => "Opiumware".to_string(),
        "vanilla" => "Vanilla".to_string(),
        other if other.is_empty() => String::new(),
        other => other.to_string(),
    };
    let values: Vec<(&str, String)> = vec![
        (
            "game",
            source
                .game_name
                .as_deref()
                .filter(|name| !name.trim().is_empty())
                .unwrap_or("Roblox")
                .to_string(),
        ),
        ("place_id", source.join.place_id.clone()),
        ("place", source.join.place_id.clone()),
        ("job_id", source.join.job_id.clone()),
        ("job", source.join.job_id.clone()),
        ("title", TITLE.to_string()),
        ("platform", "Linux".to_string()),
        ("executor", executor_label.clone()),
        ("client", executor_label.clone()),
        ("executor_name", executor_label.clone()),
        ("app_id", settings.effective_client_id().to_string()),
        ("client_id", settings.effective_client_id().to_string()),
        ("icon", source.icon_url.clone().unwrap_or_default()),
        ("game_icon", source.icon_url.clone().unwrap_or_default()),
        ("avatar", source.avatar_url.clone().unwrap_or_default()),
        ("user_avatar", source.avatar_url.clone().unwrap_or_default()),
        (
            "universe_id",
            source.universe_id.clone().unwrap_or_default(),
        ),
        ("location", source.join.location()),
        ("city", source.join.city.clone().unwrap_or_default()),
        ("country", source.join.country.clone().unwrap_or_default()),
        ("ping", ping),
        ("server", source.join.ip.clone()),
        ("ip", source.join.ip.clone()),
        ("user_id", source.join.user_id.clone()),
        ("username", source.user_name.clone().unwrap_or_default()),
        (
            "display_name",
            source
                .display_name
                .as_deref()
                .or(source.user_name.as_deref())
                .unwrap_or("")
                .to_string(),
        ),
        ("elapsed", format_elapsed(source.started_epoch, now_epoch())),
    ];
    // Single pass: substituted values are never re-scanned, so a
    // game or user name containing e.g. "{ping}" cannot inject
    // further placeholders. Unknown placeholders pass through.
    let mut rendered = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        rendered.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('}') {
            Some(end) => {
                let key = &after[..end];
                match values.iter().find(|(name, _)| *name == key) {
                    Some((_, value)) => rendered.push_str(value),
                    None => rendered.push_str(&rest[..start + end + 2]),
                }
                rest = &after[end + 1..];
            }
            None => {
                rendered.push_str(&rest[start..]);
                rest = "";
                break;
            }
        }
    }
    rendered.push_str(rest);
    let mut out = String::with_capacity(rendered.len());
    let mut last_was_space = false;
    for ch in rendered.chars() {
        if ch.is_whitespace() {
            if !last_was_space {
                out.push(' ');
            }
            last_was_space = true;
        } else {
            out.push(ch);
            last_was_space = false;
        }
    }
    out.trim_matches([' ', '-', '—', '·', ',', ':'])
        .trim()
        .to_string()
}

/// Discord caps activity text fields at 128 bytes; anything longer
/// (a long game name, a template with job/server ids) gets the
/// activity rejected, so truncate on a char boundary instead.
const MAX_TEXT_BYTES: usize = 128;

fn clamp_text(text: &str) -> String {
    if text.len() <= MAX_TEXT_BYTES {
        return text.to_string();
    }
    let mut end = MAX_TEXT_BYTES;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end]
        .trim_end_matches([' ', '-', '—', '·', ',', ':'])
        .to_string()
}

/// Build the `activity` object for a SET_ACTIVITY frame.
fn build_activity(settings: &RpcSettings, source: &Source) -> serde_json::Value {
    let mut activity = serde_json::Map::new();
    let details = render_template(&settings.details, source, settings);
    if !details.is_empty() {
        activity.insert(
            "details".to_string(),
            serde_json::Value::String(clamp_text(&details)),
        );
    }
    let state = render_template(&settings.state, source, settings);
    if !state.is_empty() {
        activity.insert(
            "state".to_string(),
            serde_json::Value::String(clamp_text(&state)),
        );
    }
    if settings.show_elapsed && source.started_epoch > 0 {
        activity.insert(
            "timestamps".to_string(),
            serde_json::json!({ "start": source.started_epoch }),
        );
    }

    // Artwork: raw https thumbnail URLs are proxied by Discord for
    // RPC activities (verified against the desktop client).
    let mut assets = serde_json::Map::new();
    if settings.show_game_icon {
        if let Some(icon) = &source.icon_url {
            assets.insert(
                "large_image".to_string(),
                serde_json::Value::String(icon.clone()),
            );
            if let Some(name) = source.game_name.as_deref().filter(|n| !n.trim().is_empty()) {
                assets.insert(
                    "large_text".to_string(),
                    serde_json::Value::String(clamp_text(name)),
                );
            }
        }
    }
    if settings.show_account {
        if let Some(avatar) = &source.avatar_url {
            assets.insert(
                "small_image".to_string(),
                serde_json::Value::String(avatar.clone()),
            );
            let hover = match (source.display_name.as_deref(), source.user_name.as_deref()) {
                (Some(display), Some(name)) if display != name => {
                    Some(format!("{display} (@{name})"))
                }
                (Some(display), _) => Some(display.to_string()),
                (None, Some(name)) => Some(name.to_string()),
                (None, None) => None,
            };
            if let Some(hover) = hover {
                assets.insert(
                    "small_text".to_string(),
                    serde_json::Value::String(clamp_text(&hover)),
                );
            }
        }
    }
    if !assets.is_empty() {
        activity.insert("assets".to_string(), serde_json::Value::Object(assets));
    }

    // Buttons (max 2, visible to other users only). The join button
    // uses the roblox.com web-launch form so it flows through the
    // browser's `roblox-player://` ticket handling everywhere
    // (including Runt's own URI handler on Linux).
    if settings.show_buttons && !source.join.place_id.is_empty() {
        let mut buttons = Vec::new();
        if !source.join.job_id.is_empty() {
            buttons.push(serde_json::json!({
                "label": "Join server",
                "url": format!(
                    "https://www.roblox.com/games/start?placeId={}&gameInstanceId={}",
                    source.join.place_id, source.join.job_id
                ),
            }));
        }
        buttons.push(serde_json::json!({
            "label": "See game page",
            "url": format!("https://www.roblox.com/games/{}", source.join.place_id),
        }));
        activity.insert("buttons".to_string(), serde_json::Value::Array(buttons));
    }
    serde_json::Value::Object(activity)
}

/// An activity with nothing to show (both templates render empty
/// and every extra is off) goes out as no activity at all; Discord
/// would otherwise show a bare presence with just the app name.
fn sendable(activity: Option<&serde_json::Value>) -> Option<&serde_json::Value> {
    activity.filter(|a| !a.as_object().is_some_and(|m| m.is_empty()))
}

/// The real GUI binary to exec a holder child from, when this
/// process itself was started through the dynamic linker (the
/// AppImage `AppRun` execs `ld-linux --library-path … runt` for
/// glibc matching, which makes `/proc/self/exe` the loader).
/// Discord's Linux client derives the displayed activity name
/// from the reported pid's executable, so a loader-launched GUI
/// shows up as "ld-linux-x86-64.so.2" instead of the app name.
/// Returns the binary path from the loader's command line.
fn holder_target(exe: &std::path::Path, cmdline: &[String]) -> Option<PathBuf> {
    if !exe.file_name()?.to_str()?.starts_with("ld-linux") {
        return None;
    }
    let i = cmdline.iter().position(|a| a == "--library-path")?;
    let target = PathBuf::from(cmdline.get(i + 2)?);
    target.is_file().then_some(target)
}

/// Spawn the holder child (see `holder_target`): the same binary
/// re-exec'd by its real path with `RUNT_RPC_HOLDER=1`, where
/// `main` parks reading stdin until EOF. Its `/proc/<pid>/exe`
/// basename is the binary's own name, so Discord names the
/// presence after it rather than after the loader. The holder
/// exits when the returned stdin handle drops (service exit) or
/// when this process dies and the pipe closes.
fn spawn_holder() -> Option<(Child, ChildStdin)> {
    let exe = std::env::current_exe().ok()?;
    let raw = std::fs::read("/proc/self/cmdline").ok()?;
    let parts: Vec<String> = raw
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect();
    let target = holder_target(&exe, &parts)?;
    let mut child = std::process::Command::new(&target)
        .env("RUNT_RPC_HOLDER", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdin = child.stdin.take()?;
    Some((child, stdin))
}

/// Pid to report in SET_ACTIVITY: the holder child's when one is
/// running, otherwise this process's.
fn holder_pid(holder: &Option<(Child, ChildStdin)>) -> i32 {
    match holder {
        Some((child, _)) => child.id() as i32,
        None => std::process::id() as i32,
    }
}

fn send_activity(
    conn: &mut Conn,
    activity: Option<&serde_json::Value>,
    nonce: &mut u64,
    pid: i32,
) -> io::Result<()> {
    *nonce += 1;
    let payload = serde_json::json!({
        "cmd": "SET_ACTIVITY",
        "args": {
            "pid": pid,
            "activity": activity,
        },
        "nonce": nonce.to_string(),
    });
    let bytes = serde_json::to_vec(&payload).map_err(io::Error::other)?;
    conn.write_frame(OP_FRAME, &bytes)
}

/// Candidate `discord-ipc-*` socket paths, in preference order.
fn candidate_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let mut push_family = |dir: PathBuf| {
        for n in 0..10 {
            paths.push(dir.join(format!("discord-ipc-{n}")));
        }
    };
    if let Ok(runtime) = std::env::var("XDG_RUNTIME_DIR") {
        if !runtime.is_empty() {
            let runtime = PathBuf::from(runtime);
            push_family(runtime.clone());
            // Flatpak Discord keeps its socket under the app's runtime dir.
            push_family(runtime.join("app/com.discordapp.Discord"));
        }
    }
    // Discord itself resolves these after XDG_RUNTIME_DIR.
    for var in ["TMPDIR", "TMP", "TEMP"] {
        if let Ok(dir) = std::env::var(var) {
            if !dir.is_empty() {
                push_family(PathBuf::from(dir));
            }
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            push_family(PathBuf::from(home).join(".config/discord"));
        }
    }
    push_family(PathBuf::from("/tmp"));
    paths
}

fn connect(settings: &RpcSettings) -> io::Result<Conn> {
    let mut last_err: Option<io::Error> = None;
    for path in candidate_paths() {
        if !path.exists() {
            continue;
        }
        match try_connect(&path, settings) {
            Ok(conn) => return Ok(conn),
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err
        .unwrap_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no discord-ipc socket")))
}

/// Connect to one candidate socket and complete the handshake. Any
/// failure (refused, closed mid-handshake, timeout) only disqualifies
/// this candidate; `connect` moves on to the next instead of giving
/// up, so a stale or broken `discord-ipc-0` cannot shadow a working
/// socket on a later slot.
fn try_connect(path: &std::path::Path, settings: &RpcSettings) -> io::Result<Conn> {
    let stream = UnixStream::connect(path)?;
    let mut conn = Conn::new(stream)?;
    let handshake = serde_json::json!({
        "v": 1,
        "client_id": settings.effective_client_id(),
    });
    conn.write_frame(
        OP_HANDSHAKE,
        &serde_json::to_vec(&handshake).map_err(io::Error::other)?,
    )?;
    conn.wait_ready()?;
    Ok(conn)
}

/// One Discord IPC connection with its partial-frame buffer.
struct Conn {
    stream: UnixStream,
    buf: Vec<u8>,
}

impl Conn {
    fn new(stream: UnixStream) -> io::Result<Self> {
        stream.set_read_timeout(Some(READ_TIMEOUT))?;
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
        Ok(Conn {
            stream,
            buf: Vec::new(),
        })
    }

    fn write_frame(&mut self, opcode: u32, payload: &[u8]) -> io::Result<()> {
        let mut frame = Vec::with_capacity(8 + payload.len());
        frame.extend_from_slice(&opcode.to_le_bytes());
        frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        frame.extend_from_slice(payload);
        self.stream.write_all(&frame)
    }

    /// Parse one complete frame from the buffer, if present.
    fn take_frame(&mut self) -> Option<(u32, Vec<u8>)> {
        if self.buf.len() < 8 {
            return None;
        }
        let opcode = u32::from_le_bytes(self.buf[0..4].try_into().ok()?);
        let len = u32::from_le_bytes(self.buf[4..8].try_into().ok()?) as usize;
        if len > MAX_FRAME || self.buf.len() < 8 + len {
            return None;
        }
        let payload: Vec<u8> = self.buf.drain(..8 + len).skip(8).collect();
        Some((opcode, payload))
    }

    /// Read once (bounded by the socket timeout) and return the next
    /// complete frame, if any. Timeout with no data is `Ok(None)`;
    /// EOF and framing errors are errors (caller reconnects).
    fn next_frame(&mut self) -> io::Result<Option<(u32, Vec<u8>)>> {
        if let Some(frame) = self.take_frame() {
            return Ok(Some(frame));
        }
        let mut chunk = [0u8; 4096];
        match self.stream.read(&mut chunk) {
            Ok(0) => Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "discord ipc closed",
            )),
            Ok(n) => {
                self.buf.extend_from_slice(&chunk[..n]);
                if self.buf.len() >= 8 {
                    let len = u32::from_le_bytes(self.buf[4..8].try_into().unwrap()) as usize;
                    if len > MAX_FRAME {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "discord ipc frame too large",
                        ));
                    }
                }
                Ok(self.take_frame())
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    /// Wait for the READY dispatch after the handshake, answering any
    /// ping that arrives early. Real Discord replies with an opcode-1
    /// FRAME whose payload is a DISPATCH with `evt: "READY"` (opcode 0
    /// is the client's handshake only); an opcode-0 reply is also
    /// accepted for robustness against minimal implementations.
    fn wait_ready(&mut self) -> io::Result<()> {
        let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
        loop {
            match self.next_frame()? {
                Some((OP_HANDSHAKE, _)) => return Ok(()),
                Some((OP_FRAME, payload)) => {
                    let ready = serde_json::from_slice::<serde_json::Value>(&payload)
                        .map(|v| v.get("evt").and_then(|e| e.as_str()) == Some("READY"))
                        .unwrap_or(false);
                    if ready {
                        return Ok(());
                    }
                }
                Some((OP_PING, payload)) => self.write_frame(OP_PONG, &payload)?,
                Some((OP_CLOSE, _)) => {
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionAborted,
                        "discord ipc closed during handshake",
                    ));
                }
                Some(_) => {}
                None => {
                    if Instant::now() >= deadline {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "discord ipc handshake timed out",
                        ));
                    }
                }
            }
        }
    }

    /// Answer any inbound pings, draining every frame already
    /// available (bounded, so a peer flooding frames cannot starve
    /// the send path). Other frames are consumed and ignored: the
    /// only responses we act on are pings and close.
    fn poll(&mut self) -> io::Result<()> {
        for _ in 0..64 {
            match self.next_frame()? {
                Some((OP_PING, payload)) => self.write_frame(OP_PONG, &payload)?,
                Some((OP_CLOSE, _)) => {
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionAborted,
                        "discord ipc closed",
                    ));
                }
                Some(_) => continue,
                None => return Ok(()),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    /// Serializes tests that swap `XDG_RUNTIME_DIR`/`TMPDIR`: the
    /// service thread reads them when connecting, so two such tests
    /// running in parallel would connect to each other's fake socket
    /// (and block forever on accept/read).
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn env_guard() -> std::sync::MutexGuard<'static, ()> {
        ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Accept one service connection, failing the test after a
    /// deadline instead of blocking forever.
    fn accept_with_deadline(listener: &UnixListener) -> UnixStream {
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    return stream;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    assert!(
                        Instant::now() < deadline,
                        "timed out waiting for the RPC service to connect"
                    );
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => panic!("accept failed: {e}"),
            }
        }
    }

    fn source(game_name: Option<&str>) -> Source {
        Source {
            join: JoinInfo {
                place_id: "142823291".to_string(),
                job_id: "e918b0c6-befc-47b4-81c0-f5f25a247f02".to_string(),
                user_id: "12345".to_string(),
                ip: "128.116.13.34".to_string(),
                city: Some("Amsterdam".to_string()),
                country: Some("Netherlands".to_string()),
                ping_ms: Some(42),
                executor: String::new(),
            },
            game_name: game_name.map(str::to_string),
            universe_id: None,
            icon_url: None,
            user_name: None,
            display_name: None,
            avatar_url: None,
            started_epoch: 1_797_000_000,
        }
    }

    #[test]
    fn effective_client_id_falls_back_to_official() {
        let mut settings = RpcSettings::default();
        assert_eq!(settings.effective_client_id(), OFFICIAL_CLIENT_ID);
        settings.client_id = " 123456789012345678 ".to_string();
        assert_eq!(settings.effective_client_id(), "123456789012345678");
        for bad in ["", "   ", "not-numeric", "12a3"] {
            settings.client_id = bad.to_string();
            assert_eq!(
                settings.effective_client_id(),
                OFFICIAL_CLIENT_ID,
                "{bad:?}"
            );
        }
    }

    #[test]
    fn build_activity_defaults() {
        let activity = build_activity(&RpcSettings::default(), &source(Some("Murder Mystery 2")));
        assert_eq!(
            activity["details"],
            "Roblox on Linux, with Runt — Murder Mystery 2"
        );
        assert_eq!(activity["state"], "Amsterdam, Netherlands");
        assert_eq!(activity["timestamps"]["start"], 1_797_000_000);
    }

    #[test]
    fn build_activity_fallbacks_and_templates() {
        // Unknown game falls back to "Roblox" inside the title template.
        let activity = build_activity(&RpcSettings::default(), &source(None));
        assert_eq!(activity["details"], "Roblox on Linux, with Runt — Roblox");

        let settings = RpcSettings {
            details: "Playing {game} ({place_id})".to_string(),
            state: "{location} · {ping}".to_string(),
            show_elapsed: false,
            ..Default::default()
        };
        let activity = build_activity(&settings, &source(Some("MM2")));
        assert_eq!(activity["details"], "Playing MM2 (142823291)");
        assert_eq!(activity["state"], "Amsterdam, Netherlands · ~42 ms");
        assert!(activity.get("timestamps").is_none());

        // Empty renders omit the fields; dangling separators are trimmed.
        let settings = RpcSettings {
            details: String::new(),
            state: "{game} — {location}".to_string(),
            ..Default::default()
        };
        let mut src = source(Some("MM2"));
        src.join.city = None;
        src.join.country = None;
        let activity = build_activity(&settings, &src);
        assert!(activity.get("details").is_none());
        assert_eq!(activity["state"], "MM2");
    }

    #[test]
    fn build_activity_assets_and_buttons() {
        let mut src = source(Some("Murder Mystery 2"));
        src.universe_id = Some("66654135".to_string());
        src.icon_url = Some("https://tr.rbxcdn.com/icon.png".to_string());
        src.user_name = Some("builderman".to_string());
        src.display_name = Some("Builderman".to_string());
        src.avatar_url = Some("https://tr.rbxcdn.com/avatar.png".to_string());

        let settings = RpcSettings {
            details: "{game} as {display_name} (@{username}) {elapsed} {universe_id} {job_id}"
                .to_string(),
            show_account: true,
            ..Default::default()
        };
        let activity = build_activity(&settings, &src);
        assert_eq!(
            activity["assets"]["large_image"],
            "https://tr.rbxcdn.com/icon.png"
        );
        assert_eq!(activity["assets"]["large_text"], "Murder Mystery 2");
        assert_eq!(
            activity["assets"]["small_image"],
            "https://tr.rbxcdn.com/avatar.png"
        );
        assert_eq!(activity["assets"]["small_text"], "Builderman (@builderman)");
        let buttons = activity["buttons"].as_array().unwrap();
        assert_eq!(buttons.len(), 2);
        assert_eq!(buttons[0]["label"], "Join server");
        assert_eq!(
            buttons[0]["url"],
            "https://www.roblox.com/games/start?placeId=142823291&gameInstanceId=e918b0c6-befc-47b4-81c0-f5f25a247f02"
        );
        assert_eq!(buttons[1]["label"], "See game page");
        assert_eq!(buttons[1]["url"], "https://www.roblox.com/games/142823291");
        assert!(
            activity["details"]
                .as_str()
                .unwrap()
                .starts_with("Murder Mystery 2 as Builderman (@builderman) ")
        );

        // Remaining variables render from the same source/settings.
        // Short stand-ins for the URLs keep the dump inside Discord's
        // 128-byte text limit (asserted separately below).
        let mut src = src.clone();
        src.icon_url = Some("icon".to_string());
        src.avatar_url = Some("avatar".to_string());
        let settings = RpcSettings {
            details: "{title}|{platform}|{app_id}|{client_id}|{city}|{country}|{icon}|{avatar}"
                .to_string(),
            ..Default::default()
        };
        let activity = build_activity(&settings, &src);
        assert_eq!(
            activity["details"],
            "Roblox on Linux, with Runt|Linux|363445589247131668|363445589247131668|Amsterdam|Netherlands|icon|avatar"
        );

        // Toggles off: no assets, no buttons. No job id: game-page only.
        let settings = RpcSettings {
            show_game_icon: false,
            show_account: false,
            show_buttons: true,
            ..Default::default()
        };
        let activity = build_activity(&settings, &src);
        assert!(activity.get("assets").is_none());
        let mut src = src.clone();
        src.join.job_id = String::new();
        let activity = build_activity(&settings, &src);
        let buttons = activity["buttons"].as_array().unwrap();
        assert_eq!(buttons.len(), 1);
        assert_eq!(buttons[0]["label"], "See game page");
    }

    #[test]
    fn holder_target_only_for_loader_launched_processes() {
        let loader = std::path::Path::new("/mnt/usr/lib/ld-linux-x86-64.so.2");
        let target = std::env::current_exe().unwrap();
        let cmdline: Vec<String> = vec![
            "/mnt/usr/lib/ld-linux-x86-64.so.2".to_string(),
            "--library-path".to_string(),
            "/mnt/usr/lib".to_string(),
            target.to_string_lossy().into_owned(),
        ];
        assert_eq!(holder_target(loader, &cmdline), Some(target.clone()));
        // Normal launch (exe is the binary itself): no holder needed.
        assert_eq!(holder_target(&target, &cmdline), None);
        // Loader launch without a --library-path target: no holder.
        assert_eq!(
            holder_target(loader, &["ld-linux-x86-64.so.2".to_string()]),
            None
        );
        assert_eq!(
            holder_target(
                loader,
                &[
                    "ld-linux-x86-64.so.2".to_string(),
                    "--library-path".to_string(),
                    "/nonexistent/lib".to_string(),
                    "/nonexistent/runt".to_string(),
                ]
            ),
            None
        );
    }

    #[test]
    fn format_elapsed_variants() {
        assert_eq!(format_elapsed(1000, 1000), "0s");
        assert_eq!(format_elapsed(1000, 1045), "45s");
        assert_eq!(format_elapsed(1000, 1720), "12m");
        assert_eq!(format_elapsed(1000, 1000 + 3660), "1h 1m");
        assert_eq!(format_elapsed(1000, 1000 + 7200), "2h");
        assert_eq!(format_elapsed(1000, 1000 + 90000), "1d 1h");
        assert_eq!(format_elapsed(2000, 1000), "0s");
    }

    #[test]
    fn candidate_paths_prefer_runtime_dir() {
        let _env = env_guard();
        let dir = std::env::temp_dir().join(format!("runt-discord-test-{}", std::process::id()));
        let old = std::env::var_os("XDG_RUNTIME_DIR");
        let old_tmpdir = std::env::var_os("TMPDIR");
        let tmpdir = dir.join("tmpdir");
        // SAFETY: test-local env swaps, restored below.
        unsafe {
            std::env::set_var("XDG_RUNTIME_DIR", &dir);
            std::env::set_var("TMPDIR", &tmpdir);
        }
        let paths = candidate_paths();
        std::fs::remove_dir_all(&dir).ok();
        // SAFETY: restoring the values saved above.
        unsafe {
            match old {
                Some(v) => std::env::set_var("XDG_RUNTIME_DIR", v),
                None => std::env::remove_var("XDG_RUNTIME_DIR"),
            }
            match old_tmpdir {
                Some(v) => std::env::set_var("TMPDIR", v),
                None => std::env::remove_var("TMPDIR"),
            }
        }
        assert_eq!(paths[0], dir.join("discord-ipc-0"));
        assert!(paths.contains(&dir.join("app/com.discordapp.Discord/discord-ipc-0")));
        assert!(paths.contains(&tmpdir.join("discord-ipc-0")));
        assert!(paths.contains(&PathBuf::from("/tmp/discord-ipc-9")));
        let pos = |p: &PathBuf| paths.iter().position(|x| x == p).unwrap();
        assert!(pos(&dir.join("discord-ipc-0")) < pos(&tmpdir.join("discord-ipc-0")));
        assert!(pos(&tmpdir.join("discord-ipc-0")) < pos(&PathBuf::from("/tmp/discord-ipc-0")));
    }

    fn read_frame(stream: &mut UnixStream) -> (u32, Vec<u8>) {
        let mut header = [0u8; 8];
        stream.read_exact(&mut header).unwrap();
        let opcode = u32::from_le_bytes(header[0..4].try_into().unwrap());
        let len = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize;
        let mut payload = vec![0u8; len];
        stream.read_exact(&mut payload).unwrap();
        (opcode, payload)
    }

    fn write_frame(stream: &mut UnixStream, opcode: u32, payload: &[u8]) {
        let mut frame = Vec::new();
        frame.extend_from_slice(&opcode.to_le_bytes());
        frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        frame.extend_from_slice(payload);
        stream.write_all(&frame).unwrap();
    }

    fn try_read_frame(stream: &mut UnixStream) -> io::Result<(u32, Vec<u8>)> {
        let mut header = [0u8; 8];
        stream.read_exact(&mut header)?;
        let opcode = u32::from_le_bytes(header[0..4].try_into().unwrap());
        let len = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize;
        let mut payload = vec![0u8; len];
        stream.read_exact(&mut payload)?;
        Ok((opcode, payload))
    }

    #[test]
    fn service_thread_exits_when_sender_dropped() {
        let _env = env_guard();
        let dir = std::env::temp_dir().join(format!(
            "runt-discord-exit-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let listener = UnixListener::bind(dir.join("discord-ipc-0")).unwrap();

        let old_runtime = std::env::var_os("XDG_RUNTIME_DIR");
        // SAFETY: test-local XDG_RUNTIME_DIR swap, restored below.
        unsafe { std::env::set_var("XDG_RUNTIME_DIR", &dir) };

        let tx = spawn(Config::default());
        tx.send(Command::SetSettings(RpcSettings {
            enabled: true,
            ..Default::default()
        }))
        .unwrap();

        let mut stream = accept_with_deadline(&listener);
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let (opcode, _) = read_frame(&mut stream);
        assert_eq!(opcode, OP_HANDSHAKE);
        write_frame(
            &mut stream,
            OP_FRAME,
            br#"{"cmd":"DISPATCH","evt":"READY","data":{}}"#,
        );

        // Dropping the only GUI sender must end the service thread,
        // which closes the socket (EOF here). Regression test: the
        // service used to hold a clone of its own sender for resolver
        // threads on the *same* channel, so disconnect was never
        // observed and every disable leaked a thread + socket.
        drop(tx);
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut saw_eof = false;
        for _ in 0..100 {
            match try_read_frame(&mut stream) {
                Ok(_) => continue,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset
                    ) =>
                {
                    saw_eof = true;
                    break;
                }
                Err(_) => break,
            }
        }

        // SAFETY: restoring the value saved above.
        unsafe {
            match old_runtime {
                Some(v) => std::env::set_var("XDG_RUNTIME_DIR", v),
                None => std::env::remove_var("XDG_RUNTIME_DIR"),
            }
        }
        std::fs::remove_dir_all(&dir).ok();
        assert!(
            saw_eof,
            "service thread did not exit after the sender was dropped"
        );
    }

    #[test]
    fn apply_join_same_session_preserves_clock_and_profile() {
        let mut src = source(Some("MM2"));
        src.started_epoch = 111;
        // Identical replay (e.g. the GUI re-sending the current server
        // when RPC is enabled mid-game): a no-op that must not reset
        // the elapsed clock or re-trigger resolution.
        let same = src.join.clone();
        assert_eq!(
            src.apply_join(&same),
            JoinOutcome::Applied {
                changed: false,
                needs_resolve: false
            }
        );
        assert_eq!(src.started_epoch, 111);
        // A fresher ping on the same job applies in place.
        let mut join = src.join.clone();
        join.ping_ms = Some(99);
        assert_eq!(
            src.apply_join(&join),
            JoinOutcome::Applied {
                changed: true,
                needs_resolve: false
            }
        );
        assert_eq!(src.join.ping_ms, Some(99));
        assert_eq!(src.started_epoch, 111);
        assert_eq!(src.game_name.as_deref(), Some("MM2"));
        // A user id arriving late triggers (only) user resolution.
        let mut src = source(Some("MM2"));
        src.join.user_id = String::new();
        let mut join = src.join.clone();
        join.user_id = "777".to_string();
        assert_eq!(
            src.apply_join(&join),
            JoinOutcome::Applied {
                changed: true,
                needs_resolve: true
            }
        );
    }

    #[test]
    fn apply_join_new_job_same_place_keeps_profile_resets_clock() {
        let mut src = source(Some("MM2"));
        src.started_epoch = 111;
        let mut join = src.join.clone();
        join.job_id = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".to_string();
        assert_eq!(
            src.apply_join(&join),
            JoinOutcome::Applied {
                changed: true,
                needs_resolve: false
            }
        );
        assert_ne!(src.started_epoch, 111);
        assert_eq!(src.game_name.as_deref(), Some("MM2"));
        // A different place replaces the source entirely.
        let mut join = src.join.clone();
        join.place_id = "999".to_string();
        join.job_id = "other-job".to_string();
        assert_eq!(src.apply_join(&join), JoinOutcome::Replace);
    }

    #[test]
    fn build_activity_clamps_long_text_and_omits_empty_activity() {
        let settings = RpcSettings {
            details: "{game}".to_string(),
            state: "{game}".to_string(),
            ..Default::default()
        };
        let activity = build_activity(&settings, &source(Some(&"g".repeat(200))));
        assert!(activity["details"].as_str().unwrap().len() <= MAX_TEXT_BYTES);
        assert!(activity["state"].as_str().unwrap().len() <= MAX_TEXT_BYTES);
        // Multibyte names truncate on a char boundary, within the cap.
        let activity = build_activity(&settings, &source(Some(&"\u{00e9}".repeat(100))));
        let details = activity["details"].as_str().unwrap();
        assert!(details.len() <= MAX_TEXT_BYTES);
        assert!(!details.is_empty());

        // Everything off + empty templates: nothing sendable.
        let settings = RpcSettings {
            details: String::new(),
            state: String::new(),
            show_elapsed: false,
            show_game_icon: false,
            show_buttons: false,
            ..Default::default()
        };
        let activity = build_activity(&settings, &source(Some("MM2")));
        assert!(activity.as_object().unwrap().is_empty());
        assert!(sendable(Some(&activity)).is_none());
    }

    #[test]
    fn template_values_are_not_rescanned_and_leading_separator_trimmed() {
        let settings = RpcSettings {
            details: "{game}".to_string(),
            state: "{location} \u{2014} {game}".to_string(),
            ..Default::default()
        };
        let mut src = source(Some("{ping}"));
        src.join.city = None;
        src.join.country = None;
        let activity = build_activity(&settings, &src);
        // The game name literally contains "{ping}": it must not be
        // substituted with the ping value, and the separator left
        // dangling by the empty location is trimmed from the front.
        assert_eq!(activity["details"], "{ping}");
        assert_eq!(activity["state"], "{ping}");
    }

    #[test]
    fn poll_answers_all_buffered_pings() {
        let (conn_stream, mut peer) = UnixStream::pair().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        write_frame(&mut peer, OP_PING, b"one");
        write_frame(&mut peer, OP_PING, b"two");
        let mut conn = Conn::new(conn_stream).unwrap();
        conn.poll().unwrap();
        let (opcode, payload) = read_frame(&mut peer);
        assert_eq!(opcode, OP_PONG);
        assert_eq!(payload, b"one");
        let (opcode, payload) = read_frame(&mut peer);
        assert_eq!(opcode, OP_PONG);
        assert_eq!(payload, b"two");
    }

    #[test]
    fn connect_falls_back_when_first_socket_fails_handshake() {
        let _env = env_guard();
        let dir = std::env::temp_dir().join(format!(
            "runt-discord-fallback-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        // discord-ipc-0: a broken peer that accepts then drops.
        let bad = UnixListener::bind(dir.join("discord-ipc-0")).unwrap();
        std::thread::spawn(move || {
            loop {
                match bad.accept() {
                    Ok((stream, _)) => drop(stream),
                    Err(_) => break,
                }
            }
        });
        // discord-ipc-1: the working fake Discord.
        let good = UnixListener::bind(dir.join("discord-ipc-1")).unwrap();

        let old_runtime = std::env::var_os("XDG_RUNTIME_DIR");
        // SAFETY: test-local XDG_RUNTIME_DIR swap, restored below.
        unsafe { std::env::set_var("XDG_RUNTIME_DIR", &dir) };

        let tx = spawn(Config::default());
        tx.send(Command::SetSettings(RpcSettings {
            enabled: true,
            ..Default::default()
        }))
        .unwrap();

        let mut stream = accept_with_deadline(&good);
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let (opcode, _) = read_frame(&mut stream);
        assert_eq!(opcode, OP_HANDSHAKE);
        write_frame(
            &mut stream,
            OP_FRAME,
            br#"{"cmd":"DISPATCH","evt":"READY","data":{}}"#,
        );
        // Enabled with no join yet: the first activity is null.
        let (opcode, payload) = read_frame(&mut stream);
        assert_eq!(opcode, OP_FRAME);
        let frame: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(frame["cmd"], "SET_ACTIVITY");
        assert!(frame["args"]["activity"].is_null());

        drop(tx);
        // SAFETY: restoring the value saved above.
        unsafe {
            match old_runtime {
                Some(v) => std::env::set_var("XDG_RUNTIME_DIR", v),
                None => std::env::remove_var("XDG_RUNTIME_DIR"),
            }
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn service_sends_handshake_and_activity_to_fake_discord() {
        let _env = env_guard();
        let dir = std::env::temp_dir().join(format!(
            "runt-discord-svc-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let listener = UnixListener::bind(dir.join("discord-ipc-0")).unwrap();

        // Seed the game cache so resolution never touches the network.
        let install = dir.join("install");
        let game_cache = install.join("cache/games/142823291.json");
        std::fs::create_dir_all(game_cache.parent().unwrap()).unwrap();
        std::fs::write(
            &game_cache,
            serde_json::to_string(&crate::games::GameInfo {
                place_id: "142823291".to_string(),
                universe_id: String::new(),
                name: "Test Game".to_string(),
            })
            .unwrap(),
        )
        .unwrap();
        let mut cfg = Config::default();
        cfg.set_install_dir(install.to_string_lossy().as_ref());

        let old_runtime = std::env::var_os("XDG_RUNTIME_DIR");
        // SAFETY: test-local XDG_RUNTIME_DIR swap, restored below.
        unsafe { std::env::set_var("XDG_RUNTIME_DIR", &dir) };

        let tx = spawn(cfg);
        tx.send(Command::SetSettings(RpcSettings {
            enabled: true,
            ..Default::default()
        }))
        .unwrap();
        tx.send(Command::Join(JoinInfo {
            place_id: "142823291".to_string(),
            job_id: String::new(),
            user_id: String::new(),
            ip: "128.116.13.34".to_string(),
            city: Some("Amsterdam".to_string()),
            country: Some("Netherlands".to_string()),
            ping_ms: Some(42),
            executor: String::new(),
        }))
        .unwrap();

        // Fake Discord: handshake, READY, then require an activity
        // naming the resolved game.
        let mut stream = accept_with_deadline(&listener);
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let (opcode, payload) = read_frame(&mut stream);
        assert_eq!(opcode, OP_HANDSHAKE);
        let handshake: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(handshake["client_id"], OFFICIAL_CLIENT_ID);
        // Real Discord answers the handshake with an opcode-1 FRAME
        // carrying the READY dispatch, not an opcode-0 reply.
        write_frame(
            &mut stream,
            OP_FRAME,
            br#"{"cmd":"DISPATCH","evt":"READY","data":{}}"#,
        );

        let mut seen_details = None;
        for _ in 0..40 {
            let (opcode, payload) = read_frame(&mut stream);
            assert_eq!(opcode, OP_FRAME);
            let frame: serde_json::Value = serde_json::from_slice(&payload).unwrap();
            assert_eq!(frame["cmd"], "SET_ACTIVITY");
            let activity = &frame["args"]["activity"];
            if activity["details"] == "Roblox on Linux, with Runt — Test Game" {
                assert_eq!(activity["state"], "Amsterdam, Netherlands");
                assert!(activity["timestamps"]["start"].as_u64().is_some());
                // No holder child in tests (not loader-launched):
                // the reported pid is this process's.
                assert_eq!(
                    frame["args"]["pid"].as_u64(),
                    Some(std::process::id() as u64)
                );
                seen_details = Some("Roblox on Linux, with Runt — Test Game".to_string());
                write_frame(&mut stream, OP_FRAME, &payload);
                break;
            }
            write_frame(&mut stream, OP_FRAME, &payload);
        }
        assert_eq!(
            seen_details.as_deref(),
            Some("Roblox on Linux, with Runt — Test Game")
        );

        drop(tx);
        // SAFETY: restoring the value saved above.
        unsafe {
            match old_runtime {
                Some(v) => std::env::set_var("XDG_RUNTIME_DIR", v),
                None => std::env::remove_var("XDG_RUNTIME_DIR"),
            }
        }
        std::fs::remove_dir_all(&dir).ok();
    }
}
