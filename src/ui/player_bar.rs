use crate::library::likes;
use crate::models::{PlaybackMode, PlaybackState, Song};
use crate::player::Player;
use crate::ui::load_scaled_pixbuf_async;
use crate::yt::YtClient;
use adw::prelude::*;
use gstreamer_audio::StreamVolumeFormat;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone)]
pub struct PlayerBar {
    pub widget: gtk::Box,
    pub queue_button: gtk::ToggleButton,
    buffbar: gtk::ProgressBar,
    seekbar: gtk::Scale,
    thumb_box: gtk::Box,
    thumb_image: gtk::Image,
    title_link: gtk::LinkButton,
    artist_label: gtk::Label,
    like_btn: gtk::Button,
    play_btn: gtk::Button,
    play_spinner: adw::Spinner,
    volume_btn: gtk::ScaleButton,
    mode_checks: Rc<Vec<(PlaybackMode, gtk::CheckButton)>>,
    current_song: Rc<RefCell<Option<Arc<Song>>>>,
    updating_volume: Rc<RefCell<bool>>,
    updating_mode: Rc<RefCell<bool>>,
    yt: YtClient,
}

impl PlayerBar {
    pub fn new(player: Player, yt: YtClient) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("toolbar");
        root.add_css_class("player");

        // Buffering + Seek overlay stack
        let buffbar = gtk::ProgressBar::new();
        buffbar.add_css_class("buffbar");
        buffbar.set_fraction(0.0);

        let seekbar = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 0.01);
        seekbar.add_css_class("seekbar");
        seekbar.set_draw_value(false);
        seekbar.set_sensitive(false);

        let p_seek = player.clone();
        seekbar.connect_change_value(move |_, _, val| {
            p_seek.seek_fraction(val);
            gtk::glib::Propagation::Proceed
        });

        root.append(&buffbar);
        root.append(&seekbar);

        // Controls row
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        row.set_margin_top(2);
        row.set_margin_bottom(8);
        row.set_margin_start(8);
        row.set_margin_end(8);

        let queue_button = gtk::ToggleButton::builder()
            .icon_name("view-list-symbolic")
            .tooltip_text("Queue")
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        row.append(&queue_button);

        // Song details
        let details_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        details_box.set_hexpand(true);
        details_box.set_valign(gtk::Align::Center);

        let thumb_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        thumb_box.add_css_class("player-thumbnail-box");
        thumb_box.set_visible(false);
        thumb_box.set_valign(gtk::Align::Center);

        let thumb_image = gtk::Image::new();
        thumb_image.add_css_class("player-thumbnail-image");
        thumb_image.set_pixel_size(32);
        thumb_box.append(&thumb_image);

        let info_box = gtk::Box::new(gtk::Orientation::Vertical, 1);
        info_box.set_valign(gtk::Align::Center);

        let title_link = gtk::LinkButton::builder().label("").build();
        title_link.add_css_class("title-link");
        title_link.set_halign(gtk::Align::Start);
        if let Some(child) = title_link.child().and_then(|c| c.downcast::<gtk::Label>().ok()) {
            child.set_ellipsize(gtk::pango::EllipsizeMode::End);
            child.set_xalign(0.0);
        }

        let artist_label = gtk::Label::builder()
            .label("")
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        artist_label.add_css_class("caption");
        artist_label.add_css_class("dim-label");

        info_box.append(&title_link);
        info_box.append(&artist_label);

        let like_btn = gtk::Button::builder()
            .icon_name("non-starred-symbolic")
            .has_frame(false)
            .tooltip_text("Like")
            .valign(gtk::Align::Center)
            .visible(false)
            .build();

        details_box.append(&thumb_box);
        details_box.append(&info_box);
        details_box.append(&like_btn);
        row.append(&details_box);

        // Playback mode selector popover
        let mode_btn = gtk::MenuButton::builder()
            .icon_name("media-playlist-consecutive-symbolic")
            .tooltip_text("Playback Mode")
            .valign(gtk::Align::Center)
            .halign(gtk::Align::End)
            .build();
        let mode_pop = gtk::Popover::new();
        let mode_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
        mode_box.set_margin_top(6);
        mode_box.set_margin_bottom(6);
        mode_box.set_margin_start(6);
        mode_box.set_margin_end(6);

        let defs = [
            (PlaybackMode::Normal, "Normal Playback"),
            (PlaybackMode::LoopSong, "Repeat Song"),
            (PlaybackMode::LoopQueue, "Repeat Queue"),
            (PlaybackMode::Radio, "Autoplay Similar"),
        ];
        let mut checks: Vec<(PlaybackMode, gtk::CheckButton)> = Vec::new();
        let mut group_anchor: Option<gtk::CheckButton> = None;
        let updating_mode = Rc::new(RefCell::new(false));

        for (mode, label) in defs {
            let cb = gtk::CheckButton::with_label(label);
            if let Some(ref anchor) = group_anchor {
                cb.set_group(Some(anchor));
            } else {
                group_anchor = Some(cb.clone());
            }
            let p_m = player.clone();
            let um = updating_mode.clone();
            let pop_c = mode_pop.clone();
            let mb = mode_btn.clone();
            cb.connect_toggled(move |btn| {
                if *um.borrow() || !btn.is_active() {
                    return;
                }
                p_m.set_mode(mode);
                mb.set_icon_name(mode_icon_name(mode));
                pop_c.popdown();
            });
            mode_box.append(&cb);
            checks.push((mode, cb));
        }
        mode_pop.set_child(Some(&mode_box));
        mode_btn.set_popover(Some(&mode_pop));
        row.append(&mode_btn);

        // Prev / Play-Pause / Spinner / Next
        let prev_btn = gtk::Button::builder()
            .icon_name("media-skip-backward-symbolic")
            .tooltip_text("Previous")
            .valign(gtk::Align::Center)
            .build();
        let p_prev = player.clone();
        prev_btn.connect_clicked(move |_| p_prev.previous());
        row.append(&prev_btn);

        let play_spinner = adw::Spinner::new();
        play_spinner.set_margin_start(9);
        play_spinner.set_margin_end(9);
        play_spinner.set_valign(gtk::Align::Center);
        play_spinner.set_visible(false);
        row.append(&play_spinner);

        let play_btn = gtk::Button::builder()
            .icon_name("media-playback-start-symbolic")
            .tooltip_text("Play")
            .valign(gtk::Align::Center)
            .build();
        let p_play = player.clone();
        play_btn.connect_clicked(move |_| p_play.toggle_pause());
        row.append(&play_btn);

        let next_btn = gtk::Button::builder()
            .icon_name("media-skip-forward-symbolic")
            .tooltip_text("Next")
            .valign(gtk::Align::Center)
            .build();
        let p_next = player.clone();
        next_btn.connect_clicked(move |_| p_next.next(true));
        row.append(&next_btn);

        // Volume ScaleButton (corrected icon order!)
        let volume_btn = gtk::ScaleButton::builder()
            .value(linear_to_cubic(player.volume()))
            .icons([
                "audio-volume-muted-symbolic",
                "audio-volume-low-symbolic",
                "audio-volume-medium-symbolic",
                "audio-volume-high-symbolic",
            ])
            .tooltip_text("Volume")
            .valign(gtk::Align::Center)
            .build();
        volume_btn.set_adjustment(&gtk::Adjustment::new(
            linear_to_cubic(player.volume()),
            0.0,
            1.0,
            0.02,
            0.1,
            0.0,
        ));

        let updating_volume = Rc::new(RefCell::new(false));
        let p_vol = player.clone();
        let uv = updating_volume.clone();
        volume_btn.connect_value_changed(move |_, val| {
            if *uv.borrow() {
                return;
            }
            p_vol.set_volume(cubic_to_linear(val));
        });
        row.append(&volume_btn);

        root.append(&row);

        let current_song: Rc<RefCell<Option<Arc<Song>>>> = Rc::new(RefCell::new(None));
        let cs_like = current_song.clone();
        let lb_like = like_btn.clone();
        let yt_like = yt.clone();
        like_btn.connect_clicked(move |_| {
            if let Some(song) = cs_like.borrow().clone() {
                let liked = likes::toggle_like(&yt_like, song);
                apply_like_state(&lb_like, liked);
            }
        });

        let bar = Self {
            widget: root,
            queue_button,
            buffbar,
            seekbar,
            thumb_box,
            thumb_image,
            title_link,
            artist_label,
            like_btn,
            play_btn,
            play_spinner,
            volume_btn,
            mode_checks: Rc::new(checks),
            current_song,
            updating_volume,
            updating_mode,
            yt,
        };
        bar.set_mode(player.mode());
        bar
    }

    pub fn set_song(&self, song: Option<Arc<Song>>) {
        let same = match (&*self.current_song.borrow(), &song) {
            (Some(a), Some(b)) => a.yt_id == b.yt_id,
            (None, None) => true,
            _ => false,
        };
        *self.current_song.borrow_mut() = song.clone();

        let Some(s) = song else {
            self.title_link.set_label("");
            self.artist_label.set_label("");
            self.thumb_box.set_visible(false);
            self.like_btn.set_visible(false);
            return;
        };

        self.title_link.set_label(&s.title);
        self.title_link
            .set_uri(&format!("https://music.youtube.com/watch?v={}", s.yt_id));
        self.artist_label.set_label(&s.author.name);
        self.like_btn.set_visible(true);
        apply_like_state(&self.like_btn, likes::is_liked(&s.yt_id));

        if !same {
            self.thumb_box.set_visible(false);
            let expected_id = s.yt_id.clone();
            let cs = self.current_song.clone();
            let tb = self.thumb_box.clone();
            let ti = self.thumb_image.clone();
            load_scaled_pixbuf_async(s.yt_id.clone(), s.thumbnail.clone(), 32, move |tex| {
                if cs.borrow().as_ref().is_some_and(|c| c.yt_id == expected_id) {
                    if let Some(t) = tex {
                        ti.set_paintable(Some(&t));
                        tb.set_visible(true);
                    } else {
                        tb.set_visible(false);
                    }
                }
            });
        }
    }

    pub fn set_state(&self, state: PlaybackState, paused: bool) {
        match state {
            PlaybackState::Loading => {
                self.play_spinner.set_visible(true);
                self.play_btn.set_visible(false);
                self.seekbar.set_sensitive(false);
            }
            PlaybackState::Playing => {
                self.play_spinner.set_visible(false);
                self.play_btn.set_visible(true);
                self.seekbar.set_sensitive(true);
                self.set_paused(paused);
            }
            PlaybackState::None => {
                self.play_spinner.set_visible(false);
                self.play_btn.set_visible(true);
                self.seekbar.set_sensitive(false);
                self.play_btn.set_icon_name("media-playback-start-symbolic");
                self.play_btn.set_tooltip_text(Some("Play"));
            }
        }
    }

    pub fn set_paused(&self, paused: bool) {
        if paused {
            self.play_btn.set_icon_name("media-playback-start-symbolic");
            self.play_btn.set_tooltip_text(Some("Play"));
        } else {
            self.play_btn.set_icon_name("media-playback-pause-symbolic");
            self.play_btn.set_tooltip_text(Some("Pause"));
        }
    }

    pub fn set_progress(&self, frac: f64) {
        self.seekbar.set_value(frac.clamp(0.0, 1.0));
    }

    pub fn set_buffering(&self, frac: f64) {
        self.buffbar.set_fraction(frac.clamp(0.0, 1.0));
    }

    pub fn set_volume(&self, linear: f64) {
        *self.updating_volume.borrow_mut() = true;
        self.volume_btn.set_value(linear_to_cubic(linear));
        *self.updating_volume.borrow_mut() = false;
    }

    pub fn set_mode(&self, mode: PlaybackMode) {
        *self.updating_mode.borrow_mut() = true;
        for (m, cb) in self.mode_checks.iter() {
            if *m == mode {
                cb.set_active(true);
            }
        }
        *self.updating_mode.borrow_mut() = false;
    }

    pub fn refresh_like_status(&self) {
        if let Some(song) = self.current_song.borrow().as_ref() {
            apply_like_state(&self.like_btn, likes::is_liked(&song.yt_id));
        }
    }

    pub fn yt(&self) -> &YtClient {
        &self.yt
    }
}

fn apply_like_state(btn: &gtk::Button, liked: bool) {
    if liked {
        btn.set_icon_name("starred-symbolic");
        btn.set_tooltip_text(Some("Unlike"));
        btn.add_css_class("accent");
    } else {
        btn.set_icon_name("non-starred-symbolic");
        btn.set_tooltip_text(Some("Like"));
        btn.remove_css_class("accent");
    }
}

fn mode_icon_name(mode: PlaybackMode) -> &'static str {
    match mode {
        PlaybackMode::Normal => "media-playlist-consecutive-symbolic",
        PlaybackMode::LoopSong => "media-playlist-repeat-song-symbolic",
        PlaybackMode::LoopQueue => "media-playlist-repeat-symbolic",
        PlaybackMode::Radio => "audio-radio-symbolic",
    }
}

fn linear_to_cubic(linear: f64) -> f64 {
    gstreamer_audio::StreamVolume::convert_volume(
        StreamVolumeFormat::Linear,
        StreamVolumeFormat::Cubic,
        linear.clamp(0.0, 1.0),
    )
}

fn cubic_to_linear(cubic: f64) -> f64 {
    gstreamer_audio::StreamVolume::convert_volume(
        StreamVolumeFormat::Cubic,
        StreamVolumeFormat::Linear,
        cubic.clamp(0.0, 1.0),
    )
}
