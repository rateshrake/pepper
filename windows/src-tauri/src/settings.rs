// Preferences, stored as plain JSON in settings.json under platform::config_dir().
// Fields removed during cleanup are silently ignored on load thanks to
// `#[serde(rename_all = "camelCase", default)]`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub sound_enabled: bool,
    pub sound_volume: f64,
    pub auto_close_interval: f64,
    pub open_on_hover: bool,
    pub alerts_from_all_pills: bool,
    pub absence_interval: f64,
    pub active_integrations: Vec<String>,
    pub main_pill: String,
    pub screen: String,
    pub autostart: bool,
    pub hooks_installed: bool,
    pub shortcuts: crate::shortcuts::Bindings,
    pub mochi_outfit: String,
    pub pill_colors: BTreeMap<String, String>,
    pub language: String,
    pub desktop_mochi: DesktopMochiPref,
    pub show_clock: bool,
    pub closed_island: String,
    pub agy_approvals_enabled: bool,
    pub wa_confidence_threshold: f64,
    pub wa_visible_categories: Vec<String>,
    pub voice: VoicePref,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VoicePref {
    pub enabled: bool,
    pub model: String,
    pub wake_sensitivity: f64,
    pub live_partials: bool,
    pub idle_unload_mins: u32,
    pub threads: u32,
    pub slm_enabled: bool,
    pub slm_auto_execute: bool,
    pub slm_backend: String,
    pub slm_browser: String,
}

impl Default for VoicePref {
    fn default() -> Self {
        Self {
            enabled: false,
            model: "base.en".into(),
            wake_sensitivity: 0.5,
            live_partials: true,
            idle_unload_mins: 5,
            threads: 4,
            slm_enabled: true,
            slm_auto_execute: false,
            slm_backend: "auto".into(),
            slm_browser: "auto".into(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DesktopMochiPref {
    pub on_desktop: bool,
    pub spot: Option<DesktopSpot>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesktopSpot {
    pub x: f64,
    pub y: f64,
    pub space: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            sound_enabled: true,
            sound_volume: 0.12,
            auto_close_interval: 15.0,
            open_on_hover: false,
            alerts_from_all_pills: false,
            absence_interval: 180.0,
            active_integrations: vec![
                "agent_antigravity".into(),
                "agent_codex".into(),
                "agent_cursor".into(),
                "agent_gemini".into(),
                "agent_copilot".into(),
                "integration_whatsapp".into(),
                "integration_github".into(),
                "integration_vercel".into(),
                "integration_n8n".into(),
            ],
            main_pill: "integration_claude".into(),
            screen: "primary".into(),
            autostart: false,
            hooks_installed: false,
            shortcuts: Default::default(),
            mochi_outfit: "auto".into(),
            pill_colors: BTreeMap::new(),
            language: String::new(),
            desktop_mochi: DesktopMochiPref::default(),
            show_clock: false,
            closed_island: "mochi".into(),
            agy_approvals_enabled: false,
            wa_confidence_threshold: 0.70,
            wa_visible_categories: vec![
                "all".into(),
                "attention".into(),
                "free".into(),
                "spam".into(),
            ],
            voice: VoicePref::default(),
        }
    }
}

pub use crate::platform::{config_dir, local_dir};

pub fn hook_exe_path() -> PathBuf {
    local_dir().join("bin").join(crate::platform::HOOK_EXE)
}

fn settings_path() -> PathBuf {
    config_dir().join("settings.json")
}

pub fn load() -> Settings {
    load_from(&settings_path())
}

pub fn save(settings: &Settings) -> std::io::Result<()> {
    let dir = config_dir();
    crate::platform::ensure_private_dir(&dir)?;
    save_to(&settings_path(), settings)
}

const MAX_COPIES_PER_SECOND: u32 = 100;
static NOT_LOADED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
static SAVE_LOCK: Mutex<()> = Mutex::new(());

fn not_loaded() -> MutexGuard<'static, Vec<PathBuf>> {
    NOT_LOADED.lock().unwrap_or_else(PoisonError::into_inner)
}

fn save_lock() -> MutexGuard<'static, ()> {
    SAVE_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn note(message: String) {
    #[cfg(not(test))]
    crate::log::line(message);
    #[cfg(test)]
    eprintln!("{message}");
}

fn parse(bytes: &[u8]) -> Option<Settings> {
    let text = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if text.iter().all(u8::is_ascii_whitespace) {
        return Some(Settings::default());
    }
    let Value::Object(fields) = serde_json::from_slice(text).ok()? else {
        return None;
    };
    let whole = serde_json::from_value(Value::Object(fields.clone()));
    Some(whole.unwrap_or_else(|_| salvage(fields)))
}

fn salvage(fields: Map<String, Value>) -> Settings {
    let Ok(Value::Object(mut kept)) = serde_json::to_value(Settings::default()) else {
        return Settings::default();
    };
    for (key, value) in fields {
        let mut candidate = kept.clone();
        candidate.insert(key.clone(), value);
        if serde_json::from_value::<Settings>(Value::Object(candidate.clone())).is_ok() {
            kept = candidate;
        } else {
            note(format!("settings.json: {key:?} is not usable — its default is used instead"));
        }
    }
    serde_json::from_value(Value::Object(kept)).unwrap_or_default()
}

fn load_from(path: &Path) -> Settings {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == ErrorKind::NotFound => return Settings::default(),
        Err(err) => {
            note(format!("can't read {}: {err} — using the defaults", path.display()));
            protect(path);
            return Settings::default();
        }
    };
    parse(&bytes).unwrap_or_else(|| {
        match set_aside(path, "corrupt", &bytes) {
            Ok(copy) => note(format!(
                "{} is not usable — kept as {}, using the defaults",
                path.display(),
                copy.display()
            )),
            Err(err) => {
                note(format!("{} is not usable and could not be copied: {err}", path.display()));
                protect(path);
            }
        }
        Settings::default()
    })
}

fn protect(path: &Path) {
    let mut pending = not_loaded();
    if !pending.iter().any(|p| p == path) {
        pending.push(path.to_path_buf());
    }
}

fn keep_what_was_not_loaded(path: &Path) -> std::io::Result<()> {
    let mut pending = not_loaded();
    let Some(index) = pending.iter().position(|p| p == path) else {
        return Ok(());
    };
    match std::fs::read(path) {
        Ok(bytes) => {
            let copy = set_aside(path, "unread", &bytes)?;
            note(format!("{} was never loaded — kept as {}", path.display(), copy.display()));
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => {
            return Err(std::io::Error::new(
                err.kind(),
                format!("{} still can't be read, so it is left as it is: {err}", path.display()),
            ));
        }
    }
    pending.swap_remove(index);
    Ok(())
}

fn set_aside(path: &Path, kind: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    if let Some(copy) = same_copy(path, kind, bytes) {
        return Ok(copy);
    }
    let t = crate::platform::local_time();
    let stamp = format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    );
    set_aside_as(path, kind, &stamp, bytes, write_whole)
}

fn same_copy(path: &Path, kind: &str, bytes: &[u8]) -> Option<PathBuf> {
    let prefix = format!("{}.{kind}-", path.file_name()?.to_string_lossy());
    std::fs::read_dir(path.parent()?)
        .ok()?
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .filter(|entry| entry.metadata().is_ok_and(|m| m.len() == bytes.len() as u64))
        .map(|entry| entry.path())
        .find(|copy| std::fs::read(copy).is_ok_and(|held| held == bytes))
}

fn set_aside_as(
    path: &Path,
    kind: &str,
    stamp: &str,
    bytes: &[u8],
    write: fn(&mut std::fs::File, &[u8]) -> std::io::Result<()>,
) -> std::io::Result<PathBuf> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let base = format!("{name}.{kind}-{stamp}");
    for attempt in 0..MAX_COPIES_PER_SECOND {
        let copy = match attempt {
            0 => path.with_file_name(&base),
            n => path.with_file_name(format!("{base}-{n}")),
        };
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&copy) {
            Ok(mut file) => {
                let written = write(&mut file, bytes);
                drop(file);
                if written.is_err() {
                    let _ = std::fs::remove_file(&copy);
                }
                return written.map(|()| copy);
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(ErrorKind::AlreadyExists, format!("too many copies named {base}")))
}

fn write_whole(file: &mut std::fs::File, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    file.write_all(bytes)?;
    file.sync_all()
}

fn save_to(path: &Path, settings: &Settings) -> std::io::Result<()> {
    let _lock = save_lock();
    keep_what_was_not_loaded(path)?;
    let json = serde_json::to_vec_pretty(settings)
        .map_err(|e| std::io::Error::new(ErrorKind::InvalidData, e))?;
    #[cfg(unix)]
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    #[cfg(unix)]
    let path = resolved.as_path();
    let temp = path.with_extension(format!("json.coucou-{}", std::process::id()));
    let written = std::fs::File::create(&temp)
        .and_then(|mut file| write_whole(&mut file, &json))
        .and_then(|()| std::fs::rename(&temp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_include_core_agents() {
        let s = Settings::default();
        assert_eq!(s.main_pill, "integration_claude");
        assert!(s.active_integrations.contains(&"agent_antigravity".to_string()));
        assert!(s.active_integrations.contains(&"agent_codex".to_string()));
    }

    #[test]
    fn legacy_fields_are_ignored_on_load() {
        let json = br#"{"soundEnabled":false,"model":"claude-old","phoneLink":true,"ollamaUrl":"http://localhost:11434"}"#;
        let s = parse(json).expect("legacy settings should parse");
        assert!(!s.sound_enabled);
        assert_eq!(s.main_pill, "integration_claude");
    }
}
