use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;

/// Duration string compatible with Monophony's JSON format (e.g. "3:42" or "0:03:42").
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TimeString(pub String);

impl TimeString {
    pub fn from_string(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    pub fn from_seconds(seconds: u64) -> Self {
        let h = seconds / 3600;
        let m = (seconds % 3600) / 60;
        let s = seconds % 60;
        Self(format!("{h}:{m:02}:{s:02}"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn as_seconds(&self) -> u64 {
        let trimmed = self.0.trim();
        if trimmed.is_empty() {
            return 0;
        }
        let parts: Vec<&str> = trimmed.split(':').collect();
        let mut secs: u64 = 0;
        for (idx, part) in parts.iter().rev().take(3).enumerate() {
            if let Ok(val) = part.trim().parse::<u64>() {
                let mul = match idx {
                    0 => 1,
                    1 => 60,
                    _ => 3600,
                };
                secs = secs.saturating_add(val.saturating_mul(mul));
            }
        }
        secs
    }

    pub fn display_compact(&self) -> String {
        let secs = self.as_seconds();
        if secs == 0 {
            return String::new();
        }
        let h = secs / 3600;
        let m = (secs % 3600) / 60;
        let s = secs % 60;
        if h > 0 {
            format!("{h}:{m:02}:{s:02}")
        } else {
            format!("{m}:{s:02}")
        }
    }
}

impl fmt::Display for TimeString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for TimeString {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for TimeString {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Str(String),
            Num(u64),
            Null,
        }
        match Raw::deserialize(deserializer)? {
            Raw::Str(s) => Ok(Self(s)),
            Raw::Num(n) => Ok(Self::from_seconds(n)),
            Raw::Null => Ok(Self::default()),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artist {
    #[serde(default)]
    pub name: String,
    #[serde(default, rename = "id")]
    pub yt_id: String,
    #[serde(default)]
    pub radio_id: String,
}

impl Artist {
    pub fn new(name: impl Into<String>, yt_id: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            yt_id: yt_id.into(),
            radio_id: String::new(),
        }
    }
}

/// Wire format matching Monophony's `Song.serialize()`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Song {
    pub title: String,
    pub author: Artist,
    pub length: TimeString,
    pub thumbnail: String,
    pub yt_id: String,
}

#[derive(Serialize, Deserialize)]
struct SongWire {
    #[serde(default)]
    title: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    author_id: String,
    #[serde(default)]
    length: TimeString,
    #[serde(default)]
    thumbnail: String,
    #[serde(default)]
    id: String,
}

impl Serialize for Song {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        SongWire {
            title: self.title.clone(),
            author: self.author.name.clone(),
            author_id: self.author.yt_id.clone(),
            length: self.length.clone(),
            thumbnail: self.thumbnail.clone(),
            id: self.yt_id.clone(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Song {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = SongWire::deserialize(deserializer)?;
        Ok(Self {
            title: wire.title,
            author: Artist::new(wire.author, wire.author_id),
            length: wire.length,
            thumbnail: wire.thumbnail,
            yt_id: wire.id,
        })
    }
}

impl Song {
    pub fn from_id(yt_id: impl Into<String>) -> Self {
        let id = yt_id.into();
        Self {
            title: id.clone(),
            yt_id: id,
            ..Default::default()
        }
    }

    pub fn subtitle(&self) -> String {
        let len = self.length.display_compact();
        if len.is_empty() {
            self.author.name.clone()
        } else if self.author.name.is_empty() {
            len
        } else {
            format!("{len} {}", self.author.name)
        }
    }
}

/// Wire format matching Monophony's `Group.serialize()`.
#[derive(Debug, Clone, Default)]
pub struct Group {
    pub title: String,
    pub author: Artist,
    pub songs: Vec<Arc<Song>>,
    pub yt_id: String,
    pub radio_id: String,
    pub is_favorite: bool,
    pub thumbnail: String,
}

#[derive(Serialize, Deserialize)]
struct GroupWire {
    #[serde(default)]
    title: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    author_id: String,
    #[serde(default)]
    contents: Vec<Song>,
    #[serde(default)]
    id: String,
}

impl Serialize for Group {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        GroupWire {
            title: self.title.clone(),
            author: self.author.name.clone(),
            author_id: self.author.yt_id.clone(),
            contents: self.songs.iter().map(|s| (**s).clone()).collect(),
            id: self.yt_id.clone(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Group {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = GroupWire::deserialize(deserializer)?;
        let mut g = Self {
            title: wire.title,
            author: Artist::new(wire.author, wire.author_id),
            songs: Vec::new(),
            yt_id: wire.id,
            radio_id: String::new(),
            is_favorite: false,
            thumbnail: String::new(),
        };
        g.set_songs_dedup(wire.contents.into_iter().map(Arc::new));
        Ok(g)
    }
}

impl Group {
    pub fn with_songs(title: impl Into<String>, songs: impl IntoIterator<Item = Arc<Song>>) -> Self {
        let mut g = Self {
            title: title.into(),
            ..Default::default()
        };
        g.set_songs_dedup(songs);
        g
    }

    pub fn single_song(song: Arc<Song>) -> Self {
        Self {
            songs: vec![song],
            ..Default::default()
        }
    }

    /// Deduplicates by non-empty `yt_id` in O(n) preserving insertion order.
    pub fn set_songs_dedup(&mut self, songs: impl IntoIterator<Item = Arc<Song>>) {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for song in songs {
            if song.yt_id.is_empty() {
                continue;
            }
            if seen.insert(song.yt_id.clone()) {
                out.push(song);
            }
        }
        self.songs = out;
    }

    pub fn total_seconds(&self) -> u64 {
        self.songs.iter().map(|s| s.length.as_seconds()).sum()
    }

    pub fn total_duration_string(&self) -> String {
        TimeString::from_seconds(self.total_seconds()).0
    }

    pub fn subtitle(&self) -> String {
        let secs = self.total_seconds();
        let dur = if secs > 0 {
            TimeString::from_seconds(secs).0
        } else {
            String::new()
        };
        if dur.is_empty() {
            self.author.name.clone()
        } else if self.author.name.is_empty() {
            dur
        } else {
            format!("{dur} {}", self.author.name)
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum PlaybackMode {
    #[default]
    Normal = 0,
    LoopSong = 1,
    LoopQueue = 2,
    Radio = 3,
}

impl PlaybackMode {
    pub fn from_u8(val: u8) -> Self {
        match val {
            1 => Self::LoopSong,
            2 => Self::LoopQueue,
            3 => Self::Radio,
            _ => Self::Normal,
        }
    }

    pub fn as_u8(self) -> u8 {
        self as u8
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum PlaybackState {
    #[default]
    None = 0,
    Playing = 1,
    Loading = 2,
}

#[derive(Debug, Clone, Default)]
pub struct RadioChip {
    pub title: String,
    pub params: String,
    pub playlist_id: String,
    pub is_selected: bool,
}

#[derive(Debug, Clone)]
pub enum SearchItem {
    Song(Arc<Song>),
    Group(Group),
    Artist(Artist),
}

#[derive(Debug, Clone, Default)]
pub struct SearchResults {
    pub top_result: Option<SearchItem>,
    pub songs: Vec<Arc<Song>>,
    pub videos: Vec<Arc<Song>>,
    pub albums: Vec<Group>,
    pub playlists: Vec<Group>,
    pub artists: Vec<Artist>,
}

impl SearchResults {
    pub fn is_empty(&self) -> bool {
        self.top_result.is_none()
            && self.songs.is_empty()
            && self.videos.is_empty()
            && self.albums.is_empty()
            && self.playlists.is_empty()
            && self.artists.is_empty()
    }
}

#[derive(Debug, Clone)]
pub struct SuggestionItem {
    pub kind: SuggestionKind,
    pub title: String,
    pub subtitle: String,
    pub yt_id: String,
    pub thumbnail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuggestionKind {
    Song,
    Album,
    Playlist,
    Artist,
}

#[derive(Debug, Clone, Default)]
pub struct SearchSuggestions {
    pub queries: Vec<String>,
    pub items: Vec<SuggestionItem>,
}

#[derive(Debug, Clone, Default)]
pub struct WatchNextResult {
    pub tracks: Vec<Arc<Song>>,
    pub chips: Vec<RadioChip>,
    pub continuation: Option<String>,
    pub title: Option<String>,
    pub related_browse_id: Option<String>,
    pub lyrics_browse_id: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct LyricsResult {
    pub lyrics: String,
    pub source: Option<String>,
}

#[derive(Debug, Clone)]
pub struct HomeFeedSection {
    pub title: String,
    pub items: Vec<SearchItem>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn song_roundtrip_matches_python_schema() {
        let json = r#"{
            "title": "Autumn Leaves",
            "author": "Eddie Higgins Trio",
            "author_id": "UC123",
            "length": "4:39",
            "thumbnail": "https://example.com/a.jpg",
            "id": "fKIqKvSKJfc"
        }"#;
        let song: Song = serde_json::from_str(json).unwrap();
        assert_eq!(song.yt_id, "fKIqKvSKJfc");
        assert_eq!(song.author.name, "Eddie Higgins Trio");
        assert_eq!(song.author.yt_id, "UC123");
        assert_eq!(song.length.as_seconds(), 279);
        assert_eq!(song.length.display_compact(), "4:39");

        let back: serde_json::Value = serde_json::to_value(&song).unwrap();
        assert_eq!(back["id"], "fKIqKvSKJfc");
        assert_eq!(back["author"], "Eddie Higgins Trio");
        assert_eq!(back["author_id"], "UC123");
        assert_eq!(back["length"], "4:39");
    }

    #[test]
    fn group_deduplicates_preserving_order() {
        let s1 = Arc::new(Song::from_id("aaa"));
        let s2 = Arc::new(Song::from_id("bbb"));
        let s3 = Arc::new(Song::from_id("aaa"));
        let s_empty = Arc::new(Song::default());
        let g = Group::with_songs("Test", [s1, s_empty, s2, s3]);
        let ids: Vec<&str> = g.songs.iter().map(|s| s.yt_id.as_str()).collect();
        assert_eq!(ids, vec!["aaa", "bbb"]);
    }

    #[test]
    fn timestring_parses_hms_and_ms() {
        assert_eq!(TimeString::from_string("1:02:03").as_seconds(), 3723);
        assert_eq!(TimeString::from_string("0:00:00").as_seconds(), 0);
        assert_eq!(TimeString::from_string("3:45").as_seconds(), 225);
        assert_eq!(TimeString::from_seconds(3723).as_str(), "1:02:03");
    }
}
