use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Hotkeys {
    pub capture_region: String,
    pub capture_full: String,
    pub capture_window: String,
    pub record_region: String,
}

impl Default for Hotkeys {
    fn default() -> Self {
        Self {
            capture_region: "Ctrl+Alt+S".into(),
            capture_full: "Ctrl+Alt+F".into(),
            capture_window: "Ctrl+Alt+W".into(),
            record_region: "Ctrl+Alt+R".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecordConfig {
    pub fps: u32,
    pub crf: u32,
    pub countdown: u32,
    pub audio_source: String,
    pub mic_device: String,
    pub capture_cursor: bool,
}

impl Default for RecordConfig {
    fn default() -> Self {
        Self {
            fps: 30,
            crf: 20,
            countdown: 3,
            audio_source: "system".into(),
            mic_device: String::new(),
            capture_cursor: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GeneralConfig {
    pub launch_at_login: bool,
    pub history_limit: u32,
    pub theme: String,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            launch_at_login: false,
            history_limit: 300,
            theme: "light".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    pub version: u32,
    pub hotkeys: Hotkeys,
    pub record: RecordConfig,
    pub general: GeneralConfig,
    #[serde(default)]
    pub translate_provider: String,
    #[serde(default)]
    pub translate_target: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: 1,
            hotkeys: Hotkeys::default(),
            record: RecordConfig::default(),
            general: GeneralConfig::default(),
            translate_provider: "mymemory".into(),
            translate_target: "auto".into(),
        }
    }
}

pub fn data_dir() -> PathBuf {
    if let Ok(value) = std::env::var("SNAPFLOW_HOME") {
        if !value.trim().is_empty() {
            return PathBuf::from(value);
        }
    }
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("SnapFlow")
}

impl Config {
    pub fn path() -> PathBuf {
        data_dir().join("config.json")
    }

    pub fn load() -> Self {
        let path = Self::path();
        if let Ok(text) = fs::read_to_string(&path) {
            if let Ok(mut config) = serde_json::from_str::<Config>(&text) {
                config.normalize();
                return config;
            }
        }
        let config = Config::default();
        let _ = config.save();
        config
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = Self::path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self).unwrap_or_default();
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, text)?;
        fs::rename(tmp, path)?;
        Ok(())
    }

    fn normalize(&mut self) {
        self.record.fps = self.record.fps.clamp(5, 60);
        self.record.crf = self.record.crf.min(51);
        self.record.countdown = self.record.countdown.min(10);
        if !matches!(self.record.audio_source.as_str(), "none" | "system" | "microphone" | "both") {
            self.record.audio_source = "system".into();
        }
    }
}

pub fn parse_hotkey(text: &str) -> Option<(u32, u32)> {
    const MOD_ALT: u32 = 0x0001;
    const MOD_CONTROL: u32 = 0x0002;
    const MOD_SHIFT: u32 = 0x0004;
    const MOD_WIN: u32 = 0x0008;
    const MOD_NOREPEAT: u32 = 0x4000;
    let mut mods = 0u32;
    let mut key = "";
    for part in text.split('+').map(|p| p.trim()).filter(|p| !p.is_empty()) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods |= MOD_CONTROL,
            "alt" => mods |= MOD_ALT,
            "shift" => mods |= MOD_SHIFT,
            "win" | "meta" | "cmd" => mods |= MOD_WIN,
            _ => key = part,
        }
    }
    if key.is_empty() {
        return None;
    }
    let lower = key.to_ascii_lowercase();
    let vk = if lower.len() == 1 {
        let ch = lower.chars().next()?;
        if ch.is_ascii_alphabetic() {
            ch.to_ascii_uppercase() as u32
        } else if ch.is_ascii_digit() {
            ch as u32
        } else {
            return None;
        }
    } else if let Some(rest) = lower.strip_prefix('f') {
        let number: u32 = rest.parse().ok()?;
        if (1..=24).contains(&number) {
            0x6F + number
        } else {
            return None;
        }
    } else {
        match lower.as_str() {
            "printscreen" | "prtsc" => 0x2C,
            _ => return None,
        }
    };
    Some((mods | MOD_NOREPEAT, vk))
}
