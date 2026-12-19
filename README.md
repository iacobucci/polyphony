# Polyphony

![](./data/icons/io.github.iacobucci.Polyphony-symbolic.svg)

A fast, lightweight, native **Rust** rewrite of [Monophony](https://gitlab.com/zehkira/monophony) built with **GTK4**, **Libadwaita**, **GStreamer** (`playbin3`), **Tokio**, **Reqwest**, and **zbus**.

Designed to dramatically lower CPU and memory usage compared to the Python version while reusing the exact same configuration files and keys (`~/.config/monophony/`).

## Key Features

- **Native InnerTube Streaming**: Resolves direct audio streams (`VISIONOS 1.02` + cached `visitorData`) in pure Rust with zero subprocesses. Falls back to cancelable, serialized on-demand `yt-dlp` only when needed.
- **Full Monophony Config Compatibility**: Reuses `~/.config/monophony/` (`settings.json`, `oauth.json`, `playlists.json`, `external-playlists.json`, `downloads.json`, `liked.json`, `recent-songs.json`, `recommendations.json`) with symlink-safe atomic JSON writes.
- **Cache Fallback**: Writes new cache entries to `$XDG_CACHE_HOME/monophony/` and transparently falls back to existing Flatpak cache (`~/.var/app/io.gitlab.zehkira.Monophony/cache/monophony/`).
- **Endless Radio & Queue**: Autoplay similar tracks, continuation prefetching, shuffle, drag-and-drop reordering, and bounded retry handling.
- **Account & Sync**: Google/YouTube Music OAuth device flow, auto token refresh, two-way playlist sync (with full pagination), likes (`LM`), and lyrics viewer.
- **Desktop Integration**: MPRIS2 (`org.mpris.MediaPlayer2.Polyphony`) and GNOME Shell Overview Search Provider (`io.github.iacobucci.Polyphony.SearchProvider`).

## Building from Source

```bash
cargo build --release
```

Produces:
- `target/release/polyphony`
- `target/release/polyphony-search-provider`

## Installing on Arch Linux

An Arch Linux `PKGBUILD` is provided in [`packaging/arch/PKGBUILD`](packaging/arch/PKGBUILD), which installs both binaries, the `.desktop` entry, application icons, and the GNOME Shell search provider D-Bus files:

```bash
cd packaging/arch
makepkg -si
```

## License

Licensed under the [0BSD License](LICENSE). Based on Monophony by Zehkira and contributors.
