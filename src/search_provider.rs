use crate::constants::{APP_ID, SEARCH_PROVIDER_BUS_NAME, SEARCH_PROVIDER_PATH};
use crate::models::SuggestionKind;
use crate::yt::YtClient;
use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::sync::Arc;
use tokio::sync::Mutex;
use zbus::zvariant::Value;
use zbus::{Connection, interface};

#[derive(Clone)]
struct CachedMeta {
    name: String,
    description: String,
    icon: &'static str,
    title: String,
    artist: String,
}

struct ProviderInner {
    yt: YtClient,
    metas: Mutex<HashMap<String, CachedMeta>>,
}

struct SearchProviderIface {
    inner: Arc<ProviderInner>,
}

fn spawn_polyphony(args: &[String]) {
    let bin = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("polyphony")))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| std::path::PathBuf::from("polyphony"));

    tracing::info!("Launching {:?} with {:?}", bin, args);
    if let Err(err) = Command::new(&bin)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        tracing::warn!("Failed to spawn {:?}: {err}", bin);
    }
}

#[interface(name = "org.gnome.Shell.SearchProvider2")]
impl SearchProviderIface {
    async fn get_initial_result_set(&self, terms: Vec<String>) -> Vec<String> {
        self.search_terms(terms).await
    }

    async fn get_subsearch_result_set(
        &self,
        _previous_results: Vec<String>,
        new_terms: Vec<String>,
    ) -> Vec<String> {
        self.search_terms(new_terms).await
    }

    async fn get_result_metas(&self, results: Vec<String>) -> Vec<HashMap<String, Value<'static>>> {
        let metas = self.inner.metas.lock().await;
        let mut out = Vec::new();
        for id in results {
            let mut map: HashMap<String, Value<'static>> = HashMap::new();
            map.insert("id".to_string(), Value::from(id.clone()));
            if let Some(m) = metas.get(&id) {
                map.insert("name".to_string(), Value::from(m.name.clone()));
                map.insert(
                    "description".to_string(),
                    Value::from(m.description.clone()),
                );
                map.insert("gicon".to_string(), Value::from(m.icon));
            } else if let Some(q) = id.strip_prefix("search:") {
                map.insert("name".to_string(), Value::from(format!("Search \"{q}\"")));
                map.insert("description".to_string(), Value::from("Polyphony"));
                map.insert("gicon".to_string(), Value::from(APP_ID));
            }
            out.push(map);
        }
        out
    }

    async fn activate_result(&self, identifier: String, _terms: Vec<String>, _timestamp: u32) {
        tracing::info!("SearchProvider ActivateResult: {identifier}");
        let meta = self.inner.metas.lock().await.get(&identifier).cloned();
        if let Some(q) = identifier.strip_prefix("search:") {
            spawn_polyphony(&[format!("--search={q}")]);
        } else if let Some(vid) = identifier.strip_prefix("song:") {
            let mut args = vec![format!("--play-song={vid}")];
            if let Some(m) = meta {
                args.push(format!("--title={}", m.title));
                if !m.artist.is_empty() {
                    args.push(format!("--artist={}", m.artist));
                }
            }
            spawn_polyphony(&args);
        } else if let Some(gid) = identifier
            .strip_prefix("playlist:")
            .or_else(|| identifier.strip_prefix("album:"))
        {
            let mut args = vec![format!("--play-group={gid}")];
            if let Some(m) = meta {
                args.push(format!("--title={}", m.title));
            }
            spawn_polyphony(&args);
        }
    }

    async fn launch_search(&self, terms: Vec<String>, _timestamp: u32) {
        let query = terms.join(" ");
        tracing::info!("SearchProvider LaunchSearch: {query}");
        spawn_polyphony(&[format!("--search={query}")]);
    }
}

impl SearchProviderIface {
    async fn search_terms(&self, terms: Vec<String>) -> Vec<String> {
        let query = terms.join(" ").trim().to_string();
        if query.len() < 2 {
            return Vec::new();
        }
        let mut ids = vec![format!("search:{query}")];
        let Ok(sug) = self.inner.yt.search_suggestions(&query).await else {
            return ids;
        };

        let mut metas = self.inner.metas.lock().await;
        // Keep cache bounded
        if metas.len() > 200 {
            metas.clear();
        }

        // Prioritize songs, then albums/playlists (max 4 suggestions)
        let mut items = sug.items;
        items.sort_by_key(|i| match i.kind {
            SuggestionKind::Song => 0,
            SuggestionKind::Album => 1,
            SuggestionKind::Playlist => 2,
            SuggestionKind::Artist => 3,
        });

        for item in items.into_iter().take(4) {
            let (prefix, kind_label, icon) = match item.kind {
                SuggestionKind::Song => ("song", "Song", "audio-x-generic-symbolic"),
                SuggestionKind::Album => ("album", "Album", "media-optical-symbolic"),
                SuggestionKind::Playlist => ("playlist", "Playlist", "media-optical-symbolic"),
                SuggestionKind::Artist => continue,
            };
            let id = format!("{prefix}:{}", item.yt_id);
            let description = if item.subtitle.is_empty() {
                kind_label.to_string()
            } else {
                format!("{} • {kind_label}", item.subtitle)
            };
            metas.insert(
                id.clone(),
                CachedMeta {
                    name: item.title.clone(),
                    description,
                    icon,
                    title: item.title,
                    artist: item.subtitle,
                },
            );
            ids.push(id);
        }

        ids
    }
}

pub async fn run_search_provider_daemon() -> anyhow::Result<()> {
    let yt = YtClient::new();
    let iface = SearchProviderIface {
        inner: Arc::new(ProviderInner {
            yt,
            metas: Mutex::new(HashMap::new()),
        }),
    };

    let _conn: Connection = zbus::connection::Builder::session()?
        .name(SEARCH_PROVIDER_BUS_NAME)?
        .serve_at(SEARCH_PROVIDER_PATH, iface)?
        .build()
        .await?;

    tracing::info!("SearchProvider listening on {SEARCH_PROVIDER_BUS_NAME}");
    tokio::signal::ctrl_c().await?;
    Ok(())
}
