pub mod app;
pub mod dialogs;
pub mod pages;
pub mod player_bar;
pub mod queue_sidebar;
pub mod rows;
pub mod search_bar;
pub mod style;

use crate::models::{Artist, Group, Song};
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone)]
pub enum UiAction {
    Play(Arc<Song>, Group),
    QueueSongs(Vec<Arc<Song>>),
    StartRadio {
        song: Option<Arc<Song>>,
        group: Option<Group>,
        artist: Option<Artist>,
    },
    AddToPlaylists(Group),
    ViewArtist(Artist),
    DownloadSongs(Vec<Arc<Song>>),
    UndownloadSong(Arc<Song>),
    UnqueueSong(String),
    MoveQueueSong(usize, usize),
    ShuffleQueue,
    ClearQueue,
    ShowLyrics,
    ImportGroup(Group),
    RenamePlaylist(String),
    DeleteLocalPlaylist(String),
    DeleteExternalPlaylist(String),
    RemoveSongFromPlaylist { playlist: String, yt_id: String },
    MoveSongInPlaylist { playlist: String, from: usize, to: usize },
    ToggleFavoritePlaylist(String),
    RefreshLibrary,
    ClearRecents,
    SyncDownloads,
    Search(String, Option<String>),
    ShowAccount,
    ShowSettings,
    ShowLogs,
    ShowAbout,
}

pub type ActionHandler = Rc<dyn Fn(UiAction)>;

pub fn escape_markup(s: &str) -> String {
    gtk::glib::markup_escape_text(s).to_string()
}

pub fn load_scaled_pixbuf_async(
    yt_id: String,
    url: String,
    size: i32,
    on_ready: impl FnOnce(Option<gtk::gdk::Texture>) + 'static,
) {
    let (tx, rx) = async_channel::bounded::<Option<std::path::PathBuf>>(1);
    crate::priority::spawn(async move {
        let path = if let Some(p) = crate::cache::get_cached_thumbnail(&yt_id) {
            Some(p)
        } else if !url.is_empty() {
            crate::cache::fetch_thumbnail(&yt_id, &url).await
        } else {
            None
        };
        let _ = tx.send(path).await;
    });

    gtk::glib::spawn_future_local(async move {
        if let Ok(Some(path)) = rx.recv().await
            && let Ok(pixbuf) = gtk::gdk_pixbuf::Pixbuf::from_file_at_scale(&path, size, size, false)
        {
            let tex = gtk::gdk::Texture::for_pixbuf(&pixbuf);
            on_ready(Some(tex));
        } else {
            on_ready(None);
        }
    });
}
