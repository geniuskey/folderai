use crate::{paths::PathKey, Result};
use serde::{Deserialize, Serialize};
use std::{fs, io::Write, path::Path};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    System,
    Ko,
    En,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AiSettings {
    pub enabled: bool,
    pub endpoint: String,
    pub model: String,
}

impl Default for AiSettings {
    fn default() -> Self {
        Self { enabled: false, endpoint: "http://127.0.0.1:11434/v1".into(), model: String::new() }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub language: Language,
    pub show_hidden: bool,
    /// `None` until first run has seeded the known folders, so that removing
    /// every favorite stays removed.
    pub favorites: Option<Vec<PathKey>>,
    pub ai: AiSettings,
}

impl Settings {
    /// Missing settings mean defaults. An unreadable file is kept as `.bad`.
    pub fn load(file: &Path) -> Self {
        let Ok(text) = fs::read(file) else { return Self::default() };
        serde_json::from_slice(&text).unwrap_or_else(|_| {
            let _ = fs::rename(file, file.with_extension("json.bad"));
            Self::default()
        })
    }

    pub fn save(&self, file: &Path) -> Result<()> {
        if let Some(dir) = file.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = file.with_extension("json.tmp");
        let mut f = fs::File::create(&tmp)?;
        f.write_all(&serde_json::to_vec_pretty(self).map_err(std::io::Error::from)?)?;
        f.sync_all()?;
        drop(f);
        Ok(fs::rename(tmp, file)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ai_is_off_by_default_and_settings_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("설정").join("settings.json");
        let mut s = Settings::load(&file);
        assert!(!s.ai.enabled);
        assert_eq!(s.language, Language::System);
        s.favorites = Some(vec![PathKey(dir.path().join("즐겨찾기 ⭐"))]);
        s.save(&file).unwrap();
        s.save(&file).unwrap();
        assert_eq!(Settings::load(&file).favorites, s.favorites);
    }

    #[test]
    fn damaged_settings_fall_back_and_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        fs::write(&file, "{nope").unwrap();
        assert!(!Settings::load(&file).ai.enabled);
        assert!(dir.path().join("settings.json.bad").exists());
    }
}
