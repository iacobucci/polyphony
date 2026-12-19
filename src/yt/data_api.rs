use crate::constants::YT_DATA_API_BASE;
use crate::models::{Artist, Group, Song, TimeString};
use anyhow::{Result, anyhow};
use reqwest::Client;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

fn api_client_req(
    http: &Client,
    method: reqwest::Method,
    path: &str,
    auth_header: &str,
) -> reqwest::RequestBuilder {
    http.request(method, format!("{YT_DATA_API_BASE}{path}"))
        .header(reqwest::header::AUTHORIZATION, auth_header)
        .header(reqwest::header::ACCEPT, "application/json")
        .timeout(Duration::from_secs(15))
}

/// Paginated list of all user playlists (fixes Python's 50-playlist cap).
pub async fn get_user_playlists(http: &Client, auth_header: &str) -> Result<Vec<Group>> {
    let mut out = Vec::new();
    let mut page_token: Option<String> = None;

    for _ in 0..20 {
        let mut path = "playlists?part=snippet&mine=true&maxResults=50".to_string();
        if let Some(tok) = page_token.as_deref() {
            path.push_str(&format!(
                "&pageToken={}",
                percent_encoding::utf8_percent_encode(tok, percent_encoding::NON_ALPHANUMERIC)
            ));
        }
        let resp = api_client_req(http, reqwest::Method::GET, &path, auth_header)
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(anyhow!("Data API playlists HTTP {}", resp.status()));
        }
        let data: Value = resp.json().await?;
        if let Some(items) = data.get("items").and_then(Value::as_array) {
            for item in items {
                let id = item.get("id").and_then(Value::as_str).unwrap_or("");
                let title = item
                    .pointer("/snippet/title")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let thumb = item
                    .pointer("/snippet/thumbnails/high/url")
                    .or_else(|| item.pointer("/snippet/thumbnails/default/url"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !id.is_empty() && !title.is_empty() {
                    out.push(Group {
                        title: title.to_string(),
                        yt_id: id.to_string(),
                        thumbnail: thumb.to_string(),
                        ..Default::default()
                    });
                }
            }
        }
        page_token = data
            .get("nextPageToken")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        if page_token.is_none() {
            break;
        }
    }
    Ok(out)
}

/// Paginated fetch of all tracks in a playlist.
pub async fn get_playlist(http: &Client, playlist_id: &str, auth_header: &str) -> Result<Group> {
    let clean = playlist_id.strip_prefix("VL").unwrap_or(playlist_id);
    let meta_resp = api_client_req(
        http,
        reqwest::Method::GET,
        &format!("playlists?part=snippet&id={clean}"),
        auth_header,
    )
    .send()
    .await?;
    let meta_json: Value = meta_resp.json().await.unwrap_or(Value::Null);
    let title = meta_json
        .pointer("/items/0/snippet/title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let mut songs = Vec::new();
    let mut page_token: Option<String> = None;

    for _ in 0..50 {
        let mut path = format!("playlistItems?part=snippet&playlistId={clean}&maxResults=50");
        if let Some(tok) = page_token.as_deref() {
            path.push_str(&format!(
                "&pageToken={}",
                percent_encoding::utf8_percent_encode(tok, percent_encoding::NON_ALPHANUMERIC)
            ));
        }
        let resp = api_client_req(http, reqwest::Method::GET, &path, auth_header)
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(anyhow!("Data API playlistItems HTTP {}", resp.status()));
        }
        let data: Value = resp.json().await?;
        if let Some(items) = data.get("items").and_then(Value::as_array) {
            for item in items {
                let Some(sn) = item.get("snippet") else {
                    continue;
                };
                let vid = sn
                    .pointer("/resourceId/videoId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let stitle = sn.get("title").and_then(Value::as_str).unwrap_or("");
                if vid.is_empty()
                    || stitle.is_empty()
                    || stitle == "Deleted video"
                    || stitle == "Private video"
                {
                    continue;
                }
                let author = sn
                    .get("videoOwnerChannelTitle")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim_end_matches(" - Topic");
                let thumb = sn
                    .pointer("/thumbnails/high/url")
                    .or_else(|| sn.pointer("/thumbnails/default/url"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                songs.push(Arc::new(Song {
                    title: stitle.to_string(),
                    author: Artist::new(author, ""),
                    length: TimeString::default(),
                    thumbnail: thumb.to_string(),
                    yt_id: vid.to_string(),
                }));
            }
        }
        page_token = data
            .get("nextPageToken")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        if page_token.is_none() {
            break;
        }
    }

    Ok(Group {
        title,
        songs,
        yt_id: clean.to_string(),
        ..Default::default()
    })
}

pub async fn create_playlist(
    http: &Client,
    title: &str,
    description: &str,
    auth_header: &str,
) -> Result<String> {
    let body = json!({
        "snippet": {
            "title": title,
            "description": description
        },
        "status": {
            "privacyStatus": "private"
        }
    });
    let resp = api_client_req(
        http,
        reqwest::Method::POST,
        "playlists?part=snippet,status",
        auth_header,
    )
    .json(&body)
    .send()
    .await?;
    if !resp.status().is_success() {
        return Err(anyhow!("Data API create playlist HTTP {}", resp.status()));
    }
    let data: Value = resp.json().await?;
    let id = data
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("Missing id in create playlist response"))?;
    Ok(id.to_string())
}

pub async fn delete_playlist(http: &Client, playlist_id: &str, auth_header: &str) -> Result<()> {
    let clean = playlist_id.strip_prefix("VL").unwrap_or(playlist_id);
    let resp = api_client_req(
        http,
        reqwest::Method::DELETE,
        &format!("playlists?id={clean}"),
        auth_header,
    )
    .send()
    .await?;
    if !resp.status().is_success() {
        return Err(anyhow!("Data API delete playlist HTTP {}", resp.status()));
    }
    Ok(())
}

pub async fn add_playlist_item(
    http: &Client,
    playlist_id: &str,
    video_id: &str,
    auth_header: &str,
) -> Result<()> {
    let clean = playlist_id.strip_prefix("VL").unwrap_or(playlist_id);
    let body = json!({
        "snippet": {
            "playlistId": clean,
            "resourceId": {
                "kind": "youtube#video",
                "videoId": video_id
            }
        }
    });
    let resp = api_client_req(
        http,
        reqwest::Method::POST,
        "playlistItems?part=snippet",
        auth_header,
    )
    .json(&body)
    .send()
    .await?;
    if !resp.status().is_success() {
        return Err(anyhow!("Data API add item HTTP {}", resp.status()));
    }
    Ok(())
}

/// Paginated removal of matching video IDs (fixes Python's 50-item cap).
pub async fn remove_playlist_items(
    http: &Client,
    playlist_id: &str,
    video_ids: &[String],
    auth_header: &str,
) -> Result<()> {
    let clean = playlist_id.strip_prefix("VL").unwrap_or(playlist_id);
    let mut to_delete = Vec::new();
    let mut page_token: Option<String> = None;

    for _ in 0..50 {
        let mut path = format!("playlistItems?part=id,snippet&playlistId={clean}&maxResults=50");
        if let Some(tok) = page_token.as_deref() {
            path.push_str(&format!(
                "&pageToken={}",
                percent_encoding::utf8_percent_encode(tok, percent_encoding::NON_ALPHANUMERIC)
            ));
        }
        let resp = api_client_req(http, reqwest::Method::GET, &path, auth_header)
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(anyhow!("Data API list items HTTP {}", resp.status()));
        }
        let data: Value = resp.json().await?;
        if let Some(items) = data.get("items").and_then(Value::as_array) {
            for item in items {
                let vid = item
                    .pointer("/snippet/resourceId/videoId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if video_ids.iter().any(|id| id == vid)
                    && let Some(item_id) = item.get("id").and_then(Value::as_str)
                {
                    to_delete.push(item_id.to_string());
                }
            }
        }
        page_token = data
            .get("nextPageToken")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        if page_token.is_none() {
            break;
        }
    }

    for item_id in to_delete {
        let resp = api_client_req(
            http,
            reqwest::Method::DELETE,
            &format!("playlistItems?id={item_id}"),
            auth_header,
        )
        .send()
        .await?;
        if !resp.status().is_success() {
            return Err(anyhow!("Data API delete item HTTP {}", resp.status()));
        }
    }
    Ok(())
}

pub async fn rate_video(
    http: &Client,
    video_id: &str,
    rating: &str,
    auth_header: &str,
) -> Result<()> {
    let v3_rating = match rating.to_lowercase().as_str() {
        "like" => "like",
        "dislike" => "dislike",
        _ => "none",
    };
    let resp = api_client_req(
        http,
        reqwest::Method::POST,
        &format!("videos/rate?id={video_id}&rating={v3_rating}"),
        auth_header,
    )
    .send()
    .await?;
    if !resp.status().is_success() {
        return Err(anyhow!("Data API videos/rate HTTP {}", resp.status()));
    }
    Ok(())
}
