use crate::cache;
use crate::constants::{APP_ID, DISPLAY_NAME, MIN_HEIGHT, MIN_WIDTH, SPLIT_VIEW_BREAKPOINT};
use crate::library::{downloads, playlists, recommendations};
use crate::models::{Artist, Group, PlaybackState, Song};
use crate::mpris::{self, MprisState};
use crate::player::{Player, PlayerCommand, PlayerEvent};
use crate::priority::{self, UserPriorityGuard};
use crate::settings;
use crate::ui::dialogs;
use crate::ui::pages::{HomePage, build_loading_page, build_results_page, build_status_page};
use crate::ui::player_bar::PlayerBar;
use crate::ui::queue_sidebar::QueueSidebar;
use crate::ui::{ActionHandler, UiAction, style};
use crate::yt::YtClient;
use adw::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

#[derive(Default, Clone)]
pub struct LaunchArgs {
    pub search: Option<String>,
    pub play_song: Option<String>,
    pub play_group: Option<String>,
    pub title: Option<String>,
    pub artist: Option<String>,
}

struct WindowState {
    window: adw::ApplicationWindow,
    app: adw::Application,
    player: Player,
    yt: YtClient,
    nav_view: adw::NavigationView,
    home_page: HomePage,
    player_bar: PlayerBar,
    queue_sidebar: QueueSidebar,
    inhibit_cookie: Option<u32>,
    search_cancel: Option<CancellationToken>,
    mpris_snapshot: Arc<Mutex<crate::player::PlayerSnapshot>>,
    mpris_conn: Option<zbus::Connection>,
}

pub fn run(launch: LaunchArgs) {
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gtk::gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();

    // Register CLI options so GLib forwards them to the primary instance via D-Bus
    // when Polyphony is already running (e.g. from GNOME Shell Search Provider).
    app.add_main_option(
        "search",
        gtk::glib::Char::from(b's'),
        gtk::glib::OptionFlags::NONE,
        gtk::glib::OptionArg::String,
        "Search query",
        Some("QUERY"),
    );
    app.add_main_option(
        "play-song",
        gtk::glib::Char::from(0),
        gtk::glib::OptionFlags::NONE,
        gtk::glib::OptionArg::String,
        "Play song by YouTube ID",
        Some("ID"),
    );
    app.add_main_option(
        "play-group",
        gtk::glib::Char::from(0),
        gtk::glib::OptionFlags::NONE,
        gtk::glib::OptionArg::String,
        "Play playlist or album by ID",
        Some("ID"),
    );
    app.add_main_option(
        "title",
        gtk::glib::Char::from(0),
        gtk::glib::OptionFlags::NONE,
        gtk::glib::OptionArg::String,
        "Song or group title",
        Some("TITLE"),
    );
    app.add_main_option(
        "artist",
        gtk::glib::Char::from(0),
        gtk::glib::OptionFlags::NONE,
        gtk::glib::OptionArg::String,
        "Song artist",
        Some("ARTIST"),
    );

    let state_slot: Rc<RefCell<Option<Rc<RefCell<WindowState>>>>> = Rc::new(RefCell::new(None));
    let pending_launch = Rc::new(RefCell::new(Some(launch)));

    {
        let state_slot = state_slot.clone();
        let pending_launch = pending_launch.clone();
        app.connect_startup(move |app| {
            style::install_global_css();
            let _ = &state_slot;
            let _ = &pending_launch;

            // Global app accelerators
            let quit_action = gtk::gio::SimpleAction::new("quit", None);
            let app_q = app.clone();
            let ss_q = state_slot.clone();
            quit_action.connect_activate(move |_, _| {
                if let Some(st) = ss_q.borrow_mut().take() {
                    let mut g = st.borrow_mut();
                    g.player.cleanup();
                    if let Some(cookie) = g.inhibit_cookie.take() {
                        g.app.uninhibit(cookie);
                    }
                    let (w, h) = (g.window.width(), g.window.height());
                    if w >= MIN_WIDTH && h >= MIN_HEIGHT {
                        settings::set_window_size(w, h);
                    }
                    settings::flush();
                    cache::flush_uri_cache();
                    g.window.destroy();
                }
                app_q.quit();
            });
            app.add_action(&quit_action);
            app.set_accels_for_action("app.quit", &["<Control>q"]);

            let close_action = gtk::gio::SimpleAction::new("close-window", None);
            let ss_c = state_slot.clone();
            close_action.connect_activate(move |_, _| {
                if let Some(st) = ss_c.borrow().as_ref() {
                    let g = st.borrow();
                    let (w, h) = (g.window.width(), g.window.height());
                    if w >= MIN_WIDTH && h >= MIN_HEIGHT {
                        settings::set_window_size(w, h);
                    }
                    g.window.set_visible(false);
                }
            });
            app.add_action(&close_action);
            app.set_accels_for_action("app.close-window", &["<Control>w"]);
            app.set_accels_for_action("win.show-logs", &["<Control><Shift>l"]);
        });
    }

    {
        let state_slot = state_slot.clone();
        let pending_launch = pending_launch.clone();
        app.connect_command_line(move |app, cmdline| {
            let mut args = parse_options_dict(&cmdline.options_dict());
            if args.search.is_none() && args.play_song.is_none() && args.play_group.is_none() {
                args = parse_gio_args(&cmdline.arguments());
            }
            let has_args = args.search.is_some()
                || args.play_song.is_some()
                || args.play_group.is_some();
            if let Some(st) = state_slot.borrow().as_ref() {
                st.borrow().window.present();
                if has_args {
                    apply_launch_args(st, &args);
                }
            } else {
                if has_args {
                    *pending_launch.borrow_mut() = Some(args);
                }
                app.activate();
            }
            0.into()
        });
    }

    {
        let state_slot = state_slot.clone();
        let pending_launch = pending_launch.clone();
        app.connect_activate(move |app| {
            if let Some(st) = state_slot.borrow().as_ref() {
                st.borrow().window.present();
                return;
            }
            let st = build_main_window(app);
            *state_slot.borrow_mut() = Some(st.clone());
            st.borrow().window.present();

            if let Some(args) = pending_launch.borrow_mut().take() {
                apply_launch_args(&st, &args);
            }
            run_startup_tasks(&st);
        });
    }

    // Forward real process arguments so single-instance D-Bus activation receives CLI flags.
    app.run();
}

fn parse_options_dict(dict: &gtk::glib::VariantDict) -> LaunchArgs {
    LaunchArgs {
        search: dict.lookup::<String>("search").ok().flatten(),
        play_song: dict.lookup::<String>("play-song").ok().flatten(),
        play_group: dict.lookup::<String>("play-group").ok().flatten(),
        title: dict.lookup::<String>("title").ok().flatten(),
        artist: dict.lookup::<String>("artist").ok().flatten(),
    }
}

fn parse_gio_args(raw: &[std::ffi::OsString]) -> LaunchArgs {
    let mut out = LaunchArgs::default();
    let strs: Vec<String> = raw
        .iter()
        .skip(1)
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    let mut i = 0;
    let mut positional = Vec::new();
    while i < strs.len() {
        let s = strs[i].as_str();
        if let Some(v) = s.strip_prefix("--search=") {
            out.search = Some(v.to_string());
            i += 1;
        } else if let Some(v) = s.strip_prefix("--play-song=") {
            out.play_song = Some(v.to_string());
            i += 1;
        } else if let Some(v) = s.strip_prefix("--play-group=") {
            out.play_group = Some(v.to_string());
            i += 1;
        } else if let Some(v) = s.strip_prefix("--title=") {
            out.title = Some(v.to_string());
            i += 1;
        } else if let Some(v) = s.strip_prefix("--artist=") {
            out.artist = Some(v.to_string());
            i += 1;
        } else if matches!(s, "-s" | "--search") && i + 1 < strs.len() {
            out.search = Some(strs[i + 1].clone());
            i += 2;
        } else if s == "--play-song" && i + 1 < strs.len() {
            out.play_song = Some(strs[i + 1].clone());
            i += 2;
        } else if s == "--play-group" && i + 1 < strs.len() {
            out.play_group = Some(strs[i + 1].clone());
            i += 2;
        } else if s == "--title" && i + 1 < strs.len() {
            out.title = Some(strs[i + 1].clone());
            i += 2;
        } else if s == "--artist" && i + 1 < strs.len() {
            out.artist = Some(strs[i + 1].clone());
            i += 2;
        } else if !s.starts_with('-') {
            positional.push(s.to_string());
            i += 1;
        } else {
            i += 1;
        }
    }
    if out.search.is_none()
        && out.play_song.is_none()
        && out.play_group.is_none()
        && !positional.is_empty()
    {
        out.search = Some(positional.join(" "));
    }
    out
}

fn build_main_window(app: &adw::Application) -> Rc<RefCell<WindowState>> {
    let yt = YtClient::new();
    let (ev_tx, ev_rx) = async_channel::unbounded::<PlayerEvent>();
    let (cmd_tx, cmd_rx) = async_channel::unbounded::<PlayerCommand>();
    let player = Player::new(yt.clone(), ev_tx);

    let (init_w, init_h) = settings::window_size();
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title(DISPLAY_NAME)
        .default_width(init_w)
        .default_height(init_h)
        .width_request(MIN_WIDTH)
        .height_request(MIN_HEIGHT)
        .build();

    let state_slot: Rc<RefCell<Option<Rc<RefCell<WindowState>>>>> = Rc::new(RefCell::new(None));

    let on_action: ActionHandler = {
        let ss = state_slot.clone();
        Rc::new(move |action: UiAction| {
            if let Some(st) = ss.borrow().as_ref() {
                dispatch_action(st, action);
            }
        })
    };

    // Window actions for header menu
    {
        let logs_act = gtk::gio::SimpleAction::new("show-logs", None);
        let oa = on_action.clone();
        logs_act.connect_activate(move |_, _| oa(UiAction::ShowLogs));
        window.add_action(&logs_act);

        let about_act = gtk::gio::SimpleAction::new("show-about", None);
        let oa = on_action.clone();
        about_act.connect_activate(move |_, _| oa(UiAction::ShowAbout));
        window.add_action(&about_act);
    }

    let split_view = adw::OverlaySplitView::builder()
        .min_sidebar_width(MIN_WIDTH as f64)
        .show_sidebar(true)
        .build();

    let content_toolbar = adw::ToolbarView::builder()
        .reveal_bottom_bars(false)
        .build();
    let nav_view = adw::NavigationView::new();
    let home_page = HomePage::new(yt.clone(), on_action.clone());
    home_page.refresh_all();
    nav_view.replace(std::slice::from_ref(&home_page.nav_page));

    let player_bar = PlayerBar::new(player.clone(), yt.clone());
    content_toolbar.set_content(Some(&nav_view));
    content_toolbar.add_bottom_bar(&player_bar.widget);

    let queue_sidebar = QueueSidebar::new(on_action);
    split_view.set_content(Some(&content_toolbar));
    split_view.set_sidebar(Some(&queue_sidebar.widget));

    // Responsive breakpoint at 700px
    let bp = adw::Breakpoint::new(
        adw::BreakpointCondition::parse(SPLIT_VIEW_BREAKPOINT).expect("valid breakpoint"),
    );
    bp.add_setter(&split_view, "collapsed", Some(&true.to_value()));
    window.add_breakpoint(bp);

    // Bidirectional bindings
    split_view
        .bind_property("show-sidebar", &player_bar.queue_button, "active")
        .bidirectional()
        .sync_create()
        .build();
    split_view
        .bind_property("collapsed", &player_bar.queue_button, "visible")
        .sync_create()
        .build();
    split_view
        .bind_property("collapsed", &queue_sidebar.hide_button, "visible")
        .sync_create()
        .build();

    let sv_hide = split_view.clone();
    queue_sidebar.hide_button.connect_clicked(move |_| {
        sv_hide.set_show_sidebar(false);
    });

    window.set_content(Some(&split_view));

    // Closing hides window so playback continues in background; Ctrl+Q quits.
    let win_c = window.clone();
    window.connect_close_request(move |w| {
        let (ww, wh) = (w.width(), w.height());
        if ww >= MIN_WIDTH && wh >= MIN_HEIGHT {
            settings::set_window_size(ww, wh);
        }
        win_c.set_visible(false);
        gtk::glib::Propagation::Stop
    });

    let mpris_snapshot = Arc::new(Mutex::new(player.snapshot()));
    let state = Rc::new(RefCell::new(WindowState {
        window,
        app: app.clone(),
        player: player.clone(),
        yt,
        nav_view,
        home_page,
        player_bar,
        queue_sidebar,
        inhibit_cookie: None,
        search_cancel: None,
        mpris_snapshot: mpris_snapshot.clone(),
        mpris_conn: None,
    }));
    *state_slot.borrow_mut() = Some(state.clone());

    // Start MPRIS server via zbus on Tokio runtime
    {
        let (tx, rx) = async_channel::bounded::<Option<zbus::Connection>>(1);
        let ms = MprisState {
            snapshot: mpris_snapshot,
            cmd_tx,
        };
        priority::spawn(async move {
            let conn = mpris::start_mpris_server(ms).await;
            let _ = tx.send(conn).await;
        });
        let st_c = state.clone();
        gtk::glib::spawn_future_local(async move {
            if let Ok(Some(conn)) = rx.recv().await {
                st_c.borrow_mut().mpris_conn = Some(conn);
            }
        });
    }

    // Handle PlayerEvents on GLib main loop
    {
        let st_ev = state.clone();
        let ct = content_toolbar;
        gtk::glib::spawn_future_local(async move {
            while let Ok(ev) = ev_rx.recv().await {
                let mut notify_mpris = false;
                {
                    let mut g = st_ev.borrow_mut();
                    match ev {
                        PlayerEvent::StateChanged(s) => {
                            let paused = g.player.is_paused();
                            g.player_bar.set_state(s, paused);
                            update_suspend_inhibit(&mut g, s == PlaybackState::Playing && !paused);
                            notify_mpris = true;
                        }
                        PlayerEvent::PauseChanged(p) => {
                            g.player_bar.set_paused(p);
                            let playing = g.player.state() == PlaybackState::Playing && !p;
                            update_suspend_inhibit(&mut g, playing);
                            notify_mpris = true;
                        }
                        PlayerEvent::QueueChanged { queue, index } => {
                            ct.set_reveal_bottom_bars(!queue.songs.is_empty());
                            g.queue_sidebar.update(&queue, index);
                            g.player_bar.set_song(queue.songs.get(index).cloned());
                            notify_mpris = true;
                        }
                        PlayerEvent::ProgressChanged(f) => {
                            g.player_bar.set_progress(f);
                        }
                        PlayerEvent::BufferingChanged(f) => {
                            g.player_bar.set_buffering(f);
                        }
                        PlayerEvent::VolumeChanged(v) => {
                            g.player_bar.set_volume(v);
                            notify_mpris = true;
                        }
                        PlayerEvent::ModeChanged(m) => {
                            g.player_bar.set_mode(m);
                            notify_mpris = true;
                        }
                        PlayerEvent::RecentsChanged => {
                            g.home_page.refresh_recents();
                        }
                        PlayerEvent::RadioChipsChanged(_) => {}
                        PlayerEvent::RaiseRequested => {
                            g.window.present();
                        }
                        PlayerEvent::Toast(msg) => {
                            g.home_page.show_toast(&msg);
                        }
                    }

                    // Sync snapshot for MPRIS
                    if let Ok(mut snap) = g.mpris_snapshot.lock() {
                        *snap = g.player.snapshot();
                    }
                    if notify_mpris
                        && let Some(conn) = g.mpris_conn.clone()
                    {
                        priority::spawn(async move {
                            mpris::emit_player_properties_changed(&conn).await;
                        });
                    }
                }
            }
        });
    }

    // Handle MPRIS PlayerCommands on GLib main loop
    {
        let st_cmd = state.clone();
        gtk::glib::spawn_future_local(async move {
            while let Ok(cmd) = cmd_rx.recv().await {
                let g = st_cmd.borrow();
                match cmd {
                    PlayerCommand::Play => g.player.set_pause(false),
                    PlayerCommand::Pause => g.player.set_pause(true),
                    PlayerCommand::PlayPause => g.player.toggle_pause(),
                    PlayerCommand::Stop => g.player.stop(),
                    PlayerCommand::Next => g.player.next(true),
                    PlayerCommand::Previous => g.player.previous(),
                    PlayerCommand::SeekRelative(off) => g.player.seek_relative_us(off),
                    PlayerCommand::SetPosition(pos) => g.player.set_position_us(pos),
                    PlayerCommand::SetVolume(vol) => g.player.set_volume(vol),
                    PlayerCommand::Raise => g.window.present(),
                }
            }
        });
    }

    state
}

fn update_suspend_inhibit(g: &mut WindowState, should_inhibit: bool) {
    if should_inhibit && g.inhibit_cookie.is_none() {
        let cookie = g.app.inhibit(
            Some(&g.window),
            gtk::ApplicationInhibitFlags::SUSPEND,
            Some("Playing"),
        );
        if cookie != 0 {
            g.inhibit_cookie = Some(cookie);
        }
    } else if !should_inhibit
        && let Some(cookie) = g.inhibit_cookie.take()
    {
        g.app.uninhibit(cookie);
    }
}

fn run_startup_tasks(state: &Rc<RefCell<WindowState>>) {
    let yt = state.borrow().yt.clone();

    // Clean stale download lock files
    downloads::cleanup_stale_locks();

    // Home feeds (async, updates UI immediately when ready)
    {
        let (tx, rx) = async_channel::bounded(1);
        let yt_f = yt.clone();
        priority::spawn(async move {
            let res = yt_f.home_feeds().await;
            let _ = tx.send(res).await;
        });
        let st = state.clone();
        gtk::glib::spawn_future_local(async move {
            if let Ok(Ok(sections)) = rx.recv().await {
                st.borrow().home_page.set_home_feeds(sections);
            }
        });
    }

    // Recommendations + External playlists + optional YouTube account sync
    {
        let (tx, rx) = async_channel::bounded(1);
        let yt_b = yt;
        priority::spawn(async move {
            let cancel = CancellationToken::new();
            if let Ok(recs) = yt_b.recommendations().await
                && !recs.is_empty()
            {
                recommendations::write(&recs);
            }
            playlists::update_external(&yt_b, &cancel).await;
            if settings::auto_sync_playlists() && yt_b.is_authenticated().await {
                let _ = playlists::sync_playlists(&yt_b, &cancel).await;
            }
            let _ = tx.send(()).await;
        });
        let st = state.clone();
        gtk::glib::spawn_future_local(async move {
            let _ = rx.recv().await;
            let g = st.borrow();
            g.home_page.refresh_playlists();
            g.home_page.refresh_external();
            g.home_page.refresh_recommendations();
            g.player_bar.refresh_like_status();
        });
    }

    // Mandatory downloads sync on startup
    if settings::auto_sync_downloads() {
        sync_missing_downloads(state, false);
    }
}

fn sync_missing_downloads(state: &Rc<RefCell<WindowState>>, show_toast: bool) {
    let missing = downloads::missing_mandatory_songs();
    if missing.is_empty() {
        if show_toast {
            state
                .borrow()
                .home_page
                .show_toast("All mandatory tracks are downloaded");
        }
        return;
    }
    if show_toast {
        state.borrow().home_page.show_toast(&format!(
            "Downloading {} missing track(s)...",
            missing.len()
        ));
    }
    let (tx, rx) = async_channel::bounded(1);
    priority::spawn(async move {
        let cancel = CancellationToken::new();
        let res = downloads::download_songs(missing, cancel).await;
        let _ = tx.send(res).await;
    });
    let st = state.clone();
    gtk::glib::spawn_future_local(async move {
        if let Ok((ok, fail)) = rx.recv().await {
            let g = st.borrow();
            g.home_page.refresh_downloads();
            g.queue_sidebar.force_refresh();
            if fail > 0 {
                dialogs::show_message_dialog(
                    &g.window,
                    "Download Failed",
                    &format!("{fail} song(s) could not be downloaded ({ok} succeeded)"),
                );
            }
        }
    });
}

fn apply_launch_args(state: &Rc<RefCell<WindowState>>, args: &LaunchArgs) {
    if let Some(ref q) = args.search {
        dispatch_action(state, UiAction::Search(q.clone(), None));
    } else if let Some(ref vid) = args.play_song {
        if let Some(ref title) = args.title {
            let song = Arc::new(Song {
                title: title.clone(),
                author: Artist::new(args.artist.clone().unwrap_or_default(), ""),
                yt_id: vid.clone(),
                ..Default::default()
            });
            state.borrow().player.play(song.clone(), Group::single_song(song), 0);
        } else {
            let (tx, rx) = async_channel::bounded(1);
            let yt = state.borrow().yt.clone();
            let id = vid.clone();
            priority::spawn(async move {
                let s = yt.get_song(&id).await.unwrap_or_else(|| Arc::new(Song::from_id(id)));
                let _ = tx.send(s).await;
            });
            let st = state.clone();
            gtk::glib::spawn_future_local(async move {
                if let Ok(s) = rx.recv().await {
                    st.borrow().player.play(s.clone(), Group::single_song(s), 0);
                }
            });
        }
    } else if let Some(ref gid) = args.play_group {
        let (tx, rx) = async_channel::bounded(1);
        let yt = state.borrow().yt.clone();
        let id = gid.clone();
        priority::spawn(async move {
            let res = yt.album_or_playlist(&id).await;
            let _ = tx.send(res).await;
        });
        let st = state.clone();
        gtk::glib::spawn_future_local(async move {
            if let Ok(Ok(grp)) = rx.recv().await
                && let Some(first) = grp.songs.first().cloned()
            {
                st.borrow().player.play(first, grp, 0);
            }
        });
    }
}

fn dispatch_action(state: &Rc<RefCell<WindowState>>, action: UiAction) {
    let on_action: ActionHandler = {
        let st = state.clone();
        Rc::new(move |a| dispatch_action(&st, a))
    };

    match action {
        UiAction::Play(song, group) => {
            state.borrow().player.play(song, group, 0);
        }
        UiAction::QueueSongs(songs) => {
            state.borrow().player.add_to_queue(songs);
        }
        UiAction::StartRadio { song, group, artist } => {
            state
                .borrow()
                .player
                .start_radio(song, group, artist, false);
        }
        UiAction::AddToPlaylists(grp) => {
            let (win, yt, hp) = {
                let g = state.borrow();
                (g.window.clone(), g.yt.clone(), g.home_page.clone())
            };
            dialogs::show_add_to_playlists_dialog(&win, grp, yt, move || {
                hp.refresh_playlists();
            });
        }
        UiAction::ViewArtist(artist) => {
            if artist.yt_id.is_empty() {
                return;
            }
            let (nav, yt, cancel) = {
                let mut g = state.borrow_mut();
                if let Some(c) = g.search_cancel.take() {
                    c.cancel();
                }
                let c = CancellationToken::new();
                g.search_cancel = Some(c.clone());
                let loading = build_loading_page(&on_action, &artist.name);
                g.nav_view.push(&loading);
                (g.nav_view.clone(), g.yt.clone(), c)
            };

            let (tx, rx) = async_channel::bounded(1);
            let bid = artist.yt_id.clone();
            priority::spawn(async move {
                let _prio = UserPriorityGuard::acquire();
                let res = yt.artist_page(&bid).await;
                if !cancel.is_cancelled() {
                    let _ = tx.send(res).await;
                }
            });

            let yt_p = state.borrow().yt.clone();
            let oa = on_action;
            gtk::glib::spawn_future_local(async move {
                let Ok(res) = rx.recv().await else {
                    return;
                };
                nav.pop();
                match res {
                    Ok(results) if !results.is_empty() => {
                        let artist_name = artist.name.clone();
                        let page = build_results_page(
                            &artist_name,
                            results,
                            None,
                            Some(artist),
                            None,
                            yt_p,
                            oa,
                        );
                        nav.push(&page);
                    }
                    Ok(_) => {
                        nav.push(&build_status_page(
                            &oa,
                            "Empty Artist Page",
                            "No content found from this artist",
                            "dialog-information-symbolic",
                        ));
                    }
                    Err(_) => {
                        nav.push(&build_status_page(
                            &oa,
                            "Failed to Load Artist Page",
                            "Check your internet connection and try again",
                            "dialog-error-symbolic",
                        ));
                    }
                }
            });
        }
        UiAction::Search(query, filter) => {
            let trimmed = query.trim().to_string();
            if trimmed.is_empty() {
                return;
            }
            let (nav, yt, cancel) = {
                let mut g = state.borrow_mut();
                if let Some(c) = g.search_cancel.take() {
                    c.cancel();
                }
                let c = CancellationToken::new();
                g.search_cancel = Some(c.clone());
                let loading = build_loading_page(&on_action, "Searching...");
                g.nav_view.push(&loading);
                (g.nav_view.clone(), g.yt.clone(), c)
            };

            let (tx, rx) = async_channel::bounded(1);
            let q_bg = trimmed.clone();
            let f_bg = filter.clone();
            priority::spawn(async move {
                let _prio = UserPriorityGuard::acquire();
                let res = yt.search(&q_bg, f_bg.as_deref()).await;
                if !cancel.is_cancelled() {
                    let _ = tx.send(res).await;
                }
            });

            let yt_p = state.borrow().yt.clone();
            let oa = on_action;
            gtk::glib::spawn_future_local(async move {
                let Ok(res) = rx.recv().await else {
                    return;
                };
                nav.pop();
                match res {
                    Ok(results) if !results.is_empty() => {
                        let page = build_results_page(
                            "Search Results",
                            results,
                            Some(trimmed),
                            None,
                            filter,
                            yt_p,
                            oa,
                        );
                        nav.push(&page);
                    }
                    Ok(_) => {
                        nav.push(&build_status_page(
                            &oa,
                            "No Results",
                            "Try searching for something else",
                            "dialog-information-symbolic",
                        ));
                    }
                    Err(_) => {
                        nav.push(&build_status_page(
                            &oa,
                            "Failed to Search",
                            "Check your internet connection and try again",
                            "dialog-error-symbolic",
                        ));
                    }
                }
            });
        }
        UiAction::DownloadSongs(songs) => {
            if songs.is_empty() {
                return;
            }
            state.borrow().home_page.show_toast("Starting download...");
            let (tx, rx) = async_channel::bounded(1);
            priority::spawn(async move {
                let cancel = CancellationToken::new();
                let res = downloads::download_songs(songs, cancel).await;
                let _ = tx.send(res).await;
            });
            let st = state.clone();
            gtk::glib::spawn_future_local(async move {
                if let Ok((ok, fail)) = rx.recv().await {
                    let g = st.borrow();
                    g.home_page.refresh_downloads();
                    g.queue_sidebar.force_refresh();
                    if fail > 0 {
                        dialogs::show_message_dialog(
                            &g.window,
                            "Download Failed",
                            &format!("{fail} song(s) could not be downloaded ({ok} succeeded)"),
                        );
                    } else if ok > 0 {
                        g.home_page.show_toast(&format!("Downloaded {ok} song(s)"));
                    }
                }
            });
        }
        UiAction::UndownloadSong(song) => {
            downloads::remove(&song.yt_id);
            let g = state.borrow();
            g.home_page.refresh_downloads();
            g.queue_sidebar.force_refresh();
        }
        UiAction::UnqueueSong(yt_id) => {
            state.borrow().player.remove_from_queue(&yt_id);
        }
        UiAction::MoveQueueSong(from, to) => {
            state.borrow().player.move_song(from, to);
        }
        UiAction::ShuffleQueue => {
            state.borrow().player.shuffle();
        }
        UiAction::ClearQueue => {
            state.borrow().player.stop();
        }
        UiAction::ShowLyrics => {
            let (win, yt, song) = {
                let g = state.borrow();
                (g.window.clone(), g.yt.clone(), g.player.current_song())
            };
            if let Some(s) = song {
                dialogs::show_lyrics_dialog(&win, s, yt);
            }
        }
        UiAction::ImportGroup(prefill) => {
            let (win, yt, hp) = {
                let g = state.borrow();
                (g.window.clone(), g.yt.clone(), g.home_page.clone())
            };
            dialogs::show_import_dialog(&win, prefill, yt, move || {
                hp.refresh_playlists();
                hp.refresh_external();
            });
        }
        UiAction::RenamePlaylist(name) => {
            let (win, hp) = {
                let g = state.borrow();
                (g.window.clone(), g.home_page.clone())
            };
            dialogs::show_rename_dialog(&win, name.clone(), move |new_name| {
                playlists::rename_local(&name, &new_name);
                hp.refresh_playlists();
            });
        }
        UiAction::DeleteLocalPlaylist(name) => {
            if let Some(removed) = playlists::delete_local(&name) {
                let yt = state.borrow().yt.clone();
                let hp = state.borrow().home_page.clone();
                hp.refresh_playlists();
                let removed_for_undo = removed.clone();
                let hp_undo = hp.clone();
                let remote_id = removed.yt_id;
                hp.show_undo_toast(&format!("Deleted playlist \"{}\"", name), move || {
                    playlists::restore_local(removed_for_undo);
                    hp_undo.refresh_playlists();
                    let _ = (&yt, &remote_id);
                });
            }
        }
        UiAction::DeleteExternalPlaylist(name) => {
            if let Some(removed) = playlists::delete_external(&name) {
                let hp = state.borrow().home_page.clone();
                hp.refresh_external();
                let hp_undo = hp.clone();
                hp.show_undo_toast(&format!("Deleted playlist \"{}\"", name), move || {
                    playlists::restore_external(removed);
                    hp_undo.refresh_external();
                });
            }
        }
        UiAction::RemoveSongFromPlaylist { playlist, yt_id } => {
            let remote_id = playlists::remove_song(&playlist, &yt_id);
            state.borrow().home_page.refresh_playlists();
            if let Some(pid) = remote_id {
                let yt = state.borrow().yt.clone();
                priority::spawn(async move {
                    if yt.is_authenticated().await {
                        let _ = yt.remove_songs_from_user_playlist(&pid, &[yt_id]).await;
                    }
                });
            }
        }
        UiAction::MoveSongInPlaylist { playlist, from, to } => {
            playlists::move_song(&playlist, from, to);
            state.borrow().home_page.refresh_playlists();
        }
        UiAction::ToggleFavoritePlaylist(title) => {
            playlists::toggle_favorite(&title);
            state.borrow().home_page.refresh_playlists();
        }
        UiAction::RefreshLibrary => {
            state.borrow().home_page.refresh_all();
        }
        UiAction::ClearRecents => {
            crate::library::recents::clear();
            state.borrow().home_page.refresh_recents();
        }
        UiAction::SyncDownloads => {
            sync_missing_downloads(state, true);
        }
        UiAction::ShowAccount => {
            let (win, yt, hp, pb) = {
                let g = state.borrow();
                (
                    g.window.clone(),
                    g.yt.clone(),
                    g.home_page.clone(),
                    g.player_bar.clone(),
                )
            };
            dialogs::show_account_dialog(&win, yt, move || {
                hp.refresh_playlists();
                pb.refresh_like_status();
            });
        }
        UiAction::ShowSettings => {
            let win = state.borrow().window.clone();
            dialogs::show_settings_dialog(&win);
        }
        UiAction::ShowLogs => {
            let win = state.borrow().window.clone();
            dialogs::show_log_dialog(&win);
        }
        UiAction::ShowAbout => {
            let win = state.borrow().window.clone();
            dialogs::show_about_dialog(&win);
        }
    }
}
