//! New releases on GitHub, and installing one. Only GitHub's own hosts are
//! contacted, over https.

use crate::progress::Progress;
use crate::{Code, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use url::Url;

const LATEST: &str = "https://api.github.com/repos/geniuskey/folderai/releases/latest";
const HOSTS: [&str; 4] =
    ["api.github.com", "github.com", "objects.githubusercontent.com", "release-assets.githubusercontent.com"];
const MAX_INSTALLER: u64 = 512 << 20;
const MAX_NOTES: usize = 4000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Update {
    pub version: String,
    pub notes: String,
    /// The release page.
    pub page: String,
    /// The installer.
    pub url: String,
    pub name: String,
    pub size: u64,
    /// Hex SHA-256 of the installer, if GitHub reports one.
    pub sha256: Option<String>,
}

fn failed(e: impl std::fmt::Display) -> Error {
    Error::new(Code::Update, e.to_string())
}

fn version(text: &str) -> Option<(u64, u64, u64)> {
    let mut parts = text.trim().trim_start_matches(['v', 'V']).split('.').map(|p| p.parse::<u64>().ok());
    let v = (parts.next()??, parts.next()??, parts.next().unwrap_or(Some(0))?);
    parts.next().is_none().then_some(v)
}

fn allowed(url: &str) -> Result<Url> {
    let url = Url::parse(url).map_err(failed)?;
    let host = url.host_str().unwrap_or("");
    if url.scheme() == "https" && url.port().is_none() && HOSTS.contains(&host) {
        Ok(url)
    } else {
        Err(failed(format!("not allowed: {}", url.origin().ascii_serialization())))
    }
}

/// Only an x64 setup program, named by its own release.
fn installer_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with("_x64-setup.exe") && !name.contains(['/', '\\', ':']) && !name.starts_with('.')
}

/// The release, if it is newer than `current` and has an installer.
fn newer(release: &Value, current: &str) -> Option<Update> {
    if release["draft"].as_bool() == Some(true) || release["prerelease"].as_bool() == Some(true) {
        return None;
    }
    let tag = release["tag_name"].as_str()?;
    if version(tag)? <= version(current)? {
        return None;
    }
    let asset = release["assets"].as_array()?.iter().find(|a| a["name"].as_str().is_some_and(installer_name))?;
    let url = asset["browser_download_url"].as_str()?;
    allowed(url).ok()?;
    let sha256 = asset["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).map(str::to_ascii_lowercase);
    Some(Update {
        version: tag.trim_start_matches(['v', 'V']).into(),
        notes: release["body"].as_str().unwrap_or("").chars().take(MAX_NOTES).collect(),
        page: release["html_url"].as_str().filter(|p| allowed(p).is_ok()).unwrap_or("").into(),
        url: url.into(),
        name: asset["name"].as_str()?.into(),
        size: asset["size"].as_u64()?,
        sha256,
    })
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(true)
        // Each redirect is checked against the allowed hosts.
        .max_redirects(0)
        .http_status_as_error(false)
        .user_agent("FolderAI-updater")
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(timeout))
        .build()
        .into()
}

fn get(http: &ureq::Agent, url: &str, accept: &str) -> Result<ureq::http::Response<ureq::Body>> {
    let mut url = allowed(url)?;
    for _ in 0..5 {
        let response = http.get(url.as_str()).header("Accept", accept).call().map_err(failed)?;
        let status = response.status().as_u16();
        if !(300..400).contains(&status) {
            return if status == 200 { Ok(response) } else { Err(failed(format!("HTTP {status}"))) };
        }
        let location = response.headers().get("location").and_then(|l| l.to_str().ok());
        let next = url.join(location.ok_or_else(|| failed(format!("HTTP {status}")))?).map_err(failed)?;
        url = allowed(next.as_str())?;
    }
    Err(failed("too many redirects"))
}

/// The latest release, if it is newer than `current`.
pub fn check(current: &str) -> Result<Option<Update>> {
    let mut response = get(&agent(Duration::from_secs(20)), LATEST, "application/vnd.github+json")?;
    let text = response.body_mut().with_config().limit(4 << 20).read_to_string().map_err(failed)?;
    let release: Value = serde_json::from_str(&text).map_err(failed)?;
    Ok(newer(&release, current))
}

/// Downloads the installer into `dir`, and checks its size and digest.
pub fn download(update: &Update, dir: &Path, progress: &Progress) -> Result<PathBuf> {
    if !installer_name(&update.name) || update.size == 0 || update.size > MAX_INSTALLER {
        return Err(failed("unexpected installer"));
    }
    allowed(&update.url)?;
    fs::create_dir_all(dir)?;
    let file = dir.join(&update.name);
    let part = dir.join(format!("{}.part", update.name));
    progress.start(1);
    progress.expect(update.size);
    progress.working_on(&file);
    let result = fetch(update, &part, progress).and_then(|()| Ok(fs::rename(&part, &file)?));
    if result.is_err() {
        let _ = fs::remove_file(&part);
    }
    result?;
    progress.item_done();
    Ok(file)
}

fn fetch(update: &Update, part: &Path, progress: &Progress) -> Result<()> {
    let mut response = get(&agent(Duration::from_secs(30 * 60)), &update.url, "application/octet-stream")?;
    let mut reader = response.body_mut().with_config().limit(update.size + 1).reader();
    let mut out = fs::File::create(part)?;
    let mut hash = Sha256::new();
    let (mut buf, mut total) = (vec![0; 64 * 1024], 0u64);
    loop {
        progress.check()?;
        let n = reader.read(&mut buf).map_err(failed)?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])?;
        hash.update(&buf[..n]);
        total += n as u64;
        progress.copied(n as u64);
    }
    out.sync_all()?;
    if total != update.size {
        return Err(failed(format!("size {total}, expected {}", update.size)));
    }
    let digest: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    match &update.sha256 {
        Some(expected) if *expected != digest => Err(failed("digest mismatch")),
        _ => Ok(()),
    }
}

/// Starts the installer without questions. It closes this app if it still
/// runs, installs over it and starts it again.
pub fn launch(installer: &Path) -> Result<()> {
    std::process::Command::new(installer).args(["/P", "/R", "/UPDATE"]).spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn release(tag: &str) -> Value {
        json!({
            "tag_name": tag, "draft": false, "prerelease": false, "body": "notes",
            "html_url": format!("https://github.com/geniuskey/folderai/releases/tag/{tag}"),
            "assets": [
                { "name": "notes.txt", "size": 1, "browser_download_url": "https://github.com/x/notes.txt" },
                {
                    "name": "Folderai_0.3.0_x64-setup.exe", "size": 1234, "digest": "sha256:ABCD",
                    "browser_download_url":
                        "https://github.com/geniuskey/folderai/releases/download/v0.3.0/Folderai_0.3.0_x64-setup.exe",
                },
            ],
        })
    }

    #[test]
    fn versions_compare_by_number() {
        assert_eq!(version("v0.10.2"), Some((0, 10, 2)));
        assert_eq!(version("1.2"), Some((1, 2, 0)));
        assert_eq!(version("v1.2.3-beta"), None);
        assert_eq!(version("1.2.3.4"), None);
        assert!(version("v0.10.0") > version("0.9.9"));
    }

    #[test]
    fn only_a_newer_release_with_an_installer_is_offered() {
        let found = newer(&release("v0.3.0"), "0.2.0").unwrap();
        assert_eq!((found.version.as_str(), found.size), ("0.3.0", 1234));
        assert_eq!(found.name, "Folderai_0.3.0_x64-setup.exe");
        assert_eq!(found.sha256.as_deref(), Some("abcd"));
        assert!(newer(&release("v0.2.0"), "0.2.0").is_none());
        assert!(newer(&release("v0.1.9"), "0.2.0").is_none());
        let mut draft = release("v0.3.0");
        draft["prerelease"] = json!(true);
        assert!(newer(&draft, "0.2.0").is_none());
        let mut elsewhere = release("v0.3.0");
        elsewhere["assets"][1]["browser_download_url"] = json!("http://github.com/a_x64-setup.exe");
        assert!(newer(&elsewhere, "0.2.0").is_none());
        elsewhere["assets"][1]["browser_download_url"] = json!("https://example.com/a_x64-setup.exe");
        assert!(newer(&elsewhere, "0.2.0").is_none());
    }

    #[test]
    fn only_github_hosts_over_https_are_allowed() {
        assert!(allowed("https://release-assets.githubusercontent.com/a?b=c").is_ok());
        assert!(allowed("https://api.github.com/repos").is_ok());
        assert!(allowed("https://github.com.evil.com/").is_err());
        assert!(allowed("https://github.com:8443/").is_err());
        assert!(allowed("file:///C:/x.exe").is_err());
    }

    #[test]
    fn odd_installers_are_not_downloaded() {
        let dir = tempfile::tempdir().unwrap();
        let mut update = newer(&release("v0.3.0"), "0.2.0").unwrap();
        update.name = "..\\evil_x64-setup.exe".into();
        assert_eq!(download(&update, dir.path(), &Progress::default()).unwrap_err().code, Code::Update);
        assert!(!installer_name("x64-setup.exe.zip"));
        assert!(installer_name("Folderai_1.0.0_x64-setup.exe"));
    }
}
