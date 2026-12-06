//! Network locations: shared folders and WebDAV sites, which Windows reaches
//! as UNC paths, the latter through its WebClient service. Windows asks for
//! a name and password if one is needed, and keeps them itself.

use crate::{platform, Code, Error, PathKey, Result};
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

/// `%20` and the like, as UTF-8.
fn decode(part: &str) -> String {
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

/// Connects to the location, as drive `letter` that comes back at sign-in,
/// or without a drive. Returns where to open it. A WebDAV site that can't be
/// reached while WebClient is not running fails as `WebClient`, so the user
/// learns how to start it.
pub fn connect(window: isize, input: &str, letter: Option<char>) -> Result<PathKey> {
    let remote = remote(input)?;
    let letter = letter.map(|l| l.to_ascii_uppercase());
    if letter.is_some_and(|l| !l.is_ascii_uppercase()) {
        return Err(Error::new(Code::InvalidName, input.to_owned()));
    }
    platform::connect_network(window, &remote.unc, letter).map_err(|e| {
        if remote.webdav && e.code != Code::Cancelled && !platform::web_client_running() {
            Error::new(Code::WebClient, e.detail)
        } else {
            e
        }
    })?;
    Ok(PathKey(PathBuf::from(match letter {
        Some(l) => format!(r"{l}:\"),
        None => remote.unc,
    })))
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
    fn only_letters_name_drives() {
        assert_eq!(connect(0, r"\\server\share", Some('1')).unwrap_err().code, Code::InvalidName);
    }
}
