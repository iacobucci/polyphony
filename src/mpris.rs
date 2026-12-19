use crate::constants::{APP_ID, DISPLAY_NAME, MPRIS_BUS_NAME, MPRIS_OBJECT_PATH};
use crate::models::{PlaybackMode, PlaybackState};
use crate::player::{PlayerCommand, PlayerSnapshot};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use zbus::fdo;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{ObjectPath, Value};
use zbus::{Connection, interface};

#[derive(Clone)]
pub struct MprisState {
    pub snapshot: Arc<Mutex<PlayerSnapshot>>,
    pub cmd_tx: async_channel::Sender<PlayerCommand>,
}

struct RootIface {
    cmd_tx: async_channel::Sender<PlayerCommand>,
}

#[interface(name = "org.mpris.MediaPlayer2")]
impl RootIface {
    async fn raise(&self) {
        let _ = self.cmd_tx.send(PlayerCommand::Raise).await;
    }

    async fn quit(&self) {}

    #[zbus(property)]
    async fn can_quit(&self) -> bool {
        false
    }

    #[zbus(property)]
    async fn can_raise(&self) -> bool {
        true
    }

    #[zbus(property)]
    async fn has_track_list(&self) -> bool {
        false
    }

    #[zbus(property)]
    async fn identity(&self) -> String {
        DISPLAY_NAME.to_string()
    }

    #[zbus(property)]
    async fn desktop_entry(&self) -> String {
        APP_ID.to_string()
    }

    #[zbus(property)]
    async fn supported_uri_schemes(&self) -> Vec<String> {
        vec!["https".to_string(), "http".to_string()]
    }

    #[zbus(property)]
    async fn supported_mime_types(&self) -> Vec<String> {
        vec!["audio/mpeg".to_string(), "audio/ogg".to_string(), "audio/mp4".to_string()]
    }
}

struct PlayerIface {
    state: MprisState,
}

#[interface(name = "org.mpris.MediaPlayer2.Player")]
impl PlayerIface {
    async fn next(&self) {
        let _ = self.state.cmd_tx.send(PlayerCommand::Next).await;
    }

    async fn previous(&self) {
        let _ = self.state.cmd_tx.send(PlayerCommand::Previous).await;
    }

    async fn pause(&self) {
        let _ = self.state.cmd_tx.send(PlayerCommand::Pause).await;
    }

    async fn play_pause(&self) {
        let _ = self.state.cmd_tx.send(PlayerCommand::PlayPause).await;
    }

    async fn stop(&self) {
        let _ = self.state.cmd_tx.send(PlayerCommand::Stop).await;
    }

    async fn play(&self) {
        let _ = self.state.cmd_tx.send(PlayerCommand::Play).await;
    }

    async fn seek(&self, offset: i64) {
        let _ = self
            .state
            .cmd_tx
            .send(PlayerCommand::SeekRelative(offset))
            .await;
    }

    async fn set_position(&self, _track_id: ObjectPath<'_>, position: i64) {
        let _ = self
            .state
            .cmd_tx
            .send(PlayerCommand::SetPosition(position))
            .await;
    }

    async fn open_uri(&self, _uri: &str) {}

    #[zbus(property)]
    async fn playback_status(&self) -> String {
        let snap = self.state.snapshot.lock().unwrap_or_else(|e| e.into_inner());
        match (snap.state, snap.paused) {
            (PlaybackState::None, _) => "Stopped",
            (_, true) => "Paused",
            _ => "Playing",
        }
        .to_string()
    }

    #[zbus(property)]
    async fn loop_status(&self) -> String {
        let snap = self.state.snapshot.lock().unwrap_or_else(|e| e.into_inner());
        match snap.mode {
            PlaybackMode::LoopSong => "Track",
            PlaybackMode::LoopQueue => "Playlist",
            _ => "None",
        }
        .to_string()
    }

    #[zbus(property)]
    async fn rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    async fn shuffle(&self) -> bool {
        false
    }

    #[zbus(property)]
    async fn metadata(&self) -> HashMap<String, Value<'static>> {
        let snap = self.state.snapshot.lock().unwrap_or_else(|e| e.into_inner());
        let mut map: HashMap<String, Value<'static>> = HashMap::new();
        if let Some(ref song) = snap.current_song {
            let safe_id: String = song
                .yt_id
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            let tid = if safe_id.is_empty() {
                "/org/mpris/MediaPlayer2/Track/1".to_string()
            } else {
                format!("/org/mpris/MediaPlayer2/Track/{safe_id}")
            };
            if let Ok(path) = ObjectPath::try_from(tid) {
                map.insert("mpris:trackid".to_string(), Value::ObjectPath(path));
            }
            if snap.duration_us > 0 {
                map.insert("mpris:length".to_string(), Value::I64(snap.duration_us));
            }
            if !song.thumbnail.is_empty() {
                map.insert(
                    "mpris:artUrl".to_string(),
                    Value::from(song.thumbnail.clone()),
                );
            }
            map.insert("xesam:title".to_string(), Value::from(song.title.clone()));
            map.insert(
                "xesam:artist".to_string(),
                Value::from(vec![song.author.name.clone()]),
            );
        } else if let Ok(path) = ObjectPath::try_from("/org/mpris/MediaPlayer2/TrackList/NoTrack") {
            map.insert("mpris:trackid".to_string(), Value::ObjectPath(path));
        }
        map
    }

    #[zbus(property)]
    async fn volume(&self) -> f64 {
        self.state
            .snapshot
            .lock()
            .map(|s| s.volume)
            .unwrap_or(1.0)
    }

    #[zbus(property)]
    async fn set_volume(&self, volume: f64) -> fdo::Result<()> {
        let _ = self
            .state
            .cmd_tx
            .send(PlayerCommand::SetVolume(volume.clamp(0.0, 1.0)))
            .await;
        Ok(())
    }

    #[zbus(property)]
    async fn position(&self) -> i64 {
        self.state
            .snapshot
            .lock()
            .map(|s| s.position_us)
            .unwrap_or(0)
    }

    #[zbus(property)]
    async fn minimum_rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    async fn maximum_rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    async fn can_go_next(&self) -> bool {
        self.state
            .snapshot
            .lock()
            .map(|s| s.can_go_next)
            .unwrap_or(false)
    }

    #[zbus(property)]
    async fn can_go_previous(&self) -> bool {
        self.state
            .snapshot
            .lock()
            .map(|s| s.can_go_previous)
            .unwrap_or(false)
    }

    #[zbus(property)]
    async fn can_play(&self) -> bool {
        self.state
            .snapshot
            .lock()
            .map(|s| s.current_song.is_some())
            .unwrap_or(false)
    }

    #[zbus(property)]
    async fn can_pause(&self) -> bool {
        self.state
            .snapshot
            .lock()
            .map(|s| s.current_song.is_some())
            .unwrap_or(false)
    }

    #[zbus(property)]
    async fn can_seek(&self) -> bool {
        true
    }

    #[zbus(property)]
    async fn can_control(&self) -> bool {
        true
    }
}

pub async fn start_mpris_server(state: MprisState) -> Option<Connection> {
    let conn = zbus::connection::Builder::session()
        .ok()?
        .name(MPRIS_BUS_NAME)
        .ok()?
        .serve_at(
            MPRIS_OBJECT_PATH,
            RootIface {
                cmd_tx: state.cmd_tx.clone(),
            },
        )
        .ok()?
        .serve_at(MPRIS_OBJECT_PATH, PlayerIface { state })
        .ok()?
        .build()
        .await
        .ok()?;
    tracing::info!("MPRIS server published on {MPRIS_BUS_NAME}");
    Some(conn)
}

pub async fn emit_player_properties_changed(conn: &Connection) {
    let Ok(iface_ref) = conn
        .object_server()
        .interface::<_, PlayerIface>(MPRIS_OBJECT_PATH)
        .await
    else {
        return;
    };
    let Ok(emitter) = SignalEmitter::new(conn, MPRIS_OBJECT_PATH) else {
        return;
    };
    let iface = iface_ref.get().await;
    let _ = iface.playback_status_changed(&emitter).await;
    let _ = iface.metadata_changed(&emitter).await;
    let _ = iface.volume_changed(&emitter).await;
    let _ = iface.loop_status_changed(&emitter).await;
    let _ = iface.can_play_changed(&emitter).await;
    let _ = iface.can_pause_changed(&emitter).await;
}
