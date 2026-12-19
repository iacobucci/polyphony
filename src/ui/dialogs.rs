use crate::cache;
use crate::constants::{MIN_WIDTH, VERSION};
use crate::library::playlists;
use crate::log as app_log;
use crate::models::{Group, Song};
use crate::priority;
use crate::settings;
use crate::yt::YtClient;
use crate::yt::auth::AuthManager;
use adw::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

pub fn show_message_dialog(parent: &impl IsA<gtk::Widget>, heading: &str, body: &str) {
    let dialog = adw::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .build();
    dialog.add_response("dismiss", "Ok");
    dialog.set_default_response(Some("dismiss"));
    dialog.set_close_response("dismiss");
    dialog.present(Some(parent));
}

pub fn show_about_dialog(parent: &impl IsA<gtk::Widget>) {
    let about = adw::AboutDialog::builder()
        .application_name("Polyphony")
        .version(VERSION)
        .application_icon("io.github.iacobucci.Polyphony")
        .developer_name("Valerio Iacobucci")
        .comments("Native Rust GTK4/Libadwaita YouTube Music client compatible with Monophony.")
        .license_type(gtk::License::Custom)
        .license("0BSD License — based on Monophony by Zehkira and contributors.")
        .copyright("Copyright © Zehkira and contributors; Rust rewrite by Valerio Iacobucci")
        .debug_info(app_log::get_logs_text())
        .debug_info_filename("polyphony.log")
        .build();
    about.present(Some(parent));
}

pub fn show_rename_dialog(
    parent: &impl IsA<gtk::Widget>,
    original_name: String,
    on_renamed: impl FnOnce(String) + 'static,
) {
    let dialog = adw::Dialog::builder()
        .title("Rename Playlist...")
        .content_width(MIN_WIDTH)
        .build();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());

    let page = adw::PreferencesPage::new();
    let group = adw::PreferencesGroup::new();
    let entry = adw::EntryRow::builder()
        .title("Playlist Name")
        .text(&original_name)
        .show_apply_button(true)
        .build();
    group.add(&entry);
    page.add(&group);
    toolbar.set_content(Some(&page));
    dialog.set_child(Some(&toolbar));

    let cb = Rc::new(RefCell::new(Some(on_renamed)));
    let dlg = dialog.clone();
    entry.connect_apply(move |e| {
        let name = e.text().trim().to_string();
        if !name.is_empty()
            && name != original_name
            && let Some(f) = cb.borrow_mut().take()
        {
            f(name);
        }
        dlg.close();
    });

    dialog.present(Some(parent));
}

pub fn show_add_to_playlists_dialog(
    parent: &impl IsA<gtk::Widget>,
    group_to_add: Group,
    yt: YtClient,
    on_changed: impl Fn() + 'static,
) {
    let dialog = adw::Dialog::builder()
        .title("Add to Playlists...")
        .content_width(MIN_WIDTH)
        .follows_content_size(true)
        .build();

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());

    let page = adw::PreferencesPage::new();
    let list_group = adw::PreferencesGroup::new();
    let new_group = adw::PreferencesGroup::new();

    let new_entry = adw::EntryRow::builder()
        .title("New Playlist")
        .show_apply_button(true)
        .build();
    new_group.add(&new_entry);

    let add_btn = gtk::Button::builder()
        .label("Add")
        .sensitive(false)
        .build();
    add_btn.add_css_class("suggested-action");

    let action_bar = gtk::ActionBar::new();
    action_bar.pack_end(&add_btn);
    toolbar.add_bottom_bar(&action_bar);

    let checks: Rc<RefCell<Vec<(String, gtk::CheckButton)>>> = Rc::new(RefCell::new(Vec::new()));

    let update_add_sensitive = {
        let checks = checks.clone();
        let add_btn = add_btn.clone();
        Rc::new(move || {
            let any = checks.borrow().iter().any(|(_, cb)| cb.is_active());
            add_btn.set_sensitive(any);
        })
    };

    let append_playlist_row = {
        let list_group = list_group.clone();
        let checks = checks.clone();
        let update_sens = update_add_sensitive.clone();
        move |title: String, active: bool| {
            let row = adw::ActionRow::builder()
                .title(gtk::glib::markup_escape_text(&title))
                .activatable(true)
                .build();
            let cb = gtk::CheckButton::builder().active(active).build();
            row.add_prefix(&cb);
            row.set_activatable_widget(Some(&cb));
            let us = update_sens.clone();
            cb.connect_toggled(move |_| us());
            list_group.add(&row);
            checks.borrow_mut().push((title, cb));
            update_sens();
        }
    };

    for pl in playlists::read_sorted() {
        append_playlist_row(pl.title, false);
    }

    let on_changed = Rc::new(on_changed);
    let oc_new = on_changed.clone();
    new_entry.connect_apply(move |e| {
        let raw = e.text().trim().to_string();
        if raw.is_empty() {
            return;
        }
        let created_name = playlists::add_local(Group::with_songs(raw, []));
        e.set_text("");
        append_playlist_row(created_name, true);
        oc_new();
    });

    let dlg = dialog.clone();
    add_btn.connect_clicked(move |_| {
        let selected: Vec<String> = checks
            .borrow()
            .iter()
            .filter(|(_, cb)| cb.is_active())
            .map(|(t, _)| t.clone())
            .collect();
        for pl_name in selected {
            let (remote_id, added_ids) = playlists::add_songs(&pl_name, &group_to_add.songs);
            if let Some(pid) = remote_id
                && !added_ids.is_empty()
            {
                let yt = yt.clone();
                priority::spawn(async move {
                    if yt.is_authenticated().await {
                        let _ = yt.add_songs_to_user_playlist(&pid, &added_ids).await;
                    }
                });
            }
        }
        on_changed();
        dlg.close();
    });

    page.add(&list_group);
    page.add(&new_group);
    toolbar.set_content(Some(&page));
    dialog.set_child(Some(&toolbar));
    dialog.present(Some(parent));
}

pub fn show_import_dialog(
    parent: &impl IsA<gtk::Widget>,
    prefill: Group,
    yt: YtClient,
    on_imported: impl Fn() + 'static,
) {
    let dialog = adw::Dialog::builder()
        .title("Import Playlist...")
        .content_width(MIN_WIDTH)
        .build();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());

    let page = adw::PreferencesPage::new();
    let grp = adw::PreferencesGroup::new();

    let url_default = if prefill.yt_id.is_empty() {
        String::new()
    } else {
        format!("https://www.youtube.com/playlist?list={}", prefill.yt_id)
    };
    let url_entry = adw::EntryRow::builder()
        .title("Playlist URL")
        .text(&url_default)
        .build();
    let name_entry = adw::EntryRow::builder()
        .title("Playlist Name")
        .text(&prefill.title)
        .build();
    let sync_switch = adw::SwitchRow::builder()
        .title("Synchronized")
        .subtitle("Synchronized playlists are updated automatically and can't be edited")
        .build();

    let name_c = name_entry.clone();
    sync_switch.connect_active_notify(move |sw| {
        name_c.set_sensitive(!sw.is_active());
    });

    grp.add(&url_entry);
    grp.add(&name_entry);
    grp.add(&sync_switch);
    page.add(&grp);

    let import_btn = gtk::Button::builder()
        .label("Import")
        .sensitive(!url_default.is_empty())
        .build();
    import_btn.add_css_class("suggested-action");

    let ib_s = import_btn.clone();
    url_entry.connect_changed(move |e| {
        ib_s.set_sensitive(!e.text().trim().is_empty());
    });

    let action_bar = gtk::ActionBar::new();
    action_bar.pack_end(&import_btn);
    toolbar.add_bottom_bar(&action_bar);
    toolbar.set_content(Some(&page));
    dialog.set_child(Some(&toolbar));

    let parent_w = parent.clone().upcast::<gtk::Widget>();
    let dlg = dialog.clone();
    import_btn.connect_clicked(move |btn| {
        let url = url_entry.text().trim().to_string();
        let name = if sync_switch.is_active() {
            String::new()
        } else {
            name_entry.text().trim().to_string()
        };
        let local = !sync_switch.is_active();
        if url.is_empty() {
            return;
        }
        btn.set_sensitive(false);
        btn.set_child(Some(&adw::Spinner::new()));
        dlg.set_can_close(false);

        let (tx, rx) = async_channel::bounded(1);
        let yt = yt.clone();
        priority::spawn(async move {
            let res = playlists::import_playlist(&yt, &name, &url, local, false).await;
            let _ = tx.send(res).await;
        });

        let dlg_c = dlg.clone();
        let parent_c = parent_w.clone();
        let btn_c = btn.clone();
        gtk::glib::spawn_future_local(async move {
            let res = rx.recv().await;
            dlg_c.set_can_close(true);
            match res {
                Ok(Ok(_)) => {
                    dlg_c.close();
                }
                _ => {
                    btn_c.set_child(gtk::Widget::NONE);
                    btn_c.set_label("Import");
                    btn_c.set_sensitive(true);
                    show_message_dialog(
                        &parent_c,
                        "Failed to Import",
                        "Check your internet connection and try again",
                    );
                }
            }
        });
    });

    // Notify caller when closed after import
    dialog.connect_closed(move |_| {
        on_imported();
    });

    dialog.present(Some(parent));
}

pub fn show_settings_dialog(parent: &impl IsA<gtk::Widget>) {
    let dialog = adw::Dialog::builder()
        .title("Settings")
        .content_width(MIN_WIDTH)
        .follows_content_size(true)
        .build();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());

    let page = adw::PreferencesPage::new();

    // Audio Cache
    let audio_grp = adw::PreferencesGroup::builder().title("Audio Caching").build();
    let cache_sw = adw::SwitchRow::builder()
        .title("Enable Audio Cache")
        .active(settings::cache_enabled())
        .build();
    cache_sw.connect_active_notify(|sw| {
        settings::save_key(settings::KEY_CACHE_ENABLED, serde_json::Value::from(sw.is_active()));
    });
    let cache_max = adw::SpinRow::with_range(50.0, 50_000.0, 50.0);
    cache_max.set_title("Max Cache Size (MB)");
    cache_max.set_value(settings::cache_max_size_mb() as f64);

    let cache_usage_row = adw::ActionRow::builder()
        .title("Cache Usage")
        .subtitle("Calculating...")
        .build();
    let clear_audio_btn = gtk::Button::builder()
        .label("Clear Cache")
        .valign(gtk::Align::Center)
        .build();
    clear_audio_btn.add_css_class("destructive-action");
    cache_usage_row.add_suffix(&clear_audio_btn);

    let refresh_audio_usage = {
        let row = cache_usage_row.clone();
        Rc::new(move || {
            let (tx, rx) = async_channel::bounded(1);
            priority::spawn(async move {
                let mb = priority::spawn_blocking(cache::audio_cache_size_mb)
                    .await
                    .unwrap_or(0.0);
                let _ = tx.send(mb).await;
            });
            let row_c = row.clone();
            gtk::glib::spawn_future_local(async move {
                if let Ok(mb) = rx.recv().await {
                    row_c.set_subtitle(&format!(
                        "{mb:.1} MB used of {} MB limit",
                        settings::cache_max_size_mb()
                    ));
                }
            });
        })
    };

    {
        let refresh = refresh_audio_usage.clone();
        cache_max.connect_value_notify(move |sp| {
            settings::save_key(
                settings::KEY_CACHE_MAX_SIZE_MB,
                serde_json::Value::from(sp.value() as u64),
            );
            refresh();
        });
    }
    {
        let refresh = refresh_audio_usage.clone();
        clear_audio_btn.connect_clicked(move |_| {
            let r = refresh.clone();
            let (tx, rx) = async_channel::bounded(1);
            priority::spawn(async move {
                let _ = priority::spawn_blocking(cache::clear_audio_cache).await;
                let _ = tx.send(()).await;
            });
            gtk::glib::spawn_future_local(async move {
                let _ = rx.recv().await;
                r();
            });
        });
    }
    refresh_audio_usage();

    audio_grp.add(&cache_sw);
    audio_grp.add(&cache_max);
    audio_grp.add(&cache_usage_row);
    page.add(&audio_grp);

    // Prefetch
    let pf_grp = adw::PreferencesGroup::builder()
        .title("Playlist Prefetching")
        .build();
    let pf_sw = adw::SwitchRow::builder()
        .title("Enable Prefetching")
        .active(settings::prefetch_enabled())
        .build();
    pf_sw.connect_active_notify(|sw| {
        settings::save_key(
            settings::KEY_PREFETCH_ENABLED,
            serde_json::Value::from(sw.is_active()),
        );
    });
    let pf_count = adw::SpinRow::with_range(1.0, 20.0, 1.0);
    pf_count.set_title("Tracks to Prefetch");
    pf_count.set_value(settings::prefetch_count() as f64);
    pf_count.connect_value_notify(|sp| {
        settings::save_key(
            settings::KEY_PREFETCH_COUNT,
            serde_json::Value::from(sp.value() as u64),
        );
    });
    pf_grp.add(&pf_sw);
    pf_grp.add(&pf_count);
    page.add(&pf_grp);

    // Cover Artwork Cache
    let th_grp = adw::PreferencesGroup::builder()
        .title("Cover Artwork Cache")
        .build();
    let th_sw = adw::SwitchRow::builder()
        .title("Enable Cover Cache")
        .active(settings::thumbnail_cache_enabled())
        .build();
    th_sw.connect_active_notify(|sw| {
        settings::save_key(
            settings::KEY_THUMBNAIL_CACHE_ENABLED,
            serde_json::Value::from(sw.is_active()),
        );
    });
    let th_max = adw::SpinRow::with_range(20.0, 10_000.0, 20.0);
    th_max.set_title("Max Cover Cache Size (MB)");
    th_max.set_value(settings::thumbnail_cache_max_size_mb() as f64);

    let th_usage_row = adw::ActionRow::builder()
        .title("Cover Cache Usage")
        .subtitle("Calculating...")
        .build();
    let clear_th_btn = gtk::Button::builder()
        .label("Clear Covers")
        .valign(gtk::Align::Center)
        .build();
    clear_th_btn.add_css_class("destructive-action");
    th_usage_row.add_suffix(&clear_th_btn);

    let refresh_th_usage = {
        let row = th_usage_row.clone();
        Rc::new(move || {
            let (tx, rx) = async_channel::bounded(1);
            priority::spawn(async move {
                let mb = priority::spawn_blocking(cache::thumbnail_cache_size_mb)
                    .await
                    .unwrap_or(0.0);
                let _ = tx.send(mb).await;
            });
            let row_c = row.clone();
            gtk::glib::spawn_future_local(async move {
                if let Ok(mb) = rx.recv().await {
                    row_c.set_subtitle(&format!(
                        "{mb:.1} MB used of {} MB limit",
                        settings::thumbnail_cache_max_size_mb()
                    ));
                }
            });
        })
    };
    {
        let refresh = refresh_th_usage.clone();
        th_max.connect_value_notify(move |sp| {
            settings::save_key(
                settings::KEY_THUMBNAIL_CACHE_MAX_SIZE_MB,
                serde_json::Value::from(sp.value() as u64),
            );
            refresh();
        });
    }
    {
        let refresh = refresh_th_usage.clone();
        clear_th_btn.connect_clicked(move |_| {
            let r = refresh.clone();
            let (tx, rx) = async_channel::bounded(1);
            priority::spawn(async move {
                let _ = priority::spawn_blocking(cache::clear_thumbnail_cache).await;
                let _ = tx.send(()).await;
            });
            gtk::glib::spawn_future_local(async move {
                let _ = rx.recv().await;
                r();
            });
        });
    }
    refresh_th_usage();

    th_grp.add(&th_sw);
    th_grp.add(&th_max);
    th_grp.add(&th_usage_row);
    page.add(&th_grp);

    // Mandatory Downloads
    let dl_grp = adw::PreferencesGroup::builder()
        .title("Mandatory Downloads")
        .build();
    let dl_sw = adw::SwitchRow::builder()
        .title("Auto-download Mandatory Tracks")
        .active(settings::auto_sync_downloads())
        .build();
    dl_sw.connect_active_notify(|sw| {
        settings::save_key(
            settings::KEY_AUTO_SYNC_DOWNLOADS,
            serde_json::Value::from(sw.is_active()),
        );
    });
    dl_grp.add(&dl_sw);
    page.add(&dl_grp);

    toolbar.set_content(Some(&page));
    dialog.set_child(Some(&toolbar));
    dialog.present(Some(parent));
}

pub fn show_account_dialog(
    parent: &impl IsA<gtk::Widget>,
    yt: YtClient,
    on_sync_done: impl Fn() + 'static,
) {
    let dialog = adw::Dialog::builder()
        .title("YouTube Account Integration")
        .content_width(420)
        .follows_content_size(true)
        .build();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    let toast_overlay = adw::ToastOverlay::new();
    let container = gtk::Box::new(gtk::Orientation::Vertical, 0);
    toast_overlay.set_child(Some(&container));
    toolbar.set_content(Some(&toast_overlay));
    dialog.set_child(Some(&toolbar));

    type RenderAccountFn = Rc<dyn Fn(Option<String>)>;
    let on_sync_done = Rc::new(on_sync_done);
    let render_fn: Rc<RefCell<Option<RenderAccountFn>>> = Rc::new(RefCell::new(None));

    let render = {
        let container = container.clone();
        let toolbar = toolbar.clone();
        let toast_overlay = toast_overlay.clone();
        let yt = yt.clone();
        let on_sync_done = on_sync_done.clone();
        let render_ref = render_fn.clone();
        let bottom_bar_slot: Rc<RefCell<Option<gtk::ActionBar>>> = Rc::new(RefCell::new(None));
        let dlg = dialog.clone();

        Rc::new(move |error_msg: Option<String>| {
            while let Some(c) = container.first_child() {
                container.remove(&c);
            }
            if let Some(old_bar) = bottom_bar_slot.borrow_mut().take() {
                toolbar.remove(&old_bar);
            }

            let page = adw::PreferencesPage::new();
            if let Some(err) = error_msg {
                let err_grp = adw::PreferencesGroup::new();
                let err_row = adw::ActionRow::builder()
                    .title("Authentication Error")
                    .subtitle(gtk::glib::markup_escape_text(&err))
                    .build();
                err_row.add_prefix(&gtk::Image::from_icon_name("dialog-error-symbolic"));
                err_grp.add(&err_row);
                page.add(&err_grp);
            }

            if AuthManager::is_authenticated_sync() {
                let grp = adw::PreferencesGroup::builder().title("Account Status").build();
                let status_row = adw::ActionRow::builder()
                    .title("Connected to YouTube Account")
                    .build();
                status_row.add_prefix(&gtk::Image::from_icon_name("emblem-ok-symbolic"));
                grp.add(&status_row);

                let auto_sw = adw::SwitchRow::builder()
                    .title("Auto-sync on startup")
                    .active(settings::auto_sync_playlists())
                    .build();
                auto_sw.connect_active_notify(|sw| {
                    settings::save_key(
                        settings::KEY_AUTO_SYNC_PLAYLISTS,
                        serde_json::Value::from(sw.is_active()),
                    );
                });
                grp.add(&auto_sw);
                page.add(&grp);

                let bar = gtk::ActionBar::new();
                let disconnect_btn = gtk::Button::builder()
                    .label("Disconnect Account")
                    .build();
                disconnect_btn.add_css_class("destructive-action");
                let sync_btn = gtk::Button::builder()
                    .label("Sync Playlists Now")
                    .build();
                sync_btn.add_css_class("suggested-action");

                {
                    let yt = yt.clone();
                    let rf = render_ref.clone();
                    disconnect_btn.connect_clicked(move |_| {
                        let yt = yt.clone();
                        let (tx, rx) = async_channel::bounded(1);
                        priority::spawn(async move {
                            yt.auth.logout().await;
                            let _ = tx.send(()).await;
                        });
                        let rf = rf.clone();
                        gtk::glib::spawn_future_local(async move {
                            let _ = rx.recv().await;
                            if let Some(f) = rf.borrow().as_ref() {
                                f(None);
                            }
                        });
                    });
                }
                {
                    let yt = yt.clone();
                    let to = toast_overlay.clone();
                    let osd = on_sync_done.clone();
                    sync_btn.connect_clicked(move |btn| {
                        btn.set_sensitive(false);
                        btn.set_child(Some(&adw::Spinner::new()));
                        let yt = yt.clone();
                        let (tx, rx) = async_channel::bounded(1);
                        priority::spawn(async move {
                            let cancel = CancellationToken::new();
                            let res = playlists::sync_playlists(&yt, &cancel).await;
                            let _ = tx.send(res).await;
                        });
                        let btn_c = btn.clone();
                        let to_c = to.clone();
                        let osd_c = osd.clone();
                        gtk::glib::spawn_future_local(async move {
                            let res = rx.recv().await;
                            btn_c.set_child(gtk::Widget::NONE);
                            btn_c.set_label("Sync Playlists Now");
                            btn_c.set_sensitive(true);
                            match res {
                                Ok(Ok(true)) => {
                                    to_c.add_toast(adw::Toast::new("Playlists synchronized"));
                                    osd_c();
                                }
                                _ => {
                                    to_c.add_toast(adw::Toast::new("Sync failed"));
                                }
                            }
                        });
                    });
                }

                bar.pack_start(&disconnect_btn);
                bar.pack_end(&sync_btn);
                toolbar.add_bottom_bar(&bar);
                *bottom_bar_slot.borrow_mut() = Some(bar);
            } else {
                let creds_grp = adw::PreferencesGroup::builder()
                    .title("OAuth Credentials")
                    .build();
                let cid_row = adw::EntryRow::builder()
                    .title("OAuth Client ID")
                    .text(settings::oauth_client_id().unwrap_or_default())
                    .build();
                let csec_row = adw::EntryRow::builder()
                    .title("OAuth Client Secret")
                    .text(settings::oauth_client_secret().unwrap_or_default())
                    .build();
                cid_row.connect_changed(|e| settings::set_oauth_client_id(&e.text()));
                csec_row.connect_changed(|e| settings::set_oauth_client_secret(&e.text()));
                creds_grp.add(&cid_row);
                creds_grp.add(&csec_row);

                let import_row = adw::ActionRow::builder()
                    .title("Already have an oauth.json file?")
                    .build();
                let import_btn = gtk::Button::builder()
                    .label("Import oauth.json...")
                    .valign(gtk::Align::Center)
                    .build();
                {
                    let yt = yt.clone();
                    let rf = render_ref.clone();
                    let dlg_c = dlg.clone();
                    import_btn.connect_clicked(move |_| {
                        let chooser = gtk::FileDialog::builder()
                            .title("Select oauth.json")
                            .build();
                        let root_win = dlg_c.root().and_then(|r| r.downcast::<gtk::Window>().ok());
                        let yt = yt.clone();
                        let rf = rf.clone();
                        chooser.open(
                            root_win.as_ref(),
                            gtk::gio::Cancellable::NONE,
                            move |res| {
                                let Ok(file) = res else {
                                    return;
                                };
                                let Some(path) = file.path() else {
                                    return;
                                };
                                let (tx, rx) = async_channel::bounded(1);
                                let yt = yt.clone();
                                priority::spawn(async move {
                                    let r = yt.auth.import_oauth_file(&path).await;
                                    let _ = tx.send(r).await;
                                });
                                let rf = rf.clone();
                                gtk::glib::spawn_future_local(async move {
                                    let msg = match rx.recv().await {
                                        Ok(Ok(())) => None,
                                        Ok(Err(e)) => Some(e.to_string()),
                                        Err(_) => Some("Import failed".to_string()),
                                    };
                                    if let Some(f) = rf.borrow().as_ref() {
                                        f(msg);
                                    }
                                });
                            },
                        );
                    });
                }
                import_row.add_suffix(&import_btn);
                creds_grp.add(&import_row);
                page.add(&creds_grp);

                let flow_grp = adw::PreferencesGroup::builder()
                    .title("Device Authorization")
                    .visible(false)
                    .build();
                page.add(&flow_grp);

                let bar = gtk::ActionBar::new();
                let connect_btn = gtk::Button::builder()
                    .label("Connect YouTube Account")
                    .build();
                connect_btn.add_css_class("suggested-action");

                {
                    let yt = yt.clone();
                    let cid_row = cid_row.clone();
                    let csec_row = csec_row.clone();
                    let flow_grp = flow_grp.clone();
                    let bar_c = bar.clone();
                    let rf = render_ref.clone();
                    let to = toast_overlay.clone();
                    connect_btn.connect_clicked(move |btn| {
                        let cid = cid_row.text().trim().to_string();
                        let csec = csec_row.text().trim().to_string();
                        btn.set_sensitive(false);
                        btn.set_child(Some(&adw::Spinner::new()));

                        let (tx, rx) = async_channel::bounded(1);
                        let yt_bg = yt.clone();
                        priority::spawn(async move {
                            let r = yt_bg.auth.start_device_flow(&cid, &csec).await;
                            let _ = tx.send(r).await;
                        });

                        let btn_c = btn.clone();
                        let flow_grp = flow_grp.clone();
                        let bar_c = bar_c.clone();
                        let rf = rf.clone();
                        let to = to.clone();
                        let yt = yt.clone();
                        let cid_f = cid_row.text().trim().to_string();
                        let csec_f = csec_row.text().trim().to_string();
                        gtk::glib::spawn_future_local(async move {
                            match rx.recv().await {
                                Ok(Ok(code)) => {
                                    flow_grp.set_visible(true);
                                    let url_row = adw::ActionRow::builder()
                                        .title("Authorization Web Address")
                                        .subtitle(&code.verification_url)
                                        .build();
                                    let copy_url = gtk::Button::builder()
                                        .label("Copy Link")
                                        .valign(gtk::Align::Center)
                                        .build();
                                    let u = code.verification_url.clone();
                                    let to1 = to.clone();
                                    copy_url.connect_clicked(move |_| {
                                        if let Some(d) = gtk::gdk::Display::default() {
                                            d.clipboard().set_text(&u);
                                            to1.add_toast(adw::Toast::new("Link copied"));
                                        }
                                    });
                                    url_row.add_suffix(&copy_url);
                                    flow_grp.add(&url_row);

                                    let code_row = adw::ActionRow::builder()
                                        .title("Your Code")
                                        .subtitle(&code.user_code)
                                        .build();
                                    let copy_code = gtk::Button::builder()
                                        .label("Copy Code")
                                        .valign(gtk::Align::Center)
                                        .build();
                                    let uc = code.user_code.clone();
                                    let to2 = to.clone();
                                    copy_code.connect_clicked(move |_| {
                                        if let Some(d) = gtk::gdk::Display::default() {
                                            d.clipboard().set_text(&uc);
                                            to2.add_toast(adw::Toast::new("Code copied"));
                                        }
                                    });
                                    code_row.add_suffix(&copy_code);
                                    flow_grp.add(&code_row);

                                    let open_row = adw::ActionRow::builder()
                                        .title("Open Browser")
                                        .build();
                                    let open_btn = gtk::Button::builder()
                                        .label("Open Authorization Page")
                                        .valign(gtk::Align::Center)
                                        .build();
                                    let u2 = code.verification_url.clone();
                                    open_btn.connect_clicked(move |_| {
                                        let _ = gtk::gio::AppInfo::launch_default_for_uri(
                                            &u2,
                                            gtk::gio::AppLaunchContext::NONE,
                                        );
                                    });
                                    open_row.add_suffix(&open_btn);
                                    flow_grp.add(&open_row);

                                    btn_c.set_visible(false);
                                    let finish_btn = gtk::Button::builder()
                                        .label("Complete Authorization")
                                        .build();
                                    finish_btn.add_css_class("suggested-action");
                                    let dev_code = code.device_code.clone();
                                    let yt_fin = yt.clone();
                                    let rf_fin = rf.clone();
                                    finish_btn.connect_clicked(move |fb| {
                                        fb.set_sensitive(false);
                                        fb.set_child(Some(&adw::Spinner::new()));
                                        let (tx, rx) = async_channel::bounded(1);
                                        let yt_b = yt_fin.clone();
                                        let c1 = cid_f.clone();
                                        let c2 = csec_f.clone();
                                        let dc = dev_code.clone();
                                        priority::spawn(async move {
                                            let r = yt_b.auth.finish_device_flow(&c1, &c2, &dc).await;
                                            let _ = tx.send(r).await;
                                        });
                                        let rf_c = rf_fin.clone();
                                        gtk::glib::spawn_future_local(async move {
                                            let err = match rx.recv().await {
                                                Ok(Ok(())) => None,
                                                Ok(Err(e)) => Some(e.to_string()),
                                                Err(_) => Some("Authorization failed".to_string()),
                                            };
                                            if let Some(f) = rf_c.borrow().as_ref() {
                                                f(err);
                                            }
                                        });
                                    });
                                    bar_c.pack_end(&finish_btn);
                                }
                                Ok(Err(e)) => {
                                    if let Some(f) = rf.borrow().as_ref() {
                                        f(Some(e.to_string()));
                                    }
                                }
                                Err(_) => {
                                    if let Some(f) = rf.borrow().as_ref() {
                                        f(Some("Device flow failed".to_string()));
                                    }
                                }
                            }
                        });
                    });
                }

                bar.pack_end(&connect_btn);
                toolbar.add_bottom_bar(&bar);
                *bottom_bar_slot.borrow_mut() = Some(bar);
            }

            container.append(&page);
        })
    };

    *render_fn.borrow_mut() = Some(render.clone());
    render(None);
    dialog.present(Some(parent));
}

pub fn show_lyrics_dialog(parent: &impl IsA<gtk::Widget>, song: Arc<Song>, yt: YtClient) {
    let dialog = adw::Dialog::builder()
        .content_width(520)
        .content_height(600)
        .build();
    let toast_overlay = adw::ToastOverlay::new();
    let toolbar = adw::ToolbarView::new();

    let header = adw::HeaderBar::new();
    let title_w = adw::WindowTitle::new("Lyrics", &format!("{} • {}", song.title, song.author.name));
    header.set_title_widget(Some(&title_w));

    let copy_btn = gtk::Button::builder()
        .icon_name("edit-copy-symbolic")
        .tooltip_text("Copy Lyrics")
        .sensitive(false)
        .build();
    header.pack_end(&copy_btn);
    toolbar.add_top_bar(&header);

    let stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .build();

    let loading_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build();
    let sp = adw::Spinner::new();
    sp.set_width_request(48);
    sp.set_height_request(48);
    loading_box.append(&sp);
    loading_box.append(&gtk::Label::new(Some("Loading lyrics...")));
    stack.add_named(&loading_box, Some("loading"));

    let scroller = gtk::ScrolledWindow::new();
    let lyrics_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(16)
        .margin_top(24)
        .margin_bottom(24)
        .margin_start(28)
        .margin_end(28)
        .build();
    let lyrics_label = gtk::Label::builder()
        .wrap(true)
        .selectable(true)
        .justify(gtk::Justification::Center)
        .build();
    lyrics_label.add_css_class("body");
    lyrics_label.add_css_class("lyrics-text");
    let source_label = gtk::Label::builder().wrap(true).build();
    source_label.add_css_class("caption");
    source_label.add_css_class("dim-label");
    lyrics_box.append(&lyrics_label);
    lyrics_box.append(&source_label);
    scroller.set_child(Some(&lyrics_box));
    stack.add_named(&scroller, Some("lyrics"));

    let empty = adw::StatusPage::builder()
        .icon_name("audio-x-generic-symbolic")
        .title("No Lyrics Available")
        .description("Lyrics could not be found for this song.")
        .build();
    stack.add_named(&empty, Some("empty"));
    stack.set_visible_child_name("loading");

    toolbar.set_content(Some(&stack));
    toast_overlay.set_child(Some(&toolbar));
    dialog.set_child(Some(&toast_overlay));

    let full_text: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));
    let ft_c = full_text.clone();
    let to_c = toast_overlay;
    copy_btn.connect_clicked(move |_| {
        if let Some(d) = gtk::gdk::Display::default() {
            d.clipboard().set_text(&ft_c.borrow());
            to_c.add_toast(adw::Toast::new("Lyrics copied to clipboard"));
        }
    });

    let (tx, rx) = async_channel::bounded(1);
    let vid = song.yt_id.clone();
    let title = song.title.clone();
    let author = song.author.name.clone();
    priority::spawn(async move {
        let res = yt.lyrics(&vid, &title, &author).await;
        let _ = tx.send(res).await;
    });

    gtk::glib::spawn_future_local(async move {
        match rx.recv().await {
            Ok(Some(res)) => {
                lyrics_label.set_label(&res.lyrics);
                if let Some(src) = res.source {
                    source_label.set_label(&src);
                }
                *full_text.borrow_mut() = res.lyrics;
                copy_btn.set_sensitive(true);
                stack.set_visible_child_name("lyrics");
            }
            _ => {
                stack.set_visible_child_name("empty");
            }
        }
    });

    dialog.present(Some(parent));
}

pub fn show_log_dialog(parent: &impl IsA<gtk::Widget>) {
    let dialog = adw::Dialog::builder()
        .title("Logs")
        .content_width(750)
        .content_height(520)
        .build();
    let toast_overlay = adw::ToastOverlay::new();
    let toolbar = adw::ToolbarView::new();

    let header = adw::HeaderBar::new();
    let clear_btn = gtk::Button::builder()
        .icon_name("user-trash-symbolic")
        .tooltip_text("Clear Logs")
        .build();
    let copy_btn = gtk::Button::builder()
        .icon_name("edit-copy-symbolic")
        .tooltip_text("Copy Logs")
        .build();
    let filter_entry = gtk::SearchEntry::builder()
        .placeholder_text("Filter logs…")
        .build();
    let autoscroll_btn = gtk::ToggleButton::builder()
        .icon_name("go-bottom-symbolic")
        .tooltip_text("Auto-scroll to latest log")
        .active(true)
        .build();

    header.pack_start(&clear_btn);
    header.pack_start(&copy_btn);
    header.pack_end(&autoscroll_btn);
    header.set_title_widget(Some(&filter_entry));
    toolbar.add_top_bar(&header);

    let scroller = gtk::ScrolledWindow::builder().vexpand(true).build();
    let text_view = gtk::TextView::builder()
        .editable(false)
        .cursor_visible(false)
        .monospace(true)
        .left_margin(10)
        .right_margin(10)
        .top_margin(8)
        .bottom_margin(8)
        .build();
    scroller.set_child(Some(&text_view));
    toolbar.set_content(Some(&scroller));
    toast_overlay.set_child(Some(&toolbar));
    dialog.set_child(Some(&toast_overlay));

    let buf = text_view.buffer();
    let last_seq = Rc::new(RefCell::new(0u64));

    let render_logs = {
        let buf = buf.clone();
        let filter_entry = filter_entry.clone();
        let scroller = scroller.clone();
        let autoscroll_btn = autoscroll_btn.clone();
        let last_seq = last_seq.clone();
        Rc::new(move || {
            let (seq, lines) = app_log::get_logs();
            *last_seq.borrow_mut() = seq;
            let f = filter_entry.text().to_lowercase();
            let text = if f.is_empty() {
                lines.join("\n")
            } else {
                lines
                    .into_iter()
                    .filter(|l| l.to_lowercase().contains(&f))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            buf.set_text(&text);
            if autoscroll_btn.is_active() {
                let adj = scroller.vadjustment();
                gtk::glib::idle_add_local_once(move || {
                    adj.set_value((adj.upper() - adj.page_size()).max(0.0));
                });
            }
        })
    };

    render_logs();

    {
        let r = render_logs.clone();
        let to = toast_overlay.clone();
        clear_btn.connect_clicked(move |_| {
            app_log::clear();
            r();
            to.add_toast(adw::Toast::new("Logs cleared"));
        });
    }
    {
        let to = toast_overlay.clone();
        copy_btn.connect_clicked(move |_| {
            if let Some(d) = gtk::gdk::Display::default() {
                d.clipboard().set_text(&app_log::get_logs_text());
                to.add_toast(adw::Toast::new("Logs copied to clipboard"));
            }
        });
    }
    {
        let r = render_logs.clone();
        let debounce: Rc<RefCell<Option<gtk::glib::SourceId>>> = Rc::new(RefCell::new(None));
        filter_entry.connect_search_changed(move |_| {
            if let Some(id) = debounce.borrow_mut().take() {
                id.remove();
            }
            let r = r.clone();
            let d = debounce.clone();
            let id = gtk::glib::timeout_add_local_once(
                std::time::Duration::from_millis(120),
                move || {
                    d.borrow_mut().take();
                    r();
                },
            );
            *debounce.borrow_mut() = Some(id);
        });
    }

    // Batched polling only while LogDialog is open (every 250ms, zero main-loop flood!)
    let active = Rc::new(RefCell::new(true));
    let active_poll = active.clone();
    let timer_id = gtk::glib::timeout_add_local(
        std::time::Duration::from_millis(250),
        move || {
            if !*active_poll.borrow() {
                return gtk::glib::ControlFlow::Break;
            }
            if app_log::current_seq() != *last_seq.borrow() {
                render_logs();
            }
            gtk::glib::ControlFlow::Continue
        },
    );
    let timer_slot = Rc::new(RefCell::new(Some(timer_id)));
    dialog.connect_closed(move |_| {
        *active.borrow_mut() = false;
        if let Some(id) = timer_slot.borrow_mut().take() {
            id.remove();
        }
    });

    dialog.present(Some(parent));
}
