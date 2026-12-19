use crate::constants::{AUDIO_CACHE_EXTS, THUMBNAIL_CACHE_EXTS, URI_CACHE_TTL_SECS};
use crate::models::Song;
use crate::priority;
use crate::settings;
use crate::storage::{
    atomic_write_bytes, atomic_write_json_compact, audio_cache_dir, cache_dir,
    flatpak_audio_cache_dir, flatpak_cache_dir, flatpak_thumbnails_cache_dir,
    thumbnails_cache_dir,
};
use futures_util::StreamExt;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedUri {
    uri: String,
    timestamp: f64,
}

struct UriCacheState {
    entries: HashMap<String, CachedUri>,
    dirty: bool,
    flush_scheduled: bool,
}

fn uri_cache_path() -> PathBuf {
    cache_dir().join("uri_cache.json")
}

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

fn load_uri_cache_file(path: &Path, now: f64) -> HashMap<String, CachedUri> {
    let Ok(bytes) = fs::read(path) else {
        return HashMap::new();
    };
    let Ok(raw) = serde_json::from_slice::<HashMap<String, CachedUri>>(&bytes) else {
        return HashMap::new();
    };
    raw.into_iter()
        .filter(|(k, v)| {
            !k.is_empty()
                && !v.uri.is_empty()
                && v.uri != "[nonexistent]"
                && (now - v.timestamp) < URI_CACHE_TTL_SECS as f64
        })
        .collect()
}

static URI_CACHE: LazyLock<Mutex<UriCacheState>> = LazyLock::new(|| {
    let now = now_secs();
    let mut entries = HashMap::new();
    // Load Flatpak fallback first so primary cache entries take precedence.
    if let Some(fp_dir) = flatpak_cache_dir() {
        entries.extend(load_uri_cache_file(&fp_dir.join("uri_cache.json"), now));
    }
    entries.extend(load_uri_cache_file(&uri_cache_path(), now));
    Mutex::new(UriCacheState {
        entries,
        dirty: false,
        flush_scheduled: false,
    })
});

pub fn get_cached_uri(yt_id: &str) -> Option<String> {
    if yt_id.is_empty() {
        return None;
    }
    let now = now_secs();
    let (result, needs_flush) = {
        let mut guard = URI_CACHE.lock().ok()?;
        let entry = guard.entries.get(yt_id)?;
        if (now - entry.timestamp) < URI_CACHE_TTL_SECS as f64 {
            (Some(entry.uri.clone()), false)
        } else {
            guard.entries.remove(yt_id);
            guard.dirty = true;
            (None, true)
        }
    };
    if needs_flush {
        schedule_uri_flush();
    }
    result
}

pub fn save_cached_uri(yt_id: &str, uri: &str) {
    if yt_id.is_empty() || uri.is_empty() || uri == "[nonexistent]" {
        return;
    }
    let needs_flush = if let Ok(mut guard) = URI_CACHE.lock() {
        guard.entries.insert(
            yt_id.to_string(),
            CachedUri {
                uri: uri.to_string(),
                timestamp: now_secs(),
            },
        );
        guard.dirty = true;
        true
    } else {
        false
    };
    if needs_flush {
        schedule_uri_flush();
    }
}

pub fn invalidate_cached_uri(yt_id: &str) {
    if yt_id.is_empty() {
        return;
    }
    let needs_flush = if let Ok(mut guard) = URI_CACHE.lock()
        && guard.entries.remove(yt_id).is_some()
    {
        guard.dirty = true;
        true
    } else {
        false
    };
    if needs_flush {
        schedule_uri_flush();
    }
}

fn schedule_uri_flush() {
    let should_spawn = if let Ok(mut guard) = URI_CACHE.lock() {
        if guard.flush_scheduled {
            false
        } else {
            guard.flush_scheduled = true;
            true
        }
    } else {
        false
    };
    if should_spawn {
        priority::spawn(async {
            tokio::time::sleep(Duration::from_secs(2)).await;
            flush_uri_cache();
        });
    }
}

pub fn flush_uri_cache() {
    let snapshot = {
        let Ok(mut guard) = URI_CACHE.lock() else {
            return;
        };
        guard.flush_scheduled = false;
        if !guard.dirty {
            return;
        }
        guard.dirty = false;
        let now = now_secs();
        guard
            .entries
            .retain(|_, v| (now - v.timestamp) < URI_CACHE_TTL_SECS as f64);
        guard.entries.clone()
    };
    if let Err(err) = atomic_write_json_compact(&uri_cache_path(), &snapshot) {
        tracing::warn!("Failed to flush uri_cache.json: {err}");
    }
}

// --- High-res thumbnail URL rewrite ---

static RE_WH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"=w\d+-h\d+[^=]*").unwrap());
static RE_S: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"=s\d+[^=]*").unwrap());
static RE_YTIMG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/(sddefault|hqdefault|mqdefault|default)\.jpg$").unwrap());

pub fn high_res_thumbnail_url(url: &str) -> String {
    if url.is_empty() {
        return String::new();
    }
    if url.contains("=w") && url.contains("-h") {
        return RE_WH.replace(url, "=w512-h512-l90-rj").into_owned();
    }
    if url.contains("=s") && url.contains("googleusercontent.com") {
        return RE_S.replace(url, "=s512-l90-rj").into_owned();
    }
    if url.contains("i.ytimg.com/vi/") {
        let base = url.split('?').next().unwrap_or(url);
        return RE_YTIMG.replace(base, "/hqdefault.jpg").into_owned();
    }
    url.to_string()
}

// --- Audio & Thumbnail disk caches with Flatpak fallback ---

fn find_file_in_dir(dir: &Path, yt_id: &str, exts: &[&str]) -> Option<PathBuf> {
    for ext in exts {
        let candidate = dir.join(format!("{yt_id}{ext}"));
        if let Ok(meta) = fs::metadata(&candidate)
            && meta.is_file()
            && meta.len() > 0
        {
            return Some(candidate);
        }
    }
    None
}

pub fn get_cached_audio_file(song: &Song) -> Option<PathBuf> {
    if song.yt_id.is_empty() {
        return None;
    }
    if let Some(p) = find_file_in_dir(&audio_cache_dir(), &song.yt_id, AUDIO_CACHE_EXTS) {
        return Some(p);
    }
    if let Some(fp) = flatpak_audio_cache_dir() {
        return find_file_in_dir(&fp, &song.yt_id, AUDIO_CACHE_EXTS);
    }
    None
}

pub fn is_audio_cached(song: &Song) -> bool {
    get_cached_audio_file(song).is_some()
}

pub fn get_cached_thumbnail(yt_id: &str) -> Option<PathBuf> {
    if yt_id.is_empty() {
        return None;
    }
    if let Some(p) = find_file_in_dir(&thumbnails_cache_dir(), yt_id, THUMBNAIL_CACHE_EXTS) {
        return Some(p);
    }
    if let Some(fp) = flatpak_thumbnails_cache_dir() {
        return find_file_in_dir(&fp, yt_id, THUMBNAIL_CACHE_EXTS);
    }
    None
}

fn dir_size_bytes(dir: &Path) -> u64 {
    let mut total = 0u64;
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    for entry in entries.flatten() {
        if let Ok(meta) = entry.metadata() {
            if meta.is_file() {
                total = total.saturating_add(meta.len());
            } else if meta.is_dir() {
                total = total.saturating_add(dir_size_bytes(&entry.path()));
            }
        }
    }
    total
}

pub fn audio_cache_size_mb() -> f64 {
    dir_size_bytes(&audio_cache_dir()) as f64 / (1024.0 * 1024.0)
}

pub fn thumbnail_cache_size_mb() -> f64 {
    dir_size_bytes(&thumbnails_cache_dir()) as f64 / (1024.0 * 1024.0)
}

pub fn clear_audio_cache() -> bool {
    let dir = audio_cache_dir();
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).is_ok()
}

pub fn clear_thumbnail_cache() -> bool {
    let dir = thumbnails_cache_dir();
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).is_ok()
}

fn enforce_lru_limit(dir: &Path, max_mb: u64) {
    let max_bytes = max_mb.saturating_mul(1024 * 1024);
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    let mut total = 0u64;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("part") {
            continue;
        }
        if let Ok(meta) = entry.metadata()
            && meta.is_file()
        {
            let mtime = meta.modified().unwrap_or(UNIX_EPOCH);
            let len = meta.len();
            total = total.saturating_add(len);
            files.push((path, len, mtime));
        }
    }
    if total <= max_bytes {
        return;
    }
    // Oldest first: O(n log n), no O(n^2) pop(0)
    files.sort_by_key(|(_, _, mtime)| *mtime);
    for (path, len, _) in files {
        if total <= max_bytes {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
}

pub fn enforce_audio_cache_limit() {
    enforce_lru_limit(&audio_cache_dir(), settings::cache_max_size_mb());
}

pub fn enforce_thumbnail_cache_limit() {
    enforce_lru_limit(
        &thumbnails_cache_dir(),
        settings::thumbnail_cache_max_size_mb(),
    );
}

// In-flight deduplication for thumbnail downloads
static IN_FLIGHT_THUMBS: LazyLock<Mutex<HashMap<String, std::sync::Arc<Notify>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

static HTTP_CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent(crate::constants::YTM_USER_AGENT)
        .build()
        .expect("Failed to build cache HTTP client")
});

pub async fn fetch_thumbnail(yt_id: &str, url: &str) -> Option<PathBuf> {
    if yt_id.is_empty() || url.is_empty() || !settings::thumbnail_cache_enabled() {
        return get_cached_thumbnail(yt_id);
    }
    if let Some(existing) = get_cached_thumbnail(yt_id) {
        return Some(existing);
    }

    // Deduplicate concurrent fetches for the same yt_id
    let waiter = {
        let mut map = IN_FLIGHT_THUMBS.lock().ok()?;
        if let Some(notify) = map.get(yt_id) {
            Some(notify.clone())
        } else {
            map.insert(yt_id.to_string(), std::sync::Arc::new(Notify::new()));
            None
        }
    };
    if let Some(notify) = waiter {
        notify.notified().await;
        return get_cached_thumbnail(yt_id);
    }

    let hi_url = high_res_thumbnail_url(url);
    let result = async {
        let resp = HTTP_CLIENT.get(&hi_url).send().await.ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let ext = match resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
        {
            ct if ct.contains("png") => "png",
            ct if ct.contains("webp") => "webp",
            _ => "jpg",
        };
        let bytes = resp.bytes().await.ok()?;
        if bytes.is_empty() {
            return None;
        }
        let dest = thumbnails_cache_dir().join(format!("{yt_id}.{ext}"));
        let dest_clone = dest.clone();
        priority::spawn_blocking(move || {
            let _ = atomic_write_bytes(&dest_clone, &bytes);
            enforce_thumbnail_cache_limit();
        })
        .await
        .ok()?;
        Some(dest)
    }
    .await;

    if let Ok(mut map) = IN_FLIGHT_THUMBS.lock()
        && let Some(notify) = map.remove(yt_id)
    {
        notify.notify_waiters();
    }
    result
}

// In-flight deduplication for audio caching
static IN_FLIGHT_AUDIO: LazyLock<Mutex<HashSet<String>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

/// Downloads an audio stream directly via HTTP using an already-resolved URI (zero yt-dlp overhead),
/// writing atomically via a `.part` file.
pub async fn cache_audio_from_uri(
    yt_id: &str,
    uri: &str,
    cancel: &CancellationToken,
) -> Option<PathBuf> {
    if yt_id.is_empty() || uri.is_empty() || !settings::cache_enabled() {
        return None;
    }
    let dummy = Song::from_id(yt_id);
    if let Some(existing) = get_cached_audio_file(&dummy) {
        return Some(existing);
    }

    {
        let mut set = IN_FLIGHT_AUDIO.lock().ok()?;
        if !set.insert(yt_id.to_string()) {
            return None;
        }
    }
    let res = async {
        let resp = tokio::select! {
            _ = cancel.cancelled() => return None,
            r = HTTP_CLIENT.get(uri).timeout(Duration::from_secs(60)).send() => r.ok()?,
        };
        if !resp.status().is_success() {
            return None;
        }
        let ct = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_lowercase();
        let ext = if ct.contains("mp4") || ct.contains("m4a") || ct.contains("aac") {
            "m4a"
        } else if ct.contains("mpeg") || ct.contains("mp3") {
            "mp3"
        } else if ct.contains("ogg") || ct.contains("opus") {
            "opus"
        } else {
            "webm"
        };

        let dir = audio_cache_dir();
        let part_path = dir.join(format!("{yt_id}.{ext}.part"));
        let final_path = dir.join(format!("{yt_id}.{ext}"));

        let mut file = fs::File::create(&part_path).ok()?;
        let mut stream = resp.bytes_stream();
        let mut wrote_any = false;

        loop {
            tokio::select! {
                _ = cancel.cancelled() => {
                    drop(file);
                    let _ = fs::remove_file(&part_path);
                    return None;
                }
                chunk = stream.next() => match chunk {
                    Some(Ok(bytes)) => {
                        if file.write_all(&bytes).is_err() {
                            drop(file);
                            let _ = fs::remove_file(&part_path);
                            return None;
                        }
                        wrote_any = true;
                    }
                    Some(Err(_)) => {
                        drop(file);
                        let _ = fs::remove_file(&part_path);
                        return None;
                    }
                    None => break,
                }
            }
        }
        if !wrote_any || file.flush().is_err() {
            drop(file);
            let _ = fs::remove_file(&part_path);
            return None;
        }
        drop(file);
        if fs::rename(&part_path, &final_path).is_err() {
            let _ = fs::remove_file(&part_path);
            return None;
        }
        let _ = priority::spawn_blocking(enforce_audio_cache_limit).await;
        Some(final_path)
    }
    .await;

    if let Ok(mut set) = IN_FLIGHT_AUDIO.lock() {
        set.remove(yt_id);
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_thumbnail_urls_to_high_res() {
        assert_eq!(
            high_res_thumbnail_url(
                "https://yt3.googleusercontent.com/abc=w60-h60-l90-rj"
            ),
            "https://yt3.googleusercontent.com/abc=w512-h512-l90-rj"
        );
        assert_eq!(
            high_res_thumbnail_url("https://yt3.googleusercontent.com/abc=s120-c-k-c0x00ffffff-no-rj"),
            "https://yt3.googleusercontent.com/abc=s512-l90-rj"
        );
        assert_eq!(
            high_res_thumbnail_url("https://i.ytimg.com/vi/abc/mqdefault.jpg?sqp=123"),
            "https://i.ytimg.com/vi/abc/hqdefault.jpg"
        );
    }

    #[test]
    fn uri_cache_save_get_invalidate_does_not_deadlock() {
        let key = format!("__test_{}", fastrand::u64(..));
        save_cached_uri(&key, "https://example.com/audio.webm");
        assert_eq!(
            get_cached_uri(&key).as_deref(),
            Some("https://example.com/audio.webm")
        );
        invalidate_cached_uri(&key);
        assert_eq!(get_cached_uri(&key), None);
    }
}
