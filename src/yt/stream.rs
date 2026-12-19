use regex::Regex;
use reqwest::Client;
use serde_json::{Value, json};
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::{Mutex, Semaphore};
use tokio_util::sync::CancellationToken;

/// Limit yt-dlp fallback to 1 concurrent process to keep CPU/RAM low.
static YTDLP_SEM: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::new(1));

const VISIONOS_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";
const VISIONOS_CLIENT_NAME: &str = "VISIONOS";
const VISIONOS_CLIENT_VERSION: &str = "1.02";
const VISIONOS_CLIENT_ID: &str = "101";

static VISITOR_DATA: LazyLock<Mutex<Option<String>>> = LazyLock::new(|| Mutex::new(None));
static RE_VISITOR_DATA: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#""(Cg[A-Za-z0-9%_-]{30,})""#).unwrap());

async fn get_visitor_data(http: &Client, force_refresh: bool) -> Option<String> {
    let mut guard = VISITOR_DATA.lock().await;
    if !force_refresh
        && let Some(ref vd) = *guard
    {
        return Some(vd.clone());
    }
    let resp = http
        .get("https://www.youtube.com/sw.js_data")
        .timeout(Duration::from_secs(6))
        .header(reqwest::header::USER_AGENT, VISIONOS_UA)
        .send()
        .await
        .ok()?;
    let text = resp.text().await.ok()?;
    let vd = RE_VISITOR_DATA
        .captures(&text)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())?;
    tracing::debug!("Fetched YouTube visitorData ({} bytes)", vd.len());
    *guard = Some(vd.clone());
    Some(vd)
}

/// Resolves a direct audio stream URL compatible with GStreamer `souphttpsrc`.
/// Tier 1: Native Rust InnerTube `VISIONOS 1.02` + `visitorData` (0 subprocesses, ~0 MB RAM overhead).
/// Tier 2: Cancelable on-demand `yt-dlp` CLI fallback (never kept resident in memory).
pub async fn resolve_audio_uri(
    http: &Client,
    video_id: &str,
    cancel: &CancellationToken,
) -> Option<String> {
    if video_id.is_empty() || cancel.is_cancelled() {
        return None;
    }

    // Tier 1: Native InnerTube VISIONOS 1.02 (no 403 on GStreamer souphttpsrc, no PO token needed)
    for force_refresh in [false, true] {
        if cancel.is_cancelled() {
            return None;
        }
        let vd = tokio::select! {
            _ = cancel.cancelled() => return None,
            v = get_visitor_data(http, force_refresh) => v,
        };
        let Some(visitor_data) = vd else {
            break;
        };
        let res = tokio::select! {
            _ = cancel.cancelled() => return None,
            r = try_visionos_player(http, video_id, &visitor_data) => r,
        };
        match res {
            PlayerAttempt::Url(url) => {
                tracing::debug!("Resolved {video_id} via native InnerTube (VISIONOS)");
                return Some(url);
            }
            PlayerAttempt::RetryVisitorData if !force_refresh => {
                tracing::debug!("Refreshing visitorData for {video_id}");
                continue;
            }
            _ => break,
        }
    }

    // Tier 2: On-demand yt-dlp CLI fallback (serialized)
    tracing::debug!("Falling back to yt-dlp CLI for {video_id}");
    resolve_via_ytdlp(video_id, cancel).await
}

enum PlayerAttempt {
    Url(String),
    RetryVisitorData,
    Failed,
}

async fn try_visionos_player(
    http: &Client,
    video_id: &str,
    visitor_data: &str,
) -> PlayerAttempt {
    let body = json!({
        "videoId": video_id,
        "context": {
            "client": {
                "clientName": VISIONOS_CLIENT_NAME,
                "clientVersion": VISIONOS_CLIENT_VERSION,
                "deviceMake": "Apple",
                "deviceModel": "RealityDevice17,1",
                "userAgent": VISIONOS_UA,
                "osName": "visionOS",
                "osVersion": "26.5.23O471",
                "hl": "en",
                "visitorData": visitor_data
            }
        },
        "contentCheckOk": true,
        "racyCheckOk": true
    });

    let Ok(resp) = http
        .post("https://www.youtube.com/youtubei/v1/player?prettyPrint=false")
        .timeout(Duration::from_secs(8))
        .header(reqwest::header::USER_AGENT, VISIONOS_UA)
        .header("X-YouTube-Client-Name", VISIONOS_CLIENT_ID)
        .header("X-YouTube-Client-Version", VISIONOS_CLIENT_VERSION)
        .header("X-Goog-Visitor-Id", visitor_data)
        .json(&body)
        .send()
        .await
    else {
        return PlayerAttempt::Failed;
    };

    if !resp.status().is_success() {
        tracing::debug!("VISIONOS player HTTP {} for {video_id}", resp.status());
        return PlayerAttempt::Failed;
    }
    let Ok(data) = resp.json::<Value>().await else {
        return PlayerAttempt::Failed;
    };
    let status = data
        .pointer("/playabilityStatus/status")
        .and_then(Value::as_str)
        .unwrap_or("");
    if status == "LOGIN_REQUIRED" {
        return PlayerAttempt::RetryVisitorData;
    }
    if status != "OK" {
        tracing::debug!("VISIONOS playabilityStatus={status} for {video_id}");
        return PlayerAttempt::Failed;
    }
    match pick_best_audio_url(&data) {
        Some(url) => PlayerAttempt::Url(url),
        None => PlayerAttempt::Failed,
    }
}

fn pick_best_audio_url(data: &Value) -> Option<String> {
    let formats = data
        .pointer("/streamingData/adaptiveFormats")
        .and_then(Value::as_array)?;

    let mut best: Option<(i32, u64, String)> = None;
    for fmt in formats {
        // Only take direct unencrypted URLs (skip signatureCipher which needs JS fallback)
        let Some(url) = fmt.get("url").and_then(Value::as_str) else {
            continue;
        };
        let mime = fmt
            .get("mimeType")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        if !mime.starts_with("audio/") {
            continue;
        }
        let itag = fmt.get("itag").and_then(Value::as_i64).unwrap_or(0);
        let bitrate = fmt.get("bitrate").and_then(Value::as_u64).unwrap_or(0);
        // Prefer opus (251) > m4a/aac (140) > other opus/webm > other audio
        let priority = match itag {
            251 => 40,
            140 => 30,
            250 => 25,
            249 => 20,
            _ if mime.contains("opus") || mime.contains("webm") => 15,
            _ => 10,
        };
        let score = (priority, bitrate, url.to_string());
        if best
            .as_ref()
            .is_none_or(|b| (score.0, score.1) > (b.0, b.1))
        {
            best = Some(score);
        }
    }
    best.map(|(_, _, u)| u)
}

async fn resolve_via_ytdlp(video_id: &str, cancel: &CancellationToken) -> Option<String> {
    let _permit = tokio::select! {
        _ = cancel.cancelled() => return None,
        p = YTDLP_SEM.acquire() => p.ok()?,
    };
    if cancel.is_cancelled() {
        return None;
    }

    let url = format!("https://music.youtube.com/watch?v={video_id}");
    let child = Command::new("yt-dlp")
        .args([
            "-f",
            "bestaudio/best",
            "--get-url",
            "--quiet",
            "--no-warnings",
            "--no-playlist",
            &url,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .ok()?;

    let output = tokio::select! {
        _ = cancel.cancelled() => {
            return None;
        }
        res = tokio::time::timeout(Duration::from_secs(25), child.wait_with_output()) => {
            res.ok()?.ok()?
        }
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        tracing::warn!("yt-dlp failed for {video_id}: {}", stderr.trim());
        return None;
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("http://") || l.starts_with("https://"))
        .map(ToOwned::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_opus_251_direct_audio_url() {
        let sample = json!({
            "streamingData": {
                "adaptiveFormats": [
                    { "itag": 140, "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"", "bitrate": 128000, "url": "https://example.com/140" },
                    { "itag": 251, "mimeType": "audio/webm; codecs=\"opus\"", "bitrate": 160000, "url": "https://example.com/251" },
                    { "itag": 18, "mimeType": "video/mp4", "bitrate": 500000, "url": "https://example.com/video" }
                ]
            }
        });
        assert_eq!(
            pick_best_audio_url(&sample).as_deref(),
            Some("https://example.com/251")
        );
    }

    #[test]
    fn skips_ciphered_formats() {
        let sample = json!({
            "streamingData": {
                "adaptiveFormats": [
                    { "itag": 251, "mimeType": "audio/webm", "bitrate": 160000, "signatureCipher": "s=abc" }
                ]
            }
        });
        assert_eq!(pick_best_audio_url(&sample), None);
    }
}
