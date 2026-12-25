// Integrated Aura Music Player window, local library scanner, and headless Pepper control bridge.

use lofty::file::AudioFile;
use lofty::prelude::{Accessor, TaggedFileExt};
use lofty::tag::ItemKey;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::UNIX_EPOCH;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};
use walkdir::WalkDir;

pub const MUSIC_LABEL: &str = "music";

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackMetadata {
    pub path: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub folder_name: String,
    pub duration_secs: u64,
    pub cover_path: Option<String>,
    pub cover_data_url: Option<String>,
    pub lyrics: Option<String>,
}

const AUDIO_EXTENSIONS: &[&str] = &["mp3", "wav", "flac", "ogg", "m4a", "aac", "opus"];

fn is_audio_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| AUDIO_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn cover_cache_dir() -> &'static PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(|p| PathBuf::from(p).join("AuraMusicPlayer"))
            .unwrap_or_else(|| std::env::temp_dir().join("aura_music_player"));
        let dir = base.join("covers_v1");
        let _ = std::fs::create_dir_all(&dir);
        dir
    })
}

fn cache_embedded_cover(data: &[u8], mime: Option<&str>) -> Option<String> {
    if data.is_empty() {
        return None;
    }
    let ext = match mime.unwrap_or("image/jpeg").to_ascii_lowercase().as_str() {
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        _ => "jpg",
    };
    let filename = format!("{:016x}_{}.{}", fnv1a_64(data), data.len(), ext);
    let dest = cover_cache_dir().join(filename);
    if !dest.exists() {
        let tmp = dest.with_extension(format!("{}.{:?}.tmp", ext, std::thread::current().id()));
        if std::fs::write(&tmp, data).is_ok() {
            if std::fs::rename(&tmp, &dest).is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
        }
    }
    dest.exists().then(|| dest.to_string_lossy().to_string())
}

fn extract_metadata(path: &Path) -> TrackMetadata {
    let fallback_title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Unknown Track")
        .to_string();

    let mut title = fallback_title;
    let mut artist = String::from("Unknown Artist");
    let mut album = String::from("Local Library");
    let mut duration_secs: u64 = 0;
    let mut cover_path: Option<String> = None;

    if let Ok(tagged_file) = lofty::read_from_path(path) {
        duration_secs = tagged_file.properties().duration().as_secs();

        if let Some(tag) = tagged_file
            .primary_tag()
            .or_else(|| tagged_file.first_tag())
        {
            if let Some(t) = tag.title() {
                if !t.trim().is_empty() {
                    title = t.trim().to_string();
                }
            }
            if let Some(a) = tag.artist() {
                if !a.trim().is_empty() {
                    artist = a.trim().to_string();
                }
            }
            if let Some(al) = tag.album() {
                if !al.trim().is_empty() {
                    album = al.trim().to_string();
                }
            }
            if let Some(pic) = tag.pictures().first() {
                let mime = pic.mime_type().map(|m| m.as_str());
                cover_path = cache_embedded_cover(pic.data(), mime);
            }
        }
    }

    let folder_name = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("Local Music")
        .to_string();

    TrackMetadata {
        path: path.to_string_lossy().to_string(),
        title,
        artist,
        album,
        folder_name,
        duration_secs,
        cover_path,
        cover_data_url: None,
        lyrics: None,
    }
}

fn read_track_lyrics_sync(path: &Path) -> Option<String> {
    if let Ok(tagged_file) = lofty::read_from_path(path) {
        if let Some(tag) = tagged_file
            .primary_tag()
            .or_else(|| tagged_file.first_tag())
        {
            if let Some(lyr) = tag.get_string(&ItemKey::Lyrics) {
                if !lyr.trim().is_empty() {
                    return Some(lyr.trim().to_string());
                }
            }
        }
        for tag in tagged_file.tags() {
            if let Some(lyr) = tag.get_string(&ItemKey::Lyrics) {
                if !lyr.trim().is_empty() {
                    return Some(lyr.trim().to_string());
                }
            }
        }
    }

    let lrc_path = path.with_extension("lrc");
    if lrc_path.is_file() {
        if let Ok(raw_lrc) = std::fs::read_to_string(&lrc_path) {
            if !raw_lrc.trim().is_empty() {
                return Some(raw_lrc.trim().to_string());
            }
        }
    }
    None
}

#[tauri::command]
pub async fn get_track_lyrics(path: String) -> Option<String> {
    tauri::async_runtime::spawn_blocking(move || read_track_lyrics_sync(Path::new(&path)))
        .await
        .ok()
        .flatten()
}

fn file_stamp(path: &Path) -> Option<(u128, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some((mtime, meta.len()))
}

fn metadata_cache() -> &'static Mutex<HashMap<PathBuf, (u128, u64, TrackMetadata)>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, (u128, u64, TrackMetadata)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

#[tauri::command]
pub async fn scan_default_music_dirs() -> Vec<TrackMetadata> {
    tauri::async_runtime::spawn_blocking(|| {
        let mut dirs_to_scan = Vec::new();
        if let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")) {
            let home_path = PathBuf::from(home);
            for sub in ["Music", "Downloads"] {
                let candidate = home_path.join(sub);
                if candidate.exists() {
                    dirs_to_scan.push(candidate.to_string_lossy().to_string());
                }
            }
        }
        let d_music = PathBuf::from("D:\\Music");
        if d_music.exists() {
            dirs_to_scan.push(d_music.to_string_lossy().to_string());
        }
        scan_audio_paths_sync(dirs_to_scan)
    })
    .await
    .unwrap_or_default()
}

fn scan_audio_paths_sync(paths: Vec<String>) -> Vec<TrackMetadata> {
    let mut seen = HashSet::new();
    let mut audio_files = Vec::new();
    for raw in paths {
        let p = PathBuf::from(&raw);
        if p.is_file() && is_audio_file(&p) {
            if seen.insert(p.clone()) {
                audio_files.push(p);
            }
        } else if p.is_dir() {
            for entry in WalkDir::new(&p)
                .follow_links(false)
                .max_depth(6)
                .into_iter()
                .filter_map(|e| e.ok())
            {
                let ep = entry.path();
                if ep.is_file() && is_audio_file(ep) {
                    let owned = ep.to_path_buf();
                    if seen.insert(owned.clone()) {
                        audio_files.push(owned);
                    }
                }
            }
        }
    }

    if audio_files.is_empty() {
        return Vec::new();
    }

    let mut ordered_results: Vec<Option<TrackMetadata>> = vec![None; audio_files.len()];
    let mut uncached: Vec<(usize, PathBuf, Option<(u128, u64)>)> = Vec::new();

    {
        let cache = metadata_cache().lock().unwrap();
        for (idx, path) in audio_files.iter().enumerate() {
            let stamp = file_stamp(path);
            if let (Some((mtime, len)), Some((c_mtime, c_len, c_meta))) = (stamp, cache.get(path)) {
                if *c_mtime == mtime && *c_len == len {
                    let cover_ok = c_meta
                        .cover_path
                        .as_ref()
                        .map(|cp| Path::new(cp).exists())
                        .unwrap_or(true);
                    if cover_ok {
                        ordered_results[idx] = Some(c_meta.clone());
                        continue;
                    }
                }
            }
            uncached.push((idx, path.clone(), stamp));
        }
    }

    if !uncached.is_empty() {
        let parsed: Vec<(usize, PathBuf, Option<(u128, u64)>, TrackMetadata)> =
            if uncached.len() <= 2 {
                uncached
                    .into_iter()
                    .map(|(idx, p, stamp)| {
                        let meta = extract_metadata(&p);
                        (idx, p, stamp, meta)
                    })
                    .collect()
            } else {
                let workers = std::thread::available_parallelism()
                    .map(|n| n.get().min(6))
                    .unwrap_or(4)
                    .min(uncached.len());
                let cursor = AtomicUsize::new(0);
                let slice = &uncached;
                let mut chunks: Vec<Vec<(usize, PathBuf, Option<(u128, u64)>, TrackMetadata)>> =
                    Vec::with_capacity(workers);
                std::thread::scope(|s| {
                    let mut handles = Vec::with_capacity(workers);
                    for _ in 0..workers {
                        handles.push(s.spawn(|| {
                            let mut local = Vec::new();
                            loop {
                                let i = cursor.fetch_add(1, Ordering::Relaxed);
                                if i >= slice.len() {
                                    break;
                                }
                                let (idx, ref p, stamp) = slice[i];
                                let meta = extract_metadata(p);
                                local.push((idx, p.clone(), stamp, meta));
                            }
                            local
                        }));
                    }
                    for h in handles {
                        if let Ok(local) = h.join() {
                            chunks.push(local);
                        }
                    }
                });
                chunks.into_iter().flatten().collect()
            };

        let mut cache = metadata_cache().lock().unwrap();
        for (idx, path, stamp, meta) in parsed {
            if let Some((mtime, len)) = stamp {
                cache.insert(path, (mtime, len, meta.clone()));
            }
            ordered_results[idx] = Some(meta);
        }
    }

    ordered_results.into_iter().flatten().collect()
}

#[tauri::command]
pub async fn scan_audio_paths(paths: Vec<String>) -> Vec<TrackMetadata> {
    tauri::async_runtime::spawn_blocking(move || scan_audio_paths_sync(paths))
        .await
        .unwrap_or_default()
}

fn apply_native_backdrop(window: &tauri::WebviewWindow, _blur_px: u32, _opacity_pct: u32) {
    // Keep native effects disabled so transparent frameless rounded corners never bleed rectangular Acrylic.
    let _ = window.set_effects(None);
}

#[tauri::command]
pub fn set_window_backdrop(window: tauri::WebviewWindow, blur_px: u32, opacity_pct: u32) {
    apply_native_backdrop(&window, blur_px, opacity_pct);
}

fn music_page_url(app: &AppHandle) -> WebviewUrl {
    #[cfg(dev)]
    if let Some(mut base) = app.config().build.dev_url.clone() {
        base.set_path("/music.html");
        return WebviewUrl::External(base);
    }
    let _ = app;
    WebviewUrl::App("music.html".into())
}

/// Pre-creates the Aura Music Player window hidden in the background so Pepper
/// can control playback immediately without requiring the user to open the window.
pub fn create_window(app: &AppHandle) {
    if app.get_webview_window(MUSIC_LABEL).is_some() {
        return;
    }
    let url = music_page_url(app);
    match WebviewWindowBuilder::new(app, MUSIC_LABEL, url)
        .additional_browser_args(crate::BROWSER_ARGS)
        .title("Aura Music Player")
        .inner_size(1050.0, 650.0)
        .min_inner_size(860.0, 560.0)
        .decorations(false)
        .transparent(true)
        .resizable(true)
        .visible(false)
        .center()
        .shadow(false)
        .build()
    {
        Ok(win) => {
            apply_native_backdrop(&win, 32, 8);
            let this = win.clone();
            win.on_window_event(move |event| {
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    let _ = this.hide();
                }
            });
        }
        Err(err) => crate::log::line(format!("Music window failed: {err}")),
    }
}

pub fn show_window(app: &AppHandle) {
    let Some(win) = app.get_webview_window(MUSIC_LABEL) else {
        crate::log::line("Music window missing, creating it again");
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            create_window(&handle);
            if let Some(win) = handle.get_webview_window(MUSIC_LABEL) {
                let _ = win.show();
                let _ = win.set_focus();
                let _ = handle.emit_to(MUSIC_LABEL, "pepper-music-shown", ());
            }
        });
        return;
    };
    let _ = win.unminimize();
    let _ = win.show();
    let _ = win.set_focus();
    let _ = app.emit_to(MUSIC_LABEL, "pepper-music-shown", ());
}

#[tauri::command]
pub fn open_music_window(app: AppHandle) {
    show_window(&app);
}

#[tauri::command]
pub fn music_command(app: AppHandle, command: serde_json::Value) {
    if app.get_webview_window(MUSIC_LABEL).is_none() {
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            create_window(&handle);
            let _ = handle.emit_to(MUSIC_LABEL, "pepper-music-cmd", command);
        });
        return;
    }
    let _ = app.emit_to(MUSIC_LABEL, "pepper-music-cmd", command);
}
