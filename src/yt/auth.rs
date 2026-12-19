use crate::constants::{OAUTH_CODE_URL, OAUTH_SCOPE, OAUTH_TOKEN_URL, OAUTH_USER_AGENT};
use crate::settings;
use crate::storage::{atomic_write_json, config_dir, read_json_value};
use anyhow::{Context, Result, anyhow};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::Mutex;

pub fn oauth_path() -> PathBuf {
    config_dir().join("oauth.json")
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OAuthToken {
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub token_type: String,
    #[serde(default)]
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
    #[serde(default)]
    pub expires_at: i64,
    #[serde(default)]
    pub expires_in: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DeviceCodeResponse {
    pub device_code: String,
    pub user_code: String,
    pub verification_url: String,
    #[serde(default)]
    pub expires_in: i64,
    #[serde(default = "default_interval")]
    pub interval: i64,
}

fn default_interval() -> i64 {
    5
}

fn now_epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

pub struct AuthManager {
    http: Client,
    token: Mutex<Option<OAuthToken>>,
    failed: Mutex<bool>,
}

impl AuthManager {
    pub fn new(http: Client) -> Arc<Self> {
        let initial = load_token_from_disk();
        Arc::new(Self {
            http,
            token: Mutex::new(initial),
            failed: Mutex::new(false),
        })
    }

    pub fn is_authenticated_sync() -> bool {
        let p = oauth_path();
        p.is_file()
            && read_json_value(&p)
                .and_then(|v| v.as_object().cloned())
                .is_some_and(|m| {
                    m.get("access_token").and_then(|v| v.as_str()).is_some_and(|s| !s.is_empty())
                        || m.get("refresh_token")
                            .and_then(|v| v.as_str())
                            .is_some_and(|s| !s.is_empty())
                })
    }

    pub async fn is_authenticated(&self) -> bool {
        if *self.failed.lock().await {
            return false;
        }
        self.token
            .lock()
            .await
            .as_ref()
            .is_some_and(|t| !t.access_token.is_empty() || !t.refresh_token.is_empty())
    }

    pub async fn reload(&self) {
        let loaded = load_token_from_disk();
        *self.token.lock().await = loaded;
        *self.failed.lock().await = false;
    }

    /// Returns a valid `Bearer <access_token>` header value, auto-refreshing if near expiry.
    pub async fn authorization_header(&self) -> Option<String> {
        if *self.failed.lock().await {
            return None;
        }
        let mut guard = self.token.lock().await;
        let token = guard.as_mut()?;

        let needs_refresh = token.access_token.is_empty()
            || (token.expires_at > 0 && now_epoch() >= token.expires_at - 60);

        if needs_refresh {
            let client_id = settings::oauth_client_id()
                .or_else(|| token.client_id.clone())
                .filter(|s| !s.is_empty());
            let client_secret = settings::oauth_client_secret()
                .or_else(|| token.client_secret.clone())
                .filter(|s| !s.is_empty());

            if token.refresh_token.is_empty() {
                if token.access_token.is_empty() {
                    *self.failed.lock().await = true;
                    return None;
                }
            } else if let (Some(cid), Some(csec)) = (client_id, client_secret) {
                match self
                    .refresh_token_request(&cid, &csec, &token.refresh_token)
                    .await
                {
                    Ok(refreshed) => {
                        token.access_token = refreshed.access_token;
                        if !refreshed.token_type.is_empty() {
                            token.token_type = refreshed.token_type;
                        }
                        if !refreshed.scope.is_empty() {
                            token.scope = refreshed.scope;
                        }
                        token.expires_in = refreshed.expires_in;
                        token.expires_at = now_epoch() + refreshed.expires_in;
                        if let Err(err) = atomic_write_json(&oauth_path(), &*token) {
                            tracing::warn!("Failed to persist refreshed OAuth token: {err}");
                        }
                        tracing::info!("OAuth access token refreshed");
                    }
                    Err(err) => {
                        tracing::warn!("Failed to refresh OAuth token: {err}");
                        *self.failed.lock().await = true;
                        return None;
                    }
                }
            } else if token.access_token.is_empty() {
                *self.failed.lock().await = true;
                return None;
            }
        }

        let ttype = if token.token_type.is_empty() {
            "Bearer"
        } else {
            &token.token_type
        };
        Some(format!("{ttype} {}", token.access_token))
    }

    async fn refresh_token_request(
        &self,
        client_id: &str,
        client_secret: &str,
        refresh_token: &str,
    ) -> Result<OAuthToken> {
        let resp = self
            .http
            .post(OAUTH_TOKEN_URL)
            .header(reqwest::header::USER_AGENT, OAUTH_USER_AGENT)
            .form(&[
                ("client_id", client_id),
                ("client_secret", client_secret),
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh_token),
            ])
            .send()
            .await
            .context("OAuth refresh request failed")?;

        let status = resp.status();
        let body: serde_json::Value = resp.json().await.context("Invalid refresh JSON")?;
        if !status.is_success() {
            return Err(anyhow!("OAuth refresh HTTP {status}: {body}"));
        }
        let tok: OAuthToken = serde_json::from_value(body)?;
        if tok.access_token.is_empty() {
            return Err(anyhow!("OAuth refresh returned empty access_token"));
        }
        Ok(tok)
    }

    pub async fn start_device_flow(
        &self,
        client_id: &str,
        client_secret: &str,
    ) -> Result<DeviceCodeResponse> {
        let cid = client_id.trim();
        let csec = client_secret.trim();
        if cid.is_empty() || csec.is_empty() {
            return Err(anyhow!("Client ID and Client Secret are required"));
        }
        settings::set_oauth_client_id(cid);
        settings::set_oauth_client_secret(csec);

        let resp = self
            .http
            .post(OAUTH_CODE_URL)
            .header(reqwest::header::USER_AGENT, OAUTH_USER_AGENT)
            .form(&[("client_id", cid), ("scope", OAUTH_SCOPE)])
            .send()
            .await
            .context("Failed to request OAuth device code")?;

        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(anyhow!("OAuth device code error ({status}): {text}"));
        }
        let code: DeviceCodeResponse =
            serde_json::from_str(&text).context("Failed to parse device code response")?;
        Ok(code)
    }

    pub async fn finish_device_flow(
        &self,
        client_id: &str,
        client_secret: &str,
        device_code: &str,
    ) -> Result<()> {
        let cid = client_id.trim();
        let csec = client_secret.trim();
        let resp = self
            .http
            .post(OAUTH_TOKEN_URL)
            .header(reqwest::header::USER_AGENT, OAUTH_USER_AGENT)
            .form(&[
                ("client_id", cid),
                ("client_secret", csec),
                ("code", device_code),
                ("grant_type", "http://oauth.net/grant_type/device/1.0"),
            ])
            .send()
            .await
            .context("Failed to exchange OAuth device code")?;

        let status = resp.status();
        let body: serde_json::Value = resp.json().await.context("Invalid token JSON")?;
        if !status.is_success() {
            let err_msg = body
                .get("error_description")
                .or_else(|| body.get("error"))
                .and_then(|v| v.as_str())
                .unwrap_or("Authorization not completed yet");
            return Err(anyhow!("{err_msg}"));
        }

        let mut token: OAuthToken = serde_json::from_value(body)?;
        token.expires_at = now_epoch() + token.expires_in;
        token.client_id = Some(cid.to_string());
        token.client_secret = Some(csec.to_string());

        settings::set_oauth_client_id(cid);
        settings::set_oauth_client_secret(csec);
        atomic_write_json(&oauth_path(), &token)?;

        *self.token.lock().await = Some(token);
        *self.failed.lock().await = false;
        Ok(())
    }

    pub async fn import_oauth_file(&self, source: &Path) -> Result<()> {
        let raw = fs::read_to_string(source).context("Failed to read oauth file")?;
        let val: serde_json::Value =
            serde_json::from_str(&raw).context("File is not valid JSON")?;
        let obj = val
            .as_object()
            .ok_or_else(|| anyhow!("OAuth JSON must be an object"))?;
        if !obj.contains_key("access_token") && !obj.contains_key("refresh_token") {
            return Err(anyhow!(
                "OAuth JSON is missing access_token and refresh_token"
            ));
        }

        let token: OAuthToken = serde_json::from_value(val)?;
        if let Some(cid) = token.client_id.as_deref().filter(|s| !s.is_empty()) {
            settings::set_oauth_client_id(cid);
        }
        if let Some(csec) = token.client_secret.as_deref().filter(|s| !s.is_empty()) {
            settings::set_oauth_client_secret(csec);
        }
        atomic_write_json(&oauth_path(), &token)?;

        *self.token.lock().await = Some(token);
        *self.failed.lock().await = false;
        Ok(())
    }

    pub async fn logout(&self) {
        let _ = fs::remove_file(oauth_path());
        *self.token.lock().await = None;
        *self.failed.lock().await = false;
    }
}

fn load_token_from_disk() -> Option<OAuthToken> {
    let bytes = fs::read(oauth_path()).ok()?;
    let tok: OAuthToken = serde_json::from_slice(&bytes).ok()?;
    // Backfill client_id/client_secret into settings.json only if settings lacks them
    if settings::oauth_client_id().is_none()
        && let Some(cid) = tok.client_id.as_deref().filter(|s| !s.is_empty())
    {
        settings::set_oauth_client_id(cid);
    }
    if settings::oauth_client_secret().is_none()
        && let Some(csec) = tok.client_secret.as_deref().filter(|s| !s.is_empty())
    {
        settings::set_oauth_client_secret(csec);
    }
    Some(tok)
}
