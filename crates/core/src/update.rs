//! New releases on GitHub, and installing one. Only GitHub's own hosts are
//! contacted, over https, and only an installer signed with one of the app's
//! keys is started. On macOS the app itself is downloaded, as an archive, and
//! put in place of the running one.

use crate::progress::Progress;
use crate::{Code, Error, Result};
use base64::Engine;
use minisign_verify::{PublicKey, Signature, StreamVerifier};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use url::Url;

macro_rules! repo {
    () => {
        "geniuskey/folderai"
    };
}

const LATEST: &str = concat!("https://api.github.com/repos/", repo!(), "/releases/latest");
/// The pages and installers of this app's releases.
const RELEASES: &str = concat!("https://github.com/", repo!(), "/releases");
const HOSTS: [&str; 4] =
    ["api.github.com", "github.com", "objects.githubusercontent.com", "release-assets.githubusercontent.com"];
const MAX_INSTALLER: u64 = 512 << 20;
/// Minisign keys that release installers are signed with, as `tauri signer`
/// makes them. A new key is added a release before the old one is dropped.
const KEYS: [&str; 1] = ["RWQX6KUv0n3P3QT/CC66/RpQbB/GkizKvFUALiB1kRl/qM8/+TElLOAN"];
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
    /// Hex SHA-256 of the installer, as GitHub reports it.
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

/// An allowed URL below `RELEASES` and `sub`, such as `download/`.
fn release_url(url: &str, sub: &str) -> Result<Url> {
    let url = allowed(url)?;
    if url.as_str().starts_with(&format!("{RELEASES}/{sub}")) {
        Ok(url)
    } else {
        Err(failed(format!("not one of the app's releases: {url}")))
    }
}

/// 64 lowercase hex digits.
fn sha256_hex(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn newer_version(update: &str, current: &str) -> bool {
    version(update).zip(version(current)).is_some_and(|(update, current)| update > current)
}

const WINDOWS_SETUP: &str = "_x64-setup.exe";
const MAC_APP: &str = "_macos-arm64.app.tar.gz";
/// What this system installs from, where the app installs updates itself.
const INSTALLER: Option<&str> = if cfg!(windows) {
    Some(WINDOWS_SETUP)
} else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
    Some(MAC_APP)
} else {
    None
};

/// An installer of this kind, named by its own release.
fn is_installer(name: &str, kind: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(kind) && lower.len() > kind.len() && !name.contains(['/', '\\', ':']) && !name.starts_with('.')
}

fn installer_name(name: &str) -> bool {
    INSTALLER.is_some_and(|kind| is_installer(name, kind))
}

/// The release, if it is newer than `current`. Where the app installs it
/// (`installer` names its kind), a newer one without an installer, its digest
/// and its signature fails, so that the user gets it by hand. Elsewhere it is
/// only pointed to, and its page has what to download.
fn newer(release: &Value, current: &str, installer: Option<&str>) -> Result<Option<Update>> {
    if release["draft"].as_bool() == Some(true) || release["prerelease"].as_bool() == Some(true) {
        return Ok(None);
    }
    let Some(tag) = release["tag_name"].as_str().filter(|tag| newer_version(tag, current)) else { return Ok(None) };
    let version = tag.trim_start_matches(['v', 'V']).to_string();
    let notes: String = release["body"].as_str().unwrap_or("").chars().take(MAX_NOTES).collect();
    let page = release["html_url"].as_str().filter(|p| release_url(p, "").is_ok());
    let Some(kind) = installer else {
        let page = page.ok_or_else(|| failed(format!("{tag} has no release page")))?;
        return Ok(Some(Update { version, notes, page: page.into(), url: String::new(), name: String::new(), size: 0, sha256: None }));
    };
    let update = || {
        let asset = release["assets"].as_array()?.iter().find(|a| a["name"].as_str().is_some_and(|n| is_installer(n, kind)))?;
        let url = asset["browser_download_url"].as_str()?;
        release_url(url, "download/").ok()?;
        let signed = format!("{url}.sig");
        release["assets"].as_array()?.iter().find(|a| a["browser_download_url"].as_str() == Some(&signed))?;
        let sha256 = Some(asset["digest"].as_str()?.strip_prefix("sha256:")?.to_ascii_lowercase()).filter(|d| sha256_hex(d))?;
        Some(Update {
            version: version.clone(),
            notes: notes.clone(),
            page: page.unwrap_or("").into(),
            url: url.into(),
            name: asset["name"].as_str()?.into(),
            size: asset["size"].as_u64()?,
            sha256: Some(sha256),
        })
    };
    update().map(Some).ok_or_else(|| failed(format!("{tag} has no signed installer with a SHA-256 digest")))
}

/// The response to a request that has been sent: its status, where it
/// redirects to, its length if the server says, and its body.
struct Response {
    status: u16,
    location: Option<String>,
    length: Option<u64>,
    body: Box<dyn Read + Send>,
}

fn status_error(status: u16) -> Error {
    match status {
        407 => failed("HTTP 407: the proxy server asks for a sign-in"),
        _ => failed(format!("HTTP {status}")),
    }
}

/// Follows redirects itself, so that each one is checked against the allowed hosts.
fn get(url: &str, accept: &str, stall: Duration) -> Result<Response> {
    let mut url = allowed(url)?;
    for _ in 0..5 {
        let response = net::open(url.as_str(), accept, stall)?;
        if !(300..400).contains(&response.status) {
            return if response.status == 200 { Ok(response) } else { Err(status_error(response.status)) };
        }
        let next = url.join(&response.location.ok_or_else(|| status_error(response.status))?).map_err(failed)?;
        url = allowed(next.as_str())?;
    }
    Err(failed("too many redirects"))
}

/// Through Windows' own internet settings, as the browser goes: the proxy
/// they name or find (WPAD, PAC), the proxy sign-in with the Windows account,
/// and the certificates Windows trusts, such as those of a company's proxy
/// that inspects https. When the revocation of a certificate cannot be
/// checked, as inside many company networks, the request is sent again
/// without that check, as browsers do: the installer is checked against
/// its signature anyway.
#[cfg(windows)]
mod net {
    use super::{failed, Response};
    use crate::Result;
    use std::ffi::c_void;
    use std::io::{self, Read};
    use std::time::Duration;
    use windows::core::{w, HSTRING, PCWSTR, PWSTR};
    use windows::Win32::Foundation::{GlobalFree, HGLOBAL};
    use windows::Win32::Networking::WinInet::*;

    struct Handle(*mut c_void);

    // A WinINet handle may be used from any thread, one at a time.
    unsafe impl Send for Handle {}

    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe {
                let _ = InternetCloseHandle(self.0);
            }
        }
    }

    /// The request is declared first, so that it closes before its connection and session.
    struct Body {
        request: Handle,
        _connection: Handle,
        _session: Handle,
    }

    impl Read for Body {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let mut n = 0u32;
            let want = buf.len().min(u32::MAX as usize) as u32;
            unsafe { InternetReadFile(self.request.0, buf.as_mut_ptr().cast(), want, &mut n) }
                .map_err(|e| io::Error::other(describe(&e)))?;
            Ok(n as usize)
        }
    }

    fn code(e: &windows::core::Error) -> u32 {
        (e.code().0 as u32) & 0xffff
    }

    /// WinINet's messages live in its own module, which the usual lookup misses.
    fn describe(e: &windows::core::Error) -> String {
        let code = code(e);
        let what = match code {
            12002 => "the connection timed out",
            12007 => "the server name could not be resolved",
            12029 | 12030 => "the connection to the server failed",
            12031 => "the connection was reset",
            12037 | 12038 | 12045 | 12055 | 12169 | 12175 | 12179 => "the server's certificate is not trusted",
            12044 => "the server asks for a client certificate",
            12056 | 12057 => "the certificate's revocation could not be checked",
            12157 => "a secure connection could not be made",
            12170 => "the server's certificate was revoked",
            12180 => "the proxy settings could not be found",
            _ => "",
        };
        if what.is_empty() { format!("WinINet {code}") } else { format!("{what} (WinINet {code})") }
    }

    fn handle(raw: *mut c_void) -> std::result::Result<Handle, windows::core::Error> {
        if raw.is_null() { Err(windows::core::Error::from_thread()) } else { Ok(Handle(raw)) }
    }

    /// A text option of a handle, such as the server's certificate.
    fn option_text(handle: &Handle, option: u32) -> Option<String> {
        let mut buf = vec![0u16; 1024];
        loop {
            let mut size = (buf.len() * 2) as u32;
            match unsafe { InternetQueryOptionW(Some(handle.0), option, Some(buf.as_mut_ptr().cast()), &mut size) } {
                Ok(()) => {
                    let text = String::from_utf16_lossy(&buf[..(size as usize / 2).min(buf.len())]);
                    return Some(text.trim_end_matches('\0').trim().to_owned()).filter(|t| !t.is_empty());
                }
                Err(e) if e.code() == windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER.to_hresult() => {
                    buf.resize(size as usize / 2 + 1, 0);
                }
                Err(_) => return None,
            }
        }
    }

    fn query(request: &Handle, level: u32) -> Option<String> {
        let mut buf = vec![0u16; 512];
        loop {
            let mut size = (buf.len() * 2) as u32;
            match unsafe { HttpQueryInfoW(request.0, level, Some(buf.as_mut_ptr().cast()), &mut size, None) } {
                Ok(()) => return Some(String::from_utf16_lossy(&buf[..size as usize / 2])),
                Err(e) if e.code() == windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER.to_hresult() => {
                    buf.resize(size as usize / 2 + 1, 0);
                }
                Err(_) => return None,
            }
        }
    }

    /// A request that has been sent, and whether its certificate's revocation went unchecked.
    struct Sent {
        body: Body,
        unrevoked: bool,
    }

    /// Why a request could not be sent, and the certificate the server or the proxy showed.
    struct Unsent {
        error: windows::core::Error,
        certificate: Option<String>,
    }

    impl From<windows::core::Error> for Unsent {
        fn from(error: windows::core::Error) -> Self {
            Self { error, certificate: None }
        }
    }

    fn send(url: &str, accept: &str, stall: Duration) -> std::result::Result<Sent, Unsent> {
        let url = url::Url::parse(url).map_err(|_| windows::core::Error::from(windows::Win32::Foundation::E_INVALIDARG))?;
        let session = handle(unsafe {
            InternetOpenW(&HSTRING::from("FolderAI-updater"), INTERNET_OPEN_TYPE_PRECONFIG.0, PCWSTR::null(), PCWSTR::null(), 0)
        })?;
        let ms = stall.as_millis().min(u32::MAX as u128) as u32;
        for (option, value) in [
            (INTERNET_OPTION_CONNECT_TIMEOUT, 15_000u32),
            (INTERNET_OPTION_SEND_TIMEOUT, ms),
            (INTERNET_OPTION_RECEIVE_TIMEOUT, ms),
        ] {
            let value = &value as *const u32;
            unsafe { InternetSetOptionW(Some(session.0), option, Some(value.cast()), 4) }?;
        }
        let host = HSTRING::from(url.host_str().unwrap_or(""));
        let connection = handle(unsafe {
            InternetConnectW(session.0, &host, 443, PCWSTR::null(), PCWSTR::null(), INTERNET_SERVICE_HTTP, 0, None)
        })?;
        let mut path = url.path().to_owned();
        if let Some(query) = url.query() {
            path = format!("{path}?{query}");
        }
        let flags = INTERNET_FLAG_SECURE
            | INTERNET_FLAG_NO_AUTO_REDIRECT
            | INTERNET_FLAG_RELOAD
            | INTERNET_FLAG_PRAGMA_NOCACHE
            | INTERNET_FLAG_NO_CACHE_WRITE
            | INTERNET_FLAG_NO_COOKIES
            | INTERNET_FLAG_NO_UI;
        let request = handle(unsafe {
            HttpOpenRequestW(connection.0, w!("GET"), &HSTRING::from(path), PCWSTR::null(), PCWSTR::null(), None, flags, None)
        })?;
        let headers: Vec<u16> = format!("Accept: {accept}\r\n").encode_utf16().collect();
        let send = || unsafe { HttpSendRequestW(request.0, Some(&headers), None, 0) };
        let mut unrevoked = false;
        let mut sent = send();
        if let Err(e) = &sent {
            if matches!(code(e), 12056 | 12057) {
                let mut security = 0u32;
                let mut size = 4u32;
                let _ = unsafe {
                    InternetQueryOptionW(Some(request.0), INTERNET_OPTION_SECURITY_FLAGS, Some((&mut security as *mut u32).cast()), &mut size)
                };
                security |= SECURITY_FLAG_IGNORE_REVOCATION;
                unsafe {
                    InternetSetOptionW(Some(request.0), INTERNET_OPTION_SECURITY_FLAGS, Some((&security as *const u32).cast()), 4)
                }?;
                unrevoked = true;
                sent = send();
            }
        }
        if let Err(error) = sent {
            let certificate = option_text(&request, INTERNET_OPTION_SECURITY_CERTIFICATE);
            return Err(Unsent { error, certificate });
        }
        Ok(Sent { body: Body { request, _connection: connection, _session: session }, unrevoked })
    }

    fn status(body: &Body) -> Option<u16> {
        query(&body.request, HTTP_QUERY_STATUS_CODE).and_then(|s| s.trim().parse().ok())
    }

    pub(super) fn open(url: &str, accept: &str, stall: Duration) -> Result<Response> {
        let Sent { body, .. } = send(url, accept, stall).map_err(|u| failed(describe(&u.error)))?;
        let status = status(&body).ok_or_else(|| failed("no HTTP status"))?;
        let location = query(&body.request, HTTP_QUERY_LOCATION);
        let length = query(&body.request, HTTP_QUERY_CONTENT_LENGTH).and_then(|l| l.trim().parse().ok());
        Ok(Response { status, location, length, body: Box::new(body) })
    }

    /// What a request to `url` comes to, in a line or a few.
    pub(super) fn probe(url: &str) -> String {
        match send(url, "*/*", Duration::from_secs(15)) {
            Ok(sent) => {
                let status = status(&sent.body).map_or_else(|| "no HTTP status".into(), |s| format!("HTTP {s}"));
                if sent.unrevoked { format!("{status}, certificate revocation not checked") } else { status }
            }
            Err(Unsent { error, certificate }) => match certificate {
                Some(certificate) => format!("{}\n{}", describe(&error), indent(&certificate)),
                None => describe(&error),
            },
        }
    }

    fn indent(text: &str) -> String {
        text.lines().map(str::trim).filter(|l| !l.is_empty()).map(|l| format!("    {l}")).collect::<Vec<_>>().join("\n")
    }

    /// Takes a string WinINet allocated for the caller.
    fn take(text: PWSTR) -> Option<String> {
        if text.is_null() {
            return None;
        }
        let value = unsafe { text.to_string() }.ok();
        let _ = unsafe { GlobalFree(Some(HGLOBAL(text.0.cast()))) };
        value.filter(|v| !v.is_empty())
    }

    /// The proxy that Windows' internet settings name.
    pub(super) fn proxy() -> String {
        let mut options = [
            INTERNET_PER_CONN_OPTIONW { dwOption: INTERNET_PER_CONN(INTERNET_PER_CONN_FLAGS_UI), ..Default::default() },
            INTERNET_PER_CONN_OPTIONW { dwOption: INTERNET_PER_CONN_PROXY_SERVER, ..Default::default() },
            INTERNET_PER_CONN_OPTIONW { dwOption: INTERNET_PER_CONN_AUTOCONFIG_URL, ..Default::default() },
        ];
        let mut list = INTERNET_PER_CONN_OPTION_LISTW {
            dwSize: size_of::<INTERNET_PER_CONN_OPTION_LISTW>() as u32,
            dwOptionCount: options.len() as u32,
            pOptions: options.as_mut_ptr(),
            ..Default::default()
        };
        let mut size = list.dwSize;
        let read = unsafe {
            InternetQueryOptionW(None, INTERNET_OPTION_PER_CONNECTION_OPTION, Some((&mut list as *mut INTERNET_PER_CONN_OPTION_LISTW).cast()), &mut size)
        };
        if let Err(e) = read {
            return describe(&e);
        }
        let flags = unsafe { options[0].Value.dwValue };
        let server = take(unsafe { options[1].Value.pszValue });
        let script = take(unsafe { options[2].Value.pszValue });
        let mut parts = Vec::new();
        if flags & PROXY_TYPE_AUTO_DETECT != 0 {
            parts.push("detected automatically (WPAD)".to_owned());
        }
        if flags & PROXY_TYPE_AUTO_PROXY_URL != 0 {
            parts.push(format!("script {}", script.as_deref().unwrap_or("?")));
        }
        if flags & PROXY_TYPE_PROXY != 0 {
            parts.push(format!("server {}", server.as_deref().unwrap_or("?")));
        }
        if parts.is_empty() { "none, direct".into() } else { parts.join(", ") }
    }
}

/// Development builds on macOS and Linux.
#[cfg(not(windows))]
mod net {
    use super::{failed, Response};
    use crate::Result;
    use std::time::Duration;

    pub(super) fn open(url: &str, accept: &str, stall: Duration) -> Result<Response> {
        let http: ureq::Agent = ureq::Agent::config_builder()
            .https_only(true)
            .max_redirects(0)
            .http_status_as_error(false)
            .user_agent("FolderAI-updater")
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_recv_body(Some(stall))
            .build()
            .into();
        let response = http.get(url).header("Accept", accept).call().map_err(failed)?;
        let status = response.status().as_u16();
        let header = |name: &str| response.headers().get(name).and_then(|l| l.to_str().ok()).map(str::to_owned);
        let (location, length) = (header("location"), header("content-length").and_then(|l| l.trim().parse().ok()));
        let body = Box::new(response.into_body().into_with_config().limit(u64::MAX).reader());
        Ok(Response { status, location, length, body })
    }

    pub(super) fn probe(url: &str) -> String {
        open(url, "*/*", Duration::from_secs(15)).map_or_else(|e| e.detail, |r| format!("HTTP {}", r.status))
    }

    pub(super) fn proxy() -> String {
        "not read on this system".into()
    }
}

/// What a company's IT can act on when the app cannot reach GitHub: the proxy
/// Windows names, and what each host the updater uses answers.
pub fn diagnose(current: &str) -> String {
    let mut report = format!("FolderAI {current} update connection\nProxy: {}\n", net::proxy());
    let urls = [LATEST.to_owned(), format!("{RELEASES}/latest"), format!("https://{}/", HOSTS[2]), format!("https://{}/", HOSTS[3])];
    for url in urls {
        report.push_str(&format!("{url}\n  {}\n", net::probe(&url)));
    }
    report
}

/// `page` if it is one of the app's releases, else the latest one.
fn page_url(page: &str) -> String {
    release_url(page, "").map_or_else(|_| format!("{RELEASES}/latest"), String::from)
}

/// Where to get it by hand, when the app cannot reach it itself.
pub fn open_page(page: &str) -> Result<()> {
    crate::platform::open_url(&page_url(page))
}

/// The latest release, if it is newer than `current`. Without a sign-in,
/// GitHub's API answers 60 requests an hour from one address, which the
/// users of a company behind one gateway soon use up; then the release is
/// read from github.com's pages instead.
pub fn check(current: &str) -> Result<Option<Update>> {
    let release = match latest_release() {
        Ok(release) => release,
        Err(api) => return check_site(current).map_err(|site| failed(format!("{}; {}", api.detail, site.detail))),
    };
    match newer(&release, current, INSTALLER) {
        // The macOS packages are added to a release some minutes after it is
        // made, by another workflow; meanwhile its page is offered.
        Err(_) if INSTALLER == Some(MAC_APP) => newer(&release, current, None),
        found => found,
    }
}

fn latest_release() -> Result<Value> {
    let mut text = String::new();
    get(LATEST, "application/vnd.github+json", Duration::from_secs(20))?
        .body
        .take(4 << 20)
        .read_to_string(&mut text)
        .map_err(failed)?;
    serde_json::from_str(&text).map_err(failed)
}

/// The latest release as github.com shows it, without its notes, size and
/// digest: `releases/latest` redirects to its tag, and its installers are
/// named as the release workflows name them. The installer's signature is
/// still checked, and its size is the one the download reports.
fn check_site(current: &str) -> Result<Option<Update>> {
    let response = net::open(&format!("{RELEASES}/latest"), "text/html", Duration::from_secs(20))?;
    let location = response.location.filter(|_| (300..400).contains(&response.status));
    let location = location.ok_or_else(|| status_error(response.status))?;
    let page = release_url(Url::parse(RELEASES).map_err(failed)?.join(&location).map_err(failed)?.as_str(), "tag/")?;
    let tag = page.as_str()[RELEASES.len() + "/tag/".len()..].to_owned();
    if version(&tag).is_none() {
        return Err(failed(format!("not a release: {page}")));
    }
    if !newer_version(&tag, current) {
        return Ok(None);
    }
    let version = tag.trim_start_matches(['v', 'V']).to_owned();
    let pointed = Update { version, notes: String::new(), page: page.into(), url: String::new(), name: String::new(), size: 0, sha256: None };
    let Some(kind) = INSTALLER else { return Ok(Some(pointed)) };
    let name = format!("FolderAI{kind}");
    let url = release_url(&format!("{RELEASES}/download/{tag}/{name}"), "download/")?.to_string();
    match fetch_text(&format!("{url}.sig")).and_then(|text| signature(&text)) {
        Ok(_) => Ok(Some(Update { url, name, ..pointed })),
        Err(_) if kind == MAC_APP => Ok(Some(pointed)),
        Err(e) => Err(failed(format!("{tag} has no signed installer: {}", e.detail))),
    }
}

/// Downloads the installer of a release newer than `current` into `dir`, and
/// checks its size, its digest when GitHub's API gave one, and its signature.
pub fn download(update: &Update, current: &str, dir: &Path, progress: &Progress) -> Result<PathBuf> {
    if !installer_name(&update.name) || update.size > MAX_INSTALLER {
        return Err(failed("unexpected installer"));
    }
    if update.sha256.as_deref().is_some_and(|d| !sha256_hex(d)) {
        return Err(failed("not a SHA-256 digest"));
    }
    if !newer_version(&update.version, current) {
        return Err(failed(format!("{} is not newer than {current}", update.version)));
    }
    release_url(&update.url, "download/")?;
    let signature = signature(&fetch_text(&format!("{}.sig", update.url))?)?;
    let keys = keys(&KEYS);
    let verifier = verifier(&keys, &signature)?;
    fs::create_dir_all(dir)?;
    let file = dir.join(&update.name);
    let part = dir.join(format!("{}.part", update.name));
    progress.start(1);
    progress.working_on(&file);
    let result = fetch(update, verifier, &part, progress).and_then(|()| Ok(fs::rename(&part, &file)?));
    if result.is_err() {
        let _ = fs::remove_file(&part);
    }
    result?;
    progress.item_done();
    Ok(file)
}

/// A small file, such as a signature.
fn fetch_text(url: &str) -> Result<String> {
    let mut text = String::new();
    get(url, "application/octet-stream", Duration::from_secs(20))?.body.take(4096).read_to_string(&mut text).map_err(failed)?;
    Ok(text)
}

/// A `.sig` file of `tauri signer`: a minisign signature, in base64.
fn signature(text: &str) -> Result<Signature> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(text.trim()).map_err(failed)?;
    Signature::decode(&String::from_utf8(bytes).map_err(failed)?).map_err(failed)
}

fn keys(list: &[&str]) -> Vec<PublicKey> {
    list.iter().filter_map(|key| PublicKey::from_base64(key).ok()).collect()
}

/// Checks what it is given against `signature`, with whichever of `keys` made it.
fn verifier<'a>(keys: &'a [PublicKey], signature: &'a Signature) -> Result<StreamVerifier<'a>> {
    keys.iter().find_map(|key| key.verify_stream(signature).ok()).ok_or_else(|| failed("not signed with the app's key"))
}

fn fetch(update: &Update, mut verifier: StreamVerifier, part: &Path, progress: &Progress) -> Result<()> {
    let response = get(&update.url, "application/octet-stream", Duration::from_secs(60))?;
    let size = match (update.size, response.length) {
        (0, length) => length.filter(|&n| n > 0).ok_or_else(|| failed("the installer's size is unknown"))?,
        (size, _) => size,
    };
    if size > MAX_INSTALLER {
        return Err(failed("unexpected installer"));
    }
    progress.expect(size);
    let mut reader = response.body.take(size + 1);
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
        verifier.update(&buf[..n]);
        total += n as u64;
        progress.copied(n as u64);
    }
    out.sync_all()?;
    if total != size {
        return Err(failed(format!("size {total}, expected {size}")));
    }
    let digest: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if update.sha256.as_deref().is_some_and(|d| d != digest) {
        return Err(failed("digest mismatch"));
    }
    verifier.finalize().map_err(|_| failed("signature mismatch"))
}

/// Starts the installer without questions. It closes this app if it still
/// runs, installs over it and starts it again.
#[cfg(not(target_os = "macos"))]
pub fn launch(installer: &Path) -> Result<()> {
    std::process::Command::new(installer).args(["/P", "/R", "/UPDATE"]).spawn()?;
    Ok(())
}

/// Puts the downloaded app in place of the running one, and starts it once
/// this process has ended. The app comes from the app itself, not a browser,
/// so Gatekeeper does not hold it back as downloaded.
#[cfg(target_os = "macos")]
pub fn launch(archive: &Path) -> Result<()> {
    let app = mac::replace(archive)?;
    mac::start_after_exit(&app)
}

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use std::process::Command;

    fn run(program: &str, args: &[&std::ffi::OsStr]) -> Result<()> {
        let out = Command::new(program).args(args).output()?;
        if out.status.success() {
            return Ok(());
        }
        Err(failed(format!("{program}: {}", String::from_utf8_lossy(&out.stderr).trim())))
    }

    /// The bundle this process runs from, where it can be replaced.
    pub(super) fn running_app(exe: &Path) -> Result<PathBuf> {
        let app = exe.ancestors().nth(3).filter(|p| p.extension().is_some_and(|e| e == "app"));
        let app = app.ok_or_else(|| failed("FolderAI does not run from an app bundle"))?;
        // Run from where it was downloaded, Gatekeeper moves it somewhere read-only.
        if app.components().any(|c| c.as_os_str() == "AppTranslocation") || app.starts_with("/Volumes") {
            return Err(Error::new(Code::Update, "move FolderAI to the Applications folder first"));
        }
        Ok(app.to_path_buf())
    }

    /// Unpacked beside the running app, so that swapping them is two renames
    /// on one disk. The old one is kept until the new one is in place.
    pub fn replace(archive: &Path) -> Result<PathBuf> {
        let app = running_app(&std::env::current_exe()?)?;
        let parent = app.parent().ok_or_else(|| failed("no folder"))?;
        let staging = parent.join(format!(".FolderAI-update-{}", std::process::id()));
        let _ = fs::remove_dir_all(&staging);
        fs::create_dir(&staging).map_err(|e| Error::new(Code::AccessDenied, format!("{}: {e}", parent.display())))?;
        let swapped = swap(archive, &app, &staging);
        let _ = fs::remove_dir_all(&staging);
        swapped.map(|()| app)
    }

    pub(super) fn swap(archive: &Path, app: &Path, staging: &Path) -> Result<()> {
        run("/usr/bin/tar", &["-xzf".as_ref(), archive.as_os_str(), "-C".as_ref(), staging.as_os_str()])?;
        let new = staging.join(app.file_name().ok_or_else(|| failed("no name"))?);
        if !new.join("Contents/MacOS").is_dir() {
            return Err(failed("the archive has no FolderAI.app"));
        }
        // What was signed is what was unpacked: no file is missing or changed.
        run("/usr/bin/codesign", &["--verify".as_ref(), "--deep".as_ref(), "--strict".as_ref(), new.as_os_str()])?;
        let old = staging.join("old.app");
        fs::rename(app, &old)?;
        if let Err(e) = fs::rename(&new, app) {
            let _ = fs::rename(&old, app);
            return Err(e.into());
        }
        Ok(())
    }

    /// Once this process has ended, as only one FolderAI may run.
    pub fn start_after_exit(app: &Path) -> Result<()> {
        let script = r#"while kill -0 "$1" 2>/dev/null; do sleep 0.2; done; exec /usr/bin/open "$2""#;
        Command::new("/bin/sh")
            .args(["-c", script, "sh", &std::process::id().to_string()])
            .arg(app)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        Ok(())
    }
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
                    "name": "Folderai_0.3.0_x64-setup.exe", "size": 1234, "digest": format!("sha256:{}", "AB".repeat(32)),
                    "browser_download_url":
                        "https://github.com/geniuskey/folderai/releases/download/v0.3.0/Folderai_0.3.0_x64-setup.exe",
                },
                {
                    "name": "Folderai_0.3.0_x64-setup.exe.sig", "size": 400,
                    "browser_download_url":
                        "https://github.com/geniuskey/folderai/releases/download/v0.3.0/Folderai_0.3.0_x64-setup.exe.sig",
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
        let found = newer(&release("v0.3.0"), "0.2.0", Some(WINDOWS_SETUP)).unwrap().unwrap();
        assert_eq!((found.version.as_str(), found.size), ("0.3.0", 1234));
        assert_eq!(found.name, "Folderai_0.3.0_x64-setup.exe");
        assert_eq!(found.sha256, Some("ab".repeat(32)));
        assert!(newer(&release("v0.2.0"), "0.2.0", Some(WINDOWS_SETUP)).unwrap().is_none());
        assert!(newer(&release("v0.1.9"), "0.2.0", Some(WINDOWS_SETUP)).unwrap().is_none());
        let mut draft = release("v0.3.0");
        draft["prerelease"] = json!(true);
        assert!(newer(&draft, "0.2.0", Some(WINDOWS_SETUP)).unwrap().is_none());
        let mut elsewhere = release("v0.3.0");
        elsewhere["assets"][1]["browser_download_url"] = json!("http://github.com/a_x64-setup.exe");
        assert!(newer(&elsewhere, "0.2.0", Some(WINDOWS_SETUP)).is_err());
        elsewhere["assets"][1]["browser_download_url"] = json!("https://example.com/a_x64-setup.exe");
        assert!(newer(&elsewhere, "0.2.0", Some(WINDOWS_SETUP)).is_err());
        elsewhere["assets"][1]["browser_download_url"] =
            json!("https://github.com/someone/else/releases/download/v0.3.0/Folderai_0.3.0_x64-setup.exe");
        assert!(newer(&elsewhere, "0.2.0", Some(WINDOWS_SETUP)).is_err());
    }

    #[test]
    fn where_the_app_cannot_install_the_page_is_offered() {
        let mut bare = release("v0.3.0");
        bare["assets"] = json!([]);
        let found = newer(&bare, "0.2.0", None).unwrap().unwrap();
        assert_eq!((found.version.as_str(), found.page.as_str()), ("0.3.0", "https://github.com/geniuskey/folderai/releases/tag/v0.3.0"));
        assert!(found.url.is_empty() && found.sha256.is_none());
        assert!(newer(&bare, "0.3.0", None).unwrap().is_none());
        bare["html_url"] = json!("https://example.com/releases/tag/v0.3.0");
        assert!(newer(&bare, "0.2.0", None).is_err(), "a page elsewhere is not opened");
    }

    #[test]
    fn an_installer_without_a_digest_is_not_offered() {
        for digest in [json!(null), json!("sha256:abcd"), json!("sha1:".to_owned() + &"a".repeat(40))] {
            let mut release = release("v0.3.0");
            release["assets"][1]["digest"] = digest;
            assert_eq!(newer(&release, "0.2.0", Some(WINDOWS_SETUP)).unwrap_err().code, Code::Update);
        }
    }

    #[test]
    fn an_installer_without_a_signature_is_not_offered() {
        let mut release = release("v0.3.0");
        release["assets"].as_array_mut().unwrap().pop();
        assert_eq!(newer(&release, "0.2.0", Some(WINDOWS_SETUP)).unwrap_err().code, Code::Update);
    }

    /// Made with `tauri signer` and a key for these tests only.
    const TEST_KEY: &str = "RWRE0r2RrCu0dkM2wZv13h3WI9QEUIIFwZTnd6dgEgR7XKy02D9c9K10";
    const TEST_SIG: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVSRTByMlJyQ3UwZGhJeVZIMTFjWDlOYnV1Y1pnQzRVMlk1RzRFWElZNUFDQkZOS1BzelRobU14cS9Dcm9lbGNNZjB2V0R6TXdQbG5kc2c2K0pUa1VCMHJxY2g1NktWREE4PQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk2NDg4MDIwCWZpbGU6VGVzdF94NjQtc2V0dXAuZXhlCnVIcW9DTHJiRy9qaTJZWjd4a3NWK3ZQL0svU3Qwblc0M1MwWjlpQWtTQ1l1M1JEbmtET3JXa0d3UFBnOVV3RzVEYi96RUR5REtWeVNzT2lCczdqOUNRPT0K";
    const SIGNED: &[u8] = b"FolderAI test installer\n";

    fn verified(keys: &[PublicKey], parts: &[&[u8]]) -> Result<()> {
        let signature = signature(TEST_SIG)?;
        let mut verifier = verifier(keys, &signature)?;
        parts.iter().for_each(|part| verifier.update(part));
        verifier.finalize().map_err(failed)
    }

    #[test]
    fn only_installers_signed_with_a_known_key_pass() {
        assert_eq!(keys(&KEYS).len(), KEYS.len());
        let test = keys(&[TEST_KEY]);
        assert!(verified(&test, &[SIGNED]).is_ok());
        let (head, tail) = SIGNED.split_at(7);
        assert!(verified(&test, &[head, tail]).is_ok());
        assert!(verified(&test, &[b"FolderAI test installer!\n"]).is_err());
        assert!(verified(&keys(&KEYS), &[SIGNED]).is_err());
        assert!(verified(&[], &[SIGNED]).is_err());
        assert!(signature("not base64!").is_err());
        assert!(signature(&base64::engine::general_purpose::STANDARD.encode("untrusted comment: x\nRWQ=")).is_err());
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
    fn only_this_apps_releases_are_downloaded() {
        let ok = "https://github.com/geniuskey/folderai/releases/download/v0.3.0/a_x64-setup.exe";
        assert!(release_url(ok, "download/").is_ok());
        for url in [
            "https://github.com/someone/folderai/releases/download/v0.3.0/a_x64-setup.exe",
            "https://github.com/geniuskey/folderai-x/releases/download/v0.3.0/a_x64-setup.exe",
            "https://github.com/geniuskey/folderai/releases/download/../../../../evil/x/releases/download/a.exe",
            "https://user@github.com/geniuskey/folderai/releases/download/v0.3.0/a_x64-setup.exe",
            "https://objects.githubusercontent.com/geniuskey/folderai/releases/download/v0.3.0/a.exe",
        ] {
            assert!(release_url(url, "download/").is_err(), "{url}");
        }
    }

    #[test]
    fn only_this_apps_release_pages_are_opened() {
        let tag = "https://github.com/geniuskey/folderai/releases/tag/v0.3.0";
        assert_eq!(page_url(tag), tag);
        let latest = "https://github.com/geniuskey/folderai/releases/latest";
        assert_eq!(page_url(latest), latest);
        for page in ["", "https://github.com/someone/else/releases/tag/v1", "https://github.com/geniuskey/folderai/releasesx"] {
            assert_eq!(page_url(page), latest);
        }
    }

    #[test]
    fn odd_installers_are_not_downloaded() {
        let dir = tempfile::tempdir().unwrap();
        let refused = |update: &Update| download(update, "0.2.0", dir.path(), &Progress::default()).unwrap_err().code;
        let good = newer(&release("v0.3.0"), "0.2.0", Some(WINDOWS_SETUP)).unwrap().unwrap();
        let mut update = good.clone();
        update.name = "..\\evil_x64-setup.exe".into();
        assert_eq!(refused(&update), Code::Update);
        for sha256 in [Some("abcd".into()), Some("AB".repeat(32)), Some("g".repeat(64))] {
            update = Update { sha256, ..good.clone() };
            assert_eq!(refused(&update), Code::Update);
        }
        update = Update { url: "https://github.com/x/y/releases/download/v0.3.0/Folderai_0.3.0_x64-setup.exe".into(), ..good.clone() };
        assert_eq!(refused(&update), Code::Update);
        for version in ["0.2.0", "0.1.9", "v0.2", "0.3.0-beta"] {
            update = Update { version: version.into(), ..good.clone() };
            assert_eq!(refused(&update), Code::Update);
        }
        assert!(!dir.path().join(&good.name).exists());
        assert!(!is_installer("x64-setup.exe.zip", WINDOWS_SETUP));
        assert!(!is_installer("_x64-setup.exe", WINDOWS_SETUP));
        assert!(is_installer("Folderai_1.0.0_x64-setup.exe", WINDOWS_SETUP));
        assert!(is_installer("FolderAI_macos-arm64.app.tar.gz", MAC_APP));
        assert!(!is_installer("FolderAI_macos-arm64.dmg", MAC_APP));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_app_is_replaced_only_by_a_whole_signed_one() {
        use std::process::Command;
        let made = tempfile::tempdir().unwrap();
        let new = made.path().join("FolderAI.app");
        fs::create_dir_all(new.join("Contents/MacOS")).unwrap();
        fs::copy("/usr/bin/true", new.join("Contents/MacOS/folderai")).unwrap();
        let info = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\
            <key>CFBundleIdentifier</key><string>test.folderai</string>\
            <key>CFBundleExecutable</key><string>folderai</string>\
            <key>CFBundlePackageType</key><string>APPL</string></dict></plist>";
        fs::write(new.join("Contents/Info.plist"), info).unwrap();
        let sign = Command::new("/usr/bin/codesign").args(["--force", "--deep", "-s", "-"]).arg(&new).output().unwrap();
        assert!(sign.status.success(), "{}", String::from_utf8_lossy(&sign.stderr));
        let archive = made.path().join("FolderAI_macos-arm64.app.tar.gz");
        let tar = |archive: &Path| Command::new("/usr/bin/tar").arg("-czf").arg(archive).arg("-C").arg(made.path()).arg("FolderAI.app").status().unwrap();
        assert!(tar(&archive).success());
        // Changed after it was signed.
        let tampered = made.path().join("tampered.tar.gz");
        fs::write(new.join("Contents/MacOS/extra"), b"x").unwrap();
        fs::write(new.join("Contents/Info.plist"), "<plist><dict></dict></plist>").unwrap();
        assert!(tar(&tampered).success());

        let installed = tempfile::tempdir().unwrap();
        let app = installed.path().join("FolderAI.app");
        fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        fs::write(app.join("Contents/MacOS/folderai"), b"old").unwrap();
        let staging = installed.path().join("staging");
        fs::create_dir(&staging).unwrap();
        assert!(mac::swap(&tampered, &app, &staging).is_err());
        assert_eq!(fs::read(app.join("Contents/MacOS/folderai")).unwrap(), b"old");
        fs::remove_dir_all(&staging).unwrap();
        fs::create_dir(&staging).unwrap();
        mac::swap(&archive, &app, &staging).unwrap();
        let signed = fs::read(new.join("Contents/MacOS/folderai")).unwrap();
        assert!(fs::read(app.join("Contents/MacOS/folderai")).unwrap() == signed);
        assert!(staging.join("old.app/Contents/MacOS/folderai").exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn only_an_app_in_place_is_replaced() {
        let ok = Path::new("/Applications/FolderAI.app/Contents/MacOS/folderai");
        assert_eq!(mac::running_app(ok).unwrap(), Path::new("/Applications/FolderAI.app"));
        for exe in [
            "/Users/kim/target/release/folderai",
            "/private/var/folders/x/AppTranslocation/ABC/d/FolderAI.app/Contents/MacOS/folderai",
            "/Volumes/FolderAI/FolderAI.app/Contents/MacOS/folderai",
        ] {
            assert!(mac::running_app(Path::new(exe)).is_err(), "{exe}");
        }
    }
}
