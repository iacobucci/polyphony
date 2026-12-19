use crate::models::{Group, Song};
use crate::priority;
use crate::storage::{atomic_write_json, config_dir, read_json_value};
use crate::yt::YtClient;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
use tokio::sync::mpsc;

pub fn liked_path() -> PathBuf {
    config_dir().join("liked.json")
}

struct LikesState {
    group: Group,
    ids: HashSet<String>,
}

fn load_from_disk() -> LikesState {
    let mut group = Group {
        title: "Liked Music".to_string(),
        yt_id: "LM".to_string(),
        ..Default::default()
    };
    if let Some(Value::Object(obj)) = read_json_value(&liked_path())
        && let Some(arr) = obj.get("contents").and_then(Value::as_array)
    {
        let songs = arr
            .iter()
            .filter_map(|v| serde_json::from_value::<Song>(v.clone()).ok())
            .map(Arc::new);
        group.set_songs_dedup(songs);
    }
    let ids = group.songs.iter().map(|s| s.yt_id.clone()).collect();
    LikesState { group, ids }
}

fn persist_group(group: &Group) {
    let contents: Vec<Value> = group
        .songs
        .iter()
        .filter_map(|s| serde_json::to_value(s.as_ref()).ok())
        .collect();
    let payload = json!({
        "id": "LM",
        "title": if group.title.is_empty() { "Liked Music" } else { &group.title },
        "contents": contents
    });
    if let Err(err) = atomic_write_json(&liked_path(), &payload) {
        tracing::warn!("Failed to save liked.json: {err}");
    }
}

static LIKES: LazyLock<Mutex<LikesState>> = LazyLock::new(|| Mutex::new(load_from_disk()));

/// Serialized queue so rapid like/unlike clicks reach YouTube strictly in order.
static RATE_TX: LazyLock<mpsc::UnboundedSender<(YtClient, String, &'static str)>> =
    LazyLock::new(|| {
        let (tx, mut rx) = mpsc::unbounded_channel::<(YtClient, String, &'static str)>();
        priority::spawn(async move {
            while let Some((yt, vid, rating)) = rx.recv().await {
                if yt.is_authenticated().await
                    && let Err(err) = yt.rate_song(&vid, rating).await
                {
                    tracing::warn!("Failed to sync rating ({rating}) for {vid}: {err}");
                }
            }
        });
        tx
    });

pub fn read() -> Group {
    LIKES
        .lock()
        .map(|s| s.group.clone())
        .unwrap_or_else(|_| Group {
            title: "Liked Music".to_string(),
            yt_id: "LM".to_string(),
            ..Default::default()
        })
}

pub fn is_liked(yt_id: &str) -> bool {
    if yt_id.is_empty() {
        return false;
    }
    LIKES
        .lock()
        .map(|s| s.ids.contains(yt_id))
        .unwrap_or(false)
}

/// Toggles like status locally and enqueues remote sync. Returns the new liked state.
pub fn toggle_like(yt: &YtClient, song: Arc<Song>) -> bool {
    if song.yt_id.is_empty() {
        return false;
    }
    let (liked, snapshot) = {
        let mut guard = LIKES.lock().unwrap_or_else(|e| e.into_inner());
        let liked = if guard.ids.contains(&song.yt_id) {
            guard.ids.remove(&song.yt_id);
            guard.group.songs.retain(|s| s.yt_id != song.yt_id);
            false
        } else {
            guard.ids.insert(song.yt_id.clone());
            guard.group.songs.insert(0, song.clone());
            true
        };
        (liked, guard.group.clone())
    };
    persist_group(&snapshot);
    let rating = if liked { "LIKE" } else { "INDIFFERENT" };
    let _ = RATE_TX.send((yt.clone(), song.yt_id.clone(), rating));
    liked
}

pub async fn sync_from_remote(yt: &YtClient) -> bool {
    if !yt.is_authenticated().await {
        return false;
    }
    let Ok(remote) = yt.album_or_playlist("LM").await else {
        return false;
    };
    let snapshot = {
        let mut guard = LIKES.lock().unwrap_or_else(|e| e.into_inner());
        let mut merged = remote.songs;
        let seen: HashSet<String> = merged.iter().map(|s| s.yt_id.clone()).collect();
        for local_song in &guard.group.songs {
            if !seen.contains(&local_song.yt_id) {
                merged.push(local_song.clone());
            }
        }
        guard.group.set_songs_dedup(merged);
        guard.ids = guard.group.songs.iter().map(|s| s.yt_id.clone()).collect();
        guard.group.clone()
    };
    persist_group(&snapshot);
    true
}
