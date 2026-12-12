// SPDX-License-Identifier: GPL-3.0-or-later
//! Roblox game metadata (name + universe id + icon thumbnail) for a
//! place id, cached under `<install>/cache/games/<place_id>.json`
//! and `<install>/cache/thumbnails/<place_id>.png`.
//!
//! Resolution is best-effort: the cache is consulted first, and the
//! network steps (all through `crate::download`, which sends the
//! Runt User-Agent) only run on a cache miss. A failed universe
//! lookup yields `None`; a failed thumbnail fetch still returns the
//! game info. Nothing here blocks beyond the underlying HTTP calls,
//! so callers that cannot wait (the server watcher) run it on a
//! detached thread.

use crate::config::Config;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Metadata resolved for one Roblox place.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GameInfo {
    pub place_id: String,
    pub universe_id: String,
    pub name: String,
}

/// Digits-only file-name component for `place_id`, so a hostile or
/// malformed id can never escape the cache directories. Falls back
/// to `"unknown"` when the id contains no digits at all.
fn sanitize_place_id(place_id: &str) -> String {
    let digits: String = place_id.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        "unknown".to_string()
    } else {
        digits
    }
}

fn cache_root(cfg: &Config) -> PathBuf {
    if !cfg.install_dir.is_empty() {
        Path::new(&cfg.install_dir).join("cache")
    } else if !cfg.cache_dir.is_empty() {
        PathBuf::from(&cfg.cache_dir)
    } else {
        PathBuf::from("cache")
    }
}

/// `<install>/cache/thumbnails/<place_id>.png` for one place; the id
/// is reduced to its digits (`"unknown"` when it has none).
pub fn thumbnail_path(cfg: &Config, place_id: &str) -> PathBuf {
    cache_root(cfg)
        .join("thumbnails")
        .join(format!("{}.png", sanitize_place_id(place_id)))
}

fn game_info_path(cfg: &Config, place_id: &str) -> PathBuf {
    cache_root(cfg)
        .join("games")
        .join(format!("{}.json", sanitize_place_id(place_id)))
}

/// Extract `universeId` (a JSON number or a numeric string) from a
/// `GET /universes/v1/places/<place>/universe` response body.
pub fn parse_universe_id(json: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let field = v.get("universeId")?;
    match field {
        serde_json::Value::String(s) => {
            let s = s.trim();
            (!s.is_empty()).then(|| s.to_string())
        }
        serde_json::Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                Some(u.to_string())
            } else if let Some(i) = n.as_i64() {
                Some(i.to_string())
            } else if let Some(f) = n.as_f64() {
                if f.is_finite() && f >= 0.0 && f.fract() == 0.0 && f <= u64::MAX as f64 {
                    Some((f as u64).to_string())
                } else {
                    None
                }
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Extract `data[0].name` from a `GET /v1/games?universeIds=…`
/// response body. `data[0].rootPlaceId` is present in these replies
/// but intentionally ignored here.
pub fn parse_game_name(json: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let first = v.get("data")?.as_array()?.first()?;
    let name = first.get("name")?.as_str()?;
    if name.trim().is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}

/// Extract `data[0].imageUrl` from a game-icons thumbnail response.
pub fn parse_thumbnail_url(json: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let first = v.get("data")?.as_array()?.first()?;
    let url = first.get("imageUrl")?.as_str()?;
    if url.trim().is_empty() {
        None
    } else {
        Some(url.to_string())
    }
}

/// Atomic-ish write (temp file in the same directory + rename),
/// creating parent directories first.
fn write_atomic(path: &Path, body: &[u8]) -> anyhow::Result<()> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        ".{}.tmp-{}-{n}",
        path.file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "game".to_string()),
        std::process::id()
    );
    let tmp = path
        .parent()
        .map(|p| p.join(&tmp_name))
        .unwrap_or_else(|| PathBuf::from(&tmp_name));
    std::fs::write(&tmp, body)?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

/// Best-effort thumbnail fetch + store for one universe; every
/// failure is silently ignored.
fn fetch_thumbnail(cfg: &Config, universe_id: &str, place_id: &str) {
    if universe_id.is_empty() {
        return;
    }
    let url = format!(
        "https://thumbnails.roblox.com/v1/games/icons?universeIds={universe_id}&size=256x256&format=Png&isCircular=false"
    );
    let Ok(body) = crate::download::get_text(&url, 1 << 20) else {
        return;
    };
    let Some(image_url) = parse_thumbnail_url(&body) else {
        return;
    };
    let Ok(bytes) = crate::download::get_bytes(&image_url) else {
        return;
    };
    if bytes.is_empty() {
        return;
    }
    let _ = write_atomic(&thumbnail_path(cfg, place_id), &bytes);
}

/// Resolve the game for `place_id`: cached
/// `<install>/cache/games/<place_id>.json` first (with a thumbnail
/// refresh attempt when the cached entry has a universe id but no
/// thumbnail file yet), otherwise the Roblox universes/games APIs.
/// Returns `None` when the place id is empty/digit-less or the
/// universe/name lookup fails; thumbnail failures never fail the
/// lookup.
pub fn resolve_game(cfg: &Config, place_id: &str) -> Option<GameInfo> {
    if sanitize_place_id(place_id) == "unknown" {
        return None;
    }
    let cache_path = game_info_path(cfg, place_id);
    if let Ok(raw) = std::fs::read_to_string(&cache_path) {
        if let Ok(cached) = serde_json::from_str::<GameInfo>(&raw) {
            if !cached.universe_id.is_empty() && !thumbnail_path(cfg, place_id).is_file() {
                fetch_thumbnail(cfg, &cached.universe_id, place_id);
            }
            return Some(cached);
        }
    }

    let universe_url = format!(
        "https://apis.roblox.com/universes/v1/places/{}/universe",
        sanitize_place_id(place_id)
    );
    let universe_body = crate::download::get_text(&universe_url, 1 << 20).ok()?;
    let universe_id = parse_universe_id(&universe_body)?;

    let games_url = format!("https://games.roblox.com/v1/games?universeIds={universe_id}");
    let games_body = crate::download::get_text(&games_url, 1 << 20).ok()?;
    let name = parse_game_name(&games_body)?;

    let info = GameInfo {
        place_id: place_id.to_string(),
        universe_id: universe_id.clone(),
        name,
    };
    if let Ok(body) = serde_json::to_string_pretty(&info) {
        let _ = write_atomic(&cache_path, body.as_bytes());
    }
    fetch_thumbnail(cfg, &universe_id, place_id);
    Some(info)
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
                "runt-games-test-{tag}-{}-{n}-{}",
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

        fn cfg(&self) -> Config {
            let mut cfg = Config::default();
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
    fn parse_universe_id_variants() {
        assert_eq!(
            parse_universe_id(r#"{"universeId":12345}"#),
            Some("12345".to_string())
        );
        assert_eq!(
            parse_universe_id(r#"{"universeId":"6789"}"#),
            Some("6789".to_string())
        );
        assert_eq!(parse_universe_id("{}"), None);
        assert_eq!(parse_universe_id(r#"{"universe_id":12345}"#), None);
        assert_eq!(parse_universe_id(r#"{"universeId":null}"#), None);
        assert_eq!(parse_universe_id(r#"{"universeId":""}"#), None);
        assert_eq!(parse_universe_id(r#"{"universeId":true}"#), None);
        assert_eq!(parse_universe_id("not json"), None);
        assert_eq!(parse_universe_id(""), None);
    }

    #[test]
    fn parse_game_name_variants() {
        assert_eq!(
            parse_game_name(
                r#"{"data":[{"id":1,"name":"Brookhaven RP","rootPlaceId":4924922222}]}"#
            ),
            Some("Brookhaven RP".to_string())
        );
        assert_eq!(parse_game_name(r#"{"data":[]}"#), None);
        assert_eq!(parse_game_name(r#"{"data":[{}]}"#), None);
        assert_eq!(parse_game_name(r#"{"data":[{"name":""}]}"#), None);
        assert_eq!(parse_game_name(r#"{"data":[{"name":123}]}"#), None);
        assert_eq!(parse_game_name("{}"), None);
        assert_eq!(parse_game_name("not json"), None);
    }

    #[test]
    fn parse_thumbnail_url_variants() {
        assert_eq!(
            parse_thumbnail_url(
                r#"{"data":[{"imageUrl":"https://cdn.example/icon.png","targetId":1}]}"#
            ),
            Some("https://cdn.example/icon.png".to_string())
        );
        assert_eq!(parse_thumbnail_url(r#"{"data":[]}"#), None);
        assert_eq!(parse_thumbnail_url(r#"{"data":[{}]}"#), None);
        assert_eq!(parse_thumbnail_url(r#"{"data":[{"imageUrl":""}]}"#), None);
        assert_eq!(parse_thumbnail_url("{}"), None);
        assert_eq!(parse_thumbnail_url("not json"), None);
    }

    #[test]
    fn thumbnail_path_sanitizes_place_id() {
        let mut cfg = Config::default();
        cfg.set_install_dir("/tmp/runt-games-test/install");
        assert_eq!(
            thumbnail_path(&cfg, "142823291"),
            PathBuf::from("/tmp/runt-games-test/install/cache/thumbnails/142823291.png")
        );
        assert_eq!(
            thumbnail_path(&cfg, "12a3/../45"),
            PathBuf::from("/tmp/runt-games-test/install/cache/thumbnails/12345.png")
        );
        assert_eq!(
            thumbnail_path(&cfg, ""),
            PathBuf::from("/tmp/runt-games-test/install/cache/thumbnails/unknown.png")
        );
        assert_eq!(
            thumbnail_path(&cfg, "../../etc"),
            PathBuf::from("/tmp/runt-games-test/install/cache/thumbnails/unknown.png")
        );
    }

    #[test]
    fn resolve_game_cache_hit_without_universe() {
        let dir = TestDir::new("cache-hit");
        let cfg = dir.cfg();
        let info = GameInfo {
            place_id: "12345".to_string(),
            universe_id: String::new(),
            name: "Cached Game".to_string(),
        };
        let path = game_info_path(&cfg, "12345");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, serde_json::to_string_pretty(&info).unwrap()).unwrap();
        assert_eq!(resolve_game(&cfg, "12345"), Some(info));
    }

    #[test]
    fn resolve_game_cache_hit_with_thumbnail_present() {
        let dir = TestDir::new("cache-hit-thumb");
        let cfg = dir.cfg();
        let info = GameInfo {
            place_id: "999".to_string(),
            universe_id: "777".to_string(),
            name: "Has Icon".to_string(),
        };
        let path = game_info_path(&cfg, "999");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, serde_json::to_string_pretty(&info).unwrap()).unwrap();
        let thumb = thumbnail_path(&cfg, "999");
        std::fs::create_dir_all(thumb.parent().unwrap()).unwrap();
        std::fs::write(&thumb, b"png-bytes").unwrap();
        assert_eq!(resolve_game(&cfg, "999"), Some(info));
    }

    #[test]
    fn resolve_game_rejects_empty_or_digitless_place() {
        let dir = TestDir::new("empty-place");
        let cfg = dir.cfg();
        assert_eq!(resolve_game(&cfg, ""), None);
        assert_eq!(resolve_game(&cfg, "abc"), None);
    }
}
