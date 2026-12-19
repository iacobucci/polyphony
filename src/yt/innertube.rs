use crate::cache::high_res_thumbnail_url;
use crate::constants::{
    TVHTML5_CLIENT_NAME, TVHTML5_CLIENT_NAME_ID, TVHTML5_CLIENT_VERSION, WEB_REMIX_CLIENT_NAME,
    WEB_REMIX_CLIENT_NAME_ID, WEB_REMIX_CLIENT_VERSION, YTM_BASE_API, YTM_DOMAIN,
    YTM_INNER_TUBE_KEY, YTM_USER_AGENT,
};
use crate::models::{
    Artist, Group, HomeFeedSection, LyricsResult, RadioChip, SearchItem, SearchResults,
    SearchSuggestions, Song, SuggestionItem, SuggestionKind, TimeString, WatchNextResult,
};
use anyhow::{Result, anyhow};
use reqwest::Client;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;

#[derive(Clone, Copy)]
pub enum ClientProfile {
    WebRemix,
    TvHtml5,
}

pub async fn post_innertube(
    http: &Client,
    endpoint: &str,
    mut body: Value,
    profile: ClientProfile,
    auth_header: Option<&str>,
    additional_params: &str,
) -> Result<Value> {
    let (client_name, client_version, client_id) = match profile {
        ClientProfile::WebRemix => (
            WEB_REMIX_CLIENT_NAME,
            WEB_REMIX_CLIENT_VERSION,
            WEB_REMIX_CLIENT_NAME_ID,
        ),
        ClientProfile::TvHtml5 => (
            TVHTML5_CLIENT_NAME,
            TVHTML5_CLIENT_VERSION,
            TVHTML5_CLIENT_NAME_ID,
        ),
    };

    if let Some(obj) = body.as_object_mut() {
        obj.entry("context").or_insert_with(|| {
            json!({
                "client": {
                    "clientName": client_name,
                    "clientVersion": client_version,
                    "hl": "en",
                    "gl": "US"
                }
            })
        });
    }

    let url = format!("{YTM_BASE_API}{endpoint}?alt=json&key={YTM_INNER_TUBE_KEY}{additional_params}");
    let mut req = http
        .post(&url)
        .header(reqwest::header::USER_AGENT, YTM_USER_AGENT)
        .header(reqwest::header::ORIGIN, YTM_DOMAIN)
        .header("X-YouTube-Client-Name", client_id)
        .header("X-YouTube-Client-Version", client_version)
        .header("X-Origin", YTM_DOMAIN)
        .json(&body);

    if let Some(auth) = auth_header {
        req = req.header(reqwest::header::AUTHORIZATION, auth);
    }

    let resp = req.send().await?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(anyhow!("InnerTube {endpoint} HTTP {status}: {}", truncate(&text, 240)));
    }
    let json: Value = serde_json::from_str(&text)?;
    Ok(json)
}

fn truncate(s: &str, max: usize) -> &str {
    match s.char_indices().nth(max) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}

// --- JSON navigation helpers ---

fn runs_text(v: &Value) -> String {
    if let Some(s) = v.get("simpleText").and_then(Value::as_str) {
        return s.to_string();
    }
    if let Some(arr) = v.get("runs").and_then(Value::as_array) {
        let mut out = String::new();
        for item in arr {
            if let Some(t) = item.get("text").and_then(Value::as_str) {
                out.push_str(t);
            }
        }
        return out;
    }
    String::new()
}

fn best_thumbnail(v: &Value) -> String {
    let arr = v
        .pointer("/thumbnails")
        .or_else(|| v.pointer("/musicThumbnailRenderer/thumbnail/thumbnails"))
        .or_else(|| v.pointer("/thumbnailRenderer/musicThumbnailRenderer/thumbnail/thumbnails"))
        .or_else(|| v.pointer("/thumbnail/thumbnails"))
        .and_then(Value::as_array);
    let Some(arr) = arr else {
        return String::new();
    };
    let raw = arr
        .last()
        .and_then(|t| t.get("url"))
        .and_then(Value::as_str)
        .unwrap_or("");
    high_res_thumbnail_url(raw)
}

fn is_duration(s: &str) -> bool {
    let s = s.trim();
    if s.is_empty() || !s.contains(':') {
        return false;
    }
    s.chars().all(|c| c.is_ascii_digit() || c == ':')
}

fn extract_browse_id(v: &Value) -> Option<String> {
    v.pointer("/navigationEndpoint/browseEndpoint/browseId")
        .or_else(|| v.pointer("/browseEndpoint/browseId"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
}

fn extract_page_type(v: &Value) -> Option<&str> {
    v.pointer("/navigationEndpoint/browseEndpoint/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType")
        .or_else(|| v.pointer("/browseEndpoint/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType"))
        .and_then(Value::as_str)
}

fn parse_runs_artist_and_length(runs: &[Value]) -> (Artist, TimeString) {
    let mut artist = Artist::default();
    let mut length = TimeString::default();
    for run in runs {
        let text = run.get("text").and_then(Value::as_str).unwrap_or("").trim();
        if text.is_empty() || text == "•" || text == "·" || text == "," || text == "&" {
            continue;
        }
        if is_duration(text) {
            length = TimeString::from_string(text);
            continue;
        }
        if let Some(bid) = extract_browse_id(run) {
            let page_type = extract_page_type(run).unwrap_or("");
            if (page_type.contains("ARTIST") || page_type.contains("USER_CHANNEL") || bid.starts_with("UC"))
                && artist.yt_id.is_empty()
            {
                artist = Artist::new(text, bid);
                continue;
            }
        }
        if artist.name.is_empty()
            && !matches!(
                text.to_lowercase().as_str(),
                "song" | "video" | "album" | "single" | "ep" | "playlist" | "artist" | "podcast" | "episode"
            )
            && !text.ends_with("plays")
            && !text.ends_with("views")
            && !text.ends_with("subscribers")
            && !text.ends_with("monthly audience")
            && !text.ends_with("songs")
            && !text.chars().all(|c| c.is_ascii_digit())
        {
            artist.name = text.to_string();
        }
    }
    (artist, length)
}

fn flex_column_runs(item: &Value, index: usize) -> Option<&[Value]> {
    item.pointer(&format!(
        "/flexColumns/{index}/musicResponsiveListItemFlexColumnRenderer/text/runs"
    ))
    .and_then(Value::as_array)
    .map(Vec::as_slice)
}

fn parse_responsive_item(item: &Value) -> Option<SearchItem> {
    let title = flex_column_runs(item, 0)
        .map(|runs| {
            runs.iter()
                .filter_map(|r| r.get("text").and_then(Value::as_str))
                .collect::<String>()
        })
        .unwrap_or_default();
    if title.is_empty() {
        return None;
    }

    let sub_runs = flex_column_runs(item, 1).unwrap_or(&[]);
    let (artist, mut length) = parse_runs_artist_and_length(sub_runs);

    if length.as_str().is_empty()
        && let Some(fixed_runs) = item
            .pointer("/fixedColumns/0/musicResponsiveListItemFixedColumnRenderer/text/runs")
            .and_then(Value::as_array)
    {
        for r in fixed_runs {
            if let Some(t) = r.get("text").and_then(Value::as_str)
                && is_duration(t)
            {
                length = TimeString::from_string(t);
                break;
            }
        }
    }

    let thumbnail = best_thumbnail(item);

    // Check for playable video ID
    let video_id = item
        .pointer("/playlistItemData/videoId")
        .or_else(|| item.pointer("/overlay/musicItemThumbnailOverlayRenderer/content/musicPlayButtonRenderer/playNavigationEndpoint/watchEndpoint/videoId"))
        .or_else(|| item.pointer("/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/text/runs/0/navigationEndpoint/watchEndpoint/videoId"))
        .or_else(|| item.pointer("/navigationEndpoint/watchEndpoint/videoId"))
        .and_then(Value::as_str);

    if let Some(vid) = video_id
        && !vid.is_empty()
    {
        return Some(SearchItem::Song(Arc::new(Song {
            title,
            author: artist,
            length,
            thumbnail,
            yt_id: vid.to_string(),
        })));
    }

    // Browse item (artist, album, playlist)
    let browse_id = extract_browse_id(item)?;
    let page_type = extract_page_type(item).unwrap_or("");
    let sub_lower = sub_runs
        .first()
        .and_then(|r| r.get("text"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_lowercase();

    if page_type.contains("ARTIST") || page_type.contains("USER_CHANNEL") || sub_lower == "artist" {
        let radio_id = find_radio_playlist_id(item).unwrap_or_default();
        return Some(SearchItem::Artist(Artist {
            name: title,
            yt_id: browse_id,
            radio_id,
        }));
    }

    if page_type.contains("ALBUM")
        || page_type.contains("PLAYLIST")
        || browse_id.starts_with("MPREb")
        || browse_id.starts_with("VL")
        || browse_id.starts_with("PL")
        || browse_id.starts_with("OLAK")
    {
        let clean_id = browse_id.strip_prefix("VL").unwrap_or(&browse_id).to_string();
        return Some(SearchItem::Group(Group {
            title,
            author: artist,
            songs: Vec::new(),
            yt_id: clean_id,
            radio_id: find_radio_playlist_id(item).unwrap_or_default(),
            is_favorite: false,
            thumbnail,
        }));
    }

    None
}

fn parse_two_row_item(item: &Value) -> Option<SearchItem> {
    let title = runs_text(item.get("title")?);
    if title.is_empty() {
        return None;
    }
    let sub_runs = item
        .pointer("/subtitle/runs")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let (artist, length) = parse_runs_artist_and_length(sub_runs);
    let thumbnail = best_thumbnail(item);

    if let Some(vid) = item
        .pointer("/navigationEndpoint/watchEndpoint/videoId")
        .and_then(Value::as_str)
    {
        return Some(SearchItem::Song(Arc::new(Song {
            title,
            author: artist,
            length,
            thumbnail,
            yt_id: vid.to_string(),
        })));
    }

    let browse_id = extract_browse_id(item)?;
    let page_type = extract_page_type(item).unwrap_or("");
    if page_type.contains("ARTIST") {
        return Some(SearchItem::Artist(Artist {
            name: title,
            yt_id: browse_id,
            radio_id: find_radio_playlist_id(item).unwrap_or_default(),
        }));
    }
    let clean_id = browse_id.strip_prefix("VL").unwrap_or(&browse_id).to_string();
    Some(SearchItem::Group(Group {
        title,
        author: artist,
        songs: Vec::new(),
        yt_id: clean_id,
        radio_id: find_radio_playlist_id(item).unwrap_or_default(),
        is_favorite: false,
        thumbnail,
    }))
}

/// Iterative tree search (avoids deep recursion overhead) for a key matching a predicate.
fn find_all_by_key<'a>(root: &'a Value, target_key: &str) -> Vec<&'a Value> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        match node {
            Value::Object(map) => {
                if let Some(val) = map.get(target_key) {
                    out.push(val);
                }
                for (_, v) in map {
                    stack.push(v);
                }
            }
            Value::Array(arr) => {
                for v in arr.iter().rev() {
                    stack.push(v);
                }
            }
            _ => {}
        }
    }
    out
}

fn find_radio_playlist_id(root: &Value) -> Option<String> {
    for we in find_all_by_key(root, "watchPlaylistEndpoint") {
        if let Some(pid) = we.get("playlistId").and_then(Value::as_str)
            && pid.starts_with("RD")
        {
            return Some(pid.to_string());
        }
    }
    None
}

// --- Public InnerTube operations ---

pub async fn get_song(http: &Client, video_id: &str) -> Option<Arc<Song>> {
    let body = json!({ "videoId": video_id });
    let data = post_innertube(http, "player", body, ClientProfile::WebRemix, None, "")
        .await
        .ok()?;
    let vd = data.get("videoDetails")?;
    let title = vd.get("title").and_then(Value::as_str)?.to_string();
    let author = vd
        .get("author")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let author_id = vd
        .get("channelId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let len_secs: u64 = vd
        .get("lengthSeconds")
        .and_then(Value::as_str)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let thumb = best_thumbnail(vd.get("thumbnail").unwrap_or(&Value::Null));
    Some(Arc::new(Song {
        title,
        author: Artist::new(author, author_id),
        length: TimeString::from_seconds(len_secs),
        thumbnail: thumb,
        yt_id: video_id.to_string(),
    }))
}

pub async fn search(
    http: &Client,
    query: &str,
    filter: Option<&str>,
    auth_header: Option<&str>,
) -> Result<SearchResults> {
    // Support direct YouTube URLs
    if let Some(vid) = extract_video_id_from_url(query)
        && let Some(song) = get_song(http, &vid).await
    {
        return Ok(SearchResults {
            top_result: Some(SearchItem::Song(song.clone())),
            songs: vec![song],
            ..Default::default()
        });
    }

    let params = match filter {
        Some("songs") => Some("EgWKAQIIAWoKEAkQBRAKEAMQBA%3D%3D"),
        Some("videos") => Some("EgWKAQIQAWoKEAkQChAFEAMQBA%3D%3D"),
        Some("albums") => Some("EgWKAQIYAWoKEAkQChAFEAMQBA%3D%3D"),
        Some("playlists") => Some("EgeKAQQoAEABagoQAxAEEAoQCRAF"),
        Some("artists") => Some("EgWKAQIgAWoKEAkQChAFEAMQBA%3D%3D"),
        _ => None,
    };

    let mut body = json!({ "query": query });
    if let Some(p) = params {
        body["params"] = json!(percent_encoding::percent_decode_str(p).decode_utf8_lossy().to_string());
    }

    let data = match post_innertube(http, "search", body.clone(), ClientProfile::WebRemix, auth_header, "").await {
        Ok(d) => d,
        Err(_) => post_innertube(http, "search", body, ClientProfile::WebRemix, None, "").await?,
    };

    Ok(parse_search_response(&data, filter))
}

fn item_kind_hint(renderer: &Value) -> &'static str {
    let first = flex_column_runs(renderer, 1)
        .and_then(|runs| runs.first())
        .and_then(|r| r.get("text"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_lowercase();
    match first.as_str() {
        "song" => "songs",
        "video" => "videos",
        "album" | "single" | "ep" => "albums",
        "playlist" => "playlists",
        "artist" => "artists",
        _ => "",
    }
}

fn push_search_item(
    results: &mut SearchResults,
    seen: &mut HashSet<String>,
    parsed: SearchItem,
    bucket_hint: &str,
) {
    match parsed {
        SearchItem::Song(song) => {
            if song.yt_id.is_empty() || !seen.insert(format!("s:{}", song.yt_id)) {
                return;
            }
            if bucket_hint == "videos" {
                results.videos.push(song);
            } else {
                results.songs.push(song);
            }
        }
        SearchItem::Group(group) => {
            if group.yt_id.is_empty() || !seen.insert(format!("g:{}", group.yt_id)) {
                return;
            }
            if bucket_hint == "albums"
                || group.yt_id.starts_with("MPREb")
                || group.yt_id.starts_with("OLAK")
            {
                results.albums.push(group);
            } else {
                results.playlists.push(group);
            }
        }
        SearchItem::Artist(artist) => {
            if artist.yt_id.is_empty() || !seen.insert(format!("a:{}", artist.yt_id)) {
                return;
            }
            results.artists.push(artist);
        }
    }
}

fn parse_search_response(data: &Value, filter: Option<&str>) -> SearchResults {
    let mut results = SearchResults::default();
    let mut seen = HashSet::new();

    // 1. Parse Top Result card + its embedded related songs/items
    let mut top_artist_for_card: Option<Artist> = None;
    for card in find_all_by_key(data, "musicCardShelfRenderer") {
        let title = runs_text(card.get("title").unwrap_or(&Value::Null));
        if title.is_empty() {
            continue;
        }
        let sub_runs = card
            .pointer("/subtitle/runs")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let (artist, length) = parse_runs_artist_and_length(sub_runs);
        let thumbnail = best_thumbnail(card);
        if let Some(vid) = card
            .pointer("/title/runs/0/navigationEndpoint/watchEndpoint/videoId")
            .or_else(|| card.pointer("/buttons/0/buttonRenderer/command/watchEndpoint/videoId"))
            .and_then(Value::as_str)
        {
            seen.insert(format!("s:{vid}"));
            results.top_result = Some(SearchItem::Song(Arc::new(Song {
                title,
                author: artist,
                length,
                thumbnail,
                yt_id: vid.to_string(),
            })));
        } else if let Some(bid) = card
            .pointer("/title/runs/0/navigationEndpoint/browseEndpoint/browseId")
            .and_then(Value::as_str)
        {
            let page_type = card
                .pointer("/title/runs/0/navigationEndpoint/browseEndpoint/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType")
                .and_then(Value::as_str)
                .unwrap_or("");
            let sub_kind = sub_runs
                .first()
                .and_then(|r| r.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_lowercase();
            if page_type.contains("ARTIST") || sub_kind == "artist" {
                let art = Artist::new(title, bid);
                seen.insert(format!("a:{bid}"));
                top_artist_for_card = Some(art.clone());
                results.top_result = Some(SearchItem::Artist(art));
            } else {
                let clean = bid.strip_prefix("VL").unwrap_or(bid).to_string();
                seen.insert(format!("g:{clean}"));
                results.top_result = Some(SearchItem::Group(Group {
                    title,
                    author: artist,
                    yt_id: clean,
                    thumbnail,
                    ..Default::default()
                }));
            }
        }

        // Embedded items inside the Top Result card (e.g. top songs of searched artist)
        if let Some(contents) = card.get("contents").and_then(Value::as_array) {
            for c in contents {
                let Some(renderer) = c.get("musicResponsiveListItemRenderer") else {
                    continue;
                };
                let Some(mut parsed) = parse_responsive_item(renderer) else {
                    continue;
                };
                if let SearchItem::Song(ref mut s) = parsed
                    && s.author.name.is_empty()
                    && let Some(ref card_art) = top_artist_for_card
                {
                    Arc::make_mut(s).author = card_art.clone();
                }
                let hint = filter.unwrap_or_else(|| item_kind_hint(renderer));
                push_search_item(&mut results, &mut seen, parsed, hint);
            }
        }
    }

    // 2. Parse categorized musicShelfRenderer sections (used in filtered searches)
    for shelf in find_all_by_key(data, "musicShelfRenderer") {
        let shelf_title = runs_text(shelf.get("title").unwrap_or(&Value::Null)).to_lowercase();
        let contents = shelf
            .get("contents")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        for c in contents {
            let Some(renderer) = c.get("musicResponsiveListItemRenderer") else {
                continue;
            };
            let Some(parsed) = parse_responsive_item(renderer) else {
                continue;
            };
            let hint = filter.unwrap_or_else(|| {
                let item_hint = item_kind_hint(renderer);
                if !item_hint.is_empty() {
                    item_hint
                } else if shelf_title.contains("song") {
                    "songs"
                } else if shelf_title.contains("video") {
                    "videos"
                } else if shelf_title.contains("album") || shelf_title.contains("single") {
                    "albums"
                } else if shelf_title.contains("playlist") {
                    "playlists"
                } else if shelf_title.contains("artist") {
                    "artists"
                } else {
                    ""
                }
            });
            push_search_item(&mut results, &mut seen, parsed, hint);
        }
    }

    // 3. Parse ungrouped itemSectionRenderer items (YouTube Music WEB_REMIX main search results!)
    for section in find_all_by_key(data, "itemSectionRenderer") {
        let contents = section
            .get("contents")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        for c in contents {
            let Some(renderer) = c.get("musicResponsiveListItemRenderer") else {
                continue;
            };
            let Some(parsed) = parse_responsive_item(renderer) else {
                continue;
            };
            let hint = filter.unwrap_or_else(|| item_kind_hint(renderer));
            push_search_item(&mut results, &mut seen, parsed, hint);
        }
    }

    results
}

fn extract_video_id_from_url(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.contains("youtu.be/") {
        let after = trimmed.split("youtu.be/").nth(1)?;
        let id = after.split(['?', '&', '/']).next()?;
        if id.len() == 11 {
            return Some(id.to_string());
        }
    }
    if trimmed.contains('/') && trimmed.contains("v=") {
        let after = trimmed.split("v=").nth(1)?;
        let id = after.split(['&', '#']).next()?;
        if id.len() == 11 {
            return Some(id.to_string());
        }
    }
    None
}

pub async fn get_search_suggestions(http: &Client, query: &str) -> Result<SearchSuggestions> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Ok(SearchSuggestions::default());
    }
    let body = json!({ "input": trimmed });
    let data = post_innertube(
        http,
        "music/get_search_suggestions",
        body,
        ClientProfile::WebRemix,
        None,
        "",
    )
    .await?;

    let mut out = SearchSuggestions::default();
    for s in find_all_by_key(&data, "searchSuggestionRenderer") {
        let text = runs_text(s.get("suggestion").unwrap_or(&Value::Null));
        if !text.is_empty() && !out.queries.contains(&text) {
            out.queries.push(text);
        }
    }
    for r in find_all_by_key(&data, "musicResponsiveListItemRenderer") {
        if let Some(parsed) = parse_responsive_item(r) {
            let item = match parsed {
                SearchItem::Song(s) => SuggestionItem {
                    kind: SuggestionKind::Song,
                    title: s.title.clone(),
                    subtitle: s.author.name.clone(),
                    yt_id: s.yt_id.clone(),
                    thumbnail: s.thumbnail.clone(),
                },
                SearchItem::Artist(a) => SuggestionItem {
                    kind: SuggestionKind::Artist,
                    title: a.name,
                    subtitle: "Artist".to_string(),
                    yt_id: a.yt_id,
                    thumbnail: best_thumbnail(r),
                },
                SearchItem::Group(g) => {
                    let kind = if g.yt_id.starts_with("MPREb") || g.yt_id.starts_with("OLAK") {
                        SuggestionKind::Album
                    } else {
                        SuggestionKind::Playlist
                    };
                    SuggestionItem {
                        kind,
                        title: g.title,
                        subtitle: g.author.name,
                        yt_id: g.yt_id,
                        thumbnail: g.thumbnail,
                    }
                }
            };
            if !item.title.is_empty() {
                out.items.push(item);
            }
        }
    }
    Ok(out)
}

pub async fn get_home_feeds(
    http: &Client,
    auth_header: Option<&str>,
) -> Result<Vec<HomeFeedSection>> {
    let body = json!({ "browseId": "FEmusic_home" });
    // Prefer unauthenticated WEB_REMIX to avoid HTTP 400 with TV OAuth tokens
    let data = match post_innertube(
        http,
        "browse",
        body.clone(),
        ClientProfile::WebRemix,
        None,
        "",
    )
    .await
    {
        Ok(d) => d,
        Err(_) => {
            post_innertube(http, "browse", body, ClientProfile::WebRemix, auth_header, "").await?
        }
    };

    let mut sections = Vec::new();
    for carousel in find_all_by_key(&data, "musicCarouselShelfRenderer") {
        let title = carousel
            .pointer("/header/musicCarouselShelfBasicHeaderRenderer/title")
            .map(runs_text)
            .unwrap_or_default();
        let lower = title.to_lowercase();
        if lower.contains("quick picks")
            || lower.contains("scelte rapide")
            || lower.contains("selezioni rapide")
            || lower.contains("new releases")
            || lower.contains("nuove uscite")
        {
            continue;
        }
        let mut items = Vec::new();
        if let Some(contents) = carousel.get("contents").and_then(Value::as_array) {
            for c in contents {
                if let Some(r) = c.get("musicResponsiveListItemRenderer")
                    && let Some(item) = parse_responsive_item(r)
                {
                    items.push(item);
                } else if let Some(r) = c.get("musicTwoRowItemRenderer")
                    && let Some(item) = parse_two_row_item(r)
                {
                    items.push(item);
                }
            }
        }
        if !title.is_empty() && !items.is_empty() {
            sections.push(HomeFeedSection { title, items });
        }
    }
    Ok(sections)
}

pub async fn get_recommendations(http: &Client) -> Result<Vec<Group>> {
    let feeds = get_home_feeds(http, None).await?;
    let mut groups = Vec::new();
    for sec in feeds {
        let songs: Vec<Arc<Song>> = sec
            .items
            .into_iter()
            .filter_map(|it| match it {
                SearchItem::Song(s) => Some(s),
                _ => None,
            })
            .collect();
        if !songs.is_empty() {
            groups.push(Group::with_songs(sec.title, songs));
        }
    }
    Ok(groups)
}

pub async fn get_artist(http: &Client, browse_id: &str) -> Result<SearchResults> {
    let body = json!({ "browseId": browse_id });
    let data = post_innertube(http, "browse", body, ClientProfile::WebRemix, None, "").await?;
    let mut results = SearchResults::default();

    for shelf in find_all_by_key(&data, "musicShelfRenderer") {
        let stitle = runs_text(shelf.get("title").unwrap_or(&Value::Null)).to_lowercase();
        let browse_all_id = shelf
            .pointer("/bottomEndpoint/browseEndpoint/browseId")
            .or_else(|| shelf.pointer("/title/runs/0/navigationEndpoint/browseEndpoint/browseId"))
            .and_then(Value::as_str);

        if (stitle.contains("song") || stitle.contains("video"))
            && let Some(bid) = browse_all_id
            && let Ok(grp) = get_playlist_web(http, bid).await
            && !grp.songs.is_empty()
        {
            if stitle.contains("video") {
                results.videos.extend(grp.songs);
            } else {
                results.songs.extend(grp.songs);
            }
            continue;
        }

        if let Some(contents) = shelf.get("contents").and_then(Value::as_array) {
            for c in contents {
                if let Some(r) = c.get("musicResponsiveListItemRenderer")
                    && let Some(SearchItem::Song(s)) = parse_responsive_item(r)
                {
                    if stitle.contains("video") {
                        results.videos.push(s);
                    } else {
                        results.songs.push(s);
                    }
                }
            }
        }
    }

    for carousel in find_all_by_key(&data, "musicCarouselShelfRenderer") {
        let stitle = carousel
            .pointer("/header/musicCarouselShelfBasicHeaderRenderer/title")
            .map(runs_text)
            .unwrap_or_default()
            .to_lowercase();
        if let Some(contents) = carousel.get("contents").and_then(Value::as_array) {
            for c in contents {
                if let Some(r) = c.get("musicTwoRowItemRenderer")
                    && let Some(parsed) = parse_two_row_item(r)
                {
                    match parsed {
                        SearchItem::Group(g) => {
                            if stitle.contains("album") || stitle.contains("single") {
                                results.albums.push(g);
                            } else {
                                results.playlists.push(g);
                            }
                        }
                        SearchItem::Song(s) => results.videos.push(s),
                        SearchItem::Artist(a) => results.artists.push(a),
                    }
                }
            }
        }
    }

    Ok(results)
}

pub async fn get_playlist_web(http: &Client, yt_id: &str) -> Result<Group> {
    let browse_id = if yt_id.starts_with("VL")
        || yt_id.starts_with("MPREb")
        || yt_id.starts_with("OLAK")
        || yt_id.starts_with("FEmusic_")
    {
        yt_id.to_string()
    } else {
        format!("VL{yt_id}")
    };

    let body = json!({ "browseId": browse_id });
    let data = post_innertube(http, "browse", body, ClientProfile::WebRemix, None, "").await?;

    let title = data
        .pointer("/header/musicDetailHeaderRenderer/title")
        .or_else(|| data.pointer("/header/musicResponsiveHeaderRenderer/title"))
        .map(runs_text)
        .unwrap_or_default();
    let author_runs = data
        .pointer("/header/musicDetailHeaderRenderer/subtitle/runs")
        .or_else(|| data.pointer("/header/musicResponsiveHeaderRenderer/straplineTextOne/runs"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let (author, _) = parse_runs_artist_and_length(author_runs);
    let thumbnail = data
        .pointer("/header/musicDetailHeaderRenderer/thumbnail/croppedSquareThumbnailRenderer/thumbnail")
        .or_else(|| data.pointer("/header/musicResponsiveHeaderRenderer/thumbnail/musicThumbnailRenderer/thumbnail"))
        .map(best_thumbnail)
        .unwrap_or_default();

    let mut songs = Vec::new();
    let mut seen = HashSet::new();
    collect_playlist_songs(&data, &author, &thumbnail, &mut songs, &mut seen);

    // Follow ALL continuation tokens to bypass 100-song caps
    let mut next_cont = find_continuation_token(&data);
    let mut safety_pages = 0;
    while let Some(cont) = next_cont {
        if safety_pages >= 50 {
            break;
        }
        safety_pages += 1;
        let cont_param = format!(
            "&continuation={}&ctoken={}",
            percent_encoding::utf8_percent_encode(&cont, percent_encoding::NON_ALPHANUMERIC),
            percent_encoding::utf8_percent_encode(&cont, percent_encoding::NON_ALPHANUMERIC)
        );
        let Ok(page) = post_innertube(
            http,
            "browse",
            json!({}),
            ClientProfile::WebRemix,
            None,
            &cont_param,
        )
        .await
        else {
            break;
        };
        let before = songs.len();
        collect_playlist_songs(&page, &author, &thumbnail, &mut songs, &mut seen);
        if songs.len() == before {
            break;
        }
        next_cont = find_continuation_token(&page);
    }

    let clean_id = yt_id.strip_prefix("VL").unwrap_or(yt_id).to_string();
    Ok(Group {
        title,
        author,
        songs,
        yt_id: clean_id,
        radio_id: String::new(),
        is_favorite: false,
        thumbnail,
    })
}

fn collect_playlist_songs(
    data: &Value,
    default_author: &Artist,
    default_thumb: &str,
    out: &mut Vec<Arc<Song>>,
    seen: &mut HashSet<String>,
) {
    for r in find_all_by_key(data, "musicResponsiveListItemRenderer") {
        if let Some(SearchItem::Song(mut song)) = parse_responsive_item(r)
            && seen.insert(song.yt_id.clone())
        {
            if song.author.name.is_empty() && !default_author.name.is_empty() {
                Arc::make_mut(&mut song).author = default_author.clone();
            }
            if song.thumbnail.is_empty() && !default_thumb.is_empty() {
                Arc::make_mut(&mut song).thumbnail = default_thumb.to_string();
            }
            out.push(song);
        }
    }
}

fn find_continuation_token(data: &Value) -> Option<String> {
    for c in find_all_by_key(data, "nextContinuationData") {
        if let Some(tok) = c.get("continuation").and_then(Value::as_str) {
            return Some(tok.to_string());
        }
    }
    for c in find_all_by_key(data, "continuationCommand") {
        if let Some(tok) = c.get("token").and_then(Value::as_str) {
            return Some(tok.to_string());
        }
    }
    None
}

// --- TVHTML5 authenticated helpers ---

pub async fn get_user_playlists_tv(http: &Client, auth_header: &str) -> Result<Vec<Group>> {
    let body = json!({ "browseId": "FEmusic_liked_playlists" });
    let data = post_innertube(
        http,
        "browse",
        body,
        ClientProfile::TvHtml5,
        Some(auth_header),
        "",
    )
    .await?;

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for tile in find_all_by_key(&data, "tileRenderer") {
        let browse_id = tile
            .pointer("/onSelectCommand/browseEndpoint/browseId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let pid = browse_id.strip_prefix("VL").unwrap_or(browse_id);
        if pid.is_empty() || !seen.insert(pid.to_string()) {
            continue;
        }
        let title = tile
            .pointer("/metadata/tileMetadataRenderer/title")
            .map(runs_text)
            .unwrap_or_default();
        if title.is_empty() {
            continue;
        }
        let thumb = tile
            .pointer("/header/tileHeaderRenderer/thumbnail")
            .map(best_thumbnail)
            .unwrap_or_default();
        out.push(Group {
            title,
            yt_id: pid.to_string(),
            thumbnail: thumb,
            ..Default::default()
        });
    }
    Ok(out)
}

pub async fn get_playlist_tv(http: &Client, yt_id: &str, auth_header: &str) -> Result<Group> {
    let browse_id = if yt_id == "LM" {
        "FEmusic_liked_videos".to_string()
    } else if yt_id.starts_with("FEmusic_") || yt_id.starts_with("VL") {
        yt_id.to_string()
    } else {
        format!("VL{yt_id}")
    };
    let body = json!({ "browseId": browse_id });
    let data = post_innertube(
        http,
        "browse",
        body,
        ClientProfile::TvHtml5,
        Some(auth_header),
        "",
    )
    .await?;

    let mut songs = Vec::new();
    let mut seen = HashSet::new();
    for tile in find_all_by_key(&data, "tileRenderer") {
        let vid = tile
            .pointer("/onSelectCommand/watchEndpoint/videoId")
            .or_else(|| tile.get("contentId"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if vid.is_empty() || !seen.insert(vid.to_string()) {
            continue;
        }
        let title = tile
            .pointer("/metadata/tileMetadataRenderer/title")
            .map(runs_text)
            .unwrap_or_default();
        if title.is_empty() {
            continue;
        }
        let author_name = tile
            .pointer("/metadata/tileMetadataRenderer/lines/0/lineRenderer/items/0/lineItemRenderer/text")
            .map(runs_text)
            .unwrap_or_default();
        let thumb = tile
            .pointer("/header/tileHeaderRenderer/thumbnail")
            .map(best_thumbnail)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("https://i.ytimg.com/vi/{vid}/hqdefault.jpg"));

        songs.push(Arc::new(Song {
            title,
            author: Artist::new(author_name, ""),
            length: TimeString::default(),
            thumbnail: thumb,
            yt_id: vid.to_string(),
        }));
    }

    Ok(Group {
        title: if yt_id == "LM" {
            "Liked Music".to_string()
        } else {
            String::new()
        },
        songs,
        yt_id: yt_id.strip_prefix("VL").unwrap_or(yt_id).to_string(),
        ..Default::default()
    })
}

pub async fn get_tv_set_video_ids(
    http: &Client,
    playlist_id: &str,
    auth_header: &str,
) -> Result<Vec<(String, String)>> {
    let clean = playlist_id.strip_prefix("VL").unwrap_or(playlist_id);
    let body = json!({ "browseId": format!("VL{clean}") });
    let data = post_innertube(
        http,
        "browse",
        body,
        ClientProfile::TvHtml5,
        Some(auth_header),
        "",
    )
    .await?;

    let mut pairs = Vec::new();
    for tile in find_all_by_key(&data, "tileRenderer") {
        let vid = tile
            .pointer("/onSelectCommand/watchEndpoint/videoId")
            .or_else(|| tile.get("contentId"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if vid.is_empty() {
            continue;
        }
        for actions in find_all_by_key(tile, "actions") {
            if let Some(arr) = actions.as_array() {
                for act in arr {
                    if act.get("action").and_then(Value::as_str) == Some("ACTION_REMOVE_VIDEO")
                        && let Some(svid) = act.get("setVideoId").and_then(Value::as_str)
                    {
                        pairs.push((vid.to_string(), svid.to_string()));
                    }
                }
            }
        }
    }
    Ok(pairs)
}

pub async fn rate_song_tv(
    http: &Client,
    video_id: &str,
    rating: &str,
    auth_header: &str,
) -> Result<()> {
    let endpoint = match rating.to_uppercase().as_str() {
        "LIKE" => "like/like",
        "DISLIKE" => "like/dislike",
        _ => "like/removelike",
    };
    let body = json!({ "target": { "videoId": video_id } });
    post_innertube(
        http,
        endpoint,
        body,
        ClientProfile::TvHtml5,
        Some(auth_header),
        "",
    )
    .await?;
    Ok(())
}

pub async fn create_playlist_tv(
    http: &Client,
    title: &str,
    description: &str,
    video_ids: &[String],
    auth_header: &str,
) -> Result<String> {
    let mut body = json!({
        "title": title,
        "description": description,
        "privacyStatus": "PRIVATE"
    });
    if !video_ids.is_empty() {
        body["videoIds"] = json!(video_ids);
    }
    let data = post_innertube(
        http,
        "playlist/create",
        body,
        ClientProfile::TvHtml5,
        Some(auth_header),
        "",
    )
    .await?;
    let pid = data
        .get("playlistId")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("Missing playlistId in TV create response"))?;
    Ok(pid.to_string())
}

pub async fn delete_playlist_tv(
    http: &Client,
    playlist_id: &str,
    auth_header: &str,
) -> Result<()> {
    let clean = playlist_id.strip_prefix("VL").unwrap_or(playlist_id);
    let body = json!({ "playlistId": clean });
    post_innertube(
        http,
        "playlist/delete",
        body,
        ClientProfile::TvHtml5,
        Some(auth_header),
        "",
    )
    .await?;
    Ok(())
}

pub async fn add_playlist_items_tv(
    http: &Client,
    playlist_id: &str,
    video_ids: &[String],
    auth_header: &str,
) -> Result<()> {
    let clean = playlist_id.strip_prefix("VL").unwrap_or(playlist_id);
    let actions: Vec<Value> = video_ids
        .iter()
        .map(|vid| {
            json!({
                "action": "ACTION_ADD_VIDEO",
                "addedVideoId": vid
            })
        })
        .collect();
    let body = json!({
        "playlistId": clean,
        "actions": actions
    });
    let data = post_innertube(
        http,
        "browse/edit_playlist",
        body,
        ClientProfile::TvHtml5,
        Some(auth_header),
        "",
    )
    .await?;
    let status = data.get("status").and_then(Value::as_str).unwrap_or("");
    if !status.contains("SUCCEEDED") && data.get("playlistEditResults").is_none() {
        return Err(anyhow!("TV add_playlist_items did not confirm success"));
    }
    Ok(())
}

pub async fn remove_playlist_items_tv(
    http: &Client,
    playlist_id: &str,
    items: &[(String, String)],
    auth_header: &str,
) -> Result<()> {
    let clean = playlist_id.strip_prefix("VL").unwrap_or(playlist_id);
    let actions: Vec<Value> = items
        .iter()
        .map(|(vid, svid)| {
            json!({
                "action": "ACTION_REMOVE_VIDEO",
                "removedVideoId": vid,
                "setVideoId": svid
            })
        })
        .collect();
    let body = json!({
        "playlistId": clean,
        "actions": actions
    });
    post_innertube(
        http,
        "browse/edit_playlist",
        body,
        ClientProfile::TvHtml5,
        Some(auth_header),
        "",
    )
    .await?;
    Ok(())
}

// --- Watch next / radio / lyrics ---

pub async fn get_watch_next(
    http: &Client,
    video_id: Option<&str>,
    playlist_id: Option<&str>,
    radio: bool,
    shuffle: bool,
    params: Option<&str>,
    continuation: Option<&str>,
) -> Result<WatchNextResult> {
    let mut body = json!({
        "enablePersistentPlaylistPanel": true,
        "isAudioOnly": true,
        "tunerSettingValue": "AUTOMIX_SETTING_NORMAL"
    });
    if let Some(vid) = video_id.filter(|s| !s.is_empty()) {
        body["videoId"] = json!(vid);
    }
    if let Some(pid) = playlist_id.filter(|s| !s.is_empty()) {
        body["playlistId"] = json!(pid);
    } else if let Some(vid) = video_id.filter(|s| !s.is_empty()) {
        body["playlistId"] = json!(format!("RDAMVM{vid}"));
    }

    if let Some(p) = params.filter(|s| !s.is_empty()) {
        body["params"] = json!(p);
    } else if shuffle {
        body["params"] = json!("wAEB8gECKAE%3D");
    } else if radio {
        body["params"] = json!("wAEB");
    }

    let add_params = if let Some(cont) = continuation.filter(|s| !s.is_empty()) {
        format!(
            "&continuation={}&ctoken={}",
            percent_encoding::utf8_percent_encode(cont, percent_encoding::NON_ALPHANUMERIC),
            percent_encoding::utf8_percent_encode(cont, percent_encoding::NON_ALPHANUMERIC)
        )
    } else {
        String::new()
    };

    let data = post_innertube(
        http,
        "next",
        body,
        ClientProfile::WebRemix,
        None,
        &add_params,
    )
    .await?;

    let mut out = WatchNextResult::default();
    let mut seen = HashSet::new();

    for r in find_all_by_key(&data, "playlistPanelVideoRenderer") {
        let Some(vid) = r.get("videoId").and_then(Value::as_str) else {
            continue;
        };
        if !seen.insert(vid.to_string()) {
            continue;
        }
        let title = runs_text(r.get("title").unwrap_or(&Value::Null));
        let byline_runs = r
            .pointer("/longBylineText/runs")
            .or_else(|| r.pointer("/shortBylineText/runs"))
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let (author, _) = parse_runs_artist_and_length(byline_runs);
        let length = TimeString::from_string(runs_text(r.get("lengthText").unwrap_or(&Value::Null)));
        let thumb = best_thumbnail(r);
        out.tracks.push(Arc::new(Song {
            title,
            author,
            length,
            thumbnail: thumb,
            yt_id: vid.to_string(),
        }));
    }

    for cont_data in find_all_by_key(&data, "nextRadioContinuationData") {
        if let Some(c) = cont_data.get("continuation").and_then(Value::as_str) {
            out.continuation = Some(c.to_string());
            break;
        }
    }
    if out.continuation.is_none() {
        for cont_data in find_all_by_key(&data, "nextContinuationData") {
            if let Some(c) = cont_data.get("continuation").and_then(Value::as_str) {
                out.continuation = Some(c.to_string());
                break;
            }
        }
    }

    for chip_cloud in find_all_by_key(&data, "chipCloudRenderer") {
        if let Some(chips) = chip_cloud.get("chips").and_then(Value::as_array) {
            for chip in chips {
                let Some(cr) = chip.get("chipCloudChipRenderer") else {
                    continue;
                };
                let title = runs_text(cr.get("text").unwrap_or(&Value::Null));
                let params = cr
                    .pointer("/navigationEndpoint/queueUpdateCommand/fetchContentsCommand/watchEndpoint/params")
                    .or_else(|| cr.pointer("/navigationEndpoint/watchEndpoint/params"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let pid = cr
                    .pointer("/navigationEndpoint/queueUpdateCommand/fetchContentsCommand/watchEndpoint/playlistId")
                    .or_else(|| cr.pointer("/navigationEndpoint/watchEndpoint/playlistId"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let is_selected = cr
                    .get("isSelected")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if !title.is_empty() {
                    out.chips.push(RadioChip {
                        title,
                        params,
                        playlist_id: pid,
                        is_selected,
                    });
                }
            }
        }
    }

    for header in find_all_by_key(&data, "musicQueueHeaderRenderer") {
        let t = runs_text(header.get("subtitle").unwrap_or(&Value::Null));
        if !t.is_empty() {
            out.title = Some(t);
            break;
        }
    }

    for tab in find_all_by_key(&data, "tabRenderer") {
        let title = tab
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        let page_type = tab
            .pointer("/endpoint/browseEndpoint/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType")
            .and_then(Value::as_str)
            .unwrap_or("");
        let bid = tab
            .pointer("/endpoint/browseEndpoint/browseId")
            .and_then(Value::as_str);
        if let Some(bid) = bid {
            if page_type == "MUSIC_PAGE_TYPE_TRACK_LYRICS" || title == "lyrics" {
                out.lyrics_browse_id = Some(bid.to_string());
            } else if page_type == "MUSIC_PAGE_TYPE_TRACK_RELATED" || title == "related" {
                out.related_browse_id = Some(bid.to_string());
            }
        }
    }

    Ok(out)
}

pub async fn get_lyrics(http: &Client, video_id: &str, title: &str, artist: &str) -> Option<LyricsResult> {
    if let Ok(wn) = get_watch_next(http, Some(video_id), None, false, false, None, None).await
        && let Some(l_id) = wn.lyrics_browse_id
        && let Some(res) = fetch_lyrics_browse(http, &l_id).await
    {
        return Some(res);
    }

    // Fallback: search by title + artist
    let query = format!("{title} {artist}").trim().to_string();
    if query.is_empty() {
        return None;
    }
    let sr = search(http, &query, Some("songs"), None).await.ok()?;
    let first = sr.songs.first()?;
    let wn = get_watch_next(http, Some(&first.yt_id), None, false, false, None, None)
        .await
        .ok()?;
    let l_id = wn.lyrics_browse_id?;
    fetch_lyrics_browse(http, &l_id).await
}

async fn fetch_lyrics_browse(http: &Client, browse_id: &str) -> Option<LyricsResult> {
    let body = json!({ "browseId": browse_id });
    let data = post_innertube(http, "browse", body, ClientProfile::WebRemix, None, "")
        .await
        .ok()?;
    for shelf in find_all_by_key(&data, "musicDescriptionShelfRenderer") {
        let lyrics = runs_text(shelf.get("description").unwrap_or(&Value::Null));
        if !lyrics.trim().is_empty() {
            let source = runs_text(shelf.get("footer").unwrap_or(&Value::Null));
            return Some(LyricsResult {
                lyrics,
                source: if source.is_empty() {
                    None
                } else {
                    Some(source)
                },
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_video_id_from_direct_urls() {
        assert_eq!(
            extract_video_id_from_url("https://music.youtube.com/watch?v=fKIqKvSKJfc&list=RD"),
            Some("fKIqKvSKJfc".to_string())
        );
        assert_eq!(
            extract_video_id_from_url("https://youtu.be/GRnJcIYtsB0?si=xyz"),
            Some("GRnJcIYtsB0".to_string())
        );
        assert_eq!(extract_video_id_from_url("Eddie Higgins"), None);
    }

    #[test]
    fn parses_playlist_continuation_token() {
        let sample = json!({
            "onResponseReceivedActions": [{
                "appendContinuationItemsAction": {
                    "continuationItems": [{
                        "continuationItemRenderer": {
                            "continuationEndpoint": {
                                "continuationCommand": { "token": "CONT_123" }
                            }
                        }
                    }]
                }
            }]
        });
        assert_eq!(find_continuation_token(&sample).as_deref(), Some("CONT_123"));
    }

    #[test]
    fn parses_item_section_search_results() {
        let sample = json!({
            "contents": {
                "tabbedSearchResultsRenderer": {
                    "tabs": [{
                        "tabRenderer": {
                            "content": {
                                "sectionListRenderer": {
                                    "contents": [
                                        {
                                            "itemSectionRenderer": {
                                                "contents": [{
                                                    "musicResponsiveListItemRenderer": {
                                                        "playlistItemData": { "videoId": "song1234567" },
                                                        "flexColumns": [
                                                            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Aerodynamic" }] } } },
                                                            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Song" }, { "text": " • " }, { "text": "Daft Punk" }] } } }
                                                        ]
                                                    }
                                                }]
                                            }
                                        },
                                        {
                                            "itemSectionRenderer": {
                                                "contents": [{
                                                    "musicResponsiveListItemRenderer": {
                                                        "playlistItemData": { "videoId": "vid12345678" },
                                                        "flexColumns": [
                                                            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Da Funk" }] } } },
                                                            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Video" }, { "text": " • " }, { "text": "Daft Punk" }] } } }
                                                        ]
                                                    }
                                                }]
                                            }
                                        },
                                        {
                                            "itemSectionRenderer": {
                                                "contents": [{
                                                    "musicResponsiveListItemRenderer": {
                                                        "navigationEndpoint": { "browseEndpoint": { "browseId": "MPREb_abc" } },
                                                        "flexColumns": [
                                                            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Discovery" }] } } },
                                                            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Album" }, { "text": " • " }, { "text": "Daft Punk" }] } } }
                                                        ]
                                                    }
                                                }]
                                            }
                                        },
                                        {
                                            "itemSectionRenderer": {
                                                "contents": [{
                                                    "musicResponsiveListItemRenderer": {
                                                        "navigationEndpoint": { "browseEndpoint": { "browseId": "VLPL123" } },
                                                        "flexColumns": [
                                                            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Best Of" }] } } },
                                                            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Playlist" }, { "text": " • " }, { "text": "YT Music" }] } } }
                                                        ]
                                                    }
                                                }]
                                            }
                                        },
                                        {
                                            "itemSectionRenderer": {
                                                "contents": [{
                                                    "musicResponsiveListItemRenderer": {
                                                        "navigationEndpoint": { "browseEndpoint": { "browseId": "UCartist123" } },
                                                        "flexColumns": [
                                                            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "The Weeknd" }] } } },
                                                            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Artist" }, { "text": " • " }, { "text": "262M monthly audience" }] } } }
                                                        ]
                                                    }
                                                }]
                                            }
                                        }
                                    ]
                                }
                            }
                        }
                    }]
                }
            }
        });
        let res = parse_search_response(&sample, None);
        assert_eq!(res.songs.len(), 1);
        assert_eq!(res.videos.len(), 1);
        assert_eq!(res.albums.len(), 1);
        assert_eq!(res.playlists.len(), 1);
        assert_eq!(res.artists.len(), 1);
        assert_eq!(res.songs[0].title, "Aerodynamic");
        assert_eq!(res.videos[0].title, "Da Funk");
        assert_eq!(res.albums[0].title, "Discovery");
        assert_eq!(res.playlists[0].title, "Best Of");
        assert_eq!(res.artists[0].name, "The Weeknd");
    }
}
