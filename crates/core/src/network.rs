//! Network locations: shared folders and WebDAV sites, which Windows reaches
//! as UNC paths, the latter through its WebClient service. macOS and Linux
//! mount shared folders from `smb://` addresses instead. The system asks for
//! a name and password if one is needed, and keeps them itself: Windows, the
//! Keychain, or the desktop's keyring.

use crate::{platform, Code, Error, PathKey, Result};
use serde::Serialize;
use std::path::PathBuf;

#[derive(Debug, PartialEq, Eq)]
pub struct Remote {
    /// `\\server\share\folder`, or `\\host@SSL\DavWWWRoot\folder` for WebDAV.
    pub unc: String,
    pub webdav: bool,
}

/// Reads what the user typed: a UNC path, an `smb://` address, or a WebDAV
/// site's `http://` or `https://` address.
pub fn remote(input: &str) -> Result<Remote> {
    let text = input.trim().trim_matches('"');
    let invalid = || Error::new(Code::InvalidPath, input.to_owned());
    let lower = text.to_ascii_lowercase();
    if let Some((scheme, _)) = lower.split_once("://") {
        let rest = &text[scheme.len() + 3..];
        let rest = rest.split(['?', '#']).next().unwrap_or_default();
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        // Windows asks for the name itself.
        let host_port = authority.rsplit('@').next().unwrap_or_default();
        let (host, port) = match host_port.rsplit_once(':') {
            Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => (h, Some(p)),
            _ => (host_port, None),
        };
        if host.is_empty() || host.contains(['\\', '/']) {
            return Err(invalid());
        }
        let parts: Vec<String> = path.split('/').filter(|p| !p.is_empty()).map(decode).collect();
        if parts.iter().any(|p| p.contains(['\\', '/']) || p == ".." || p == ".") {
            return Err(invalid());
        }
        let mut unc = format!(r"\\{host}");
        match scheme {
            "smb" => {
                if parts.is_empty() {
                    return Err(invalid());
                }
                return Ok(Remote { unc: format!(r"{unc}\{}", parts.join(r"\")), webdav: false });
            }
            "https" | "http" => {
                let ssl = scheme == "https";
                if ssl {
                    unc.push_str("@SSL");
                }
                if let Some(port) = port.filter(|p| *p != if ssl { "443" } else { "80" }) {
                    unc.push('@');
                    unc.push_str(port);
                }
                unc.push_str(r"\DavWWWRoot");
                for part in parts {
                    unc.push('\\');
                    unc.push_str(&part);
                }
                return Ok(Remote { unc, webdav: true });
            }
            _ => return Err(invalid()),
        }
    }
    let unc = text.replace('/', r"\");
    let rest = unc.strip_prefix(r"\\").ok_or_else(invalid)?;
    let parts: Vec<&str> = rest.split('\\').filter(|p| !p.is_empty()).collect();
    if parts.len() < 2 || parts.iter().any(|p| *p == ".." || *p == ".") {
        return Err(invalid());
    }
    let webdav = parts[0].to_ascii_lowercase().contains("@ssl") || parts[1].eq_ignore_ascii_case("DavWWWRoot");
    Ok(Remote { unc: format!(r"\\{}", parts.join(r"\")), webdav })
}

/// A shared folder as macOS and Linux reach it, and a folder inside it.
#[derive(Debug, PartialEq, Eq)]
pub struct Share {
    pub host: String,
    pub share: String,
    pub rest: Vec<String>,
}

impl Share {
    /// `smb://host/share`, `\\host\share` or `//host/share`, and a folder
    /// further in. WebDAV sites are Windows' only.
    pub fn parse(input: &str) -> Result<Share> {
        let remote = remote(input)?;
        if remote.webdav {
            return Err(Error::new(Code::Unsupported, input.to_owned()));
        }
        let mut parts = remote.unc.trim_start_matches('\\').split('\\').map(str::to_owned);
        match (parts.next(), parts.next()) {
            (Some(host), Some(share)) => Ok(Share { host, share, rest: parts.collect() }),
            _ => Err(Error::new(Code::InvalidPath, input.to_owned())),
        }
    }

    /// The share itself, which is what gets mounted.
    pub fn url(&self) -> Result<String> {
        smb_url(&self.host, std::iter::once(&self.share))
    }

    /// The share and the folder in it, as Network keeps it.
    pub fn address(&self) -> Result<String> {
        smb_url(&self.host, std::iter::once(&self.share).chain(&self.rest))
    }

    /// Whether `//user@host/share`, as the system lists a mounted share, is this one.
    pub fn is_source(&self, source: &str) -> bool {
        let Some((authority, path)) = source.strip_prefix("//").and_then(|s| s.split_once('/')) else { return false };
        let host = decode(authority.rsplit('@').next().unwrap_or_default());
        let share = decode(path.split('/').next().unwrap_or_default());
        host.to_lowercase() == self.host.to_lowercase() && share.to_lowercase() == self.share.to_lowercase()
    }

    /// The folder in it, under where the share is mounted.
    pub fn under(&self, root: PathBuf) -> PathKey {
        PathKey(self.rest.iter().fold(root, |path, part| path.join(part)))
    }
}

/// `smb://host/`, the server itself.
pub fn server_url(host: &str) -> Result<String> {
    smb_url(host, [])
}

/// A folder a server shares, and its address on this system.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct ServerShare {
    pub name: String,
    pub address: String,
}

/// What typing a server's address alone gives.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Shares {
    /// Its shares, as Explorer and GNOME's Files list them.
    List(Vec<ServerShare>),
    /// The one picked in Finder's own window, mounted.
    Opened(PathKey),
}

/// The folders that `host` shares. macOS has Finder's window to pick one
/// instead, and mounts it. The server may want a name and password first.
pub fn server_shares(window: isize, host: &str) -> Result<Shares> {
    let host = host.trim();
    if host.is_empty() || host.contains(['\\', '/', '?']) || host.chars().any(char::is_whitespace) || host == "." {
        return Err(Error::new(Code::InvalidPath, host.to_owned()));
    }
    if cfg!(target_os = "macos") {
        return Ok(Shares::Opened(PathKey(platform::pick_share(window, &server_url(host)?)?)));
    }
    let mut list = platform::server_shares(window, host)?
        .into_iter()
        .map(|name| {
            let address = if cfg!(windows) {
                format!(r"\\{host}\{name}")
            } else {
                Share { host: host.to_owned(), share: name.clone(), rest: Vec::new() }.address()?
            };
            Ok(ServerShare { name, address })
        })
        .collect::<Result<Vec<_>>>()?;
    list.sort_by_key(|s| s.name.to_lowercase());
    Ok(Shares::List(list))
}

fn smb_url<'a>(host: &str, parts: impl IntoIterator<Item = &'a String>) -> Result<String> {
    let invalid = || Error::new(Code::InvalidPath, host.to_owned());
    let mut url = url::Url::parse(&format!("smb://{host}/")).map_err(|_| invalid())?;
    url.path_segments_mut().map_err(|()| invalid())?.pop_if_empty().extend(parts);
    Ok(url.into())
}

/// `%20` and the like, as UTF-8.
pub(crate) fn decode(part: &str) -> String {
    let bytes = part.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(b)) => {
                out.push(b);
                i += 3;
            }
            (b, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| part.to_owned())
}

/// A location that was connected: what Network keeps, and where to open it.
#[derive(Debug, Serialize)]
pub struct Connected {
    pub address: String,
    pub path: PathKey,
}

/// Connects to the location, as drive `letter` that comes back at sign-in,
/// or without a drive. Outside Windows it mounts the shared folder, and
/// there is no drive letter. A WebDAV site that can't be reached while
/// WebClient is not running fails as `WebClient`, so the user learns how to
/// start it.
pub fn connect(window: isize, input: &str, letter: Option<char>) -> Result<Connected> {
    let letter = letter.map(|l| l.to_ascii_uppercase());
    if letter.is_some_and(|l| !l.is_ascii_uppercase()) {
        return Err(Error::new(Code::InvalidName, input.to_owned()));
    }
    if cfg!(windows) {
        connect_unc(window, input, letter)
    } else {
        let share = Share::parse(input)?;
        Ok(Connected { address: share.address()?, path: mount(window, &share)? })
    }
}

/// Where to open a location under Network. Windows connects first if a
/// password is what is missing; elsewhere a shared folder is mounted first
/// if it is not already. Either can ask for a password.
pub fn open(window: isize, address: &str) -> Result<PathKey> {
    if cfg!(windows) {
        return Ok(reach_unc(window, address)?.unwrap_or_else(|| PathKey(PathBuf::from(address))));
    }
    mount(window, &Share::parse(address)?)
}

/// Where each location is mounted now, asking no server.
pub fn mounted(addresses: &[String]) -> Vec<Option<PathKey>> {
    addresses
        .iter()
        .map(|address| {
            if cfg!(windows) {
                return Some(PathKey(PathBuf::from(address)));
            }
            let share = Share::parse(address).ok()?;
            platform::share_mount(&share).map(|root| share.under(root))
        })
        .collect()
}

/// A shared folder typed in the address bar, such as `\\server\share\folder`
/// or `smb://server/share`, connected or mounted first if it must be, so
/// that the system can ask for a password. `None` for anything else, which
/// is the address bar's to make sense of.
pub fn reach(window: isize, text: &str) -> Result<Option<PathKey>> {
    let text = text.trim().trim_matches('"').trim();
    let smb = text.get(..6).is_some_and(|s| s.eq_ignore_ascii_case("smb://"));
    // `\\?\` and `\\.\` are Windows' own paths, not servers.
    if !(smb || text.starts_with(r"\\")) || text.starts_with(r"\\?\") || text.starts_with(r"\\.\") {
        return Ok(None);
    }
    if cfg!(windows) {
        return reach_unc(window, text);
    }
    match Share::parse(text) {
        Ok(share) => mount(window, &share).map(Some),
        Err(_) => Ok(None),
    }
}

/// Windows opens a UNC path as it is, once it has a session with the
/// server: the user is asked for a password only when that is what is missing.
fn reach_unc(window: isize, text: &str) -> Result<Option<PathKey>> {
    let Ok(remote) = remote(text) else { return Ok(None) };
    if remote.webdav {
        return Ok(None);
    }
    let path = PathBuf::from(&remote.unc);
    match std::fs::metadata(crate::paths::io(&path)) {
        Ok(_) => return Ok(Some(PathKey(path))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => {}
    }
    let unc = connect_server(&remote.unc, |unc| platform::connect_network(window, &share_root(unc), None))?;
    Ok(Some(PathKey(PathBuf::from(unc))))
}

/// Connects `unc`, or the same place by the server's IPv4 address when
/// Windows already has a session with the server under another name and
/// password: it keeps one per server name, and the address counts as
/// another. The UNC path that was connected comes back.
fn connect_server(unc: &str, connect: impl Fn(&str) -> Result<()>) -> Result<String> {
    match connect(unc) {
        Err(e) if e.code == Code::CredentialConflict => {
            let other = by_address(unc).ok_or(e)?;
            connect(&other)?;
            Ok(other)
        }
        connected => connected.map(|()| unc.to_owned()),
    }
}

/// `\\server\share\folder` as `\\192.0.2.1\share\folder`. `None` when the
/// server is named by its address already, is a WebDAV site, or does not resolve.
fn by_address(unc: &str) -> Option<String> {
    use std::net::{IpAddr, ToSocketAddrs};
    let (host, rest) = unc.strip_prefix(r"\\")?.split_once('\\')?;
    if host.contains('@') || host.parse::<IpAddr>().is_ok() {
        return None;
    }
    let ip = (host, 445).to_socket_addrs().ok()?.find(|a| a.is_ipv4())?.ip();
    Some(format!(r"\\{ip}\{rest}"))
}

/// `\\server\share` of `\\server\share\folder`, which is what Windows connects to.
fn share_root(unc: &str) -> String {
    unc.splitn(5, '\\').take(4).collect::<Vec<_>>().join("\\")
}

fn mount(window: isize, share: &Share) -> Result<PathKey> {
    let root = match platform::share_mount(share) {
        Some(root) => root,
        None => platform::mount_share(window, share)?,
    };
    Ok(share.under(root))
}

fn connect_unc(window: isize, input: &str, letter: Option<char>) -> Result<Connected> {
    let remote = remote(input)?;
    let unc = connect_server(&remote.unc, |unc| platform::connect_network(window, unc, letter)).map_err(|e| {
        if remote.webdav && e.code != Code::Cancelled && !platform::web_client_running() {
            Error::new(Code::WebClient, e.detail)
        } else {
            e
        }
    })?;
    let path = PathKey(PathBuf::from(match letter {
        Some(l) => format!(r"{l}:\"),
        None => unc.clone(),
    }));
    Ok(Connected { address: unc, path })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unc(input: &str) -> (String, bool) {
        let r = remote(input).unwrap();
        (r.unc, r.webdav)
    }

    #[test]
    fn webdav_addresses_become_unc_paths() {
        assert_eq!(unc("https://dav.example.com/remote.php/dav/files/me"), (r"\\dav.example.com@SSL\DavWWWRoot\remote.php\dav\files\me".into(), true));
        assert_eq!(unc("http://nas:5005/home/"), (r"\\nas@5005\DavWWWRoot\home".into(), true));
        assert_eq!(unc("HTTPS://user@nas:443/My%20Files?x=1"), (r"\\nas@SSL\DavWWWRoot\My Files".into(), true));
        assert_eq!(unc("https://nas:8443"), (r"\\nas@SSL@8443\DavWWWRoot".into(), true));
        assert_eq!(unc(r"\\host@SSL\DavWWWRoot\path"), (r"\\host@SSL\DavWWWRoot\path".into(), true));
    }

    #[test]
    fn shared_folders_stay_as_they_are() {
        assert_eq!(unc(r"  \\server\share\sub\ "), (r"\\server\share\sub".into(), false));
        assert_eq!(unc("//server/share"), (r"\\server\share".into(), false));
        assert_eq!(unc("smb://server/share/%ED%95%9C"), (r"\\server\share\한".into(), false));
        assert_eq!(unc(r#""\\server\share""#), (r"\\server\share".into(), false));
    }

    #[test]
    fn rejects_what_is_no_network_location() {
        for wrong in ["", r"C:\Users", r"\\server", "smb://server", "ftp://host/a", "https://", "https://host/../x", "https://host/a%2Fb", r"\\server\..\x"] {
            assert!(remote(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn shares_outside_windows_are_smb_addresses() {
        let share = Share::parse(r"\\192.168.0.10\공유 폴더\sub").unwrap();
        assert_eq!((share.host.as_str(), share.share.as_str(), share.rest.as_slice()), ("192.168.0.10", "공유 폴더", &["sub".to_owned()][..]));
        assert_eq!(share.url().unwrap(), "smb://192.168.0.10/%EA%B3%B5%EC%9C%A0%20%ED%8F%B4%EB%8D%94");
        let address = share.address().unwrap();
        assert_eq!(address, "smb://192.168.0.10/%EA%B3%B5%EC%9C%A0%20%ED%8F%B4%EB%8D%94/sub");
        assert_eq!(Share::parse(&address).unwrap(), share, "what Network keeps reads back the same");
        assert_eq!(Share::parse("smb://me@NAS/Media").unwrap().address().unwrap(), "smb://NAS/Media");
        assert_eq!(Share::parse("//nas/media/").unwrap().rest, Vec::<String>::new());
        assert_eq!(Share::parse("https://dav.example.com/x").unwrap_err().code, Code::Unsupported);
        assert_eq!(Share::parse(r"\\server").unwrap_err().code, Code::InvalidPath);
    }

    #[test]
    fn mounted_shares_are_known_by_their_source() {
        let share = Share::parse("smb://NAS/My Files/a").unwrap();
        assert!(share.is_source("//kim@nas/my%20files"));
        assert!(share.is_source("//nas/My Files"));
        assert!(share.is_source("//GUEST:@NAS/My%20Files"));
        assert!(!share.is_source("//nas/other"));
        assert!(!share.is_source("//other/My Files"));
        assert!(!share.is_source("/dev/disk2s1"));
        assert_eq!(share.under(PathBuf::from("/Volumes/My Files")).0, PathBuf::from("/Volumes/My Files/a"));
    }

    #[test]
    fn the_address_bar_leaves_other_text_alone() {
        for other in ["", "notepad", r"C:\Users", "/Users/kim", "https://example.com", r"\\?\C:\x", r"\\.\pipe\x", "//server/share"] {
            assert_eq!(reach(0, other).unwrap(), None, "{other}");
        }
        assert_eq!(share_root(r"\\server\share\a\b"), r"\\server\share");
        assert_eq!(share_root(r"\\server\share"), r"\\server\share");
    }

    #[test]
    fn servers_are_reached_again_by_their_address() {
        assert_eq!(by_address(r"\\localhost\share\folder").as_deref(), Some(r"\\127.0.0.1\share\folder"));
        assert_eq!(by_address(r"\\127.0.0.1\share"), None);
        assert_eq!(by_address(r"\\host@SSL\DavWWWRoot"), None);
        let tried = std::cell::RefCell::new(Vec::new());
        let unc = connect_server(r"\\localhost\share", |unc| {
            tried.borrow_mut().push(unc.to_owned());
            if unc.contains("localhost") { Err(Error::new(Code::CredentialConflict, unc)) } else { Ok(()) }
        });
        assert_eq!(unc.unwrap(), r"\\127.0.0.1\share");
        assert_eq!(tried.borrow().len(), 2);
    }

    #[test]
    fn servers_are_named_alone() {
        assert_eq!(server_url("192.168.0.10").unwrap(), "smb://192.168.0.10/");
        for wrong in ["", " ", "a b", r"a\b", "a/b", "?", "."] {
            assert_eq!(server_shares(0, wrong).unwrap_err().code, Code::InvalidPath, "{wrong}");
        }
    }

    #[test]
    fn only_letters_name_drives() {
        assert_eq!(connect(0, r"\\server\share", Some('1')).unwrap_err().code, Code::InvalidName);
    }
}
