use serde::Deserialize;
use std::any::Any;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::modules::extension_host::sha256_chunks;
use crate::registry::{
    BrowserModule, ModuleDescriptor, ModulePhase, ModuleRegistry, APP_VERSION,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdatePhase {
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading,
    ReadyToInstall,
    Error,
}

#[derive(Debug, Clone)]
pub struct UpdateSnapshot {
    pub phase: UpdatePhase,
    pub current_version: String,
    pub latest_version: String,
    pub release_title: String,
    pub release_notes: String,
    pub release_url: String,
    pub download_url: String,
    pub asset_name: String,
    pub checksum_url: String,
    pub downloaded_path: Option<PathBuf>,
    pub progress_percent: u8,
    pub status_message: String,
}

impl Default for UpdateSnapshot {
    fn default() -> Self {
        Self {
            phase: UpdatePhase::Idle,
            current_version: APP_VERSION.to_string(),
            latest_version: String::new(),
            release_title: String::new(),
            release_notes: String::new(),
            release_url: String::new(),
            download_url: String::new(),
            asset_name: String::new(),
            checksum_url: String::new(),
            downloaded_path: None,
            progress_percent: 0,
            status_message: "Not checked yet".to_string(),
        }
    }
}

#[derive(Debug, Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
}

#[derive(Debug, Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

/// Parses `vX.Y.Z` or `X.Y.Z` (ignoring optional `-prerelease` suffix for core comparison).
pub fn parse_semver(raw: &str) -> Option<(u32, u32, u32, bool)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    if trimmed.is_empty() {
        return None;
    }
    let (core, is_pre) = match trimmed.split_once('-') {
        Some((c, _)) => (c, true),
        None => (trimmed, false),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    Some((major, minor, patch, is_pre))
}

pub fn is_newer_version(latest: &str, current: &str) -> bool {
    let (Some((lm, ln, lp, lpre)), Some((cm, cn, cp, cpre))) =
        (parse_semver(latest), parse_semver(current))
    else {
        return false;
    };
    if (lm, ln, lp) != (cm, cn, cp) {
        return (lm, ln, lp) > (cm, cn, cp);
    }
    cpre && !lpre
}

pub fn sanitize_github_repo(raw: &str) -> Option<String> {
    let trimmed = raw
        .trim()
        .trim_start_matches("https://github.com/")
        .trim_start_matches("http://github.com/")
        .trim_end_matches('/')
        .trim_end_matches(".git");
    let (owner, repo) = trimmed.split_once('/')?;
    if owner.is_empty() || repo.is_empty() || repo.contains('/') {
        return None;
    }
    let ok_chars = |s: &str| {
        s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
    };
    if !ok_chars(owner) || !ok_chars(repo) {
        return None;
    }
    Some(format!("{}/{}", owner, repo))
}

fn hex_digest_lower(bytes: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn expected_sha256_for_asset(checksum_text: &str, asset_name: &str) -> Option<String> {
    let target = asset_name.trim().to_ascii_lowercase();
    for line in checksum_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hash = parts.next()?.to_ascii_lowercase();
        let fname = parts
            .next()
            .unwrap_or("")
            .trim_start_matches('*')
            .to_ascii_lowercase();
        if hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) && fname == target {
            return Some(hash);
        }
    }
    None
}

pub struct UpdaterModule {
    state: Arc<Mutex<UpdateSnapshot>>,
    download_dir: PathBuf,
}

impl UpdaterModule {
    pub fn new(download_dir: PathBuf) -> Self {
        Self {
            state: Arc::new(Mutex::new(UpdateSnapshot::default())),
            download_dir,
        }
    }

    pub fn snapshot(&self) -> UpdateSnapshot {
        self.state.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn check_for_updates(&self, repo_slug: &str) {
        let effective_repo = sanitize_github_repo(repo_slug).or_else(|| {
            option_env!("KESTREL_GITHUB_REPO").and_then(sanitize_github_repo)
        });
        let Some(repo) = effective_repo else {
            if let Ok(mut g) = self.state.lock() {
                g.phase = UpdatePhase::Error;
                g.status_message =
                    "Set your GitHub repository (owner/repo) in Settings to check updates."
                        .to_string();
            }
            return;
        };

        if let Ok(mut g) = self.state.lock() {
            if g.phase == UpdatePhase::Checking || g.phase == UpdatePhase::Downloading {
                return;
            }
            g.phase = UpdatePhase::Checking;
            g.progress_percent = 0;
            g.downloaded_path = None;
            g.status_message = format!("Checking GitHub Releases ({})...", repo);
        }

        let state = self.state.clone();
        std::thread::spawn(move || {
            let api_url = format!("https://api.github.com/repos/{}/releases/latest", repo);
            let agent = ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(10))
                .timeout_read(Duration::from_secs(20))
                .build();
            let resp = agent
                .get(&api_url)
                .set("User-Agent", &format!("KestrelBrowser/{}", APP_VERSION))
                .set("Accept", "application/vnd.github+json")
                .call();

            let release: GhRelease = match resp {
                Ok(r) => match r.into_string() {
                    Ok(body) => match serde_json::from_str::<GhRelease>(&body) {
                        Ok(v) => v,
                        Err(e) => {
                            if let Ok(mut g) = state.lock() {
                                g.phase = UpdatePhase::Error;
                                g.status_message = format!("Invalid release JSON: {}", e);
                            }
                            return;
                        }
                    },
                    Err(e) => {
                        if let Ok(mut g) = state.lock() {
                            g.phase = UpdatePhase::Error;
                            g.status_message = format!("Failed reading release response: {}", e);
                        }
                        return;
                    }
                },
                Err(e) => {
                    if let Ok(mut g) = state.lock() {
                        g.phase = UpdatePhase::Error;
                        g.status_message = format!("Update check failed: {}", e);
                    }
                    return;
                }
            };

            let latest_clean = release.tag_name.trim().trim_start_matches(['v', 'V']).to_string();
            let setup_asset = release.assets.iter().find(|a| {
                let n = a.name.to_ascii_lowercase();
                n.ends_with(".exe") && n.contains("setup")
            });
            let fallback_zip = release
                .assets
                .iter()
                .find(|a| a.name.to_ascii_lowercase().ends_with(".zip"));
            let chosen_asset = setup_asset.or(fallback_zip);
            let checksum_asset = release
                .assets
                .iter()
                .find(|a| a.name.to_ascii_lowercase().ends_with("sha256.txt"));

            if let Ok(mut g) = state.lock() {
                g.latest_version = latest_clean.clone();
                g.release_title = if release.name.trim().is_empty() {
                    format!("v{}", latest_clean)
                } else {
                    release.name.trim().to_string()
                };
                g.release_notes = release.body.chars().take(600).collect();
                g.release_url = release.html_url;
                if let Some(a) = chosen_asset {
                    g.asset_name = a.name.clone();
                    g.download_url = a.browser_download_url.clone();
                } else {
                    g.asset_name.clear();
                    g.download_url.clear();
                }
                g.checksum_url = checksum_asset
                    .map(|a| a.browser_download_url.clone())
                    .unwrap_or_default();

                if is_newer_version(&latest_clean, APP_VERSION) {
                    g.phase = UpdatePhase::Available;
                    g.status_message = format!("Update available: v{}", latest_clean);
                } else {
                    g.phase = UpdatePhase::UpToDate;
                    g.status_message = format!("You are up to date (v{}).", APP_VERSION);
                }
            }
        });
    }

    pub fn download_update(&self) {
        let (download_url, asset_name, checksum_url) = match self.state.lock() {
            Ok(mut g) => {
                if g.phase == UpdatePhase::Downloading {
                    return;
                }
                if g.download_url.trim().is_empty() || g.asset_name.trim().is_empty() {
                    g.phase = UpdatePhase::Error;
                    g.status_message = "No installer asset found in this release.".to_string();
                    return;
                }
                if !g.download_url.starts_with("https://") {
                    g.phase = UpdatePhase::Error;
                    g.status_message = "Refusing insecure non-HTTPS update URL.".to_string();
                    return;
                }
                g.phase = UpdatePhase::Downloading;
                g.progress_percent = 0;
                g.status_message = format!("Downloading {}...", g.asset_name);
                (
                    g.download_url.clone(),
                    g.asset_name.clone(),
                    g.checksum_url.clone(),
                )
            }
            Err(_) => return,
        };

        let safe_name: String = asset_name
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_' || *c == '.')
            .collect();
        let target_dir = self.download_dir.clone();
        let state = self.state.clone();

        std::thread::spawn(move || {
            if let Err(e) = fs::create_dir_all(&target_dir) {
                if let Ok(mut g) = state.lock() {
                    g.phase = UpdatePhase::Error;
                    g.status_message = format!("Failed creating update folder: {}", e);
                }
                return;
            }
            let out_path = target_dir.join(&safe_name);
            let tmp_path = target_dir.join(format!("{}.part", safe_name));

            let agent = ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(15))
                .timeout_read(Duration::from_secs(60))
                .build();

            let resp = match agent
                .get(&download_url)
                .set("User-Agent", &format!("KestrelBrowser/{}", APP_VERSION))
                .call()
            {
                Ok(r) => r,
                Err(e) => {
                    if let Ok(mut g) = state.lock() {
                        g.phase = UpdatePhase::Error;
                        g.status_message = format!("Download failed: {}", e);
                    }
                    return;
                }
            };

            let total_len = resp
                .header("Content-Length")
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0);
            let mut reader = resp.into_reader();
            let mut file = match fs::File::create(&tmp_path) {
                Ok(f) => f,
                Err(e) => {
                    if let Ok(mut g) = state.lock() {
                        g.phase = UpdatePhase::Error;
                        g.status_message = format!("Cannot write update file: {}", e);
                    }
                    return;
                }
            };

            let mut buf = vec![0u8; 64 * 1024];
            let mut written = 0u64;
            let mut last_pct = 0u8;
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if let Err(e) = file.write_all(&buf[..n]) {
                            let _ = fs::remove_file(&tmp_path);
                            if let Ok(mut g) = state.lock() {
                                g.phase = UpdatePhase::Error;
                                g.status_message = format!("Disk write error: {}", e);
                            }
                            return;
                        }
                        written += n as u64;
                        if total_len > 0 {
                            let pct = ((written.saturating_mul(100)) / total_len).min(99) as u8;
                            if pct != last_pct {
                                last_pct = pct;
                                if let Ok(mut g) = state.lock() {
                                    g.progress_percent = pct;
                                    g.status_message = format!("Downloading {} ({}%)...", safe_name, pct);
                                }
                            }
                        }
                    }
                    Err(e) => {
                        let _ = fs::remove_file(&tmp_path);
                        if let Ok(mut g) = state.lock() {
                            g.phase = UpdatePhase::Error;
                            g.status_message = format!("Network read error: {}", e);
                        }
                        return;
                    }
                }
            }
            drop(file);

            // Verify SHA-256 checksum if the GitHub release includes a .sha256.txt asset.
            if !checksum_url.is_empty() && checksum_url.starts_with("https://") {
                if let Ok(cs_resp) = agent
                    .get(&checksum_url)
                    .set("User-Agent", &format!("KestrelBrowser/{}", APP_VERSION))
                    .call()
                {
                    if let Ok(cs_text) = cs_resp.into_string() {
                        if let Some(expected) = expected_sha256_for_asset(&cs_text, &asset_name) {
                            match fs::read(&tmp_path) {
                                Ok(bytes) => {
                                    let actual = hex_digest_lower(&sha256_chunks(&[&bytes]));
                                    if actual != expected {
                                        let _ = fs::remove_file(&tmp_path);
                                        if let Ok(mut g) = state.lock() {
                                            g.phase = UpdatePhase::Error;
                                            g.status_message =
                                                "SHA-256 checksum verification failed! Download discarded."
                                                    .to_string();
                                        }
                                        return;
                                    }
                                }
                                Err(e) => {
                                    let _ = fs::remove_file(&tmp_path);
                                    if let Ok(mut g) = state.lock() {
                                        g.phase = UpdatePhase::Error;
                                        g.status_message = format!("Checksum read failed: {}", e);
                                    }
                                    return;
                                }
                            }
                        }
                    }
                }
            }

            if let Err(e) = fs::rename(&tmp_path, &out_path) {
                let _ = fs::remove_file(&tmp_path);
                if let Ok(mut g) = state.lock() {
                    g.phase = UpdatePhase::Error;
                    g.status_message = format!("Failed finalizing update: {}", e);
                }
                return;
            }

            if let Ok(mut g) = state.lock() {
                g.phase = UpdatePhase::ReadyToInstall;
                g.progress_percent = 100;
                g.downloaded_path = Some(out_path);
                g.status_message = format!("Ready to install {}.", safe_name);
            }
        });
    }

    pub fn launch_downloaded_installer(&self) -> Result<bool, String> {
        let path = self
            .state
            .lock()
            .ok()
            .and_then(|g| g.downloaded_path.clone())
            .ok_or_else(|| "No downloaded installer is ready yet.".to_string())?;
        launch_file(&path)?;
        Ok(path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("exe"))
            .unwrap_or(false))
    }
}

#[cfg(target_os = "windows")]
fn launch_file(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let op: Vec<u16> = "open\0".encode_utf16().collect();
    let mut target: Vec<u16> = path.as_os_str().encode_wide().collect();
    target.push(0);
    let res = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    } as isize;
    if res <= 32 {
        return Err(format!("Failed to launch installer (code {}).", res));
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
fn launch_file(_path: &Path) -> Result<(), String> {
    Err("Installer launch is supported on Windows.".to_string())
}

impl BrowserModule for UpdaterModule {
    fn descriptor(&self) -> ModuleDescriptor {
        ModuleDescriptor {
            id: "system.updater",
            name: "GitHub Releases Auto-Updater",
            version: APP_VERSION,
            dependencies: &["core.command_bus"],
            phase: ModulePhase::Initialized,
        }
    }

    fn on_init(&self, _registry: &ModuleRegistry) -> Result<(), String> {
        Ok(())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
