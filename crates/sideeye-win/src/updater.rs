use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::thread;

use serde_json::Value;
use windows::core::PCWSTR;
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpCrackUrl, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, URL_COMPONENTS, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_QUERY_CONTENT_LENGTH,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};
use windows::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const RELEASES_API_URL: &str =
    "https://api.github.com/repos/DoctorKishor/SideEye-Windows/releases/latest";
pub const RELEASES_PAGE_URL: &str = "https://github.com/DoctorKishor/SideEye-Windows/releases";

const INTERNET_SCHEME_HTTPS: i32 = 2;
const INTERNET_SCHEME_HTTP: i32 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub tag: String,
    pub version: String,
    pub notes: String,
    pub html_url: String,
    pub exe_url: String,
    pub exe_size: Option<u64>,
    pub sums_url: Option<String>,
}

#[derive(Debug, Clone)]
pub enum UpdateEvent {
    CheckComplete(Result<Option<ReleaseInfo>, String>),
    DownloadProgress {
        downloaded: u64,
        total: Option<u64>,
    },
    ReadyToInstall {
        staged_exe: PathBuf,
        info: ReleaseInfo,
    },
    Failed(String),
}

struct WinHttpHandle(*mut c_void);

impl WinHttpHandle {
    fn from_raw(ptr: *mut c_void) -> Option<Self> {
        if ptr.is_null() {
            None
        } else {
            Some(Self(ptr))
        }
    }
}

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next()?.trim();
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch))
}

pub fn is_newer_version(latest: &str, current: &str) -> bool {
    match (parse_semver(latest), parse_semver(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

pub fn parse_release_json(json: &str) -> Result<ReleaseInfo, String> {
    let v: Value =
        serde_json::from_str(json).map_err(|e| format!("Invalid GitHub release JSON: {e}"))?;
    let tag = v["tag_name"]
        .as_str()
        .ok_or_else(|| "Release payload is missing tag_name".to_string())?
        .to_string();
    let version = tag.trim().trim_start_matches(['v', 'V']).to_string();
    let notes = v["body"].as_str().unwrap_or("").trim().to_string();
    let html_url = v["html_url"]
        .as_str()
        .unwrap_or(RELEASES_PAGE_URL)
        .to_string();

    let assets = v["assets"]
        .as_array()
        .ok_or_else(|| "Release payload has no assets list".to_string())?;

    let mut exe_url = None;
    let mut exe_size = None;
    let mut sums_url = None;

    for asset in assets {
        let name = asset["name"].as_str().unwrap_or("");
        let url = asset["browser_download_url"].as_str().unwrap_or("");
        if url.is_empty() {
            continue;
        }
        if name.eq_ignore_ascii_case("sideeye.exe") {
            exe_url = Some(url.to_string());
            exe_size = asset["size"].as_u64();
        } else if name.eq_ignore_ascii_case("SHA256SUMS.txt") {
            sums_url = Some(url.to_string());
        }
    }

    let exe_url =
        exe_url.ok_or_else(|| format!("Release {tag} does not include sideeye.exe asset"))?;

    Ok(ReleaseInfo {
        tag,
        version,
        notes,
        html_url,
        exe_url,
        exe_size,
        sums_url,
    })
}

pub fn parse_sha256sums(txt: &str, filename: &str) -> Option<String> {
    for line in txt.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(raw_name) = parts.next() else {
            continue;
        };
        let clean_name = raw_name.trim_start_matches('*');
        if clean_name.eq_ignore_ascii_case(filename)
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

pub fn sha256_hex(bytes: &[u8]) -> Result<String, String> {
    let mut digest = [0u8; 32];
    let status = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, bytes, &mut digest) };
    if status.is_err() {
        return Err(format!("BCryptHash failed: 0x{:08X}", status.0 as u32));
    }
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(hex, "{byte:02x}");
    }
    Ok(hex)
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct ParsedUrl {
    host: String,
    path: String,
    port: u16,
    is_https: bool,
}

fn crack_url(url: &str) -> Result<ParsedUrl, String> {
    let url_w: Vec<u16> = url.encode_utf16().collect();
    let mut host_buf = vec![0u16; 256];
    let mut path_buf = vec![0u16; 2048];
    let mut extra_buf = vec![0u16; 1024];

    let mut comps = URL_COMPONENTS {
        dwStructSize: std::mem::size_of::<URL_COMPONENTS>() as u32,
        lpszHostName: windows::core::PWSTR(host_buf.as_mut_ptr()),
        dwHostNameLength: host_buf.len() as u32,
        lpszUrlPath: windows::core::PWSTR(path_buf.as_mut_ptr()),
        dwUrlPathLength: path_buf.len() as u32,
        lpszExtraInfo: windows::core::PWSTR(extra_buf.as_mut_ptr()),
        dwExtraInfoLength: extra_buf.len() as u32,
        ..Default::default()
    };

    unsafe { WinHttpCrackUrl(&url_w, 0, &mut comps) }
        .map_err(|e| format!("Invalid update URL: {e}"))?;

    let is_https = match comps.nScheme.0 {
        INTERNET_SCHEME_HTTPS => true,
        INTERNET_SCHEME_HTTP => false,
        other => return Err(format!("Unsupported URL scheme ({other})")),
    };
    let host = String::from_utf16_lossy(&host_buf[..comps.dwHostNameLength as usize]);
    let mut path = String::from_utf16_lossy(&path_buf[..comps.dwUrlPathLength as usize]);
    let extra = String::from_utf16_lossy(&extra_buf[..comps.dwExtraInfoLength as usize]);
    path.push_str(&extra);
    if path.is_empty() {
        path.push('/');
    }

    Ok(ParsedUrl {
        host,
        path,
        port: comps.nPort,
        is_https,
    })
}

fn http_get_bytes(
    url: &str,
    headers: Option<&str>,
    mut on_progress: Option<&mut dyn FnMut(u64, Option<u64>)>,
) -> Result<Vec<u8>, String> {
    let parsed = crack_url(url)?;
    let agent_w = to_wide_null(&format!("SideEye-Windows/{CURRENT_VERSION}"));

    let session = unsafe {
        let mut h = WinHttpOpen(
            PCWSTR(agent_w.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if h.is_null() {
            h = WinHttpOpen(
                PCWSTR(agent_w.as_ptr()),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            );
        }
        WinHttpHandle::from_raw(h)
    }
    .ok_or_else(|| "Could not initialize Windows HTTP session".to_string())?;

    let host_w = to_wide_null(&parsed.host);
    let conn = unsafe {
        WinHttpHandle::from_raw(WinHttpConnect(
            session.0,
            PCWSTR(host_w.as_ptr()),
            parsed.port,
            0,
        ))
    }
    .ok_or_else(|| format!("Could not connect to {}", parsed.host))?;

    let verb_w = to_wide_null("GET");
    let path_w = to_wide_null(&parsed.path);
    let flags = if parsed.is_https {
        WINHTTP_FLAG_SECURE
    } else {
        Default::default()
    };

    let req = unsafe {
        WinHttpHandle::from_raw(WinHttpOpenRequest(
            conn.0,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        ))
    }
    .ok_or_else(|| "Could not open HTTP request".to_string())?;

    let header_w: Option<Vec<u16>> = headers.map(|h| h.encode_utf16().collect());
    unsafe { WinHttpSendRequest(req.0, header_w.as_deref(), None, 0, 0, 0) }
        .map_err(|e| format!("Network request failed: {e}"))?;

    unsafe { WinHttpReceiveResponse(req.0, std::ptr::null_mut()) }
        .map_err(|e| format!("Did not receive server response: {e}"))?;

    let mut status: u32 = 0;
    let mut status_len = std::mem::size_of::<u32>() as u32;
    let mut index: u32 = 0;
    unsafe {
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut status as *mut u32).cast()),
            &mut status_len,
            &mut index,
        )
    }
    .map_err(|e| format!("Could not read HTTP status: {e}"))?;

    if !(200..300).contains(&status) {
        return Err(format!("Server returned HTTP {status}"));
    }

    let mut content_len: u32 = 0;
    let mut cl_len = std::mem::size_of::<u32>() as u32;
    let mut cl_idx: u32 = 0;
    let total_bytes = unsafe {
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut content_len as *mut u32).cast()),
            &mut cl_len,
            &mut cl_idx,
        )
    }
    .ok()
    .map(|_| content_len as u64)
    .filter(|&n| n > 0);

    let mut body = Vec::with_capacity(total_bytes.unwrap_or(16384).min(64 * 1024 * 1024) as usize);
    let mut chunk = [0u8; 32768];
    let mut last_report: u64 = 0;

    loop {
        let mut avail: u32 = 0;
        unsafe { WinHttpQueryDataAvailable(req.0, &mut avail) }
            .map_err(|e| format!("Failed checking download stream: {e}"))?;
        if avail == 0 {
            break;
        }
        let mut remaining = avail as usize;
        while remaining > 0 {
            let want = remaining.min(chunk.len()) as u32;
            let mut read: u32 = 0;
            unsafe { WinHttpReadData(req.0, chunk.as_mut_ptr().cast(), want, &mut read) }
                .map_err(|e| format!("Failed reading download stream: {e}"))?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..read as usize]);
            remaining -= read as usize;
            let downloaded = body.len() as u64;
            if let Some(cb) = on_progress.as_deref_mut() {
                if downloaded.saturating_sub(last_report) >= 65536 {
                    last_report = downloaded;
                    cb(downloaded, total_bytes);
                }
            }
        }
    }

    if let Some(cb) = on_progress {
        cb(body.len() as u64, total_bytes.or(Some(body.len() as u64)));
    }
    Ok(body)
}

pub fn check_latest_release() -> Result<Option<ReleaseInfo>, String> {
    let bytes = http_get_bytes(
        RELEASES_API_URL,
        Some("Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n"),
        None,
    )?;
    let text = String::from_utf8(bytes)
        .map_err(|_| "GitHub API response was not valid UTF-8".to_string())?;
    let info = parse_release_json(&text)?;
    if is_newer_version(&info.version, CURRENT_VERSION) {
        Ok(Some(info))
    } else {
        Ok(None)
    }
}

pub fn updates_staging_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("SideEye").join("updates")
}

pub fn spawn_check_thread() -> Receiver<UpdateEvent> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let res = check_latest_release();
        let _ = tx.send(UpdateEvent::CheckComplete(res));
    });
    rx
}

pub fn spawn_download_thread(info: ReleaseInfo) -> Receiver<UpdateEvent> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let expected_size = info.exe_size;
        let mut progress_cb = |downloaded: u64, total: Option<u64>| {
            let _ = tx.send(UpdateEvent::DownloadProgress {
                downloaded,
                total: total.or(expected_size),
            });
        };

        let exe_bytes = match http_get_bytes(&info.exe_url, None, Some(&mut progress_cb)) {
            Ok(b) => b,
            Err(e) => {
                let _ = tx.send(UpdateEvent::Failed(e));
                return;
            }
        };

        if exe_bytes.len() < 1_000_000 || &exe_bytes[..2] != b"MZ" {
            let _ = tx.send(UpdateEvent::Failed(
                "Downloaded file is not a valid SideEye executable.".to_string(),
            ));
            return;
        }

        if let Some(sums_url) = info.sums_url.as_deref() {
            match http_get_bytes(sums_url, None, None) {
                Ok(sums_bytes) => {
                    let sums_txt = String::from_utf8_lossy(&sums_bytes);
                    if let Some(expected) = parse_sha256sums(&sums_txt, "sideeye.exe") {
                        match sha256_hex(&exe_bytes) {
                            Ok(actual) if actual == expected => {}
                            Ok(_) => {
                                let _ = tx.send(UpdateEvent::Failed(
                                    "Security check failed: downloaded file checksum did not match SHA256SUMS.txt."
                                        .to_string(),
                                ));
                                return;
                            }
                            Err(e) => {
                                let _ = tx.send(UpdateEvent::Failed(e));
                                return;
                            }
                        }
                    }
                }
                Err(e) => {
                    let _ = tx.send(UpdateEvent::Failed(format!(
                        "Could not download SHA256SUMS.txt to verify update: {e}"
                    )));
                    return;
                }
            }
        }

        let staging_dir = updates_staging_dir();
        if let Err(e) = fs::create_dir_all(&staging_dir) {
            let _ = tx.send(UpdateEvent::Failed(format!(
                "Could not prepare update folder: {e}"
            )));
            return;
        }
        let staged_exe = staging_dir.join(format!("sideeye-{}.exe", info.version));
        if let Err(e) = fs::write(&staged_exe, &exe_bytes) {
            let _ = tx.send(UpdateEvent::Failed(format!(
                "Could not save downloaded update: {e}"
            )));
            return;
        }

        let _ = tx.send(UpdateEvent::ReadyToInstall { staged_exe, info });
    });
    rx
}

pub fn launch_self_replace_and_relaunch(
    staged_exe: &Path,
    target_exe: &Path,
) -> Result<(), String> {
    let staged_s = staged_exe.to_string_lossy();
    let target_s = target_exe.to_string_lossy();
    if staged_s.contains(['\r', '\n', '"']) || target_s.contains(['\r', '\n', '"']) {
        return Err("Unsupported characters in executable path.".to_string());
    }

    let script_dir = updates_staging_dir();
    fs::create_dir_all(&script_dir)
        .map_err(|e| format!("Could not create updater script folder: {e}"))?;
    let script_path = script_dir.join("apply_update.cmd");

    let script = format!(
        "@echo off\r\n\
         set \"SRC={staged_s}\"\r\n\
         set \"DST={target_s}\"\r\n\
         set /a TRIES=0\r\n\
         :retry\r\n\
         ping -n 2 127.0.0.1 >nul\r\n\
         move /Y \"%SRC%\" \"%DST%\" >nul 2>nul\r\n\
         if exist \"%SRC%\" (\r\n\
           set /a TRIES+=1\r\n\
           if %TRIES% LSS 20 goto retry\r\n\
           exit /b 1\r\n\
         )\r\n\
         start \"\" \"%DST%\" --popover\r\n\
         del \"%~f0\"\r\n"
    );
    fs::write(&script_path, script)
        .map_err(|e| format!("Could not write updater script: {e}"))?;

    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new("cmd.exe")
        .args(["/C", &script_path.to_string_lossy()])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("Could not launch updater script: {e}"))?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_detects_newer_releases() {
        assert_eq!(parse_semver("v0.2.0"), Some((0, 2, 0)));
        assert_eq!(parse_semver("0.1.5-beta.1"), Some((0, 1, 5)));
        assert!(is_newer_version("v0.2.0", "0.1.0"));
        assert!(is_newer_version("v0.1.1", "0.1.0"));
        assert!(is_newer_version("1.0.0", "v0.9.9"));
        assert!(!is_newer_version("v0.1.0", "0.1.0"));
        assert!(!is_newer_version("v0.0.9", "0.1.0"));
    }

    #[test]
    fn parses_github_release_payload_and_assets() {
        let json = r###"{
            "tag_name": "v0.2.0",
            "html_url": "https://github.com/DoctorKishor/SideEye-Windows/releases/tag/v0.2.0",
            "body": "## What's New\n- Fixed live window resize\n- Added installer",
            "assets": [
                {
                    "name": "sideeye.exe",
                    "size": 12345678,
                    "browser_download_url": "https://github.com/DoctorKishor/SideEye-Windows/releases/download/v0.2.0/sideeye.exe"
                },
                {
                    "name": "SHA256SUMS.txt",
                    "size": 128,
                    "browser_download_url": "https://github.com/DoctorKishor/SideEye-Windows/releases/download/v0.2.0/SHA256SUMS.txt"
                }
            ]
        }"###;

        let info = parse_release_json(json).expect("valid release JSON");
        assert_eq!(info.tag, "v0.2.0");
        assert_eq!(info.version, "0.2.0");
        assert!(info.notes.contains("Fixed live window resize"));
        assert_eq!(info.exe_size, Some(12345678));
        assert!(info.exe_url.ends_with("/sideeye.exe"));
        assert!(info
            .sums_url
            .as_deref()
            .unwrap()
            .ends_with("/SHA256SUMS.txt"));
    }

    #[test]
    fn parses_sha256sums_and_hashes_bytes() {
        let sums = "deadbeef00000000000000000000000000000000000000000000000000000001 *sideeye-setup.exe\r\nBA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD  sideeye.exe\n";
        assert_eq!(
            parse_sha256sums(sums, "sideeye.exe").as_deref(),
            Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );
        assert_eq!(
            parse_sha256sums(sums, "sideeye-setup.exe").as_deref(),
            Some("deadbeef00000000000000000000000000000000000000000000000000000001")
        );
        assert_eq!(
            sha256_hex(b"abc").expect("sha256"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
