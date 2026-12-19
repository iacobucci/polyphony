use crate::models::{Group, Song};
use crate::storage::{atomic_write_json, config_dir, read_json_value};
use serde_json::{Map, Value};
use std::path::PathBuf;
use std::sync::Arc;

pub fn recommendations_path() -> PathBuf {
    config_dir().join("recommendations.json")
}

pub fn read() -> Vec<Group> {
    let Some(Value::Object(map)) = read_json_value(&recommendations_path()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (title, val) in map {
        if let Value::Array(arr) = val {
            let songs = arr
                .into_iter()
                .filter_map(|v| serde_json::from_value::<Song>(v).ok())
                .map(Arc::new);
            let grp = Group::with_songs(title, songs);
            if !grp.songs.is_empty() {
                out.push(grp);
            }
        }
    }
    out
}

pub fn write(groups: &[Group]) {
    let mut map = Map::new();
    for g in groups {
        let items: Vec<Value> = g
            .songs
            .iter()
            .filter_map(|s| serde_json::to_value(s.as_ref()).ok())
            .collect();
        map.insert(g.title.clone(), Value::Array(items));
    }
    if let Err(err) = atomic_write_json(&recommendations_path(), &Value::Object(map)) {
        tracing::warn!("Failed to write recommendations.json: {err}");
    }
}
