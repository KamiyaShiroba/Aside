//! Update checker against GitHub Releases (design §12.3).
//!
//! Uses WinHTTP (`WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY`) so system proxies (PAC / HTTP / SOCKS)
//! and Windows' trusted root certificates work out of the box with zero extra TLS crates.
//! Never downloads or runs installers automatically: only notifies and opens the release page
//! when the user clicks.

use std::ffi::c_void;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use aside_proto::daemon_api::{UpdateInfo, UpdateState};
use serde::Deserialize;
use windows::core::{w, PCWSTR};
use windows::Win32::Networking::WinHttp::*;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::strings as s;
use crate::tray::{Tray, TrayCmd};

pub const LATEST_API_URL: &str = "https://api.github.com/repos/KamiyaShiroba/Aside/releases/latest";
pub const RELEASES_PAGE_URL: &str = "https://github.com/KamiyaShiroba/Aside/releases/latest";
const ALLOWED_URL_PREFIX: &str = "https://github.com/KamiyaShiroba/Aside/";
const MAX_BODY_BYTES: usize = 512 * 1024;
const MAX_NOTES_CHARS: usize = 800;

struct Inner {
    state: UpdateState,
    etag: Option<String>,
    notified_version: Option<String>,
}

#[derive(Clone)]
pub struct UpdateChecker {
    current_version: String,
    api_url: String,
    inner: Arc<Mutex<Inner>>,
    check_lock: Arc<tokio::sync::Mutex<()>>,
    tray: Tray,
}

impl UpdateChecker {
    pub fn new(tray: Tray) -> Self {
        let api_url = std::env::var("ASIDE_UPDATE_URL").unwrap_or_else(|_| LATEST_API_URL.to_string());
        Self {
            current_version: env!("CARGO_PKG_VERSION").to_string(),
            api_url,
            inner: Arc::new(Mutex::new(Inner {
                state: UpdateState::default(),
                etag: None,
                notified_version: None,
            })),
            check_lock: Arc::new(tokio::sync::Mutex::new(())),
            tray,
        }
    }

    pub fn state(&self) -> UpdateState {
        self.inner.lock().unwrap().state.clone()
    }

    /// Runs one update check. When `manual` is false (background check), network errors are
    /// logged but not surfaced as an error banner in Settings, and newly discovered versions
    /// emit a native Toast notification once per version.
    pub async fn check(&self, manual: bool) -> UpdateState {
        let _guard = self.check_lock.lock().await;
        let etag = {
            let mut inner = self.inner.lock().unwrap();
            inner.state.checking = true;
            if manual {
                inner.state.error = None;
            }
            inner.etag.clone()
        };

        let url = self.api_url.clone();
        let ua = format!("Aside/{}", self.current_version);
        let res = tokio::task::spawn_blocking(move || fetch_release_json(&url, &ua, etag.as_deref())).await;
        let now = unix_now();

        let outcome = match res {
            Ok(Ok(r)) => Ok(r),
            Ok(Err(e)) => Err(e),
            Err(e) => Err(anyhow::anyhow!("update task failed: {e}")),
        };

        let (toast_info, tray_update, snapshot) = {
            let mut inner = self.inner.lock().unwrap();
            inner.state.checking = false;
            inner.state.checked_at = Some(now);
            let mut toast_info = None;

            match outcome {
                Ok(FetchOutcome::NotModified) => {
                    inner.state.error = None;
                    tracing::debug!("update check: 304 Not Modified");
                }
                Ok(FetchOutcome::NoReleases) => {
                    inner.state.available = None;
                    inner.state.error = None;
                    tracing::debug!("update check: no published releases yet");
                }
                Ok(FetchOutcome::Body { body, etag }) => {
                    if etag.is_some() {
                        inner.etag = etag;
                    }
                    match parse_github_release(&body, &self.current_version) {
                        Ok(Some(info)) => {
                            tracing::info!("update available: {} (current {})", info.version, self.current_version);
                            if !manual && inner.notified_version.as_deref() != Some(info.version.as_str()) {
                                inner.notified_version = Some(info.version.clone());
                                toast_info = Some(info.clone());
                            }
                            inner.state.available = Some(info);
                            inner.state.error = None;
                        }
                        Ok(None) => {
                            tracing::debug!("update check: already up to date ({})", self.current_version);
                            inner.state.available = None;
                            inner.state.error = None;
                        }
                        Err(e) => {
                            tracing::warn!("update check: could not parse release response: {e:#}");
                            if manual {
                                inner.state.error = Some(s::s("settings-update-failed").to_string());
                            }
                        }
                    }
                }
                Err(e) => {
                    tracing::warn!("update check failed: {e:#}");
                    if manual {
                        inner.state.error = Some(s::s("settings-update-failed").to_string());
                    }
                }
            }

            (toast_info, inner.state.available.clone(), inner.state.clone())
        };

        self.tray.send(TrayCmd::Update(tray_update));
        if let Some(info) = toast_info {
            self.tray.send(TrayCmd::Notify {
                title: s::s("notify-update-title").to_string(),
                body: s::t("notify-update-body", &[("version", info.version.into())]),
            });
        }
        snapshot
    }

    /// Spawns the periodic background checker (15 seconds after startup, then every 24 hours).
    pub fn spawn_background(&self) {
        let this = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(15)).await;
            loop {
                this.check(false).await;
                tokio::time::sleep(Duration::from_secs(24 * 60 * 60)).await;
            }
        });
    }

    /// Opens the latest release page (or validated GitHub Releases URL) in the default browser.
    pub fn open_update_page(&self) -> Result<()> {
        let url = self
            .inner
            .lock()
            .unwrap()
            .state
            .available
            .as_ref()
            .map(|u| u.page_url.clone())
            .unwrap_or_else(|| RELEASES_PAGE_URL.to_string());
        open_release_url(&url)
    }
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn is_allowed_release_url(url: &str) -> bool {
    url.starts_with(ALLOWED_URL_PREFIX) || url == "https://github.com/KamiyaShiroba/Aside/releases"
}

pub fn open_release_url(url: &str) -> Result<()> {
    let target = if is_allowed_release_url(url) { url } else { RELEASES_PAGE_URL };
    let wide: Vec<u16> = target.encode_utf16().chain([0]).collect();
    let r = unsafe { ShellExecuteW(None, w!("open"), PCWSTR(wide.as_ptr()), None, None, SW_SHOWNORMAL) };
    if (r.0 as isize) <= 32 {
        bail!("could not open browser for {target} (ShellExecuteW returned {})", r.0 as isize);
    }
    Ok(())
}

// --- SemVer parsing & comparison ---

/// Parses `v1.2.3` / `1.2.3-rc.1` into `(major, minor, patch, is_prerelease)`.
pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64, bool)> {
    let s = raw.trim().strip_prefix('v').or_else(|| raw.trim().strip_prefix('V')).unwrap_or(raw.trim());
    let s = s.split('+').next()?;
    let (core, pre) = match s.split_once('-') {
        Some((c, p)) => (c, !p.is_empty()),
        None => (s, false),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch, pre))
}

/// Returns true iff `candidate` is strictly newer than `current`.
pub fn is_newer(current: &str, candidate: &str) -> bool {
    let (Some((cmaj, cmin, cpat, cpre)), Some((lmaj, lmin, lpat, lpre))) = (parse_semver(current), parse_semver(candidate)) else {
        return false;
    };
    match (lmaj, lmin, lpat).cmp(&(cmaj, cmin, cpat)) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => cpre && !lpre,
    }
}

// --- GitHub Release JSON parsing ---

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    update_url: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
}

fn summarize_notes(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n");
    let trimmed = normalized.trim();
    if trimmed.chars().count() <= MAX_NOTES_CHARS {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(MAX_NOTES_CHARS).collect();
    out.push('…');
    out
}

pub fn parse_github_release(json: &str, current_version: &str) -> Result<Option<UpdateInfo>> {
    let rel: GhRelease = serde_json::from_str(json).context("invalid GitHub release JSON")?;
    if rel.draft || rel.prerelease {
        return Ok(None);
    }
    let version = rel
        .tag_name
        .trim()
        .strip_prefix('v')
        .or_else(|| rel.tag_name.trim().strip_prefix('V'))
        .unwrap_or(rel.tag_name.trim())
        .to_string();
    if !is_newer(current_version, &version) {
        return Ok(None);
    }
    let candidate_url = if !rel.html_url.is_empty() {
        rel.html_url
    } else if rel.update_url.starts_with("/KamiyaShiroba/Aside/releases/tag/") {
        format!("https://github.com{}", rel.update_url)
    } else {
        String::new()
    };
    let page_url = if is_allowed_release_url(&candidate_url) {
        candidate_url
    } else {
        RELEASES_PAGE_URL.to_string()
    };
    let download_url = rel
        .assets
        .into_iter()
        .find(|a| {
            let low = a.name.to_ascii_lowercase();
            (low.ends_with(".exe") || low.ends_with(".msi")) && is_allowed_release_url(&a.browser_download_url)
        })
        .map(|a| a.browser_download_url);
    let notes = rel.body.as_deref().map(summarize_notes).unwrap_or_default();
    Ok(Some(UpdateInfo { version, page_url, download_url, notes }))
}

// --- WinHTTP client ---

enum FetchOutcome {
    NotModified,
    NoReleases,
    Body { body: String, etag: Option<String> },
}

enum HttpOutcome {
    NotModified,
    NoReleases,
    RateLimited(u32),
    Body { body: String, etag: Option<String> },
}

struct WinHttpGuard(*mut c_void);

impl Drop for WinHttpGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn fetch_release_json(url_str: &str, user_agent: &str, etag: Option<&str>) -> Result<FetchOutcome> {
    let api_headers = "Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n";
    match fetch_http(url_str, user_agent, api_headers, etag)? {
        HttpOutcome::NotModified => Ok(FetchOutcome::NotModified),
        HttpOutcome::NoReleases => Ok(FetchOutcome::NoReleases),
        HttpOutcome::Body { body, etag } => Ok(FetchOutcome::Body { body, etag }),
        HttpOutcome::RateLimited(code) if url_str == LATEST_API_URL => {
            tracing::info!("GitHub API returned HTTP {code} (rate limited); falling back to github.com/releases/latest");
            match fetch_http(RELEASES_PAGE_URL, user_agent, "Accept: application/json\r\n", None)? {
                HttpOutcome::NotModified => Ok(FetchOutcome::NotModified),
                HttpOutcome::NoReleases => Ok(FetchOutcome::NoReleases),
                HttpOutcome::Body { body, .. } => Ok(FetchOutcome::Body { body, etag: None }),
                HttpOutcome::RateLimited(c2) => bail!("HTTP status {c2}"),
            }
        }
        HttpOutcome::RateLimited(code) => bail!("HTTP status {code}"),
    }
}

fn fetch_http(url_str: &str, user_agent: &str, base_headers: &str, etag: Option<&str>) -> Result<HttpOutcome> {
    let parsed = url::Url::parse(url_str).context("invalid update URL")?;
    let is_https = match parsed.scheme() {
        "https" => true,
        "http" => false,
        other => bail!("unsupported update URL scheme: {other}"),
    };
    let host = parsed.host_str().context("update URL missing host")?;
    let port = parsed.port_or_known_default().unwrap_or(if is_https { 443 } else { 80 });
    let mut path = parsed.path().to_string();
    if path.is_empty() {
        path.push('/');
    }
    if let Some(q) = parsed.query() {
        path.push('?');
        path.push_str(q);
    }

    let ua_w = wide_z(user_agent);
    let host_w = wide_z(host);
    let path_w = wide_z(&path);

    let mut headers = String::from(base_headers);
    if let Some(e) = etag {
        headers.push_str(&format!("If-None-Match: {e}\r\n"));
    }
    let headers_w: Vec<u16> = headers.encode_utf16().collect();

    unsafe {
        let session = WinHttpOpen(
            PCWSTR(ua_w.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            bail!("WinHttpOpen failed: {:?}", windows::core::Error::from_win32());
        }
        let _session = WinHttpGuard(session);
        let _ = WinHttpSetTimeouts(session, 10_000, 10_000, 10_000, 15_000);

        let connect = WinHttpConnect(session, PCWSTR(host_w.as_ptr()), port, 0);
        if connect.is_null() {
            bail!("WinHttpConnect failed: {:?}", windows::core::Error::from_win32());
        }
        let _connect = WinHttpGuard(connect);

        let flags = if is_https { WINHTTP_FLAG_SECURE } else { WINHTTP_OPEN_REQUEST_FLAGS(0) };
        let req = WinHttpOpenRequest(
            connect,
            w!("GET"),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        );
        if req.is_null() {
            bail!("WinHttpOpenRequest failed: {:?}", windows::core::Error::from_win32());
        }
        let _req = WinHttpGuard(req);

        WinHttpSendRequest(req, Some(&headers_w), None, 0, 0, 0).context("WinHttpSendRequest")?;
        WinHttpReceiveResponse(req, std::ptr::null_mut()).context("WinHttpReceiveResponse")?;

        let mut status: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            req,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut status_len,
            std::ptr::null_mut(),
        )
        .context("WinHttpQueryHeaders status")?;

        match status {
            304 => return Ok(HttpOutcome::NotModified),
            404 => return Ok(HttpOutcome::NoReleases),
            403 | 429 => return Ok(HttpOutcome::RateLimited(status)),
            200 => {}
            other => bail!("HTTP status {other}"),
        }

        let new_etag = query_header_string(req, WINHTTP_QUERY_ETAG);

        let mut body = Vec::new();
        loop {
            let mut avail: u32 = 0;
            WinHttpQueryDataAvailable(req, &mut avail).context("WinHttpQueryDataAvailable")?;
            if avail == 0 {
                break;
            }
            let to_read = (avail as usize).min(MAX_BODY_BYTES.saturating_sub(body.len()));
            if to_read == 0 {
                bail!("update response exceeded {MAX_BODY_BYTES} bytes");
            }
            let start = body.len();
            body.resize(start + to_read, 0);
            let mut read: u32 = 0;
            WinHttpReadData(req, body[start..].as_mut_ptr() as *mut c_void, to_read as u32, &mut read)
                .context("WinHttpReadData")?;
            body.truncate(start + read as usize);
            if read == 0 {
                break;
            }
        }
        let text = String::from_utf8(body).context("update response was not UTF-8")?;
        Ok(HttpOutcome::Body { body: text, etag: new_etag })
    }
}

unsafe fn query_header_string(req: *mut c_void, query: u32) -> Option<String> {
    let mut len: u32 = 0;
    let _ = WinHttpQueryHeaders(req, query, PCWSTR::null(), None, &mut len, std::ptr::null_mut());
    if len == 0 || len > 4096 {
        return None;
    }
    let mut buf = vec![0u16; (len as usize) / 2 + 1];
    if WinHttpQueryHeaders(req, query, PCWSTR::null(), Some(buf.as_mut_ptr() as *mut c_void), &mut len, std::ptr::null_mut()).is_ok() {
        let chars = (len as usize) / 2;
        Some(String::from_utf16_lossy(&buf[..chars.min(buf.len())]).trim_end_matches('\0').to_string())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_ordering() {
        assert!(is_newer("0.1.0", "0.2.0"));
        assert!(is_newer("0.1.0", "v0.1.1"));
        assert!(is_newer("0.1.0", "1.0.0"));
        assert!(is_newer("0.2.0-rc.1", "0.2.0"));
        assert!(!is_newer("0.2.0", "0.2.0"));
        assert!(!is_newer("0.2.0", "0.1.9"));
        assert!(!is_newer("0.2.0", "0.2.0-rc.1"));
        assert!(!is_newer("0.1.0", "invalid"));
    }

    #[test]
    fn parse_release_finds_update_and_installer() {
        let json = r#"{
            "tag_name": "v0.2.0",
            "html_url": "https://github.com/KamiyaShiroba/Aside/releases/tag/v0.2.0",
            "body": "修复若干问题\r\n新增功能",
            "draft": false,
            "prerelease": false,
            "assets": [
                {"name": "aside-0.2.0.apk", "browser_download_url": "https://github.com/KamiyaShiroba/Aside/releases/download/v0.2.0/aside-0.2.0.apk"},
                {"name": "Aside-Setup-0.2.0.exe", "browser_download_url": "https://github.com/KamiyaShiroba/Aside/releases/download/v0.2.0/Aside-Setup-0.2.0.exe"}
            ]
        }"#;
        let info = parse_github_release(json, "0.1.0").unwrap().expect("expected update");
        assert_eq!(info.version, "0.2.0");
        assert_eq!(info.download_url.as_deref(), Some("https://github.com/KamiyaShiroba/Aside/releases/download/v0.2.0/Aside-Setup-0.2.0.exe"));
        assert_eq!(info.notes, "修复若干问题\n新增功能");

        // Same version -> None
        assert!(parse_github_release(json, "0.2.0").unwrap().is_none());
    }

    #[test]
    fn parse_release_ignores_prerelease_and_untrusted_url() {
        let pre = r#"{"tag_name":"v0.3.0-beta.1","prerelease":true,"html_url":"https://github.com/KamiyaShiroba/Aside/releases/tag/v0.3.0-beta.1"}"#;
        assert!(parse_github_release(pre, "0.1.0").unwrap().is_none());

        let evil = r#"{"tag_name":"v0.3.0","html_url":"https://evil.example/x","assets":[{"name":"setup.exe","browser_download_url":"https://evil.example/a.exe"}]}"#;
        let info = parse_github_release(evil, "0.1.0").unwrap().expect("update");
        assert_eq!(info.page_url, RELEASES_PAGE_URL);
        assert!(info.download_url.is_none());
    }

    #[test]
    fn parse_web_fallback_release_json() {
        let web_json = r#"{"id":490781350,"tag_name":"v1.0.1","update_url":"/KamiyaShiroba/Aside/releases/tag/v1.0.1"}"#;
        let info = parse_github_release(web_json, "1.0.0").unwrap().expect("expected update");
        assert_eq!(info.version, "1.0.1");
        assert_eq!(info.page_url, "https://github.com/KamiyaShiroba/Aside/releases/tag/v1.0.1");
        assert!(info.notes.is_empty());
        assert!(parse_github_release(web_json, "1.0.1").unwrap().is_none());
    }

    #[test]
    #[ignore]
    fn live_github_check() {
        let out = fetch_release_json(LATEST_API_URL, "Aside/1.0.0", None).expect("live fetch");
        match out {
            FetchOutcome::Body { body, .. } => {
                let info = parse_github_release(&body, "1.0.0").expect("parse").expect("newer than 1.0.0");
                println!("Live detected latest: {} -> {}", info.version, info.page_url);
                assert!(is_newer("1.0.0", &info.version));
            }
            _ => panic!("unexpected outcome"),
        }
    }
}
