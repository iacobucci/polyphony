use crate::models::Group;
use crate::ui::rows::{SongRowKind, build_song_row};
use crate::ui::{ActionHandler, UiAction};
use adw::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone)]
pub struct QueueSidebar {
    pub widget: adw::ToolbarView,
    pub hide_button: gtk::Button,
    title_widget: adw::WindowTitle,
    empty_page: adw::StatusPage,
    pref_page: adw::PreferencesPage,
    queue_group: adw::PreferencesGroup,
    shuffle_btn: gtk::Button,
    current_queue: Rc<RefCell<Group>>,
    row_widgets: Rc<RefCell<Vec<adw::ActionRow>>>,
    last_ids: Rc<RefCell<Vec<String>>>,
    last_index: Rc<RefCell<usize>>,
    on_action: ActionHandler,
}

impl QueueSidebar {
    pub fn new(on_action: ActionHandler) -> Self {
        let toolbar = adw::ToolbarView::new();
        toolbar.set_reveal_bottom_bars(false);

        let header = adw::HeaderBar::new();
        let hide_button = gtk::Button::builder()
            .icon_name("go-previous-symbolic")
            .tooltip_text("Back")
            .visible(false)
            .build();
        header.pack_start(&hide_button);

        let title_widget = adw::WindowTitle::new("Queue", "0:00:00");
        header.set_title_widget(Some(&title_widget));
        toolbar.add_top_bar(&header);

        let pages_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let empty_page = adw::StatusPage::builder()
            .icon_name("view-list-symbolic")
            .title("Queue Empty")
            .description("Nothing is playing right now")
            .vexpand(true)
            .build();

        let pref_page = adw::PreferencesPage::new();
        pref_page.set_visible(false);
        let queue_group = adw::PreferencesGroup::new();
        queue_group.set_margin_start(12);
        queue_group.set_margin_end(12);
        pref_page.add(&queue_group);

        pages_box.append(&empty_page);
        pages_box.append(&pref_page);
        toolbar.set_content(Some(&pages_box));

        // Bottom control bar
        let bottom_bar = adw::HeaderBar::builder()
            .show_back_button(false)
            .show_start_title_buttons(false)
            .show_end_title_buttons(false)
            .build();
        let btn_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        btn_box.set_halign(gtk::Align::Center);

        let stop_btn = gtk::Button::builder()
            .icon_name("media-playback-stop-symbolic")
            .tooltip_text("Stop")
            .build();
        stop_btn.add_css_class("raised");
        stop_btn.add_css_class("destructive-action");
        let oa = on_action.clone();
        stop_btn.connect_clicked(move |_| oa(UiAction::ClearQueue));

        let add_content = adw::ButtonContent::builder()
            .icon_name("list-add-symbolic")
            .label("Add to...")
            .build();
        let add_btn = gtk::Button::builder().child(&add_content).build();
        add_btn.add_css_class("raised");
        let current_queue: Rc<RefCell<Group>> = Rc::new(RefCell::new(Group::default()));
        let cq = current_queue.clone();
        let oa = on_action.clone();
        add_btn.connect_clicked(move |_| {
            let g = cq.borrow().clone();
            if !g.songs.is_empty() {
                oa(UiAction::AddToPlaylists(g));
            }
        });

        let radio_btn = gtk::Button::builder()
            .icon_name("audio-radio-symbolic")
            .tooltip_text("Start Radio")
            .build();
        radio_btn.add_css_class("raised");
        let oa = on_action.clone();
        radio_btn.connect_clicked(move |_| {
            oa(UiAction::StartRadio {
                song: None,
                group: None,
                artist: None,
            })
        });

        let shuffle_btn = gtk::Button::builder()
            .icon_name("media-playlist-shuffle-symbolic")
            .tooltip_text("Shuffle")
            .sensitive(false)
            .build();
        shuffle_btn.add_css_class("raised");
        let oa = on_action.clone();
        shuffle_btn.connect_clicked(move |_| oa(UiAction::ShuffleQueue));

        let lyrics_btn = gtk::Button::builder()
            .icon_name("audio-input-microphone-symbolic")
            .tooltip_text("Lyrics")
            .build();
        lyrics_btn.add_css_class("raised");
        let oa = on_action.clone();
        lyrics_btn.connect_clicked(move |_| oa(UiAction::ShowLyrics));

        btn_box.append(&stop_btn);
        btn_box.append(&add_btn);
        btn_box.append(&radio_btn);
        btn_box.append(&shuffle_btn);
        btn_box.append(&lyrics_btn);
        bottom_bar.set_title_widget(Some(&btn_box));
        toolbar.add_bottom_bar(&bottom_bar);

        Self {
            widget: toolbar,
            hide_button,
            title_widget,
            empty_page,
            pref_page,
            queue_group,
            shuffle_btn,
            current_queue,
            row_widgets: Rc::new(RefCell::new(Vec::new())),
            last_ids: Rc::new(RefCell::new(Vec::new())),
            last_index: Rc::new(RefCell::new(0)),
            on_action,
        }
    }

    /// Incrementally updates highlight class when only `current_index` changed, avoiding
    /// destroying and recreating all queue row widgets on every track advance!
    pub fn update(&self, queue: &Group, index: usize) {
        *self.current_queue.borrow_mut() = queue.clone();
        let empty = queue.songs.is_empty();
        self.empty_page.set_visible(empty);
        self.pref_page.set_visible(!empty);
        self.widget.set_reveal_bottom_bars(!empty);
        self.shuffle_btn.set_sensitive(queue.songs.len() >= 3);
        self.title_widget.set_subtitle(&queue.total_duration_string());

        let new_ids: Vec<String> = queue.songs.iter().map(|s| s.yt_id.clone()).collect();
        let same_order = *self.last_ids.borrow() == new_ids;

        if same_order {
            let old_idx = *self.last_index.borrow();
            let rows = self.row_widgets.borrow();
            if let Some(old_row) = rows.get(old_idx) {
                old_row.remove_css_class("accent");
            }
            if let Some(new_row) = rows.get(index) {
                new_row.add_css_class("accent");
            }
            *self.last_index.borrow_mut() = index;
            return;
        }

        // Rebuild only when queue contents or ordering actually changed
        let mut rows = self.row_widgets.borrow_mut();
        for r in rows.drain(..) {
            self.queue_group.remove(&r);
        }
        for (i, song) in queue.songs.iter().enumerate() {
            let row = build_song_row(
                song.clone(),
                queue.clone(),
                SongRowKind::Queue {
                    index: i,
                    is_current: i == index,
                },
                None,
                self.on_action.clone(),
            );
            self.queue_group.add(&row);
            rows.push(row);
        }
        *self.last_ids.borrow_mut() = new_ids;
        *self.last_index.borrow_mut() = index;
    }

    pub fn force_refresh(&self) {
        self.last_ids.borrow_mut().clear();
        let q = self.current_queue.borrow().clone();
        let idx = *self.last_index.borrow();
        self.update(&q, idx);
    }
}
