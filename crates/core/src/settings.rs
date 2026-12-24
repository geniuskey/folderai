use crate::listing::Shown;
use crate::preview::PreviewSettings;
use crate::paths::{self, PathKey};
use crate::Result;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::io::{ErrorKind, Write};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{fs, path::Path};

/// How long to wait before each new try at a file of the app's that is there
/// but can't be read, such as one an antivirus holds for a moment.
pub(crate) const READ_WAITS: [u64; 3] = [50, 150, 300];

/// Folders whose contents the index leaves out unless the user takes them
/// off the list: system folders, and what tools make or download, which
/// can be most of a drive. New names go at the end, so that settings saved
/// before get them once.
const INDEX_EXCLUDE: [&str; 12] = [
    "$Recycle.Bin",
    "System Volume Information",
    "node_modules",
    ".pnpm-store",
    ".git",
    "venv",
    ".venv",
    "site-packages",
    "__pycache__",
    "target",
    ".gradle",
    ".cache",
];
/// How many of them settings that do not say had: the first versions'.
const INDEX_EXCLUDE_BEFORE: usize = 2;

/// Reads one of the app's files, trying again after each of `waits` in
/// milliseconds. A missing file gives defaults, and so does a damaged one,
/// which is kept as `.bad` beside any kept before. `None` when the file is
/// there but could not be read or set aside, or its drive or share is not
/// there yet, which also says not found: it must not be written over then.
pub(crate) fn read_kept<T: DeserializeOwned + Default>(file: &Path, waits: &[u64]) -> Option<T> {
    let mut waits = waits.iter();
    let reachable = || file.ancestors().last().is_some_and(|root| fs::metadata(paths::io(root)).is_ok());
    loop {
        match fs::read(file) {
            Ok(text) => {
                return match serde_json::from_slice(&text) {
                    Ok(data) => Some(data),
                    Err(_) => {
                        let ms = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis());
                        fs::rename(file, file.with_extension(format!("json.{ms}.bad"))).ok().map(|()| T::default())
                    }
                };
            }
            Err(e) if e.kind() == ErrorKind::NotFound && reachable() => return Some(T::default()),
            Err(_) => std::thread::sleep(Duration::from_millis(*waits.next()?)),
        }
    }
}

fn index_exclude_before() -> usize {
    INDEX_EXCLUDE_BEFORE
}

fn all_index_excludes<S: serde::Serializer>(_: &usize, s: S) -> std::result::Result<S::Ok, S::Error> {
    s.serialize_u64(INDEX_EXCLUDE.len() as u64)
}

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
    /// WebView2 draws with the graphics card. Off, it draws with the
    /// processor and needs about 100 MB less; taken in when the app starts.
    pub hardware_acceleration: bool,
    /// Shows what Git says about the items of a working tree, and its branch.
    pub git_status: bool,
    pub type_to_search: bool,
    /// Space shows the focused item in Quick Look rather than selecting it,
    /// as Explorer does.
    pub space_quick_look: bool,
    pub confirm_trash: bool,
    pub search_subfolders: bool,
    pub search_contents: bool,
    /// Keeps the text of files in `full_text_folders` on this computer, so
    /// that searches need not read them again. Off, nothing of it is kept.
    pub full_text: bool,
    /// Empty means Documents, the Desktop and Downloads.
    #[serde(deserialize_with = "lenient")]
    pub full_text_folders: Vec<PathKey>,
    /// Also keeps the words in scans and photos, which take long to read.
    pub full_text_seen: bool,
    /// Keeps the names on every fixed local drive in memory, so that
    /// searching them is instant.
    pub search_index: bool,
    /// Fixed drives the index leaves out.
    #[serde(deserialize_with = "lenient")]
    pub index_skip_drives: Vec<PathKey>,
    /// Folders whose contents the index leaves out: full paths, or names
    /// that count wherever they are.
    pub index_exclude: Vec<String>,
    /// How many of `INDEX_EXCLUDE` have been put in `index_exclude`, so that
    /// a name the user took out stays out. All of them, once saved.
    #[serde(default = "index_exclude_before", serialize_with = "all_index_excludes")]
    pub index_exclude_known: usize,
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
            hardware_acceleration: false,
            git_status: true,
            type_to_search: false,
            space_quick_look: true,
            confirm_trash: false,
            search_subfolders: true,
            search_contents: false,
            full_text: false,
            full_text_folders: Vec::new(),
            full_text_seen: false,
            search_index: true,
            index_skip_drives: Vec::new(),
            index_exclude: INDEX_EXCLUDE.map(String::from).to_vec(),
            index_exclude_known: INDEX_EXCLUDE.len(),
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

    /// Missing settings mean defaults, and damaged ones are kept as `.bad`.
    /// `None` when they are there but can't be read: the defaults that take
    /// their place must not be written over them then.
    pub fn load(file: &Path) -> Option<Self> {
        read_kept(file, &READ_WAITS).map(Self::upgraded)
    }

    /// Adds the folders left out by default since these settings were saved.
    fn upgraded(mut self) -> Self {
        for name in INDEX_EXCLUDE.iter().skip(self.index_exclude_known) {
            if !self.index_exclude.iter().any(|x| x.trim().eq_ignore_ascii_case(name)) {
                self.index_exclude.push((*name).into());
            }
        }
        self.index_exclude_known = INDEX_EXCLUDE.len();
        self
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
        let mut s = Settings::load(&file).unwrap();
        assert!(!s.ai.enabled);
        assert_eq!(s.language, Language::System);
        let folder = PathKey(dir.path().join("즐겨찾기 ⭐"));
        let group = Favorite::Group { name: "작업".into(), folders: vec![folder.clone()] };
        s.favorites = Some(vec![Favorite::Folder(folder), group]);
        s.save(&file).unwrap();
        s.save(&file).unwrap();
        assert_eq!(Settings::load(&file).unwrap().favorites, s.favorites);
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
        let s = Settings::load(&file).unwrap();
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
        let s = serde_json::to_value(Settings::load(&file).unwrap()).unwrap();
        assert!(file.exists());
        // In parts, as one macro call this long goes past its limit.
        let mut expected = serde_json::json!({
            "language": "ko", "showHidden": true, "showSystem": false, "start": "home",
            "singleClick": false, "fullPathTitle": false, "expandToFolder": false,
            "driveLetters": true, "hideEmptyDrives": true, "colorSpecial": false,
            "tooltips": true, "iconsOnly": false, "statusBar": true, "motion": "system", "hardwareAcceleration": false, "gitStatus": true, "typeToSearch": false, "spaceQuickLook": true, "confirmTrash": false,
            "searchSubfolders": true, "searchContents": false, "searchIndex": true, "indexSkipDrives": [], "indexExclude": INDEX_EXCLUDE, "indexExcludeKnown": INDEX_EXCLUDE.len(), "sizeRecords": true, "sizeAlerts": true, "ruleAlerts": true, "tray": true, "autostart": false, "autostartAsked": false, "winE": false, "hotkey": "Alt+Space", "autoUpdate": true, "favorites": ["D:/Work"], "network": [],
            "preview": { "types": {}, "sniffText": true },
            "mcp": { "enabled": false, "allowChanges": false, "sendContents": false },
        });
        expected["ai"] = serde_json::json!({ "enabled": false, "endpoint": "http://127.0.0.1:1/v1", "headers": "", "model": "m", "sendContents": false, "sendImages": false, "visionModel": "", "autoApply": false, "semantic": false, "embeddingModel": "", "semanticFolders": [] });
        expected["fullText"] = false.into();
        expected["fullTextFolders"] = serde_json::json!([]);
        expected["fullTextSeen"] = false.into();
        // A drive letter is no path on macOS and Linux.
        if !cfg!(windows) {
            expected["favorites"] = serde_json::json!([]);
        }
        assert_eq!(s, expected);
        fs::write(&file, r#"{"start":"computer","tooltips":false}"#).unwrap();
        let s = Settings::load(&file).unwrap();
        assert_eq!((s.start, s.tooltips, s.status_bar), (Start::Computer, false, true));
    }

    #[test]
    fn folders_left_out_by_default_come_once() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        fs::write(&file, r#"{"indexExclude":["$Recycle.Bin","System Volume Information","D:\\Backup","Node_Modules"]}"#).unwrap();
        let mut s = Settings::load(&file).unwrap();
        let mut expected: Vec<String> = ["$Recycle.Bin", "System Volume Information", "D:\\Backup", "Node_Modules"].map(String::from).to_vec();
        expected.extend(INDEX_EXCLUDE[INDEX_EXCLUDE_BEFORE..].iter().filter(|n| **n != "node_modules").map(|n| n.to_string()));
        assert_eq!(s.index_exclude, expected);
        // What the user takes out stays out, even when what they send leaves the count out.
        s.index_exclude.retain(|x| x != "target");
        let mut sent = serde_json::to_value(&s).unwrap();
        sent.as_object_mut().unwrap().remove("indexExcludeKnown");
        serde_json::from_value::<Settings>(sent).unwrap().save(&file).unwrap();
        let again = Settings::load(&file).unwrap();
        assert!(!again.index_exclude.iter().any(|x| x == "target"));
        assert_eq!(again.index_exclude.len(), expected.len() - 1);
    }

    #[test]
    fn damaged_settings_fall_back_and_every_copy_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        for text in ["{nope", "{again"] {
            fs::write(&file, text).unwrap();
            assert!(!Settings::load(&file).unwrap().ai.enabled);
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut kept: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| fs::read_to_string(e.unwrap().path()).unwrap())
            .collect();
        kept.sort();
        assert_eq!(kept, ["{again", "{nope"]);
        let names = fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap());
        assert!(names.into_iter().all(|n| n.starts_with("settings.json.") && n.ends_with(".bad")));
    }

    #[cfg(windows)]
    #[test]
    fn settings_that_cannot_be_read_are_not_taken_for_missing() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        fs::write(&file, r#"{"language":"ko"}"#).unwrap();
        let held = fs::OpenOptions::new().read(true).share_mode(0).open(&file).unwrap();
        assert!(Settings::load(&file).is_none());
        drop(held);
        assert_eq!(Settings::load(&file).unwrap().language, Language::Ko);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "nothing set aside");

        // A drive or share that is not there yet, as at sign-in, says not found too.
        let free = ('D'..='Z').map(|c| std::path::PathBuf::from(format!(r"{c}:\"))).find(|root| fs::metadata(root).is_err());
        if let Some(root) = free {
            assert!(Settings::load(&root.join("FolderAI").join("settings.json")).is_none());
        }
    }
}
