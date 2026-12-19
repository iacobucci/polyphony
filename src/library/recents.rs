use crate::constants::MAX_RECENT_SONGS;
use crate::models::{Group, Song};
use crate::storage::{atomic_write_json, config_dir, read_json_value};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};

static RECENTS_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

pub fn recents_path() -> PathBuf {
    config_dir().join("recent-songs.json")
}

fn read_unlocked() -> Group {
    let mut g = Group {
        title: "Recently Played".to_string(),
        ..Default::default()
    };
    if let Some(Value::Array(arr)) = read_json_value(&recents_path()) {
        let songs = arr
            .into_iter()
            .filter_map(|v| serde_json::from_value::<Song>(v).ok())
            .map(Arc::new);
        g.set_songs_dedup(songs);
    }
    g
}

pub fn read() -> Group {
    let _g = RECENTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    read_unlocked()
}

pub fn add(song: Arc<Song>) {
    if song.yt_id.is_empty() {
        return;
    }
    let _g = RECENTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut grp = read_unlocked();
    grp.songs.retain(|s| s.yt_id != song.yt_id);
    grp.songs.insert(0, song);
    grp.songs.truncate(MAX_RECENT_SONGS);
    let raw: Vec<&Song> = grp.songs.iter().map(|s| s.as_ref()).collect();
    if let Err(err) = atomic_write_json(&recents_path(), &raw) {
        tracing::warn!("Failed to save recent-songs.json: {err}");
    }
}

pub fn clear() {
    let _g = RECENTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let empty: Vec<Song> = Vec::new();
    let _ = atomic_write_json(&recents_path(), &empty);
}
