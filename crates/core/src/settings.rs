use crate::listing::Shown;
use crate::preview::PreviewSettings;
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
    /// Extra HTTP headers for every request to the endpoint, one `Name: value`
    /// a line, for servers that want a key or other headers of their own.
    pub headers: String,
    pub model: String,
    /// Lets the assistant read the start of texts, photo dates and document
    /// titles of the files it looks at.
    pub send_contents: bool,
    /// Lets the assistant show small copies of photos, screenshots and video
    /// frames to a model that understands images.
    pub send_images: bool,
    /// The model that looks at pictures. Empty means `model`.
    pub vision_model: String,
    /// Makes the assistant's changes without asking first, except when
    /// they remove something.
    pub auto_apply: bool,
    /// Finds documents by what they are about, with vectors of their text
    /// from `embedding_model`. Off while that is empty.
    pub semantic: bool,
    pub embedding_model: String,
    /// Folders whose documents are searched by meaning. Empty means
    /// Documents and the Desktop.
    pub semantic_folders: Vec<PathKey>,
}

impl Default for AiSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            endpoint: "http://127.0.0.1:11434/v1".into(),
            headers: String::new(),
            model: String::new(),
            send_contents: false,
            send_images: false,
            vision_model: String::new(),
            auto_apply: false,
            semantic: false,
            embedding_model: String::new(),
            semantic_folders: Vec::new(),
        }
    }
}

/// What agents outside the app, such as Claude Code, may do through
/// `folderai.exe --mcp`. All off until the user turns them on.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct McpSettings {
    pub enabled: bool,
    /// Lets them move, rename, tag and recycle, and make folders.
    pub allow_changes: bool,
    /// Lets them read the start of text files, and what matched a search by meaning.
    pub send_contents: bool,
}

/// What the app opens with.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Start {
    #[default]
    Home,
    Computer,
    Restore,
}

/// Whether the window animates what it does: as the system asks, or always or never.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Motion {
    #[default]
    System,
    On,
    Off,
}

/// A folder in the favorites, or a named group of them. Earlier versions kept
/// only folders, which still read as they were.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Favorite {
    Folder(PathKey),
    Group {
        name: String,
        #[serde(deserialize_with = "lenient")]
        folders: Vec<PathKey>,
    },
}

/// The items this system can read: a path written on another, such as
/// `D:/Work` read on macOS, is left out rather than losing every setting.
fn lenient<'de, D, T>(d: D) -> std::result::Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let items = Vec::<serde_json::Value>::deserialize(d)?;
    Ok(items.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect())
}

fn lenient_some<'de, D, T>(d: D) -> std::result::Result<Option<Vec<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    Option::<Vec<serde_json::Value>>::deserialize(d)
        .map(|items| items.map(|items| items.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect()))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub language: Language,
    pub show_hidden: bool,
    pub show_system: bool,
    pub start: Start,
    pub single_click: bool,
    pub full_path_title: bool,
    pub expand_to_folder: bool,
    pub drive_letters: bool,
    pub hide_empty_drives: bool,
    pub color_special: bool,
    pub tooltips: bool,
    /// Explorer's "Always show icons, never thumbnails".
    pub icons_only: bool,
    pub status_bar: bool,
    pub motion: Motion,
    /// Shows what Git says about the items of a working tree, and its branch.
    pub git_status: bool,
    pub type_to_search: bool,
    /// Space shows the focused item in Quick Look rather than selecting it,
    /// as Explorer does.
    pub space_quick_look: bool,
    pub confirm_trash: bool,
    pub search_subfolders: bool,
    pub search_contents: bool,
    /// Keeps the names on every fixed local drive in memory, so that
    /// searching them is instant.
    pub search_index: bool,
    /// Fixed drives the index leaves out.
    #[serde(deserialize_with = "lenient")]
    pub index_skip_drives: Vec<PathKey>,
    /// Folders whose contents the index leaves out: full paths, or names
    /// that count wherever they are.
    pub index_exclude: Vec<String>,
    /// Records once a day how big the biggest folders on each indexed drive
    /// are, to tell later what grew.
    pub size_records: bool,
    /// Tells when a drive's free space goes fast or runs low.
    pub size_alerts: bool,
    /// Tells once for each run of the folder rules what they did.
    pub rule_alerts: bool,
    /// Stays in the notification area after the last window closes, so that
    /// the index keeps following changes.
    pub tray: bool,
    /// Starts in the notification area when the user signs in.
    pub autostart: bool,
    /// Whether the user was asked once about `autostart`.
    pub autostart_asked: bool,
    /// Win+E and the taskbar's File Explorer open this app instead.
    pub win_e: bool,
    /// Brings the app up from anywhere with the search box ready, such as
    /// `Alt+Space`. Empty for none.
    pub hotkey: String,
    /// Looks for a new release on GitHub at startup.
    pub auto_update: bool,
    /// `None` until first run has seeded the known folders, so that removing
    /// every favorite stays removed.
    #[serde(deserialize_with = "lenient_some")]
    pub favorites: Option<Vec<Favorite>>,
    /// Shared folders and WebDAV sites in the navigation pane, kept apart
    /// from the favorites as Explorer keeps its network locations: UNC paths
    /// on Windows, `smb://` addresses elsewhere, which are mounted when opened.
    pub network: Vec<String>,
    pub ai: AiSettings,
    pub mcp: McpSettings,
    pub preview: PreviewSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: Language::default(),
            show_hidden: false,
            show_system: false,
            start: Start::default(),
            single_click: false,
            full_path_title: false,
            expand_to_folder: false,
            drive_letters: true,
            hide_empty_drives: true,
            color_special: false,
            tooltips: true,
            icons_only: false,
            status_bar: true,
            motion: Motion::System,
            git_status: true,
            type_to_search: false,
            space_quick_look: true,
            confirm_trash: false,
            search_subfolders: true,
            search_contents: false,
            search_index: true,
            index_skip_drives: Vec::new(),
            index_exclude: ["$Recycle.Bin", "System Volume Information"].map(String::from).to_vec(),
            size_records: true,
            size_alerts: true,
            rule_alerts: true,
            tray: true,
            autostart: false,
            autostart_asked: false,
            win_e: false,
            hotkey: "Alt+Space".into(),
            auto_update: true,
            favorites: None,
            network: Vec::new(),
            ai: AiSettings::default(),
            mcp: McpSettings::default(),
            preview: PreviewSettings::default(),
        }
    }
}

impl Settings {
    pub fn shown(&self) -> Shown {
        Shown { hidden: self.show_hidden, system: self.show_system }
    }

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
        let folder = PathKey(dir.path().join("즐겨찾기 ⭐"));
        let group = Favorite::Group { name: "작업".into(), folders: vec![folder.clone()] };
        s.favorites = Some(vec![Favorite::Folder(folder), group]);
        s.save(&file).unwrap();
        s.save(&file).unwrap();
        assert_eq!(Settings::load(&file).favorites, s.favorites);
    }

    #[test]
    fn a_path_this_system_cannot_read_loses_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        let good = dir.path().join("Work");
        let text = serde_json::json!({
            "language": "ko",
            "favorites": ["relative/path", good, {"name": "G", "folders": ["relative", good]}],
            "indexSkipDrives": ["relative"],
        });
        fs::write(&file, text.to_string()).unwrap();
        let s = Settings::load(&file);
        assert!(file.exists(), "not set aside as broken");
        assert_eq!(s.language, Language::Ko);
        let good = PathKey(good);
        assert_eq!(
            s.favorites,
            Some(vec![Favorite::Folder(good.clone()), Favorite::Group { name: "G".into(), folders: vec![good] }])
        );
        assert!(s.index_skip_drives.is_empty());
    }

    #[test]
    fn settings_of_earlier_versions_get_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        let old = r#"{"language":"ko","showHidden":true,"favorites":["D:/Work"],
            "ai":{"enabled":false,"endpoint":"http://127.0.0.1:1/v1","model":"m"}}"#;
        fs::write(&file, old).unwrap();
        let s = serde_json::to_value(Settings::load(&file)).unwrap();
        assert!(file.exists());
        // In parts, as one macro call this long goes past its limit.
        let mut expected = serde_json::json!({
            "language": "ko", "showHidden": true, "showSystem": false, "start": "home",
            "singleClick": false, "fullPathTitle": false, "expandToFolder": false,
            "driveLetters": true, "hideEmptyDrives": true, "colorSpecial": false,
            "tooltips": true, "iconsOnly": false, "statusBar": true, "motion": "system", "gitStatus": true, "typeToSearch": false, "spaceQuickLook": true, "confirmTrash": false,
            "searchSubfolders": true, "searchContents": false, "searchIndex": true, "indexSkipDrives": [], "indexExclude": ["$Recycle.Bin", "System Volume Information"], "sizeRecords": true, "sizeAlerts": true, "ruleAlerts": true, "tray": true, "autostart": false, "autostartAsked": false, "winE": false, "hotkey": "Alt+Space", "autoUpdate": true, "favorites": ["D:/Work"], "network": [],
            "preview": { "types": {}, "sniffText": true },
            "mcp": { "enabled": false, "allowChanges": false, "sendContents": false },
        });
        expected["ai"] = serde_json::json!({ "enabled": false, "endpoint": "http://127.0.0.1:1/v1", "headers": "", "model": "m", "sendContents": false, "sendImages": false, "visionModel": "", "autoApply": false, "semantic": false, "embeddingModel": "", "semanticFolders": [] });
        // A drive letter is no path on macOS and Linux.
        if !cfg!(windows) {
            expected["favorites"] = serde_json::json!([]);
        }
        assert_eq!(s, expected);
        fs::write(&file, r#"{"start":"computer","tooltips":false}"#).unwrap();
        let s = Settings::load(&file);
        assert_eq!((s.start, s.tooltips, s.status_bar), (Start::Computer, false, true));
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
