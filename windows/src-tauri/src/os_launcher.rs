// Universal OS & App Launcher (`os_launcher`) — native Windows execution for
// launching apps (Start Menu `Get-StartApps` + App Paths + PATH), opening URLs/files,
// window focus/min/max/close, CoreAudio volume, WMI brightness, theme, lock, screenshot,
// and approval-gated power actions.

use std::path::PathBuf;
use std::process::Command;
use std::sync::{Mutex, OnceLock};

use serde::Serialize;

use crate::platform;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolExecResult {
    pub tool: String,
    pub ok: bool,
    pub summary: String,
    pub requires_approval: bool,
}

#[derive(Debug, Clone)]
struct StartApp {
    name: String,
    name_lower: String,
    app_id: String,
}

static START_APPS: OnceLock<Mutex<Option<Vec<StartApp>>>> = OnceLock::new();

pub fn action_requires_approval(action: &str) -> bool {
    matches!(
        action.trim().to_ascii_lowercase().as_str(),
        "restart_system" | "sleep_system" | "shutdown_system"
    )
}

pub fn normalize_alias(target: &str) -> &str {
    match target.trim().to_ascii_lowercase().as_str() {
        "vscode" | "vs code" | "visual studio code" => "code",
        "terminal" | "windows terminal" | "wt" => "wt",
        "file explorer" | "explorer" | "files" => "explorer",
        "calculator" | "calc" => "calc",
        "notepad" => "notepad",
        "paint" => "mspaint",
        "task manager" | "taskmgr" => "taskmgr",
        "chrome" | "google chrome" => "chrome",
        "edge" | "microsoft edge" => "msedge",
        "firefox" | "mozilla firefox" => "firefox",
        "settings" | "windows settings" => "ms-settings:",
        _ => target.trim(),
    }
}

#[cfg(windows)]
fn load_start_apps() -> Vec<StartApp> {
    let cell = START_APPS.get_or_init(|| Mutex::new(None));
    if let Some(cached) = cell.lock().unwrap().as_ref() {
        return cached.clone();
    }
    let mut cmd = Command::new("powershell");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "Get-StartApps | Select-Object Name,AppID | ConvertTo-Json -Compress",
    ]);
    platform::no_console(&mut cmd);
    let mut apps = Vec::new();
    if let Ok(out) = cmd.output() {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout);
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(text.trim()) {
                let items = match val {
                    serde_json::Value::Array(arr) => arr,
                    obj @ serde_json::Value::Object(_) => vec![obj],
                    _ => Vec::new(),
                };
                for item in items {
                    let name = item.get("Name").and_then(|v| v.as_str()).unwrap_or("").trim();
                    let app_id = item.get("AppID").and_then(|v| v.as_str()).unwrap_or("").trim();
                    if !name.is_empty() && !app_id.is_empty() {
                        apps.push(StartApp {
                            name: name.to_string(),
                            name_lower: name.to_ascii_lowercase(),
                            app_id: app_id.to_string(),
                        });
                    }
                }
            }
        }
    }
    *cell.lock().unwrap() = Some(apps.clone());
    apps
}

#[cfg(windows)]
fn find_start_app(query: &str) -> Option<StartApp> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return None;
    }
    let apps = load_start_apps();
    if let Some(exact) = apps.iter().find(|a| a.name_lower == q) {
        return Some(exact.clone());
    }
    if let Some(prefix) = apps.iter().find(|a| a.name_lower.starts_with(&q)) {
        return Some(prefix.clone());
    }
    apps.into_iter().find(|a| a.name_lower.contains(&q))
}

#[cfg(windows)]
fn launch_app_win(target: &str) -> Result<String, String> {
    let raw = target.trim();
    if raw.is_empty() {
        return Err("Missing app name in `target`".into());
    }
    let alias = normalize_alias(raw);

    if alias.ends_with(':') {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "start", "", alias]);
        platform::no_console(&mut cmd);
        cmd.spawn().map_err(|e| e.to_string())?;
        return Ok(format!("Opened {raw}"));
    }

    if let Some(exe) = platform::find_on_path(alias) {
        let mut cmd = Command::new(&exe);
        platform::no_console(&mut cmd);
        if cmd.spawn().is_ok() {
            return Ok(format!("Launched {raw}"));
        }
    }

    // Prefer Windows Start Menu AppID (works for UWP/Store apps + Win32 shortcuts without hardcoded paths).
    if let Some(app) = find_start_app(raw).or_else(|| find_start_app(alias)) {
        let mut cmd = Command::new("explorer.exe");
        cmd.arg(format!("shell:AppsFolder\\{}", app.app_id));
        platform::no_console(&mut cmd);
        cmd.spawn().map_err(|e| format!("Failed launching {}: {e}", app.name))?;
        return Ok(format!("Launched {}", app.name));
    }

    // Fallback: Shell `start` resolves Registry `App Paths` (e.g., chrome, vlc, winword, excel).
    let mut cmd = Command::new("cmd");
    cmd.args(["/C", "start", "", alias]);
    platform::no_console(&mut cmd);
    cmd.spawn().map_err(|e| format!("Could not launch '{raw}': {e}"))?;
    Ok(format!("Launched {raw}"))
}

#[cfg(windows)]
fn set_volume_win(value: &str) -> Result<String, String> {
    use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
    };

    let v = value.trim().to_ascii_lowercase();
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let should_uninit = hr.is_ok();
        if hr.is_err() && hr != RPC_E_CHANGED_MODE {
            return Err(format!("COM init failed: {hr:?}"));
        }
        let result = (|| -> Result<String, String> {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|e| e.to_string())?;
            let device = enumerator
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .map_err(|e| e.to_string())?;
            let endpoint: IAudioEndpointVolume =
                device.Activate(CLSCTX_ALL, None).map_err(|e| e.to_string())?;

            if v == "mute" || v == "off" {
                endpoint.SetMute(true, std::ptr::null()).map_err(|e| e.to_string())?;
                return Ok("Muted system volume".into());
            }
            if v == "unmute" || v == "on" {
                endpoint.SetMute(false, std::ptr::null()).map_err(|e| e.to_string())?;
                return Ok("Unmuted system volume".into());
            }
            if v == "toggle" {
                let muted = endpoint.GetMute().map_err(|e| e.to_string())?.as_bool();
                endpoint.SetMute(!muted, std::ptr::null()).map_err(|e| e.to_string())?;
                return Ok(if muted { "Unmuted system volume" } else { "Muted system volume" }.into());
            }
            let current = endpoint.GetMasterVolumeLevelScalar().map_err(|e| e.to_string())?;
            let target_scalar = if v == "up" || v == "increase" || v == "louder" {
                (current + 0.10).clamp(0.0, 1.0)
            } else if v == "down" || v == "decrease" || v == "quieter" {
                (current - 0.10).clamp(0.0, 1.0)
            } else if let Ok(num) = v.trim_end_matches('%').parse::<f32>() {
                (num / 100.0).clamp(0.0, 1.0)
            } else {
                return Err(format!("Unsupported volume value '{value}'"));
            };
            endpoint.SetMute(false, std::ptr::null()).map_err(|e| e.to_string())?;
            endpoint
                .SetMasterVolumeLevelScalar(target_scalar, std::ptr::null())
                .map_err(|e| e.to_string())?;
            Ok(format!("Set volume to {}%", (target_scalar * 100.0).round() as i32))
        })();
        if should_uninit {
            CoUninitialize();
        }
        result
    }
}

#[cfg(windows)]
fn set_brightness_win(value: &str) -> Result<String, String> {
    let v = value.trim().to_ascii_lowercase();
    let ps_cmd = if v == "up" || v == "increase" {
        "$c = (Get-WmiObject -Namespace root/WMI -Class WmiMonitorBrightness).CurrentBrightness; $n = [Math]::Min(100, [int]$c + 15); (Get-WmiObject -Namespace root/WMI -Class WmiMonitorBrightnessMethods).WmiSetBrightness(1, $n); $n"
            .to_string()
    } else if v == "down" || v == "decrease" {
        "$c = (Get-WmiObject -Namespace root/WMI -Class WmiMonitorBrightness).CurrentBrightness; $n = [Math]::Max(5, [int]$c - 15); (Get-WmiObject -Namespace root/WMI -Class WmiMonitorBrightnessMethods).WmiSetBrightness(1, $n); $n"
            .to_string()
    } else if let Ok(pct) = v.trim_end_matches('%').parse::<i32>() {
        let clamped = pct.clamp(0, 100);
        format!(
            "(Get-WmiObject -Namespace root/WMI -Class WmiMonitorBrightnessMethods).WmiSetBrightness(1, {clamped}); {clamped}"
        )
    } else {
        return Err(format!("Unsupported brightness value '{value}'"));
    };

    let mut cmd = Command::new("powershell");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", &ps_cmd]);
    platform::no_console(&mut cmd);
    let out = cmd.output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() {
            "Display does not support WMI brightness control".into()
        } else {
            err
        });
    }
    let level = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Ok(format!("Set brightness to {level}%"))
}

#[cfg(windows)]
fn set_theme_win(value: &str) -> Result<String, String> {
    let v = value.trim().to_ascii_lowercase();
    let light_val = match v.as_str() {
        "dark" | "night" => 0,
        "light" | "day" => 1,
        _ => return Err(format!("Unsupported theme '{value}' (expected 'dark' or 'light')")),
    };
    let ps = format!(
        "Set-ItemProperty -Path 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize' -Name AppsUseLightTheme -Value {light_val}; Set-ItemProperty -Path 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize' -Name SystemUsesLightTheme -Value {light_val}"
    );
    let mut cmd = Command::new("powershell");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", &ps]);
    platform::no_console(&mut cmd);
    let out = cmd.output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(format!("Switched Windows theme to {v} mode"))
}

fn resolve_user_file(raw: &str) -> PathBuf {
    let trimmed = raw.trim().trim_matches('"');
    let p = PathBuf::from(trimmed);
    if p.is_absolute() {
        return p;
    }
    let home = platform::home_dir();
    let stripped = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
        .unwrap_or(trimmed);
    let candidate = home.join(stripped);
    if candidate.exists() {
        return candidate;
    }
    for folder in ["Desktop", "Downloads", "Documents"] {
        let nested = home.join(folder).join(stripped);
        if nested.exists() {
            return nested;
        }
    }
    candidate
}

pub fn normalize_url(raw: &str) -> String {
    let s = raw.trim();
    if s.starts_with("http://") || s.starts_with("https://") {
        s.to_string()
    } else if s.contains('.') && !s.contains(' ') {
        format!("https://{s}")
    } else {
        format!("https://www.google.com/search?q={}", url_encode(s))
    }
}

pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub fn execute(action: &str, target: &str, value: &str, approved: bool) -> ToolExecResult {
    let act = action.trim().to_ascii_lowercase();
    if action_requires_approval(&act) && !approved {
        return ToolExecResult {
            tool: "os_launcher".into(),
            ok: false,
            summary: format!("Approval required before running os_launcher({act})"),
            requires_approval: true,
        };
    }

    let res: Result<String, String> = (|| -> Result<String, String> {
        match act.as_str() {
        "launch_app" | "open_app" => {
            #[cfg(windows)]
            {
                launch_app_win(target)
            }
            #[cfg(not(windows))]
            {
                Err("launch_app is implemented for Windows".into())
            }
        }
        "open_url" => {
            let url = normalize_url(if target.is_empty() { value } else { target });
            platform::open_url(&url);
            Ok(format!("Opened {url}"))
        }
        "open_file" => {
            let path = resolve_user_file(target);
            if !path.exists() {
                Err(format!("File not found: {}", path.display()))
            } else {
                #[cfg(windows)]
                {
                    let mut cmd = Command::new("explorer.exe");
                    cmd.arg(&path);
                    platform::no_console(&mut cmd);
                    cmd.spawn().map_err(|e| e.to_string())?;
                }
                Ok(format!("Opened {}", path.display()))
            }
        }
        "focus_window" | "switch_window" => platform::manage_window(target, "focus"),
        "minimize_window" => platform::manage_window(target, "minimize"),
        "maximize_window" => platform::manage_window(target, "maximize"),
        "close_app" => platform::manage_window(target, "close"),
        "set_volume" => {
            #[cfg(windows)]
            {
                set_volume_win(if value.is_empty() { target } else { value })
            }
            #[cfg(not(windows))]
            {
                Err("set_volume is implemented for Windows".into())
            }
        }
        "set_brightness" => {
            #[cfg(windows)]
            {
                set_brightness_win(if value.is_empty() { target } else { value })
            }
            #[cfg(not(windows))]
            {
                Err("set_brightness is implemented for Windows".into())
            }
        }
        "set_theme" => {
            #[cfg(windows)]
            {
                set_theme_win(if value.is_empty() { target } else { value })
            }
            #[cfg(not(windows))]
            {
                Err("set_theme is implemented for Windows".into())
            }
        }
        "lock_screen" => {
            #[cfg(windows)]
            {
                let mut cmd = Command::new("rundll32.exe");
                cmd.args(["user32.dll,LockWorkStation"]);
                platform::no_console(&mut cmd);
                cmd.spawn().map_err(|e| e.to_string())?;
                Ok("Locked workstation".into())
            }
            #[cfg(not(windows))]
            {
                Err("lock_screen is implemented for Windows".into())
            }
        }
        "take_screenshot" => {
            #[cfg(windows)]
            {
                let mut cmd = Command::new("cmd");
                cmd.args(["/C", "start", "", "ms-screenclip:"]);
                platform::no_console(&mut cmd);
                cmd.spawn().map_err(|e| e.to_string())?;
                Ok("Opened Windows Snipping overlay".into())
            }
            #[cfg(not(windows))]
            {
                Err("take_screenshot is implemented for Windows".into())
            }
        }
        "set_wifi" | "set_bluetooth" | "set_dnd" => {
            let uri = match act.as_str() {
                "set_wifi" => "ms-settings:network-wifi",
                "set_bluetooth" => "ms-settings:bluetooth",
                _ => "ms-settings:quiethours",
            };
            #[cfg(windows)]
            {
                let mut cmd = Command::new("cmd");
                cmd.args(["/C", "start", "", uri]);
                platform::no_console(&mut cmd);
                cmd.spawn().map_err(|e| e.to_string())?;
            }
            Ok(format!("Opened Windows Settings ({uri}) for {act}={value}"))
        }
        "sleep_system" => {
            #[cfg(windows)]
            {
                let mut cmd = Command::new("rundll32.exe");
                cmd.args(["powrprof.dll,SetSuspendState", "0,1,0"]);
                platform::no_console(&mut cmd);
                cmd.spawn().map_err(|e| e.to_string())?;
                Ok("Putting PC to sleep".into())
            }
            #[cfg(not(windows))]
            {
                Err("sleep_system is implemented for Windows".into())
            }
        }
        "restart_system" => {
            #[cfg(windows)]
            {
                let mut cmd = Command::new("shutdown");
                cmd.args(["/r", "/t", "5"]);
                platform::no_console(&mut cmd);
                cmd.spawn().map_err(|e| e.to_string())?;
                Ok("Scheduled Windows restart (5 s)".into())
            }
            #[cfg(not(windows))]
            {
                Err("restart_system is implemented for Windows".into())
            }
        }
        _ => Err(format!("Unsupported os_launcher action '{action}'")),
        }
    })();

    match res {
        Ok(summary) => ToolExecResult {
            tool: "os_launcher".into(),
            ok: true,
            summary,
            requires_approval: false,
        },
        Err(err) => ToolExecResult {
            tool: "os_launcher".into(),
            ok: false,
            summary: err,
            requires_approval: false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::{action_requires_approval, normalize_alias, normalize_url};

    #[test]
    fn aliases_and_urls_normalize_cleanly() {
        assert_eq!(normalize_alias("VS Code"), "code");
        assert_eq!(normalize_alias("Terminal"), "wt");
        assert_eq!(normalize_alias("vlc"), "vlc");
        assert_eq!(normalize_url("youtube.com"), "https://youtube.com");
        assert_eq!(normalize_url("https://example.com/a"), "https://example.com/a");
        assert_eq!(
            normalize_url("lofi hip hop"),
            "https://www.google.com/search?q=lofi+hip+hop"
        );
    }

    #[test]
    fn power_actions_always_require_approval() {
        assert!(action_requires_approval("restart_system"));
        assert!(action_requires_approval("sleep_system"));
        assert!(!action_requires_approval("launch_app"));
        assert!(!action_requires_approval("set_volume"));
    }
}
