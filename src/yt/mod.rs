pub mod auth;
pub mod data_api;
pub mod innertube;
pub mod stream;

use crate::constants::{SEARCH_CACHE_MAX_ENTRIES, SEARCH_CACHE_TTL_SECS};
use crate::models::{
    Artist, Group, HomeFeedSection, LyricsResult, SearchResults, SearchSuggestions, Song,
    WatchNextResult,
};
use anyhow::{Result, anyhow};
use auth::AuthManager;
use reqwest::Client;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

struct CachedSearch {
    results: SearchResults,
    at: Instant,
}

static SEARCH_CACHE: LazyLock<Mutex<HashMap<String, CachedSearch>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Clone)]
pub struct YtClient {
    http: Client,
    pub auth: Arc<AuthManager>,
}

impl Default for YtClient {
    fn default() -> Self {
        Self::new()
    }
}

impl YtClient {
    pub fn new() -> Self {
        let http = Client::builder()
            .timeout(Duration::from_secs(15))
            .pool_max_idle_per_host(8)
            .build()
            .expect("Failed to create reqwest client");
        let auth = AuthManager::new(http.clone());
        Self { http, auth }
    }

    pub async fn is_authenticated(&self) -> bool {
        self.auth.is_authenticated().await
    }

    pub async fn resolve_audio_uri(
        &self,
        video_id: &str,
        cancel: &CancellationToken,
    ) -> Option<String> {
        stream::resolve_audio_uri(&self.http, video_id, cancel).await
    }

    pub async fn resolve_audio_uri_with_options(
        &self,
        video_id: &str,
        force_ytdlp: bool,
        cancel: &CancellationToken,
    ) -> Option<String> {
        stream::resolve_audio_uri_with_options(&self.http, video_id, force_ytdlp, cancel).await
    }

    pub async fn get_song(&self, video_id: &str) -> Option<Arc<Song>> {
        innertube::get_song(&self.http, video_id).await
    }

    pub async fn search(&self, query: &str, filter: Option<&str>) -> Result<SearchResults> {
        let key = format!(
            "{}:{}",
            query.trim().to_lowercase(),
            filter.unwrap_or("")
        );
        if let Ok(cache) = SEARCH_CACHE.lock()
            && let Some(entry) = cache.get(&key)
            && entry.at.elapsed() < Duration::from_secs(SEARCH_CACHE_TTL_SECS)
        {
            return Ok(entry.results.clone());
        }

        let auth_hdr = self.auth.authorization_header().await;
        let results =
            innertube::search(&self.http, query, filter, auth_hdr.as_deref()).await?;

        if !results.is_empty()
            && let Ok(mut cache) = SEARCH_CACHE.lock()
        {
            if cache.len() >= SEARCH_CACHE_MAX_ENTRIES
                && let Some(oldest_key) = cache
                    .iter()
                    .min_by_key(|(_, v)| v.at)
                    .map(|(k, _)| k.clone())
            {
                cache.remove(&oldest_key);
            }
            cache.insert(
                key,
                CachedSearch {
                    results: results.clone(),
                    at: Instant::now(),
                },
            );
        }
        Ok(results)
    }

    pub async fn search_suggestions(&self, query: &str) -> Result<SearchSuggestions> {
        innertube::get_search_suggestions(&self.http, query).await
    }

    pub async fn home_feeds(&self) -> Result<Vec<HomeFeedSection>> {
        let auth_hdr = self.auth.authorization_header().await;
        innertube::get_home_feeds(&self.http, auth_hdr.as_deref()).await
    }

    pub async fn recommendations(&self) -> Result<Vec<Group>> {
        innertube::get_recommendations(&self.http).await
    }

    pub async fn artist_page(&self, browse_id: &str) -> Result<SearchResults> {
        innertube::get_artist(&self.http, browse_id).await
    }

    pub async fn album_or_playlist(&self, yt_id: &str) -> Result<Group> {
        if yt_id == "LM" || yt_id.starts_with("FEmusic_") {
            let auth = self
                .auth
                .authorization_header()
                .await
                .ok_or_else(|| anyhow!("Authentication required for {yt_id}"))?;
            return innertube::get_playlist_tv(&self.http, yt_id, &auth).await;
        }

        if yt_id.starts_with("MPREb") || yt_id.starts_with("OLAK") {
            return innertube::get_playlist_web(&self.http, yt_id).await;
        }

        // Primary: unauthenticated WEB_REMIX (no 15-song cap, follows continuations)
        if let Ok(grp) = innertube::get_playlist_web(&self.http, yt_id).await
            && !grp.songs.is_empty()
        {
            return Ok(grp);
        }

        // Fallback: authenticated Data API v3 (paginated), then TVHTML5
        if let Some(auth) = self.auth.authorization_header().await {
            if let Ok(grp) = data_api::get_playlist(&self.http, yt_id, &auth).await
                && !grp.songs.is_empty()
            {
                return Ok(grp);
            }
            if let Ok(grp) = innertube::get_playlist_tv(&self.http, yt_id, &auth).await {
                return Ok(grp);
            }
        }

        Err(anyhow!("Could not load playlist/album {yt_id}"))
    }

    pub async fn get_radio(
        &self,
        seed_song: Option<&Song>,
        seed_group: Option<&Group>,
        seed_artist: Option<&Artist>,
        params: Option<&str>,
        continuation: Option<&str>,
        playlist_id_override: Option<&str>,
    ) -> Result<WatchNextResult> {
        let mut video_id: Option<&str> = None;
        let mut playlist_id: Option<String> = playlist_id_override.map(ToOwned::to_owned);

        if continuation.is_some() {
            video_id = seed_song.map(|s| s.yt_id.as_str());
        } else if playlist_id.is_none() {
            if let Some(song) = seed_song {
                video_id = Some(song.yt_id.as_str());
                playlist_id = Some(format!("RDAMVM{}", song.yt_id));
            } else if let Some(artist) = seed_artist {
                if !artist.radio_id.is_empty() {
                    playlist_id = Some(artist.radio_id.clone());
                } else {
                    let clean = artist.yt_id.strip_prefix("UC").unwrap_or(&artist.yt_id);
                    playlist_id = Some(format!("RDEM{clean}"));
                }
            } else if let Some(group) = seed_group {
                let clean = group.yt_id.strip_prefix("VL").unwrap_or(&group.yt_id);
                if clean.starts_with("RD") {
                    playlist_id = Some(clean.to_string());
                } else if !clean.is_empty() {
                    playlist_id = Some(format!("RDAMPL{clean}"));
                } else if let Some(first) = group.songs.first() {
                    video_id = Some(first.yt_id.as_str());
                    playlist_id = Some(format!("RDAMVM{}", first.yt_id));
                }
            }
        }

        innertube::get_watch_next(
            &self.http,
            video_id,
            playlist_id.as_deref(),
            continuation.is_none(),
            false,
            params,
            continuation,
        )
        .await
    }

    pub async fn lyrics(&self, video_id: &str, title: &str, artist: &str) -> Option<LyricsResult> {
        innertube::get_lyrics(&self.http, video_id, title, artist).await
    }

    pub async fn rate_song(&self, video_id: &str, rating: &str) -> Result<()> {
        let auth = self
            .auth
            .authorization_header()
            .await
            .ok_or_else(|| anyhow!("Not authenticated"))?;
        if innertube::rate_song_tv(&self.http, video_id, rating, &auth)
            .await
            .is_ok()
        {
            return Ok(());
        }
        data_api::rate_video(&self.http, video_id, rating, &auth).await
    }

    pub async fn user_playlists(&self) -> Result<Vec<Group>> {
        let auth = self
            .auth
            .authorization_header()
            .await
            .ok_or_else(|| anyhow!("Not authenticated"))?;

        let mut merged = Vec::new();
        let mut seen = HashSet::new();

        if let Ok(v3) = data_api::get_user_playlists(&self.http, &auth).await {
            for p in v3 {
                if seen.insert(p.yt_id.clone()) {
                    merged.push(p);
                }
            }
        }
        if let Ok(tv) = innertube::get_user_playlists_tv(&self.http, &auth).await {
            for p in tv {
                if seen.insert(p.yt_id.clone()) {
                    merged.push(p);
                }
            }
        }
        Ok(merged)
    }

    pub async fn create_user_playlist(
        &self,
        title: &str,
        description: &str,
        video_ids: &[String],
    ) -> Result<String> {
        let auth = self
            .auth
            .authorization_header()
            .await
            .ok_or_else(|| anyhow!("Not authenticated"))?;
        if let Ok(pid) = data_api::create_playlist(&self.http, title, description, &auth).await {
            if !video_ids.is_empty() {
                let _ = self.add_songs_to_user_playlist(&pid, video_ids).await;
            }
            return Ok(pid);
        }
        innertube::create_playlist_tv(&self.http, title, description, video_ids, &auth).await
    }

    pub async fn delete_user_playlist(&self, playlist_id: &str) -> Result<()> {
        let auth = self
            .auth
            .authorization_header()
            .await
            .ok_or_else(|| anyhow!("Not authenticated"))?;
        if data_api::delete_playlist(&self.http, playlist_id, &auth)
            .await
            .is_ok()
        {
            return Ok(());
        }
        innertube::delete_playlist_tv(&self.http, playlist_id, &auth).await
    }

    pub async fn add_songs_to_user_playlist(
        &self,
        playlist_id: &str,
        song_ids: &[String],
    ) -> Result<()> {
        if song_ids.is_empty() {
            return Ok(());
        }
        if playlist_id == "LM" || playlist_id == "FEmusic_liked_videos" {
            for sid in song_ids {
                self.rate_song(sid, "LIKE").await?;
            }
            return Ok(());
        }
        let auth = self
            .auth
            .authorization_header()
            .await
            .ok_or_else(|| anyhow!("Not authenticated"))?;
        if innertube::add_playlist_items_tv(&self.http, playlist_id, song_ids, &auth)
            .await
            .is_ok()
        {
            return Ok(());
        }
        for sid in song_ids {
            data_api::add_playlist_item(&self.http, playlist_id, sid, &auth).await?;
        }
        Ok(())
    }

    pub async fn remove_songs_from_user_playlist(
        &self,
        playlist_id: &str,
        song_ids: &[String],
    ) -> Result<()> {
        if song_ids.is_empty() {
            return Ok(());
        }
        if playlist_id == "LM" || playlist_id == "FEmusic_liked_videos" {
            for sid in song_ids {
                self.rate_song(sid, "INDIFFERENT").await?;
            }
            return Ok(());
        }
        let auth = self
            .auth
            .authorization_header()
            .await
            .ok_or_else(|| anyhow!("Not authenticated"))?;
        if data_api::remove_playlist_items(&self.http, playlist_id, song_ids, &auth)
            .await
            .is_ok()
        {
            return Ok(());
        }
        let pairs = innertube::get_tv_set_video_ids(&self.http, playlist_id, &auth).await?;
        let matching: Vec<(String, String)> = pairs
            .into_iter()
            .filter(|(vid, _)| song_ids.iter().any(|s| s == vid))
            .collect();
        if !matching.is_empty() {
            innertube::remove_playlist_items_tv(&self.http, playlist_id, &matching, &auth).await?;
        }
        Ok(())
    }
}
