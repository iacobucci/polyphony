use crate::models::{Group, Song};
use crate::priority;
use crate::storage::{atomic_write_json, config_dir, read_json_value};
use crate::yt::YtClient;
use anyhow::{Result, anyhow};
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

static PLAYLISTS_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

pub fn playlists_path() -> PathBuf {
    config_dir().join("playlists.json")
}

pub fn external_playlists_path() -> PathBuf {
    config_dir().join("external-playlists.json")
}

fn read_local_unlocked() -> Vec<Group> {
    let Some(Value::Object(map)) = read_json_value(&playlists_path()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (title, val) in map {
        let mut grp = Group {
            title,
            ..Default::default()
        };
        match val {
            // Current format: {"contents": [...], "id": "...", "is_favorite": true}
            Value::Object(obj) => {
                if let Some(id) = obj.get("id").and_then(Value::as_str) {
                    grp.yt_id = id.to_string();
                }
                if let Some(fav) = obj.get("is_favorite").and_then(Value::as_bool) {
                    grp.is_favorite = fav;
                }
                if let Some(arr) = obj.get("contents").and_then(Value::as_array) {
                    let songs = arr
                        .iter()
                        .filter_map(|v| serde_json::from_value::<Song>(v.clone()).ok())
                        .map(Arc::new);
                    grp.set_songs_dedup(songs);
                }
            }
            // Legacy format: plain list of songs
            Value::Array(arr) => {
                let songs = arr
                    .iter()
                    .filter_map(|v| serde_json::from_value::<Song>(v.clone()).ok())
                    .map(Arc::new);
                grp.set_songs_dedup(songs);
            }
            _ => {}
        }
        out.push(grp);
    }
    out
}

fn write_local_unlocked(playlists: &[Group]) -> Result<()> {
    let mut map = Map::new();
    for pl in playlists {
        let mut obj = Map::new();
        let contents: Vec<Value> = pl
            .songs
            .iter()
            .filter_map(|s| serde_json::to_value(s.as_ref()).ok())
            .collect();
        obj.insert("contents".to_string(), Value::Array(contents));
        if !pl.yt_id.is_empty() {
            obj.insert("id".to_string(), Value::String(pl.yt_id.clone()));
        }
        if pl.is_favorite {
            obj.insert("is_favorite".to_string(), Value::Bool(true));
        }
        map.insert(pl.title.clone(), Value::Object(obj));
    }
    atomic_write_json(&playlists_path(), &Value::Object(map))
}

fn read_external_unlocked() -> Vec<Group> {
    let Some(Value::Array(arr)) = read_json_value(&external_playlists_path()) else {
        return Vec::new();
    };
    arr.into_iter()
        .filter_map(|v| serde_json::from_value::<Group>(v).ok())
        .collect()
}

fn write_external_unlocked(playlists: &[Group]) -> Result<()> {
    atomic_write_json(&external_playlists_path(), playlists)
}

pub fn read_all() -> Vec<Group> {
    let _g = PLAYLISTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    read_local_unlocked()
}

pub fn read_external() -> Vec<Group> {
    let _g = PLAYLISTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    read_external_unlocked()
}

pub fn read_sorted() -> Vec<Group> {
    let mut list = read_all();
    list.sort_by(|a, b| {
        b.is_favorite
            .cmp(&a.is_favorite)
            .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
    });
    list
}

fn make_unique_name_from(base: &str, existing: &HashSet<String>) -> String {
    let trimmed = if base.trim().is_empty() {
        "Playlist"
    } else {
        base.trim()
    };
    if !existing.contains(trimmed) {
        return trimmed.to_string();
    }
    let mut i = 1u32;
    loop {
        let candidate = format!("{trimmed} ({i})");
        if !existing.contains(&candidate) {
            return candidate;
        }
        i += 1;
    }
}

pub fn add_local(mut playlist: Group) -> String {
    let _g = PLAYLISTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = read_local_unlocked();
    let existing: HashSet<String> = all
        .iter()
        .chain(read_external_unlocked().iter())
        .map(|g| g.title.clone())
        .collect();
    let name = make_unique_name_from(&playlist.title, &existing);
    playlist.title = name.clone();
    all.push(playlist);
    if let Err(err) = write_local_unlocked(&all) {
        tracing::warn!("Failed to write playlists.json: {err}");
    }
    name
}

pub fn add_external(mut playlist: Group, overwrite: bool) -> String {
    let _g = PLAYLISTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut ext = read_external_unlocked();
    if overwrite {
        ext.retain(|g| g.title != playlist.title && (playlist.yt_id.is_empty() || g.yt_id != playlist.yt_id));
    } else {
        let existing: HashSet<String> = ext
            .iter()
            .chain(read_local_unlocked().iter())
            .map(|g| g.title.clone())
            .collect();
        playlist.title = make_unique_name_from(&playlist.title, &existing);
    }
    let title = playlist.title.clone();
    ext.push(playlist);
    if let Err(err) = write_external_unlocked(&ext) {
        tracing::warn!("Failed to write external-playlists.json: {err}");
    }
    title
}

pub fn rename_local(old_name: &str, new_name: &str) -> String {
    let _g = PLAYLISTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = read_local_unlocked();
    let existing: HashSet<String> = all
        .iter()
        .filter(|g| g.title != old_name)
        .map(|g| g.title.clone())
        .chain(read_external_unlocked().into_iter().map(|g| g.title))
        .collect();
    let final_name = make_unique_name_from(new_name, &existing);
    if let Some(pl) = all.iter_mut().find(|g| g.title == old_name) {
        pl.title = final_name.clone();
    }
    if let Err(err) = write_local_unlocked(&all) {
        tracing::warn!("Failed to rename playlist: {err}");
    }
    final_name
}

/// Deletes a local playlist and returns the removed `Group` (for Undo toast and optional remote sync).
pub fn delete_local(name: &str) -> Option<Group> {
    let _g = PLAYLISTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = read_local_unlocked();
    let idx = all.iter().position(|g| g.title == name)?;
    let removed = all.remove(idx);
    if let Err(err) = write_local_unlocked(&all) {
        tracing::warn!("Failed to delete playlist: {err}");
    }
    Some(removed)
}

pub fn delete_external(name: &str) -> Option<Group> {
    let _g = PLAYLISTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = read_external_unlocked();
    let idx = all.iter().position(|g| g.title == name)?;
    let removed = all.remove(idx);
    if let Err(err) = write_external_unlocked(&all) {
        tracing::warn!("Failed to delete external playlist: {err}");
    }
    Some(removed)
}

pub fn restore_local(playlist: Group) {
    let _g = PLAYLISTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = read_local_unlocked();
    if !all.iter().any(|g| g.title == playlist.title) {
        all.push(playlist);
        let _ = write_local_unlocked(&all);
    }
}

pub fn restore_external(playlist: Group) {
    let _g = PLAYLISTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = read_external_unlocked();
    if !all.iter().any(|g| g.title == playlist.title) {
        all.push(playlist);
        let _ = write_external_unlocked(&all);
    }
}

/// Adds songs to a local playlist and returns its remote `yt_id` (if synced) and added song IDs.
pub fn add_songs(playlist_name: &str, songs: &[Arc<Song>]) -> (Option<String>, Vec<String>) {
    let _g = PLAYLISTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = read_local_unlocked();
    let Some(pl) = all.iter_mut().find(|g| g.title == playlist_name) else {
        return (None, Vec::new());
    };
    let mut existing: HashSet<String> = pl.songs.iter().map(|s| s.yt_id.clone()).collect();
    let mut added_ids = Vec::new();
    for song in songs {
        if !song.yt_id.is_empty() && existing.insert(song.yt_id.clone()) {
            pl.songs.push(song.clone());
            added_ids.push(song.yt_id.clone());
        }
    }
    let remote_id = if !pl.yt_id.is_empty() {
        Some(pl.yt_id.clone())
    } else {
        None
    };
    if !added_ids.is_empty() {
        let _ = write_local_unlocked(&all);
    }
    (remote_id, added_ids)
}

pub fn remove_song(playlist_name: &str, song_yt_id: &str) -> Option<String> {
    let _g = PLAYLISTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = read_local_unlocked();
    let pl = all.iter_mut().find(|g| g.title == playlist_name)?;
    let before = pl.songs.len();
    pl.songs.retain(|s| s.yt_id != song_yt_id);
    if pl.songs.len() != before {
        let remote_id = (!pl.yt_id.is_empty()).then(|| pl.yt_id.clone());
        let _ = write_local_unlocked(&all);
        return remote_id;
    }
    None
}

pub fn move_song(playlist_name: &str, from_idx: usize, to_idx: usize) {
    if from_idx == to_idx {
        return;
    }
    let _g = PLAYLISTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = read_local_unlocked();
    let Some(pl) = all.iter_mut().find(|g| g.title == playlist_name) else {
        return;
    };
    if from_idx >= pl.songs.len() || to_idx >= pl.songs.len() {
        return;
    }
    let item = pl.songs.remove(from_idx);
    pl.songs.insert(to_idx, item);
    let _ = write_local_unlocked(&all);
}

pub fn toggle_favorite(playlist_title: &str) -> bool {
    let _g = PLAYLISTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = read_local_unlocked();
    let Some(pl) = all.iter_mut().find(|g| g.title == playlist_title) else {
        return false;
    };
    pl.is_favorite = !pl.is_favorite;
    let new_state = pl.is_favorite;
    let _ = write_local_unlocked(&all);
    new_state
}

pub fn extract_playlist_id(url_or_id: &str) -> String {
    let s = url_or_id.trim();
    if let Some((_, rest)) = s.rsplit_once("list=") {
        rest.split('&').next().unwrap_or(rest).to_string()
    } else {
        s.to_string()
    }
}

pub async fn import_playlist(
    yt: &YtClient,
    name: &str,
    url_or_id: &str,
    local: bool,
    overwrite: bool,
) -> Result<Group> {
    let pid = extract_playlist_id(url_or_id);
    if pid.is_empty() {
        return Err(anyhow!("Invalid playlist URL or ID"));
    }
    let mut grp = yt.album_or_playlist(&pid).await?;
    if !name.trim().is_empty() {
        grp.title = name.trim().to_string();
    }
    if grp.title.is_empty() {
        grp.title = pid;
    }
    if local {
        grp.title = add_local(grp.clone());
    } else {
        grp.title = add_external(grp.clone(), overwrite);
    }
    Ok(grp)
}

/// Refreshes all synchronized external playlists concurrently (batches of 4, zero sleep polling).
pub async fn update_external(yt: &YtClient, cancel: &CancellationToken) {
    let ext = read_external();
    if ext.is_empty() {
        return;
    }
    let mut join_set = JoinSet::new();
    let sem = Arc::new(tokio::sync::Semaphore::new(4));

    for pl in ext {
        if pl.yt_id.is_empty() || cancel.is_cancelled() {
            continue;
        }
        let yt = yt.clone();
        let sem = sem.clone();
        let cancel = cancel.clone();
        join_set.spawn(async move {
            let _permit = sem.acquire().await.ok()?;
            if !priority::wait_if_user_priority(&cancel).await {
                return None;
            }
            let mut updated = yt.album_or_playlist(&pl.yt_id).await.ok()?;
            if updated.songs.is_empty() {
                return None;
            }
            updated.title = pl.title;
            Some(updated)
        });
    }

    let mut updates = Vec::new();
    while let Some(res) = join_set.join_next().await {
        if let Ok(Some(grp)) = res {
            updates.push(grp);
        }
    }

    if !updates.is_empty() {
        let _g = PLAYLISTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut all = read_external_unlocked();
        for u in updates {
            if let Some(slot) = all.iter_mut().find(|g| g.title == u.title || g.yt_id == u.yt_id) {
                slot.songs = u.songs;
                slot.author = u.author;
                if !u.thumbnail.is_empty() {
                    slot.thumbnail = u.thumbnail;
                }
            }
        }
        let _ = write_external_unlocked(&all);
    }
}

/// Two-way sync between local playlists and authenticated YouTube Music account.
pub async fn sync_playlists(yt: &YtClient, cancel: &CancellationToken) -> Result<bool> {
    if !yt.is_authenticated().await {
        return Ok(false);
    }
    let remote_list = yt.user_playlists().await?;
    let mut local = read_all();

    // Build set of reserved names to prevent collisions during multi-playlist import
    let mut used_names: HashSet<String> = local
        .iter()
        .map(|g| g.title.clone())
        .chain(read_external().into_iter().map(|g| g.title))
        .collect();

    // Phase 1: Pull remote playlists & merge
    for rp in remote_list {
        if rp.yt_id.is_empty() || rp.yt_id == "LM" || rp.yt_id == "FEmusic_liked_videos" {
            continue;
        }
        if !priority::wait_if_user_priority(cancel).await {
            return Ok(false);
        }
        let Ok(remote_full) = yt.album_or_playlist(&rp.yt_id).await else {
            continue;
        };

        if let Some(loc) = local
            .iter_mut()
            .find(|g| g.yt_id == rp.yt_id || (!rp.title.is_empty() && g.title == rp.title))
        {
            loc.yt_id = rp.yt_id.clone();
            let local_ids: HashSet<String> = loc.songs.iter().map(|s| s.yt_id.clone()).collect();
            let remote_ids: HashSet<String> =
                remote_full.songs.iter().map(|s| s.yt_id.clone()).collect();

            // Push local-only songs to remote
            let to_push: Vec<String> = loc
                .songs
                .iter()
                .filter(|s| !remote_ids.contains(&s.yt_id))
                .map(|s| s.yt_id.clone())
                .collect();
            if !to_push.is_empty() {
                let _ = yt.add_songs_to_user_playlist(&rp.yt_id, &to_push).await;
            }

            // Pull remote-only songs to local
            for rs in remote_full.songs {
                if !local_ids.contains(&rs.yt_id) {
                    loc.songs.push(rs);
                }
            }
        } else {
            let unique = make_unique_name_from(&rp.title, &used_names);
            used_names.insert(unique.clone());
            let mut new_grp = remote_full;
            new_grp.title = unique;
            new_grp.yt_id = rp.yt_id;
            local.push(new_grp);
        }
    }

    // Phase 2: Push local-only playlists with songs to YouTube Music
    for loc in &mut local {
        if !priority::wait_if_user_priority(cancel).await {
            return Ok(false);
        }
        let lower = loc.title.to_lowercase();
        if loc.yt_id.is_empty()
            && !loc.songs.is_empty()
            && lower != "liked music"
            && lower != "brani che ti piacciono"
        {
            let vids: Vec<String> = loc.songs.iter().map(|s| s.yt_id.clone()).collect();
            if let Ok(new_pid) = yt.create_user_playlist(&loc.title, "", &vids).await {
                loc.yt_id = new_pid;
            }
        }
    }

    {
        let _g = PLAYLISTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        write_local_unlocked(&local)?;
    }

    // Sync Liked Music (LM)
    let _ = crate::library::likes::sync_from_remote(yt).await;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_name_handles_empty_and_collisions() {
        let mut set = HashSet::new();
        assert_eq!(make_unique_name_from("", &set), "Playlist");
        set.insert("Playlist".to_string());
        assert_eq!(make_unique_name_from("", &set), "Playlist (1)");
        set.insert("Rock".to_string());
        set.insert("Rock (1)".to_string());
        assert_eq!(make_unique_name_from("Rock", &set), "Rock (2)");
    }

    #[test]
    fn extracts_list_param_from_url() {
        assert_eq!(
            extract_playlist_id("https://music.youtube.com/playlist?list=PL12345&si=xyz"),
            "PL12345"
        );
        assert_eq!(extract_playlist_id("PL999"), "PL999");
    }
}
