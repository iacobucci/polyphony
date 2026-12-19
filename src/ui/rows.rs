use crate::library::downloads;
use crate::models::{Artist, Group, Song};
use crate::priority;
use crate::ui::{ActionHandler, UiAction, escape_markup};
use crate::yt::YtClient;
use adw::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SongRowKind {
    Standard,
    Queue { index: usize, is_current: bool },
    EditablePlaylist,
}

pub fn build_artist_row(artist: Artist, on_action: ActionHandler) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(escape_markup(&artist.name))
        .activatable(true)
        .tooltip_text("View Artist")
        .build();
    let icon = gtk::Button::builder()
        .icon_name("go-next-symbolic")
        .valign(gtk::Align::Center)
        .build();
    icon.add_css_class("flat");
    let a_btn = artist.clone();
    let act_btn = on_action.clone();
    icon.connect_clicked(move |_| act_btn(UiAction::ViewArtist(a_btn.clone())));
    row.add_suffix(&icon);
    row.connect_activated(move |_| on_action(UiAction::ViewArtist(artist.clone())));
    row
}

pub fn build_song_row(
    song: Arc<Song>,
    context_group: Group,
    kind: SongRowKind,
    playlist_name: Option<String>,
    on_action: ActionHandler,
) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(escape_markup(&song.title))
        .subtitle(escape_markup(&song.subtitle()))
        .activatable(true)
        .tooltip_text("Play")
        .build();

    if let SongRowKind::Queue { is_current: true, .. } = kind {
        row.add_css_class("accent");
    }

    // Drag handle for queue & editable playlists
    if matches!(kind, SongRowKind::Queue { .. } | SongRowKind::EditablePlaylist) {
        let handle = gtk::Image::from_icon_name("list-drag-handle-symbolic");
        handle.add_css_class("dimmed");
        row.add_prefix(&handle);
    }

    // Download status suffix
    if downloads::is_being_downloaded(&song.yt_id) {
        let sp = adw::Spinner::new();
        sp.set_valign(gtk::Align::Center);
        sp.set_tooltip_text(Some("Downloading..."));
        row.add_suffix(&sp);
    } else if downloads::is_downloaded(&song.yt_id) {
        let dl_icon = gtk::Image::from_icon_name("folder-download-symbolic");
        dl_icon.set_valign(gtk::Align::Center);
        dl_icon.set_tooltip_text(Some("Downloaded"));
        dl_icon.add_css_class("dim-label");
        row.add_suffix(&dl_icon);
    }

    // More popover menu
    let menu_btn = gtk::MenuButton::builder()
        .icon_name("view-more-symbolic")
        .valign(gtk::Align::Center)
        .tooltip_text("More")
        .build();
    menu_btn.add_css_class("flat");

    let menu = gtk::gio::Menu::new();
    let group_actions = gtk::gio::SimpleActionGroup::new();

    // Queue action (omitted for queue rows)
    if !matches!(kind, SongRowKind::Queue { .. }) {
        menu.append(Some("Add to Queue"), Some("row.queue"));
        let act = gtk::gio::SimpleAction::new("queue", None);
        let s = song.clone();
        let oa = on_action.clone();
        act.connect_activate(move |_, _| oa(UiAction::QueueSongs(vec![s.clone()])));
        group_actions.add_action(&act);
    }

    // Start Radio
    menu.append(Some("Start Radio"), Some("row.radio"));
    {
        let act = gtk::gio::SimpleAction::new("radio", None);
        let s = song.clone();
        let oa = on_action.clone();
        act.connect_activate(move |_, _| {
            oa(UiAction::StartRadio {
                song: Some(s.clone()),
                group: None,
                artist: None,
            })
        });
        group_actions.add_action(&act);
    }

    // Add to...
    menu.append(Some("Add to..."), Some("row.add"));
    {
        let act = gtk::gio::SimpleAction::new("add", None);
        let s = song.clone();
        let oa = on_action.clone();
        act.connect_activate(move |_, _| oa(UiAction::AddToPlaylists(Group::single_song(s.clone()))));
        group_actions.add_action(&act);
    }

    // View Artist
    if !song.author.yt_id.is_empty() {
        menu.append(Some("View Artist"), Some("row.artist"));
        let act = gtk::gio::SimpleAction::new("artist", None);
        let a = song.author.clone();
        let oa = on_action.clone();
        act.connect_activate(move |_, _| oa(UiAction::ViewArtist(a.clone())));
        group_actions.add_action(&act);
    }

    // Download / Remove From Downloads
    if downloads::is_downloaded(&song.yt_id) {
        menu.append(Some("Remove From Downloads"), Some("row.undownload"));
        let act = gtk::gio::SimpleAction::new("undownload", None);
        let s = song.clone();
        let oa = on_action.clone();
        act.connect_activate(move |_, _| oa(UiAction::UndownloadSong(s.clone())));
        group_actions.add_action(&act);
    } else if !downloads::is_being_downloaded(&song.yt_id) {
        menu.append(Some("Download"), Some("row.download"));
        let act = gtk::gio::SimpleAction::new("download", None);
        let s = song.clone();
        let oa = on_action.clone();
        act.connect_activate(move |_, _| oa(UiAction::DownloadSongs(vec![s.clone()])));
        group_actions.add_action(&act);
    }

    // Queue removal / playlist removal
    match kind {
        SongRowKind::Queue { .. } => {
            menu.append(Some("Remove From Queue"), Some("row.remove-queue"));
            let act = gtk::gio::SimpleAction::new("remove-queue", None);
            let id = song.yt_id.clone();
            let oa = on_action.clone();
            act.connect_activate(move |_, _| oa(UiAction::UnqueueSong(id.clone())));
            group_actions.add_action(&act);
        }
        SongRowKind::EditablePlaylist => {
            if let Some(pl_name) = playlist_name.clone() {
                menu.append(Some("Remove From Playlist"), Some("row.remove-pl"));
                let act = gtk::gio::SimpleAction::new("remove-pl", None);
                let id = song.yt_id.clone();
                let oa = on_action.clone();
                act.connect_activate(move |_, _| {
                    oa(UiAction::RemoveSongFromPlaylist {
                        playlist: pl_name.clone(),
                        yt_id: id.clone(),
                    })
                });
                group_actions.add_action(&act);
            }
        }
        SongRowKind::Standard => {}
    }

    menu_btn.insert_action_group("row", Some(&group_actions));
    menu_btn.set_menu_model(Some(&menu));
    row.add_suffix(&menu_btn);

    let play_song = song.clone();
    let play_group = context_group;
    let play_action = on_action.clone();
    row.connect_activated(move |_| {
        play_action(UiAction::Play(play_song.clone(), play_group.clone()));
    });

    // Drag-and-drop reordering for Queue rows
    if let SongRowKind::Queue { index, .. } = kind {
        let drag_source = gtk::DragSource::new();
        drag_source.set_actions(gtk::gdk::DragAction::MOVE);
        drag_source.connect_prepare(move |_, _, _| {
            let val = format!("queue:{index}").to_value();
            Some(gtk::gdk::ContentProvider::for_value(&val))
        });
        row.add_controller(drag_source);

        let drop_target = gtk::DropTarget::new(gtk::glib::Type::STRING, gtk::gdk::DragAction::MOVE);
        let oa = on_action;
        drop_target.connect_drop(move |_, val, _, _| {
            if let Ok(s) = val.get::<String>()
                && let Some(rest) = s.strip_prefix("queue:")
                && let Ok(from_idx) = rest.parse::<usize>()
                && from_idx != index
            {
                oa(UiAction::MoveQueueSong(from_idx, index));
                return true;
            }
            false
        });
        row.add_controller(drop_target);
    } else if let SongRowKind::EditablePlaylist = kind
        && let Some(pl_name) = playlist_name
    {
        let idx = row.index();
        let _ = idx;
        // Row index is resolved dynamically at drag/drop time via widget.index()
        let pl_for_drag = pl_name.clone();
        let drag_source = gtk::DragSource::new();
        drag_source.set_actions(gtk::gdk::DragAction::MOVE);
        let row_weak = row.downgrade();
        drag_source.connect_prepare(move |_, _, _| {
            let r = row_weak.upgrade()?;
            let val = format!("pl:{pl_for_drag}:{}", r.index()).to_value();
            Some(gtk::gdk::ContentProvider::for_value(&val))
        });
        row.add_controller(drag_source);

        let drop_target = gtk::DropTarget::new(gtk::glib::Type::STRING, gtk::gdk::DragAction::MOVE);
        let row_weak = row.downgrade();
        let oa = on_action;
        drop_target.connect_drop(move |_, val, _, _| {
            let Some(r) = row_weak.upgrade() else {
                return false;
            };
            if let Ok(s) = val.get::<String>()
                && let Some(rest) = s.strip_prefix("pl:")
                && let Some((src_pl, idx_str)) = rest.rsplit_once(':')
                && src_pl == pl_name
                && let Ok(from_idx) = idx_str.parse::<usize>()
            {
                let to_idx = r.index();
                if to_idx >= 0 && from_idx != to_idx as usize {
                    oa(UiAction::MoveSongInPlaylist {
                        playlist: pl_name.clone(),
                        from: from_idx,
                        to: to_idx as usize,
                    });
                    return true;
                }
            }
            false
        });
        row.add_controller(drop_target);
    }

    row
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GroupRowKind {
    Standard,
    EditableLocal,
    SynchronizedExternal,
    Importable,
}

pub fn build_group_row(
    group: Group,
    kind: GroupRowKind,
    yt: YtClient,
    on_action: ActionHandler,
) -> adw::ExpanderRow {
    let row = adw::ExpanderRow::builder()
        .title(escape_markup(&group.title))
        .subtitle(escape_markup(&group.subtitle()))
        .build();

    // Favorite toggle for local playlists
    if kind == GroupRowKind::EditableLocal {
        let fav_btn = gtk::Button::builder()
            .icon_name(if group.is_favorite {
                "starred-symbolic"
            } else {
                "non-starred-symbolic"
            })
            .valign(gtk::Align::Center)
            .tooltip_text("Favorite")
            .build();
        fav_btn.add_css_class("flat");
        if group.is_favorite {
            fav_btn.add_css_class("accent");
        }
        let title = group.title.clone();
        let oa = on_action.clone();
        fav_btn.connect_clicked(move |_| oa(UiAction::ToggleFavoritePlaylist(title.clone())));
        row.add_suffix(&fav_btn);
    }

    // Popover menu (Start Radio wired on ALL subclasses — fixes Python bug!)
    let menu_btn = gtk::MenuButton::builder()
        .icon_name("view-more-symbolic")
        .valign(gtk::Align::Center)
        .tooltip_text("More")
        .build();
    menu_btn.add_css_class("flat");

    let menu = gtk::gio::Menu::new();
    let actions = gtk::gio::SimpleActionGroup::new();

    menu.append(Some("Add to Queue"), Some("grp.queue"));
    {
        let a = gtk::gio::SimpleAction::new("queue", None);
        let g = group.clone();
        let oa = on_action.clone();
        a.connect_activate(move |_, _| oa(UiAction::QueueSongs(g.songs.clone())));
        actions.add_action(&a);
    }

    menu.append(Some("Start Radio"), Some("grp.radio"));
    {
        let a = gtk::gio::SimpleAction::new("radio", None);
        let g = group.clone();
        let oa = on_action.clone();
        a.connect_activate(move |_, _| {
            oa(UiAction::StartRadio {
                song: None,
                group: Some(g.clone()),
                artist: None,
            })
        });
        actions.add_action(&a);
    }

    menu.append(Some("Add to..."), Some("grp.add"));
    {
        let a = gtk::gio::SimpleAction::new("add", None);
        let g = group.clone();
        let oa = on_action.clone();
        a.connect_activate(move |_, _| oa(UiAction::AddToPlaylists(g.clone())));
        actions.add_action(&a);
    }

    if !group.author.yt_id.is_empty()
        && !matches!(kind, GroupRowKind::EditableLocal | GroupRowKind::SynchronizedExternal)
    {
        menu.append(Some("View Artist"), Some("grp.artist"));
        let a = gtk::gio::SimpleAction::new("artist", None);
        let art = group.author.clone();
        let oa = on_action.clone();
        a.connect_activate(move |_, _| oa(UiAction::ViewArtist(art.clone())));
        actions.add_action(&a);
    }

    if !group.songs.is_empty() {
        menu.append(Some("Download"), Some("grp.download"));
        let a = gtk::gio::SimpleAction::new("download", None);
        let songs = group.songs.clone();
        let oa = on_action.clone();
        a.connect_activate(move |_, _| oa(UiAction::DownloadSongs(songs.clone())));
        actions.add_action(&a);
    }

    match kind {
        GroupRowKind::EditableLocal => {
            menu.append(Some("Rename..."), Some("grp.rename"));
            let ra = gtk::gio::SimpleAction::new("rename", None);
            let t = group.title.clone();
            let oa = on_action.clone();
            ra.connect_activate(move |_, _| oa(UiAction::RenamePlaylist(t.clone())));
            actions.add_action(&ra);

            menu.append(Some("Delete"), Some("grp.delete"));
            let da = gtk::gio::SimpleAction::new("delete", None);
            let t = group.title.clone();
            let oa = on_action.clone();
            da.connect_activate(move |_, _| oa(UiAction::DeleteLocalPlaylist(t.clone())));
            actions.add_action(&da);
        }
        GroupRowKind::SynchronizedExternal => {
            menu.append(Some("Delete"), Some("grp.delete"));
            let da = gtk::gio::SimpleAction::new("delete", None);
            let t = group.title.clone();
            let oa = on_action.clone();
            da.connect_activate(move |_, _| oa(UiAction::DeleteExternalPlaylist(t.clone())));
            actions.add_action(&da);
        }
        GroupRowKind::Importable => {
            menu.append(Some("Import..."), Some("grp.import"));
            let ia = gtk::gio::SimpleAction::new("import", None);
            let g = group.clone();
            let oa = on_action.clone();
            ia.connect_activate(move |_, _| oa(UiAction::ImportGroup(g.clone())));
            actions.add_action(&ia);
        }
        GroupRowKind::Standard => {}
    }

    menu_btn.insert_action_group("grp", Some(&actions));
    menu_btn.set_menu_model(Some(&menu));
    row.add_suffix(&menu_btn);

    // Lazy populate child rows only when expanded
    let populated = Rc::new(RefCell::new(false));
    let grp_state = Rc::new(RefCell::new(group));
    let song_kind = if kind == GroupRowKind::EditableLocal {
        SongRowKind::EditablePlaylist
    } else {
        SongRowKind::Standard
    };

    let row_weak = row.downgrade();
    row.connect_expanded_notify(move |exp| {
        if !exp.is_expanded() || *populated.borrow() {
            return;
        }
        let g = grp_state.borrow().clone();
        if !g.songs.is_empty() {
            *populated.borrow_mut() = true;
            let pl_name = if kind == GroupRowKind::EditableLocal {
                Some(g.title.clone())
            } else {
                None
            };
            for s in &g.songs {
                exp.add_row(&build_song_row(
                    s.clone(),
                    g.clone(),
                    song_kind,
                    pl_name.clone(),
                    on_action.clone(),
                ));
            }
            return;
        }
        if g.yt_id.is_empty() {
            return;
        }
        *populated.borrow_mut() = true;
        let loading = adw::ActionRow::builder().title("Loading tracks...").build();
        let sp = adw::Spinner::new();
        sp.set_valign(gtk::Align::Center);
        loading.add_prefix(&sp);
        exp.add_row(&loading);

        let (tx, rx) = async_channel::bounded(1);
        let yt = yt.clone();
        let id = g.yt_id.clone();
        priority::spawn(async move {
            let res = yt.album_or_playlist(&id).await;
            let _ = tx.send(res).await;
        });

        let row_weak = row_weak.clone();
        let grp_state = grp_state.clone();
        let oa = on_action.clone();
        gtk::glib::spawn_future_local(async move {
            let Ok(res) = rx.recv().await else {
                return;
            };
            let Some(exp_row) = row_weak.upgrade() else {
                return;
            };
            exp_row.remove(&loading);
            if let Ok(loaded) = res {
                grp_state.borrow_mut().songs = loaded.songs.clone();
                if !loaded.songs.is_empty() {
                    exp_row.set_subtitle(&escape_markup(&grp_state.borrow().subtitle()));
                    let ctx = grp_state.borrow().clone();
                    for s in &loaded.songs {
                        exp_row.add_row(&build_song_row(
                            s.clone(),
                            ctx.clone(),
                            song_kind,
                            None,
                            oa.clone(),
                        ));
                    }
                } else {
                    exp_row.add_row(&adw::ActionRow::builder().title("No tracks found").build());
                }
            } else {
                exp_row.add_row(&adw::ActionRow::builder().title("Failed to load tracks").build());
            }
        });
    });

    row
}
