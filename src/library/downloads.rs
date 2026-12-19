use crate::models::{Artist, Group, Song};
use crate::priority;
use crate::storage::{atomic_write_json, config_dir, download_temp_dir, downloads_dir, read_json_value};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

pub fn downloads_json_path() -> PathBuf {
    config_dir().join("downloads.json")
}

struct DownloadIndex {
    group: Group,
    /// Maps yt_id -> downloaded file path (avoids O(n) glob scans on every UI row).
    files: HashMap<String, PathBuf>,
    in_progress: HashSet<String>,
}

static INDEX: LazyLock<Mutex<DownloadIndex>> = LazyLock::new(|| {
    let mut idx = DownloadIndex {
        group: Group {
            title: "Downloads".to_string(),
            ..Default::default()
        },
        files: HashMap::new(),
        in_progress: HashSet::new(),
    };
    idx.refresh_files();
    idx.load_json();
    Mutex::new(idx)
});

impl DownloadIndex {
    fn refresh_files(&mut self) {
        self.files.clear();
        let dir = downloads_dir();
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) == Some("monophony") {
                continue;
            }
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                && stem.len() >= 11
            {
                let id = &stem[stem.len() - 11..];
                self.files.insert(id.to_string(), path);
            }
        }
    }

    fn load_json(&mut self) {
        let Some(Value::Array(arr)) = read_json_value(&downloads_json_path()) else {
            return;
        };
        let mut songs = Vec::new();
        for item in arr {
            let song = match item {
                // Legacy format: bare string video ID
                Value::String(id) if !id.is_empty() => Song::from_id(id),
                Value::Object(_) => {
                    let Ok(mut s) = serde_json::from_value::<Song>(item) else {
                        continue;
                    };
                    if s.yt_id.is_empty() {
                        continue;
                    }
                    if s.title.is_empty() || s.title == s.yt_id {
                        self.fill_metadata_from_filename(&mut s);
                    }
                    s
                }
                _ => continue,
            };
            songs.push(Arc::new(song));
        }
        self.group.set_songs_dedup(songs);
    }

    fn fill_metadata_from_filename(&self, song: &mut Song) {
        if let Some(path) = self.files.get(&song.yt_id)
            && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
        {
            // Template: {title}_-_{creators}_{id}
            let without_id = if stem.len() > 12 {
                &stem[..stem.len() - 12]
            } else {
                stem
            };
            if let Some((t, a)) = without_id.split_once("_-_") {
                if song.title.is_empty() || song.title == song.yt_id {
                    song.title = t.replace('_', " ");
                }
                if song.author.name.is_empty() {
                    song.author = Artist::new(a.replace('_', " "), "");
                }
            } else if song.title.is_empty() || song.title == song.yt_id {
                song.title = without_id.replace('_', " ");
            }
        }
    }

    fn save_json(&self) {
        let raw: Vec<&Song> = self.group.songs.iter().map(|s| s.as_ref()).collect();
        if let Err(err) = atomic_write_json(&downloads_json_path(), &raw) {
            tracing::warn!("Failed to save downloads.json: {err}");
        }
    }
}

struct LockFileGuard(PathBuf);

impl LockFileGuard {
    fn acquire(yt_id: &str) -> Self {
        let p = downloads_dir().join(format!("{yt_id}.monophony"));
        let _ = fs::write(&p, b"");
        Self(p)
    }
}

impl Drop for LockFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub fn read() -> Group {
    INDEX
        .lock()
        .map(|i| i.group.clone())
        .unwrap_or_else(|_| Group {
            title: "Downloads".to_string(),
            ..Default::default()
        })
}

pub fn get_file(yt_id: &str) -> Option<PathBuf> {
    if yt_id.is_empty() {
        return None;
    }
    let idx = INDEX.lock().ok()?;
    let path = idx.files.get(yt_id)?.clone();
    if path.is_file() { Some(path) } else { None }
}

pub fn is_downloaded(yt_id: &str) -> bool {
    get_file(yt_id).is_some()
}

pub fn is_being_downloaded(yt_id: &str) -> bool {
    INDEX
        .lock()
        .map(|i| i.in_progress.contains(yt_id))
        .unwrap_or(false)
}

pub fn remove(yt_id: &str) -> bool {
    let path_opt = {
        let mut idx = INDEX.lock().unwrap_or_else(|e| e.into_inner());
        let p = idx.files.remove(yt_id);
        idx.group.songs.retain(|s| s.yt_id != yt_id);
        idx.save_json();
        p
    };
    if let Some(p) = path_opt {
        let _ = fs::remove_file(p);
    }
    true
}

pub fn missing_mandatory_songs() -> Vec<Arc<Song>> {
    let idx = INDEX.lock().unwrap_or_else(|e| e.into_inner());
    idx.group
        .songs
        .iter()
        .filter(|s| !idx.files.contains_key(&s.yt_id) && !idx.in_progress.contains(&s.yt_id))
        .cloned()
        .collect()
}

fn find_downloaded_file_for_id(dir: &Path, yt_id: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if path.extension().and_then(|e| e.to_str()) == Some("monophony") {
            continue;
        }
        if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && name.contains(yt_id)
        {
            return Some(path);
        }
    }
    None
}

/// Downloads songs offline using `yt-dlp`, returning `(succeeded_count, failed_count)`.
pub async fn download_songs(songs: Vec<Arc<Song>>, cancel: CancellationToken) -> (usize, usize) {
    let mut ok_count = 0usize;
    let mut fail_count = 0usize;

    let dl_dir = downloads_dir();
    let tmp_dir = download_temp_dir();

    for song in songs {
        if song.yt_id.is_empty() {
            continue;
        }
        if !priority::wait_if_user_priority(&cancel).await {
            break;
        }
        if is_downloaded(&song.yt_id) {
            continue;
        }

        {
            let mut idx = INDEX.lock().unwrap_or_else(|e| e.into_inner());
            if !idx.in_progress.insert(song.yt_id.clone()) {
                continue;
            }
        }

        let _lock_guard = LockFileGuard::acquire(&song.yt_id);
        let url = format!("https://music.youtube.com/watch?v={}", song.yt_id);
        let home_arg = dl_dir.to_string_lossy().into_owned();
        let temp_arg = tmp_dir.to_string_lossy().into_owned();

        let child = Command::new("yt-dlp")
            .args([
                "--extract-audio",
                "--no-cache-dir",
                "--audio-quality",
                "0",
                "--add-metadata",
                "--paths",
                &format!("home:{home_arg}"),
                "--paths",
                &format!("temp:{temp_arg}"),
                "--restrict-filenames",
                "--output",
                "%(title)s_-_%(creators)s_%(id)s.%(ext)s",
                "--no-playlist",
                &url,
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn();

        let success = match child {
            Ok(c) => {
                tokio::select! {
                    _ = cancel.cancelled() => false,
                    res = c.wait_with_output() => match res {
                        Ok(out) => {
                            if !out.status.success() {
                                let err = String::from_utf8_lossy(&out.stderr);
                                tracing::warn!("Download failed for {}: {}", song.yt_id, err.trim());
                            }
                            out.status.success()
                        }
                        Err(_) => false,
                    }
                }
            }
            Err(err) => {
                tracing::warn!("Failed to launch yt-dlp for download: {err}");
                false
            }
        };

        let found_path = if success {
            find_downloaded_file_for_id(&dl_dir, &song.yt_id)
        } else {
            None
        };

        {
            let mut idx = INDEX.lock().unwrap_or_else(|e| e.into_inner());
            idx.in_progress.remove(&song.yt_id);
            if let Some(p) = found_path {
                idx.files.insert(song.yt_id.clone(), p);
                if !idx.group.songs.iter().any(|s| s.yt_id == song.yt_id) {
                    idx.group.songs.insert(0, song);
                }
                idx.save_json();
                ok_count += 1;
            } else {
                fail_count += 1;
            }
        }
    }

    (ok_count, fail_count)
}

pub fn cleanup_stale_locks() {
    let dir = downloads_dir();
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) == Some("monophony") {
            let _ = fs::remove_file(p);
        }
    }
}
