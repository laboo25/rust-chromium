use serde::{Deserialize, Serialize};
use std::any::Any;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::modules::autofill_store::{
    AutofillStoreModule, UpsertAddressInput, UpsertCardInput, UpsertNoteInput,
};
use crate::modules::bookmark_store::BookmarkStoreModule;
use crate::modules::download_engine::{network_snapshot, notify_download_queue};
use crate::modules::download_store::{format_bytes, format_eta, format_speed, DownloadStoreModule};
use crate::modules::extension_host::{
    build_extension_polyfill_js, replace_msg_tokens, BackgroundSpec, ExtensionHostModule,
    ExtensionPolyfillContext, UserScriptRecord,
};
use crate::modules::favicon_cache::{percent_encode_component, resolve_site_icon_for_shortcut};
use crate::modules::history_store::{matches_history_filter, HistoryStoreModule};
use crate::modules::password_store::{
    generate_password, generate_totp_now, GeneratorOptions, PasswordStoreModule,
    UpsertPasswordInput, VaultSettings,
};
use crate::modules::settings_store::{
    activate_recent_wallpaper, active_recent_wallpaper_id, builtin_wallpaper_bytes,
    builtin_wallpaper_thumb_bytes, default_browser_shortcuts, detect_system_dark_mode,
    effective_download_dir, is_builtin_wallpaper_preset, is_valid_bg_preset,
    prune_and_migrate_recent_wallpapers, recent_wallpaper_path, recent_wallpaper_thumb_path,
    remove_old_wallpaper_files, remove_recent_wallpaper, reset_appearance_defaults,
    resolve_effective_dark_mode, save_recent_wallpaper_bytes, BrowserSettings,
    SettingsStoreModule, MAX_NEWTAB_SHORTCUTS, WALLPAPER_MAX_RECENT,
};
use crate::modules::tab_manager::{
    derive_tab_title, normalize_omnibox_input_with_engine, TabManagerModule,
};
use crate::registry::{
    internal_url, is_internal_url, normalize_site_host, APP_DISPLAY_NAME, APP_NAME, APP_VERSION,
    BrowserModule, INTERNAL_SCHEME, ModuleDescriptor, ModulePhase, ModuleRegistry,
};

const HISTORY_HTML_TEMPLATE: &str = include_str!("../../assets/webui/history.html");
const PASSWORDS_HTML_TEMPLATE: &str = include_str!("../../assets/webui/passwords.html");
const AUTOFILL_HTML_TEMPLATE: &str = include_str!("../../assets/webui/autofill.html");
const SITE_DATA_HTML_TEMPLATE: &str = include_str!("../../assets/webui/site-data.html");
const SETTINGS_HTML_TEMPLATE: &str = include_str!("../../assets/webui/settings.html");
const START_HTML_TEMPLATE: &str = include_str!("../../assets/webui/start.html");
const DOWNLOADS_HTML_TEMPLATE: &str = include_str!("../../assets/webui/downloads.html");
const TASKS_HTML_TEMPLATE: &str = include_str!("../../assets/webui/tasks.html");
const GLOBAL_WEBUI_CSS: &str = include_str!("../../assets/webui/theme.css");

pub type WebUiReply<T> = Arc<(Mutex<Option<T>>, Condvar)>;

pub fn send_webui_reply<T>(slot: &WebUiReply<T>, value: T) {
    if let Ok(mut guard) = slot.0.lock() {
        *guard = Some(value);
        slot.1.notify_one();
    }
}

fn wait_webui_reply<T>(slot: &WebUiReply<T>, timeout: Duration) -> Option<T> {
    let guard = slot.0.lock().ok()?;
    let (mut guard, _) = slot.1.wait_timeout_while(guard, timeout, |v| v.is_none()).ok()?;
    guard.take()
}

#[derive(Debug, Clone)]
pub enum WebUiAction {
    OpenUrl { url: String, new_tab: bool },
    UiDirty { persist_session: bool },
    ResizeExtPopup { ext_id: String, width: f32, height: f32 },
    CloseExtPopup,
    ExtPermissionsChanged { ext_id: String, added: bool },
    ExtTabsAction { ext_id: String, op: String, active: bool },
    ExtScripting {
        ext_id: String,
        op: String,
        code: Option<String>,
        files: Vec<String>,
        css: Option<String>,
        all_frames: bool,
    },
    ExtBadgeChanged { ext_id: String },
    OpenExtSidePanel { ext_id: String, path: String },
    CloseExtSidePanel,
    DnrRulesUpdated,
    UserScriptsUpdated,
    ExtCommandTriggered { ext_id: String, command: String },
    ClearSiteData {
        hosts: Vec<String>,
        clear_cookies: bool,
        clear_storage: bool,
        clear_history: bool,
        clear_permissions: bool,
        clear_protocols: bool,
        clear_downloads: bool,
        clear_passwords: bool,
        clear_bookmarks: bool,
        reply: WebUiReply<String>,
    },
    ClearCacheOnly {
        hosts: Vec<String>,
        reply: WebUiReply<String>,
    },
    ClearCookiesOnly {
        reply: WebUiReply<String>,
    },
    SettingsUpdated {
        dark_mode_changed: bool,
        privacy_changed: bool,
        engine_changed: bool,
        download_changed: bool,
    },
    ResetSitePermissions,
    ResetExternalProtocols,
    OpenClearBrowsingData,
    ClearBrowsingDataAll,
    FocusTabById { tab_id: String },
    CloseTabById { tab_id: String },
    PickDownloadDir {
        reply: WebUiReply<Option<String>>,
    },
    OpenDownloadsFolder,
    PickWallpaperImage {
        reply: WebUiReply<Result<String, String>>,
    },
    WallpaperChanged,
    StartManagedDownload {
        url: String,
        connections: u8,
    },
    PauseDownload {
        id: String,
    },
    ResumeDownload {
        id: String,
    },
    CancelDownload {
        id: String,
    },
    RetryDownload {
        id: String,
    },
    BoostDownload {
        id: String,
        connections: u8,
        reply: WebUiReply<Result<String, String>>,
    },
    RemoveDownload {
        id: String,
        delete_file: bool,
    },
    OpenDownloadFile {
        id: String,
    },
    RevealDownloadFile {
        id: String,
    },
    ImportBookmarks,
    ExportBookmarksHtml,
    ExportBookmarksJson,
    ExportHistoryJson,
    ExportHistoryCsv,
    ImportHistoryJson,
    ImportPasswordsCsv,
    ExportPasswordsCsv,
    CheckUpdates,
    DownloadUpdate,
    InstallUpdate,
    SaveBrowserShortcut {
        id: String,
        shortcut: String,
    },
    ResetBrowserShortcut {
        id: String,
    },
    SleepInactiveTabs,
    SavePagePdf,
    CaptureScreenshot,
    ToggleReaderMode,
    AddToReadingList,
    ToggleReadingListRead {
        id: String,
    },
    RemoveReadingListItem {
        id: String,
    },
    FillAddress {
        id: String,
    },
    FillCard {
        id: String,
    },
}

static UPDATER_SNAPSHOT: OnceLock<Mutex<serde_json::Value>> = OnceLock::new();

pub fn set_updater_snapshot_json(val: serde_json::Value) {
    let lock = UPDATER_SNAPSHOT.get_or_init(|| {
        Mutex::new(serde_json::json!({
            "phase": "idle",
            "currentVersion": APP_VERSION,
            "latestVersion": "",
            "releaseName": "",
            "releaseUrl": "",
            "assetName": "",
            "assetSize": 0,
            "downloadedBytes": 0,
            "progressPercent": 0,
            "message": "Ready to check for updates.",
            "sha256Verified": false,
            "downloadedPath": ""
        }))
    });
    if let Ok(mut guard) = lock.lock() {
        *guard = val;
    }
}

fn get_updater_snapshot_json() -> serde_json::Value {
    let lock = UPDATER_SNAPSHOT.get_or_init(|| {
        Mutex::new(serde_json::json!({
            "phase": "idle",
            "currentVersion": APP_VERSION,
            "latestVersion": "",
            "releaseName": "",
            "releaseUrl": "",
            "assetName": "",
            "assetSize": 0,
            "downloadedBytes": 0,
            "progressPercent": 0,
            "message": "Ready to check for updates.",
            "sha256Verified": false,
            "downloadedPath": ""
        }))
    });
    lock.lock()
        .map(|g| g.clone())
        .unwrap_or_else(|_| serde_json::json!({ "phase": "idle", "currentVersion": APP_VERSION }))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HistoryApiEntry {
    id: String,
    title: String,
    url: String,
    domain: String,
    time_label: String,
    visit_count: u32,
    visited_at_unix: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HistoryApiResponse {
    dark_mode: bool,
    total_count: usize,
    closed_tabs_count: usize,
    finished_downloads_count: usize,
    entries: Vec<HistoryApiEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoveHistoryReq {
    key: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClearHistoryReq {
    #[serde(default)]
    mode: String,
    #[serde(default)]
    range: String,
    #[serde(default)]
    filter: String,
    #[serde(default)]
    query: String,
    #[serde(default)]
    clear_history: bool,
    #[serde(default)]
    clear_closed_tabs: bool,
    #[serde(default)]
    clear_downloads: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ClearHistoryResp {
    removed_history: usize,
    cleared_closed_tabs: bool,
    cleared_downloads: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenUrlReq {
    url: String,
    #[serde(default)]
    new_tab: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExtResizeReq {
    #[serde(default)]
    ext_id: String,
    width: f32,
    height: f32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExtStorageUpdateReq {
    #[serde(default)]
    area: String,
    #[serde(default)]
    set: Option<serde_json::Map<String, serde_json::Value>>,
    #[serde(default)]
    remove: Option<Vec<String>>,
    #[serde(default)]
    clear: bool,
    #[serde(default)]
    broadcast: bool,
    #[serde(default)]
    from_client: String,
}

struct ExtBusEvent {
    seq: u64,
    from_client: String,
    to_client: String,
    kind: String,
    target: String,
    payload: serde_json::Value,
    created_ms: u64,
}

#[derive(Debug, Clone, Default)]
pub struct ExtActionState {
    pub badge_text: String,
    pub badge_color: String,
    pub badge_text_color: String,
    pub icon_data_url: String,
    pub title: String,
    pub popup: String,
}

#[derive(Debug, Clone)]
pub struct ExtContextMenuItem {
    pub ext_id: String,
    pub ext_name: String,
    pub id: String,
    pub title: String,
    pub item_type: String,
    pub contexts: Vec<String>,
    pub document_url_patterns: Vec<String>,
    pub target_url_patterns: Vec<String>,
    pub enabled: bool,
    pub checked: bool,
    pub parent_id: Option<String>,
    pub order: u64,
}

#[derive(Debug, Clone)]
pub struct ExtContextMenuMatch {
    pub ext_id: String,
    pub item_id: String,
    pub ext_name: String,
    pub title: String,
    pub item_type: String,
    pub checked: bool,
    pub enabled: bool,
}

#[derive(Debug, Clone)]
pub struct ContextMenuQuery<'a> {
    pub page_url: &'a str,
    pub link_url: &'a str,
    pub src_url: &'a str,
    pub selection_text: &'a str,
    pub is_editable: bool,
    pub is_image: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExtPermissionsReq {
    #[serde(default)]
    permissions: Vec<String>,
    #[serde(default)]
    origins: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExtTabsActionReq {
    #[serde(default)]
    op: String,
    #[serde(default = "default_true_bool")]
    active: bool,
}

fn default_true_bool() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExtScriptingReq {
    #[serde(default)]
    op: String,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    files: Vec<String>,
    #[serde(default)]
    css: Option<String>,
    #[serde(default)]
    all_frames: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExtActionUpdateReq {
    #[serde(default)]
    badge_text: Option<String>,
    #[serde(default)]
    badge_color: Option<String>,
    #[serde(default)]
    badge_text_color: Option<String>,
    #[serde(default)]
    icon_data_url: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    popup: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExtCtxMenuCreateReq {
    #[serde(default)]
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    r#type: String,
    #[serde(default)]
    contexts: Vec<String>,
    #[serde(default)]
    document_url_patterns: Vec<String>,
    #[serde(default)]
    target_url_patterns: Vec<String>,
    #[serde(default = "default_true_bool")]
    enabled: bool,
    #[serde(default)]
    checked: bool,
    #[serde(default)]
    parent_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExtCtxMenuUpdateReq {
    #[serde(default)]
    id: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    r#type: Option<String>,
    #[serde(default)]
    contexts: Option<Vec<String>>,
    #[serde(default)]
    document_url_patterns: Option<Vec<String>>,
    #[serde(default)]
    target_url_patterns: Option<Vec<String>>,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    checked: Option<bool>,
    #[serde(default)]
    parent_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExtCtxMenuRemoveReq {
    #[serde(default)]
    id: String,
}

fn url_matches_ext_pattern(pattern: &str, url: &str) -> bool {
    let p = pattern.trim();
    if p.is_empty() {
        return false;
    }
    if p == "<all_urls>" {
        return url.starts_with("http://")
            || url.starts_with("https://")
            || url.starts_with("file://")
            || url.starts_with("ftp://");
    }
    let Some((p_scheme, p_rest)) = p.split_once("://") else {
        return false;
    };
    let Some((u_scheme, u_rest)) = url.split_once("://") else {
        return false;
    };
    if p_scheme != "*" && !p_scheme.eq_ignore_ascii_case(u_scheme) {
        return false;
    }
    let (p_host, p_path) = match p_rest.find('/') {
        Some(idx) => (&p_rest[..idx], &p_rest[idx..]),
        None => (p_rest, "/*"),
    };
    let (u_host_port, u_path) = match u_rest.find('/') {
        Some(idx) => (&u_rest[..idx], &u_rest[idx..]),
        None => (u_rest, "/"),
    };
    let u_host = u_host_port.split(':').next().unwrap_or(u_host_port).to_ascii_lowercase();
    let p_host_low = p_host.split(':').next().unwrap_or(p_host).to_ascii_lowercase();
    let host_ok = if p_host_low == "*" || p_host_low.is_empty() {
        true
    } else if let Some(suffix) = p_host_low.strip_prefix("*.") {
        u_host == suffix || u_host.ends_with(&format!(".{}", suffix))
    } else {
        u_host == p_host_low
    };
    if !host_ok {
        return false;
    }
    wildcard_match_simple(p_path, u_path)
}

fn wildcard_match_simple(pattern: &str, text: &str) -> bool {
    if pattern == "*" || pattern == "/*" {
        return true;
    }
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return text == pattern;
    }
    let mut pos = 0usize;
    for (i, part) in parts.iter().enumerate() {
        if part.is_empty() {
            continue;
        }
        if i == 0 {
            if !text.starts_with(part) {
                return false;
            }
            pos = part.len();
        } else if i == parts.len() - 1 && !pattern.ends_with('*') {
            if !text[pos..].ends_with(part) {
                return false;
            }
            return true;
        } else if let Some(found) = text[pos..].find(part) {
            pos += found + part.len();
        } else {
            return false;
        }
    }
    true
}

fn is_url_pattern_string(s: &str) -> bool {
    let t = s.trim();
    t == "<all_urls>"
        || t.starts_with("http://")
        || t.starts_with("https://")
        || t.starts_with("*://")
        || t.starts_with("file://")
        || t.starts_with("ftp://")
        || t.starts_with("ws://")
        || t.starts_with("wss://")
}

struct ExtMessageHub {
    next_seq: u64,
    next_ctx_order: u64,
    by_ext: HashMap<String, VecDeque<ExtBusEvent>>,
    session_storage: HashMap<String, serde_json::Map<String, serde_json::Value>>,
    action_state: HashMap<String, ExtActionState>,
    context_menus: HashMap<String, Vec<ExtContextMenuItem>>,
}

impl ExtMessageHub {
    fn new() -> Self {
        Self {
            next_seq: 0,
            next_ctx_order: 0,
            by_ext: HashMap::new(),
            session_storage: HashMap::new(),
            action_state: HashMap::new(),
            context_menus: HashMap::new(),
        }
    }

    fn now_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }

    fn get_session(&self, ext_id: &str) -> serde_json::Value {
        let map = self
            .session_storage
            .get(ext_id)
            .cloned()
            .unwrap_or_default();
        serde_json::Value::Object(map)
    }

    fn update_session(
        &mut self,
        ext_id: &str,
        req: &ExtStorageUpdateReq,
    ) -> serde_json::Map<String, serde_json::Value> {
        let map = self
            .session_storage
            .entry(ext_id.to_string())
            .or_default();
        let mut changes = serde_json::Map::new();
        if req.clear {
            for (k, old_v) in map.iter() {
                let mut ch = serde_json::Map::new();
                ch.insert("oldValue".to_string(), old_v.clone());
                changes.insert(k.clone(), serde_json::Value::Object(ch));
            }
            map.clear();
        }
        if let Some(ref rem) = req.remove {
            for k in rem {
                if let Some(old_v) = map.remove(k) {
                    let mut ch = serde_json::Map::new();
                    ch.insert("oldValue".to_string(), old_v);
                    changes.insert(k.clone(), serde_json::Value::Object(ch));
                }
            }
        }
        if let Some(ref set_map) = req.set {
            for (k, v) in set_map {
                let old_opt = map.insert(k.clone(), v.clone());
                let mut ch = serde_json::Map::new();
                if let Some(old_v) = old_opt {
                    ch.insert("oldValue".to_string(), old_v);
                }
                ch.insert("newValue".to_string(), v.clone());
                changes.insert(k.clone(), serde_json::Value::Object(ch));
            }
        }
        changes
    }

    fn get_action_state(&self, ext_id: &str) -> ExtActionState {
        self.action_state.get(ext_id).cloned().unwrap_or_default()
    }

    fn upsert_context_menu(
        &mut self,
        ext_id: &str,
        ext_name: &str,
        req: &ExtCtxMenuCreateReq,
    ) {
        if req.id.is_empty() {
            return;
        }
        self.next_ctx_order = self.next_ctx_order.saturating_add(1);
        let order = self.next_ctx_order;
        let item_type = if req.r#type.is_empty() {
            "normal".to_string()
        } else {
            req.r#type.clone()
        };
        let contexts = if req.contexts.is_empty() {
            vec!["page".to_string()]
        } else {
            req.contexts.clone()
        };
        let list = self.context_menus.entry(ext_id.to_string()).or_default();
        if let Some(existing) = list.iter_mut().find(|it| it.id == req.id) {
            existing.ext_name = ext_name.to_string();
            existing.title = req.title.clone();
            existing.item_type = item_type;
            existing.contexts = contexts;
            existing.document_url_patterns = req.document_url_patterns.clone();
            existing.target_url_patterns = req.target_url_patterns.clone();
            existing.enabled = req.enabled;
            existing.checked = req.checked;
            existing.parent_id = req.parent_id.clone();
        } else {
            if list.len() >= 48 {
                list.remove(0);
            }
            list.push(ExtContextMenuItem {
                ext_id: ext_id.to_string(),
                ext_name: ext_name.to_string(),
                id: req.id.clone(),
                title: req.title.clone(),
                item_type,
                contexts,
                document_url_patterns: req.document_url_patterns.clone(),
                target_url_patterns: req.target_url_patterns.clone(),
                enabled: req.enabled,
                checked: req.checked,
                parent_id: req.parent_id.clone(),
                order,
            });
        }
    }

    fn update_context_menu(&mut self, ext_id: &str, req: &ExtCtxMenuUpdateReq) {
        let Some(list) = self.context_menus.get_mut(ext_id) else {
            return;
        };
        let Some(item) = list.iter_mut().find(|it| it.id == req.id) else {
            return;
        };
        if let Some(ref t) = req.title {
            item.title = t.clone();
        }
        if let Some(ref ty) = req.r#type {
            if !ty.is_empty() {
                item.item_type = ty.clone();
            }
        }
        if let Some(ref ctxs) = req.contexts {
            if !ctxs.is_empty() {
                item.contexts = ctxs.clone();
            }
        }
        if let Some(ref p) = req.document_url_patterns {
            item.document_url_patterns = p.clone();
        }
        if let Some(ref p) = req.target_url_patterns {
            item.target_url_patterns = p.clone();
        }
        if let Some(en) = req.enabled {
            item.enabled = en;
        }
        if let Some(ch) = req.checked {
            item.checked = ch;
        }
        if req.parent_id.is_some() {
            item.parent_id = req.parent_id.clone();
        }
    }

    fn remove_context_menu(&mut self, ext_id: &str, item_id: &str) {
        if let Some(list) = self.context_menus.get_mut(ext_id) {
            list.retain(|it| it.id != item_id && it.parent_id.as_deref() != Some(item_id));
        }
    }

    fn clear_context_menus(&mut self, ext_id: &str) {
        self.context_menus.remove(ext_id);
    }

    fn matching_context_menus(&self, q: &ContextMenuQuery<'_>) -> Vec<ExtContextMenuMatch> {
        let has_link = !q.link_url.trim().is_empty();
        let has_image = q.is_image && !q.src_url.trim().is_empty();
        let has_selection = !q.selection_text.trim().is_empty();
        let target_url = if has_image {
            q.src_url
        } else if has_link {
            q.link_url
        } else {
            ""
        };
        let sel_preview = {
            let collapsed = q.selection_text.split_whitespace().collect::<Vec<_>>().join(" ");
            if collapsed.chars().count() > 24 {
                format!("{}…", collapsed.chars().take(24).collect::<String>())
            } else {
                collapsed
            }
        };

        let mut items: Vec<&ExtContextMenuItem> = Vec::new();
        for list in self.context_menus.values() {
            for item in list {
                let ctx_ok = item.contexts.iter().any(|c| match c.as_str() {
                    "all" => true,
                    "page" | "frame" => true,
                    "link" => has_link,
                    "image" => has_image,
                    "selection" => has_selection,
                    "editable" => q.is_editable,
                    _ => false,
                });
                if !ctx_ok {
                    continue;
                }
                if !item.document_url_patterns.is_empty()
                    && !item
                        .document_url_patterns
                        .iter()
                        .any(|pat| url_matches_ext_pattern(pat, q.page_url))
                {
                    continue;
                }
                if !item.target_url_patterns.is_empty()
                    && (target_url.is_empty()
                        || !item
                            .target_url_patterns
                            .iter()
                            .any(|pat| url_matches_ext_pattern(pat, target_url)))
                {
                    continue;
                }
                items.push(item);
            }
        }
        items.sort_by_key(|it| it.order);
        items
            .into_iter()
            .take(16)
            .map(|it| {
                let display_title = if it.item_type == "separator" {
                    String::new()
                } else {
                    it.title.replace("%s", &sel_preview)
                };
                ExtContextMenuMatch {
                    ext_id: it.ext_id.clone(),
                    item_id: it.id.clone(),
                    ext_name: it.ext_name.clone(),
                    title: display_title,
                    item_type: it.item_type.clone(),
                    checked: it.checked,
                    enabled: it.enabled,
                }
            })
            .collect()
    }

    fn dispatch_context_menu_click(
        &mut self,
        ext_id: &str,
        item_id: &str,
        mut info: serde_json::Value,
        tab: serde_json::Value,
    ) {
        let mut checked_opt: Option<(bool, bool)> = None;
        let mut parent_for_radio: Option<Option<String>> = None;
        if let Some(list) = self.context_menus.get_mut(ext_id) {
            if let Some(it) = list.iter_mut().find(|x| x.id == item_id) {
                let was_checked = it.checked;
                if it.item_type == "checkbox" {
                    it.checked = !it.checked;
                    checked_opt = Some((it.checked, was_checked));
                } else if it.item_type == "radio" {
                    parent_for_radio = Some(it.parent_id.clone());
                    it.checked = true;
                    checked_opt = Some((true, was_checked));
                }
            }
            if let Some(parent_ref) = parent_for_radio {
                for other in list.iter_mut() {
                    if other.id != item_id
                        && other.item_type == "radio"
                        && other.parent_id == parent_ref
                    {
                        other.checked = false;
                    }
                }
            }
        }
        if let Some(obj) = info.as_object_mut() {
            obj.insert("menuItemId".to_string(), serde_json::json!(item_id));
            if let Some((checked, was_checked)) = checked_opt {
                obj.insert("checked".to_string(), serde_json::json!(checked));
                obj.insert("wasChecked".to_string(), serde_json::json!(was_checked));
            }
        }
        self.publish(
            ext_id,
            serde_json::json!({
                "kind": "context_menu_click",
                "menuItemId": item_id,
                "info": info,
                "tab": tab,
            }),
        );
    }

    fn publish(&mut self, ext_id: &str, payload: serde_json::Value) -> u64 {
        const MAX_EVENTS_PER_EXT: usize = 256;
        const EVENT_TTL_MS: u64 = 15_000;
        let now = Self::now_ms();
        self.next_seq = self.next_seq.saturating_add(1);
        let seq = self.next_seq;
        let from_client = payload
            .get("fromClient")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let to_client = payload
            .get("toClient")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let kind = payload
            .get("kind")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let target = payload
            .get("target")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let q = self.by_ext.entry(ext_id.to_string()).or_default();
        while let Some(front) = q.front() {
            if q.len() >= MAX_EVENTS_PER_EXT || now.saturating_sub(front.created_ms) > EVENT_TTL_MS {
                q.pop_front();
            } else {
                break;
            }
        }
        q.push_back(ExtBusEvent {
            seq,
            from_client,
            to_client,
            kind,
            target,
            payload,
            created_ms: now,
        });
        seq
    }

    fn poll(
        &mut self,
        ext_id: &str,
        client: &str,
        role: &str,
        since_seq: u64,
    ) -> (u64, Vec<serde_json::Value>) {
        const EVENT_TTL_MS: u64 = 15_000;
        let now = Self::now_ms();
        let latest = self.next_seq;
        let Some(q) = self.by_ext.get_mut(ext_id) else {
            return (latest, Vec::new());
        };
        while let Some(front) = q.front() {
            if now.saturating_sub(front.created_ms) > EVENT_TTL_MS {
                q.pop_front();
            } else {
                break;
            }
        }
        let mut out = Vec::new();
        for ev in q.iter() {
            if ev.seq <= since_seq {
                continue;
            }
            if !client.is_empty() && ev.from_client == client {
                continue;
            }
            if !ev.to_client.is_empty() && !client.is_empty() && ev.to_client != client {
                continue;
            }
            if (ev.kind == "msg" || ev.kind == "port_open") && !role.is_empty() {
                if ev.target == "bg" && role != "bg" {
                    continue;
                }
                if ev.target == "content" && role != "content" {
                    continue;
                }
            }
            out.push(ev.payload.clone());
        }
        (latest, out)
    }
}

fn build_live_active_tab_json(tm: &TabManagerModule) -> serde_json::Value {
    if let Some(tab) = tm.active_tab() {
        serde_json::json!({
            "id": 1,
            "windowId": 1,
            "index": 0,
            "active": true,
            "highlighted": true,
            "pinned": tab.is_pinned,
            "incognito": tab.is_incognito,
            "url": tab.url,
            "title": tab.title,
            "status": if tab.is_loading { "loading" } else { "complete" },
            "favIconUrl": ""
        })
    } else {
        serde_json::json!({
            "id": 1,
            "windowId": 1,
            "index": 0,
            "active": true,
            "highlighted": true,
            "pinned": false,
            "incognito": false,
            "url": "",
            "title": "",
            "status": "complete",
            "favIconUrl": ""
        })
    }
}

static WEBUI_BASE_URL: OnceLock<String> = OnceLock::new();

pub fn is_cef_webui_url(url: &str) -> bool {
    let settings_url = internal_url("settings");
    url == internal_url("history")
        || url == internal_url("passwords")
        || url == internal_url("autofill")
        || url == internal_url("site-data")
        || url == settings_url
        || url.starts_with(&format!("{}/", settings_url))
        || url == internal_url("start")
        || url == internal_url("customize")
        || url == internal_url("downloads")
        || url == internal_url("tasks")
}

pub fn resolve_cef_url_for_internal(url: &str) -> Option<String> {
    let base = WEBUI_BASE_URL.get()?;
    let settings_url = internal_url("settings");
    if url == internal_url("history") {
        Some(format!("{}/history", base))
    } else if url == internal_url("passwords") {
        Some(format!("{}/passwords", base))
    } else if url == internal_url("autofill") {
        Some(format!("{}/autofill", base))
    } else if url == internal_url("site-data") {
        Some(format!("{}/site-data", base))
    } else if url == settings_url {
        Some(format!("{}/settings", base))
    } else if let Some(sub) = url.strip_prefix(&format!("{}/", settings_url)) {
        let slug = sub.trim_matches('/').split('?').next().unwrap_or("");
        match slug {
            "appearance" | "search" | "privacy" | "downloads" | "about" => {
                Some(format!("{}/settings/{}", base, slug))
            }
            _ => Some(format!("{}/settings", base)),
        }
    } else if url == internal_url("start") {
        Some(format!("{}/start", base))
    } else if url == internal_url("customize") {
        Some(format!("{}/start?customize=1", base))
    } else if url == internal_url("downloads") {
        Some(format!("{}/downloads", base))
    } else if url == internal_url("tasks") {
        Some(format!("{}/tasks", base))
    } else {
        None
    }
}

pub fn resolve_cef_url_for_extension(ext_id: &str, rel_path: &str, is_popup: bool) -> Option<String> {
    let base = WEBUI_BASE_URL.get()?;
    let encoded_id = encode_path_segment(ext_id);
    let encoded_rel = rel_path
        .trim()
        .replace('\\', "/")
        .trim_start_matches("./")
        .trim_start_matches('/')
        .split('/')
        .filter(|seg| !seg.is_empty())
        .map(encode_path_segment)
        .collect::<Vec<_>>()
        .join("/");
    if encoded_rel.is_empty() {
        return None;
    }
    if is_popup {
        Some(format!("{}/ext/{}/{}?_kpopup=1", base, encoded_id, encoded_rel))
    } else {
        Some(format!("{}/ext/{}/{}", base, encoded_id, encoded_rel))
    }
}

pub fn is_extension_http_url(url: &str) -> bool {
    WEBUI_BASE_URL
        .get()
        .map(|base| url.starts_with(&format!("{}/ext/", base)))
        .unwrap_or(false)
}

pub fn is_webui_http_url(url: &str) -> bool {
    WEBUI_BASE_URL
        .get()
        .map(|base| url.starts_with(base.as_str()))
        .unwrap_or(false)
}

pub fn ext_bg_host_url() -> Option<String> {
    WEBUI_BASE_URL
        .get()
        .map(|base| format!("{}/ext-bg-host", base))
}

pub fn webui_base_url() -> Option<String> {
    WEBUI_BASE_URL.get().cloned()
}

pub struct WebUiServerModule {
    listener_addr: String,
    shutdown: Arc<AtomicBool>,
    actions: Arc<Mutex<Vec<WebUiAction>>>,
    ext_bus: Arc<Mutex<ExtMessageHub>>,
    hs: Arc<HistoryStoreModule>,
    ps: Arc<PasswordStoreModule>,
    af: Arc<AutofillStoreModule>,
    bs: Arc<BookmarkStoreModule>,
    tm: Arc<TabManagerModule>,
    ds: Arc<DownloadStoreModule>,
    ss: Arc<SettingsStoreModule>,
    eh: Arc<ExtensionHostModule>,
    ext_storage_dir: PathBuf,
    app_data_dir: PathBuf,
}

impl WebUiServerModule {
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        hs: Arc<HistoryStoreModule>,
        ps: Arc<PasswordStoreModule>,
        af: Arc<AutofillStoreModule>,
        bs: Arc<BookmarkStoreModule>,
        tm: Arc<TabManagerModule>,
        ds: Arc<DownloadStoreModule>,
        ss: Arc<SettingsStoreModule>,
        eh: Arc<ExtensionHostModule>,
        ext_storage_dir: PathBuf,
        app_data_dir: PathBuf,
    ) -> Result<Self, String> {
        let listener =
            TcpListener::bind("127.0.0.1:0").map_err(|e| format!("WebUI bind failed: {}", e))?;
        let addr = listener
            .local_addr()
            .map_err(|e| format!("WebUI addr failed: {}", e))?;
        let listener_addr = addr.to_string();
        let base_url = format!("http://{}", listener_addr);
        let _ = WEBUI_BASE_URL.set(base_url);
        let _ = fs::create_dir_all(&ext_storage_dir);
        let shutdown = Arc::new(AtomicBool::new(false));
        let actions = Arc::new(Mutex::new(Vec::new()));
        let storage_lock = Arc::new(Mutex::new(()));
        let ext_bus = Arc::new(Mutex::new(ExtMessageHub::new()));
        let csrf_token = Arc::new(uuid::Uuid::new_v4().as_simple().to_string());
        let wallpaper_epoch = Arc::new(AtomicU64::new(1));

        const WEBUI_WORKER_THREADS: usize = 6;
        let queue: Arc<(Mutex<VecDeque<TcpStream>>, Condvar)> =
            Arc::new((Mutex::new(VecDeque::new()), Condvar::new()));

        for idx in 0..WEBUI_WORKER_THREADS {
            let sd_w = shutdown.clone();
            let q_w = queue.clone();
            let act_w = actions.clone();
            let hs_w = hs.clone();
            let ps_w = ps.clone();
            let af_w = af.clone();
            let bs_w = bs.clone();
            let tm_w = tm.clone();
            let ds_w = ds.clone();
            let ss_w = ss.clone();
            let eh_w = eh.clone();
            let st_dir_w = ext_storage_dir.clone();
            let app_dir_w = app_data_dir.clone();
            let st_lock_w = storage_lock.clone();
            let bus_w = ext_bus.clone();
            let csrf_w = csrf_token.clone();
            let wp_epoch_w = wallpaper_epoch.clone();
            std::thread::Builder::new()
                .name(format!("aurora-webui-{}", idx))
                .spawn(move || loop {
                    let stream = {
                        let (lock, cvar) = &*q_w;
                        let Ok(mut pending) = lock.lock() else {
                            break;
                        };
                        while pending.is_empty() && !sd_w.load(Ordering::Relaxed) {
                            let Ok(guard) = cvar.wait(pending) else {
                                return;
                            };
                            pending = guard;
                        }
                        if sd_w.load(Ordering::Relaxed) && pending.is_empty() {
                            break;
                        }
                        pending.pop_front()
                    };
                    if let Some(stream) = stream {
                        handle_connection(
                            stream,
                            &act_w,
                            &hs_w,
                            &ps_w,
                            &af_w,
                            &bs_w,
                            &tm_w,
                            &ds_w,
                            &ss_w,
                            &eh_w,
                            &st_dir_w,
                            &app_dir_w,
                            &st_lock_w,
                            &bus_w,
                            &csrf_w,
                            &wp_epoch_w,
                        );
                    }
                })
                .map_err(|e| format!("WebUI worker spawn failed: {}", e))?;
        }

        let sd = shutdown.clone();
        let q_accept = queue.clone();
        std::thread::Builder::new()
            .name("aurora-webui".to_string())
            .spawn(move || {
                for stream_res in listener.incoming() {
                    if sd.load(Ordering::Relaxed) {
                        q_accept.1.notify_all();
                        break;
                    }
                    if let Ok(stream) = stream_res {
                        if let Ok(mut pending) = q_accept.0.lock() {
                            pending.push_back(stream);
                            q_accept.1.notify_one();
                        }
                    }
                }
                q_accept.1.notify_all();
            })
            .map_err(|e| format!("WebUI thread failed: {}", e))?;

        Ok(Self {
            listener_addr,
            shutdown,
            actions,
            ext_bus,
            hs,
            ps,
            af,
            bs,
            tm,
            ds,
            ss,
            eh,
            ext_storage_dir,
            app_data_dir,
        })
    }

    pub fn drain_actions(&self) -> Vec<WebUiAction> {
        self.actions
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default()
    }

    pub fn matching_context_menu_items(&self, q: &ContextMenuQuery<'_>) -> Vec<ExtContextMenuMatch> {
        self.ext_bus
            .lock()
            .map(|hub| hub.matching_context_menus(q))
            .unwrap_or_default()
    }

    pub fn dispatch_context_menu_click(
        &self,
        ext_id: &str,
        item_id: &str,
        info: serde_json::Value,
        tab: serde_json::Value,
    ) {
        if let Ok(mut hub) = self.ext_bus.lock() {
            hub.dispatch_context_menu_click(ext_id, item_id, info, tab);
        }
    }

    pub fn clear_extension_context_menus(&self, ext_id: &str) {
        if let Ok(mut hub) = self.ext_bus.lock() {
            hub.clear_context_menus(ext_id);
        }
    }

    pub fn extension_badge_state(&self, ext_id: &str) -> ExtActionState {
        self.ext_bus
            .lock()
            .map(|hub| hub.get_action_state(ext_id))
            .unwrap_or_default()
    }

    pub fn broadcast_all_tab_event(
        &self,
        event: &str,
        url: &str,
        title: &str,
        status: &str,
        incognito: bool,
    ) {
        let ext_ids: Vec<String> = self
            .eh
            .list_extensions()
            .into_iter()
            .filter(|e| e.enabled)
            .map(|e| e.id)
            .collect();
        if ext_ids.is_empty() {
            return;
        }
        let payload = serde_json::json!({
            "kind": "tab_event",
            "event": event,
            "changeInfo": { "status": status, "url": url, "title": title },
            "tab": {
                "id": 1,
                "index": 0,
                "windowId": 1,
                "active": true,
                "highlighted": true,
                "selected": true,
                "incognito": incognito,
                "status": status,
                "url": url,
                "title": title,
            }
        });
        if let Ok(mut hub) = self.ext_bus.lock() {
            for id in ext_ids {
                hub.publish(&id, payload.clone());
            }
        }
    }

    pub fn broadcast_ext_command_event(&self, ext_id: &str, command: &str, url: &str, title: &str) {
        let payload = serde_json::json!({
            "kind": "command_event",
            "command": command,
            "tab": {
                "id": 1,
                "index": 0,
                "windowId": 1,
                "active": true,
                "url": url,
                "title": title,
            }
        });
        if let Ok(mut hub) = self.ext_bus.lock() {
            hub.publish(ext_id, payload);
        }
    }

    pub fn broadcast_web_request_event(
        &self,
        url: &str,
        method: &str,
        resource_type: &str,
        initiator_host: &str,
        blocked: bool,
        phase: &str,
    ) {
        let ext_ids: Vec<String> = self
            .eh
            .list_extensions()
            .into_iter()
            .filter(|e| {
                e.enabled
                    && e.manifest
                        .permission_names()
                        .iter()
                        .any(|p| p == "webRequest" || p == "webRequestBlocking")
            })
            .map(|e| e.id)
            .collect();
        if ext_ids.is_empty() {
            return;
        }
        let payload = serde_json::json!({
            "kind": "web_request_event",
            "phase": phase,
            "details": {
                "url": url,
                "method": method,
                "type": resource_type,
                "initiator": initiator_host,
                "tabId": 1,
                "frameId": 0,
                "blocked": blocked,
                "timeStamp": ExtMessageHub::now_ms(),
            }
        });
        if let Ok(mut hub) = self.ext_bus.lock() {
            for id in ext_ids {
                hub.publish(&id, payload.clone());
            }
        }
    }
}

impl BrowserModule for WebUiServerModule {
    fn descriptor(&self) -> ModuleDescriptor {
        ModuleDescriptor {
            id: "browser.webui_server",
            name: "Hybrid Local WebUI & Extension Server",
            version: APP_VERSION,
            dependencies: &[
                "browser.history_store",
                "browser.password_store",
                "browser.bookmark_store",
                "browser.tab_manager",
                "browser.download_store",
                "browser.settings_store",
                "chromium.extension_host",
            ],
            phase: ModulePhase::Initialized,
        }
    }

    fn on_init(&self, _registry: &ModuleRegistry) -> Result<(), String> {
        Ok(())
    }

    fn on_shutdown(&self) -> Result<(), String> {
        self.shutdown.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(&self.listener_addr);
        let _ = (
            &self.hs,
            &self.bs,
            &self.tm,
            &self.ds,
            &self.ss,
            &self.eh,
            &self.ext_storage_dir,
            &self.app_data_dir,
        );
        Ok(())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_connection(
    mut stream: TcpStream,
    actions: &Mutex<Vec<WebUiAction>>,
    hs: &HistoryStoreModule,
    ps: &PasswordStoreModule,
    af: &AutofillStoreModule,
    bs: &BookmarkStoreModule,
    tm: &TabManagerModule,
    ds: &DownloadStoreModule,
    ss: &SettingsStoreModule,
    eh: &ExtensionHostModule,
    ext_storage_dir: &Path,
    app_data_dir: &Path,
    storage_lock: &Mutex<()>,
    ext_bus: &Mutex<ExtMessageHub>,
    csrf_token: &str,
    wallpaper_epoch: &AtomicU64,
) {
    let mut buf = [0u8; 8192];
    let n = match stream.read(&mut buf) {
        Ok(n) if n > 0 => n,
        _ => return,
    };
    let mut raw = buf[..n].to_vec();
    let header_end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|p| p + 4)
        .unwrap_or(raw.len());
    let header_str = String::from_utf8_lossy(&raw[..header_end]).to_string();
    let content_len: usize = header_str
        .lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            if k.eq_ignore_ascii_case("content-length") {
                v.trim().parse::<usize>().ok()
            } else {
                None
            }
        })
        .unwrap_or(0)
        .min(8 * 1024 * 1024);
    while raw.len() < header_end + content_len {
        let mut extra = [0u8; 4096];
        match stream.read(&mut extra) {
            Ok(0) | Err(_) => break,
            Ok(m) => raw.extend_from_slice(&extra[..m]),
        }
    }
    let body = &raw[header_end..raw.len().min(header_end + content_len)];
    let first_line = header_str.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let target = parts.next().unwrap_or("/");
    let (path, query_str) = target.split_once('?').unwrap_or((target, ""));

    // Handle CORS preflight cleanly for extension fetch/POST requests
    if method == "OPTIONS" {
        write_response(&mut stream, "204 No Content", "text/plain", b"");
        return;
    }

    // Serve unpacked extension files over http://127.0.0.1:<port>/ext/<ext_id>/<rel_path>
    if method == "GET" {
        if path == "/ext-bg-host" {
            let html = build_ext_bg_host_html(eh);
            write_response(&mut stream, "200 OK", "text/html; charset=utf-8", html.as_bytes());
            return;
        }
        if let Some(raw_ext_id) = path.strip_prefix("/ext-bg/") {
            let ext_id = url_decode(raw_ext_id.trim_end_matches('/'));
            if let Some(html) = build_ext_bg_page_html(eh, tm, ss, ext_bus, ext_storage_dir, storage_lock, &ext_id) {
                write_response(&mut stream, "200 OK", "text/html; charset=utf-8", html.as_bytes());
                return;
            }
            write_response(&mut stream, "404 Not Found", "text/plain", b"No background worker for extension");
            return;
        }
        if path == "/api/ext/active-tab" {
            let json = serde_json::to_vec(&build_live_active_tab_json(tm))
                .unwrap_or_else(|_| br#"{}"#.to_vec());
            write_response(&mut stream, "200 OK", "application/json", &json);
            return;
        }
        if path == "/api/ext/bg-status" {
            let entries: Vec<serde_json::Value> = eh
                .list_background_extensions()
                .into_iter()
                .map(|(id, name, spec)| {
                    let (kind, entry) = match spec {
                        BackgroundSpec::ServiceWorker { path, is_module } => {
                            (if is_module { "module_sw" } else { "service_worker" }, path)
                        }
                        BackgroundSpec::Scripts { paths } => ("mv2_scripts", paths.join(",")),
                    };
                    serde_json::json!({ "id": id, "name": name, "kind": kind, "entry": entry })
                })
                .collect();
            let json = serde_json::to_vec(&entries).unwrap_or_else(|_| b"[]".to_vec());
            write_response(&mut stream, "200 OK", "application/json", &json);
            return;
        }
        if let Some(rest) = path.strip_prefix("/ext/") {
            if let Some((raw_ext_id, raw_rel)) = rest.split_once('/') {
                let ext_id = url_decode(raw_ext_id);
                let rel_path = url_decode(raw_rel);
                if serve_extension_file(
                    &mut stream,
                    eh,
                    tm,
                    ss,
                    ext_bus,
                    ext_storage_dir,
                    storage_lock,
                    &ext_id,
                    &rel_path,
                    query_str,
                ) {
                    return;
                }
            }
            write_response(&mut stream, "404 Not Found", "text/plain", b"Extension asset not found");
            return;
        }
    }

    // Persistent per-extension chrome.storage API (GET & POST: local, sync, session)
    if method == "GET" && path.starts_with("/api/ext/") && path.ends_with("/storage") {
        let mid = path
            .trim_start_matches("/api/ext/")
            .trim_end_matches("/storage");
        let ext_id = url_decode(mid);
        let (local, sync) = read_ext_storage_file(ext_storage_dir, storage_lock, &ext_id);
        let session = ext_bus
            .lock()
            .map(|hub| hub.get_session(&ext_id))
            .unwrap_or_else(|_| serde_json::Value::Object(serde_json::Map::new()));
        let json = serde_json::to_vec(&serde_json::json!({ "local": local, "sync": sync, "session": session }))
            .unwrap_or_else(|_| br#"{"local":{},"sync":{},"session":{}}"#.to_vec());
        write_response(&mut stream, "200 OK", "application/json", &json);
        return;
    }
    if method == "POST" && path.starts_with("/api/ext/") && path.ends_with("/storage") {
        let mid = path
            .trim_start_matches("/api/ext/")
            .trim_end_matches("/storage");
        let ext_id = url_decode(mid);
        if let Ok(req) = serde_json::from_slice::<ExtStorageUpdateReq>(body) {
            let change_opt = if req.area == "session" {
                ext_bus.lock().ok().map(|mut hub| ("session", hub.update_session(&ext_id, &req)))
            } else {
                update_ext_storage_file(ext_storage_dir, storage_lock, &ext_id, &req)
            };
            if let Some((area_key, changes)) = change_opt {
                if !changes.is_empty() {
                    if let Ok(mut hub) = ext_bus.lock() {
                        hub.publish(
                            &ext_id,
                            serde_json::json!({
                                "kind": "storage_change",
                                "area": area_key,
                                "changes": changes,
                                "fromClient": req.from_client,
                            }),
                        );
                    }
                }
            }
        }
        write_response(&mut stream, "200 OK", "application/json", br#"{"ok":true}"#);
        return;
    }

    // Extension optional permissions persistence (GET, request, remove)
    if method == "GET" && path.starts_with("/api/ext/") && path.ends_with("/permissions") {
        let mid = path
            .trim_start_matches("/api/ext/")
            .trim_end_matches("/permissions");
        let ext_id = url_decode(mid);
        let prefs = ss.get().extension_prefs.get(&ext_id).cloned().unwrap_or_default();
        let json = serde_json::to_vec(&serde_json::json!({
            "permissions": prefs.granted_permissions,
            "origins": prefs.granted_origins,
        }))
        .unwrap_or_else(|_| br#"{"permissions":[],"origins":[]}"#.to_vec());
        write_response(&mut stream, "200 OK", "application/json", &json);
        return;
    }
    if method == "POST"
        && path.starts_with("/api/ext/")
        && (path.ends_with("/permissions/request") || path.ends_with("/permissions/remove"))
    {
        let is_request = path.ends_with("/permissions/request");
        let suffix = if is_request {
            "/permissions/request"
        } else {
            "/permissions/remove"
        };
        let mid = path
            .trim_start_matches("/api/ext/")
            .trim_end_matches(suffix);
        let ext_id = url_decode(mid);
        if let Ok(req) = serde_json::from_slice::<ExtPermissionsReq>(body) {
            let mut add_perms = Vec::new();
            let mut add_origins = req.origins.clone();
            for p in &req.permissions {
                if is_url_pattern_string(p) {
                    add_origins.push(p.clone());
                } else {
                    add_perms.push(p.clone());
                }
            }
            let (final_perms, final_origins) = {
                let mut out_p = Vec::new();
                let mut out_o = Vec::new();
                ss.update(|s| {
                    let entry = s.extension_prefs.entry(ext_id.clone()).or_default();
                    if is_request {
                        for p in &add_perms {
                            if !entry.granted_permissions.iter().any(|x| x == p) {
                                entry.granted_permissions.push(p.clone());
                            }
                        }
                        for o in &add_origins {
                            let ot = o.trim();
                            if !ot.is_empty()
                                && !entry
                                    .granted_origins
                                    .iter()
                                    .any(|x| x.trim().eq_ignore_ascii_case(ot))
                            {
                                entry.granted_origins.push(ot.to_string());
                            }
                        }
                        if !add_origins.is_empty() {
                            entry.site_access = "On all sites".to_string();
                        }
                    } else {
                        let norm_key = |raw: &str| -> String {
                            let s = raw.trim().to_ascii_lowercase();
                            if s == "<all_urls>" || s == "*" {
                                return "<all_urls>".to_string();
                            }
                            if let Some(scheme_end) = s.find("://") {
                                let after = &s[scheme_end + 3..];
                                if !after.contains('/') {
                                    return format!("{}/*", s);
                                }
                                if after.find('/') == Some(after.len() - 1) {
                                    return format!("{}*", s);
                                }
                            }
                            s
                        };
                        entry
                            .granted_permissions
                            .retain(|x| !add_perms.iter().any(|r| r == x));
                        entry.granted_origins.retain(|x| {
                            let xk = norm_key(x);
                            !add_origins.iter().any(|r| {
                                x.trim().eq_ignore_ascii_case(r.trim()) || xk == norm_key(r)
                            })
                        });
                    }
                    out_p = entry.granted_permissions.clone();
                    out_o = entry.granted_origins.clone();
                });
                (out_p, out_o)
            };
            if let Ok(mut hub) = ext_bus.lock() {
                hub.publish(
                    &ext_id,
                    serde_json::json!({
                        "kind": "permissions_change",
                        "action": if is_request { "add" } else { "remove" },
                        "added": is_request,
                        "permissions": add_perms,
                        "origins": add_origins,
                    }),
                );
            }
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::ExtPermissionsChanged {
                    ext_id: ext_id.clone(),
                    added: is_request,
                });
            }
            let json = serde_json::to_vec(&serde_json::json!({
                "ok": true,
                "granted": is_request,
                "removed": !is_request,
                "permissions": final_perms,
                "origins": final_origins,
            }))
            .unwrap_or_else(|_| br#"{"ok":true}"#.to_vec());
            write_response(&mut stream, "200 OK", "application/json", &json);
            return;
        }
        write_response(&mut stream, "400 Bad Request", "application/json", br#"{"ok":false}"#);
        return;
    }

    // Live extension read APIs backed by real Aurora stores (bookmarks, history, downloads, management)
    if method == "GET" && path.starts_with("/api/ext/") {
        let query_param = |key: &str| -> String {
            query_str
                .split('&')
                .find_map(|pair| {
                    let (k, v) = pair.split_once('=')?;
                    if k == key {
                        Some(url_decode(v))
                    } else {
                        None
                    }
                })
                .unwrap_or_default()
        };
        if path.ends_with("/bookmarks") {
            let q = query_param("q").trim().to_ascii_lowercase();
            let list: Vec<serde_json::Value> = bs
                .list()
                .into_iter()
                .enumerate()
                .filter(|(_, b)| {
                    q.is_empty()
                        || b.title.to_ascii_lowercase().contains(&q)
                        || b.url.to_ascii_lowercase().contains(&q)
                })
                .take(200)
                .map(|(idx, b)| {
                    serde_json::json!({
                        "id": format!("bm_{}", idx + 1),
                        "parentId": "1",
                        "index": idx,
                        "title": b.title,
                        "url": b.url,
                        "dateAdded": b.created_at_unix.saturating_mul(1000),
                    })
                })
                .collect();
            let body_json = if q.is_empty() {
                serde_json::json!([{
                    "id": "0",
                    "title": "",
                    "children": [{
                        "id": "1",
                        "parentId": "0",
                        "index": 0,
                        "title": "Bookmarks Bar",
                        "children": list,
                    }]
                }])
            } else {
                serde_json::Value::Array(list)
            };
            let json = serde_json::to_vec(&body_json).unwrap_or_else(|_| b"[]".to_vec());
            write_response(&mut stream, "200 OK", "application/json", &json);
            return;
        }
        if path.ends_with("/history") {
            let q = query_param("q").trim().to_ascii_lowercase();
            let max_items = query_param("max")
                .parse::<usize>()
                .unwrap_or(50)
                .clamp(1, 200);
            let list: Vec<serde_json::Value> = hs
                .list()
                .into_iter()
                .filter(|h| {
                    q.is_empty()
                        || h.title.to_ascii_lowercase().contains(&q)
                        || h.url.to_ascii_lowercase().contains(&q)
                })
                .take(max_items)
                .map(|h| {
                    serde_json::json!({
                        "id": h.id,
                        "url": h.url,
                        "title": h.title,
                        "lastVisitTime": h.visited_at_unix.saturating_mul(1000),
                        "visitCount": h.visit_count,
                    })
                })
                .collect();
            let json = serde_json::to_vec(&list).unwrap_or_else(|_| b"[]".to_vec());
            write_response(&mut stream, "200 OK", "application/json", &json);
            return;
        }
        if path.ends_with("/downloads") {
            let q = query_param("q").trim().to_ascii_lowercase();
            let list: Vec<serde_json::Value> = ds
                .list()
                .into_iter()
                .filter(|d| {
                    q.is_empty()
                        || d.filename.to_ascii_lowercase().contains(&q)
                        || d.url.to_ascii_lowercase().contains(&q)
                })
                .take(100)
                .map(|d| {
                    let state = match d.status.as_str() {
                        "completed" => "complete",
                        "canceled" | "interrupted" => "interrupted",
                        _ => "in_progress",
                    };
                    serde_json::json!({
                        "id": d.cef_id.unwrap_or(1),
                        "url": d.url,
                        "filename": d.save_path,
                        "mime": d.mime_type,
                        "state": state,
                        "bytesReceived": d.received_bytes.max(0),
                        "totalBytes": d.total_bytes,
                        "exists": state == "complete",
                    })
                })
                .collect();
            let json = serde_json::to_vec(&list).unwrap_or_else(|_| b"[]".to_vec());
            write_response(&mut stream, "200 OK", "application/json", &json);
            return;
        }
        if path.ends_with("/management") {
            let list: Vec<serde_json::Value> = eh
                .list_extensions()
                .into_iter()
                .map(|e| {
                    serde_json::json!({
                        "id": e.id,
                        "name": e.manifest.name,
                        "version": e.manifest.version,
                        "description": e.manifest.description.clone().unwrap_or_default(),
                        "enabled": e.enabled,
                        "installType": if e.from_store { "normal" } else { "development" },
                        "type": "extension",
                        "permissions": e.manifest.permission_names(),
                        "hostPermissions": e.manifest.host_permissions.clone().unwrap_or_default(),
                    })
                })
                .collect();
            let json = serde_json::to_vec(&list).unwrap_or_else(|_| b"[]".to_vec());
            write_response(&mut stream, "200 OK", "application/json", &json);
            return;
        }
    }

    // Extension tabs actions (create / reload / remove)
    if method == "POST" && path.starts_with("/api/ext/") && path.ends_with("/tabs-action") {
        let mid = path
            .trim_start_matches("/api/ext/")
            .trim_end_matches("/tabs-action");
        let ext_id = url_decode(mid);
        if let Ok(req) = serde_json::from_slice::<ExtTabsActionReq>(body) {
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::ExtTabsAction {
                    ext_id,
                    op: req.op,
                    active: req.active,
                });
            }
        }
        write_response(&mut stream, "200 OK", "application/json", br#"{"ok":true}"#);
        return;
    }

    // Extension chrome.scripting / tabs.executeScript / insertCSS / removeCSS
    if method == "POST" && path.starts_with("/api/ext/") && path.ends_with("/scripting") {
        let mid = path
            .trim_start_matches("/api/ext/")
            .trim_end_matches("/scripting");
        let ext_id = url_decode(mid);
        if let Ok(req) = serde_json::from_slice::<ExtScriptingReq>(body) {
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::ExtScripting {
                    ext_id,
                    op: req.op,
                    code: req.code,
                    files: req.files,
                    css: req.css,
                    all_frames: req.all_frames,
                });
            }
        }
        write_response(&mut stream, "200 OK", "application/json", br#"{"ok":true}"#);
        return;
    }

    // Extension chrome.action / browserAction badge/title/popup state
    if method == "GET" && path.starts_with("/api/ext/") && path.ends_with("/action") {
        let mid = path
            .trim_start_matches("/api/ext/")
            .trim_end_matches("/action");
        let ext_id = url_decode(mid);
        let st = ext_bus
            .lock()
            .map(|hub| hub.get_action_state(&ext_id))
            .unwrap_or_default();
        let json = serde_json::to_vec(&serde_json::json!({
            "badgeText": st.badge_text,
            "badgeColor": st.badge_color,
            "badgeTextColor": st.badge_text_color,
            "iconDataUrl": st.icon_data_url,
            "title": st.title,
            "popup": st.popup,
        }))
        .unwrap_or_else(|_| br#"{}"#.to_vec());
        write_response(&mut stream, "200 OK", "application/json", &json);
        return;
    }
    if method == "POST" && path.starts_with("/api/ext/") && path.ends_with("/action") {
        let mid = path
            .trim_start_matches("/api/ext/")
            .trim_end_matches("/action");
        let ext_id = url_decode(mid);
        if let Ok(req) = serde_json::from_slice::<ExtActionUpdateReq>(body) {
            if let Ok(mut hub) = ext_bus.lock() {
                let st = hub.action_state.entry(ext_id.clone()).or_default();
                if let Some(bt) = req.badge_text {
                    st.badge_text = bt;
                }
                if let Some(bc) = req.badge_color {
                    st.badge_color = bc;
                }
                if let Some(btc) = req.badge_text_color {
                    st.badge_text_color = btc;
                }
                if let Some(icon_url) = req.icon_data_url {
                    if icon_url.starts_with("data:image/") && icon_url.len() <= 262_144 {
                        st.icon_data_url = icon_url;
                    }
                }
                if let Some(t) = req.title {
                    st.title = t;
                }
                if let Some(p) = req.popup {
                    st.popup = p;
                }
            }
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::ExtBadgeChanged { ext_id });
            }
        }
        write_response(&mut stream, "200 OK", "application/json", br#"{"ok":true}"#);
        return;
    }

    // Extension chrome.commands.getAll
    if method == "GET" && path.starts_with("/api/ext/") && path.ends_with("/commands") {
        let mid = path
            .trim_start_matches("/api/ext/")
            .trim_end_matches("/commands");
        let ext_id = url_decode(mid);
        let mut items = Vec::new();
        if let Some(ext) = eh.get_extension(&ext_id) {
            for (name, desc, default_key) in ext.manifest.commands_list() {
                let active_key = ss
                    .ext_command_shortcut(&ext_id, &name)
                    .unwrap_or(default_key);
                items.push(serde_json::json!({
                    "name": name,
                    "description": desc,
                    "shortcut": active_key,
                }));
            }
        }
        let json = serde_json::to_vec(&items).unwrap_or_else(|_| br#"[]"#.to_vec());
        write_response(&mut stream, "200 OK", "application/json", &json);
        return;
    }

    // Extension chrome.declarativeNetRequest endpoints
    if method == "GET" && path.starts_with("/api/ext/") && path.ends_with("/dnr") {
        let mid = path
            .trim_start_matches("/api/ext/")
            .trim_end_matches("/dnr");
        let ext_id = url_decode(mid);
        let scope = query_param(query_str, "scope").unwrap_or_default();
        let json = match scope.as_str() {
            "rulesets" => serde_json::to_vec(&eh.get_dnr_enabled_rulesets(&ext_id)),
            "session" => serde_json::to_vec(&eh.get_dnr_session_rules(&ext_id)),
            _ => serde_json::to_vec(&eh.get_dnr_dynamic_rules(&ext_id)),
        }
        .unwrap_or_else(|_| br#"[]"#.to_vec());
        write_response(&mut stream, "200 OK", "application/json", &json);
        return;
    }
    if method == "POST" && path.starts_with("/api/ext/") && path.ends_with("/dnr") {
        let mid = path
            .trim_start_matches("/api/ext/")
            .trim_end_matches("/dnr");
        let ext_id = url_decode(mid);
        if let Ok(val) = serde_json::from_slice::<serde_json::Value>(body) {
            let op = val.get("op").and_then(|v| v.as_str()).unwrap_or("");
            match op {
                "updateEnabledRulesets" => {
                    let disable: Vec<String> = val
                        .get("disableRulesetIds")
                        .and_then(|v| v.as_array())
                        .map(|a| {
                            a.iter()
                                .filter_map(|x| x.as_str().map(String::from))
                                .collect()
                        })
                        .unwrap_or_default();
                    let enable: Vec<String> = val
                        .get("enableRulesetIds")
                        .and_then(|v| v.as_array())
                        .map(|a| {
                            a.iter()
                                .filter_map(|x| x.as_str().map(String::from))
                                .collect()
                        })
                        .unwrap_or_default();
                    eh.update_dnr_enabled_rulesets(&ext_id, &disable, &enable);
                }
                "updateSessionRules" => {
                    let rem: Vec<i64> = val
                        .get("removeRuleIds")
                        .and_then(|v| v.as_array())
                        .map(|a| a.iter().filter_map(|x| x.as_i64()).collect())
                        .unwrap_or_default();
                    let add: Vec<serde_json::Value> = val
                        .get("addRules")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    eh.update_dnr_session_rules(&ext_id, &rem, add);
                }
                _ => {
                    let rem: Vec<i64> = val
                        .get("removeRuleIds")
                        .and_then(|v| v.as_array())
                        .map(|a| a.iter().filter_map(|x| x.as_i64()).collect())
                        .unwrap_or_default();
                    let add: Vec<serde_json::Value> = val
                        .get("addRules")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    eh.update_dnr_dynamic_rules(&ext_id, &rem, add);
                }
            }
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::DnrRulesUpdated);
            }
        }
        write_response(&mut stream, "200 OK", "application/json", br#"{"ok":true}"#);
        return;
    }

    // Extension chrome.userScripts endpoints (gated by ExtensionPermissionPrefs::allow_user_scripts)
    if method == "GET" && path.starts_with("/api/ext/") && path.ends_with("/user-scripts") {
        let mid = path
            .trim_start_matches("/api/ext/")
            .trim_end_matches("/user-scripts");
        let ext_id = url_decode(mid);
        if !ss.ext_prefs(&ext_id).allow_user_scripts {
            write_response(&mut stream, "200 OK", "application/json", br#"[]"#);
            return;
        }
        let scripts = eh.get_user_scripts(&ext_id);
        let json = serde_json::to_vec(&scripts).unwrap_or_else(|_| br#"[]"#.to_vec());
        write_response(&mut stream, "200 OK", "application/json", &json);
        return;
    }
    if method == "POST" && path.starts_with("/api/ext/") && path.ends_with("/user-scripts") {
        let mid = path
            .trim_start_matches("/api/ext/")
            .trim_end_matches("/user-scripts");
        let ext_id = url_decode(mid);
        if !ss.ext_prefs(&ext_id).allow_user_scripts {
            write_response(
                &mut stream,
                "403 Forbidden",
                "application/json",
                br#"{"error":"Allow User Scripts is disabled for this extension"}"#,
            );
            return;
        }
        if let Ok(val) = serde_json::from_slice::<serde_json::Value>(body) {
            let op = val.get("op").and_then(|v| v.as_str()).unwrap_or("register");
            if op == "unregister" {
                let ids: Option<Vec<String>> = val.get("ids").and_then(|v| v.as_array()).map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                });
                eh.unregister_user_scripts(&ext_id, ids.as_deref());
            } else {
                let mut recs = Vec::new();
                if let Some(arr) = val.get("scripts").and_then(|v| v.as_array()) {
                    for item in arr {
                        let id = item
                            .get("id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        if id.is_empty() {
                            continue;
                        }
                        let matches: Vec<String> = item
                            .get("matches")
                            .and_then(|v| v.as_array())
                            .map(|a| {
                                a.iter()
                                    .filter_map(|x| x.as_str().map(String::from))
                                    .collect()
                            })
                            .unwrap_or_default();
                        let exclude_matches: Vec<String> = item
                            .get("excludeMatches")
                            .and_then(|v| v.as_array())
                            .map(|a| {
                                a.iter()
                                    .filter_map(|x| x.as_str().map(String::from))
                                    .collect()
                            })
                            .unwrap_or_default();
                        let mut js_code = Vec::new();
                        if let Some(js_arr) = item.get("js").and_then(|v| v.as_array()) {
                            for j in js_arr {
                                if let Some(code) = j.get("code").and_then(|v| v.as_str()) {
                                    if !code.trim().is_empty() {
                                        js_code.push(code.to_string());
                                    }
                                } else if let Some(file_rel) =
                                    j.get("file").and_then(|v| v.as_str())
                                {
                                    if let Some(p) = eh.resolve_extension_asset(&ext_id, file_rel) {
                                        if let Ok(txt) = std::fs::read_to_string(&p) {
                                            if !txt.trim().is_empty() {
                                                js_code.push(txt);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        let run_at = item
                            .get("runAt")
                            .and_then(|v| v.as_str())
                            .unwrap_or("document_idle")
                            .to_string();
                        let world = item
                            .get("world")
                            .and_then(|v| v.as_str())
                            .unwrap_or("USER_SCRIPT")
                            .to_string();
                        let all_frames = item
                            .get("allFrames")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        recs.push(UserScriptRecord {
                            id,
                            matches,
                            exclude_matches,
                            js_code,
                            run_at,
                            world,
                            all_frames,
                        });
                    }
                }
                eh.register_user_scripts(&ext_id, recs);
            }
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::UserScriptsUpdated);
            }
        }
        write_response(&mut stream, "200 OK", "application/json", br#"{"ok":true}"#);
        return;
    }

    // Extension chrome.sidePanel endpoints
    if method == "GET" && path.starts_with("/api/ext/") && path.ends_with("/side-panel") {
        let mid = path
            .trim_start_matches("/api/ext/")
            .trim_end_matches("/side-panel");
        let ext_id = url_decode(mid);
        let default_path = eh
            .get_extension(&ext_id)
            .and_then(|e| e.manifest.side_panel_rel_path().map(String::from))
            .unwrap_or_default();
        let json = serde_json::to_vec(&serde_json::json!({
            "enabled": !default_path.is_empty(),
            "path": default_path,
        }))
        .unwrap_or_else(|_| br#"{}"#.to_vec());
        write_response(&mut stream, "200 OK", "application/json", &json);
        return;
    }
    if method == "POST" && path.starts_with("/api/ext/") && path.ends_with("/side-panel") {
        let mid = path
            .trim_start_matches("/api/ext/")
            .trim_end_matches("/side-panel");
        let ext_id = url_decode(mid);
        if let Ok(val) = serde_json::from_slice::<serde_json::Value>(body) {
            let op = val.get("op").and_then(|v| v.as_str()).unwrap_or("open");
            if op == "open" {
                let requested = val
                    .get("path")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                let resolved_path = requested.or_else(|| {
                    eh.get_extension(&ext_id)
                        .and_then(|e| e.manifest.side_panel_rel_path().map(String::from))
                });
                if let Some(p) = resolved_path {
                    if let Ok(mut q) = actions.lock() {
                        q.push(WebUiAction::OpenExtSidePanel { ext_id, path: p });
                    }
                }
            } else if op == "close" {
                if let Ok(mut q) = actions.lock() {
                    q.push(WebUiAction::CloseExtSidePanel);
                }
            }
        }
        write_response(&mut stream, "200 OK", "application/json", br#"{"ok":true}"#);
        return;
    }

    // Extension chrome.contextMenus registration endpoints
    if method == "POST" && path.starts_with("/api/ext/") && path.contains("/context-menus/") {
        if let Some((mid, op)) = path
            .trim_start_matches("/api/ext/")
            .split_once("/context-menus/")
        {
            let ext_id = url_decode(mid);
            let ext_name = eh
                .get_extension(&ext_id)
                .map(|e| e.manifest.name)
                .unwrap_or_else(|| "Extension".to_string());
            match op {
                "create" => {
                    if let Ok(req) = serde_json::from_slice::<ExtCtxMenuCreateReq>(body) {
                        if let Ok(mut hub) = ext_bus.lock() {
                            hub.upsert_context_menu(&ext_id, &ext_name, &req);
                        }
                    }
                }
                "update" => {
                    if let Ok(req) = serde_json::from_slice::<ExtCtxMenuUpdateReq>(body) {
                        if let Ok(mut hub) = ext_bus.lock() {
                            hub.update_context_menu(&ext_id, &req);
                        }
                    }
                }
                "remove" => {
                    if let Ok(req) = serde_json::from_slice::<ExtCtxMenuRemoveReq>(body) {
                        if let Ok(mut hub) = ext_bus.lock() {
                            hub.remove_context_menu(&ext_id, &req.id);
                        }
                    }
                }
                "remove-all" => {
                    if let Ok(mut hub) = ext_bus.lock() {
                        hub.clear_context_menus(&ext_id);
                    }
                }
                _ => {}
            }
            write_response(&mut stream, "200 OK", "application/json", br#"{"ok":true}"#);
            return;
        }
    }

    // Cross-context extension message bus relay (send / reply / poll)
    if method == "POST"
        && path.starts_with("/api/ext/")
        && (path.ends_with("/bus/send") || path.ends_with("/bus/reply"))
    {
        let suffix = if path.ends_with("/bus/reply") {
            "/bus/reply"
        } else {
            "/bus/send"
        };
        let mid = path
            .trim_start_matches("/api/ext/")
            .trim_end_matches(suffix);
        let ext_id = url_decode(mid);
        if ext_id.is_empty() || ext_id.len() > 128 || body.len() > 262_144 {
            write_response(&mut stream, "400 Bad Request", "application/json", br#"{"ok":false}"#);
            return;
        }
        let mut seq = 0u64;
        if let Ok(payload) = serde_json::from_slice::<serde_json::Value>(body) {
            if payload.is_object() {
                if let Ok(mut hub) = ext_bus.lock() {
                    seq = hub.publish(&ext_id, payload);
                }
            }
        }
        let json = serde_json::to_vec(&serde_json::json!({ "ok": true, "seq": seq }))
            .unwrap_or_else(|_| br#"{"ok":true,"seq":0}"#.to_vec());
        write_response(&mut stream, "200 OK", "application/json", &json);
        return;
    }
    if method == "GET" && path.starts_with("/api/ext/") && path.ends_with("/bus/poll") {
        let mid = path
            .trim_start_matches("/api/ext/")
            .trim_end_matches("/bus/poll");
        let ext_id = url_decode(mid);
        let client = query_param(query_str, "client").unwrap_or_default();
        let role = query_param(query_str, "role").unwrap_or_default();
        let since = query_param(query_str, "since")
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        let (seq, events) = if let Ok(mut hub) = ext_bus.lock() {
            hub.poll(&ext_id, &client, &role, since)
        } else {
            (since, Vec::new())
        };
        let active_tab = build_live_active_tab_json(tm);
        let json = serde_json::to_vec(&serde_json::json!({
            "seq": seq,
            "events": events,
            "activeTab": active_tab,
        }))
        .unwrap_or_else(|_| br#"{"seq":0,"events":[]}"#.to_vec());
        write_response(&mut stream, "200 OK", "application/json", &json);
        return;
    }

    match (method, path) {
        ("GET", "/styles/theme.css") => {
            write_response(&mut stream, "200 OK", "text/css; charset=utf-8", GLOBAL_WEBUI_CSS.as_bytes());
        }
        ("GET", "/" | "/history") => {
            let rendered = HISTORY_HTML_TEMPLATE
                .replace("{{BRAND_NAME}}", APP_NAME)
                .replace("{{BRAND_DISPLAY_NAME}}", APP_DISPLAY_NAME)
                .replace("{{BRAND_SCHEME}}", INTERNAL_SCHEME);
            write_response(&mut stream, "200 OK", "text/html; charset=utf-8", rendered.as_bytes());
        }
        ("GET", "/passwords") => {
            let rendered = PASSWORDS_HTML_TEMPLATE
                .replace("{{BRAND_NAME}}", APP_NAME)
                .replace("{{BRAND_DISPLAY_NAME}}", APP_DISPLAY_NAME)
                .replace("{{BRAND_SCHEME}}", INTERNAL_SCHEME)
                .replace("{{PM_CSRF_TOKEN}}", ps.csrf_token());
            write_private_response(&mut stream, "200 OK", "text/html; charset=utf-8", rendered.as_bytes());
        }
        ("GET", "/autofill") => {
            let rendered = render_webui_template_for_settings(AUTOFILL_HTML_TEMPLATE, csrf_token, &ss.get())
                .replace("{{AF_CSRF_TOKEN}}", af.csrf_token());
            write_private_response(&mut stream, "200 OK", "text/html; charset=utf-8", rendered.as_bytes());
        }
        ("GET", "/site-data") => {
            let rendered = render_webui_template_for_settings(SITE_DATA_HTML_TEMPLATE, csrf_token, &ss.get());
            write_private_response(&mut stream, "200 OK", "text/html; charset=utf-8", rendered.as_bytes());
        }
        ("GET", "/settings") => {
            let rendered = render_webui_template_for_settings(SETTINGS_HTML_TEMPLATE, csrf_token, &ss.get());
            write_private_response(&mut stream, "200 OK", "text/html; charset=utf-8", rendered.as_bytes());
        }
        ("GET", p) if p.starts_with("/settings/") => {
            let rendered = render_webui_template_for_settings(SETTINGS_HTML_TEMPLATE, csrf_token, &ss.get());
            write_private_response(&mut stream, "200 OK", "text/html; charset=utf-8", rendered.as_bytes());
        }
        ("GET", "/start") => {
            let rendered = render_webui_template_for_settings(START_HTML_TEMPLATE, csrf_token, &ss.get());
            write_private_response(&mut stream, "200 OK", "text/html; charset=utf-8", rendered.as_bytes());
        }
        ("GET", "/downloads") => {
            let rendered = render_webui_template_for_settings(DOWNLOADS_HTML_TEMPLATE, csrf_token, &ss.get());
            write_private_response(&mut stream, "200 OK", "text/html; charset=utf-8", rendered.as_bytes());
        }
        ("GET", "/tasks") => {
            let rendered = render_webui_template_for_settings(TASKS_HTML_TEMPLATE, csrf_token, &ss.get());
            write_private_response(&mut stream, "200 OK", "text/html; charset=utf-8", rendered.as_bytes());
        }
        ("GET", "/api/qr") => {
            let url = query_param(query_str, "url").unwrap_or_default();
            if url.trim().is_empty() {
                write_json_err(&mut stream, "400 Bad Request", "Missing url parameter");
                return;
            }
            let svg = crate::modules::qr_code::encode_url_to_svg(&url);
            if svg.is_empty() {
                write_json_err(&mut stream, "400 Bad Request", "URL is too long for offline QR code");
                return;
            }
            write_private_response(&mut stream, "200 OK", "image/svg+xml; charset=utf-8", svg.as_bytes());
        }
        ("GET", "/api/tasks") => {
            let snap = crate::modules::task_manager::collect_snapshot();
            let active_id = tm.active_tab().map(|t| t.id).unwrap_or_default();
            let tabs_json: Vec<serde_json::Value> = tm
                .list_tabs()
                .into_iter()
                .map(|t| {
                    serde_json::json!({
                        "id": t.id,
                        "title": t.title,
                        "url": t.url,
                        "active": t.id == active_id,
                        "incognito": t.is_incognito,
                        "sleeping": t.is_sleeping,
                    })
                })
                .collect();
            let exts_json: Vec<serde_json::Value> = eh
                .list_extensions()
                .into_iter()
                .map(|e| {
                    serde_json::json!({
                        "id": e.id,
                        "name": e.manifest.name,
                        "version": e.manifest.version,
                        "enabled": e.enabled,
                    })
                })
                .collect();
            let payload = serde_json::json!({
                "totalMemoryBytes": snap.total_memory_bytes,
                "totalCpuPercent": snap.total_cpu_percent,
                "processCount": snap.process_count,
                "processes": snap.processes,
                "tabs": tabs_json,
                "extensions": exts_json,
            });
            let json = serde_json::to_vec(&payload).unwrap_or_else(|_| b"{}".to_vec());
            write_private_response(&mut stream, "200 OK", "application/json", &json);
        }
        ("POST", "/api/tasks/action") => {
            if header_value(&header_str, "x-aurora-csrf") != Some(csrf_token) {
                write_json_err(&mut stream, "403 Forbidden", "Invalid CSRF token");
                return;
            }
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(&mut stream, "400 Bad Request", "Invalid payload");
                return;
            };
            let op = v.get("op").and_then(|x| x.as_str()).unwrap_or("");
            let tab_id = v.get("tabId").and_then(|x| x.as_str()).unwrap_or("").trim();
            if !tab_id.is_empty() {
                if let Ok(mut q) = actions.lock() {
                    if op == "focus" {
                        q.push(WebUiAction::FocusTabById { tab_id: tab_id.to_string() });
                    } else if op == "close" {
                        q.push(WebUiAction::CloseTabById { tab_id: tab_id.to_string() });
                    }
                }
            }
            write_private_response(&mut stream, "200 OK", "application/json", br#"{"ok":true}"#);
        }
        ("GET", "/wallpapers/custom") => {
            let path = app_data_dir.join("newtab-wallpaper.jpg");
            match fs::read(&path) {
                Ok(bytes) => {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\nX-Content-Type-Options: nosniff\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                        bytes.len()
                    );
                    let _ = stream.write_all(header.as_bytes());
                    let _ = stream.write_all(&bytes);
                    let _ = stream.flush();
                }
                Err(_) => {
                    write_response(&mut stream, "404 Not Found", "text/plain", b"No custom wallpaper");
                }
            }
        }
        _ if method == "GET" && path.starts_with("/wallpapers/recent/thumbs/") => {
            let raw = path.trim_start_matches("/wallpapers/recent/thumbs/");
            let candidate = recent_wallpaper_thumb_path(app_data_dir, raw)
                .filter(|p| p.exists())
                .or_else(|| recent_wallpaper_path(app_data_dir, raw).filter(|p| p.exists()));
            match candidate.and_then(|p| fs::read(p).ok()) {
                Some(bytes) => write_cached_image(&mut stream, "image/jpeg", &bytes),
                None => write_response(&mut stream, "404 Not Found", "text/plain", b"Not Found"),
            }
        }
        _ if method == "GET" && path.starts_with("/wallpapers/recent/") => {
            let raw = path.trim_start_matches("/wallpapers/recent/");
            match recent_wallpaper_path(app_data_dir, raw).and_then(|p| fs::read(p).ok()) {
                Some(bytes) => write_cached_image(&mut stream, "image/jpeg", &bytes),
                None => write_response(&mut stream, "404 Not Found", "text/plain", b"Not Found"),
            }
        }
        _ if method == "GET" && path.starts_with("/wallpapers/thumbs/") => {
            let raw = path.trim_start_matches("/wallpapers/thumbs/");
            let preset = normalize_wallpaper_route_key(raw);
            if let Some(bytes) = builtin_wallpaper_thumb_bytes(preset) {
                write_cached_image(&mut stream, "image/jpeg", bytes);
            } else {
                write_response(&mut stream, "404 Not Found", "text/plain", b"Not Found");
            }
        }
        _ if method == "GET" && path.starts_with("/wallpapers/") => {
            let raw = path.trim_start_matches("/wallpapers/");
            let preset = normalize_wallpaper_route_key(raw);
            if let Some(bytes) = builtin_wallpaper_bytes(preset) {
                write_cached_image(&mut stream, "image/jpeg", bytes);
            } else {
                write_response(&mut stream, "404 Not Found", "text/plain", b"Not Found");
            }
        }
        ("GET", "/api/site-icon") => {
            let Some(target_url) = query_param(query_str, "url") else {
                write_response(&mut stream, "400 Bad Request", "text/plain", b"Missing url");
                return;
            };
            if let Some(icon) = resolve_site_icon_for_shortcut(&target_url, app_data_dir) {
                write_cached_site_icon(&mut stream, icon.content_type, &icon.bytes);
            } else {
                write_response(&mut stream, "404 Not Found", "text/plain", b"Icon unavailable");
            }
        }
        _ if path.starts_with("/api/site-data") => {
            handle_site_data_api(
                &mut stream,
                method,
                path,
                &header_str,
                body,
                csrf_token,
                app_data_dir,
                hs,
                ps,
                bs,
                tm,
                ds,
                ss,
                actions,
            );
        }
        _ if path.starts_with("/api/settings") => {
            handle_settings_api(
                &mut stream,
                method,
                path,
                &header_str,
                body,
                csrf_token,
                ss,
                actions,
            );
        }
        _ if path.starts_with("/api/newtab") => {
            handle_newtab_api(
                &mut stream,
                method,
                path,
                &header_str,
                body,
                csrf_token,
                ss,
                app_data_dir,
                wallpaper_epoch,
                actions,
            );
        }
        _ if path.starts_with("/api/downloads") => {
            handle_downloads_api(
                &mut stream,
                method,
                path,
                &header_str,
                body,
                csrf_token,
                ds,
                ss,
                actions,
            );
        }
        _ if path.starts_with("/api/passwords") => {
            handle_passwords_api(&mut stream, method, path, query_str, &header_str, body, ps, ss, actions);
        }
        _ if path.starts_with("/api/autofill") => {
            handle_autofill_api(&mut stream, method, path, query_str, &header_str, body, af, ss, actions);
        }
        ("GET", "/api/history") => {
            let filter = query_param(query_str, "filter").unwrap_or_else(|| "all".to_string());
            let q = query_param(query_str, "q").unwrap_or_default();
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let all = hs.list();
            let total_count = all.len();
            let mut filtered: Vec<_> = all
                .into_iter()
                .filter(|h| matches_history_filter(h, &filter, &q, now))
                .collect();
            if filter == "frequent" {
                filtered.sort_by(|a, b| {
                    b.visit_count
                        .cmp(&a.visit_count)
                        .then_with(|| b.visited_at_unix.cmp(&a.visited_at_unix))
                });
            }
            let entries = filtered
                .into_iter()
                .map(|h| {
                    let domain = derive_tab_title(&h.url);
                    HistoryApiEntry {
                        id: h.id,
                        title: h.title,
                        url: h.url,
                        domain,
                        time_label: format_rel(h.visited_at_unix, now),
                        visit_count: h.visit_count,
                        visited_at_unix: h.visited_at_unix,
                    }
                })
                .collect();
            let finished_downloads_count = ds
                .list()
                .iter()
                .filter(|d| d.status != "in_progress" && d.status != "paused")
                .count();
            let resp = HistoryApiResponse {
                dark_mode: ss.get().dark_mode,
                total_count,
                closed_tabs_count: tm.list_closed_tabs().len(),
                finished_downloads_count,
                entries,
            };
            let json = serde_json::to_vec(&resp).unwrap_or_else(|_| b"{}".to_vec());
            write_response(&mut stream, "200 OK", "application/json", &json);
        }
        ("POST", "/api/history/remove") => {
            if let Ok(req) = serde_json::from_slice::<RemoveHistoryReq>(body) {
                hs.remove_entry(&req.key);
                if let Ok(mut q) = actions.lock() {
                    q.push(WebUiAction::UiDirty {
                        persist_session: false,
                    });
                }
            }
            write_response(&mut stream, "200 OK", "application/json", br#"{"ok":true}"#);
        }
        ("POST", "/api/history/clear") => {
            let resp = if let Ok(req) = serde_json::from_slice::<ClearHistoryReq>(body) {
                let removed_history = if req.clear_history {
                    if req.mode == "filtered" {
                        hs.clear_matching(&req.filter, &req.query)
                    } else {
                        hs.clear_range(if req.range.is_empty() { "all" } else { &req.range })
                    }
                } else {
                    0
                };
                if req.clear_closed_tabs {
                    tm.clear_closed_tabs();
                }
                if req.clear_downloads {
                    ds.clear_finished();
                }
                if let Ok(mut q) = actions.lock() {
                    q.push(WebUiAction::UiDirty {
                        persist_session: req.clear_closed_tabs,
                    });
                }
                ClearHistoryResp {
                    removed_history,
                    cleared_closed_tabs: req.clear_closed_tabs,
                    cleared_downloads: req.clear_downloads,
                }
            } else {
                ClearHistoryResp {
                    removed_history: 0,
                    cleared_closed_tabs: false,
                    cleared_downloads: false,
                }
            };
            let json = serde_json::to_vec(&resp).unwrap_or_else(|_| b"{}".to_vec());
            write_response(&mut stream, "200 OK", "application/json", &json);
        }
        ("POST", "/api/open") => {
            if let Ok(req) = serde_json::from_slice::<OpenUrlReq>(body) {
                let target = req.url.trim();
                if !target.is_empty() && is_safe_open_url(target) {
                    if let Ok(mut q) = actions.lock() {
                        q.push(WebUiAction::OpenUrl {
                            url: target.to_string(),
                            new_tab: req.new_tab,
                        });
                    }
                }
            }
            write_response(&mut stream, "200 OK", "application/json", br#"{"ok":true}"#);
        }
        ("POST", "/api/ext/resize") => {
            if let Ok(req) = serde_json::from_slice::<ExtResizeReq>(body) {
                let w = req.width.clamp(260.0, 800.0);
                let h = req.height.clamp(120.0, 600.0);
                if let Ok(mut q) = actions.lock() {
                    q.push(WebUiAction::ResizeExtPopup {
                        ext_id: req.ext_id,
                        width: w,
                        height: h,
                    });
                }
            }
            write_response(&mut stream, "200 OK", "application/json", br#"{"ok":true}"#);
        }
        ("POST", "/api/ext/close") => {
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::CloseExtPopup);
            }
            write_response(&mut stream, "200 OK", "application/json", br#"{"ok":true}"#);
        }
        _ => {
            // Referer fallback for extension root-absolute asset paths like `/images/icon.png`
            if method == "GET" {
                if let Some(ext_id) = extract_ext_id_from_referer(&header_str) {
                    let rel_path = url_decode(path.trim_start_matches('/'));
                    if !rel_path.is_empty()
                        && serve_extension_file(
                            &mut stream,
                            eh,
                            tm,
                            ss,
                            ext_bus,
                            ext_storage_dir,
                            storage_lock,
                            &ext_id,
                            &rel_path,
                            query_str,
                        )
                    {
                        return;
                    }
                }
            }
            write_response(&mut stream, "404 Not Found", "text/plain", b"Not Found");
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn serve_extension_file(
    stream: &mut TcpStream,
    eh: &ExtensionHostModule,
    tm: &TabManagerModule,
    ss: &SettingsStoreModule,
    ext_bus: &Mutex<ExtMessageHub>,
    ext_storage_dir: &Path,
    storage_lock: &Mutex<()>,
    ext_id: &str,
    rel_path: &str,
    query_str: &str,
) -> bool {
    let Some(file_path) = eh.resolve_extension_asset(ext_id, rel_path) else {
        return false;
    };
    let Ok(bytes) = fs::read(&file_path) else {
        return false;
    };
    let ext_lower = file_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let mime = mime_for_ext(&ext_lower);

    if ext_lower == "html" || ext_lower == "htm" {
        let raw_html = String::from_utf8_lossy(&bytes)
            .trim_start_matches('\u{feff}')
            .to_string();
        let html = if raw_html.contains("__MSG_") {
            let msgs = eh.load_string_messages_for_extension(ext_id);
            if msgs.is_empty() {
                raw_html
            } else {
                replace_msg_tokens(&raw_html, &msgs)
            }
        } else {
            raw_html
        };
        let api_base = WEBUI_BASE_URL.get().map(|s| s.as_str()).unwrap_or("");
        let ext_base = format!("{}/ext/{}/", api_base, encode_path_segment(ext_id));
        let manifest = eh.load_manifest_json_for_extension(ext_id);
        let messages = eh.load_messages_for_extension(ext_id);
        let (storage_local, storage_sync) =
            read_ext_storage_file(ext_storage_dir, storage_lock, ext_id);
        let active_tab = tm.active_tab();
        let active_url = active_tab
            .as_ref()
            .map(|t| t.url.as_str())
            .unwrap_or("");
        let active_title = active_tab
            .as_ref()
            .map(|t| t.title.as_str())
            .unwrap_or("");
        let active_incog = active_tab
            .as_ref()
            .map(|t| t.is_incognito)
            .unwrap_or(false);
        let options_url = eh
            .options_rel_path_for(ext_id)
            .and_then(|r| resolve_cef_url_for_extension(ext_id, &r, false));
        let popup_url = eh
            .popup_rel_path_for(ext_id)
            .and_then(|r| resolve_cef_url_for_extension(ext_id, &r, true));
        let is_popup = query_param(query_str, "_kpopup")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);

        let (storage_session, badge_state) = ext_bus
            .lock()
            .map(|hub| (hub.get_session(ext_id), hub.get_action_state(ext_id)))
            .unwrap_or_else(|_| (serde_json::Value::Object(serde_json::Map::new()), ExtActionState::default()));
        let ext_prefs = ss
            .get()
            .extension_prefs
            .get(ext_id)
            .cloned()
            .unwrap_or_default();

        let polyfill = build_extension_polyfill_js(&ExtensionPolyfillContext {
            ext_id,
            ext_base_url: &ext_base,
            manifest: &manifest,
            messages: &messages,
            storage_local: &storage_local,
            storage_sync: &storage_sync,
            storage_session: &storage_session,
            granted_permissions: &ext_prefs.granted_permissions,
            granted_origins: &ext_prefs.granted_origins,
            badge_text: &badge_state.badge_text,
            badge_color: &badge_state.badge_color,
            badge_text_color: &badge_state.badge_text_color,
            active_tab_url: active_url,
            active_tab_title: active_title,
            active_tab_incognito: active_incog,
            options_url: options_url.as_deref(),
            popup_url: popup_url.as_deref(),
            api_base_url: if api_base.is_empty() {
                None
            } else {
                Some(api_base)
            },
            is_popup,
            is_background: false,
        });
        let injected = inject_script_into_html_head(&html, &polyfill);
        write_response(stream, "200 OK", mime, injected.as_bytes());
        return true;
    }

    if ext_lower == "css" {
        let css = String::from_utf8_lossy(&bytes);
        if css.contains("__MSG_") {
            let msgs = eh.load_string_messages_for_extension(ext_id);
            let localized = if msgs.is_empty() {
                css.into_owned()
            } else {
                replace_msg_tokens(&css, &msgs)
            };
            write_response(stream, "200 OK", mime, localized.as_bytes());
            return true;
        }
    }

    write_response(stream, "200 OK", mime, &bytes);
    true
}

fn build_ext_bg_host_html(eh: &ExtensionHostModule) -> String {
    let workers = eh.list_background_extensions();
    let mut frames = String::new();
    for (ext_id, _name, _spec) in workers {
        let enc_id = encode_path_segment(&ext_id);
        frames.push_str(&format!(
            "<iframe src=\"/ext-bg/{}\" sandbox=\"allow-scripts allow-same-origin allow-forms allow-popups allow-popups-to-escape-sandbox allow-downloads allow-modals\" style=\"width:1px;height:1px;border:0;\"></iframe>\n",
            enc_id
        ));
    }
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>Aurora Background Host</title></head><body>{}</body></html>",
        frames
    )
}

fn build_ext_bg_page_html(
    eh: &ExtensionHostModule,
    tm: &TabManagerModule,
    ss: &SettingsStoreModule,
    ext_bus: &Mutex<ExtMessageHub>,
    ext_storage_dir: &Path,
    storage_lock: &Mutex<()>,
    ext_id: &str,
) -> Option<String> {
    let spec = eh.background_spec_for(ext_id)?;
    let api_base = WEBUI_BASE_URL.get().map(|s| s.as_str()).unwrap_or("");
    let enc_id = encode_path_segment(ext_id);
    let ext_base = format!("{}/ext/{}/", api_base, enc_id);
    let manifest = eh.load_manifest_json_for_extension(ext_id);
    let messages = eh.load_messages_for_extension(ext_id);
    let (storage_local, storage_sync) =
        read_ext_storage_file(ext_storage_dir, storage_lock, ext_id);
    let (storage_session, badge_state) = ext_bus
        .lock()
        .map(|hub| (hub.get_session(ext_id), hub.get_action_state(ext_id)))
        .unwrap_or_else(|_| (serde_json::Value::Object(serde_json::Map::new()), ExtActionState::default()));
    let ext_prefs = ss
        .get()
        .extension_prefs
        .get(ext_id)
        .cloned()
        .unwrap_or_default();
    let active_tab = tm.active_tab();
    let active_url = active_tab.as_ref().map(|t| t.url.as_str()).unwrap_or("");
    let active_title = active_tab.as_ref().map(|t| t.title.as_str()).unwrap_or("");
    let active_incog = active_tab.as_ref().map(|t| t.is_incognito).unwrap_or(false);
    let options_url = eh
        .options_rel_path_for(ext_id)
        .and_then(|r| resolve_cef_url_for_extension(ext_id, &r, false));
    let popup_url = eh
        .popup_rel_path_for(ext_id)
        .and_then(|r| resolve_cef_url_for_extension(ext_id, &r, true));

    let polyfill = build_extension_polyfill_js(&ExtensionPolyfillContext {
        ext_id,
        ext_base_url: &ext_base,
        manifest: &manifest,
        messages: &messages,
        storage_local: &storage_local,
        storage_sync: &storage_sync,
        storage_session: &storage_session,
        granted_permissions: &ext_prefs.granted_permissions,
        granted_origins: &ext_prefs.granted_origins,
        badge_text: &badge_state.badge_text,
        badge_color: &badge_state.badge_color,
        badge_text_color: &badge_state.badge_text_color,
        active_tab_url: active_url,
        active_tab_title: active_title,
        active_tab_incognito: active_incog,
        options_url: options_url.as_deref(),
        popup_url: popup_url.as_deref(),
        api_base_url: if api_base.is_empty() { None } else { Some(api_base) },
        is_popup: false,
        is_background: true,
    });

    let bg_dir = match &spec {
        BackgroundSpec::ServiceWorker { path, .. } => {
            path.rsplit_once('/').map(|(d, _)| format!("{}/", d)).unwrap_or_default()
        }
        BackgroundSpec::Scripts { paths } => paths
            .first()
            .and_then(|p| p.rsplit_once('/').map(|(d, _)| format!("{}/", d)))
            .unwrap_or_default(),
    };
    let bg_dir_json = serde_json::to_string(&bg_dir).unwrap_or_else(|_| "\"\"".to_string());

    let mut scripts_html = String::new();
    match spec {
        BackgroundSpec::ServiceWorker { path, is_module } => {
            let enc_rel = path
                .split('/')
                .filter(|s| !s.is_empty())
                .map(encode_path_segment)
                .collect::<Vec<_>>()
                .join("/");
            let script_type = if is_module { " type=\"module\"" } else { "" };
            scripts_html.push_str(&format!(
                "<script{} src=\"/ext/{}/{}\"></script>",
                script_type, enc_id, enc_rel
            ));
        }
        BackgroundSpec::Scripts { paths } => {
            for p in paths {
                let enc_rel = p
                    .split('/')
                    .filter(|s| !s.is_empty())
                    .map(encode_path_segment)
                    .collect::<Vec<_>>()
                    .join("/");
                scripts_html.push_str(&format!("<script src=\"/ext/{}/{}\"></script>", enc_id, enc_rel));
            }
        }
    }

    Some(format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><script>window.__auroraBgDir={};</script><script data-aurora-polyfill=\"1\">{}</script></head><body>{}</body></html>",
        bg_dir_json, polyfill, scripts_html
    ))
}

fn inject_script_into_html_head(html: &str, script_js: &str) -> String {
    let tag = format!("<script data-aurora-polyfill=\"1\">{}</script>", script_js);
    let low = html.to_ascii_lowercase();
    if let Some(head_idx) = low.find("<head") {
        if let Some(gt_rel) = low[head_idx..].find('>') {
            let insert_at = head_idx + gt_rel + 1;
            let mut out = String::with_capacity(html.len() + tag.len());
            out.push_str(&html[..insert_at]);
            out.push_str(&tag);
            out.push_str(&html[insert_at..]);
            return out;
        }
    }
    if let Some(html_idx) = low.find("<html") {
        if let Some(gt_rel) = low[html_idx..].find('>') {
            let insert_at = html_idx + gt_rel + 1;
            let mut out = String::with_capacity(html.len() + tag.len() + 13);
            out.push_str(&html[..insert_at]);
            out.push_str("<head>");
            out.push_str(&tag);
            out.push_str("</head>");
            out.push_str(&html[insert_at..]);
            return out;
        }
    }
    if let Some(dt_idx) = low.find("<!doctype") {
        if let Some(gt_rel) = low[dt_idx..].find('>') {
            let insert_at = dt_idx + gt_rel + 1;
            let mut out = String::with_capacity(html.len() + tag.len());
            out.push_str(&html[..insert_at]);
            out.push_str(&tag);
            out.push_str(&html[insert_at..]);
            return out;
        }
    }
    format!("{}{}", tag, html)
}

fn sanitize_storage_id(ext_id: &str) -> String {
    let clean: String = ext_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(96)
        .collect();
    if clean.is_empty() {
        "default".to_string()
    } else {
        clean
    }
}

fn read_ext_storage_file(
    ext_storage_dir: &Path,
    storage_lock: &Mutex<()>,
    ext_id: &str,
) -> (serde_json::Value, serde_json::Value) {
    let _guard = storage_lock.lock().ok();
    let path = ext_storage_dir.join(format!("{}.json", sanitize_storage_id(ext_id)));
    let parsed = fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
    if let Some(serde_json::Value::Object(mut obj)) = parsed {
        let local = obj
            .remove("local")
            .filter(|v| v.is_object())
            .unwrap_or_else(|| serde_json::Value::Object(serde_json::Map::new()));
        let sync = obj
            .remove("sync")
            .filter(|v| v.is_object())
            .unwrap_or_else(|| serde_json::Value::Object(serde_json::Map::new()));
        (local, sync)
    } else {
        (
            serde_json::Value::Object(serde_json::Map::new()),
            serde_json::Value::Object(serde_json::Map::new()),
        )
    }
}

fn update_ext_storage_file(
    ext_storage_dir: &Path,
    storage_lock: &Mutex<()>,
    ext_id: &str,
    req: &ExtStorageUpdateReq,
) -> Option<(&'static str, serde_json::Map<String, serde_json::Value>)> {
    let area_key = match req.area.as_str() {
        "sync" => "sync",
        "local" => "local",
        _ => return None,
    };
    let _guard = storage_lock.lock().ok();
    let _ = fs::create_dir_all(ext_storage_dir);
    let path = ext_storage_dir.join(format!("{}.json", sanitize_storage_id(ext_id)));
    let mut root = fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| match v {
            serde_json::Value::Object(m) => Some(m),
            _ => None,
        })
        .unwrap_or_default();

    let entry = root
        .entry(area_key.to_string())
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    if !entry.is_object() {
        *entry = serde_json::Value::Object(serde_json::Map::new());
    }
    let mut changes = serde_json::Map::new();
    if let serde_json::Value::Object(map) = entry {
        if req.clear {
            for (k, old_v) in map.iter() {
                let mut ch = serde_json::Map::new();
                ch.insert("oldValue".to_string(), old_v.clone());
                changes.insert(k.clone(), serde_json::Value::Object(ch));
            }
            map.clear();
        }
        if let Some(ref rem) = req.remove {
            for k in rem {
                if let Some(old_v) = map.remove(k) {
                    let mut ch = serde_json::Map::new();
                    ch.insert("oldValue".to_string(), old_v);
                    changes.insert(k.clone(), serde_json::Value::Object(ch));
                }
            }
        }
        if let Some(ref set_map) = req.set {
            for (k, v) in set_map {
                let old_opt = map.insert(k.clone(), v.clone());
                let mut ch = serde_json::Map::new();
                if let Some(old_v) = old_opt {
                    ch.insert("oldValue".to_string(), old_v);
                }
                ch.insert("newValue".to_string(), v.clone());
                changes.insert(k.clone(), serde_json::Value::Object(ch));
            }
        }
    }
    if let Ok(json) = serde_json::to_string(&serde_json::Value::Object(root)) {
        let tmp = path.with_extension("json.tmp");
        if fs::write(&tmp, json.as_bytes()).is_ok() {
            let _ = fs::rename(&tmp, &path);
        }
    }
    Some((area_key, changes))
}

fn extract_ext_id_from_referer(header_str: &str) -> Option<String> {
    let referer = header_str.lines().find_map(|line| {
        let (k, v) = line.split_once(':')?;
        if k.eq_ignore_ascii_case("referer") {
            Some(v.trim())
        } else {
            None
        }
    })?;
    let base = WEBUI_BASE_URL.get()?;
    let rest = referer.strip_prefix(&format!("{}/ext/", base))?;
    let raw_id = rest.split('/').next()?;
    let clean = url_decode(raw_id);
    if clean.is_empty() { None } else { Some(clean) }
}

fn mime_for_ext(ext: &str) -> &'static str {
    match ext {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" | "cjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "ico" => "image/x-icon",
        "bmp" => "image/bmp",
        "avif" => "image/avif",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "wasm" => "application/wasm",
        "xml" => "application/xml; charset=utf-8",
        "txt" | "md" => "text/plain; charset=utf-8",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "webm" => "video/webm",
        "mp4" => "video/mp4",
        _ => "application/octet-stream",
    }
}

fn encode_path_segment(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for b in seg.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn write_response(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) {
    let header = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type, Access-Control-Request-Private-Network\r\nAccess-Control-Allow-Private-Network: true\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        status,
        content_type,
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn write_private_response(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) {
    let header = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        status,
        content_type,
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn write_json_err(stream: &mut TcpStream, status: &str, msg: &str) {
    let body = serde_json::to_vec(&serde_json::json!({ "error": msg }))
        .unwrap_or_else(|_| br#"{"error":"Request failed"}"#.to_vec());
    write_private_response(stream, status, "application/json", &body);
}

fn header_value<'a>(header_str: &'a str, name: &str) -> Option<&'a str> {
    for line in header_str.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case(name) {
                return Some(v.trim());
            }
        }
    }
    None
}

fn render_webui_template_for_settings(
    template: &str,
    csrf_token: &str,
    s: &BrowserSettings,
) -> String {
    let mut classes: Vec<&str> = Vec::new();
    if resolve_effective_dark_mode(s) {
        classes.push("dark");
    }
    if s.reduce_motion {
        classes.push("reduce-motion");
    }
    if s.high_contrast {
        classes.push("high-contrast");
    }
    let html_class = classes.join(" ");
    let accent = match s.accent_color.as_str() {
        "indigo" | "purple" | "pink" | "rose" | "orange" | "amber" | "green" | "teal" => {
            s.accent_color.as_str()
        }
        _ => "blue",
    };
    let surface = match s.theme_surface.as_str() {
        "graphite" | "slate" | "nord" | "warm" => s.theme_surface.as_str(),
        _ => "default",
    };
    let density = match s.ui_density.as_str() {
        "compact" | "spacious" => s.ui_density.as_str(),
        _ => "comfortable",
    };
    let corners = match s.corner_style.as_str() {
        "sharp" | "pill" => s.corner_style.as_str(),
        _ => "rounded",
    };
    let fs_scale = (s.font_size.clamp(12, 16) as f32) / 13.0;
    let html_open = format!(
        "<html lang=\"en\" class=\"{}\" data-accent=\"{}\" data-surface=\"{}\" data-density=\"{}\" data-corners=\"{}\" style=\"--fs-scale: {:.3};\">",
        html_class, accent, surface, density, corners, fs_scale
    );

    template
        .replace("<html lang=\"en\" class=\"{{HTML_CLASS}}\">", &html_open)
        .replace("{{BRAND_NAME}}", APP_NAME)
        .replace("{{BRAND_DISPLAY_NAME}}", APP_DISPLAY_NAME)
        .replace("{{BRAND_SCHEME}}", INTERNAL_SCHEME)
        .replace("{{APP_VERSION}}", APP_VERSION)
        .replace("{{WEBUI_CSRF_TOKEN}}", csrf_token)
        .replace("{{HTML_CLASS}}", &html_class)
}

fn write_cached_image(stream: &mut TcpStream, content_type: &str, body: &[u8]) {
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nX-Content-Type-Options: nosniff\r\nCache-Control: public, max-age=86400\r\nConnection: close\r\n\r\n",
        content_type,
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn write_cached_site_icon(stream: &mut TcpStream, content_type: &str, body: &[u8]) {
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: default-src 'none'; img-src 'self' data:; style-src 'unsafe-inline'\r\nCache-Control: private, max-age=86400\r\nConnection: close\r\n\r\n",
        content_type,
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn normalize_wallpaper_route_key(raw: &str) -> &str {
    match raw {
        "alpine.jpg" => "wall_alpine",
        "dunes.jpg" => "wall_dunes",
        "coast.jpg" => "wall_coast",
        "pine.jpg" => "wall_pine",
        "fjord.jpg" => "wall_fjord",
        "glass.jpg" => "wall_glass",
        other => other,
    }
}

fn is_safe_open_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    if lower.starts_with("javascript:")
        || lower.starts_with("vbscript:")
        || lower.starts_with("data:")
        || lower.starts_with("blob:")
    {
        return false;
    }
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("aurora://")
        || lower == "about:blank"
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() || ab.is_empty() {
        return false;
    }
    let mut diff: u8 = 0;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn verify_webui_request(stream: &mut TcpStream, header_str: &str, expected_token: &str) -> bool {
    let expected_base = WEBUI_BASE_URL.get().map(|s| s.as_str()).unwrap_or("");
    let expected_host = expected_base.strip_prefix("http://").unwrap_or("127.0.0.1");
    let host_ok = header_value(header_str, "Host")
        .map(|h| h.eq_ignore_ascii_case(expected_host))
        .unwrap_or(false);
    let origin_ok = match header_value(header_str, "Origin") {
        Some(o) => o.eq_ignore_ascii_case(expected_base),
        None => true,
    };
    let fetch_site_ok = match header_value(header_str, "Sec-Fetch-Site") {
        Some(v) => !v.eq_ignore_ascii_case("cross-site"),
        None => true,
    };
    if !host_ok || !origin_ok || !fetch_site_ok {
        write_json_err(stream, "403 Forbidden", "Cross-origin access denied");
        return false;
    }
    let token = header_value(header_str, "X-Aurora-WebUI-Token").unwrap_or("");
    if !constant_time_eq(token, expected_token) {
        write_json_err(stream, "403 Forbidden", "Invalid session token");
        return false;
    }
    true
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SiteDataClearReq {
    hosts: Vec<String>,
    #[serde(default)]
    clear_cookies: bool,
    #[serde(default)]
    clear_storage: bool,
    #[serde(default)]
    clear_history: bool,
    #[serde(default)]
    clear_permissions: bool,
    #[serde(default)]
    clear_protocols: bool,
    #[serde(default)]
    clear_downloads: bool,
    #[serde(default)]
    clear_passwords: bool,
    #[serde(default)]
    clear_bookmarks: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SiteDataCacheReq {
    #[serde(default)]
    hosts: Vec<String>,
}

#[derive(Default)]
struct ProfileStorageMetrics {
    cache_bytes: u64,
    cookies_bytes: u64,
    local_storage_bytes: u64,
    indexeddb_bytes: u64,
    service_worker_bytes: u64,
    per_host_storage_bytes: HashMap<String, u64>,
}

fn bounded_dir_size(path: &Path, max_depth: usize, remaining_entries: &mut usize) -> u64 {
    if max_depth == 0 || *remaining_entries == 0 || !path.exists() {
        return 0;
    }
    if let Ok(meta) = fs::metadata(path) {
        if meta.is_file() {
            *remaining_entries = remaining_entries.saturating_sub(1);
            return meta.len();
        }
    }
    let Ok(rd) = fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in rd.flatten() {
        if *remaining_entries == 0 {
            break;
        }
        *remaining_entries = remaining_entries.saturating_sub(1);
        let p = entry.path();
        if let Ok(ft) = entry.file_type() {
            if ft.is_file() {
                if let Ok(m) = entry.metadata() {
                    total = total.saturating_add(m.len());
                }
            } else if ft.is_dir() {
                total = total.saturating_add(bounded_dir_size(&p, max_depth - 1, remaining_entries));
            }
        }
    }
    total
}

fn parse_indexeddb_host(dir_name: &str) -> Option<String> {
    let stripped = dir_name
        .strip_prefix("https_")
        .or_else(|| dir_name.strip_prefix("http_"))?;
    let host_part = stripped.split("_0.").next()?;
    normalize_site_host(host_part)
}

fn measure_profile_storage(app_data_dir: &Path) -> ProfileStorageMetrics {
    let mut out = ProfileStorageMetrics::default();
    let profile_root = if app_data_dir.join("Default").exists() {
        app_data_dir.join("Default")
    } else {
        app_data_dir.to_path_buf()
    };
    let mut budget = 12_000usize;
    for sub in ["Cache", "Code Cache", "GPUCache", "DawnGraphiteCache", "DawnWebGPUCache"] {
        out.cache_bytes = out
            .cache_bytes
            .saturating_add(bounded_dir_size(&profile_root.join(sub), 5, &mut budget));
    }
    for sub in ["Network/Cookies", "Network/Cookies-journal", "Cookies", "Cookies-journal"] {
        if let Ok(meta) = fs::metadata(profile_root.join(sub)) {
            if meta.is_file() {
                out.cookies_bytes = out.cookies_bytes.saturating_add(meta.len());
            }
        }
    }
    for sub in ["Local Storage", "Session Storage", "WebStorage"] {
        out.local_storage_bytes = out
            .local_storage_bytes
            .saturating_add(bounded_dir_size(&profile_root.join(sub), 4, &mut budget));
    }
    out.service_worker_bytes =
        bounded_dir_size(&profile_root.join("Service Worker"), 5, &mut budget);

    let idb_dir = profile_root.join("IndexedDB");
    if let Ok(rd) = fs::read_dir(&idb_dir) {
        for entry in rd.flatten() {
            if budget == 0 {
                break;
            }
            let p = entry.path();
            let sz = bounded_dir_size(&p, 4, &mut budget);
            out.indexeddb_bytes = out.indexeddb_bytes.saturating_add(sz);
            if let Some(name) = entry.file_name().to_str() {
                if let Some(host) = parse_indexeddb_host(name) {
                    *out.per_host_storage_bytes.entry(host).or_insert(0) = out
                        .per_host_storage_bytes
                        .get(&host)
                        .copied()
                        .unwrap_or(0)
                        .saturating_add(sz);
                }
            }
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn handle_site_data_api(
    stream: &mut TcpStream,
    method: &str,
    path: &str,
    header_str: &str,
    body: &[u8],
    csrf_token: &str,
    app_data_dir: &Path,
    hs: &HistoryStoreModule,
    ps: &PasswordStoreModule,
    bs: &BookmarkStoreModule,
    tm: &TabManagerModule,
    ds: &DownloadStoreModule,
    ss: &SettingsStoreModule,
    actions: &Mutex<Vec<WebUiAction>>,
) {
    if !verify_webui_request(stream, header_str, csrf_token) {
        return;
    }
    match (method, path) {
        ("GET", "/api/site-data") => {
            #[derive(Default)]
            struct Agg {
                history_count: usize,
                history_bytes: u64,
                visit_count: u32,
                permission_count: usize,
                permission_bytes: u64,
                protocol_count: usize,
                protocol_bytes: u64,
                download_count: usize,
                download_bytes: u64,
                password_count: usize,
                password_bytes: u64,
                bookmark_count: usize,
                bookmark_bytes: u64,
                storage_bytes: u64,
                is_open: bool,
                last_active_unix: u64,
            }
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let disk = measure_profile_storage(app_data_dir);
            let mut map: HashMap<String, Agg> = HashMap::new();
            let mut total_history_bytes = 0u64;
            let mut total_download_bytes = 0u64;
            let mut total_saved_bytes = 0u64;

            for (host, sz) in disk.per_host_storage_bytes {
                let a = map.entry(host).or_default();
                a.storage_bytes = a.storage_bytes.saturating_add(sz);
            }
            for h in hs.list() {
                if let Some(host) = normalize_site_host(&h.url) {
                    let entry_bytes = (h.url.len() + h.title.len() + 64) as u64;
                    let a = map.entry(host).or_default();
                    a.history_count = a.history_count.saturating_add(1);
                    a.history_bytes = a.history_bytes.saturating_add(entry_bytes);
                    a.visit_count = a.visit_count.saturating_add(h.visit_count);
                    a.last_active_unix = a.last_active_unix.max(h.visited_at_unix);
                    total_history_bytes = total_history_bytes.saturating_add(entry_bytes);
                }
            }
            let settings = ss.get();
            for (origin, rules) in &settings.site_permissions {
                if let Some(host) = normalize_site_host(origin) {
                    let b: u64 = rules
                        .iter()
                        .map(|(k, v)| (k.len() + v.len() + 16) as u64)
                        .sum::<u64>()
                        + origin.len() as u64;
                    let a = map.entry(host).or_default();
                    a.permission_count = a.permission_count.saturating_add(rules.len().max(1));
                    a.permission_bytes = a.permission_bytes.saturating_add(b);
                    total_saved_bytes = total_saved_bytes.saturating_add(b);
                }
            }
            for entry in &settings.external_protocol_allowlist {
                let origin = entry.split('|').next().unwrap_or(entry);
                if let Some(host) = normalize_site_host(origin) {
                    let b = (entry.len() + 16) as u64;
                    let a = map.entry(host).or_default();
                    a.protocol_count = a.protocol_count.saturating_add(1);
                    a.protocol_bytes = a.protocol_bytes.saturating_add(b);
                    total_saved_bytes = total_saved_bytes.saturating_add(b);
                }
            }
            for d in ds.list() {
                if d.is_incognito {
                    continue;
                }
                let mut matched = HashSet::new();
                if let Some(h) = normalize_site_host(&d.url) {
                    matched.insert(h);
                }
                if let Some(h) = normalize_site_host(&d.original_url) {
                    matched.insert(h);
                }
                let ts = d.completed_at_unix.unwrap_or(d.started_at_unix);
                let sz = d.total_bytes.max(d.received_bytes).max(0) as u64;
                for host in matched {
                    let a = map.entry(host).or_default();
                    a.download_count = a.download_count.saturating_add(1);
                    a.download_bytes = a.download_bytes.saturating_add(sz);
                    a.last_active_unix = a.last_active_unix.max(ts);
                    total_download_bytes = total_download_bytes.saturating_add(sz);
                }
            }
            // Metadata counts only — never expose credentials or vault secrets.
            let (pw_counts, vault_unlocked) = ps.list_host_counts();
            for (host, count) in pw_counts {
                let est = (count as u64).saturating_mul(256);
                let a = map.entry(host).or_default();
                a.password_count = a.password_count.saturating_add(count);
                a.password_bytes = a.password_bytes.saturating_add(est);
                total_saved_bytes = total_saved_bytes.saturating_add(est);
            }
            for b in bs.list() {
                if let Some(host) = normalize_site_host(&b.url) {
                    let entry_bytes = (b.url.len() + b.title.len() + 64) as u64;
                    let a = map.entry(host).or_default();
                    a.bookmark_count = a.bookmark_count.saturating_add(1);
                    a.bookmark_bytes = a.bookmark_bytes.saturating_add(entry_bytes);
                    a.last_active_unix = a.last_active_unix.max(b.created_at_unix);
                    total_saved_bytes = total_saved_bytes.saturating_add(entry_bytes);
                }
            }
            for t in tm.list_tabs() {
                if t.is_incognito || is_internal_url(&t.url) || t.url.starts_with("about:") {
                    continue;
                }
                if let Some(host) = normalize_site_host(&t.url) {
                    let a = map.entry(host).or_default();
                    a.is_open = true;
                }
            }
            let items: Vec<serde_json::Value> = map
                .into_iter()
                .map(|(host, a)| {
                    let monogram = host
                        .strip_prefix("www.")
                        .unwrap_or(&host)
                        .chars()
                        .find(|c| c.is_ascii_alphanumeric())
                        .map(|c| c.to_ascii_uppercase().to_string())
                        .unwrap_or_else(|| "S".to_string());
                    let last_active_label = if a.last_active_unix > 0 {
                        format_rel(a.last_active_unix, now)
                    } else {
                        String::new()
                    };
                    let total_bytes = a
                        .storage_bytes
                        .saturating_add(a.history_bytes)
                        .saturating_add(a.permission_bytes)
                        .saturating_add(a.protocol_bytes)
                        .saturating_add(a.download_bytes)
                        .saturating_add(a.password_bytes)
                        .saturating_add(a.bookmark_bytes);
                    serde_json::json!({
                        "host": host,
                        "monogram": monogram,
                        "historyCount": a.history_count,
                        "historyBytes": a.history_bytes,
                        "visitCount": a.visit_count,
                        "permissionCount": a.permission_count,
                        "permissionBytes": a.permission_bytes,
                        "protocolCount": a.protocol_count,
                        "protocolBytes": a.protocol_bytes,
                        "downloadCount": a.download_count,
                        "downloadBytes": a.download_bytes,
                        "passwordCount": a.password_count,
                        "passwordBytes": a.password_bytes,
                        "bookmarkCount": a.bookmark_count,
                        "bookmarkBytes": a.bookmark_bytes,
                        "storageBytes": a.storage_bytes,
                        "totalBytes": total_bytes,
                        "isOpen": a.is_open,
                        "lastActiveUnix": a.last_active_unix,
                        "lastActiveLabel": last_active_label,
                    })
                })
                .collect();
            let site_storage_total = disk
                .local_storage_bytes
                .saturating_add(disk.indexeddb_bytes)
                .saturating_add(disk.service_worker_bytes);
            let grand_total = disk
                .cache_bytes
                .saturating_add(disk.cookies_bytes)
                .saturating_add(site_storage_total)
                .saturating_add(total_history_bytes)
                .saturating_add(total_saved_bytes);
            let json = serde_json::to_vec(&serde_json::json!({
                "darkMode": resolve_effective_dark_mode(&settings),
                "vaultUnlocked": vault_unlocked,
                "totalSites": items.len(),
                "storageSummary": {
                    "cacheBytes": disk.cache_bytes,
                    "cookiesBytes": disk.cookies_bytes,
                    "localStorageBytes": disk.local_storage_bytes,
                    "indexedDbBytes": disk.indexeddb_bytes,
                    "serviceWorkerBytes": disk.service_worker_bytes,
                    "siteStorageBytes": site_storage_total,
                    "historyBytes": total_history_bytes,
                    "downloadBytes": total_download_bytes,
                    "savedDataBytes": total_saved_bytes,
                    "totalBytes": grand_total,
                },
                "items": items,
            }))
            .unwrap_or_else(|_| b"{}".to_vec());
            write_private_response(stream, "200 OK", "application/json", &json);
        }
        ("POST", "/api/site-data/clear") => {
            let Ok(req) = serde_json::from_slice::<SiteDataClearReq>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid clear payload");
                return;
            };
            let mut valid_hosts = Vec::new();
            let mut seen = HashSet::new();
            for raw in &req.hosts {
                if let Some(h) = normalize_site_host(raw) {
                    if seen.insert(h.clone()) {
                        valid_hosts.push(h);
                    }
                }
            }
            if valid_hosts.is_empty() {
                write_json_err(
                    stream,
                    "400 Bad Request",
                    "Enter a valid domain name (no wildcards or internal URLs).",
                );
                return;
            }
            if !(req.clear_cookies
                || req.clear_storage
                || req.clear_history
                || req.clear_permissions
                || req.clear_protocols
                || req.clear_downloads
                || req.clear_passwords
                || req.clear_bookmarks)
            {
                write_json_err(stream, "400 Bad Request", "Select at least one data category to remove.");
                return;
            }
            let reply: WebUiReply<String> = Arc::new((Mutex::new(None), Condvar::new()));
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::ClearSiteData {
                    hosts: valid_hosts,
                    clear_cookies: req.clear_cookies,
                    clear_storage: req.clear_storage,
                    clear_history: req.clear_history,
                    clear_permissions: req.clear_permissions,
                    clear_protocols: req.clear_protocols,
                    clear_downloads: req.clear_downloads,
                    clear_passwords: req.clear_passwords,
                    clear_bookmarks: req.clear_bookmarks,
                    reply: reply.clone(),
                });
            }
            let message = wait_webui_reply(&reply, Duration::from_secs(3))
                .unwrap_or_else(|| "Site data clear request queued.".to_string());
            let json = serde_json::to_vec(&serde_json::json!({ "ok": true, "message": message }))
                .unwrap_or_else(|_| br#"{"ok":true}"#.to_vec());
            write_private_response(stream, "200 OK", "application/json", &json);
        }
        ("POST", "/api/site-data/clear-cache") => {
            let hosts = serde_json::from_slice::<SiteDataCacheReq>(body)
                .map(|r| {
                    let mut seen = HashSet::new();
                    let mut valid = Vec::new();
                    for raw in r.hosts {
                        if let Some(h) = normalize_site_host(&raw) {
                            if seen.insert(h.clone()) {
                                valid.push(h);
                            }
                        }
                    }
                    valid
                })
                .unwrap_or_default();
            let reply: WebUiReply<String> = Arc::new((Mutex::new(None), Condvar::new()));
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::ClearCacheOnly {
                    hosts,
                    reply: reply.clone(),
                });
            }
            let message = wait_webui_reply(&reply, Duration::from_secs(3))
                .unwrap_or_else(|| "Cache clear request queued.".to_string());
            let json = serde_json::to_vec(&serde_json::json!({ "ok": true, "message": message }))
                .unwrap_or_else(|_| br#"{"ok":true}"#.to_vec());
            write_private_response(stream, "200 OK", "application/json", &json);
        }
        ("POST", "/api/site-data/clear-cookies") => {
            let reply: WebUiReply<String> = Arc::new((Mutex::new(None), Condvar::new()));
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::ClearCookiesOnly {
                    reply: reply.clone(),
                });
            }
            let message = wait_webui_reply(&reply, Duration::from_secs(3))
                .unwrap_or_else(|| "Cookies clear request queued.".to_string());
            let json = serde_json::to_vec(&serde_json::json!({ "ok": true, "message": message }))
                .unwrap_or_else(|_| br#"{"ok":true}"#.to_vec());
            write_private_response(stream, "200 OK", "application/json", &json);
        }
        _ => write_json_err(stream, "404 Not Found", "Unknown site-data endpoint"),
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_settings_api(
    stream: &mut TcpStream,
    method: &str,
    path: &str,
    header_str: &str,
    body: &[u8],
    csrf_token: &str,
    ss: &SettingsStoreModule,
    actions: &Mutex<Vec<WebUiAction>>,
) {
    if !verify_webui_request(stream, header_str, csrf_token) {
        return;
    }
    let build_payload = |s: &BrowserSettings| {
        let browser_shortcuts: Vec<serde_json::Value> = default_browser_shortcuts()
            .into_iter()
            .map(|(id, label, default_sc)| {
                let effective = s
                    .custom_shortcuts
                    .get(id)
                    .filter(|v| !v.trim().is_empty())
                    .map(|v| v.as_str())
                    .unwrap_or(default_sc);
                serde_json::json!({
                    "id": id,
                    "label": label,
                    "shortcut": effective,
                    "defaultShortcut": default_sc,
                })
            })
            .collect();
        let mut obj = serde_json::Map::with_capacity(50);
        obj.insert("appVersion".to_string(), serde_json::json!(APP_VERSION));
        obj.insert("darkMode".to_string(), serde_json::json!(resolve_effective_dark_mode(s)));
        obj.insert("themeMode".to_string(), serde_json::json!(s.theme_mode));
        obj.insert("systemDarkMode".to_string(), serde_json::json!(detect_system_dark_mode()));
        obj.insert("accentColor".to_string(), serde_json::json!(s.accent_color));
        obj.insert("themeSurface".to_string(), serde_json::json!(s.theme_surface));
        obj.insert("uiDensity".to_string(), serde_json::json!(s.ui_density));
        obj.insert("cornerStyle".to_string(), serde_json::json!(s.corner_style));
        obj.insert("fontSize".to_string(), serde_json::json!(s.font_size.clamp(12, 16)));
        obj.insert("pageZoomDefault".to_string(), serde_json::json!(s.page_zoom_default));
        obj.insert("reduceMotion".to_string(), serde_json::json!(s.reduce_motion));
        obj.insert("highContrast".to_string(), serde_json::json!(s.high_contrast));
        obj.insert("developerMode".to_string(), serde_json::json!(s.developer_mode));
        obj.insert("defaultSearchEngine".to_string(), serde_json::json!(s.default_search_engine));
        obj.insert("showHomeButton".to_string(), serde_json::json!(s.show_home_button));
        obj.insert("showBookmarksBar".to_string(), serde_json::json!(s.show_bookmarks_bar));
        obj.insert("verticalTabs".to_string(), serde_json::json!(s.vertical_tabs));
        obj.insert("translateTargetLang".to_string(), serde_json::json!(s.translate_target_lang));
        obj.insert("forceDarkMode".to_string(), serde_json::json!(s.force_dark_mode));
        obj.insert("runInBackground".to_string(), serde_json::json!(s.run_in_background));
        obj.insert("passwordGeneratorEnabled".to_string(), serde_json::json!(s.password_generator_enabled));
        obj.insert("trackingPrevention".to_string(), serde_json::json!(s.tracking_prevention));
        obj.insert("doNotTrack".to_string(), serde_json::json!(s.do_not_track));
        obj.insert("blockThirdPartyCookies".to_string(), serde_json::json!(s.block_third_party_cookies));
        obj.insert("httpsOnlyMode".to_string(), serde_json::json!(s.https_only_mode));
        obj.insert("dohMode".to_string(), serde_json::json!(s.doh_mode));
        obj.insert("dohTemplate".to_string(), serde_json::json!(s.doh_template));
        obj.insert("proxyMode".to_string(), serde_json::json!(s.proxy_mode));
        obj.insert("proxyServer".to_string(), serde_json::json!(s.proxy_server));
        obj.insert("proxyBypass".to_string(), serde_json::json!(s.proxy_bypass));
        obj.insert("blockCookieBanners".to_string(), serde_json::json!(s.block_cookie_banners));
        obj.insert("webrtcProtection".to_string(), serde_json::json!(s.webrtc_protection));
        obj.insert("fingerprintProtection".to_string(), serde_json::json!(s.fingerprint_protection));
        obj.insert("hardwareAcceleration".to_string(), serde_json::json!(s.hardware_acceleration));
        obj.insert("memorySaverEnabled".to_string(), serde_json::json!(s.memory_saver_enabled));
        obj.insert("memorySaverTimeoutMinutes".to_string(), serde_json::json!(s.memory_saver_timeout_minutes));
        obj.insert("newtabBgOverlay".to_string(), serde_json::json!(s.newtab_bg_overlay));
        obj.insert("startupUrl".to_string(), serde_json::json!(s.startup_url));
        obj.insert("restoreTabsOnStartup".to_string(), serde_json::json!(s.restore_tabs_on_startup));
        obj.insert("downloadDir".to_string(), serde_json::json!(effective_download_dir(s).to_string_lossy().to_string()));
        obj.insert("customDownloadDir".to_string(), serde_json::json!(s.download_dir));
        obj.insert("askWhereToSave".to_string(), serde_json::json!(s.ask_where_to_save));
        obj.insert("sitePermissionsCount".to_string(), serde_json::json!(s.site_permissions.len()));
        obj.insert("externalProtocolsCount".to_string(), serde_json::json!(s.external_protocol_allowlist.len()));
        obj.insert("spellcheckEnabled".to_string(), serde_json::json!(s.spellcheck_enabled));
        obj.insert("spellcheckLanguage".to_string(), serde_json::json!(s.spellcheck_language));
        obj.insert("updateRepo".to_string(), serde_json::json!(s.update_repo));
        obj.insert("customShortcuts".to_string(), serde_json::json!(s.custom_shortcuts));
        obj.insert("browserShortcuts".to_string(), serde_json::json!(browser_shortcuts));
        serde_json::Value::Object(obj)
    };

    match (method, path) {
        ("GET", "/api/settings") => {
            let s = ss.get();
            let json = serde_json::to_vec(&build_payload(&s)).unwrap_or_else(|_| b"{}".to_vec());
            write_private_response(stream, "200 OK", "application/json", &json);
        }
        ("POST", "/api/settings/update") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid settings payload");
                return;
            };
            let mut dark_mode_changed = false;
            let mut privacy_changed = false;
            let mut engine_changed = false;
            let mut download_changed = false;
            let updated = ss.update(|s| {
                if let Some(mode) = v.get("themeMode").and_then(|x| x.as_str()) {
                    if matches!(mode, "light" | "dark" | "system") {
                        s.theme_mode = mode.to_string();
                        let next_dark = resolve_effective_dark_mode(s);
                        if s.dark_mode != next_dark {
                            s.dark_mode = next_dark;
                        }
                        dark_mode_changed = true;
                    }
                } else if let Some(b) = v.get("darkMode").and_then(|x| x.as_bool()) {
                    if s.dark_mode != b {
                        s.dark_mode = b;
                    }
                    s.theme_mode = if b { "dark".to_string() } else { "light".to_string() };
                    dark_mode_changed = true;
                }
                if let Some(ac) = v.get("accentColor").and_then(|x| x.as_str()) {
                    if matches!(ac, "blue" | "indigo" | "purple" | "pink" | "rose" | "orange" | "amber" | "green" | "teal")
                        && s.accent_color != ac
                    {
                        s.accent_color = ac.to_string();
                        dark_mode_changed = true;
                    }
                }
                if let Some(sf) = v.get("themeSurface").and_then(|x| x.as_str()) {
                    if matches!(sf, "default" | "graphite" | "slate" | "nord" | "warm")
                        && s.theme_surface != sf
                    {
                        s.theme_surface = sf.to_string();
                        dark_mode_changed = true;
                    }
                }
                if let Some(dn) = v.get("uiDensity").and_then(|x| x.as_str()) {
                    if matches!(dn, "compact" | "comfortable" | "spacious") && s.ui_density != dn {
                        s.ui_density = dn.to_string();
                        dark_mode_changed = true;
                    }
                }
                if let Some(cs) = v.get("cornerStyle").and_then(|x| x.as_str()) {
                    if matches!(cs, "sharp" | "rounded" | "pill") && s.corner_style != cs {
                        s.corner_style = cs.to_string();
                        dark_mode_changed = true;
                    }
                }
                if let Some(fsz) = v.get("fontSize").and_then(|x| x.as_u64()) {
                    let clamped = (fsz as u16).clamp(12, 16);
                    if s.font_size != clamped {
                        s.font_size = clamped;
                        dark_mode_changed = true;
                    }
                }
                if let Some(zm) = v.get("pageZoomDefault").and_then(|x| x.as_u64()) {
                    if matches!(zm, 75 | 90 | 100 | 110 | 125 | 150) {
                        s.page_zoom_default = zm as u16;
                    }
                }
                if let Some(b) = v.get("reduceMotion").and_then(|x| x.as_bool()) {
                    if s.reduce_motion != b {
                        s.reduce_motion = b;
                        dark_mode_changed = true;
                    }
                }
                if let Some(b) = v.get("highContrast").and_then(|x| x.as_bool()) {
                    if s.high_contrast != b {
                        s.high_contrast = b;
                        dark_mode_changed = true;
                    }
                }
                if let Some(b) = v.get("developerMode").and_then(|x| x.as_bool()) {
                    s.developer_mode = b;
                }
                if let Some(b) = v.get("showHomeButton").and_then(|x| x.as_bool()) {
                    s.show_home_button = b;
                }
                if let Some(b) = v.get("showBookmarksBar").and_then(|x| x.as_bool()) {
                    s.show_bookmarks_bar = b;
                }
                if let Some(b) = v.get("verticalTabs").and_then(|x| x.as_bool()) {
                    s.vertical_tabs = b;
                }
                if let Some(lang) = v.get("translateTargetLang").and_then(|x| x.as_str()) {
                    if matches!(lang, "en" | "bn" | "hi" | "ar" | "es" | "fr" | "de" | "ja" | "zh-CN" | "ru" | "pt" | "ko") {
                        s.translate_target_lang = lang.to_string();
                    }
                }
                if let Some(b) = v.get("forceDarkMode").and_then(|x| x.as_bool()) {
                    if s.force_dark_mode != b {
                        s.force_dark_mode = b;
                        privacy_changed = true;
                    }
                }
                if let Some(b) = v.get("runInBackground").and_then(|x| x.as_bool()) {
                    s.run_in_background = b;
                }
                if let Some(b) = v.get("passwordGeneratorEnabled").and_then(|x| x.as_bool()) {
                    if s.password_generator_enabled != b {
                        s.password_generator_enabled = b;
                        privacy_changed = true;
                    }
                }
                if let Some(b) = v.get("newtabBgOverlay").and_then(|x| x.as_bool()) {
                    if s.newtab_bg_overlay != b {
                        s.newtab_bg_overlay = b;
                        dark_mode_changed = true;
                    }
                }
                if let Some(eng) = v.get("defaultSearchEngine").and_then(|x| x.as_str()) {
                    if matches!(eng, "duckduckgo" | "google" | "bing" | "brave" | "ecosia" | "startpage" | "kagi") {
                        if s.default_search_engine != eng {
                            s.default_search_engine = eng.to_string();
                            engine_changed = true;
                        }
                    }
                }
                if let Some(tp) = v.get("trackingPrevention").and_then(|x| x.as_str()) {
                    if matches!(tp, "basic" | "balanced" | "strict") && s.tracking_prevention != tp {
                        s.tracking_prevention = tp.to_string();
                        privacy_changed = true;
                    }
                }
                if let Some(b) = v.get("doNotTrack").and_then(|x| x.as_bool()) {
                    if s.do_not_track != b {
                        s.do_not_track = b;
                        privacy_changed = true;
                    }
                }
                if let Some(b) = v.get("blockThirdPartyCookies").and_then(|x| x.as_bool()) {
                    if s.block_third_party_cookies != b {
                        s.block_third_party_cookies = b;
                        privacy_changed = true;
                    }
                }
                if let Some(b) = v.get("httpsOnlyMode").and_then(|x| x.as_bool()) {
                    if s.https_only_mode != b {
                        s.https_only_mode = b;
                        privacy_changed = true;
                    }
                }
                if let Some(dm) = v.get("dohMode").and_then(|x| x.as_str()) {
                    let norm = dm.trim().to_ascii_lowercase();
                    if matches!(norm.as_str(), "off" | "automatic" | "secure") && s.doh_mode != norm {
                        s.doh_mode = norm;
                        privacy_changed = true;
                    }
                }
                if let Some(dt) = v.get("dohTemplate").and_then(|x| x.as_str()) {
                    let clean = crate::modules::settings_store::sanitize_doh_template(dt);
                    if s.doh_template != clean {
                        s.doh_template = clean;
                        privacy_changed = true;
                    }
                }
                if let Some(pm) = v.get("proxyMode").and_then(|x| x.as_str()) {
                    let norm = pm.trim().to_ascii_lowercase();
                    if matches!(norm.as_str(), "system" | "direct" | "custom") && s.proxy_mode != norm {
                        s.proxy_mode = norm;
                        privacy_changed = true;
                    }
                }
                if let Some(ps) = v.get("proxyServer").and_then(|x| x.as_str()) {
                    let clean = crate::modules::settings_store::sanitize_proxy_value(ps);
                    if s.proxy_server != clean {
                        s.proxy_server = clean;
                        privacy_changed = true;
                    }
                }
                if let Some(pb) = v.get("proxyBypass").and_then(|x| x.as_str()) {
                    let clean = crate::modules::settings_store::sanitize_proxy_value(pb);
                    if s.proxy_bypass != clean {
                        s.proxy_bypass = clean;
                        privacy_changed = true;
                    }
                }
                if let Some(b) = v.get("blockCookieBanners").and_then(|x| x.as_bool()) {
                    if s.block_cookie_banners != b {
                        s.block_cookie_banners = b;
                        privacy_changed = true;
                    }
                }
                if let Some(b) = v.get("webrtcProtection").and_then(|x| x.as_bool()) {
                    if s.webrtc_protection != b {
                        s.webrtc_protection = b;
                        privacy_changed = true;
                    }
                }
                if let Some(b) = v.get("fingerprintProtection").and_then(|x| x.as_bool()) {
                    if s.fingerprint_protection != b {
                        s.fingerprint_protection = b;
                        privacy_changed = true;
                    }
                }
                if let Some(b) = v.get("restoreTabsOnStartup").and_then(|x| x.as_bool()) {
                    s.restore_tabs_on_startup = b;
                }
                if let Some(raw_url) = v.get("startupUrl").and_then(|x| x.as_str()) {
                    let trimmed = raw_url.trim();
                    let next = if trimmed.is_empty() {
                        internal_url("start")
                    } else if is_safe_open_url(trimmed) {
                        trimmed.to_string()
                    } else {
                        s.startup_url.clone()
                    };
                    s.startup_url = next;
                }
                if let Some(b) = v.get("askWhereToSave").and_then(|x| x.as_bool()) {
                    if s.ask_where_to_save != b {
                        s.ask_where_to_save = b;
                        download_changed = true;
                    }
                }
                if let Some(b) = v.get("spellcheckEnabled").and_then(|x| x.as_bool()) {
                    if s.spellcheck_enabled != b {
                        s.spellcheck_enabled = b;
                        engine_changed = true;
                    }
                }
                if let Some(lang) = v.get("spellcheckLanguage").and_then(|x| x.as_str()) {
                    let trimmed = lang.trim();
                    if matches!(
                        trimmed,
                        "en-US" | "en-GB" | "bn-BD" | "hi-IN" | "es-ES" | "fr-FR" | "de-DE" | "pt-BR" | "ja-JP" | "zh-CN" | "ar"
                    ) && s.spellcheck_language != trimmed
                    {
                        s.spellcheck_language = trimmed.to_string();
                        engine_changed = true;
                    }
                }
                if let Some(repo) = v.get("updateRepo").and_then(|x| x.as_str()) {
                    let cleaned = repo.trim().trim_matches('/').to_string();
                    if s.update_repo != cleaned && cleaned.len() <= 160 {
                        s.update_repo = cleaned;
                    }
                }
                if let Some(b) = v.get("hardwareAcceleration").and_then(|x| x.as_bool()) {
                    if s.hardware_acceleration != b {
                        s.hardware_acceleration = b;
                    }
                }
                if let Some(b) = v.get("memorySaverEnabled").and_then(|x| x.as_bool()) {
                    if s.memory_saver_enabled != b {
                        s.memory_saver_enabled = b;
                    }
                }
                if let Some(m) = v.get("memorySaverTimeoutMinutes").and_then(|x| x.as_u64()) {
                    if matches!(m, 5 | 15 | 30 | 60) {
                        s.memory_saver_timeout_minutes = m as u16;
                    }
                }
            });
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::SettingsUpdated {
                    dark_mode_changed,
                    privacy_changed,
                    engine_changed,
                    download_changed,
                });
            }
            let json = serde_json::to_vec(&serde_json::json!({
                "ok": true,
                "settings": build_payload(&updated),
            }))
            .unwrap_or_else(|_| br#"{"ok":true}"#.to_vec());
            write_private_response(stream, "200 OK", "application/json", &json);
        }
        ("POST", "/api/settings/reset-appearance") => {
            let updated = ss.update(reset_appearance_defaults);
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::SettingsUpdated {
                    dark_mode_changed: true,
                    privacy_changed: false,
                    engine_changed: false,
                    download_changed: false,
                });
            }
            let json = serde_json::to_vec(&serde_json::json!({
                "ok": true,
                "settings": build_payload(&updated),
            }))
            .unwrap_or_else(|_| br#"{"ok":true}"#.to_vec());
            write_private_response(stream, "200 OK", "application/json", &json);
        }
        ("GET", "/api/settings/default-browser") => {
            let is_default = crate::modules::default_browser::is_default_browser();
            let json = serde_json::to_vec(&serde_json::json!({
                "ok": true,
                "isDefault": is_default,
                "supported": cfg!(target_os = "windows"),
            }))
            .unwrap_or_else(|_| br#"{"ok":true,"isDefault":false}"#.to_vec());
            write_private_response(stream, "200 OK", "application/json", &json);
        }
        ("POST", "/api/settings/default-browser") => {
            match crate::modules::default_browser::register_default_browser() {
                Ok(()) => {
                    let _ = crate::modules::default_browser::open_windows_default_apps_settings();
                    write_private_response(
                        stream,
                        "200 OK",
                        "application/json",
                        br#"{"ok":true,"message":"Aurora Browser registered. Choose Aurora Browser in Windows Default Apps."}"#,
                    );
                }
                Err(e) => {
                    write_json_err(stream, "400 Bad Request", &e);
                }
            }
        }
        ("POST", "/api/settings/reset-permissions") => {
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::ResetSitePermissions);
            }
            write_private_response(
                stream,
                "200 OK",
                "application/json",
                br#"{"ok":true,"message":"Reset all saved site permissions."}"#,
            );
        }
        ("POST", "/api/settings/reset-protocols") => {
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::ResetExternalProtocols);
            }
            write_private_response(
                stream,
                "200 OK",
                "application/json",
                br#"{"ok":true,"message":"Reset all remembered external app permissions."}"#,
            );
        }
        ("POST", "/api/settings/pick-download-dir") => {
            let reply: WebUiReply<Option<String>> = Arc::new((Mutex::new(None), Condvar::new()));
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::PickDownloadDir {
                    reply: reply.clone(),
                });
            }
            let picked = wait_webui_reply(&reply, Duration::from_secs(60)).flatten();
            let s = ss.get();
            let json = serde_json::to_vec(&serde_json::json!({
                "ok": true,
                "picked": picked,
                "downloadDir": effective_download_dir(&s).to_string_lossy().to_string(),
            }))
            .unwrap_or_else(|_| br#"{"ok":true}"#.to_vec());
            write_private_response(stream, "200 OK", "application/json", &json);
        }
        ("POST", "/api/settings/reset-download-dir") => {
            let updated = ss.update(|s| s.download_dir.clear());
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::SettingsUpdated {
                    dark_mode_changed: false,
                    privacy_changed: false,
                    engine_changed: false,
                    download_changed: true,
                });
            }
            let json = serde_json::to_vec(&serde_json::json!({
                "ok": true,
                "downloadDir": effective_download_dir(&updated).to_string_lossy().to_string(),
            }))
            .unwrap_or_else(|_| br#"{"ok":true}"#.to_vec());
            write_private_response(stream, "200 OK", "application/json", &json);
        }
        ("POST", "/api/settings/open-downloads-folder") => {
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::OpenDownloadsFolder);
            }
            write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
        }
        ("POST", "/api/settings/open-clear-data") => {
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::OpenClearBrowsingData);
            }
            write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
        }
        ("POST", "/api/settings/clear-all-data") => {
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::ClearBrowsingDataAll);
            }
            write_private_response(
                stream,
                "200 OK",
                "application/json",
                br#"{"ok":true,"message":"Cleared browsing history, cookies, and cached site storage."}"#,
            );
        }
        ("POST", "/api/settings/shortcut") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid shortcut payload");
                return;
            };
            let id = v
                .get("id")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let shortcut = v
                .get("shortcut")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if id.is_empty()
                || !default_browser_shortcuts()
                    .iter()
                    .any(|(known_id, _, _)| *known_id == id.as_str())
            {
                write_json_err(stream, "400 Bad Request", "Unknown shortcut id");
                return;
            }
            let updated = if shortcut.is_empty() {
                if let Ok(mut q) = actions.lock() {
                    q.push(WebUiAction::ResetBrowserShortcut { id: id.clone() });
                }
                ss.set_browser_shortcut(&id, None)
            } else {
                if let Ok(mut q) = actions.lock() {
                    q.push(WebUiAction::SaveBrowserShortcut {
                        id: id.clone(),
                        shortcut: shortcut.clone(),
                    });
                }
                ss.set_browser_shortcut(&id, Some(shortcut))
            };
            let json = serde_json::to_vec(&serde_json::json!({
                "ok": true,
                "settings": build_payload(&updated),
            }))
            .unwrap_or_else(|_| br#"{"ok":true}"#.to_vec());
            write_private_response(stream, "200 OK", "application/json", &json);
        }
        ("GET", "/api/settings/updater-status") => {
            let json = serde_json::to_vec(&get_updater_snapshot_json())
                .unwrap_or_else(|_| br#"{"phase":"idle"}"#.to_vec());
            write_private_response(stream, "200 OK", "application/json", &json);
        }
        ("POST", "/api/settings/updater-check") => {
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::CheckUpdates);
            }
            write_private_response(
                stream,
                "200 OK",
                "application/json",
                br#"{"ok":true,"message":"Checking GitHub Releases for updates..."}"#,
            );
        }
        ("POST", "/api/settings/updater-download") => {
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::DownloadUpdate);
            }
            write_private_response(
                stream,
                "200 OK",
                "application/json",
                br#"{"ok":true,"message":"Starting update download..."}"#,
            );
        }
        ("POST", "/api/settings/updater-install") => {
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::InstallUpdate);
            }
            write_private_response(
                stream,
                "200 OK",
                "application/json",
                br#"{"ok":true,"message":"Launching verified installer..."}"#,
            );
        }
        ("POST", "/api/settings/data-transfer") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid data transfer payload");
                return;
            };
            let kind = v.get("kind").and_then(|x| x.as_str()).unwrap_or("");
            let action = match kind {
                "import_bookmarks" => Some((WebUiAction::ImportBookmarks, "Opening bookmark import dialog...")),
                "export_bookmarks_html" => Some((WebUiAction::ExportBookmarksHtml, "Opening HTML export dialog...")),
                "export_bookmarks_json" => Some((WebUiAction::ExportBookmarksJson, "Opening JSON export dialog...")),
                "export_history_json" => Some((WebUiAction::ExportHistoryJson, "Opening history JSON export dialog...")),
                "export_history_csv" => Some((WebUiAction::ExportHistoryCsv, "Opening history CSV export dialog...")),
                "import_history_json" => Some((WebUiAction::ImportHistoryJson, "Opening history import dialog...")),
                "import_passwords_csv" => Some((WebUiAction::ImportPasswordsCsv, "Opening password CSV import dialog...")),
                "export_passwords_csv" => Some((WebUiAction::ExportPasswordsCsv, "Opening password CSV export dialog...")),
                _ => None,
            };
            let Some((act, msg)) = action else {
                write_json_err(stream, "400 Bad Request", "Unknown data transfer kind");
                return;
            };
            if let Ok(mut q) = actions.lock() {
                q.push(act);
            }
            let json = serde_json::to_vec(&serde_json::json!({
                "ok": true,
                "message": msg,
            }))
            .unwrap_or_else(|_| br#"{"ok":true}"#.to_vec());
            write_private_response(stream, "200 OK", "application/json", &json);
        }
        ("POST", "/api/settings/performance-action") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid performance action payload");
                return;
            };
            let kind = v.get("kind").and_then(|x| x.as_str()).unwrap_or("");
            let action = match kind {
                "sleep_inactive_tabs" => Some((WebUiAction::SleepInactiveTabs, "Sleeping inactive tabs...")),
                "save_pdf" => Some((WebUiAction::SavePagePdf, "Opening Save as PDF dialog...")),
                "capture_screenshot" => Some((WebUiAction::CaptureScreenshot, "Opening Screenshot save dialog...")),
                "toggle_reader_mode" => Some((WebUiAction::ToggleReaderMode, "Toggling Reading Mode...")),
                "add_reading_list" => Some((WebUiAction::AddToReadingList, "Saving current page to Reading List...")),
                _ => None,
            };
            let Some((act, msg)) = action else {
                write_json_err(stream, "400 Bad Request", "Unknown performance action");
                return;
            };
            if let Ok(mut q) = actions.lock() {
                q.push(act);
            }
            let json = serde_json::to_vec(&serde_json::json!({
                "ok": true,
                "message": msg,
            }))
            .unwrap_or_else(|_| br#"{"ok":true}"#.to_vec());
            write_private_response(stream, "200 OK", "application/json", &json);
        }
        _ => write_json_err(stream, "404 Not Found", "Unknown settings endpoint"),
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_newtab_api(
    stream: &mut TcpStream,
    method: &str,
    path: &str,
    header_str: &str,
    body: &[u8],
    csrf_token: &str,
    ss: &SettingsStoreModule,
    app_data_dir: &Path,
    wallpaper_epoch: &AtomicU64,
    actions: &Mutex<Vec<WebUiAction>>,
) {
    if !verify_webui_request(stream, header_str, csrf_token) {
        return;
    }
    let build_state = |s: &crate::modules::settings_store::BrowserSettings| {
        let wp_v = wallpaper_epoch.load(Ordering::Relaxed);
        let active_recent_id = if s.newtab_bg_preset == "image" {
            active_recent_wallpaper_id(s)
        } else {
            String::new()
        };
        let active_path_exists = !s.newtab_bg_image_path.trim().is_empty()
            && Path::new(&s.newtab_bg_image_path).exists();
        let custom_exists = app_data_dir.join("newtab-wallpaper.jpg").exists();
        let has_custom = custom_exists || active_path_exists;
        let effective_preset = if (s.newtab_bg_preset == "image" && !has_custom)
            || (!is_valid_bg_preset(&s.newtab_bg_preset))
        {
            "default".to_string()
        } else {
            s.newtab_bg_preset.clone()
        };
        let bg_image_url = if is_builtin_wallpaper_preset(&effective_preset) {
            format!("/wallpapers/{}", effective_preset)
        } else if effective_preset == "image" && !active_recent_id.is_empty() {
            format!("/wallpapers/recent/{}?v={}", active_recent_id, wp_v)
        } else if effective_preset == "image" && has_custom {
            format!("/wallpapers/custom?v={}", wp_v)
        } else {
            String::new()
        };
        let recent_wallpapers: Vec<serde_json::Value> = s
            .recent_wallpapers
            .iter()
            .filter(|item| {
                recent_wallpaper_path(app_data_dir, &item.id)
                    .map(|p| p.exists())
                    .unwrap_or(false)
            })
            .take(WALLPAPER_MAX_RECENT)
            .map(|item| {
                serde_json::json!({
                    "id": item.id,
                    "url": format!("/wallpapers/recent/{}", item.id),
                    "thumbUrl": format!("/wallpapers/recent/thumbs/{}", item.id),
                })
            })
            .collect();
        let shortcuts: Vec<serde_json::Value> = s
            .newtab_shortcuts
            .iter()
            .map(|sc| {
                let monogram = sc
                    .title
                    .chars()
                    .find(|c| c.is_alphanumeric())
                    .map(|c| c.to_ascii_uppercase().to_string())
                    .unwrap_or_else(|| "S".to_string());
                let lower_url = sc.url.trim().to_ascii_lowercase();
                let icon_url = if lower_url.starts_with("http://") || lower_url.starts_with("https://") {
                    format!("/api/site-icon?url={}", percent_encode_component(&sc.url))
                } else {
                    String::new()
                };
                serde_json::json!({
                    "id": sc.id,
                    "title": sc.title,
                    "url": sc.url,
                    "monogram": monogram,
                    "iconUrl": icon_url,
                    "color": format!("rgb({},{},{})", sc.accent_rgb.0, sc.accent_rgb.1, sc.accent_rgb.2),
                })
            })
            .collect();
        serde_json::json!({
            "darkMode": resolve_effective_dark_mode(&s),
            "defaultSearchEngine": s.default_search_engine,
            "bgPreset": effective_preset,
            "bgOverlay": s.newtab_bg_overlay,
            "hasCustomImage": effective_preset == "image" && has_custom,
            "activeRecentId": active_recent_id,
            "recentWallpapers": recent_wallpapers,
            "maxRecentWallpapers": WALLPAPER_MAX_RECENT,
            "bgImageUrl": bg_image_url,
            "wallpaperEpoch": wp_v,
            "shortcuts": shortcuts,
            "maxShortcuts": MAX_NEWTAB_SHORTCUTS,
        })
    };

    match (method, path) {
        ("GET", "/api/newtab") => {
            let mut s = ss.get();
            if prune_and_migrate_recent_wallpapers(app_data_dir, &mut s) {
                s = ss.update(|cur| {
                    prune_and_migrate_recent_wallpapers(app_data_dir, cur);
                });
            }
            let json = serde_json::to_vec(&build_state(&s)).unwrap_or_else(|_| b"{}".to_vec());
            write_private_response(stream, "200 OK", "application/json", &json);
        }
        ("POST", "/api/newtab/search") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid search payload");
                return;
            };
            let query = v.get("query").and_then(|x| x.as_str()).unwrap_or("").trim();
            if query.is_empty() {
                write_private_response(stream, "200 OK", "application/json", br#"{"ok":false}"#);
                return;
            }
            let engine = ss.get().default_search_engine;
            let target = normalize_omnibox_input_with_engine(query, &engine);
            if is_safe_open_url(&target) {
                if let Ok(mut q) = actions.lock() {
                    q.push(WebUiAction::OpenUrl {
                        url: target,
                        new_tab: false,
                    });
                }
            }
            write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
        }
        ("POST", "/api/newtab/background") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid background payload");
                return;
            };
            let clear_custom = v.get("clearCustom").and_then(|x| x.as_bool()).unwrap_or(false);
            let preset = v.get("preset").and_then(|x| x.as_str()).unwrap_or("default");
            if clear_custom {
                remove_old_wallpaper_files(app_data_dir);
                wallpaper_epoch.fetch_add(1, Ordering::Relaxed);
                let updated = ss.update(|s| {
                    s.newtab_bg_preset = "default".to_string();
                    s.newtab_bg_image_path.clear();
                });
                if let Ok(mut q) = actions.lock() {
                    q.push(WebUiAction::WallpaperChanged);
                }
                let json = serde_json::to_vec(&serde_json::json!({ "ok": true, "state": build_state(&updated) }))
                    .unwrap_or_else(|_| br#"{"ok":true}"#.to_vec());
                write_private_response(stream, "200 OK", "application/json", &json);
                return;
            }
            if !is_valid_bg_preset(preset) {
                write_json_err(stream, "400 Bad Request", "Unsupported background preset");
                return;
            }
            let updated = ss.update(|s| {
                s.newtab_bg_preset = preset.to_string();
            });
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::WallpaperChanged);
            }
            let json = serde_json::to_vec(&serde_json::json!({ "ok": true, "state": build_state(&updated) }))
                .unwrap_or_else(|_| br#"{"ok":true}"#.to_vec());
            write_private_response(stream, "200 OK", "application/json", &json);
        }
        ("POST", "/api/newtab/upload") => {
            if body.is_empty() {
                write_json_err(stream, "400 Bad Request", "Empty image upload");
                return;
            }
            let existing = ss.get().recent_wallpapers;
            match save_recent_wallpaper_bytes(body, app_data_dir, &existing) {
                Ok((entry, recent)) => {
                    wallpaper_epoch.fetch_add(1, Ordering::Relaxed);
                    let updated = ss.update(|s| {
                        s.newtab_bg_image_path = entry.path;
                        s.newtab_bg_preset = "image".to_string();
                        s.recent_wallpapers = recent;
                    });
                    if let Ok(mut q) = actions.lock() {
                        q.push(WebUiAction::WallpaperChanged);
                    }
                    let json = serde_json::to_vec(&serde_json::json!({ "ok": true, "state": build_state(&updated) }))
                        .unwrap_or_else(|_| br#"{"ok":true}"#.to_vec());
                    write_private_response(stream, "200 OK", "application/json", &json);
                }
                Err(e) => write_json_err(stream, "400 Bad Request", &e),
            }
        }
        ("POST", "/api/newtab/recent/select") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid recent wallpaper payload");
                return;
            };
            let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("").trim();
            let existing = ss.get().recent_wallpapers;
            match activate_recent_wallpaper(id, app_data_dir, &existing) {
                Ok(dest_path) => {
                    wallpaper_epoch.fetch_add(1, Ordering::Relaxed);
                    let dest_str = dest_path.to_string_lossy().to_string();
                    let updated = ss.update(|s| {
                        s.newtab_bg_image_path = dest_str;
                        s.newtab_bg_preset = "image".to_string();
                    });
                    if let Ok(mut q) = actions.lock() {
                        q.push(WebUiAction::WallpaperChanged);
                    }
                    let json = serde_json::to_vec(&serde_json::json!({ "ok": true, "state": build_state(&updated) }))
                        .unwrap_or_else(|_| br#"{"ok":true}"#.to_vec());
                    write_private_response(stream, "200 OK", "application/json", &json);
                }
                Err(e) => write_json_err(stream, "404 Not Found", &e),
            }
        }
        ("POST", "/api/newtab/recent/remove") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid recent wallpaper payload");
                return;
            };
            let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("").trim();
            let updated = ss.update(|s| {
                remove_recent_wallpaper(id, app_data_dir, s);
            });
            wallpaper_epoch.fetch_add(1, Ordering::Relaxed);
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::WallpaperChanged);
            }
            let json = serde_json::to_vec(&serde_json::json!({ "ok": true, "state": build_state(&updated) }))
                .unwrap_or_else(|_| br#"{"ok":true}"#.to_vec());
            write_private_response(stream, "200 OK", "application/json", &json);
        }
        ("POST", "/api/newtab/pick-wallpaper") => {
            let reply: WebUiReply<Result<String, String>> =
                Arc::new((Mutex::new(None), Condvar::new()));
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::PickWallpaperImage {
                    reply: reply.clone(),
                });
            }
            let res = wait_webui_reply(&reply, Duration::from_secs(60));
            if let Some(Ok(_)) = res {
                wallpaper_epoch.fetch_add(1, Ordering::Relaxed);
            }
            let s = ss.get();
            let err_msg = match res {
                Some(Err(e)) => Some(e),
                _ => None,
            };
            let json = serde_json::to_vec(&serde_json::json!({
                "ok": err_msg.is_none(),
                "error": err_msg,
                "state": build_state(&s),
            }))
            .unwrap_or_else(|_| br#"{"ok":true}"#.to_vec());
            write_private_response(stream, "200 OK", "application/json", &json);
        }
        ("POST", "/api/newtab/shortcuts/add") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid shortcut payload");
                return;
            };
            let title = v.get("title").and_then(|x| x.as_str()).unwrap_or("");
            let url = v.get("url").and_then(|x| x.as_str()).unwrap_or("");
            let lower = url.trim().to_ascii_lowercase();
            if lower.is_empty()
                || lower.starts_with("javascript:")
                || lower.starts_with("vbscript:")
                || lower.starts_with("data:")
                || lower.starts_with("file:")
            {
                write_json_err(stream, "400 Bad Request", "Enter a valid website URL.");
                return;
            }
            let updated = ss.add_shortcut(title, url);
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::UiDirty {
                    persist_session: false,
                });
            }
            let json = serde_json::to_vec(&serde_json::json!({ "ok": true, "state": build_state(&updated) }))
                .unwrap_or_else(|_| br#"{"ok":true}"#.to_vec());
            write_private_response(stream, "200 OK", "application/json", &json);
        }
        ("POST", "/api/newtab/shortcuts/update") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid shortcut payload");
                return;
            };
            let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("").trim();
            let title = v.get("title").and_then(|x| x.as_str()).unwrap_or("");
            let url = v.get("url").and_then(|x| x.as_str()).unwrap_or("");
            let lower = url.trim().to_ascii_lowercase();
            if id.is_empty() {
                write_json_err(stream, "400 Bad Request", "Missing shortcut id.");
                return;
            }
            if lower.is_empty()
                || lower.starts_with("javascript:")
                || lower.starts_with("vbscript:")
                || lower.starts_with("data:")
                || lower.starts_with("file:")
            {
                write_json_err(stream, "400 Bad Request", "Enter a valid website URL.");
                return;
            }
            let updated = ss.update_shortcut(id, title, url);
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::UiDirty {
                    persist_session: false,
                });
            }
            let json = serde_json::to_vec(&serde_json::json!({ "ok": true, "state": build_state(&updated) }))
                .unwrap_or_else(|_| br#"{"ok":true}"#.to_vec());
            write_private_response(stream, "200 OK", "application/json", &json);
        }
        ("POST", "/api/newtab/shortcuts/remove") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid shortcut payload");
                return;
            };
            let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("");
            let updated = ss.remove_shortcut(id);
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::UiDirty {
                    persist_session: false,
                });
            }
            let json = serde_json::to_vec(&serde_json::json!({ "ok": true, "state": build_state(&updated) }))
                .unwrap_or_else(|_| br#"{"ok":true}"#.to_vec());
            write_private_response(stream, "200 OK", "application/json", &json);
        }
        ("POST", "/api/newtab/shortcuts/reset") => {
            let updated = ss.reset_shortcuts();
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::UiDirty {
                    persist_session: false,
                });
            }
            let json = serde_json::to_vec(&serde_json::json!({ "ok": true, "state": build_state(&updated) }))
                .unwrap_or_else(|_| br#"{"ok":true}"#.to_vec());
            write_private_response(stream, "200 OK", "application/json", &json);
        }
        _ => write_json_err(stream, "404 Not Found", "Unknown newtab endpoint"),
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_downloads_api(
    stream: &mut TcpStream,
    method: &str,
    path: &str,
    header_str: &str,
    body: &[u8],
    csrf_token: &str,
    ds: &DownloadStoreModule,
    ss: &SettingsStoreModule,
    actions: &Mutex<Vec<WebUiAction>>,
) {
    if !verify_webui_request(stream, header_str, csrf_token) {
        return;
    }

    match (method, path) {
        ("GET", "/api/downloads") => {
            let s = ss.get();
            let list = ds.list();
            let mut active_count = 0usize;
            let mut queued_count = 0usize;
            let mut completed_count = 0usize;
            let mut total_speed: i64 = 0;

            let items: Vec<serde_json::Value> = list
                .iter()
                .map(|rec| {
                    if rec.status == "in_progress" {
                        active_count += 1;
                        total_speed += rec.speed_bps.max(0);
                    } else if rec.status == "queued" {
                        queued_count += 1;
                    } else if rec.status == "completed" {
                        completed_count += 1;
                    }
                    let file_exists = !rec.save_path.trim().is_empty() && Path::new(&rec.save_path).exists();
                    let speed_label = if rec.status == "in_progress" {
                        format_speed(rec.speed_bps)
                    } else {
                        String::new()
                    };
                    let eta_label = if rec.status == "in_progress" {
                        format_eta(rec.received_bytes, rec.total_bytes, rec.speed_bps)
                    } else {
                        String::new()
                    };
                    let chunks: Vec<serde_json::Value> = rec
                        .chunks
                        .iter()
                        .map(|c| {
                            serde_json::json!({
                                "index": c.index,
                                "start": c.start,
                                "end": c.end,
                                "downloaded": c.downloaded,
                                "state": c.state,
                            })
                        })
                        .collect();
                    serde_json::json!({
                        "id": rec.id,
                        "filename": rec.filename,
                        "url": rec.url,
                        "originalUrl": rec.original_url,
                        "savePath": rec.save_path,
                        "totalBytes": rec.total_bytes,
                        "receivedBytes": rec.received_bytes,
                        "percent": rec.percent,
                        "speedBps": rec.speed_bps,
                        "speedLabel": speed_label,
                        "etaLabel": eta_label,
                        "status": rec.status,
                        "errorMessage": rec.error_message,
                        "mode": if rec.mode.is_empty() { if rec.cef_id.is_some() { "cef" } else { "stream" } } else { rec.mode.as_str() },
                        "connections": rec.connections.max(1),
                        "supportsRange": rec.supports_range,
                        "smartReason": rec.smart_reason,
                        "fileExists": file_exists,
                        "chunks": chunks,
                    })
                })
                .collect();

            let net_snap = network_snapshot(s.download_max_parallel_files, s.download_smart_parallel);
            let payload = serde_json::json!({
                "darkMode": resolve_effective_dark_mode(&s),
                "downloadDir": effective_download_dir(&s).to_string_lossy().to_string(),
                "maxConnections": s.download_max_connections,
                "autoChunk": s.download_auto_chunk,
                "smartParallel": s.download_smart_parallel,
                "maxParallelFiles": s.download_max_parallel_files,
                "networkSpeedBps": net_snap.speed_bps,
                "networkSpeedLabel": net_snap.speed_label,
                "networkRttMs": net_snap.rtt_ms,
                "networkTier": net_snap.tier_label,
                "effectiveParallelLimit": net_snap.parallel_limit,
                "activeCount": active_count,
                "queuedCount": queued_count,
                "completedCount": completed_count,
                "totalSpeedBps": total_speed,
                "totalSpeedLabel": if total_speed > 0 { format_speed(total_speed) } else { format!("{}/s", format_bytes(0)) },
                "items": items,
            });
            let json = serde_json::to_vec(&payload).unwrap_or_else(|_| b"{}".to_vec());
            write_private_response(stream, "200 OK", "application/json", &json);
        }
        ("POST", "/api/downloads/add") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid download payload");
                return;
            };
            let raw_url = v.get("url").and_then(|x| x.as_str()).unwrap_or("").trim();
            let lower = raw_url.to_ascii_lowercase();
            if raw_url.is_empty()
                || (!lower.starts_with("http://") && !lower.starts_with("https://"))
            {
                write_json_err(stream, "400 Bad Request", "Enter a valid HTTP/HTTPS file URL.");
                return;
            }
            let connections = v
                .get("connections")
                .and_then(|x| x.as_u64())
                .map(|n| n.min(16) as u8)
                .unwrap_or_else(|| ss.get().download_max_connections);
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::StartManagedDownload {
                    url: raw_url.to_string(),
                    connections,
                });
            }
            write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
        }
        ("POST", "/api/downloads/pause") => {
            let id = serde_json::from_slice::<serde_json::Value>(body)
                .ok()
                .and_then(|v| v.get("id").and_then(|x| x.as_str()).map(|s| s.to_string()))
                .unwrap_or_default();
            if !id.is_empty() {
                if let Ok(mut q) = actions.lock() {
                    q.push(WebUiAction::PauseDownload { id });
                }
            }
            write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
        }
        ("POST", "/api/downloads/resume") => {
            let id = serde_json::from_slice::<serde_json::Value>(body)
                .ok()
                .and_then(|v| v.get("id").and_then(|x| x.as_str()).map(|s| s.to_string()))
                .unwrap_or_default();
            if !id.is_empty() {
                if let Ok(mut q) = actions.lock() {
                    q.push(WebUiAction::ResumeDownload { id });
                }
            }
            write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
        }
        ("POST", "/api/downloads/cancel") => {
            let id = serde_json::from_slice::<serde_json::Value>(body)
                .ok()
                .and_then(|v| v.get("id").and_then(|x| x.as_str()).map(|s| s.to_string()))
                .unwrap_or_default();
            if !id.is_empty() {
                if let Ok(mut q) = actions.lock() {
                    q.push(WebUiAction::CancelDownload { id });
                }
            }
            write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
        }
        ("POST", "/api/downloads/retry") => {
            let id = serde_json::from_slice::<serde_json::Value>(body)
                .ok()
                .and_then(|v| v.get("id").and_then(|x| x.as_str()).map(|s| s.to_string()))
                .unwrap_or_default();
            if !id.is_empty() {
                if let Ok(mut q) = actions.lock() {
                    q.push(WebUiAction::RetryDownload { id });
                }
            }
            write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
        }
        ("POST", "/api/downloads/boost") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid boost payload");
                return;
            };
            let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
            let connections = v
                .get("connections")
                .and_then(|x| x.as_u64())
                .map(|n| n.clamp(2, 16) as u8)
                .unwrap_or(8);
            if id.is_empty() {
                write_json_err(stream, "400 Bad Request", "Missing download id");
                return;
            }
            let reply: WebUiReply<Result<String, String>> =
                Arc::new((Mutex::new(None), Condvar::new()));
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::BoostDownload {
                    id,
                    connections,
                    reply: reply.clone(),
                });
            }
            match wait_webui_reply(&reply, Duration::from_secs(18)) {
                Some(Ok(msg)) => {
                    let json = serde_json::to_vec(&serde_json::json!({ "ok": true, "message": msg }))
                        .unwrap_or_else(|_| br#"{"ok":true}"#.to_vec());
                    write_private_response(stream, "200 OK", "application/json", &json);
                }
                Some(Err(err)) => write_json_err(stream, "400 Bad Request", &err),
                None => write_json_err(stream, "504 Gateway Timeout", "Boost probe timed out."),
            }
        }
        ("POST", "/api/downloads/remove") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid remove payload");
                return;
            };
            let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let delete_file = v.get("deleteFile").and_then(|x| x.as_bool()).unwrap_or(false);
            if !id.is_empty() {
                if let Ok(mut q) = actions.lock() {
                    q.push(WebUiAction::RemoveDownload { id, delete_file });
                }
            }
            write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
        }
        ("POST", "/api/downloads/clear-finished") => {
            ds.clear_finished();
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::UiDirty { persist_session: false });
            }
            write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
        }
        ("POST", "/api/downloads/open") => {
            let id = serde_json::from_slice::<serde_json::Value>(body)
                .ok()
                .and_then(|v| v.get("id").and_then(|x| x.as_str()).map(|s| s.to_string()))
                .unwrap_or_default();
            if !id.is_empty() {
                if let Ok(mut q) = actions.lock() {
                    q.push(WebUiAction::OpenDownloadFile { id });
                }
            }
            write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
        }
        ("POST", "/api/downloads/reveal") => {
            let id = serde_json::from_slice::<serde_json::Value>(body)
                .ok()
                .and_then(|v| v.get("id").and_then(|x| x.as_str()).map(|s| s.to_string()))
                .unwrap_or_default();
            if !id.is_empty() {
                if let Ok(mut q) = actions.lock() {
                    q.push(WebUiAction::RevealDownloadFile { id });
                }
            }
            write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
        }
        ("POST", "/api/downloads/open-folder") => {
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::OpenDownloadsFolder);
            }
            write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
        }
        ("POST", "/api/downloads/settings") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid settings payload");
                return;
            };
            let max_conns = v
                .get("maxConnections")
                .and_then(|x| x.as_u64())
                .map(|n| match n {
                    0 | 1 | 2 | 4 | 8 | 12 | 16 => n as u8,
                    _ => 8,
                })
                .unwrap_or(0);
            let auto_chunk = v.get("autoChunk").and_then(|x| x.as_bool()).unwrap_or(true);
            let smart_parallel = v
                .get("smartParallel")
                .and_then(|x| x.as_bool())
                .unwrap_or(true);
            let max_parallel_files = v
                .get("maxParallelFiles")
                .and_then(|x| x.as_u64())
                .map(|n| n.min(6) as u8)
                .unwrap_or(0);
            ss.update(|s| {
                s.download_max_connections = max_conns;
                s.download_auto_chunk = auto_chunk;
                s.download_smart_parallel = smart_parallel;
                s.download_max_parallel_files = max_parallel_files;
            });
            notify_download_queue();
            write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
        }
        _ => write_json_err(stream, "404 Not Found", "Unknown downloads endpoint"),
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_passwords_api(
    stream: &mut TcpStream,
    method: &str,
    path: &str,
    query_str: &str,
    header_str: &str,
    body: &[u8],
    ps: &PasswordStoreModule,
    ss: &SettingsStoreModule,
    actions: &Mutex<Vec<WebUiAction>>,
) {
    // Reject DNS rebinding & cross-origin requests strictly
    let expected_base = WEBUI_BASE_URL.get().map(|s| s.as_str()).unwrap_or("");
    let expected_host = expected_base.strip_prefix("http://").unwrap_or("127.0.0.1");
    let host_ok = header_value(header_str, "Host")
        .map(|h| h.eq_ignore_ascii_case(expected_host))
        .unwrap_or(false);
    let origin_ok = match header_value(header_str, "Origin") {
        Some(o) => o.eq_ignore_ascii_case(expected_base),
        None => true,
    };
    if !host_ok || !origin_ok {
        write_json_err(stream, "403 Forbidden", "Cross-origin access denied");
        return;
    }
    let token = header_value(header_str, "X-Aurora-PM-Token").unwrap_or("");
    if !ps.verify_csrf(token) {
        write_json_err(stream, "403 Forbidden", "Invalid vault session token");
        return;
    }

    let mark_dirty = || {
        if let Ok(mut q) = actions.lock() {
            q.push(WebUiAction::UiDirty {
                persist_session: false,
            });
        }
    };

    match (method, path) {
        ("GET", "/api/passwords") => {
            ps.check_auto_lock();
            let status = ps.status();
            let dark_mode = resolve_effective_dark_mode(&ss.get());
            if status.locked {
                let json = serde_json::to_vec(&serde_json::json!({
                    "darkMode": dark_mode,
                    "status": status,
                    "entries": [],
                    "audit": serde_json::Value::Null
                }))
                .unwrap_or_else(|_| b"{}".to_vec());
                write_private_response(stream, "200 OK", "application/json", &json);
                return;
            }
            let filter = query_param(query_str, "filter").unwrap_or_else(|| "all".to_string());
            let q = query_param(query_str, "q").unwrap_or_default();
            match ps.list_views(false, &q, &filter, None) {
                Ok((entries, audit)) => {
                    let json = serde_json::to_vec(&serde_json::json!({
                        "darkMode": dark_mode,
                        "status": status,
                        "entries": entries,
                        "audit": audit
                    }))
                    .unwrap_or_else(|_| b"{}".to_vec());
                    write_private_response(stream, "200 OK", "application/json", &json);
                }
                Err(e) => write_json_err(stream, "423 Locked", &e),
            }
        }
        ("POST", "/api/passwords/secret") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid request body");
                return;
            };
            let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("");
            match ps.get_entry_secret(id) {
                Ok(e) => {
                    let totp = if !e.totp_secret.is_empty() {
                        generate_totp_now(&e.totp_secret)
                    } else {
                        None
                    };
                    let json = serde_json::to_vec(&serde_json::json!({
                        "id": e.id,
                        "title": e.title,
                        "origin": e.origin,
                        "username": e.username,
                        "password": e.password,
                        "notes": e.notes,
                        "totpSecret": e.totp_secret,
                        "totp": totp,
                        "category": e.category,
                        "tags": e.tags,
                        "favorite": e.favorite,
                        "passwordHistory": e.password_history,
                    }))
                    .unwrap_or_else(|_| b"{}".to_vec());
                    ps.touch_activity();
                    write_private_response(stream, "200 OK", "application/json", &json);
                }
                Err(e) => write_json_err(stream, "404 Not Found", &e),
            }
        }
        ("POST", "/api/passwords/upsert") => {
            let Ok(req) = serde_json::from_slice::<UpsertPasswordInput>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid login payload");
                return;
            };
            match ps.upsert_entry(req) {
                Ok(saved) => {
                    mark_dirty();
                    let json = serde_json::to_vec(&serde_json::json!({ "ok": true, "id": saved.id }))
                        .unwrap_or_else(|_| br#"{"ok":true}"#.to_vec());
                    write_private_response(stream, "200 OK", "application/json", &json);
                }
                Err(e) => write_json_err(stream, "400 Bad Request", &e),
            }
        }
        ("POST", "/api/passwords/delete") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid request body");
                return;
            };
            let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("");
            match ps.delete_entry(id) {
                Ok(_) => {
                    mark_dirty();
                    write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
                }
                Err(e) => write_json_err(stream, "400 Bad Request", &e),
            }
        }
        ("POST", "/api/passwords/generate") => {
            let opts = serde_json::from_slice::<GeneratorOptions>(body).unwrap_or_default();
            let gen = generate_password(&opts);
            let json = serde_json::to_vec(&gen).unwrap_or_else(|_| b"{}".to_vec());
            write_private_response(stream, "200 OK", "application/json", &json);
        }
        ("POST", "/api/passwords/import-csv") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid request body");
                return;
            };
            let csv = v.get("csv").and_then(|x| x.as_str()).unwrap_or("");
            match ps.import_csv(csv) {
                Ok(r) => {
                    mark_dirty();
                    let json = serde_json::to_vec(&r).unwrap_or_else(|_| b"{}".to_vec());
                    write_private_response(stream, "200 OK", "application/json", &json);
                }
                Err(e) => write_json_err(stream, "400 Bad Request", &e),
            }
        }
        ("GET", "/api/passwords/export-csv") => match ps.export_csv() {
            Ok(csv) => {
                let json = serde_json::to_vec(&serde_json::json!({ "csv": csv }))
                    .unwrap_or_else(|_| b"{}".to_vec());
                write_private_response(stream, "200 OK", "application/json", &json);
            }
            Err(e) => write_json_err(stream, "423 Locked", &e),
        },
        ("POST", "/api/passwords/settings") => {
            let Ok(next) = serde_json::from_slice::<VaultSettings>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid settings payload");
                return;
            };
            match ps.update_settings(next) {
                Ok(saved) => {
                    mark_dirty();
                    let json = serde_json::to_vec(&saved).unwrap_or_else(|_| b"{}".to_vec());
                    write_private_response(stream, "200 OK", "application/json", &json);
                }
                Err(e) => write_json_err(stream, "400 Bad Request", &e),
            }
        }
        ("POST", "/api/passwords/never-save") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid request body");
                return;
            };
            let origin = v.get("origin").and_then(|x| x.as_str()).unwrap_or("");
            let add = v.get("add").and_then(|x| x.as_bool()).unwrap_or(true);
            let res = if add {
                ps.add_never_save_origin(origin)
            } else {
                ps.remove_never_save_origin(origin)
            };
            match res {
                Ok(()) => {
                    mark_dirty();
                    write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
                }
                Err(e) => write_json_err(stream, "400 Bad Request", &e),
            }
        }
        ("POST", "/api/passwords/master-password") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid request body");
                return;
            };
            let action = v.get("action").and_then(|x| x.as_str()).unwrap_or("set");
            let cur = v.get("currentPassword").and_then(|x| x.as_str());
            let new_pw = v.get("newPassword").and_then(|x| x.as_str()).unwrap_or("");
            let res = if action == "remove" {
                ps.remove_master_password(cur.unwrap_or(""))
            } else {
                ps.set_master_password(cur, new_pw)
            };
            match res {
                Ok(()) => {
                    mark_dirty();
                    write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
                }
                Err(e) => write_json_err(stream, "400 Bad Request", &e),
            }
        }
        ("POST", "/api/passwords/lock") => {
            ps.lock();
            mark_dirty();
            write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
        }
        ("POST", "/api/passwords/unlock") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid request body");
                return;
            };
            let pw = v.get("masterPassword").and_then(|x| x.as_str()).unwrap_or("");
            match ps.unlock(pw) {
                Ok(()) => {
                    mark_dirty();
                    write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
                }
                Err(e) => write_json_err(stream, "401 Unauthorized", &e),
            }
        }
        _ => write_json_err(stream, "404 Not Found", "Unknown passwords endpoint"),
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_autofill_api(
    stream: &mut TcpStream,
    method: &str,
    path: &str,
    query_str: &str,
    header_str: &str,
    body: &[u8],
    af: &AutofillStoreModule,
    ss: &SettingsStoreModule,
    actions: &Mutex<Vec<WebUiAction>>,
) {
    // Strictly reject DNS rebinding & cross-origin requests
    let expected_base = WEBUI_BASE_URL.get().map(|s| s.as_str()).unwrap_or("");
    let expected_host = expected_base.strip_prefix("http://").unwrap_or("127.0.0.1");
    let host_ok = header_value(header_str, "Host")
        .map(|h| h.eq_ignore_ascii_case(expected_host))
        .unwrap_or(false);
    let origin_ok = match header_value(header_str, "Origin") {
        Some(o) => o.eq_ignore_ascii_case(expected_base),
        None => true,
    };
    if !host_ok || !origin_ok {
        write_json_err(stream, "403 Forbidden", "Cross-origin access denied");
        return;
    }
    let token = header_value(header_str, "X-Aurora-AF-Token").unwrap_or("");
    if !af.verify_csrf(token) {
        write_json_err(stream, "403 Forbidden", "Invalid autofill session token");
        return;
    }

    let mark_dirty = || {
        if let Ok(mut q) = actions.lock() {
            q.push(WebUiAction::UiDirty {
                persist_session: false,
            });
        }
    };

    match (method, path) {
        ("GET", "/api/autofill") => {
            let s = ss.get();
            let q = query_param(query_str, "q").unwrap_or_default();
            let list = af.list_summary(&q, s.autofill_addresses_enabled, s.autofill_cards_enabled);
            let json = serde_json::to_vec(&serde_json::json!({
                "darkMode": resolve_effective_dark_mode(&s),
                "status": list.status,
                "addresses": list.addresses,
                "cards": list.cards,
                "notes": list.notes,
            }))
            .unwrap_or_else(|_| b"{}".to_vec());
            write_private_response(stream, "200 OK", "application/json", &json);
        }
        ("POST", "/api/autofill/address") => {
            let Ok(req) = serde_json::from_slice::<UpsertAddressInput>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid address payload");
                return;
            };
            match af.upsert_address(req) {
                Ok(saved) => {
                    mark_dirty();
                    let json = serde_json::to_vec(&serde_json::json!({ "ok": true, "id": saved.id }))
                        .unwrap_or_else(|_| br#"{"ok":true}"#.to_vec());
                    write_private_response(stream, "200 OK", "application/json", &json);
                }
                Err(e) => write_json_err(stream, "400 Bad Request", &e),
            }
        }
        ("POST", "/api/autofill/card") => {
            let Ok(req) = serde_json::from_slice::<UpsertCardInput>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid payment card payload");
                return;
            };
            match af.upsert_card(req) {
                Ok(saved) => {
                    mark_dirty();
                    let json = serde_json::to_vec(&serde_json::json!({ "ok": true, "id": saved.id }))
                        .unwrap_or_else(|_| br#"{"ok":true}"#.to_vec());
                    write_private_response(stream, "200 OK", "application/json", &json);
                }
                Err(e) => write_json_err(stream, "400 Bad Request", &e),
            }
        }
        ("POST", "/api/autofill/note") => {
            let Ok(req) = serde_json::from_slice::<UpsertNoteInput>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid secure note payload");
                return;
            };
            match af.upsert_note(req) {
                Ok(saved) => {
                    mark_dirty();
                    let json = serde_json::to_vec(&serde_json::json!({ "ok": true, "id": saved.id }))
                        .unwrap_or_else(|_| br#"{"ok":true}"#.to_vec());
                    write_private_response(stream, "200 OK", "application/json", &json);
                }
                Err(e) => write_json_err(stream, "400 Bad Request", &e),
            }
        }
        ("POST", "/api/autofill/reveal") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid request body");
                return;
            };
            let kind = v.get("kind").and_then(|x| x.as_str()).unwrap_or("");
            let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("");
            af.touch_activity();
            match kind {
                "card" => match af.reveal_card(id) {
                    Ok(c) => {
                        let json = serde_json::to_vec(&c).unwrap_or_else(|_| b"{}".to_vec());
                        write_private_response(stream, "200 OK", "application/json", &json);
                    }
                    Err(e) => write_json_err(stream, "404 Not Found", &e),
                },
                "note" => match af.reveal_note(id) {
                    Ok(n) => {
                        let json = serde_json::to_vec(&n).unwrap_or_else(|_| b"{}".to_vec());
                        write_private_response(stream, "200 OK", "application/json", &json);
                    }
                    Err(e) => write_json_err(stream, "404 Not Found", &e),
                },
                _ => write_json_err(stream, "400 Bad Request", "Unsupported reveal type"),
            }
        }
        ("POST", "/api/autofill/delete") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid request body");
                return;
            };
            let kind = v.get("kind").and_then(|x| x.as_str()).unwrap_or("");
            let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("");
            match af.delete_item(kind, id) {
                Ok(_) => {
                    mark_dirty();
                    write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
                }
                Err(e) => write_json_err(stream, "400 Bad Request", &e),
            }
        }
        ("POST", "/api/autofill/favorite") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid request body");
                return;
            };
            let kind = v.get("kind").and_then(|x| x.as_str()).unwrap_or("");
            let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("");
            match af.toggle_favorite(kind, id) {
                Ok(fav) => {
                    mark_dirty();
                    let json = serde_json::to_vec(&serde_json::json!({ "ok": true, "favorite": fav }))
                        .unwrap_or_else(|_| br#"{"ok":true}"#.to_vec());
                    write_private_response(stream, "200 OK", "application/json", &json);
                }
                Err(e) => write_json_err(stream, "400 Bad Request", &e),
            }
        }
        ("POST", "/api/autofill/fill-active") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid request body");
                return;
            };
            let kind = v.get("kind").and_then(|x| x.as_str()).unwrap_or("");
            let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string();
            if id.is_empty() {
                write_json_err(stream, "400 Bad Request", "Missing item id");
                return;
            }
            let s = ss.get();
            match kind {
                "address" => {
                    if !s.autofill_addresses_enabled {
                        write_json_err(stream, "403 Forbidden", "Address autofill is disabled in Security settings");
                        return;
                    }
                    if let Ok(mut q) = actions.lock() {
                        q.push(WebUiAction::FillAddress { id });
                    }
                    write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
                }
                "card" => {
                    if !s.autofill_cards_enabled {
                        write_json_err(stream, "403 Forbidden", "Payment card autofill is disabled in Security settings");
                        return;
                    }
                    if let Ok(mut q) = actions.lock() {
                        q.push(WebUiAction::FillCard { id });
                    }
                    write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
                }
                _ => write_json_err(stream, "400 Bad Request", "Unsupported autofill type"),
            }
        }
        ("POST", "/api/autofill/settings") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid settings payload");
                return;
            };
            let addrs = v.get("addressesEnabled").and_then(|x| x.as_bool());
            let cards = v.get("cardsEnabled").and_then(|x| x.as_bool());
            let lock_mins = v.get("autoLockMinutes").and_then(|x| x.as_u64()).map(|n| n as u32);
            ss.update(|s| {
                if let Some(a) = addrs {
                    s.autofill_addresses_enabled = a;
                }
                if let Some(c) = cards {
                    s.autofill_cards_enabled = c;
                }
            });
            if let Some(m) = lock_mins {
                let _ = af.set_auto_lock_minutes(m);
            }
            mark_dirty();
            write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
        }
        ("POST", "/api/autofill/master-password") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid request body");
                return;
            };
            let action = v.get("action").and_then(|x| x.as_str()).unwrap_or("set");
            let cur = v.get("currentPassword").and_then(|x| x.as_str());
            let new_pw = v.get("newPassword").and_then(|x| x.as_str()).unwrap_or("");
            let res = if action == "remove" {
                af.remove_master_password(cur.unwrap_or(""))
            } else {
                af.set_master_password(cur, new_pw)
            };
            match res {
                Ok(()) => {
                    mark_dirty();
                    write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
                }
                Err(e) => write_json_err(stream, "400 Bad Request", &e),
            }
        }
        ("POST", "/api/autofill/lock") => {
            af.lock();
            mark_dirty();
            write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
        }
        ("POST", "/api/autofill/unlock") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid request body");
                return;
            };
            let pw = v.get("masterPassword").and_then(|x| x.as_str()).unwrap_or("");
            match af.unlock(pw) {
                Ok(()) => {
                    mark_dirty();
                    write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
                }
                Err(e) => write_json_err(stream, "401 Unauthorized", &e),
            }
        }
        _ => write_json_err(stream, "404 Not Found", "Unknown autofill endpoint"),
    }
}

fn query_param(qs: &str, key: &str) -> Option<String> {
    for pair in qs.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(url_decode(v));
            }
        }
    }
    None
}

fn url_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(b) = u8::from_str_radix(hex, 16) {
                out.push(b);
                i += 3;
                continue;
            }
            out.push(bytes[i]);
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

fn format_rel(unix_secs: u64, now: u64) -> String {
    if unix_secs == 0 || now <= unix_secs {
        return "Just now".to_string();
    }
    let diff = now - unix_secs;
    if diff < 60 {
        "Just now".to_string()
    } else if diff < 3600 {
        format!("{}m ago", diff / 60)
    } else if diff < 86_400 {
        format!("{}h ago", diff / 3600)
    } else {
        format!("{}d ago", diff / 86_400)
    }
}
