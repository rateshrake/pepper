// Model path resolution and discovery for Pepper's on-device voice engine.
// Checks the bundled resource directory first (plus dev `src-tauri/models`),
// then user-dropped models under `%APPDATA%/Pepper/models`.

use std::path::{Path, PathBuf};

use serde::Serialize;
use tauri::{AppHandle, Manager};

pub const DEFAULT_MODEL_ID: &str = "base.en";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceModelInfo {
    pub id: String,
    pub label: String,
    pub size_mb: u64,
    pub bundled: bool,
}

#[derive(Debug, Clone)]
pub struct WhisperModelPaths {
    pub id: String,
    pub encoder: PathBuf,
    pub decoder: PathBuf,
    pub tokens: PathBuf,
}

#[derive(Debug, Clone)]
pub struct KwsModelPaths {
    pub encoder: PathBuf,
    pub decoder: PathBuf,
    pub joiner: PathBuf,
    pub tokens: PathBuf,
    pub keywords_file: PathBuf,
}

fn dir_size_bytes(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|e| e.metadata().ok())
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .sum()
}

fn model_label(id: &str) -> String {
    match id {
        "tiny.en" => "Whisper Tiny (English · fastest)".into(),
        "base.en" => "Whisper Base (English · balanced)".into(),
        "small.en" => "Whisper Small (English · most accurate)".into(),
        other => format!("Whisper {other}"),
    }
}

/// Candidate root folders for models in priority order:
/// 1. Tauri bundled resource dir (`<exe>/models` or `resource_dir/models`)
/// 2. Dev checkout (`src-tauri/models`)
/// 3. User config dir (`%APPDATA%/.../models`)
pub fn model_roots(app: &AppHandle) -> Vec<(PathBuf, bool)> {
    let mut roots = Vec::new();
    if let Ok(res) = app.path().resource_dir() {
        let p = res.join("models");
        if p.is_dir() {
            roots.push((p, true));
        }
    }
    #[cfg(debug_assertions)]
    {
        let dev = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("models");
        if dev.is_dir() && !roots.iter().any(|(r, _)| r == &dev) {
            roots.push((dev, true));
        }
    }
    let user = crate::platform::config_dir().join("models");
    if user.is_dir() && !roots.iter().any(|(r, _)| r == &user) {
        roots.push((user, false));
    }
    roots
}

pub fn dev_models_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("models")
}

pub fn find_vad_model(roots: &[(PathBuf, bool)]) -> Option<PathBuf> {
    for (root, _) in roots {
        let p = root.join("vad").join("silero_vad.onnx");
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

pub fn find_kws_model(roots: &[(PathBuf, bool)]) -> Option<KwsModelPaths> {
    for (root, _) in roots {
        let dir = root.join("kws");
        let encoder = dir.join("encoder.int8.onnx");
        let decoder = dir.join("decoder.int8.onnx");
        let joiner = dir.join("joiner.int8.onnx");
        let tokens = dir.join("tokens.txt");
        let keywords_file = dir.join("keywords.txt");
        if encoder.is_file()
            && decoder.is_file()
            && joiner.is_file()
            && tokens.is_file()
            && keywords_file.is_file()
        {
            return Some(KwsModelPaths {
                encoder,
                decoder,
                joiner,
                tokens,
                keywords_file,
            });
        }
    }
    None
}

/// Inspect a Whisper model folder for an int8 (preferred) or fp32 encoder/decoder + tokens.txt.
fn resolve_whisper_dir(id: &str, dir: &Path) -> Option<WhisperModelPaths> {
    let entries: Vec<(String, PathBuf)> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .filter_map(|e| {
            let p = e.path();
            if !p.is_file() {
                return None;
            }
            Some((e.file_name().to_string_lossy().into_owned(), p))
        })
        .collect();

    let pick = |suffix_int8: &str, suffix_fp32: &str| -> Option<PathBuf> {
        entries
            .iter()
            .find(|(n, _)| n.ends_with(suffix_int8))
            .or_else(|| entries.iter().find(|(n, _)| n.ends_with(suffix_fp32)))
            .map(|(_, p)| p.clone())
    };

    let encoder = pick("-encoder.int8.onnx", "-encoder.onnx")
        .or_else(|| pick("encoder.int8.onnx", "encoder.onnx"))?;
    let decoder = pick("-decoder.int8.onnx", "-decoder.onnx")
        .or_else(|| pick("decoder.int8.onnx", "decoder.onnx"))?;
    let tokens = entries
        .iter()
        .find(|(n, _)| n.ends_with("-tokens.txt") || n == "tokens.txt")
        .map(|(_, p)| p.clone())?;

    Some(WhisperModelPaths {
        id: id.to_string(),
        encoder,
        decoder,
        tokens,
    })
}

pub fn find_whisper_model(roots: &[(PathBuf, bool)], model_id: &str) -> Option<WhisperModelPaths> {
    for (root, _) in roots {
        let dir = root.join("whisper").join(model_id);
        if let Some(paths) = resolve_whisper_dir(model_id, &dir) {
            return Some(paths);
        }
    }
    // Also support user-dropped models directly under `%APPDATA%/.../models/<id>`.
    for (root, bundled) in roots {
        if !bundled {
            let dir = root.join(model_id);
            if let Some(paths) = resolve_whisper_dir(model_id, &dir) {
                return Some(paths);
            }
        }
    }
    None
}

pub fn list_whisper_models(roots: &[(PathBuf, bool)]) -> Vec<VoiceModelInfo> {
    let mut found: Vec<VoiceModelInfo> = Vec::new();
    let order = |id: &str| match id {
        "tiny.en" => 0,
        "base.en" => 1,
        "small.en" => 2,
        _ => 3,
    };

    for (root, bundled) in roots {
        let scan_dirs = if *bundled {
            vec![root.join("whisper")]
        } else {
            vec![root.join("whisper"), root.clone()]
        };
        for parent in scan_dirs {
            let Ok(entries) = std::fs::read_dir(&parent) else {
                continue;
            };
            for entry in entries.filter_map(Result::ok) {
                let p = entry.path();
                if !p.is_dir() {
                    continue;
                }
                let id = entry.file_name().to_string_lossy().into_owned();
                if id == "vad" || id == "kws" || id == "whisper" || id.starts_with('.') {
                    continue;
                }
                if found.iter().any(|m| m.id == id) {
                    continue;
                }
                if resolve_whisper_dir(&id, &p).is_some() {
                    let size_mb = (dir_size_bytes(&p) / (1024 * 1024)).max(1);
                    found.push(VoiceModelInfo {
                        label: model_label(&id),
                        id,
                        size_mb,
                        bundled: *bundled,
                    });
                }
            }
        }
    }

    found.sort_by(|a, b| order(&a.id).cmp(&order(&b.id)).then_with(|| a.id.cmp(&b.id)));
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_int8_before_fp32_and_lists_sorted() {
        let tmp = std::env::temp_dir().join(format!("pepper-voice-models-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        for id in ["small.en", "tiny.en", "base.en"] {
            let d = tmp.join("whisper").join(id);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join(format!("{id}-encoder.int8.onnx")), b"enc").unwrap();
            std::fs::write(d.join(format!("{id}-encoder.onnx")), b"enc-fp32").unwrap();
            std::fs::write(d.join(format!("{id}-decoder.int8.onnx")), b"dec").unwrap();
            std::fs::write(d.join(format!("{id}-tokens.txt")), b"tok").unwrap();
        }
        let roots = vec![(tmp.clone(), true)];
        let list = list_whisper_models(&roots);
        assert_eq!(
            list.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["tiny.en", "base.en", "small.en"]
        );
        let base = find_whisper_model(&roots, "base.en").unwrap();
        assert!(base.encoder.ends_with("base.en-encoder.int8.onnx"));
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
