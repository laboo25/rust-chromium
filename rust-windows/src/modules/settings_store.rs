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
    #[serde(default)]
    pub allow_user_scripts: bool,
    pub site_access: String,
    #[serde(default)]
    pub specific_sites: Vec<String>,
    #[serde(default)]
    pub granted_permissions: Vec<String>,
    #[serde(default)]
    pub granted_origins: Vec<String>,
}

impl Default for ExtensionPermissionPrefs {
    fn default() -> Self {
        Self {
            allow_incognito: false,
            allow_file_urls: false,
            allow_user_scripts: false,
            site_access: "On all sites".to_string(),
            specific_sites: Vec::new(),
            granted_permissions: Vec::new(),
            granted_origins: Vec::new(),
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

pub const MAX_NEWTAB_SHORTCUTS: usize = 24;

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

fn default_theme_mode() -> String {
    "light".to_string()
}

fn default_accent_color() -> String {
    "blue".to_string()
}

fn default_theme_surface() -> String {
    "default".to_string()
}

fn default_ui_density() -> String {
    "comfortable".to_string()
}

fn default_corner_style() -> String {
    "rounded".to_string()
}

fn default_font_size() -> u16 {
    13
}

fn default_page_zoom() -> u16 {
    100
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentWallpaper {
    pub id: String,
    #[serde(default)]
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BrowserSettings {
    pub dark_mode: bool,
    #[serde(default = "default_theme_mode")]
    pub theme_mode: String, // "light" | "dark" | "system"
    #[serde(default = "default_accent_color")]
    pub accent_color: String, // "blue"|"indigo"|"purple"|"pink"|"rose"|"orange"|"amber"|"green"|"teal"
    #[serde(default = "default_theme_surface")]
    pub theme_surface: String, // "default"|"graphite"|"slate"|"nord"|"warm"
    #[serde(default = "default_ui_density")]
    pub ui_density: String, // "compact"|"comfortable"|"spacious"
    #[serde(default = "default_corner_style")]
    pub corner_style: String, // "sharp"|"rounded"|"pill"
    #[serde(default = "default_font_size")]
    pub font_size: u16, // 12..=16
    #[serde(default = "default_page_zoom")]
    pub page_zoom_default: u16, // 75|90|100|110|125|150
    #[serde(default)]
    pub reduce_motion: bool,
    #[serde(default)]
    pub high_contrast: bool,
    pub developer_mode: bool,
    pub default_search_engine: String,
    pub show_home_button: bool,
    #[serde(default = "default_true")]
    pub show_bookmarks_bar: bool,
    pub tracking_prevention: String,
    pub do_not_track: bool,
    pub block_third_party_cookies: bool,
    #[serde(default)]
    pub https_only_mode: bool,
    #[serde(default = "default_doh_mode")]
    pub doh_mode: String, // "off" | "automatic" | "secure"
    #[serde(default)]
    pub doh_template: String,
    #[serde(default = "default_proxy_mode")]
    pub proxy_mode: String, // "system" | "direct" | "custom"
    #[serde(default)]
    pub proxy_server: String,
    #[serde(default)]
    pub proxy_bypass: String,
    #[serde(default = "default_true")]
    pub block_cookie_banners: bool,
    #[serde(default = "default_true")]
    pub webrtc_protection: bool,
    #[serde(default)]
    pub fingerprint_protection: bool,
    #[serde(default)]
    pub vertical_tabs: bool,
    #[serde(default = "default_translate_lang")]
    pub translate_target_lang: String,
    #[serde(default)]
    pub force_dark_mode: bool,
    #[serde(default)]
    pub run_in_background: bool,
    #[serde(default = "default_true")]
    pub password_generator_enabled: bool,
    pub hardware_acceleration: bool,
    pub startup_url: String,
    #[serde(default = "default_true")]
    pub restore_tabs_on_startup: bool,
    #[serde(default = "default_bg_preset")]
    pub newtab_bg_preset: String,
    #[serde(default = "default_true")]
    pub newtab_bg_overlay: bool,
    pub newtab_bg_image_path: String,
    #[serde(default)]
    pub recent_wallpapers: Vec<RecentWallpaper>,
    #[serde(default = "default_newtab_shortcuts")]
    pub newtab_shortcuts: Vec<NewTabShortcut>,
    pub download_dir: String,
    pub ask_where_to_save: bool,
    #[serde(default)]
    pub download_max_connections: u8,
    #[serde(default = "default_true")]
    pub download_auto_chunk: bool,
    #[serde(default = "default_true")]
    pub download_smart_parallel: bool,
    #[serde(default)]
    pub download_max_parallel_files: u8, // 0 = Auto (by internet speed), 1..=6
    pub extension_prefs: HashMap<String, ExtensionPermissionPrefs>,
    #[serde(default)]
    pub extension_command_shortcuts: HashMap<String, HashMap<String, String>>,
    pub disabled_extensions: Vec<String>,
    pub pinned_extensions: Vec<String>,
    pub site_permissions: HashMap<String, HashMap<String, String>>,
    #[serde(default)]
    pub external_protocol_allowlist: Vec<String>,
    #[serde(default = "default_true")]
    pub spellcheck_enabled: bool,
    #[serde(default = "default_spellcheck_language")]
    pub spellcheck_language: String,
    #[serde(default)]
    pub custom_shortcuts: HashMap<String, String>,
    #[serde(default)]
    pub update_repo: String,
    #[serde(default = "default_true")]
    pub memory_saver_enabled: bool,
    #[serde(default = "default_memory_saver_timeout")]
    pub memory_saver_timeout_minutes: u16,
    #[serde(default = "default_true")]
    pub autofill_addresses_enabled: bool,
    #[serde(default = "default_true")]
    pub autofill_cards_enabled: bool,
}

fn default_spellcheck_language() -> String {
    "en-US".to_string()
}

fn default_memory_saver_timeout() -> u16 {
    15
}

fn default_doh_mode() -> String {
    "off".to_string()
}

fn default_proxy_mode() -> String {
    "system".to_string()
}

fn default_translate_lang() -> String {
    "en".to_string()
}

/// Validates and strips unsafe characters from a DoH template URL.
pub fn sanitize_doh_template(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .chars()
        .filter(|c| !c.is_control() && !c.is_whitespace() && *c != '"' && *c != '\'')
        .collect::<String>();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.starts_with("https://") && trimmed.len() <= 512 {
        trimmed
    } else {
        String::new()
    }
}

/// Strips control characters and quotes from Chromium proxy/bypass switch values.
pub fn sanitize_proxy_value(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|c| !c.is_control() && *c != '"' && *c != '\'')
        .take(512)
        .collect::<String>()
        .trim()
        .to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileRecord {
    pub id: String,
    pub name: String,
    pub role: String,
    #[serde(default = "default_profile_rgb")]
    pub accent_rgb: (u8, u8, u8),
}

fn default_profile_rgb() -> (u8, u8, u8) {
    (37, 99, 235)
}

pub fn default_profiles_list() -> Vec<ProfileRecord> {
    vec![
        ProfileRecord {
            id: "default".to_string(),
            name: "Personal".to_string(),
            role: "Default profile".to_string(),
            accent_rgb: (37, 99, 235),
        },
        ProfileRecord {
            id: "work".to_string(),
            name: "Work".to_string(),
            role: "Isolated workspace".to_string(),
            accent_rgb: (14, 116, 144),
        },
    ]
}

pub fn sanitize_profile_id(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(40)
        .collect();
    if cleaned.is_empty() {
        "default".to_string()
    } else {
        cleaned
    }
}

pub fn load_profiles_registry(root_data_dir: &std::path::Path) -> Vec<ProfileRecord> {
    let path = root_data_dir.join("profiles.json");
    if let Ok(raw) = fs::read_to_string(&path) {
        if let Ok(mut list) = serde_json::from_str::<Vec<ProfileRecord>>(&raw) {
            if !list.iter().any(|p| p.id == "default") {
                list.insert(0, default_profiles_list()[0].clone());
            }
            if !list.is_empty() {
                return list;
            }
        }
    }
    default_profiles_list()
}

pub fn save_profiles_registry(
    root_data_dir: &std::path::Path,
    profiles: &[ProfileRecord],
) -> Result<(), String> {
    let path = root_data_dir.join("profiles.json");
    atomic_write_json_file(&path, profiles)
}

pub fn profile_data_dir(root_data_dir: &std::path::Path, profile_id: &str) -> PathBuf {
    let safe = sanitize_profile_id(profile_id);
    if safe == "default" {
        root_data_dir.to_path_buf()
    } else {
        root_data_dir.join("profiles").join(safe)
    }
}

pub fn default_browser_shortcuts() -> Vec<(&'static str, &'static str, &'static str)> {
    vec![
        ("new-tab", "New Tab", "Ctrl+T"),
        ("close-tab", "Close Tab", "Ctrl+W"),
        ("reopen-tab", "Reopen Closed Tab", "Ctrl+Shift+T"),
        ("reload", "Reload Page", "Ctrl+R"),
        ("find", "Find in Page", "Ctrl+F"),
        ("bookmarks", "Bookmarks Manager", "Ctrl+Shift+O"),
        ("toggle-bookmarks-bar", "Toggle Bookmarks Bar", "Ctrl+Shift+B"),
        ("toggle-vertical-tabs", "Toggle Vertical Tabs", "Ctrl+Shift+V"),
        ("command-palette", "Command Palette", "Ctrl+K"),
        ("task-manager", "Browser Task Manager", "Shift+Esc"),
        ("translate-page", "Translate Page", "Alt+T"),
        ("share-qr", "Share Page QR Code", "Alt+Shift+Q"),
        ("history", "Browsing History", "Ctrl+H"),
        ("downloads", "Downloads Manager", "Ctrl+J"),
        ("print", "Print Page", "Ctrl+P"),
        ("settings", "Settings", "Ctrl+,"),
        ("devtools", "Developer Tools", "Ctrl+Shift+I"),
        ("split-view", "Toggle Split Screen", "Ctrl+Shift+S"),
        ("mute-tab", "Mute / Unmute Tab", "Ctrl+M"),
        ("pip-toggle", "Picture-in-Picture", "Alt+P"),
        ("media-hub", "Media Control Hub", "Ctrl+Shift+M"),
        ("reader-mode", "Toggle Reading Mode", "Alt+R"),
        ("reading-list", "Reading List", "Alt+Shift+R"),
        ("save-pdf", "Save Page as PDF", "Ctrl+Shift+D"),
        ("sleep-tabs", "Sleep Inactive Tabs", "Alt+S"),
        ("autofill", "Autofill Vault", "Alt+Shift+A"),
        ("zoom-in", "Zoom In", "Ctrl+="),
        ("zoom-out", "Zoom Out", "Ctrl+-"),
        ("zoom-reset", "Reset Zoom", "Ctrl+0"),
    ]
}

impl Default for BrowserSettings {
    fn default() -> Self {
        Self {
            dark_mode: false,
            theme_mode: default_theme_mode(),
            accent_color: default_accent_color(),
            theme_surface: default_theme_surface(),
            ui_density: default_ui_density(),
            corner_style: default_corner_style(),
            font_size: default_font_size(),
            page_zoom_default: default_page_zoom(),
            reduce_motion: false,
            high_contrast: false,
            developer_mode: false,
            default_search_engine: "duckduckgo".to_string(),
            show_home_button: true,
            show_bookmarks_bar: true,
            tracking_prevention: "balanced".to_string(),
            do_not_track: true,
            block_third_party_cookies: true,
            https_only_mode: false,
            doh_mode: default_doh_mode(),
            doh_template: String::new(),
            proxy_mode: default_proxy_mode(),
            proxy_server: String::new(),
            proxy_bypass: String::new(),
            block_cookie_banners: true,
            webrtc_protection: true,
            fingerprint_protection: false,
            vertical_tabs: false,
            translate_target_lang: default_translate_lang(),
            force_dark_mode: false,
            run_in_background: false,
            password_generator_enabled: true,
            hardware_acceleration: true,
            startup_url: "aurora://start".to_string(),
            restore_tabs_on_startup: true,
            newtab_bg_preset: default_bg_preset(),
            newtab_bg_overlay: true,
            newtab_bg_image_path: String::new(),
            recent_wallpapers: Vec::new(),
            newtab_shortcuts: default_newtab_shortcuts(),
            download_dir: String::new(),
            ask_where_to_save: false,
            download_max_connections: 0,
            download_auto_chunk: true,
            download_smart_parallel: true,
            download_max_parallel_files: 0,
            extension_prefs: HashMap::new(),
            extension_command_shortcuts: HashMap::new(),
            disabled_extensions: Vec::new(),
            pinned_extensions: Vec::new(),
            site_permissions: HashMap::new(),
            external_protocol_allowlist: Vec::new(),
            spellcheck_enabled: true,
            spellcheck_language: default_spellcheck_language(),
            custom_shortcuts: HashMap::new(),
            update_repo: String::new(),
            memory_saver_enabled: true,
            memory_saver_timeout_minutes: default_memory_saver_timeout(),
            autofill_addresses_enabled: true,
            autofill_cards_enabled: true,
        }
    }
}

/// Detects the OS app theme on Windows without extra crates (falls back to false elsewhere).
#[cfg(target_os = "windows")]
pub fn detect_system_dark_mode() -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new("reg")
        .args([
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
            "/v",
            "AppsUseLightTheme",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    if let Ok(o) = out {
        let s = String::from_utf8_lossy(&o.stdout);
        return s.contains("0x0");
    }
    false
}

#[cfg(not(target_os = "windows"))]
pub fn detect_system_dark_mode() -> bool {
    false
}

pub fn resolve_effective_dark_mode(settings: &BrowserSettings) -> bool {
    match settings.theme_mode.as_str() {
        "dark" => true,
        "light" => false,
        "system" => detect_system_dark_mode(),
        _ => settings.dark_mode,
    }
}

pub fn reset_appearance_defaults(s: &mut BrowserSettings) {
    s.theme_mode = default_theme_mode();
    s.dark_mode = false;
    s.accent_color = default_accent_color();
    s.theme_surface = default_theme_surface();
    s.ui_density = default_ui_density();
    s.corner_style = default_corner_style();
    s.font_size = default_font_size();
    s.page_zoom_default = default_page_zoom();
    s.reduce_motion = false;
    s.high_contrast = false;
    s.show_home_button = true;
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

    fn normalize_shortcut_url(raw_url: &str) -> Option<String> {
        let trimmed_url = raw_url.trim();
        if trimmed_url.is_empty() {
            return None;
        }
        let lower = trimmed_url.to_ascii_lowercase();
        if lower.starts_with("javascript:")
            || lower.starts_with("vbscript:")
            || lower.starts_with("data:")
            || lower.starts_with("file:")
        {
            return None;
        }
        let normalized = if lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.starts_with("aurora://")
        {
            trimmed_url.to_string()
        } else if lower.starts_with("localhost") || lower.starts_with("127.0.0.1") {
            format!("http://{}", trimmed_url)
        } else {
            format!("https://{}", trimmed_url)
        };
        Some(normalized)
    }

    pub fn add_shortcut(&self, raw_title: &str, raw_url: &str) -> BrowserSettings {
        let Some(normalized_url) = Self::normalize_shortcut_url(raw_url) else {
            return self.get();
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
            if s.newtab_shortcuts.len() < MAX_NEWTAB_SHORTCUTS {
                s.newtab_shortcuts.push(entry);
            }
        })
    }

    pub fn update_shortcut(&self, id: &str, raw_title: &str, raw_url: &str) -> BrowserSettings {
        let trimmed_id = id.trim();
        if trimmed_id.is_empty() {
            return self.get();
        }
        let Some(normalized_url) = Self::normalize_shortcut_url(raw_url) else {
            return self.get();
        };
        let title = if raw_title.trim().is_empty() {
            derive_shortcut_title(&normalized_url)
        } else {
            raw_title.trim().to_string()
        };
        let accent_rgb = pick_shortcut_accent(&normalized_url);
        self.update(|s| {
            if let Some(sc) = s.newtab_shortcuts.iter_mut().find(|item| item.id == trimmed_id) {
                sc.title = title;
                sc.url = normalized_url;
                sc.accent_rgb = accent_rgb;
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

    pub fn ext_command_shortcut(&self, ext_id: &str, command_name: &str) -> Option<String> {
        self.settings
            .read()
            .ok()
            .and_then(|s| {
                s.extension_command_shortcuts
                    .get(ext_id)
                    .and_then(|m| m.get(command_name))
                    .cloned()
            })
    }

    pub fn set_ext_command_shortcut(
        &self,
        ext_id: &str,
        command_name: &str,
        shortcut: Option<String>,
    ) -> BrowserSettings {
        self.update(|s| {
            match shortcut {
                Some(val) => {
                    s.extension_command_shortcuts
                        .entry(ext_id.to_string())
                        .or_default()
                        .insert(command_name.to_string(), val);
                }
                None => {
                    if let Some(map) = s.extension_command_shortcuts.get_mut(ext_id) {
                        map.remove(command_name);
                        if map.is_empty() {
                            s.extension_command_shortcuts.remove(ext_id);
                        }
                    }
                }
            }
        })
    }

    pub fn set_browser_shortcut(&self, id: &str, shortcut: Option<String>) -> BrowserSettings {
        self.update(|s| match shortcut {
            Some(val) => {
                s.custom_shortcuts.insert(id.to_string(), val);
            }
            None => {
                s.custom_shortcuts.remove(id);
            }
        })
    }

    pub fn effective_browser_shortcut(&self, id: &str) -> String {
        let custom = self
            .settings
            .read()
            .ok()
            .and_then(|s| s.custom_shortcuts.get(id).cloned());
        if let Some(c) = custom {
            return c;
        }
        default_browser_shortcuts()
            .into_iter()
            .find(|(k, _, _)| *k == id)
            .map(|(_, _, d)| d.to_string())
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
        .or_else(|| url.strip_prefix("aurora://"))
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
pub fn pick_import_file(owner_hwnd: isize, title: &str, filter: &str) -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };

    let mut file_buf = vec![0u16; 1024];
    let filter_w: Vec<u16> = filter.encode_utf16().collect();
    let mut title_w: Vec<u16> = title.encode_utf16().collect();
    title_w.push(0);

    unsafe {
        let mut ofn: OPENFILENAMEW = std::mem::zeroed();
        ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
        ofn.hwndOwner = owner_hwnd as HWND;
        ofn.lpstrFilter = filter_w.as_ptr();
        ofn.lpstrFile = file_buf.as_mut_ptr();
        ofn.nMaxFile = file_buf.len() as u32;
        ofn.lpstrTitle = title_w.as_ptr();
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
pub fn pick_import_file(_owner_hwnd: isize, _title: &str, _filter: &str) -> Option<PathBuf> {
    None
}

#[cfg(target_os = "windows")]
pub fn pick_save_file(
    owner_hwnd: isize,
    title: &str,
    filter: &str,
    default_name: &str,
) -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetSaveFileNameW, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };

    let mut file_buf = vec![0u16; 1024];
    for (i, ch) in default_name.encode_utf16().take(1020).enumerate() {
        file_buf[i] = ch;
    }
    let filter_w: Vec<u16> = filter.encode_utf16().collect();
    let mut title_w: Vec<u16> = title.encode_utf16().collect();
    title_w.push(0);

    unsafe {
        let mut ofn: OPENFILENAMEW = std::mem::zeroed();
        ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
        ofn.hwndOwner = owner_hwnd as HWND;
        ofn.lpstrFilter = filter_w.as_ptr();
        ofn.lpstrFile = file_buf.as_mut_ptr();
        ofn.nMaxFile = file_buf.len() as u32;
        ofn.lpstrTitle = title_w.as_ptr();
        ofn.Flags = OFN_PATHMUSTEXIST | OFN_OVERWRITEPROMPT | OFN_NOCHANGEDIR;

        if GetSaveFileNameW(&mut ofn) != 0 {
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
pub fn pick_save_file(
    _owner_hwnd: isize,
    _title: &str,
    _filter: &str,
    _default_name: &str,
) -> Option<PathBuf> {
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

pub const WALLPAPER_MAX_WIDTH: u32 = 1600;
pub const WALLPAPER_MAX_HEIGHT: u32 = 900;
pub const WALLPAPER_THUMB_WIDTH: u32 = 320;
pub const WALLPAPER_THUMB_HEIGHT: u32 = 180;
pub const WALLPAPER_JPEG_QUALITY: u8 = 82;
pub const WALLPAPER_THUMB_JPEG_QUALITY: u8 = 78;
pub const WALLPAPER_MAX_RECENT: usize = 5;
pub const WALLPAPER_MAX_FILE_BYTES: u64 = 40 * 1024 * 1024;
pub const WALLPAPER_MAX_DIMENSION: u32 = 16384;
pub const WALLPAPER_MAX_ALLOC_BYTES: u64 = 256 * 1024 * 1024;

pub fn builtin_wallpaper_bytes(preset: &str) -> Option<&'static [u8]> {
    match preset {
        "wall_alpine" => Some(include_bytes!("../../assets/wallpapers/alpine.jpg")),
        "wall_dunes" => Some(include_bytes!("../../assets/wallpapers/dunes.jpg")),
        "wall_coast" => Some(include_bytes!("../../assets/wallpapers/coast.jpg")),
        "wall_pine" => Some(include_bytes!("../../assets/wallpapers/pine.jpg")),
        "wall_fjord" => Some(include_bytes!("../../assets/wallpapers/fjord.jpg")),
        "wall_glass" => Some(include_bytes!("../../assets/wallpapers/glass.jpg")),
        _ => None,
    }
}

pub fn builtin_wallpaper_thumb_bytes(preset: &str) -> Option<&'static [u8]> {
    match preset {
        "wall_alpine" => Some(include_bytes!("../../assets/wallpapers/thumbs/alpine.jpg")),
        "wall_dunes" => Some(include_bytes!("../../assets/wallpapers/thumbs/dunes.jpg")),
        "wall_coast" => Some(include_bytes!("../../assets/wallpapers/thumbs/coast.jpg")),
        "wall_pine" => Some(include_bytes!("../../assets/wallpapers/thumbs/pine.jpg")),
        "wall_fjord" => Some(include_bytes!("../../assets/wallpapers/thumbs/fjord.jpg")),
        "wall_glass" => Some(include_bytes!("../../assets/wallpapers/thumbs/glass.jpg")),
        _ => None,
    }
}

pub fn is_builtin_wallpaper_preset(preset: &str) -> bool {
    builtin_wallpaper_bytes(preset).is_some()
}

pub fn is_valid_bg_preset(preset: &str) -> bool {
    matches!(
        preset,
        "default"
            | "aurora"
            | "sunset"
            | "forest"
            | "ocean"
            | "ember"
            | "midnight"
            | "paper"
            | "image"
            | "wall_alpine"
            | "wall_dunes"
            | "wall_coast"
            | "wall_pine"
            | "wall_fjord"
            | "wall_glass"
    )
}

pub fn decode_and_resize_wallpaper_bytes(bytes: &[u8]) -> Option<image::DynamicImage> {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(WALLPAPER_MAX_DIMENSION);
    limits.max_image_height = Some(WALLPAPER_MAX_DIMENSION);
    limits.max_alloc = Some(WALLPAPER_MAX_ALLOC_BYTES);

    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    reader.limits(limits);
    let img = reader.decode().ok()?;
    if img.width() == 0 || img.height() == 0 {
        return None;
    }
    if img.width() > WALLPAPER_MAX_WIDTH || img.height() > WALLPAPER_MAX_HEIGHT {
        Some(img.resize(
            WALLPAPER_MAX_WIDTH,
            WALLPAPER_MAX_HEIGHT,
            image::imageops::FilterType::Triangle,
        ))
    } else {
        Some(img)
    }
}

pub fn remove_old_wallpaper_files(app_data_dir: &std::path::Path) {
    for ext in ["png", "jpg", "jpeg", "webp", "bmp", "gif"] {
        let candidate = app_data_dir.join(format!("newtab-wallpaper.{}", ext));
        if candidate.exists() {
            let _ = fs::remove_file(candidate);
        }
    }
}

pub fn save_resized_wallpaper_bytes(
    bytes: &[u8],
    app_data_dir: &std::path::Path,
) -> Result<PathBuf, String> {
    if (bytes.len() as u64) > WALLPAPER_MAX_FILE_BYTES {
        return Err("Image file exceeds 40 MB limit".to_string());
    }
    let resized = decode_and_resize_wallpaper_bytes(bytes)
        .ok_or_else(|| "Unable to decode selected image".to_string())?;
    let rgb = resized.to_rgb8();
    let mut encoded = Vec::new();
    let mut encoder =
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, WALLPAPER_JPEG_QUALITY);
    encoder
        .encode(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| e.to_string())?;
    fs::create_dir_all(app_data_dir).map_err(|e| e.to_string())?;
    remove_old_wallpaper_files(app_data_dir);
    let dest_path = app_data_dir.join("newtab-wallpaper.jpg");
    fs::write(&dest_path, encoded).map_err(|e| e.to_string())?;
    Ok(dest_path)
}

pub fn save_resized_wallpaper(
    src_path: &std::path::Path,
    app_data_dir: &std::path::Path,
) -> Result<PathBuf, String> {
    let meta = fs::metadata(src_path).map_err(|e| e.to_string())?;
    if meta.len() > WALLPAPER_MAX_FILE_BYTES {
        return Err("Image file exceeds 40 MB limit".to_string());
    }
    let bytes = fs::read(src_path).map_err(|e| e.to_string())?;
    save_resized_wallpaper_bytes(&bytes, app_data_dir)
}

fn encode_jpeg_rgb(img: &image::DynamicImage, quality: u8) -> Result<Vec<u8>, String> {
    let rgb = img.to_rgb8();
    let mut encoded = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, quality);
    encoder
        .encode(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| e.to_string())?;
    Ok(encoded)
}

fn fnv1a_hex(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{:016x}", hash)
}

pub fn is_safe_recent_wallpaper_id(id: &str) -> bool {
    id.starts_with("wp_")
        && id.len() > 3
        && id.len() <= 48
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

pub fn recent_wallpapers_dir(app_data_dir: &std::path::Path) -> PathBuf {
    app_data_dir.join("wallpapers").join("recent")
}

pub fn recent_wallpaper_path(app_data_dir: &std::path::Path, id: &str) -> Option<PathBuf> {
    if !is_safe_recent_wallpaper_id(id) {
        return None;
    }
    Some(recent_wallpapers_dir(app_data_dir).join(format!("{}.jpg", id)))
}

pub fn recent_wallpaper_thumb_path(app_data_dir: &std::path::Path, id: &str) -> Option<PathBuf> {
    if !is_safe_recent_wallpaper_id(id) {
        return None;
    }
    Some(recent_wallpapers_dir(app_data_dir).join(format!("{}.thumb.jpg", id)))
}

fn remove_recent_wallpaper_files(app_data_dir: &std::path::Path, id: &str) {
    if let Some(full) = recent_wallpaper_path(app_data_dir, id) {
        let _ = fs::remove_file(full);
    }
    if let Some(thumb) = recent_wallpaper_thumb_path(app_data_dir, id) {
        let _ = fs::remove_file(thumb);
    }
}

pub fn save_recent_wallpaper_bytes(
    bytes: &[u8],
    app_data_dir: &std::path::Path,
    existing: &[RecentWallpaper],
) -> Result<(RecentWallpaper, Vec<RecentWallpaper>), String> {
    if (bytes.len() as u64) > WALLPAPER_MAX_FILE_BYTES {
        return Err("Image file exceeds 40 MB limit".to_string());
    }
    let resized = decode_and_resize_wallpaper_bytes(bytes)
        .ok_or_else(|| "Unable to decode selected image".to_string())?;
    let full_jpeg = encode_jpeg_rgb(&resized, WALLPAPER_JPEG_QUALITY)?;
    let thumb_img = if resized.width() > WALLPAPER_THUMB_WIDTH
        || resized.height() > WALLPAPER_THUMB_HEIGHT
    {
        resized.resize(
            WALLPAPER_THUMB_WIDTH,
            WALLPAPER_THUMB_HEIGHT,
            image::imageops::FilterType::Triangle,
        )
    } else {
        resized
    };
    let thumb_jpeg = encode_jpeg_rgb(&thumb_img, WALLPAPER_THUMB_JPEG_QUALITY)?;

    let id = format!("wp_{}", fnv1a_hex(&full_jpeg));
    let recent_dir = recent_wallpapers_dir(app_data_dir);
    fs::create_dir_all(&recent_dir).map_err(|e| e.to_string())?;
    let full_path = recent_dir.join(format!("{}.jpg", id));
    let thumb_path = recent_dir.join(format!("{}.thumb.jpg", id));
    fs::write(&full_path, &full_jpeg).map_err(|e| e.to_string())?;
    fs::write(&thumb_path, &thumb_jpeg).map_err(|e| e.to_string())?;

    // Keep legacy active file synchronized so existing Slint/WebUI fallbacks stay valid.
    fs::create_dir_all(app_data_dir).map_err(|e| e.to_string())?;
    remove_old_wallpaper_files(app_data_dir);
    let legacy_path = app_data_dir.join("newtab-wallpaper.jpg");
    fs::write(&legacy_path, &full_jpeg).map_err(|e| e.to_string())?;

    let entry = RecentWallpaper {
        id: id.clone(),
        path: full_path.to_string_lossy().to_string(),
    };
    let mut next: Vec<RecentWallpaper> = Vec::with_capacity(WALLPAPER_MAX_RECENT + 1);
    next.push(entry.clone());
    for item in existing {
        if item.id == id || !is_safe_recent_wallpaper_id(&item.id) {
            continue;
        }
        if let Some(p) = recent_wallpaper_path(app_data_dir, &item.id) {
            if p.exists() {
                next.push(RecentWallpaper {
                    id: item.id.clone(),
                    path: p.to_string_lossy().to_string(),
                });
            }
        }
    }
    if next.len() > WALLPAPER_MAX_RECENT {
        for evicted in next.drain(WALLPAPER_MAX_RECENT..) {
            remove_recent_wallpaper_files(app_data_dir, &evicted.id);
        }
    }
    Ok((entry, next))
}

pub fn save_recent_wallpaper_from_path(
    src_path: &std::path::Path,
    app_data_dir: &std::path::Path,
    existing: &[RecentWallpaper],
) -> Result<(RecentWallpaper, Vec<RecentWallpaper>), String> {
    let meta = fs::metadata(src_path).map_err(|e| e.to_string())?;
    if meta.len() > WALLPAPER_MAX_FILE_BYTES {
        return Err("Image file exceeds 40 MB limit".to_string());
    }
    let bytes = fs::read(src_path).map_err(|e| e.to_string())?;
    save_recent_wallpaper_bytes(&bytes, app_data_dir, existing)
}

pub fn activate_recent_wallpaper(
    id: &str,
    app_data_dir: &std::path::Path,
    existing: &[RecentWallpaper],
) -> Result<PathBuf, String> {
    if !existing.iter().any(|item| item.id == id) {
        return Err("Wallpaper not found in recent list".to_string());
    }
    let src = recent_wallpaper_path(app_data_dir, id)
        .ok_or_else(|| "Invalid wallpaper id".to_string())?;
    if !src.exists() {
        return Err("Saved wallpaper file is missing".to_string());
    }
    fs::create_dir_all(app_data_dir).map_err(|e| e.to_string())?;
    let legacy_path = app_data_dir.join("newtab-wallpaper.jpg");
    fs::copy(&src, &legacy_path).map_err(|e| e.to_string())?;
    Ok(src)
}

pub fn active_recent_wallpaper_id(settings: &BrowserSettings) -> String {
    let raw = settings.newtab_bg_image_path.trim();
    if raw.is_empty() {
        return String::new();
    }
    for item in &settings.recent_wallpapers {
        if raw == item.path.trim()
            || raw.ends_with(&format!("{}.jpg", item.id))
        {
            return item.id.clone();
        }
    }
    String::new()
}

pub fn remove_recent_wallpaper(
    id: &str,
    app_data_dir: &std::path::Path,
    settings: &mut BrowserSettings,
) -> bool {
    if !is_safe_recent_wallpaper_id(id) {
        return false;
    }
    let before = settings.recent_wallpapers.len();
    let was_active = settings.newtab_bg_preset == "image"
        && (settings.newtab_bg_image_path.ends_with(&format!("{}.jpg", id))
            || settings
                .recent_wallpapers
                .iter()
                .any(|item| item.id == id && settings.newtab_bg_image_path == item.path));
    settings.recent_wallpapers.retain(|item| item.id != id);
    remove_recent_wallpaper_files(app_data_dir, id);
    let removed = settings.recent_wallpapers.len() < before;
    if was_active || settings.recent_wallpapers.is_empty() {
        remove_old_wallpaper_files(app_data_dir);
    }
    if was_active {
        settings.newtab_bg_preset = "default".to_string();
        settings.newtab_bg_image_path.clear();
    }
    removed || was_active
}

pub fn prune_and_migrate_recent_wallpapers(
    app_data_dir: &std::path::Path,
    settings: &mut BrowserSettings,
) -> bool {
    let mut changed = false;
    let prev_len = settings.recent_wallpapers.len();
    settings.recent_wallpapers.retain(|item| {
        is_safe_recent_wallpaper_id(&item.id)
            && recent_wallpaper_path(app_data_dir, &item.id)
                .map(|p| p.exists())
                .unwrap_or(false)
    });
    if settings.recent_wallpapers.len() != prev_len {
        changed = true;
    }
    if settings.recent_wallpapers.is_empty() {
        let legacy = app_data_dir.join("newtab-wallpaper.jpg");
        if legacy.exists() {
            if let Ok(bytes) = fs::read(&legacy) {
                if let Ok((entry, list)) = save_recent_wallpaper_bytes(&bytes, app_data_dir, &[]) {
                    settings.recent_wallpapers = list;
                    if settings.newtab_bg_preset == "image" {
                        settings.newtab_bg_image_path = entry.path;
                    }
                    changed = true;
                }
            }
        }
    }
    changed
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
