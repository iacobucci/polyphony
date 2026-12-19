use crate::constants::{FLATPAK_LEGACY_APP_ID, LEGACY_DIR_NAME};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Returns `~/.config/monophony` (skipping flatpak `.var/app/` sandboxes if present).
pub fn config_dir() -> PathBuf {
    let base = match std::env::var_os("XDG_CONFIG_HOME") {
        Some(val) if !val.is_empty() => {
            let p = PathBuf::from(val);
            if p.to_string_lossy().contains("/.var/app/") {
                home_dir().join(".config")
            } else {
                p
            }
        }
        _ => home_dir().join(".config"),
    };
    let dir = base.join(LEGACY_DIR_NAME);
    let _ = fs::create_dir_all(&dir);
    dir
}

/// Returns `$XDG_DATA_HOME/monophony` (default `~/.local/share/monophony`).
pub fn downloads_dir() -> PathBuf {
    let base = match std::env::var_os("XDG_DATA_HOME") {
        Some(val) if !val.is_empty() => PathBuf::from(val),
        _ => home_dir().join(".local/share"),
    };
    let dir = base.join(LEGACY_DIR_NAME);
    let _ = fs::create_dir_all(&dir);
    dir
}

/// Returns `$XDG_RUNTIME_DIR/monophony/downloads` (fallback `/var/tmp/monophony/downloads`).
pub fn download_temp_dir() -> PathBuf {
    let base = match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(val) if !val.is_empty() => PathBuf::from(val),
        _ => PathBuf::from("/var/tmp"),
    };
    let dir = base.join(LEGACY_DIR_NAME).join("downloads");
    let _ = fs::create_dir_all(&dir);
    dir
}

/// Returns primary cache dir `$XDG_CACHE_HOME/monophony` (default `~/.cache/monophony`).
pub fn cache_dir() -> PathBuf {
    let base = match std::env::var_os("XDG_CACHE_HOME") {
        Some(val) if !val.is_empty() => PathBuf::from(val),
        _ => home_dir().join(".cache"),
    };
    let dir = base.join(LEGACY_DIR_NAME);
    let _ = fs::create_dir_all(&dir);
    dir
}

/// Returns the existing Python Flatpak cache dir used as a read-only fallback.
pub fn flatpak_cache_dir() -> Option<PathBuf> {
    let dir = home_dir()
        .join(".var/app")
        .join(FLATPAK_LEGACY_APP_ID)
        .join("cache")
        .join(LEGACY_DIR_NAME);
    if dir.is_dir() { Some(dir) } else { None }
}

pub fn audio_cache_dir() -> PathBuf {
    let dir = cache_dir().join("audio_cache");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn thumbnails_cache_dir() -> PathBuf {
    let dir = cache_dir().join("thumbnails_cache");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn flatpak_audio_cache_dir() -> Option<PathBuf> {
    let d = flatpak_cache_dir()?.join("audio_cache");
    if d.is_dir() { Some(d) } else { None }
}

pub fn flatpak_thumbnails_cache_dir() -> Option<PathBuf> {
    let d = flatpak_cache_dir()?.join("thumbnails_cache");
    if d.is_dir() { Some(d) } else { None }
}

pub fn runtime_log_path() -> PathBuf {
    let base = match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(val) if !val.is_empty() => PathBuf::from(val),
        _ => std::env::temp_dir(),
    };
    let dir = base.join(LEGACY_DIR_NAME);
    let _ = fs::create_dir_all(&dir);
    dir.join("polyphony.log")
}

/// Resolves symlinks when the destination exists so atomic rename updates the target
/// instead of replacing the symlink with a regular file.
pub fn resolve_symlink_target(path: &Path) -> PathBuf {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
        }
        _ => path.to_path_buf(),
    }
}

/// Atomically writes bytes while preserving symlinks.
pub fn atomic_write_bytes(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let target = resolve_symlink_target(path);
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;

    let fname = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let tmp_path = parent.join(format!(".{fname}.tmp.{pid}.{seq}"));

    let write_res = (|| -> std::io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(data)?;
        file.flush()?;
        let _ = file.sync_all();
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, &target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

/// Atomically serializes JSON with tab indentation (matching Monophony style) and symlink safety.
pub fn atomic_write_json<T: Serialize + ?Sized>(path: &Path, value: &T) -> anyhow::Result<()> {
    let mut buf = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b"\t");
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, formatter);
    value.serialize(&mut ser)?;
    buf.push(b'\n');
    atomic_write_bytes(path, &buf)?;
    Ok(())
}

pub fn atomic_write_json_compact<T: Serialize + ?Sized>(
    path: &Path,
    value: &T,
) -> anyhow::Result<()> {
    let data = serde_json::to_vec(value)?;
    atomic_write_bytes(path, &data)?;
    Ok(())
}

pub fn read_json_or_default<T: DeserializeOwned + Default>(path: &Path) -> T {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
        Err(_) => T::default(),
    }
}

pub fn read_json_value(path: &Path) -> Option<serde_json::Value> {
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn atomic_write_preserves_symlink() {
        let base = std::env::temp_dir().join(format!("polyphony_sym_test_{}", fastrand::u64(..)));
        let real_dir = base.join("real");
        let link_dir = base.join("link");
        fs::create_dir_all(&real_dir).unwrap();
        fs::create_dir_all(&link_dir).unwrap();

        let real_file = real_dir.join("playlists.json");
        let link_file = link_dir.join("playlists.json");
        fs::write(&real_file, b"{}").unwrap();
        symlink(&real_file, &link_file).unwrap();

        let payload = serde_json::json!({"Rock": {"contents": []}});
        atomic_write_json(&link_file, &payload).unwrap();

        assert!(
            fs::symlink_metadata(&link_file)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        let written: serde_json::Value =
            serde_json::from_slice(&fs::read(&real_file).unwrap()).unwrap();
        assert_eq!(written, payload);

        let _ = fs::remove_dir_all(&base);
    }
}
