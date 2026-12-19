use crate::constants::{
    DEFAULT_AUDIO_CACHE_MB, DEFAULT_HEIGHT, DEFAULT_PREFETCH_COUNT, DEFAULT_THUMBNAIL_CACHE_MB,
    DEFAULT_WIDTH,
};
use crate::models::PlaybackMode;
use crate::storage::{atomic_write_json, config_dir, read_json_value};
use serde_json::{Map, Value};
use std::path::PathBuf;
use std::sync::{LazyLock, RwLock};

// Exact Monophony settings.json keys
pub const KEY_VOLUME: &str = "volume";
pub const KEY_WINDOW_WIDTH: &str = "window-width";
pub const KEY_WINDOW_HEIGHT: &str = "window-height";
pub const KEY_MODE: &str = "mode";
pub const KEY_OAUTH_CLIENT_ID: &str = "oauth_client_id";
pub const KEY_OAUTH_CLIENT_SECRET: &str = "oauth_client_secret";
pub const KEY_CACHE_ENABLED: &str = "cache_enabled";
pub const KEY_CACHE_MAX_SIZE_MB: &str = "cache_max_size_mb";
pub const KEY_THUMBNAIL_CACHE_ENABLED: &str = "thumbnail_cache_enabled";
pub const KEY_THUMBNAIL_CACHE_MAX_SIZE_MB: &str = "thumbnail_cache_max_size_mb";
pub const KEY_PREFETCH_ENABLED: &str = "prefetch_enabled";
pub const KEY_PREFETCH_COUNT: &str = "prefetch_count";
pub const KEY_AUTO_SYNC_PLAYLISTS: &str = "auto_sync_playlists";
pub const KEY_AUTO_SYNC_DOWNLOADS: &str = "auto_sync_downloads";

pub fn settings_path() -> PathBuf {
    config_dir().join("settings.json")
}

static SETTINGS: LazyLock<RwLock<Map<String, Value>>> = LazyLock::new(|| {
    let map = read_json_value(&settings_path())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    RwLock::new(map)
});

pub fn reload() {
    let map = read_json_value(&settings_path())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    if let Ok(mut guard) = SETTINGS.write() {
        *guard = map;
    }
}

pub fn flush() {
    let snapshot = match SETTINGS.read() {
        Ok(guard) => Value::Object(guard.clone()),
        Err(_) => return,
    };
    if let Err(err) = atomic_write_json(&settings_path(), &snapshot) {
        tracing::warn!("Failed to save settings.json: {err}");
    }
}

pub fn save_key(key: &str, value: Value) {
    {
        if let Ok(mut guard) = SETTINGS.write() {
            if guard.get(key) == Some(&value) {
                return;
            }
            guard.insert(key.to_string(), value);
        } else {
            return;
        }
    }
    flush();
}

pub fn save_many(entries: &[(&str, Value)]) {
    let mut changed = false;
    if let Ok(mut guard) = SETTINGS.write() {
        for (k, v) in entries {
            if guard.get(*k) != Some(v) {
                guard.insert((*k).to_string(), v.clone());
                changed = true;
            }
        }
    }
    if changed {
        flush();
    }
}

pub fn get_bool(key: &str, default: bool) -> bool {
    SETTINGS
        .read()
        .ok()
        .and_then(|m| m.get(key).and_then(Value::as_bool))
        .unwrap_or(default)
}

pub fn get_f64(key: &str, default: f64) -> f64 {
    SETTINGS
        .read()
        .ok()
        .and_then(|m| m.get(key).and_then(Value::as_f64))
        .unwrap_or(default)
}

pub fn get_i64(key: &str, default: i64) -> i64 {
    SETTINGS
        .read()
        .ok()
        .and_then(|m| {
            m.get(key).and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_f64().map(|f| f as i64))
            })
        })
        .unwrap_or(default)
}

pub fn get_u64(key: &str, default: u64) -> u64 {
    let v = get_i64(key, default as i64);
    if v < 0 { 0 } else { v as u64 }
}

pub fn get_string(key: &str) -> Option<String> {
    SETTINGS
        .read()
        .ok()
        .and_then(|m| m.get(key).and_then(Value::as_str).map(ToOwned::to_owned))
        .filter(|s| !s.is_empty())
}

// Convenience typed accessors
pub fn volume() -> f64 {
    get_f64(KEY_VOLUME, 1.0).clamp(0.0, 1.0)
}

pub fn set_volume(v: f64) {
    save_key(KEY_VOLUME, Value::from(v.clamp(0.0, 1.0)));
}

pub fn window_size() -> (i32, i32) {
    let w = get_i64(KEY_WINDOW_WIDTH, DEFAULT_WIDTH as i64).max(360) as i32;
    let h = get_i64(KEY_WINDOW_HEIGHT, DEFAULT_HEIGHT as i64).max(360) as i32;
    (w, h)
}

pub fn set_window_size(w: i32, h: i32) {
    save_many(&[
        (KEY_WINDOW_WIDTH, Value::from(w.max(360))),
        (KEY_WINDOW_HEIGHT, Value::from(h.max(360))),
    ]);
}

pub fn playback_mode() -> PlaybackMode {
    PlaybackMode::from_u8(get_u64(KEY_MODE, 0) as u8)
}

pub fn set_playback_mode(mode: PlaybackMode) {
    save_key(KEY_MODE, Value::from(mode.as_u8()));
}

pub fn oauth_client_id() -> Option<String> {
    get_string(KEY_OAUTH_CLIENT_ID)
}

pub fn oauth_client_secret() -> Option<String> {
    get_string(KEY_OAUTH_CLIENT_SECRET)
}

pub fn set_oauth_client_id(id: &str) {
    save_key(KEY_OAUTH_CLIENT_ID, Value::from(id.trim()));
}

pub fn set_oauth_client_secret(secret: &str) {
    save_key(KEY_OAUTH_CLIENT_SECRET, Value::from(secret.trim()));
}

pub fn cache_enabled() -> bool {
    get_bool(KEY_CACHE_ENABLED, true)
}

pub fn cache_max_size_mb() -> u64 {
    get_u64(KEY_CACHE_MAX_SIZE_MB, DEFAULT_AUDIO_CACHE_MB).max(50)
}

pub fn thumbnail_cache_enabled() -> bool {
    get_bool(KEY_THUMBNAIL_CACHE_ENABLED, true)
}

pub fn thumbnail_cache_max_size_mb() -> u64 {
    get_u64(KEY_THUMBNAIL_CACHE_MAX_SIZE_MB, DEFAULT_THUMBNAIL_CACHE_MB).max(20)
}

pub fn prefetch_enabled() -> bool {
    get_bool(KEY_PREFETCH_ENABLED, true)
}

pub fn prefetch_count() -> usize {
    get_u64(KEY_PREFETCH_COUNT, DEFAULT_PREFETCH_COUNT as u64).clamp(1, 20) as usize
}

pub fn auto_sync_playlists() -> bool {
    get_bool(KEY_AUTO_SYNC_PLAYLISTS, true)
}

pub fn auto_sync_downloads() -> bool {
    get_bool(KEY_AUTO_SYNC_DOWNLOADS, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_unknown_keys_in_json_map() {
        let mut map: Map<String, Value> = serde_json::from_str(
            r#"{"volume": 0.5, "custom_flag": true, "mode": 3}"#,
        )
        .unwrap();
        map.insert(KEY_VOLUME.to_string(), Value::from(0.8));
        assert_eq!(map.get("custom_flag"), Some(&Value::from(true)));
        assert_eq!(map.get("volume"), Some(&Value::from(0.8)));
        assert_eq!(map.get("mode"), Some(&Value::from(3)));
    }
}
