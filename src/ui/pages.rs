use crate::library::{downloads, playlists, recents, recommendations};
use crate::models::{Artist, Group, HomeFeedSection, SearchItem, SearchResults};
use crate::storage::downloads_dir;
use crate::ui::rows::{GroupRowKind, SongRowKind, build_artist_row, build_group_row, build_song_row};
use crate::ui::{ActionHandler, UiAction};
use crate::yt::YtClient;
use adw::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

fn build_header_bar(
    on_action: &ActionHandler,
    extra_end: Option<&gtk::Widget>,
) -> adw::HeaderBar {
    let header = adw::HeaderBar::new();

    let menu_btn = gtk::MenuButton::builder()
        .icon_name("help-about-symbolic")
        .tooltip_text("Info & Logs")
        .build();
    let menu = gtk::gio::Menu::new();
    menu.append(Some("Logs"), Some("win.show-logs"));
    menu.append(Some("About Polyphony"), Some("win.show-about"));
    menu.append(Some("Quit"), Some("app.quit"));
    menu_btn.set_menu_model(Some(&menu));
    header.pack_end(&menu_btn);

    let settings_btn = gtk::Button::builder()
        .icon_name("emblem-system-symbolic")
        .tooltip_text("Settings & Cache")
        .build();
    let oa = on_action.clone();
    settings_btn.connect_clicked(move |_| oa(UiAction::ShowSettings));
    header.pack_end(&settings_btn);

    let account_btn = gtk::Button::builder()
        .icon_name("avatar-default-symbolic")
        .tooltip_text("YouTube Account & Sync")
        .build();
    let oa = on_action.clone();
    account_btn.connect_clicked(move |_| oa(UiAction::ShowAccount));
    header.pack_end(&account_btn);

    if let Some(w) = extra_end {
        header.pack_end(w);
    }

    header
}

fn clear_group_rows(group: &adw::PreferencesGroup, tracked: &mut Vec<gtk::Widget>) {
    for w in tracked.drain(..) {
        group.remove(&w);
    }
}

fn open_uri(uri: &str) {
    let _ = gtk::gio::AppInfo::launch_default_for_uri(uri, gtk::gio::AppLaunchContext::NONE);
}

fn make_play_all_button(group: Group, on_action: ActionHandler) -> gtk::Button {
    let btn = gtk::Button::builder()
        .icon_name("media-playback-start-symbolic")
        .tooltip_text("Play All")
        .valign(gtk::Align::Center)
        .build();
    btn.add_css_class("flat");
    btn.connect_clicked(move |_| {
        if let Some(first) = group.songs.first().cloned() {
            on_action(UiAction::Play(first, group.clone()));
        }
    });
    btn
}

// Helper function in storage module wasn't added for playlists dir URI; keep local.
mod storage_ext {
    pub fn playlists_dir_uri() -> String {
        format!("file://{}", crate::storage::config_dir().to_string_lossy())
    }
}

#[derive(Clone)]
pub struct HomePage {
    pub nav_page: adw::NavigationPage,
    toast_overlay: adw::ToastOverlay,
    playlists_group: adw::PreferencesGroup,
    playlists_rows: Rc<RefCell<Vec<gtk::Widget>>>,
    empty_playlists_group: adw::PreferencesGroup,
    sync_group: adw::PreferencesGroup,
    sync_rows: Rc<RefCell<Vec<gtk::Widget>>>,
    feeds_box: gtk::Box,
    rec_group: adw::PreferencesGroup,
    rec_rows: Rc<RefCell<Vec<gtk::Widget>>>,
    recents_group: adw::PreferencesGroup,
    recents_rows: Rc<RefCell<Vec<gtk::Widget>>>,
    downloads_group: adw::PreferencesGroup,
    downloads_rows: Rc<RefCell<Vec<gtk::Widget>>>,
    yt: YtClient,
    on_action: ActionHandler,
}

impl HomePage {
    pub fn new(yt: YtClient, on_action: ActionHandler) -> Self {
        let toast_overlay = adw::ToastOverlay::new();
        let toolbar = adw::ToolbarView::builder()
            .top_bar_style(adw::ToolbarStyle::Raised)
            .bottom_bar_style(adw::ToolbarStyle::Raised)
            .build();

        let header = build_header_bar(&on_action, None);
        toolbar.add_top_bar(&header);

        let search_bar = crate::ui::search_bar::SearchBar::new(yt.clone(), on_action.clone());
        toolbar.add_top_bar(&search_bar.widget);

        let pref_page = adw::PreferencesPage::new();

        // 1. Your Playlists
        let playlists_group = adw::PreferencesGroup::builder()
            .title("Your Playlists")
            .margin_start(12)
            .margin_end(12)
            .visible(false)
            .build();
        let pl_folder = gtk::Button::builder()
            .icon_name("folder-symbolic")
            .tooltip_text("Playlists Directory")
            .valign(gtk::Align::Center)
            .build();
        pl_folder.add_css_class("flat");
        pl_folder.connect_clicked(|_| open_uri(&storage_ext::playlists_dir_uri()));
        playlists_group.set_header_suffix(Some(&pl_folder));
        pref_page.add(&playlists_group);

        // 2. Empty Playlists placeholder
        let empty_playlists_group = adw::PreferencesGroup::builder()
            .title("Your Playlists")
            .description("Playlists you create will appear here")
            .margin_start(12)
            .margin_end(12)
            .build();
        pref_page.add(&empty_playlists_group);

        // 3. Import button
        let import_group = adw::PreferencesGroup::builder()
            .margin_start(12)
            .margin_end(12)
            .build();
        let import_btn = adw::ButtonRow::builder()
            .title("Import")
            .start_icon_name("list-add-symbolic")
            .build();
        let oa = on_action.clone();
        import_btn.connect_activated(move |_| oa(UiAction::ImportGroup(Group::default())));
        import_group.add(&import_btn);
        pref_page.add(&import_group);

        // 4. Synchronized Playlists
        let sync_group = adw::PreferencesGroup::builder()
            .title("Synchronized Playlists")
            .margin_start(12)
            .margin_end(12)
            .visible(false)
            .build();
        pref_page.add(&sync_group);

        // 5. Home Feeds container
        let feeds_outer = adw::PreferencesGroup::builder()
            .margin_start(12)
            .margin_end(12)
            .build();
        let feeds_box = gtk::Box::new(gtk::Orientation::Vertical, 18);
        feeds_outer.add(&feeds_box);
        pref_page.add(&feeds_outer);

        // 6. Recommended (hidden once Home Feeds load)
        let rec_group = adw::PreferencesGroup::builder()
            .title("Recommended")
            .margin_start(12)
            .margin_end(12)
            .visible(false)
            .build();
        pref_page.add(&rec_group);

        // 7. Recently Played
        let recents_group = adw::PreferencesGroup::builder()
            .title("Recently Played")
            .margin_start(12)
            .margin_end(12)
            .visible(false)
            .build();
        let clear_rec_btn = gtk::Button::builder()
            .icon_name("edit-clear-all-symbolic")
            .tooltip_text("Clear")
            .valign(gtk::Align::Center)
            .build();
        clear_rec_btn.add_css_class("flat");
        clear_rec_btn.add_css_class("destructive-action");
        let oa = on_action.clone();
        clear_rec_btn.connect_clicked(move |_| oa(UiAction::ClearRecents));
        recents_group.set_header_suffix(Some(&clear_rec_btn));
        pref_page.add(&recents_group);

        // 8. Downloads
        let downloads_group = adw::PreferencesGroup::builder()
            .title("Downloads")
            .margin_start(12)
            .margin_end(12)
            .visible(false)
            .build();
        let dl_suffix = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let sync_dl_btn = gtk::Button::builder()
            .icon_name("view-refresh-symbolic")
            .tooltip_text("Sync & Download Missing Tracks")
            .valign(gtk::Align::Center)
            .build();
        sync_dl_btn.add_css_class("flat");
        let oa = on_action.clone();
        sync_dl_btn.connect_clicked(move |_| oa(UiAction::SyncDownloads));
        let dl_folder_btn = gtk::Button::builder()
            .icon_name("folder-symbolic")
            .tooltip_text("Downloads Directory")
            .valign(gtk::Align::Center)
            .build();
        dl_folder_btn.add_css_class("flat");
        dl_folder_btn.connect_clicked(|_| {
            open_uri(&format!("file://{}", downloads_dir().to_string_lossy()));
        });
        dl_suffix.append(&sync_dl_btn);
        dl_suffix.append(&dl_folder_btn);
        downloads_group.set_header_suffix(Some(&dl_suffix));
        pref_page.add(&downloads_group);

        // Note: Donate button intentionally omitted per user request.

        toolbar.set_content(Some(&pref_page));
        toast_overlay.set_child(Some(&toolbar));

        let nav_page = adw::NavigationPage::builder()
            .title("Home")
            .child(&toast_overlay)
            .build();

        Self {
            nav_page,
            toast_overlay,
            playlists_group,
            playlists_rows: Rc::new(RefCell::new(Vec::new())),
            empty_playlists_group,
            sync_group,
            sync_rows: Rc::new(RefCell::new(Vec::new())),
            feeds_box,
            rec_group,
            rec_rows: Rc::new(RefCell::new(Vec::new())),
            recents_group,
            recents_rows: Rc::new(RefCell::new(Vec::new())),
            downloads_group,
            downloads_rows: Rc::new(RefCell::new(Vec::new())),
            yt,
            on_action,
        }
    }

    pub fn show_toast(&self, msg: &str) {
        self.toast_overlay.add_toast(adw::Toast::new(msg));
    }

    pub fn show_undo_toast(&self, msg: &str, on_undo: impl FnOnce() + 'static) {
        let toast = adw::Toast::builder()
            .title(msg)
            .button_label("Undo")
            .priority(adw::ToastPriority::High)
            .build();
        let cb = Rc::new(RefCell::new(Some(on_undo)));
        toast.connect_button_clicked(move |_| {
            if let Some(f) = cb.borrow_mut().take() {
                f();
            }
        });
        self.toast_overlay.add_toast(toast);
    }

    pub fn refresh_all(&self) {
        self.refresh_playlists();
        self.refresh_external();
        self.refresh_recommendations();
        self.refresh_recents();
        self.refresh_downloads();
    }

    pub fn refresh_playlists(&self) {
        let list = playlists::read_sorted();
        let mut tracked = self.playlists_rows.borrow_mut();
        clear_group_rows(&self.playlists_group, &mut tracked);
        let empty = list.is_empty();
        self.playlists_group.set_visible(!empty);
        self.empty_playlists_group.set_visible(empty);
        for grp in list {
            let row = build_group_row(
                grp,
                GroupRowKind::EditableLocal,
                self.yt.clone(),
                self.on_action.clone(),
            );
            self.playlists_group.add(&row);
            tracked.push(row.upcast());
        }
    }

    pub fn refresh_external(&self) {
        let list = playlists::read_external();
        let mut tracked = self.sync_rows.borrow_mut();
        clear_group_rows(&self.sync_group, &mut tracked);
        self.sync_group.set_visible(!list.is_empty());
        for grp in list {
            let row = build_group_row(
                grp,
                GroupRowKind::SynchronizedExternal,
                self.yt.clone(),
                self.on_action.clone(),
            );
            self.sync_group.add(&row);
            tracked.push(row.upcast());
        }
    }

    pub fn refresh_recommendations(&self) {
        let list = recommendations::read();
        let mut tracked = self.rec_rows.borrow_mut();
        clear_group_rows(&self.rec_group, &mut tracked);
        self.rec_group
            .set_visible(!list.is_empty() && self.feeds_box.first_child().is_none());
        for grp in list {
            let row = build_group_row(
                grp,
                GroupRowKind::Standard,
                self.yt.clone(),
                self.on_action.clone(),
            );
            self.rec_group.add(&row);
            tracked.push(row.upcast());
        }
    }

    pub fn set_home_feeds(&self, sections: Vec<HomeFeedSection>) {
        while let Some(child) = self.feeds_box.first_child() {
            self.feeds_box.remove(&child);
        }
        if sections.is_empty() {
            return;
        }
        self.rec_group.set_visible(false);

        for sec in sections {
            let pg = adw::PreferencesGroup::builder().title(sec.title).build();
            let mut songs_in_sec = Vec::new();
            for item in sec.items {
                match item {
                    SearchItem::Song(s) => {
                        songs_in_sec.push(s);
                    }
                    SearchItem::Group(g) => {
                        pg.add(&build_group_row(
                            g,
                            GroupRowKind::Importable,
                            self.yt.clone(),
                            self.on_action.clone(),
                        ));
                    }
                    SearchItem::Artist(a) => {
                        pg.add(&build_artist_row(a, self.on_action.clone()));
                    }
                }
            }
            if !songs_in_sec.is_empty() {
                let ctx = Group::with_songs("", songs_in_sec.clone());
                pg.set_header_suffix(Some(&make_play_all_button(
                    ctx.clone(),
                    self.on_action.clone(),
                )));
                for s in songs_in_sec {
                    pg.add(&build_song_row(
                        s,
                        ctx.clone(),
                        SongRowKind::Standard,
                        None,
                        self.on_action.clone(),
                    ));
                }
            }
            self.feeds_box.append(&pg);
        }
    }

    pub fn refresh_recents(&self) {
        let grp = recents::read();
        let mut tracked = self.recents_rows.borrow_mut();
        clear_group_rows(&self.recents_group, &mut tracked);
        self.recents_group.set_visible(!grp.songs.is_empty());
        for s in &grp.songs {
            let row = build_song_row(
                s.clone(),
                grp.clone(),
                SongRowKind::Standard,
                None,
                self.on_action.clone(),
            );
            self.recents_group.add(&row);
            tracked.push(row.upcast());
        }
    }

    pub fn refresh_downloads(&self) {
        let grp = downloads::read();
        let mut tracked = self.downloads_rows.borrow_mut();
        clear_group_rows(&self.downloads_group, &mut tracked);
        self.downloads_group.set_visible(!grp.songs.is_empty());
        for s in &grp.songs {
            let row = build_song_row(
                s.clone(),
                grp.clone(),
                SongRowKind::Standard,
                None,
                self.on_action.clone(),
            );
            self.downloads_group.add(&row);
            tracked.push(row.upcast());
        }
    }
}

pub fn build_loading_page(on_action: &ActionHandler, title: &str) -> adw::NavigationPage {
    let toolbar = adw::ToolbarView::builder()
        .top_bar_style(adw::ToolbarStyle::Raised)
        .build();
    toolbar.add_top_bar(&build_header_bar(on_action, None));
    let status = adw::StatusPage::builder()
        .title(title)
        .description("Loading...")
        .build();
    let paintable = adw::SpinnerPaintable::new(Some(&status));
    status.set_paintable(Some(&paintable));
    toolbar.set_content(Some(&status));
    adw::NavigationPage::builder()
        .title(title)
        .child(&toolbar)
        .build()
}

pub fn build_status_page(
    on_action: &ActionHandler,
    title: &str,
    description: &str,
    icon_name: &str,
) -> adw::NavigationPage {
    let toolbar = adw::ToolbarView::builder()
        .top_bar_style(adw::ToolbarStyle::Raised)
        .build();
    toolbar.add_top_bar(&build_header_bar(on_action, None));
    let status = adw::StatusPage::builder()
        .title(title)
        .description(description)
        .icon_name(icon_name)
        .build();
    toolbar.set_content(Some(&status));
    adw::NavigationPage::builder()
        .title(title)
        .child(&toolbar)
        .build()
}

pub fn build_results_page(
    title: &str,
    results: SearchResults,
    query: Option<String>,
    artist_for_radio: Option<Artist>,
    active_filter: Option<String>,
    yt: YtClient,
    on_action: ActionHandler,
) -> adw::NavigationPage {
    let toolbar = adw::ToolbarView::builder()
        .top_bar_style(adw::ToolbarStyle::Raised)
        .build();

    let radio_btn_widget: Option<gtk::Widget> = artist_for_radio.map(|artist| {
        let btn = gtk::Button::builder()
            .icon_name("audio-radio-symbolic")
            .tooltip_text("Start Artist Radio")
            .build();
        btn.add_css_class("raised");
        let oa = on_action.clone();
        btn.connect_clicked(move |_| {
            oa(UiAction::StartRadio {
                song: None,
                group: None,
                artist: Some(artist.clone()),
            })
        });
        btn.upcast()
    });

    toolbar.add_top_bar(&build_header_bar(&on_action, radio_btn_widget.as_ref()));

    let pref_page = adw::PreferencesPage::new();

    // Top result
    if let Some(top) = results.top_result {
        let pg = adw::PreferencesGroup::builder()
            .title("Top Result")
            .margin_start(12)
            .margin_end(12)
            .build();
        match top {
            SearchItem::Song(s) => pg.add(&build_song_row(
                s.clone(),
                Group::single_song(s),
                SongRowKind::Standard,
                None,
                on_action.clone(),
            )),
            SearchItem::Group(g) => pg.add(&build_group_row(
                g,
                GroupRowKind::Importable,
                yt.clone(),
                on_action.clone(),
            )),
            SearchItem::Artist(a) => pg.add(&build_artist_row(a, on_action.clone())),
        }
        pref_page.add(&pg);
    }

    let add_show_all = |pg: &adw::PreferencesGroup, category: &'static str| {
        if active_filter.is_none()
            && let Some(ref q) = query
        {
            let btn = adw::ButtonRow::builder()
                .title("Show All")
                .end_icon_name("go-next-symbolic")
                .build();
            let oa = on_action.clone();
            let q_c = q.clone();
            btn.connect_activated(move |_| {
                oa(UiAction::Search(q_c.clone(), Some(category.to_string())))
            });
            pg.add(&btn);
        }
    };

    if !results.songs.is_empty() {
        let pg = adw::PreferencesGroup::builder()
            .title("Songs")
            .margin_start(12)
            .margin_end(12)
            .build();
        let ctx = Group::with_songs("Songs", results.songs.clone());
        pg.set_header_suffix(Some(&make_play_all_button(ctx.clone(), on_action.clone())));
        for s in results.songs {
            pg.add(&build_song_row(
                s,
                ctx.clone(),
                SongRowKind::Standard,
                None,
                on_action.clone(),
            ));
        }
        add_show_all(&pg, "songs");
        pref_page.add(&pg);
    }

    if !results.videos.is_empty() {
        let pg = adw::PreferencesGroup::builder()
            .title("Videos")
            .margin_start(12)
            .margin_end(12)
            .build();
        let ctx = Group::with_songs("Videos", results.videos.clone());
        pg.set_header_suffix(Some(&make_play_all_button(ctx.clone(), on_action.clone())));
        for s in results.videos {
            pg.add(&build_song_row(
                s,
                ctx.clone(),
                SongRowKind::Standard,
                None,
                on_action.clone(),
            ));
        }
        add_show_all(&pg, "videos");
        pref_page.add(&pg);
    }

    if !results.albums.is_empty() {
        let pg = adw::PreferencesGroup::builder()
            .title("Albums and Singles")
            .margin_start(12)
            .margin_end(12)
            .build();
        for g in results.albums {
            pg.add(&build_group_row(
                g,
                GroupRowKind::Importable,
                yt.clone(),
                on_action.clone(),
            ));
        }
        add_show_all(&pg, "albums");
        pref_page.add(&pg);
    }

    if !results.playlists.is_empty() {
        let pg = adw::PreferencesGroup::builder()
            .title("Playlists")
            .margin_start(12)
            .margin_end(12)
            .build();
        for g in results.playlists {
            pg.add(&build_group_row(
                g,
                GroupRowKind::Importable,
                yt.clone(),
                on_action.clone(),
            ));
        }
        add_show_all(&pg, "playlists");
        pref_page.add(&pg);
    }

    if !results.artists.is_empty() {
        let pg = adw::PreferencesGroup::builder()
            .title("Artists")
            .margin_start(12)
            .margin_end(12)
            .build();
        for a in results.artists {
            pg.add(&build_artist_row(a, on_action.clone()));
        }
        add_show_all(&pg, "artists");
        pref_page.add(&pg);
    }

    toolbar.set_content(Some(&pref_page));
    adw::NavigationPage::builder()
        .title(title)
        .child(&toolbar)
        .build()
}
