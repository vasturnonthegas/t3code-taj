//! Shell preferences in `<client dir>/shell.json`: main window placement and notifications.
//! The client dir is `TERN_CLIENT_DIR`, else `<data dir>/Tern` (beside `appearance.json`).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub fn client_dir() -> Option<PathBuf> {
    std::env::var_os("TERN_CLIENT_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::data_dir().map(|dir| dir.join("Tern")))
}

pub fn path() -> Option<PathBuf> {
    client_dir().map(|dir| dir.join("shell.json"))
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedWindow {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub maximized: bool,
    #[serde(default)]
    pub fullscreen: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Prefs {
    pub window: Option<SavedWindow>,
    pub notifications: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            window: None,
            notifications: true,
        }
    }
}

pub fn load(path: &Path) -> Prefs {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Writes through a temp file so a crash mid-write never leaves half a file.
pub fn save(path: &Path, prefs: &Prefs) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temp = path.with_extension("json.tmp");
    let text = serde_json::to_string_pretty(prefs).map_err(std::io::Error::other)?;
    std::fs::write(&temp, text)?;
    std::fs::rename(&temp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/shell.json");
        assert_eq!(load(&path), Prefs::default());
        let prefs = Prefs {
            window: Some(SavedWindow {
                x: 10.,
                y: 20.,
                width: 900.,
                height: 600.,
                maximized: true,
                fullscreen: false,
            }),
            notifications: false,
        };
        save(&path, &prefs).unwrap();
        assert_eq!(load(&path), prefs);
        std::fs::write(&path, "{not json").unwrap();
        assert_eq!(load(&path), Prefs::default());
        std::fs::write(&path, r#"{"window":null}"#).unwrap();
        assert!(load(&path).notifications);
    }
}
