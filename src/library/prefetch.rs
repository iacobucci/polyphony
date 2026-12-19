use crate::cache;
use crate::library::downloads;
use crate::models::{Group, Song};
use crate::priority;
use crate::settings;
use crate::yt::YtClient;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

/// Manages background prefetching strictly for the next `prefetch_count` tracks.
/// Never walks the entire queue (fixes Python's runaway CPU/network bug).
#[derive(Clone, Default)]
pub struct PrefetchManager {
    active_cancel: Arc<Mutex<Option<CancellationToken>>>,
}

impl PrefetchManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        if let Ok(mut guard) = self.active_cancel.lock()
            && let Some(tok) = guard.take()
        {
            tok.cancel();
        }
    }

    pub fn prefetch_upcoming(&self, yt: &YtClient, queue: &Group, current_index: usize) {
        self.cancel();

        if !settings::prefetch_enabled() || queue.songs.is_empty() {
            return;
        }
        let count = settings::prefetch_count();
        let start = current_index.saturating_add(1);
        if start >= queue.songs.len() {
            return;
        }
        let end = (start + count).min(queue.songs.len());
        let targets: Vec<Arc<Song>> = queue.songs[start..end]
            .iter()
            .filter(|s| {
                !s.yt_id.is_empty()
                    && !downloads::is_downloaded(&s.yt_id)
                    && !cache::is_audio_cached(s)
            })
            .cloned()
            .collect();

        if targets.is_empty() {
            return;
        }

        let cancel = CancellationToken::new();
        if let Ok(mut guard) = self.active_cancel.lock() {
            *guard = Some(cancel.clone());
        }

        let yt = yt.clone();
        priority::spawn(async move {
            // Phase 1: resolve and cache stream URIs
            let mut resolved: Vec<(Arc<Song>, String)> = Vec::new();
            for song in &targets {
                if !priority::wait_if_user_priority(&cancel).await {
                    return;
                }
                if let Some(uri) = cache::get_cached_uri(&song.yt_id) {
                    resolved.push((song.clone(), uri));
                    continue;
                }
                if let Some(uri) = yt.resolve_audio_uri(&song.yt_id, &cancel).await {
                    cache::save_cached_uri(&song.yt_id, &uri);
                    resolved.push((song.clone(), uri));
                }
            }

            // Phase 2: cache audio files & thumbnails if audio cache is enabled
            if !settings::cache_enabled() {
                return;
            }
            for (song, uri) in resolved {
                if !priority::wait_if_user_priority(&cancel).await {
                    return;
                }
                if !song.thumbnail.is_empty() {
                    let _ = cache::fetch_thumbnail(&song.yt_id, &song.thumbnail).await;
                }
                let _ = cache::cache_audio_from_uri(&song.yt_id, &uri, &cancel).await;
            }
        });
    }
}
