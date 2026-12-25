use serde::{Deserialize, Serialize};
use std::any::Any;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLock;

use crate::registry::{
    atomic_write_json_file, normalize_site_host, site_host_matches, BrowserModule,
    ModuleDescriptor, ModulePhase, ModuleRegistry, APP_VERSION,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtensionPermissionPrefs {
    pub allow_incognito: bool,
    pub allow_file_urls: bool,
    pub site_access: String,
}

impl Default for ExtensionPermissionPrefs {
    fn default() -> Self {
        Self {
            allow_incognito: false,
            allow_file_urls: false,
            site_access: "On all sites".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewTabShortcut {
    pub id: String,
    pub title: String,
    pub url: String,
    pub accent_rgb: (u8, u8, u8),
}

pub fn default_newtab_shortcuts() -> Vec<NewTabShortcut> {
    vec![
        NewTabShortcut {
            id: "ddg".to_string(),
            title: "DuckDuckGo".to_string(),
            url: "https://duckduckgo.com".to_string(),
            accent_rgb: (222, 88, 51),
        },
        NewTabShortcut {
            id: "github".to_string(),
            title: "GitHub".to_string(),
            url: "https://github.com".to_string(),
            accent_rgb: (36, 41, 47),
        },
        NewTabShortcut {
            id: "rust".to_string(),
            title: "Rust Docs".to_string(),
            url: "https://doc.rust-lang.org".to_string(),
            accent_rgb: (183, 65, 14),
        },
        NewTabShortcut {
            id: "slint".to_string(),
            title: "Slint UI".to_string(),
            url: "https://slint.dev".to_string(),
            accent_rgb: (37, 99, 235),
        },
    ]
}

fn default_bg_preset() -> String {
    "default".to_string()
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BrowserSettings {
    pub dark_mode: bool,
    pub developer_mode: bool,
    pub default_search_engine: String,
    pub show_home_button: bool,
    pub tracking_prevention: String,
    pub do_not_track: bool,
    pub block_third_party_cookies: bool,
    pub hardware_acceleration: bool,
    pub startup_url: String,
    #[serde(default = "default_true")]
    pub restore_tabs_on_startup: bool,
    #[serde(default = "default_bg_preset")]
    pub newtab_bg_preset: String,
    pub newtab_bg_image_path: String,
    #[serde(default = "default_newtab_shortcuts")]
    pub newtab_shortcuts: Vec<NewTabShortcut>,
    pub download_dir: String,
    pub ask_where_to_save: bool,
    pub extension_prefs: HashMap<String, ExtensionPermissionPrefs>,
    pub disabled_extensions: Vec<String>,
    pub pinned_extensions: Vec<String>,
    pub site_permissions: HashMap<String, HashMap<String, String>>,
    #[serde(default)]
    pub external_protocol_allowlist: Vec<String>,
}

impl Default for BrowserSettings {
    fn default() -> Self {
        Self {
            dark_mode: false,
            developer_mode: false,
            default_search_engine: "duckduckgo".to_string(),
            show_home_button: true,
            tracking_prevention: "balanced".to_string(),
            do_not_track: true,
            block_third_party_cookies: true,
            hardware_acceleration: true,
            startup_url: "kestrel://start".to_string(),
            restore_tabs_on_startup: true,
            newtab_bg_preset: default_bg_preset(),
            newtab_bg_image_path: String::new(),
            newtab_shortcuts: default_newtab_shortcuts(),
            download_dir: String::new(),
            ask_where_to_save: false,
            extension_prefs: HashMap::new(),
            disabled_extensions: Vec::new(),
            pinned_extensions: Vec::new(),
            site_permissions: HashMap::new(),
            external_protocol_allowlist: Vec::new(),
        }
    }
}

pub fn default_download_dir() -> PathBuf {
    dirs::download_dir().unwrap_or_else(|| PathBuf::from("."))
}

pub fn effective_download_dir(settings: &BrowserSettings) -> PathBuf {
    let trimmed = settings.download_dir.trim();
    if trimmed.is_empty() {
        default_download_dir()
    } else {
        PathBuf::from(trimmed)
    }
}

pub struct SettingsStoreModule {
    storage_file: PathBuf,
    settings: RwLock<BrowserSettings>,
    change_epoch: AtomicU64,
}

impl SettingsStoreModule {
    pub fn new(storage_file: PathBuf) -> Self {
        Self {
            storage_file,
            settings: RwLock::new(BrowserSettings::default()),
            change_epoch: AtomicU64::new(1),
        }
    }

    pub fn change_epoch(&self) -> u64 {
        self.change_epoch.load(Ordering::Relaxed)
    }

    pub fn get(&self) -> BrowserSettings {
        self.settings.read().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn update<F: FnOnce(&mut BrowserSettings)>(&self, updater: F) -> BrowserSettings {
        let snapshot = if let Ok(mut s) = self.settings.write() {
            updater(&mut s);
            s.clone()
        } else {
            BrowserSettings::default()
        };
        self.change_epoch.fetch_add(1, Ordering::Relaxed);
        let _ = self.persist_value(&snapshot);
        snapshot
    }

    pub fn clear_site_permissions(&self) -> BrowserSettings {
        self.update(|s| s.site_permissions.clear())
    }

    pub fn clear_external_protocols(&self) -> BrowserSettings {
        self.update(|s| s.external_protocol_allowlist.clear())
    }

    /// Removes site permissions and/or external protocol rules for the exact matching hosts.
    /// Returns `(removed_permission_origins, removed_protocol_rules)`.
    pub fn remove_site_rules_for_hosts(
        &self,
        hosts: &[String],
        remove_perms: bool,
        remove_protocols: bool,
    ) -> (usize, usize) {
        let targets: std::collections::HashSet<String> = hosts
            .iter()
            .filter_map(|h| normalize_site_host(h))
            .collect();
        if targets.is_empty() || (!remove_perms && !remove_protocols) {
            return (0, 0);
        }
        let mut removed_perms = 0usize;
        let mut removed_protos = 0usize;
        let mut changed = false;
        let snapshot = if let Ok(mut s) = self.settings.write() {
            if remove_perms {
                let before = s.site_permissions.len();
                s.site_permissions
                    .retain(|origin, _| !site_host_matches(origin, &targets));
                removed_perms = before.saturating_sub(s.site_permissions.len());
                changed |= removed_perms > 0;
            }
            if remove_protocols {
                let before = s.external_protocol_allowlist.len();
                s.external_protocol_allowlist.retain(|entry| {
                    let origin = entry.split('|').next().unwrap_or(entry);
                    !site_host_matches(origin, &targets)
                });
                removed_protos = before.saturating_sub(s.external_protocol_allowlist.len());
                changed |= removed_protos > 0;
            }
            if changed {
                Some(s.clone())
            } else {
                None
            }
        } else {
            None
        };
        if let Some(snap) = snapshot {
            self.change_epoch.fetch_add(1, Ordering::Relaxed);
            let _ = self.persist_value(&snap);
        }
        (removed_perms, removed_protos)
    }

    pub fn add_shortcut(&self, raw_title: &str, raw_url: &str) -> BrowserSettings {
        let trimmed_url = raw_url.trim();
        if trimmed_url.is_empty() {
            return self.get();
        }
        let normalized_url = if trimmed_url.starts_with("http://")
            || trimmed_url.starts_with("https://")
            || trimmed_url.starts_with("kestrel://")
        {
            trimmed_url.to_string()
        } else if trimmed_url.starts_with("localhost") {
            format!("http://{}", trimmed_url)
        } else {
            format!("https://{}", trimmed_url)
        };
        let title = if raw_title.trim().is_empty() {
            derive_shortcut_title(&normalized_url)
        } else {
            raw_title.trim().to_string()
        };
        let accent_rgb = pick_shortcut_accent(&normalized_url);
        let entry = NewTabShortcut {
            id: uuid::Uuid::new_v4().to_string(),
            title,
            url: normalized_url,
            accent_rgb,
        };
        self.update(|s| {
            if s.newtab_shortcuts.len() < 12 {
                s.newtab_shortcuts.push(entry);
            }
        })
    }

    pub fn remove_shortcut(&self, id: &str) -> BrowserSettings {
        self.update(|s| {
            s.newtab_shortcuts.retain(|sc| sc.id != id);
        })
    }

    pub fn reset_shortcuts(&self) -> BrowserSettings {
        self.update(|s| {
            s.newtab_shortcuts = default_newtab_shortcuts();
        })
    }

    pub fn ext_prefs(&self, ext_id: &str) -> ExtensionPermissionPrefs {
        self.settings
            .read()
            .ok()
            .and_then(|s| s.extension_prefs.get(ext_id).cloned())
            .unwrap_or_default()
    }

    fn persist_value(&self, value: &BrowserSettings) -> Result<(), String> {
        atomic_write_json_file(&self.storage_file, value)
    }
}

fn derive_shortcut_title(url: &str) -> String {
    let stripped = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .or_else(|| url.strip_prefix("kestrel://"))
        .unwrap_or(url);
    let host = stripped.split('/').next().unwrap_or(stripped);
    let clean = host.strip_prefix("www.").unwrap_or(host);
    if clean.is_empty() {
        url.to_string()
    } else {
        clean.to_string()
    }
}

fn pick_shortcut_accent(url: &str) -> (u8, u8, u8) {
    const PALETTE: &[(u8, u8, u8)] = &[
        (37, 99, 235),
        (222, 88, 51),
        (22, 163, 74),
        (147, 51, 234),
        (14, 116, 144),
        (217, 119, 6),
        (225, 29, 72),
        (79, 70, 229),
    ];
    let sum: usize = url.bytes().map(|b| b as usize).sum();
    PALETTE[sum % PALETTE.len()]
}

#[cfg(target_os = "windows")]
pub fn pick_wallpaper_image_file(owner_hwnd: isize) -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };

    let mut file_buf = vec![0u16; 1024];
    let filter: Vec<u16> = "Image Files (*.png;*.jpg;*.jpeg;*.webp;*.bmp)\0*.png;*.jpg;*.jpeg;*.webp;*.bmp\0All Files (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let title: Vec<u16> = "Choose New Tab Background Image\0"
        .encode_utf16()
        .collect();

    unsafe {
        let mut ofn: OPENFILENAMEW = std::mem::zeroed();
        ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
        ofn.hwndOwner = owner_hwnd as HWND;
        ofn.lpstrFilter = filter.as_ptr();
        ofn.lpstrFile = file_buf.as_mut_ptr();
        ofn.nMaxFile = file_buf.len() as u32;
        ofn.lpstrTitle = title.as_ptr();
        ofn.Flags = OFN_PATHMUSTEXIST | OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR;

        if GetOpenFileNameW(&mut ofn) != 0 {
            let len = file_buf
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(file_buf.len());
            if len > 0 {
                return Some(PathBuf::from(OsString::from_wide(&file_buf[..len])));
            }
        }
    }
    None
}

#[cfg(not(target_os = "windows"))]
pub fn pick_wallpaper_image_file(_owner_hwnd: isize) -> Option<PathBuf> {
    None
}

#[cfg(target_os = "windows")]
pub fn pick_download_folder(owner_hwnd: isize) -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Com::{
        CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED,
    };
    use windows_sys::Win32::UI::Shell::{
        SHBrowseForFolderW, SHGetPathFromIDListW, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS,
        BROWSEINFOW,
    };

    unsafe {
        let hr = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let title: Vec<u16> = "Select Default Downloads Folder\0".encode_utf16().collect();
        let mut display_buf = [0u16; 260];
        let mut bi = BROWSEINFOW {
            hwndOwner: owner_hwnd as windows_sys::Win32::Foundation::HWND,
            pidlRoot: std::ptr::null_mut(),
            pszDisplayName: display_buf.as_mut_ptr(),
            lpszTitle: title.as_ptr(),
            ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
            lpfn: None,
            lParam: 0,
            iImage: 0,
        };
        let pidl = SHBrowseForFolderW(&mut bi);
        let mut result = None;
        if !pidl.is_null() {
            let mut path_buf = [0u16; 520];
            if SHGetPathFromIDListW(pidl, path_buf.as_mut_ptr()) != 0 {
                let len = path_buf
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(path_buf.len());
                let path_str = OsString::from_wide(&path_buf[..len]);
                result = Some(PathBuf::from(path_str));
            }
            CoTaskMemFree(pidl as *const _);
        }
        if hr >= 0 {
            CoUninitialize();
        }
        result
    }
}

#[cfg(not(target_os = "windows"))]
pub fn pick_download_folder(_owner_hwnd: isize) -> Option<PathBuf> {
    None
}

impl BrowserModule for SettingsStoreModule {
    fn descriptor(&self) -> ModuleDescriptor {
        ModuleDescriptor {
            id: "browser.settings_store",
            name: "Browser & Extension Settings Store",
            version: APP_VERSION,
            dependencies: &["core.command_bus"],
            phase: ModulePhase::Initialized,
        }
    }

    fn on_init(&self, _registry: &ModuleRegistry) -> Result<(), String> {
        if self.storage_file.exists() {
            if let Ok(raw) = fs::read_to_string(&self.storage_file) {
                if let Ok(parsed) = serde_json::from_str::<BrowserSettings>(&raw) {
                    if let Ok(mut s) = self.settings.write() {
                        *s = parsed;
                    }
                }
            }
        }
        Ok(())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
