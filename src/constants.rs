pub const VERSION: &str = env!("CARGO_PKG_VERSION");

// Polyphony identity (dedicated App ID for side-by-side operation with Python Flatpak)
pub const APP_ID: &str = "io.github.iacobucci.Polyphony";
pub const DISPLAY_NAME: &str = "Polyphony";
pub const MPRIS_BUS_NAME: &str = "org.mpris.MediaPlayer2.Polyphony";
pub const MPRIS_OBJECT_PATH: &str = "/org/mpris/MediaPlayer2";
pub const SEARCH_PROVIDER_BUS_NAME: &str = "io.github.iacobucci.Polyphony.SearchProvider";
pub const SEARCH_PROVIDER_PATH: &str = "/io/github/iacobucci/Polyphony/SearchProvider";

// Reuse Monophony XDG directories & config keys
pub const LEGACY_DIR_NAME: &str = "monophony";
pub const FLATPAK_LEGACY_APP_ID: &str = "io.gitlab.zehkira.Monophony";

// UI dimensions
pub const MIN_WIDTH: i32 = 360;
pub const MIN_HEIGHT: i32 = 360;
pub const DEFAULT_WIDTH: i32 = 720;
pub const DEFAULT_HEIGHT: i32 = 600;
pub const SPLIT_VIEW_BREAKPOINT: &str = "max-width: 700px";

// Cache & limits
pub const URI_CACHE_TTL_SECS: u64 = 14_400; // 4 hours safety margin before ~6h YT expiry
pub const SEARCH_CACHE_TTL_SECS: u64 = 300; // 5 minutes
pub const SEARCH_CACHE_MAX_ENTRIES: usize = 50;
pub const MAX_RECENT_SONGS: usize = 15;
pub const MAX_LOG_ENTRIES: usize = 5000;
pub const DEFAULT_AUDIO_CACHE_MB: u64 = 1000;
pub const DEFAULT_THUMBNAIL_CACHE_MB: u64 = 500;
pub const DEFAULT_PREFETCH_COUNT: usize = 2;

// YouTube / OAuth / InnerTube constants
pub const YTM_DOMAIN: &str = "https://music.youtube.com";
pub const YTM_BASE_API: &str = "https://music.youtube.com/youtubei/v1/";
pub const YT_DATA_API_BASE: &str = "https://www.googleapis.com/youtube/v3/";
pub const YTM_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:88.0) Gecko/20100101 Firefox/88.0";
pub const OAUTH_CODE_URL: &str = "https://www.youtube.com/o/oauth2/device/code";
pub const OAUTH_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
pub const OAUTH_SCOPE: &str = "https://www.googleapis.com/auth/youtube";
pub const OAUTH_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:88.0) Gecko/20100101 Firefox/88.0 Cobalt/Version";

pub const TVHTML5_CLIENT_NAME: &str = "TVHTML5";
pub const TVHTML5_CLIENT_VERSION: &str = "7.20260828.00.00";
pub const WEB_REMIX_CLIENT_NAME: &str = "WEB_REMIX";
pub const WEB_REMIX_CLIENT_VERSION: &str = "1.20250610.01.00";
pub const WEB_REMIX_CLIENT_NAME_ID: &str = "67";
pub const TVHTML5_CLIENT_NAME_ID: &str = "7";
pub const YTM_INNER_TUBE_KEY: &str = "AIzaSyC9XL3ZjWddXya6X74dJoCTL-WEYFDNX30";

pub const AUDIO_CACHE_EXTS: &[&str] = &[".m4a", ".opus", ".mp3", ".webm"];
pub const THUMBNAIL_CACHE_EXTS: &[&str] = &[".jpg", ".png", ".webp"];
