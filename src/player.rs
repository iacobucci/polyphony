use crate::cache;
use crate::constants::{APP_ID, DISPLAY_NAME};
use crate::library::{downloads, prefetch::PrefetchManager, recents};
use crate::models::{Artist, Group, PlaybackMode, PlaybackState, RadioChip, Song};
use crate::priority::{self, UserPriorityGuard};
use crate::settings;
use crate::yt::YtClient;
use gstreamer as gst;
use gstreamer::prelude::*;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub enum PlayerEvent {
    StateChanged(PlaybackState),
    PauseChanged(bool),
    QueueChanged { queue: Group, index: usize },
    ProgressChanged(f64),
    BufferingChanged(f64),
    VolumeChanged(f64),
    ModeChanged(PlaybackMode),
    RecentsChanged,
    RadioChipsChanged(Vec<RadioChip>),
    RaiseRequested,
    Toast(String),
}

#[derive(Debug, Clone)]
pub enum PlayerCommand {
    Play,
    Pause,
    PlayPause,
    Stop,
    Next,
    Previous,
    SeekRelative(i64),
    SetPosition(i64),
    SetVolume(f64),
    Raise,
}

#[derive(Clone)]
pub struct PlayerSnapshot {
    pub state: PlaybackState,
    pub paused: bool,
    pub volume: f64,
    pub mode: PlaybackMode,
    pub current_song: Option<Arc<Song>>,
    pub position_us: i64,
    pub duration_us: i64,
    pub can_go_next: bool,
    pub can_go_previous: bool,
}

const MAX_RETRIES: u32 = 2;

struct PlayerInner {
    playbin: gst::Element,
    yt: YtClient,
    prefetch: PrefetchManager,
    event_tx: async_channel::Sender<PlayerEvent>,

    queue: Group,
    current_index: usize,
    state: PlaybackState,
    paused: bool,
    buffering: bool,
    volume: f64,
    mode: PlaybackMode,

    start_position_ns: i64,
    last_known_pos_ns: i64,
    retry_counts: HashMap<String, u32>,
    error_handled_for_gen: u64,
    playback_gen: u64,

    uri_cancel: Option<CancellationToken>,
    radio_cancel: Option<CancellationToken>,
    radio_continuation: Option<String>,
    radio_chips: Vec<RadioChip>,
    radio_seed_song: Option<Arc<Song>>,
    radio_fetching: bool,
    played_ids: HashSet<String>,

    progress_timer: Option<gtk::glib::SourceId>,
    _bus_watch: Option<gst::bus::BusWatchGuard>,
}

#[derive(Clone)]
pub struct Player {
    inner: Rc<RefCell<PlayerInner>>,
}

impl Player {
    pub fn new(yt: YtClient, event_tx: async_channel::Sender<PlayerEvent>) -> Self {
        let _ = gst::init();

        let playbin = gst::ElementFactory::make("playbin3")
            .build()
            .or_else(|_| gst::ElementFactory::make("playbin").build())
            .expect("GStreamer playbin3/playbin is required");

        if let Ok(sink) = gst::ElementFactory::make("pulsesink")
            .property("client-name", DISPLAY_NAME)
            .build()
        {
            let props_str = format!(
                "props,application.name={DISPLAY_NAME},application.id={APP_ID},application.icon_name={APP_ID},media.role=music,"
            );
            if let Ok(s) = props_str.parse::<gst::Structure>() {
                sink.set_property("stream-properties", s);
            }
            playbin.set_property("audio-sink", &sink);
        }

        if let Ok(vsink) = gst::ElementFactory::make("fakevideosink").build() {
            playbin.set_property("video-sink", &vsink);
        }

        let volume = settings::volume();
        let mode = settings::playback_mode();
        playbin.set_property("volume", volume);
        let _ = playbin.set_state(gst::State::Ready);

        let inner = Rc::new(RefCell::new(PlayerInner {
            playbin,
            yt,
            prefetch: PrefetchManager::new(),
            event_tx,
            queue: Group::default(),
            current_index: 0,
            state: PlaybackState::None,
            paused: false,
            buffering: false,
            volume,
            mode,
            start_position_ns: 0,
            last_known_pos_ns: 0,
            retry_counts: HashMap::new(),
            error_handled_for_gen: 0,
            playback_gen: 0,
            uri_cancel: None,
            radio_cancel: None,
            radio_continuation: None,
            radio_chips: Vec::new(),
            radio_seed_song: None,
            radio_fetching: false,
            played_ids: HashSet::new(),
            progress_timer: None,
            _bus_watch: None,
        }));

        let player = Self {
            inner: inner.clone(),
        };

        // Attach GStreamer bus watch to GLib main loop
        let bus = inner.borrow().playbin.bus().expect("playbin has no bus");
        let p_weak = Rc::downgrade(&inner);
        let watch = bus
            .add_watch_local(move |_, msg| {
                if let Some(rc) = p_weak.upgrade() {
                    let p = Player { inner: rc };
                    p.handle_bus_message(msg);
                }
                gtk::glib::ControlFlow::Continue
            })
            .ok();
        inner.borrow_mut()._bus_watch = watch;

        player
    }

    pub fn snapshot(&self) -> PlayerSnapshot {
        let g = self.inner.borrow();
        let pos_ns = g
            .playbin
            .query_position::<gst::ClockTime>()
            .map(|t| t.nseconds() as i64)
            .unwrap_or(0);
        let dur_ns = g
            .playbin
            .query_duration::<gst::ClockTime>()
            .map(|t| t.nseconds() as i64)
            .unwrap_or(0);
        let current_song = g.queue.songs.get(g.current_index).cloned();
        PlayerSnapshot {
            state: g.state,
            paused: g.paused,
            volume: g.volume,
            mode: g.mode,
            current_song,
            position_us: pos_ns / 1000,
            duration_us: dur_ns / 1000,
            can_go_next: !g.queue.songs.is_empty(),
            can_go_previous: !g.queue.songs.is_empty(),
        }
    }

    pub fn current_song(&self) -> Option<Arc<Song>> {
        let g = self.inner.borrow();
        g.queue.songs.get(g.current_index).cloned()
    }

    pub fn queue(&self) -> Group {
        self.inner.borrow().queue.clone()
    }

    pub fn current_index(&self) -> usize {
        self.inner.borrow().current_index
    }

    pub fn mode(&self) -> PlaybackMode {
        self.inner.borrow().mode
    }

    pub fn volume(&self) -> f64 {
        self.inner.borrow().volume
    }

    pub fn is_paused(&self) -> bool {
        self.inner.borrow().paused
    }

    pub fn state(&self) -> PlaybackState {
        self.inner.borrow().state
    }

    fn emit(&self, ev: PlayerEvent) {
        let tx = self.inner.borrow().event_tx.clone();
        let _ = tx.try_send(ev);
    }

    fn ensure_progress_timer(&self) {
        let mut g = self.inner.borrow_mut();
        if g.progress_timer.is_some() {
            return;
        }
        let weak = Rc::downgrade(&self.inner);
        let id = gtk::glib::timeout_add_seconds_local(1, move || {
            let Some(rc) = weak.upgrade() else {
                return gtk::glib::ControlFlow::Break;
            };
            let p = Player { inner: rc };
            let (state, buffering, paused, dur_ns, pos_ns) = {
                let s = p.inner.borrow();
                let dur = s
                    .playbin
                    .query_duration::<gst::ClockTime>()
                    .map(|t| t.nseconds() as i64)
                    .unwrap_or(0);
                let pos = s
                    .playbin
                    .query_position::<gst::ClockTime>()
                    .map(|t| t.nseconds() as i64)
                    .unwrap_or(0);
                (s.state, s.buffering, s.paused, dur, pos)
            };
            if state == PlaybackState::None {
                p.inner.borrow_mut().progress_timer = None;
                return gtk::glib::ControlFlow::Break;
            }
            if !buffering && !paused && dur_ns > 0 {
                p.inner.borrow_mut().last_known_pos_ns = pos_ns;
                let progress = (pos_ns as f64 / dur_ns as f64).clamp(0.0, 1.0);
                p.emit(PlayerEvent::ProgressChanged(progress));
            }
            gtk::glib::ControlFlow::Continue
        });
        g.progress_timer = Some(id);
    }

    fn stop_progress_timer(&self) {
        if let Some(id) = self.inner.borrow_mut().progress_timer.take() {
            id.remove();
        }
    }

    pub fn play(&self, song: Arc<Song>, group: Group, start_pos_ns: i64) {
        self.play_internal(song, group, start_pos_ns, false);
    }

    fn play_internal(
        &self,
        song: Arc<Song>,
        group: Group,
        start_pos_ns: i64,
        force_ytdlp: bool,
    ) {
        let (yt, same_queue, play_gen) = {
            let mut g = self.inner.borrow_mut();
            g.playback_gen = g.playback_gen.wrapping_add(1);
            let play_gen = g.playback_gen;
            if let Some(c) = g.uri_cancel.take() {
                c.cancel();
            }
            let same = g.queue.songs.len() == group.songs.len()
                && g.queue
                    .songs
                    .iter()
                    .zip(group.songs.iter())
                    .all(|(a, b)| a.yt_id == b.yt_id);

            if !same {
                g.radio_continuation = None;
                g.radio_chips.clear();
                g.radio_seed_song = None;
                if let Some(rc) = g.radio_cancel.take() {
                    rc.cancel();
                }
                g.played_ids.clear();
            }

            g.queue = group;
            if let Some(idx) = g.queue.songs.iter().position(|s| s.yt_id == song.yt_id) {
                g.current_index = idx;
            } else {
                g.queue.songs.insert(0, song.clone());
                g.current_index = 0;
            }
            g.start_position_ns = start_pos_ns.max(0);
            g.last_known_pos_ns = start_pos_ns.max(0);
            g.state = PlaybackState::Loading;
            g.paused = false;
            g.buffering = false;
            g.played_ids.insert(song.yt_id.clone());
            let _ = g.playbin.set_state(gst::State::Ready);
            (g.yt.clone(), same, play_gen)
        };

        let queue_snap = self.queue();
        let idx = self.current_index();
        self.emit(PlayerEvent::QueueChanged {
            queue: queue_snap.clone(),
            index: idx,
        });
        self.emit(PlayerEvent::StateChanged(PlaybackState::Loading));
        self.emit(PlayerEvent::PauseChanged(false));
        self.emit(PlayerEvent::ProgressChanged(0.0));
        self.emit(PlayerEvent::BufferingChanged(0.0));
        if !same_queue {
            self.emit(PlayerEvent::RadioChipsChanged(Vec::new()));
        }

        recents::add(song.clone());
        self.emit(PlayerEvent::RecentsChanged);

        // Check radio infill
        self.check_radio_prefetch();

        tracing::info!("play() requested for '{}' ({})", song.title, song.yt_id);

        // Fast synchronous checks: offline download -> local audio cache -> URI cache
        if let Some(local_path) = downloads::get_file(&song.yt_id)
            && let Ok(uri) = url::Url::from_file_path(&local_path)
        {
            self.start_gst_uri(&song, uri.as_str());
            self.trigger_prefetch();
            return;
        }
        if let Some(cached_path) = cache::get_cached_audio_file(&song)
            && let Ok(uri) = url::Url::from_file_path(&cached_path)
        {
            self.start_gst_uri(&song, uri.as_str());
            self.trigger_prefetch();
            return;
        }
        if !force_ytdlp
            && let Some(cached_uri) = cache::get_cached_uri(&song.yt_id)
        {
            self.start_gst_uri(&song, &cached_uri);
            self.trigger_prefetch();
            return;
        }

        // Async URI extraction with user priority & real cancellation
        let cancel = CancellationToken::new();
        self.inner.borrow_mut().uri_cancel = Some(cancel.clone());

        let (tx, rx) = async_channel::bounded::<Option<String>>(1);
        let vid = song.yt_id.clone();
        priority::spawn(async move {
            let _prio = UserPriorityGuard::acquire();
            let uri = yt
                .resolve_audio_uri_with_options(&vid, force_ytdlp, &cancel)
                .await;
            if let Some(ref u) = uri {
                cache::save_cached_uri(&vid, u);
            }
            if !cancel.is_cancelled() {
                let _ = tx.send(uri).await;
            }
        });

        let weak = Rc::downgrade(&self.inner);
        let song_clone = song.clone();
        gtk::glib::spawn_future_local(async move {
            let Ok(res) = rx.recv().await else {
                return;
            };
            let Some(rc) = weak.upgrade() else {
                return;
            };
            let p = Player { inner: rc };
            let still_current = p.inner.borrow().playback_gen == play_gen;
            if !still_current {
                return;
            }

            match res {
                Some(uri) => {
                    p.start_gst_uri(&song_clone, &uri);
                    p.trigger_prefetch();
                }
                None => {
                    // Fixed Python bug: cap retries on URI extraction failure instead of infinite loop!
                    let retries = {
                        let mut g = p.inner.borrow_mut();
                        let e = g.retry_counts.entry(song_clone.yt_id.clone()).or_insert(0);
                        *e += 1;
                        *e
                    };
                    if retries <= MAX_RETRIES {
                        tracing::warn!(
                            "URI lookup failed for {} (retry {retries}/{MAX_RETRIES})",
                            song_clone.yt_id
                        );
                        let q = p.queue();
                        p.play(song_clone, q, 0);
                    } else {
                        tracing::error!(
                            "Skipping {} after {MAX_RETRIES} failed URI lookups",
                            song_clone.yt_id
                        );
                        p.inner.borrow_mut().retry_counts.remove(&song_clone.yt_id);
                        p.emit(PlayerEvent::Toast(format!(
                            "Could not play \"{}\", skipping",
                            song_clone.title
                        )));
                        p.next(false);
                    }
                }
            }
        });
    }

    fn start_gst_uri(&self, song: &Arc<Song>, uri: &str) {
        tracing::info!("Playing '{}' ({}) via {}", song.title, song.yt_id, if uri.starts_with("file://") { "local file" } else { "stream" });
        let g = self.inner.borrow();
        let _ = g.playbin.set_state(gst::State::Ready);
        g.playbin.set_property("uri", uri);
        let target = if g.paused {
            gst::State::Paused
        } else {
            gst::State::Playing
        };
        let _ = g.playbin.set_state(target);
        drop(g);
        self.ensure_progress_timer();
    }

    fn trigger_prefetch(&self) {
        let (yt, pf, queue, idx) = {
            let g = self.inner.borrow();
            (g.yt.clone(), g.prefetch.clone(), g.queue.clone(), g.current_index)
        };
        pf.prefetch_upcoming(&yt, &queue, idx);
    }

    fn handle_bus_message(&self, msg: &gst::Message) {
        use gst::MessageView;
        match msg.view() {
            MessageView::Error(err) => {
                // Ignore cascading duplicate errors (e.g. Forbidden -> Internal data stream -> Can't typefind)
                let already_handled = {
                    let mut g = self.inner.borrow_mut();
                    let cur = g.playback_gen;
                    let handled = g.error_handled_for_gen == cur;
                    if !handled {
                        g.error_handled_for_gen = cur;
                    }
                    handled
                };
                if already_handled {
                    return;
                }
                let err_text = err.error().to_string();
                let debug_text = err.debug().map(|d| d.to_string()).unwrap_or_default();
                let is_403 = err_text.contains("Forbidden") || debug_text.contains("403");
                tracing::warn!(
                    "GStreamer error: {err_text} ({:?})",
                    if debug_text.is_empty() {
                        None
                    } else {
                        Some(debug_text)
                    }
                );
                let current = self.current_song();
                if let Some(song) = current {
                    let _ = self.inner.borrow().playbin.set_state(gst::State::Null);
                    cache::invalidate_cached_uri(&song.yt_id);
                    let (retries, pos) = {
                        let mut g = self.inner.borrow_mut();
                        let e = g.retry_counts.entry(song.yt_id.clone()).or_insert(0);
                        *e += 1;
                        (*e, g.last_known_pos_ns)
                    };
                    if retries <= MAX_RETRIES {
                        let q = self.queue();
                        self.play_internal(song, q, pos, is_403);
                    } else {
                        self.inner.borrow_mut().retry_counts.remove(&song.yt_id);
                        self.next(false);
                    }
                } else {
                    self.stop();
                }
            }
            MessageView::Latency(_) => {
                if let Some(bin) = self.inner.borrow().playbin.dynamic_cast_ref::<gst::Bin>() {
                    let _ = bin.recalculate_latency();
                }
            }
            MessageView::StreamStart(_) => {
                let (should_seek, start_ns, paused, current_id) = {
                    let mut g = self.inner.borrow_mut();
                    g.buffering = false;
                    g.state = PlaybackState::Playing;
                    let seek_ns = g.start_position_ns;
                    g.start_position_ns = 0;
                    let cid = g.queue.songs.get(g.current_index).map(|s| s.yt_id.clone());
                    if let Some(ref id) = cid {
                        g.retry_counts.remove(id);
                    }
                    (seek_ns > 0, seek_ns, g.paused, cid)
                };
                let _ = current_id;
                if paused {
                    let _ = self.inner.borrow().playbin.set_state(gst::State::Paused);
                } else {
                    let _ = self.inner.borrow().playbin.set_state(gst::State::Playing);
                }
                if should_seek {
                    let _ = self.inner.borrow().playbin.seek_simple(
                        gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE,
                        gst::ClockTime::from_nseconds(start_ns as u64),
                    );
                }
                self.emit(PlayerEvent::StateChanged(PlaybackState::Playing));
                self.emit(PlayerEvent::BufferingChanged(1.0));
                self.ensure_progress_timer();
            }
            MessageView::Buffering(buf) => {
                let pct = buf.percent().clamp(0, 100);
                self.emit(PlayerEvent::BufferingChanged(pct as f64 / 100.0));
                let mut g = self.inner.borrow_mut();
                if g.state == PlaybackState::Loading && (pct >= 5 || pct == 100) {
                    g.state = PlaybackState::Playing;
                    g.buffering = false;
                    let target = if g.paused {
                        gst::State::Paused
                    } else {
                        gst::State::Playing
                    };
                    let _ = g.playbin.set_state(target);
                    drop(g);
                    self.emit(PlayerEvent::StateChanged(PlaybackState::Playing));
                } else if g.state == PlaybackState::Playing && pct < 5 && !g.buffering {
                    g.buffering = true;
                    let _ = g.playbin.set_state(gst::State::Paused);
                } else if g.buffering && pct >= 20 {
                    g.buffering = false;
                    if !g.paused && g.state != PlaybackState::None {
                        let _ = g.playbin.set_state(gst::State::Playing);
                    }
                }
            }
            MessageView::Eos(_) => {
                self.next(false);
            }
            _ => {}
        }
    }

    pub fn set_pause(&self, pause: bool) {
        {
            let mut g = self.inner.borrow_mut();
            if g.state == PlaybackState::None {
                return;
            }
            g.paused = pause;
            let target = if pause {
                gst::State::Paused
            } else {
                gst::State::Playing
            };
            let _ = g.playbin.set_state(target);
        }
        self.emit(PlayerEvent::PauseChanged(pause));
    }

    pub fn toggle_pause(&self) {
        let p = self.is_paused();
        self.set_pause(!p);
    }

    pub fn set_volume(&self, volume: f64) {
        let v = volume.clamp(0.0, 1.0);
        {
            let mut g = self.inner.borrow_mut();
            g.volume = v;
            g.playbin.set_property("volume", v);
        }
        settings::set_volume(v);
        self.emit(PlayerEvent::VolumeChanged(v));
    }

    pub fn set_mode(&self, mode: PlaybackMode) {
        self.inner.borrow_mut().mode = mode;
        settings::set_playback_mode(mode);
        self.emit(PlayerEvent::ModeChanged(mode));
        if mode == PlaybackMode::Radio {
            self.check_radio_prefetch();
        }
    }

    pub fn seek_fraction(&self, frac: f64) {
        let f = frac.clamp(0.0, 1.0);
        let dur_ns = self
            .inner
            .borrow()
            .playbin
            .query_duration::<gst::ClockTime>()
            .map(|t| t.nseconds())
            .unwrap_or(0);
        if dur_ns == 0 {
            return;
        }
        let target = (dur_ns as f64 * f) as u64;
        let _ = self
            .inner
            .borrow()
            .playbin
            .seek_simple(gst::SeekFlags::FLUSH, gst::ClockTime::from_nseconds(target));
        self.inner.borrow_mut().last_known_pos_ns = target as i64;
    }

    pub fn seek_relative_us(&self, offset_us: i64) {
        let cur_ns = self
            .inner
            .borrow()
            .playbin
            .query_position::<gst::ClockTime>()
            .map(|t| t.nseconds() as i64)
            .unwrap_or(0);
        let target_ns = (cur_ns + offset_us * 1000).max(0) as u64;
        let _ = self
            .inner
            .borrow()
            .playbin
            .seek_simple(gst::SeekFlags::FLUSH, gst::ClockTime::from_nseconds(target_ns));
    }

    pub fn set_position_us(&self, pos_us: i64) {
        let target_ns = pos_us.max(0) as u64 * 1000;
        let _ = self
            .inner
            .borrow()
            .playbin
            .seek_simple(gst::SeekFlags::FLUSH, gst::ClockTime::from_nseconds(target_ns));
    }

    pub fn stop(&self) {
        self.stop_progress_timer();
        let mut g = self.inner.borrow_mut();
        g.prefetch.cancel();
        if let Some(c) = g.uri_cancel.take() {
            c.cancel();
        }
        if let Some(c) = g.radio_cancel.take() {
            c.cancel();
        }
        let _ = g.playbin.set_state(gst::State::Ready);
        g.queue = Group::default();
        g.current_index = 0;
        g.state = PlaybackState::None;
        g.paused = false;
        g.buffering = false;
        g.radio_continuation = None;
        g.radio_chips.clear();
        g.radio_seed_song = None;
        g.radio_fetching = false;
        g.played_ids.clear();
        g.retry_counts.clear();
        drop(g);

        self.emit(PlayerEvent::StateChanged(PlaybackState::None));
        self.emit(PlayerEvent::PauseChanged(false));
        self.emit(PlayerEvent::QueueChanged {
            queue: Group::default(),
            index: 0,
        });
        self.emit(PlayerEvent::ProgressChanged(0.0));
        self.emit(PlayerEvent::BufferingChanged(0.0));
        self.emit(PlayerEvent::RadioChipsChanged(Vec::new()));
    }

    pub fn next(&self, from_user: bool) {
        let (mode, queue, idx) = {
            let g = self.inner.borrow();
            (g.mode, g.queue.clone(), g.current_index)
        };
        if queue.songs.is_empty() {
            self.stop();
            return;
        }
        if mode == PlaybackMode::LoopSong && !from_user {
            self.play(queue.songs[idx].clone(), queue, 0);
            return;
        }
        if mode == PlaybackMode::Radio && queue.songs.len().saturating_sub(idx) <= 4 {
            self.check_radio_prefetch();
        }

        if idx + 1 < queue.songs.len() {
            self.play(queue.songs[idx + 1].clone(), queue, 0);
        } else if mode == PlaybackMode::LoopQueue {
            self.play(queue.songs[0].clone(), queue, 0);
        } else if mode == PlaybackMode::Radio {
            // Wait / trigger radio continuation
            if let Some(last) = queue.songs.last().cloned() {
                self.start_radio(Some(last), None, None, true);
            }
        } else {
            self.stop();
        }
    }

    pub fn previous(&self) {
        let (queue, idx) = {
            let g = self.inner.borrow();
            (g.queue.clone(), g.current_index)
        };
        if queue.songs.is_empty() {
            return;
        }
        if idx > 0 {
            self.play(queue.songs[idx - 1].clone(), queue, 0);
        } else {
            self.seek_fraction(0.0);
        }
    }

    pub fn add_to_queue(&self, songs: Vec<Arc<Song>>) {
        let should_start = {
            let mut g = self.inner.borrow_mut();
            let was_empty = g.queue.songs.is_empty();
            let mut existing: HashSet<String> =
                g.queue.songs.iter().map(|s| s.yt_id.clone()).collect();
            for s in songs {
                if !s.yt_id.is_empty() && existing.insert(s.yt_id.clone()) {
                    g.queue.songs.push(s);
                }
            }
            was_empty && !g.queue.songs.is_empty()
        };
        let q = self.queue();
        let idx = self.current_index();
        if should_start {
            self.play(q.songs[0].clone(), q, 0);
        } else {
            self.emit(PlayerEvent::QueueChanged {
                queue: q,
                index: idx,
            });
            self.trigger_prefetch();
        }
    }

    pub fn remove_from_queue(&self, yt_id: &str) {
        let action = {
            let mut g = self.inner.borrow_mut();
            let Some(pos) = g.queue.songs.iter().position(|s| s.yt_id == yt_id) else {
                return;
            };
            g.queue.songs.remove(pos);
            if g.queue.songs.is_empty() {
                Some((true, None))
            } else if pos == g.current_index {
                let next_idx = pos.min(g.queue.songs.len() - 1);
                g.current_index = next_idx;
                Some((false, Some(g.queue.songs[next_idx].clone())))
            } else {
                if pos < g.current_index {
                    g.current_index -= 1;
                }
                None
            }
        };

        match action {
            Some((true, _)) => self.stop(),
            Some((false, Some(next_song))) => {
                let q = self.queue();
                self.play(next_song, q, 0);
            }
            _ => {
                self.emit(PlayerEvent::QueueChanged {
                    queue: self.queue(),
                    index: self.current_index(),
                });
            }
        }
    }

    pub fn move_song(&self, from_idx: usize, to_idx: usize) {
        if from_idx == to_idx {
            return;
        }
        {
            let mut g = self.inner.borrow_mut();
            if from_idx >= g.queue.songs.len() || to_idx >= g.queue.songs.len() {
                return;
            }
            let cur_id = g.queue.songs.get(g.current_index).map(|s| s.yt_id.clone());
            let item = g.queue.songs.remove(from_idx);
            g.queue.songs.insert(to_idx, item);
            if let Some(cid) = cur_id
                && let Some(new_idx) = g.queue.songs.iter().position(|s| s.yt_id == cid)
            {
                g.current_index = new_idx;
            }
        }
        self.emit(PlayerEvent::QueueChanged {
            queue: self.queue(),
            index: self.current_index(),
        });
        self.trigger_prefetch();
    }

    pub fn shuffle(&self) {
        {
            let mut g = self.inner.borrow_mut();
            let len = g.queue.songs.len();
            if len < 3 {
                return;
            }
            let idx = g.current_index.min(len - 1);
            let current = g.queue.songs[idx].clone();
            let mut front: Vec<Arc<Song>> = g.queue.songs[..idx].to_vec();
            let mut back: Vec<Arc<Song>> = g.queue.songs[idx + 1..].to_vec();
            fastrand::shuffle(&mut front);
            fastrand::shuffle(&mut back);
            g.queue.songs = front;
            g.queue.songs.push(current);
            g.current_index = g.queue.songs.len() - 1;
            g.queue.songs.extend(back);
        }
        self.emit(PlayerEvent::QueueChanged {
            queue: self.queue(),
            index: self.current_index(),
        });
        self.trigger_prefetch();
    }

    fn check_radio_prefetch(&self) {
        let (mode, len, idx, fetching, cont, seed) = {
            let g = self.inner.borrow();
            (
                g.mode,
                g.queue.songs.len(),
                g.current_index,
                g.radio_fetching,
                g.radio_continuation.clone(),
                g.radio_seed_song
                    .clone()
                    .or_else(|| g.queue.songs.last().cloned()),
            )
        };
        if mode != PlaybackMode::Radio || fetching || len == 0 || len.saturating_sub(idx) > 2 {
            return;
        }
        if let Some(s) = seed {
            if let Some(cont_tok) = cont {
                self.fetch_radio_continuation(s, cont_tok);
            } else {
                self.start_radio(Some(s), None, None, true);
            }
        }
    }

    fn fetch_radio_continuation(&self, seed_song: Arc<Song>, continuation: String) {
        let yt = {
            let mut g = self.inner.borrow_mut();
            if g.radio_fetching {
                return;
            }
            g.radio_fetching = true;
            g.yt.clone()
        };

        let (tx, rx) = async_channel::bounded(1);
        priority::spawn(async move {
            let res = yt
                .get_radio(
                    Some(&seed_song),
                    None,
                    None,
                    None,
                    Some(&continuation),
                    None,
                )
                .await;
            let _ = tx.send(res).await;
        });

        let weak = Rc::downgrade(&self.inner);
        gtk::glib::spawn_future_local(async move {
            let Ok(res) = rx.recv().await else {
                return;
            };
            let Some(rc) = weak.upgrade() else {
                return;
            };
            let p = Player { inner: rc };
            let mut added = 0usize;
            {
                let mut g = p.inner.borrow_mut();
                g.radio_fetching = false;
                if let Ok(wn) = res {
                    g.radio_continuation = wn.continuation;
                    let existing: HashSet<String> = g
                        .queue
                        .songs
                        .iter()
                        .map(|s| s.yt_id.clone())
                        .chain(g.played_ids.iter().cloned())
                        .collect();
                    for t in wn.tracks {
                        if !t.yt_id.is_empty() && !existing.contains(&t.yt_id) {
                            g.queue.songs.push(t);
                            added += 1;
                        }
                    }
                }
            }
            if added > 0 {
                p.emit(PlayerEvent::QueueChanged {
                    queue: p.queue(),
                    index: p.current_index(),
                });
                p.trigger_prefetch();
            }
        });
    }

    pub fn start_radio(
        &self,
        seed_song: Option<Arc<Song>>,
        seed_group: Option<Group>,
        seed_artist: Option<Artist>,
        seamless: bool,
    ) {
        let effective_song = seed_song.or_else(|| {
            if seed_group.is_none() && seed_artist.is_none() {
                self.current_song()
            } else {
                None
            }
        });

        let (yt, cancel) = {
            let mut g = self.inner.borrow_mut();
            if g.radio_fetching {
                return;
            }
            if let Some(old) = g.radio_cancel.take() {
                old.cancel();
            }
            g.mode = PlaybackMode::Radio;
            g.radio_fetching = true;
            g.radio_seed_song = effective_song.clone();
            let c = CancellationToken::new();
            g.radio_cancel = Some(c.clone());
            (g.yt.clone(), c)
        };
        settings::set_playback_mode(PlaybackMode::Radio);
        self.emit(PlayerEvent::ModeChanged(PlaybackMode::Radio));

        let (tx, rx) = async_channel::bounded(1);
        priority::spawn(async move {
            let _prio = UserPriorityGuard::acquire();
            let res = yt
                .get_radio(
                    effective_song.as_deref(),
                    seed_group.as_ref(),
                    seed_artist.as_ref(),
                    None,
                    None,
                    None,
                )
                .await;
            if !cancel.is_cancelled() {
                let _ = tx.send(res).await;
            }
        });

        let weak = Rc::downgrade(&self.inner);
        gtk::glib::spawn_future_local(async move {
            let Ok(res) = rx.recv().await else {
                return;
            };
            let Some(rc) = weak.upgrade() else {
                return;
            };
            let p = Player { inner: rc };
            let should_play = {
                let mut g = p.inner.borrow_mut();
                g.radio_fetching = false;
                let Ok(wn) = res else {
                    p.emit(PlayerEvent::Toast("Could not start radio".to_string()));
                    return;
                };
                if wn.tracks.is_empty() {
                    p.emit(PlayerEvent::Toast("No radio tracks found".to_string()));
                    return;
                }
                g.radio_continuation = wn.continuation;
                g.radio_chips = wn.chips.clone();

                if seamless && g.state != PlaybackState::None && !g.queue.songs.is_empty() {
                    let existing: HashSet<String> = g
                        .queue
                        .songs
                        .iter()
                        .map(|s| s.yt_id.clone())
                        .chain(g.played_ids.iter().cloned())
                        .collect();
                    for t in wn.tracks {
                        if !t.yt_id.is_empty() && !existing.contains(&t.yt_id) {
                            g.queue.songs.push(t);
                        }
                    }
                    None
                } else {
                    let title = wn.title.unwrap_or_else(|| "Radio".to_string());
                    let new_grp = Group::with_songs(title, wn.tracks);
                    let first = new_grp.songs.first().cloned();
                    first.map(|s| (s, new_grp))
                }
            };

            if let Some((first_song, new_grp)) = should_play {
                p.play(first_song, new_grp, 0);
            } else {
                p.emit(PlayerEvent::QueueChanged {
                    queue: p.queue(),
                    index: p.current_index(),
                });
                p.trigger_prefetch();
            }
        });
    }

    pub fn cleanup(&self) {
        self.stop();
        let g = self.inner.borrow();
        let _ = g.playbin.set_state(gst::State::Null);
    }
}
