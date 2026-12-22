//! User settings, stored as TOML in %APPDATA%\fe16\settings.toml.

use crate::encoding::TextEncoding;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const MAX_RECENT: usize = 10;
pub const DEFAULT_FONT_SIZE: f32 = 11.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct WindowPos {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub maximized: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Empty: pick a good monospace font that is installed.
    pub font_name: String,
    pub font_size: f32,
    /// 0 = fit to window.
    pub bytes_per_row: u32,
    pub group_size: u32,
    pub hex_offsets: bool,
    pub uppercase: bool,
    pub show_text: bool,
    pub show_status: bool,
    pub encoding: TextEncoding,
    pub theme: ThemeMode,
    pub insert_mode: bool,
    pub window: Option<WindowPos>,
    pub recent: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            font_name: String::new(),
            font_size: DEFAULT_FONT_SIZE,
            bytes_per_row: 16,
            group_size: 1,
            hex_offsets: true,
            uppercase: true,
            show_text: true,
            show_status: true,
            encoding: TextEncoding::Windows1252,
            theme: ThemeMode::System,
            insert_mode: false,
            window: None,
            recent: Vec::new(),
        }
    }
}

fn path() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")?;
    Some(PathBuf::from(base).join("fe16").join("settings.toml"))
}

impl Settings {
    pub fn load() -> Settings {
        let mut s: Settings = path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| toml::from_str(&t).ok())
            .unwrap_or_default();
        s.sanitize();
        s
    }

    pub fn save(&self) {
        let Some(p) = path() else { return };
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(text) = toml::to_string_pretty(self) {
            let _ = std::fs::write(p, text);
        }
    }

    pub fn sanitize(&mut self) {
        if !self.font_size.is_finite() {
            self.font_size = DEFAULT_FONT_SIZE;
        }
        self.font_size = self.font_size.clamp(6.0, 72.0);
        if ![0, 8, 16, 32].contains(&self.bytes_per_row) {
            self.bytes_per_row = 16;
        }
        if ![1, 2, 4, 8].contains(&self.group_size) {
            self.group_size = 1;
        }
        self.recent.truncate(MAX_RECENT);
    }

    pub fn add_recent(&mut self, path: &str) {
        self.recent.retain(|p| !p.eq_ignore_ascii_case(path));
        self.recent.insert(0, path.to_string());
        self.recent.truncate(MAX_RECENT);
    }

    pub fn remove_recent(&mut self, path: &str) {
        self.recent.retain(|p| !p.eq_ignore_ascii_case(path));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_round_trip() {
        let mut s = Settings {
            window: Some(WindowPos { x: 1, y: 2, width: 300, height: 400, maximized: true }),
            ..Default::default()
        };
        s.add_recent("C:\\a.bin");
        s.encoding = TextEncoding::Utf16Le;
        let text = toml::to_string_pretty(&s).unwrap();
        let back: Settings = toml::from_str(&text).unwrap();
        assert_eq!(back.recent, s.recent);
        assert_eq!(back.encoding, TextEncoding::Utf16Le);
        assert!(back.window.unwrap().maximized);
        // Unknown or missing keys fall back to defaults.
        let partial: Settings = toml::from_str("font_size = 14.0\nfoo = 1\n").unwrap();
        assert_eq!(partial.font_size, 14.0);
        assert!(partial.show_text);
    }
}
