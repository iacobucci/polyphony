use crate::models::{Artist, Group, Song, SuggestionKind};
use crate::priority;
use crate::ui::{ActionHandler, UiAction};
use crate::yt::YtClient;
use adw::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct SearchBar {
    pub widget: adw::HeaderBar,
    pub entry: gtk::SearchEntry,
}

enum RowTarget {
    Query(String),
    Song(Arc<Song>),
    Artist(Artist),
    GroupQuery(String),
}

impl SearchBar {
    pub fn new(yt: YtClient, on_action: ActionHandler) -> Self {
        let header = adw::HeaderBar::builder()
            .show_back_button(false)
            .show_start_title_buttons(false)
            .show_end_title_buttons(false)
            .build();

        let clamp = adw::Clamp::builder().maximum_size(590).build();
        let entry = gtk::SearchEntry::builder()
            .placeholder_text("Search...")
            .margin_start(18)
            .margin_end(18)
            .hexpand(true)
            .build();
        clamp.set_child(Some(&entry));
        header.set_title_widget(Some(&clamp));

        let popover = gtk::Popover::builder()
            .position(gtk::PositionType::Bottom)
            .autohide(false)
            .has_arrow(false)
            .build();
        popover.set_parent(&entry);

        let scroller = gtk::ScrolledWindow::builder()
            .max_content_height(360)
            .min_content_width(420)
            .propagate_natural_height(true)
            .build();
        let list_box = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::Single)
            .build();
        list_box.add_css_class("boxed-list");
        scroller.set_child(Some(&list_box));
        popover.set_child(Some(&scroller));

        let targets: Rc<RefCell<Vec<RowTarget>>> = Rc::new(RefCell::new(Vec::new()));
        let debounce_id: Rc<RefCell<Option<gtk::glib::SourceId>>> = Rc::new(RefCell::new(None));
        let active_cancel: Rc<RefCell<Option<CancellationToken>>> = Rc::new(RefCell::new(None));

        // Activate row in popover
        {
            let t = targets.clone();
            let pop = popover.clone();
            let ent = entry.clone();
            let oa = on_action.clone();
            list_box.connect_row_activated(move |_, row| {
                let idx = row.index();
                if idx < 0 {
                    return;
                }
                let borrowed = t.borrow();
                let Some(target) = borrowed.get(idx as usize) else {
                    return;
                };
                pop.popdown();
                match target {
                    RowTarget::Query(q) | RowTarget::GroupQuery(q) => {
                        ent.set_text(q);
                        oa(UiAction::Search(q.clone(), None));
                    }
                    RowTarget::Song(s) => {
                        oa(UiAction::Play(s.clone(), Group::single_song(s.clone())));
                    }
                    RowTarget::Artist(a) => oa(UiAction::ViewArtist(a.clone())),
                }
            });
        }

        // Submit search on Enter
        {
            let pop = popover.clone();
            let dc = debounce_id.clone();
            let ac = active_cancel.clone();
            let oa = on_action;
            entry.connect_activate(move |ent| {
                if let Some(id) = dc.borrow_mut().take() {
                    id.remove();
                }
                if let Some(c) = ac.borrow_mut().take() {
                    c.cancel();
                }
                pop.popdown();
                let q = ent.text().to_string();
                if !q.trim().is_empty() {
                    oa(UiAction::Search(q, None));
                }
            });
        }

        // Live suggestions with 250ms debounce & cancellation
        {
            let pop = popover.clone();
            let lb = list_box.clone();
            let tgt = targets;
            let dc = debounce_id.clone();
            let ac = active_cancel.clone();
            entry.connect_search_changed(move |ent| {
                if let Some(id) = dc.borrow_mut().take() {
                    id.remove();
                }
                if let Some(c) = ac.borrow_mut().take() {
                    c.cancel();
                }
                let q = ent.text().trim().to_string();
                if q.len() < 2 {
                    pop.popdown();
                    return;
                }

                let yt = yt.clone();
                let pop_c = pop.clone();
                let lb_c = lb.clone();
                let tgt_c = tgt.clone();
                let ac_c = ac.clone();
                let dc_inner = dc.clone();
                let ent_c = ent.clone();
                let src_id = gtk::glib::timeout_add_local_once(
                    std::time::Duration::from_millis(250),
                    move || {
                        dc_inner.borrow_mut().take();
                        let cancel = CancellationToken::new();
                        *ac_c.borrow_mut() = Some(cancel.clone());

                        let (tx, rx) = async_channel::bounded(1);
                        let query_bg = q.clone();
                        priority::spawn(async move {
                            let res = yt.search_suggestions(&query_bg).await;
                            if !cancel.is_cancelled() {
                                let _ = tx.send(res).await;
                            }
                        });

                        let q_cmp = q.to_lowercase();
                        gtk::glib::spawn_future_local(async move {
                            let Ok(Ok(sug)) = rx.recv().await else {
                                return;
                            };
                            while let Some(child) = lb_c.first_child() {
                                lb_c.remove(&child);
                            }
                            let mut new_targets = Vec::new();

                            for item in sug.items.into_iter().take(6) {
                                let (icon_name, trail) = match item.kind {
                                    SuggestionKind::Song => {
                                        ("audio-x-generic-symbolic", "media-playback-start-symbolic")
                                    }
                                    SuggestionKind::Artist => {
                                        ("avatar-default-symbolic", "go-next-symbolic")
                                    }
                                    _ => ("media-optical-symbolic", "edit-find-symbolic"),
                                };
                                let row = adw::ActionRow::builder()
                                    .title(gtk::glib::markup_escape_text(&item.title))
                                    .subtitle(gtk::glib::markup_escape_text(&item.subtitle))
                                    .activatable(true)
                                    .build();
                                row.add_prefix(&gtk::Image::from_icon_name(icon_name));
                                let trailing = gtk::Image::from_icon_name(trail);
                                trailing.set_opacity(0.45);
                                row.add_suffix(&trailing);
                                lb_c.append(&row);

                                match item.kind {
                                    SuggestionKind::Song => new_targets.push(RowTarget::Song(
                                        Arc::new(Song {
                                            title: item.title,
                                            author: Artist::new(item.subtitle, ""),
                                            thumbnail: item.thumbnail,
                                            yt_id: item.yt_id,
                                            ..Default::default()
                                        }),
                                    )),
                                    SuggestionKind::Artist => {
                                        new_targets.push(RowTarget::Artist(Artist::new(
                                            item.title,
                                            item.yt_id,
                                        )));
                                    }
                                    _ => new_targets.push(RowTarget::GroupQuery(item.title)),
                                }
                            }

                            for qstr in sug.queries.into_iter().take(5) {
                                if qstr.to_lowercase() == q_cmp {
                                    continue;
                                }
                                let row = adw::ActionRow::builder()
                                    .title(gtk::glib::markup_escape_text(&qstr))
                                    .activatable(true)
                                    .build();
                                row.add_prefix(&gtk::Image::from_icon_name("edit-find-symbolic"));
                                let trailing = gtk::Image::from_icon_name("go-next-symbolic");
                                trailing.set_opacity(0.3);
                                row.add_suffix(&trailing);
                                lb_c.append(&row);
                                new_targets.push(RowTarget::Query(qstr));
                            }

                            *tgt_c.borrow_mut() = new_targets;
                            if lb_c.first_child().is_some() && ent_c.has_focus() {
                                pop_c.popup();
                                ent_c.grab_focus();
                            } else {
                                pop_c.popdown();
                            }
                        });
                    },
                );
                *dc.borrow_mut() = Some(src_id);
            });
        }

        // Escape closes popover; Down focuses first suggestion
        let key_ctrl = gtk::EventControllerKey::new();
        let pop_k = popover;
        let lb_k = list_box;
        key_ctrl.connect_key_pressed(move |_, key, _, _| match key {
            gtk::gdk::Key::Escape => {
                if let Some(id) = debounce_id.borrow_mut().take() {
                    id.remove();
                }
                if let Some(c) = active_cancel.borrow_mut().take() {
                    c.cancel();
                }
                pop_k.popdown();
                gtk::glib::Propagation::Proceed
            }
            gtk::gdk::Key::Down => {
                if pop_k.is_visible()
                    && let Some(first) = lb_k.row_at_index(0)
                {
                    lb_k.select_row(Some(&first));
                    first.grab_focus();
                    return gtk::glib::Propagation::Stop;
                }
                gtk::glib::Propagation::Proceed
            }
            _ => gtk::glib::Propagation::Proceed,
        });
        entry.add_controller(key_ctrl);

        Self {
            widget: header,
            entry,
        }
    }
}
