//! Client-side appearance, kept in `<data dir>/Tern/appearance.json` like the web keeps it in the
//! browser. `TERN_CLIENT_DIR` moves the file (QA instances).

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use t3_ui::ThemeMode;

pub fn path() -> Option<PathBuf> {
    std::env::var_os("TERN_CLIENT_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::data_dir().map(|dir| dir.join("Tern")))
        .map(|dir| dir.join("appearance.json"))
}

pub fn mode_value(mode: ThemeMode) -> &'static str {
    match mode {
        ThemeMode::Light => "light",
        ThemeMode::Dark => "dark",
        ThemeMode::System => "system",
    }
}

pub fn parse_mode(value: &str) -> Option<ThemeMode> {
    match value {
        "light" => Some(ThemeMode::Light),
        "dark" => Some(ThemeMode::Dark),
        "system" => Some(ThemeMode::System),
        _ => None,
    }
}

pub fn load(path: &Path) -> Option<ThemeMode> {
    let text = std::fs::read_to_string(path).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    parse_mode(value.get("theme")?.as_str()?)
}

pub fn save(path: &Path, mode: ThemeMode) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json!({"theme": mode_value(mode)}).to_string())?;
    std::fs::rename(tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_through_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/appearance.json");
        assert_eq!(load(&path), None);
        save(&path, ThemeMode::Dark).unwrap();
        assert_eq!(load(&path), Some(ThemeMode::Dark));
        std::fs::write(&path, "{\"theme\": \"neon\"}").unwrap();
        assert_eq!(load(&path), None);
    }
}
