use std::any::Any;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::os::raw::c_int;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use crate::modules::cef_bindings::{
    assign_cef_string_utf16, cef_string_to_rust, consume_cef_userfree_string,
    extract_cef_string_list, CefApp, CefBaseRefCounted, CefBeforeDownloadCallback, CefBrowser,
    CefBrowserHost, CefBrowserSettings, CefCallback, CefClient, CefCommandLine, CefContextMenuHandler,
    CefContextMenuParams, CefDisplayHandler, CefDownloadHandler, CefDownloadItem,
    CefDownloadItemCallback, CefDevToolsMessageObserver, CefFindHandler, CefFocusHandler, CefFrame,
    CefJSDialogCallback, CefJSDialogHandler, CefKeyEvent, CefKeyboardHandler, CefLifeSpanHandler,
    CefLoadHandler, CefMainArgs, CefMediaAccessCallback, CefMenuModel, CefNavigationEntry,
    CefNavigationEntryVisitor, CefPermissionHandler, CefPermissionPromptCallback, CefPoint,
    CefPopupFeatures, CefRect, CefRequest, CefRequestContextSettings, CefRequestHandler,
    CefResourceRequestHandler, CefRunContextMenuCallback, CefSettings, CefStringUtf16, CefTask,
    CefWindowInfo, LoadedCefApi, OwnedCefString, CefCookieAccessFilter, CefDeleteCookiesCallback,
    get_global_cookie_manager, post_cef_ui_task,
    CEF_MEDIA_PERMISSION_DESKTOP_AUDIO_CAPTURE,
    CEF_MEDIA_PERMISSION_DESKTOP_VIDEO_CAPTURE, CEF_MEDIA_PERMISSION_DEVICE_AUDIO_CAPTURE,
    CEF_MEDIA_PERMISSION_DEVICE_VIDEO_CAPTURE, CEF_PERMISSION_RESULT_ACCEPT,
    CEF_PERMISSION_RESULT_DENY, CEF_PERMISSION_RESULT_DISMISS, CEF_PERMISSION_TYPE_AR_SESSION,
    CEF_PERMISSION_TYPE_CAMERA_PAN_TILT_ZOOM, CEF_PERMISSION_TYPE_CAMERA_STREAM,
    CEF_PERMISSION_TYPE_CLIPBOARD, CEF_PERMISSION_TYPE_GEOLOCATION,
    CEF_PERMISSION_TYPE_HAND_TRACKING, CEF_PERMISSION_TYPE_IDLE_DETECTION,
    CEF_PERMISSION_TYPE_LOCAL_FONTS, CEF_PERMISSION_TYPE_MIC_STREAM,
    CEF_PERMISSION_TYPE_MIDI_SYSEX, CEF_PERMISSION_TYPE_MULTIPLE_DOWNLOADS,
    CEF_PERMISSION_TYPE_NOTIFICATIONS, CEF_PERMISSION_TYPE_STORAGE_ACCESS,
    CEF_PERMISSION_TYPE_TOP_LEVEL_STORAGE_ACCESS, CEF_PERMISSION_TYPE_VR_SESSION,
    CEF_PERMISSION_TYPE_WINDOW_MANAGEMENT, CEF_WOD_NEW_BACKGROUND_TAB,
    CEF_WOD_NEW_FOREGROUND_TAB, CEF_WOD_NEW_POPUP, CEF_WOD_NEW_WINDOW, EVENTFLAG_ALT_DOWN,
    EVENTFLAG_CONTROL_DOWN, EVENTFLAG_SHIFT_DOWN, FOCUS_SOURCE_NAVIGATION, JSDIALOGTYPE_ALERT,
    JSDIALOGTYPE_CONFIRM, JSDIALOGTYPE_PROMPT, KEYEVENT_RAWKEYDOWN, RT_MAIN_FRAME, RV_CANCEL,
    RV_CONTINUE,
};
use crate::modules::download_store::{unique_download_path, CefDownloadSnapshot};
use crate::modules::extension_host::{
    evaluate_dnr_rules, CompiledDnrRule, DnrRuleMatch, LiveExtensionScript,
};
use crate::modules::password_store::{
    normalize_origin, origin_matches_for_autofill, AutofillMatch, PasswordStoreModule,
};
use crate::modules::site_inspector::{SiteDetailsRaw, MAX_MEDIA_ITEMS};
use crate::registry::{
    expand_host_origins, normalize_site_host, site_host_matches, BrowserModule, ModuleDescriptor,
    ModulePhase, ModuleRegistry, APP_VERSION,
};

#[derive(Debug, Clone)]
pub struct ChromiumConfig {
    pub cache_path: PathBuf,
    pub user_data_dir: PathBuf,
    pub log_file: PathBuf,
    pub remote_debugging_port: u16,
    pub enable_extensions: bool,
    pub hardware_acceleration: bool,
    pub doh_mode: String,
    pub doh_template: String,
    pub proxy_mode: String,
    pub proxy_server: String,
    pub proxy_bypass: String,
    pub webrtc_protection: bool,
    pub is_incognito_window: bool,
    pub cleanup_dir_on_shutdown: Option<PathBuf>,
}

/// Resolves and caches the authoritative root data directory for Aurora Browser.
/// Honors `--data-dir=<path>`, `--portable`, or a `portable.flag` file beside
/// the executable so both portable editions stay self-contained without writing
/// to `%LOCALAPPDATA%`.
pub fn aurora_root_data_dir() -> PathBuf {
    static CACHED_ROOT_DIR: OnceLock<PathBuf> = OnceLock::new();
    CACHED_ROOT_DIR
        .get_or_init(|| {
            let args: Vec<String> = std::env::args().collect();
            if let Some(custom) = args
                .iter()
                .find_map(|a| a.strip_prefix("--data-dir="))
                .map(|s| s.trim().trim_matches('"'))
                .filter(|s| !s.is_empty())
            {
                return PathBuf::from(custom);
            }
            let portable_flag_cli = args.iter().any(|a| a == "--portable");
            if let Ok(exe) = std::env::current_exe() {
                if let Some(exe_dir) = exe.parent() {
                    if portable_flag_cli || exe_dir.join("portable.flag").exists() {
                        return exe_dir.join("data");
                    }
                }
            }
            dirs::data_local_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("AuroraBrowser")
        })
        .clone()
}

/// Returns true when this instance was started in portable mode (cached once at startup).
pub fn is_portable_mode() -> bool {
    static CACHED_PORTABLE: OnceLock<bool> = OnceLock::new();
    *CACHED_PORTABLE.get_or_init(|| {
        let args: Vec<String> = std::env::args().collect();
        if args
            .iter()
            .any(|a| a == "--portable" || a.starts_with("--data-dir="))
        {
            return true;
        }
        std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(|d| d.join("portable.flag").exists()))
            .unwrap_or(false)
    })
}

/// Returns the cached `--data-dir=...` CLI argument if provided.
pub fn portable_data_dir_arg() -> Option<&'static str> {
    static CACHED_DATA_ARG: OnceLock<Option<String>> = OnceLock::new();
    CACHED_DATA_ARG
        .get_or_init(|| std::env::args().find(|a| a.starts_with("--data-dir=")))
        .as_deref()
}

fn trace_log_path() -> &'static PathBuf {
    static CACHED_TRACE_PATH: OnceLock<PathBuf> = OnceLock::new();
    CACHED_TRACE_PATH.get_or_init(|| {
        let log_dir = aurora_root_data_dir();
        let _ = std::fs::create_dir_all(&log_dir);
        log_dir.join("aurora-trace.log")
    })
}

impl Default for ChromiumConfig {
    fn default() -> Self {
        let base = aurora_root_data_dir();
        // CEF requires cache_path to equal or be a child directory of root_cache_path (user_data_dir).
        let user_data_dir = base.join("UserData");
        let cache_path = user_data_dir.join("Default");
        Self {
            cache_path,
            user_data_dir,
            log_file: base.join("cef.log"),
            remote_debugging_port: 0,
            enable_extensions: true,
            hardware_acceleration: true,
            doh_mode: "off".to_string(),
            doh_template: String::new(),
            proxy_mode: "system".to_string(),
            proxy_server: String::new(),
            proxy_bypass: String::new(),
            webrtc_protection: true,
            is_incognito_window: false,
            cleanup_dir_on_shutdown: None,
        }
    }
}

impl ChromiumConfig {
    pub fn for_cli(incognito: bool, new_window: bool, profile_id: &str) -> Self {
        let mut cfg = Self::default();
        let safe_profile = crate::modules::settings_store::sanitize_profile_id(profile_id);
        let base = aurora_root_data_dir();
        if incognito {
            let temp_root = std::env::temp_dir().join(format!(
                "AuroraIncognito_{}_{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(0)
            ));
            cfg.user_data_dir = temp_root.clone();
            cfg.cache_path = temp_root.join("Session");
            cfg.log_file = temp_root.join("cef_incognito.log");
            cfg.is_incognito_window = true;
            cfg.cleanup_dir_on_shutdown = Some(temp_root);
        } else if safe_profile != "default" {
            let prof_root = base.join("profiles").join(&safe_profile);
            let prof_ud = prof_root.join("UserData");
            cfg.user_data_dir = prof_ud.clone();
            cfg.cache_path = prof_ud.join("Default");
            cfg.log_file = prof_root.join("cef.log");
            if new_window {
                let win_ud = prof_root
                    .join("UserDataWindows")
                    .join(format!("Win_{}", std::process::id()));
                cfg.user_data_dir = win_ud.clone();
                cfg.cache_path = win_ud.join("Default");
                cfg.log_file = win_ud.join("cef.log");
                cfg.cleanup_dir_on_shutdown = Some(win_ud);
            }
        } else if new_window {
            let win_ud = base
                .join("UserDataWindows")
                .join(format!("Win_{}", std::process::id()));
            cfg.user_data_dir = win_ud.clone();
            cfg.cache_path = win_ud.join("Default");
            cfg.log_file = win_ud.join("cef.log");
            cfg.cleanup_dir_on_shutdown = Some(win_ud);
        }
        cfg
    }
}

/// Appends a lightweight diagnostic breadcrumb to `<root_data_dir>\aurora-trace.log`.
/// Never panics and ignores I/O failures so it is safe to invoke during launch and crash paths.
pub fn trace_log(stage: &str) {
    let path = trace_log_path();
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let pid = std::process::id();
    let tid = format!("{:?}", std::thread::current().id());
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        use std::io::Write;
        let _ = writeln!(f, "[{ms}] [pid={pid}] [tid={tid}] {stage}");
    }
}

pub fn reset_trace_log() {
    let _ = std::fs::write(
        trace_log_path(),
        format!("=== Aurora Browser v{} trace ===\n", APP_VERSION),
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum EngineStatus {
    Ready,
    Initializing,
    Running,
    Shutdown,
}

#[derive(Debug, Clone)]
pub struct TabCefUpdate {
    pub tab_id: String,
    pub title: Option<String>,
    pub url: Option<String>,
    pub favicon_url: Option<String>,
    pub is_loading: Option<bool>,
    pub loading_progress: Option<f32>,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub zoom_percent: Option<i32>,
    pub nav_history: Option<(Vec<String>, usize)>,
}

struct TabCefEntry {
    browser_ptr: usize,
    browser_id: Option<i32>,
    child_hwnd: Option<isize>,
    title: Option<String>,
    url: Option<String>,
    favicon_url: Option<String>,
    is_loading: Option<bool>,
    loading_progress: Option<f32>,
    can_go_back: bool,
    can_go_forward: bool,
    zoom_percent: Option<i32>,
    last_zoom_percent: Option<i32>,
    zoom_sync_hold_until: Option<std::time::Instant>,
    nav_history: Option<(Vec<String>, usize)>,
    last_nav_history: Option<(Vec<String>, usize)>,
}

pub const ZOOM_PRESETS: [i32; 17] = [
    25, 33, 50, 67, 75, 80, 90, 100, 110, 125, 150, 175, 200, 250, 300, 400, 500,
];

pub fn cef_zoom_level_to_percent(level: f64) -> i32 {
    let raw = (1.2_f64.powf(level) * 100.0).round() as i32;
    let clamped = raw.clamp(25, 500);
    for &preset in &ZOOM_PRESETS {
        if (preset - clamped).abs() <= 1 {
            return preset;
        }
    }
    clamped
}

pub fn percent_to_cef_zoom_level(percent: i32) -> f64 {
    let clamped = percent.clamp(25, 500) as f64;
    (clamped / 100.0).ln() / 1.2_f64.ln()
}

pub fn step_zoom_percent(current: i32, delta: i32) -> i32 {
    let idx = ZOOM_PRESETS
        .iter()
        .enumerate()
        .min_by_key(|(_, v)| (**v - current).abs())
        .map(|(i, _)| i)
        .unwrap_or(7);
    let next_idx = (idx as i32 + delta).clamp(0, (ZOOM_PRESETS.len() - 1) as i32) as usize;
    ZOOM_PRESETS[next_idx]
}

#[derive(Debug, Clone)]
pub struct PageContextMenuEvent {
    pub tab_id: String,
    pub x: i32,
    pub y: i32,
    pub link_url: String,
    pub src_url: String,
    pub page_url: String,
    pub selection_text: String,
    pub title_text: String,
    pub edit_state_flags: u32,
    pub is_editable: bool,
    pub is_image: bool,
}

#[derive(Debug, Clone)]
pub struct PendingPopupTab {
    pub url: String,
    pub background: bool,
}

struct PopupBrowserMeta {
    browser_ptr: usize,
    browser_id: Option<i32>,
    hwnd: isize,
    title: String,
    origin: String,
    is_incognito: bool,
    saved_fs: Option<(i32, i32, i32, i32, i32)>,
}

#[derive(Debug, Clone)]
pub struct CertErrorPrompt {
    pub id: u64,
    pub tab_id: String,
    pub url: String,
    pub host: String,
    pub error_code: i32,
    pub error_label: String,
}

struct PendingCertCallbackEntry {
    tab_id: String,
    browser_ptr: usize,
    host: String,
    callback_ptr: usize,
}

#[derive(Debug, Clone)]
pub struct JsDialogPrompt {
    pub id: u64,
    pub tab_id: String,
    pub kind: String,
    pub title: String,
    pub origin: String,
    pub message: String,
    pub default_text: String,
    pub can_suppress: bool,
}

struct PendingJsDialogCallbackEntry {
    tab_id: String,
    browser_ptr: usize,
    callback_ptr: usize,
}

#[derive(Debug, Clone)]
pub struct SitePermissionPrompt {
    pub id: u64,
    pub tab_id: String,
    pub origin: String,
    pub summary: String,
    pub detail: String,
    pub category: String,
    pub is_incognito: bool,
    pub can_remember_default: bool,
}

enum PermissionCallbackKind {
    Media { requested_mask: u32 },
    Prompt,
}

struct PendingPermissionCallbackEntry {
    tab_id: String,
    browser_ptr: usize,
    origin: String,
    perm_keys: Vec<String>,
    is_incognito: bool,
    cef_prompt_id: Option<u64>,
    kind: PermissionCallbackKind,
    callback_ptr: usize,
}

#[derive(Debug, Clone)]
pub struct ExternalProtocolPrompt {
    pub id: u64,
    pub tab_id: String,
    pub scheme: String,
    pub app_label: String,
    pub origin: String,
    pub url: String,
    pub is_incognito: bool,
    pub can_remember: bool,
}

#[derive(Debug, Clone)]
struct PendingExternalProtocolEntry {
    tab_id: String,
    browser_ptr: usize,
    origin: String,
    scheme: String,
    url: String,
    is_incognito: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExternalUrlAction {
    NotExternal,
    BlockSilently,
    External {
        scheme: String,
        url: String,
        app_label: String,
    },
}

#[derive(Default)]
struct CefRuntimeShared {
    tabs: HashMap<String, TabCefEntry>,
    browser_to_tab: HashMap<usize, String>,
    browser_id_to_tab: HashMap<i32, String>,
    popup_browsers: HashMap<usize, PopupBrowserMeta>,
    popup_id_to_ptr: HashMap<i32, usize>,
    incognito_tabs: HashSet<String>,
    is_incognito_window: bool,
    dark_mode: bool,
    pending_nav_urls: HashMap<String, String>,
    pending_initial_zooms: HashMap<String, i32>,
    error_tab_urls: HashMap<String, String>,
    allowed_insecure_hosts: HashSet<String>,
    pending_cert_prompts: VecDeque<CertErrorPrompt>,
    pending_cert_callbacks: HashMap<u64, PendingCertCallbackEntry>,
    pending_js_dialogs: VecDeque<JsDialogPrompt>,
    pending_js_callbacks: HashMap<u64, PendingJsDialogCallbackEntry>,
    cancelled_js_dialog_ids: Vec<u64>,
    js_dialog_counts_by_browser: HashMap<usize, u32>,
    suppressed_js_browsers: HashSet<usize>,
    persistent_site_permissions: HashMap<String, HashMap<String, String>>,
    incognito_site_permissions: HashMap<String, HashMap<String, String>>,
    pending_permission_prompts: VecDeque<SitePermissionPrompt>,
    pending_permission_callbacks: HashMap<u64, PendingPermissionCallbackEntry>,
    cancelled_permission_prompt_ids: Vec<u64>,
    persistent_external_protocols: HashSet<String>,
    incognito_external_protocols: HashSet<String>,
    pending_external_prompts: VecDeque<ExternalProtocolPrompt>,
    pending_external_entries: HashMap<u64, PendingExternalProtocolEntry>,
    cancelled_external_prompt_ids: Vec<u64>,
    pending_external_launches: Vec<String>,
    recent_external_triggers: HashMap<(usize, String), std::time::Instant>,
    pending_fullscreen_events: VecDeque<(String, bool)>,
    pending_popup_tabs: Vec<PendingPopupTab>,
    pending_webstore_installs: Vec<String>,
    pending_crx_installs: Vec<(String, PathBuf)>,
    crx_download_ids: HashMap<u32, String>,
    pending_shortcuts: Vec<String>,
    intercept_escape_shortcut: bool,
    ui_holds_focus: bool,
    parent_focus_grace_until: Option<std::time::Instant>,
    parent_focus_bounce_until: Option<std::time::Instant>,
    pending_cef_got_focus: bool,
    pending_context_menus: Vec<PageContextMenuEvent>,
    pending_ctx_link_texts: Vec<(String, String, String)>,
    last_context_menu: Option<(String, i32, i32)>,
    find_results: HashMap<String, (i32, i32)>,
    active_find_tabs: HashSet<String>,
    download_dir: PathBuf,
    ask_where_to_save: bool,
    pending_downloads: HashMap<u32, CefDownloadSnapshot>,
    download_callbacks: HashMap<u32, usize>,
    app_args: Vec<String>,
    live_scripts: Vec<LiveExtensionScript>,
    installed_ext_ids: Vec<String>,
    active_tab_url: String,
    active_tab_title: String,
    parent_hwnd: isize,
    status_messages: HashMap<String, String>,
    active_tooltips: HashMap<String, (String, i32, i32)>,
    privacy_initialized: bool,
    tracking_prevention: String,
    do_not_track: bool,
    block_third_party_cookies: bool,
    https_only_mode: bool,
    block_cookie_banners: bool,
    webrtc_protection: bool,
    fingerprint_protection: bool,
    force_dark_mode: bool,
    password_generator_enabled: bool,
    active_main_tab_id: String,
    main_viewport_visible: bool,
    password_store: Option<Arc<PasswordStoreModule>>,
    pending_login_captures: Vec<RawLoginCapture>,
    incognito_tab_ids: HashSet<String>,
    pending_media_events: Vec<(String, bool, bool, bool)>,
    pending_site_details: Vec<SiteDetailsRaw>,
    pending_export_results: Vec<(bool, String)>,
    spellcheck_enabled: bool,
    spellcheck_language: String,
}

#[derive(Debug, Clone)]
pub struct RawLoginCapture {
    pub tab_id: String,
    pub origin: String,
    pub username: String,
    pub password: String,
}

static PM_BRIDGE_PREFIX: OnceLock<String> = OnceLock::new();

fn pm_bridge_prefix() -> &'static str {
    PM_BRIDGE_PREFIX
        .get_or_init(|| {
            let id = uuid::Uuid::new_v4().as_simple().to_string();
            format!("__AURORA_PM_{}__:", id)
        })
        .as_str()
}

static CTX_LINK_BRIDGE_PREFIX: OnceLock<String> = OnceLock::new();

fn ctx_link_bridge_prefix() -> &'static str {
    CTX_LINK_BRIDGE_PREFIX
        .get_or_init(|| {
            let id = uuid::Uuid::new_v4().as_simple().to_string();
            format!("__AURORA_CTX_LINK_{}__:", id)
        })
        .as_str()
}

static MEDIA_BRIDGE_PREFIX: OnceLock<String> = OnceLock::new();

fn media_bridge_prefix() -> &'static str {
    MEDIA_BRIDGE_PREFIX
        .get_or_init(|| {
            let id = uuid::Uuid::new_v4().as_simple().to_string();
            format!("__AURORA_MEDIA_{}__:", id)
        })
        .as_str()
}

static SITE_INFO_BRIDGE_PREFIX: OnceLock<String> = OnceLock::new();

fn site_info_bridge_prefix() -> &'static str {
    SITE_INFO_BRIDGE_PREFIX
        .get_or_init(|| {
            let id = uuid::Uuid::new_v4().as_simple().to_string();
            format!("__AURORA_SITE_INFO_{}__:", id)
        })
        .as_str()
}

fn build_site_details_inspector_js() -> String {
    let prefix_json = serde_json::to_string(site_info_bridge_prefix())
        .unwrap_or_else(|_| "\"__AURORA_SITE_INFO__:\"".to_string());
    format!(
        r##"(function(){{try{{
            var P={prefix};
            var MAX={max_items};
            function absUrl(u){{
                if(!u||typeof u!=='string')return '';
                var t=u.trim();
                if(!t)return '';
                if(/^data:image\//i.test(t))return t.length<=4096?t:'';
                try{{
                    var p=new URL(t,location.href);
                    if(p.protocol==='http:'||p.protocol==='https:')return p.href;
                }}catch(_){{}}
                return '';
            }}
            function fnameOf(u){{
                if(!u||u.indexOf('data:')===0)return 'inline-image';
                try{{
                    var parts=new URL(u).pathname.split('/');
                    var last=parts[parts.length-1]||'';
                    return decodeURIComponent(last).slice(0,80);
                }}catch(_){{return '';}}
            }}
            function extOf(u){{
                if(!u||u.indexOf('data:')===0)return '';
                try{{
                    var p=new URL(u).pathname;
                    var m=p.match(/\.([a-z0-9]{{2,5}})$/i);
                    return m?m[1].toUpperCase():'';
                }}catch(_){{return '';}}
            }}
            function metaContent(sel){{
                var el=document.querySelector(sel);
                return el?(el.getAttribute('content')||'').trim():'';
            }}
            var title=(document.title||'').trim().slice(0,160);
            var desc=(metaContent('meta[property="og:description"]')||metaContent('meta[name="twitter:description"]')||metaContent('meta[name="description"]')||'').slice(0,260);
            var ogImg=absUrl(metaContent('meta[property="og:image"]')||metaContent('meta[name="twitter:image"]')||'');
            var seen={{}};
            var imgs=[];
            var others=[];
            var els=document.querySelectorAll('img');
            for(var i=0;i<els.length;i++){{
                var im=els[i];
                var u=absUrl(im.currentSrc||im.getAttribute('src')||'');
                if(!u||seen[u])continue;
                var nw=im.naturalWidth||0;
                var nh=im.naturalHeight||0;
                var r=im.getBoundingClientRect();
                var rw=Math.round(r.width||0);
                var rh=Math.round(r.height||0);
                var ext=extOf(u);
                if(nw>0&&nh>0&&nw<40&&nh<40&&ext!=='SVG')continue;
                if(nw===0&&nh===0&&rw>0&&rh>0&&rw<32&&rh<32&&ext!=='SVG')continue;
                seen[u]=true;
                imgs.push({{
                    kind:'image',
                    url:u.slice(0,2048),
                    alt:(im.alt||im.title||'').trim().slice(0,80),
                    filename:fnameOf(u),
                    width:nw,
                    height:nh,
                    rendered_w:rw,
                    rendered_h:rh,
                    format:ext==='JPEG'?'JPG':ext
                }});
            }}
            imgs.sort(function(a,b){{
                var aa=(a.width||a.rendered_w)*(a.height||a.rendered_h);
                var bb=(b.width||b.rendered_w)*(b.height||b.rendered_h);
                return bb-aa;
            }});
            var mediaEls=document.querySelectorAll('video,audio');
            for(var m=0;m<mediaEls.length;m++){{
                var me=mediaEls[m];
                var isVid=me.tagName==='VIDEO';
                var srcCandidates=[me.currentSrc||'',me.getAttribute('src')||''];
                var ss=me.querySelectorAll('source');
                for(var s=0;s<ss.length;s++)srcCandidates.push(ss[s].getAttribute('src')||'');
                for(var c=0;c<srcCandidates.length;c++){{
                    var mu=absUrl(srcCandidates[c]);
                    if(!mu||seen[mu]||mu.indexOf('data:')===0)continue;
                    seen[mu]=true;
                    var mext=extOf(mu);
                    others.push({{
                        kind:isVid?'video':'audio',
                        url:mu.slice(0,2048),
                        alt:(me.getAttribute('title')||me.getAttribute('aria-label')||'').trim().slice(0,80),
                        filename:fnameOf(mu),
                        width:isVid?(me.videoWidth||0):0,
                        height:isVid?(me.videoHeight||0):0,
                        rendered_w:0,
                        rendered_h:0,
                        format:mext
                    }});
                }}
            }}
            var dlRe=/\.(pdf|zip|rar|7z|tar|gz|mp4|webm|mov|mkv|mp3|wav|ogg|m4a|flac|exe|msi|dmg|docx|xlsx|pptx|csv|json|png|jpe?g|webp|gif|svg)$/i;
            var imgExtRe=/\.(png|jpe?g|webp|gif|svg|avif|bmp)$/i;
            var links=document.querySelectorAll('a[href]');
            for(var l=0;l<links.length;l++){{
                var a=links[l];
                var rawH=a.getAttribute('href')||'';
                var lu=absUrl(rawH);
                if(!lu||seen[lu]||lu.indexOf('data:')===0)continue;
                var hasDl=a.hasAttribute('download');
                var pth='';
                try{{pth=new URL(lu).pathname;}}catch(_){{}}
                if(!hasDl&&!dlRe.test(pth))continue;
                seen[lu]=true;
                var lext=extOf(lu);
                var obj={{
                    kind:imgExtRe.test(pth)?'image':'file',
                    url:lu.slice(0,2048),
                    alt:(a.textContent||a.getAttribute('title')||'').trim().replace(/\s+/g,' ').slice(0,80),
                    filename:(a.getAttribute('download')||fnameOf(lu)).slice(0,80),
                    width:0,
                    height:0,
                    rendered_w:0,
                    rendered_h:0,
                    format:lext==='JPEG'?'JPG':lext
                }};
                if(obj.kind==='image')imgs.push(obj);
                else others.push(obj);
            }}
            var previewUrl=ogImg;
            if(!previewUrl){{
                for(var p=0;p<imgs.length;p++){{
                    if(imgs[p].width>=160&&imgs[p].height>=90&&imgs[p].format!=='SVG'){{
                        previewUrl=imgs[p].url;break;
                    }}
                }}
            }}
            var combined=imgs.concat(others).slice(0,MAX);
            var payload={{
                title:title,
                description:desc,
                preview_url:previewUrl.slice(0,2048),
                image_count:imgs.length,
                file_count:others.length,
                items:combined
            }};
            var out=JSON.stringify(payload);
            while(out.length>62000&&payload.items.length>0){{
                payload.items.pop();
                out=JSON.stringify(payload);
            }}
            console.debug(P+out);
        }}catch(_e){{}}}})();"##,
        prefix = prefix_json,
        max_items = MAX_MEDIA_ITEMS
    )
}

fn build_media_observer_js() -> String {
    let prefix_json =
        serde_json::to_string(media_bridge_prefix()).unwrap_or_else(|_| "\"__AURORA_MEDIA__:\"".to_string());
    format!(
        "(function(){{try{{\
         if(window.__auroraMediaInit)return;window.__auroraMediaInit=true;\
         var P={prefix};\
         var last='';\
         function report(){{\
           try{{\
             var els=document.querySelectorAll('video,audio');\
             var has=els.length>0,playing=false;\
             for(var i=0;i<els.length;i++){{if(!els[i].paused&&!els[i].ended&&els[i].readyState>1){{playing=true;break;}}}}\
             var pip=!!document.pictureInPictureElement;\
             var s=JSON.stringify({{h:has,p:playing,pip:pip}});\
             if(s!==last){{last=s;console.debug(P+s);}}\
           }}catch(_e){{}}\
         }}\
         ['play','pause','ended','loadedmetadata','enterpictureinpicture','leavepictureinpicture'].forEach(function(ev){{\
           document.addEventListener(ev,report,true);\
         }});\
         setTimeout(report,600);\
         }}catch(_e){{}}}})();",
        prefix = prefix_json
    )
}

static CEF_SHARED: OnceLock<Mutex<CefRuntimeShared>> = OnceLock::new();
static NEXT_POPUP_SEQ: AtomicUsize = AtomicUsize::new(1);
static NEXT_CERT_PROMPT_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_JS_DIALOG_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_PERMISSION_PROMPT_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_EXT_PROTOCOL_PROMPT_ID: AtomicU64 = AtomicU64::new(1);

fn shared_state() -> &'static Mutex<CefRuntimeShared> {
    CEF_SHARED.get_or_init(|| Mutex::new(CefRuntimeShared::default()))
}

unsafe fn cef_browser_id(browser: *mut CefBrowser) -> Option<i32> {
    if browser.is_null() {
        return None;
    }
    (*browser)
        .get_identifier
        .map(|f| f(browser))
        .filter(|&id| id > 0)
}

fn lookup_tab_id(
    shared: &CefRuntimeShared,
    bid: Option<i32>,
    bptr: usize,
) -> Option<String> {
    if let Some(id) = bid {
        if let Some(tid) = shared.browser_id_to_tab.get(&id) {
            return Some(tid.clone());
        }
    }
    shared.browser_to_tab.get(&bptr).cloned()
}

fn lookup_popup_ptr(
    shared: &CefRuntimeShared,
    bid: Option<i32>,
    bptr: usize,
) -> Option<usize> {
    if let Some(id) = bid {
        if let Some(&ptr) = shared.popup_id_to_ptr.get(&id) {
            if shared.popup_browsers.contains_key(&ptr) {
                return Some(ptr);
            }
        }
    }
    if shared.popup_browsers.contains_key(&bptr) {
        Some(bptr)
    } else {
        None
    }
}

fn is_popup_browser(shared: &CefRuntimeShared, bid: Option<i32>, bptr: usize) -> bool {
    lookup_popup_ptr(shared, bid, bptr).is_some()
}

fn canonical_browser_ptr(shared: &CefRuntimeShared, bid: Option<i32>, bptr: usize) -> usize {
    if let Some(tid) = lookup_tab_id(shared, bid, bptr) {
        if let Some(entry) = shared.tabs.get(&tid) {
            return entry.browser_ptr;
        }
    }
    if let Some(pptr) = lookup_popup_ptr(shared, bid, bptr) {
        return pptr;
    }
    bptr
}

fn remove_tab_browser_mapping(
    shared: &mut CefRuntimeShared,
    bid: Option<i32>,
    bptr: usize,
) -> Option<String> {
    let from_id = bid.and_then(|id| shared.browser_id_to_tab.remove(&id));
    let from_ptr = shared.browser_to_tab.remove(&bptr);
    let tab_id = from_id.or(from_ptr)?;
    let extra = shared
        .tabs
        .get(&tab_id)
        .map(|entry| (entry.browser_ptr, entry.browser_id));
    if let Some((eptr, eid)) = extra {
        if eptr != bptr {
            shared.browser_to_tab.remove(&eptr);
        }
        if let Some(id) = eid {
            if Some(id) != bid {
                shared.browser_id_to_tab.remove(&id);
            }
        }
    }
    Some(tab_id)
}

fn remove_popup_browser_mapping(
    shared: &mut CefRuntimeShared,
    bid: Option<i32>,
    bptr: usize,
) -> Option<PopupBrowserMeta> {
    let canonical_ptr = bid
        .and_then(|id| shared.popup_id_to_ptr.remove(&id))
        .unwrap_or(bptr);
    let removed = shared
        .popup_browsers
        .remove(&canonical_ptr)
        .or_else(|| shared.popup_browsers.remove(&bptr));
    if let Some(ref meta) = removed {
        if let Some(mid) = meta.browser_id {
            shared.popup_id_to_ptr.remove(&mid);
        }
    }
    removed
}

fn extract_origin_label(url: &str) -> String {
    let trimmed = url.trim();
    if let Some((scheme, rest)) = trimmed.split_once("://") {
        let host = rest.split(['/', '?', '#']).next().unwrap_or("");
        if !host.is_empty() {
            return format!("{}://{}", scheme, host);
        }
    }
    if trimmed.is_empty() || trimmed.starts_with("about:") {
        return String::new();
    }
    trimmed.chars().take(64).collect()
}

fn extract_host_from_url(url: &str) -> String {
    let trimmed = url.trim();
    if let Some((_, rest)) = trimmed.split_once("://") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host_port = authority.rsplit('@').next().unwrap_or(authority);
        if host_port.starts_with('[') {
            if let Some(end) = host_port.find(']') {
                return host_port[..=end].to_ascii_lowercase();
            }
        }
        return host_port
            .split(':')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
    }
    String::new()
}

fn format_popup_window_title(title: &str, origin: &str) -> String {
    let clean_title = title.trim();
    let clean_origin = origin.trim();
    match (clean_title.is_empty(), clean_origin.is_empty()) {
        (false, false) => format!("{} — {} (Aurora)", clean_title, clean_origin),
        (false, true) => format!("{} — Aurora", clean_title),
        (true, false) => format!("{} — Aurora", clean_origin),
        (true, true) => "Aurora".to_string(),
    }
}

fn html_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(((bytes.len() + 2) / 3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn describe_net_error(error_code: i32, error_text: &str) -> (&'static str, &'static str, &'static str) {
    match error_code {
        -105 | -137 => (
            "Site can't be reached",
            "The server's DNS address could not be resolved.",
            "ERR_NAME_NOT_RESOLVED",
        ),
        -106 => (
            "No internet connection",
            "You are currently offline. Check your Wi-Fi or Ethernet connection.",
            "ERR_INTERNET_DISCONNECTED",
        ),
        -102 => (
            "Connection refused",
            "The destination host actively refused the connection.",
            "ERR_CONNECTION_REFUSED",
        ),
        -118 | -7 => (
            "Connection timed out",
            "The server took too long to respond. Try reloading in a moment.",
            "ERR_CONNECTION_TIMED_OUT",
        ),
        -101 | -103 | -104 => (
            "Connection interrupted",
            "The network connection was reset or closed unexpectedly.",
            "ERR_CONNECTION_RESET",
        ),
        -109 | -108 => (
            "Address unreachable",
            "Unable to reach the destination network address.",
            "ERR_ADDRESS_UNREACHABLE",
        ),
        -200 | -201 | -202 | -203 | -204 | -206 | -207 | -208 | -210 | -211 | -212 | -214 | -217 => (
            "Your connection is not private",
            "Attackers might be trying to steal your information because this site's security certificate could not be verified.",
            "ERR_CERT_INVALID",
        ),
        -107 | -113 | -117 | -125 | -148 | -167 => (
            "Secure connection failed",
            "A secure TLS/SSL handshake with this server could not be completed.",
            "ERR_SSL_PROTOCOL_ERROR",
        ),
        -300 => (
            "Invalid web address",
            "The requested URL format is not valid.",
            "ERR_INVALID_URL",
        ),
        -310 => (
            "Too many redirects",
            "This page redirected you too many times.",
            "ERR_TOO_MANY_REDIRECTS",
        ),
        -324 => (
            "Page didn't send any data",
            "The server closed the connection without sending a response.",
            "ERR_EMPTY_RESPONSE",
        ),
        _ => (
            "This page isn't working",
            "Unable to load the requested web page.",
            if error_text.is_empty() { "ERR_FAILED" } else { "ERR_LOAD_FAILED" },
        ),
    }
}

fn build_net_error_page_data_url(
    error_code: i32,
    error_text: &str,
    failed_url: &str,
    dark_mode: bool,
) -> String {
    let (heading, summary, fallback_code) = describe_net_error(error_code, error_text);
    let code_label = if error_text.trim().is_empty() {
        format!("{} ({})", fallback_code, error_code)
    } else {
        format!("{} ({})", error_text.trim(), error_code)
    };
    let host = extract_host_from_url(failed_url);
    let safe_url_html = html_escape(failed_url);
    let safe_host_html = if host.is_empty() {
        safe_url_html.clone()
    } else {
        html_escape(&host)
    };
    let url_json = serde_json::to_string(failed_url).unwrap_or_else(|_| "\"about:blank\"".to_string());
    let (bg, card_bg, border, text_pri, text_sec, accent, accent_hover, pill_bg) = if dark_mode {
        ("#0B0F17", "#151D2C", "#28344C", "#F1F5F9", "#94A3B8", "#2563EB", "#1D4ED8", "#1E293B")
    } else {
        ("#F5F7FA", "#FFFFFF", "#D2DCE8", "#0F172A", "#475569", "#2563EB", "#1D4ED8", "#EFF3F8")
    };
    let is_cert = (-219..=-200).contains(&error_code);
    let icon_color = if is_cert { "#DC2626" } else { accent };
    let html = format!(
        r#"<!DOCTYPE html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>{safe_host} - {heading}</title>
<style>
  *{{box-sizing:border-box;margin:0;padding:0}}
  body{{font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,sans-serif;background:{bg};color:{text_pri};min-height:100vh;display:flex;align-items:center;justify-content:center;padding:24px}}
  .card{{width:100%;max-width:560px;background:{card_bg};border:1px solid {border};border-radius:14px;padding:30px;box-shadow:0 10px 30px rgba(0,0,0,.14)}}
  .badge{{display:inline-flex;align-items:center;gap:6px;background:{pill_bg};border:1px solid {border};border-radius:999px;padding:5px 11px;font-size:12px;font-weight:600;color:{icon_color};margin-bottom:16px}}
  h1{{font-size:22px;font-weight:700;margin-bottom:10px;line-height:1.25}}
  p{{font-size:14px;line-height:1.55;color:{text_sec};margin-bottom:14px}}
  .url-box{{background:{pill_bg};border:1px solid {border};border-radius:8px;padding:10px 12px;font-family:ui-monospace,SFMono-Regular,Consolas,monospace;font-size:12px;color:{text_pri};word-break:break-all;margin-bottom:16px}}
  .meta{{font-size:12px;color:{text_sec};margin-bottom:22px}}
  .actions{{display:flex;gap:10px;flex-wrap:wrap}}
  button{{border:0;border-radius:8px;padding:9px 18px;font-size:13px;font-weight:600;cursor:pointer;transition:background .12s}}
  .btn-primary{{background:{accent};color:#fff}}
  .btn-primary:hover{{background:{accent_hover}}}
  .btn-secondary{{background:{pill_bg};color:{text_pri};border:1px solid {border}}}
</style></head>
<body><main class="card">
  <div class="badge">{badge_label}</div>
  <h1>{heading}</h1>
  <p>{summary}</p>
  <div class="url-box">{safe_url}</div>
  <div class="meta">Error code: <strong>{code_label}</strong></div>
  <div class="actions">
    <button class="btn-primary" id="retry-btn">Try Again</button>
    <button class="btn-secondary" id="back-btn" style="display:none">Go Back</button>
  </div>
</main>
<script>
  var targetUrl = {url_json};
  document.getElementById('retry-btn').addEventListener('click', function(){{ window.location.replace(targetUrl); }});
  var backBtn = document.getElementById('back-btn');
  if (window.history.length > 1) {{
    backBtn.style.display = 'inline-block';
    backBtn.addEventListener('click', function(){{ window.history.back(); }});
  }}
</script>
</body></html>"#,
        safe_host = safe_host_html,
        heading = html_escape(heading),
        badge_label = if is_cert { "Security Warning" } else { "Connection Error" },
        summary = html_escape(summary),
        safe_url = safe_url_html,
        code_label = html_escape(&code_label),
        url_json = url_json,
        bg = bg,
        card_bg = card_bg,
        border = border,
        text_pri = text_pri,
        text_sec = text_sec,
        accent = accent,
        accent_hover = accent_hover,
        pill_bg = pill_bg,
        icon_color = icon_color,
    );
    format!(
        "data:text/html;charset=utf-8;base64,{}#aurora-error",
        base64_encode(html.as_bytes())
    )
}

// ============================================================================
// Ref-counted CEF C-API Handlers (prevent NULL CefClient / lifetime crashes)
// ============================================================================

#[repr(C)]
struct AuroraApp {
    raw: CefApp,
    ref_count: AtomicUsize,
}

impl AuroraApp {
    fn new_raw() -> *mut CefApp {
        let boxed = Box::new(Self {
            raw: CefApp {
                base: CefBaseRefCounted {
                    size: std::mem::size_of::<CefApp>(),
                    add_ref: Some(app_add_ref),
                    release: Some(app_release),
                    has_one_ref: Some(app_has_one_ref),
                    has_at_least_one_ref: Some(app_has_at_least_one_ref),
                },
                on_before_command_line_processing: Some(app_on_before_command_line_processing),
                on_register_custom_schemes: std::ptr::null(),
                get_resource_bundle_handler: std::ptr::null(),
                get_browser_process_handler: std::ptr::null(),
                get_render_process_handler: std::ptr::null(),
            },
            ref_count: AtomicUsize::new(1),
        });
        Box::into_raw(boxed) as *mut CefApp
    }
}

unsafe extern "system" fn app_add_ref(base: *mut CefBaseRefCounted) {
    if base.is_null() {
        return;
    }
    let this = &*(base as *const AuroraApp);
    this.ref_count.fetch_add(1, Ordering::Relaxed);
}

unsafe extern "system" fn app_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut AuroraApp;
    if (*this).ref_count.fetch_sub(1, Ordering::Release) == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this));
        return 1;
    }
    0
}

unsafe extern "system" fn app_has_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const AuroraApp);
    if this.ref_count.load(Ordering::Acquire) == 1 { 1 } else { 0 }
}

unsafe extern "system" fn app_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const AuroraApp);
    if this.ref_count.load(Ordering::Acquire) > 0 { 1 } else { 0 }
}

unsafe extern "system" fn app_on_before_command_line_processing(
    _self: *mut CefApp,
    process_type: *const CefStringUtf16,
    command_line: *mut CefCommandLine,
) {
    if command_line.is_null() {
        return;
    }
    let proc_type = cef_string_to_rust(process_type);
    if !proc_type.is_empty() {
        return;
    }
    let flags = shared_state()
        .lock()
        .map(|s| s.app_args.clone())
        .unwrap_or_default();

    let mut enabled_features: Vec<String> = Vec::new();
    let mut disabled_features: Vec<String> = Vec::new();
    for flag in flags {
        let trimmed = flag.trim().trim_start_matches("--");
        if trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case("enable-extensions")
            || trimmed.starts_with("load-extension")
        {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            if k.eq_ignore_ascii_case("enable-features") {
                for feat in v.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()) {
                    if !enabled_features.iter().any(|f| f.eq_ignore_ascii_case(feat)) {
                        enabled_features.push(feat.to_string());
                    }
                }
                continue;
            }
            if k.eq_ignore_ascii_case("disable-features") {
                for feat in v.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()) {
                    if !disabled_features.iter().any(|f| f.eq_ignore_ascii_case(feat)) {
                        disabled_features.push(feat.to_string());
                    }
                }
                continue;
            }
            if let Some(f) = (*command_line).append_switch_with_value {
                let key_s = OwnedCefString::from_str(k);
                let val_s = OwnedCefString::from_str(v);
                f(command_line, &key_s.raw, &val_s.raw);
            }
        } else if let Some(f) = (*command_line).append_switch {
            let key_s = OwnedCefString::from_str(trimmed);
            f(command_line, &key_s.raw);
        }
    }
    // Enable modern minimal overlay scrollbars across all Chromium pages & frames.
    for feat in ["OverlayScrollbar", "FluentScrollbar", "FluentOverlayScrollbar"] {
        if !enabled_features.iter().any(|f| f.eq_ignore_ascii_case(feat)) {
            enabled_features.push(feat.to_string());
        }
    }
    // Prevent Chromium's native occlusion tracker from freezing/dropping child HWND frames
    // behind overlapping Windows 11 apps and blending stale swapchain surfaces on restore.
    // Also disable background MediaRouter/DIAL discovery and WinRT geolocation so Windows 11
    // 24H2 does not show an unsolicited OS Location permission prompt on startup.
    for feat in [
        "CalculateNativeWinOcclusion",
        "MediaRouter",
        "DialMediaRouteProvider",
        "WinrtGeolocationImplementation",
    ] {
        if !disabled_features.iter().any(|f| f.eq_ignore_ascii_case(feat)) {
            disabled_features.push(feat.to_string());
        }
    }
    if let Some(f) = (*command_line).append_switch_with_value {
        let key_s = OwnedCefString::from_str("enable-features");
        let val_s = OwnedCefString::from_str(&enabled_features.join(","));
        f(command_line, &key_s.raw, &val_s.raw);

        let dkey_s = OwnedCefString::from_str("disable-features");
        let dval_s = OwnedCefString::from_str(&disabled_features.join(","));
        f(command_line, &dkey_s.raw, &dval_s.raw);
    }
    if let Some(f) = (*command_line).append_switch {
        for sw in [
            "disable-extensions",
            "disable-component-extensions-with-background-pages",
            // Keep native Windows 11 DirectComposition active for CEF 131 WS_CHILD swapchains;
            // disabling it breaks ANGLE/D3D11 presentation and can punch transparent holes
            // through borderless hosts to windows behind Aurora.
            // Reduce idle background CPU/network overhead in embedded browser sessions.
            "disable-background-networking",
            "disable-component-update",
            "disable-default-apps",
            "disable-sync",
            // Faster cold launch & lower idle memory/IO without affecting web compatibility.
            "no-first-run",
            "no-default-browser-check",
            "disable-breakpad",
            "disable-domain-reliability",
        ] {
            let key_s = OwnedCefString::from_str(sw);
            f(command_line, &key_s.raw);
        }
    }
}

#[repr(C)]
struct AuroraLifeSpanHandler {
    raw: CefLifeSpanHandler,
    ref_count: AtomicUsize,
    tab_id: String,
    is_incognito: bool,
    initially_visible: bool,
}

impl AuroraLifeSpanHandler {
    fn new_raw(tab_id: String, is_incognito: bool, initially_visible: bool) -> *mut Self {
        Box::into_raw(Box::new(Self {
            raw: CefLifeSpanHandler {
                base: CefBaseRefCounted {
                    size: std::mem::size_of::<CefLifeSpanHandler>(),
                    add_ref: Some(lsh_add_ref),
                    release: Some(lsh_release),
                    has_one_ref: Some(lsh_has_one_ref),
                    has_at_least_one_ref: Some(lsh_has_at_least_one_ref),
                },
                on_before_popup: Some(lsh_on_before_popup),
                on_before_popup_aborted: std::ptr::null(),
                on_before_dev_tools_popup: std::ptr::null(),
                on_after_created: Some(lsh_on_after_created),
                do_close: Some(lsh_do_close),
                on_before_close: Some(lsh_on_before_close),
            },
            ref_count: AtomicUsize::new(1),
            tab_id,
            is_incognito,
            initially_visible,
        }))
    }
}

unsafe extern "system" fn lsh_add_ref(base: *mut CefBaseRefCounted) {
    if base.is_null() {
        return;
    }
    let this = &*(base as *const AuroraLifeSpanHandler);
    this.ref_count.fetch_add(1, Ordering::Relaxed);
}

unsafe extern "system" fn lsh_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut AuroraLifeSpanHandler;
    if (*this).ref_count.fetch_sub(1, Ordering::Release) == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this));
        return 1;
    }
    0
}

unsafe extern "system" fn lsh_has_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const AuroraLifeSpanHandler);
    if this.ref_count.load(Ordering::Acquire) == 1 { 1 } else { 0 }
}

unsafe extern "system" fn lsh_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const AuroraLifeSpanHandler);
    if this.ref_count.load(Ordering::Acquire) > 0 { 1 } else { 0 }
}

unsafe extern "system" fn lsh_on_before_popup(
    _self: *mut CefLifeSpanHandler,
    browser: *mut CefBrowser,
    _frame: *mut CefFrame,
    popup_id: c_int,
    target_url: *const CefStringUtf16,
    target_frame_name: *const CefStringUtf16,
    target_disposition: c_int,
    _user_gesture: c_int,
    popup_features: *const CefPopupFeatures,
    window_info: *mut CefWindowInfo,
    client: *mut *mut CefClient,
    _settings: *mut CefBrowserSettings,
    _extra_info: *mut *mut c_void,
    no_javascript_access: *mut c_int,
) -> c_int {
    let url = cef_string_to_rust(target_url);
    if let Some(install_req) = extract_aurora_install_request(&url) {
        if let Ok(mut shared) = shared_state().lock() {
            shared.pending_webstore_installs.push(install_req);
        }
        return 1;
    }
    match classify_external_protocol_url(&url) {
        ExternalUrlAction::NotExternal => {}
        ExternalUrlAction::BlockSilently => return 1,
        ExternalUrlAction::External {
            scheme,
            url: clean_url,
            app_label,
        } => {
            let origin = if !browser.is_null() {
                browser_current_origin_label(browser)
            } else {
                String::new()
            };
            handle_external_protocol_attempt(browser, &origin, &scheme, &clean_url, &app_label);
            return 1;
        }
    }
    let low = url.trim().to_ascii_lowercase();
    if low.starts_with("chrome://")
        || low.starts_with("chrome-extension://")
        || low.starts_with("devtools://")
    {
        return 1;
    }

    let frame_name = cef_string_to_rust(target_frame_name);
    let frame_low = frame_name.trim().to_ascii_lowercase();
    let has_named_target = !frame_low.is_empty()
        && !matches!(frame_low.as_str(), "_blank" | "_self" | "_parent" | "_top");
    let pf = if !popup_features.is_null() {
        Some(&*popup_features)
    } else {
        None
    };
    let wants_popup_window = target_disposition == CEF_WOD_NEW_POPUP
        || target_disposition == CEF_WOD_NEW_WINDOW
        || pf
            .map(|f| f.is_popup != 0 || f.width_set != 0 || f.height_set != 0)
            .unwrap_or(false)
        || has_named_target
        || ((low.is_empty() || low == "about:blank")
            && target_disposition == CEF_WOD_NEW_FOREGROUND_TAB);

    if wants_popup_window && !window_info.is_null() && !client.is_null() {
        let popup_seq = NEXT_POPUP_SEQ.fetch_add(1, Ordering::Relaxed);
        let popup_tab_id = format!("__popup_{}_{}", popup_id, popup_seq);
        let opener_id = cef_browser_id(browser);
        let opener_ptr = browser as usize;
        let inc = shared_state()
            .lock()
            .map(|shared| {
                shared.is_incognito_window
                    || lookup_tab_id(&shared, opener_id, opener_ptr)
                        .map(|tid| shared.incognito_tabs.contains(&tid))
                        .unwrap_or(false)
                    || lookup_popup_ptr(&shared, opener_id, opener_ptr)
                        .and_then(|pptr| shared.popup_browsers.get(&pptr))
                        .map(|p| p.is_incognito)
                        .unwrap_or(false)
            })
            .unwrap_or(false);

        const WS_OVERLAPPEDWINDOW_VISIBLE: u32 = 0x00CF_0000 | 0x1000_0000 | 0x0200_0000;
        const CEF_RUNTIME_STYLE_ALLOY: i32 = 2;
        let (px, py, pw, ph) = if let Some(f) = pf {
            (
                if f.x_set != 0 { f.x } else { 140 },
                if f.y_set != 0 { f.y } else { 80 },
                if f.width_set != 0 && f.width > 0 {
                    f.width.clamp(380, 1440)
                } else {
                    560
                },
                if f.height_set != 0 && f.height > 0 {
                    f.height.clamp(420, 980)
                } else {
                    700
                },
            )
        } else {
            (140, 80, 560, 700)
        };

        (*window_info).runtime_style = CEF_RUNTIME_STYLE_ALLOY;
        (*window_info).parent_window = 0;
        (*window_info).style = WS_OVERLAPPEDWINDOW_VISIBLE;
        (*window_info).bounds = CefRect {
            x: px,
            y: py,
            width: pw,
            height: ph,
        };
        let origin = extract_origin_label(&url);
        let init_title = format_popup_window_title("", &origin);
        assign_cef_string_utf16(&mut (*window_info).window_name, &init_title);
        if !no_javascript_access.is_null() {
            *no_javascript_access = 0;
        }
        *client = AuroraClient::new_raw_with_options(popup_tab_id, inc, true);
        return 0;
    }

    if !low.is_empty() && low != "about:blank" {
        if let Ok(mut shared) = shared_state().lock() {
            shared.pending_popup_tabs.push(PendingPopupTab {
                url,
                background: target_disposition == CEF_WOD_NEW_BACKGROUND_TAB,
            });
        }
    }
    1
}

unsafe extern "system" fn lsh_on_after_created(
    self_: *mut CefLifeSpanHandler,
    browser: *mut CefBrowser,
) {
    if self_.is_null() || browser.is_null() {
        return;
    }
    let this = &*(self_ as *const AuroraLifeSpanHandler);
    let tab_id = this.tab_id.clone();
    let handler_incognito = this.is_incognito;
    let initially_visible = this.initially_visible;
    let is_popup_window = tab_id.starts_with("__popup_");
    trace_log(&format!("on_after_created tab={} popup={}", tab_id, is_popup_window));

    if let Some(add_ref) = (*browser).base.add_ref {
        add_ref(&mut (*browser).base);
    }

    let is_ext_bg = tab_id == "__ext_bg__";
    let is_superseded_tab = !is_popup_window
        && !is_ext_bg
        && tab_id != "__ext_popup__"
        && tab_id != "__ext_side_panel__"
        && tab_id != "__split_pane__"
        && shared_state()
            .lock()
            .map(|s| {
                !s.active_main_tab_id.is_empty()
                    && (!s.main_viewport_visible || s.active_main_tab_id != tab_id)
            })
            .unwrap_or(false);
    let effective_initially_visible = initially_visible && !is_superseded_tab && !is_ext_bg;

    let should_unfocus_new_browser = !is_popup_window
        && tab_id != "__ext_popup__"
        && tab_id != "__ext_side_panel__"
        && (!effective_initially_visible
            || shared_state()
                .lock()
                .map(|s| {
                    s.ui_holds_focus
                        || s.parent_focus_grace_until
                            .map(|t| std::time::Instant::now() < t)
                            .unwrap_or(false)
                })
                .unwrap_or(false));

    let child_hwnd = if let Some(get_host) = (*browser).get_host {
        let host = get_host(browser);
        if !host.is_null() {
            let hwnd = (*host)
                .get_window_handle
                .map(|f| f(host))
                .filter(|&h| h != 0);
            if !effective_initially_visible && !is_popup_window && tab_id != "__ext_popup__" {
                #[cfg(target_os = "windows")]
                if let Some(h_val) = hwnd {
                    if is_valid_win32_window(h_val) {
                        use windows_sys::Win32::Graphics::Gdi::SetWindowRgn;
                        use windows_sys::Win32::UI::WindowsAndMessaging::{
                            SetWindowPos, ShowWindow, HWND_BOTTOM, SWP_HIDEWINDOW, SWP_NOACTIVATE,
                            SWP_NOMOVE, SWP_NOSIZE, SW_HIDE,
                        };
                        let hw = h_val as windows_sys::Win32::Foundation::HWND;
                        SetWindowPos(
                            hw,
                            HWND_BOTTOM,
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_HIDEWINDOW,
                        );
                        ShowWindow(hw, SW_HIDE);
                        SetWindowRgn(hw, std::ptr::null_mut(), 0);
                    }
                }
                if let Some(was_hidden) = (*host).was_hidden {
                    was_hidden(host, 1);
                }
            }
            if should_unfocus_new_browser {
                if let Some(set_focus) = (*host).set_focus {
                    set_focus(host, 0);
                }
            }
            if let Some(rel) = (*host).base.release {
                rel(&mut (*host).base);
            }
            hwnd
        } else {
            None
        }
    } else {
        None
    };

    let bptr = browser as usize;
    let bid = cef_browser_id(browser);
    if is_popup_window {
        if let Ok(mut shared) = shared_state().lock() {
            let is_incog = shared.is_incognito_window || handler_incognito;
            if let Some(id) = bid {
                shared.popup_id_to_ptr.insert(id, bptr);
            }
            shared.popup_browsers.insert(
                bptr,
                PopupBrowserMeta {
                    browser_ptr: bptr,
                    browser_id: bid,
                    hwnd: child_hwnd.unwrap_or(0),
                    title: String::new(),
                    origin: String::new(),
                    is_incognito: is_incog,
                    saved_fs: None,
                },
            );
        }
        return;
    }

    let (old_to_release, queued_nav_url, initial_zoom) = if let Ok(mut shared) = shared_state().lock() {
        let old = shared.tabs.remove(&tab_id).map(|o| {
            shared.browser_to_tab.remove(&o.browser_ptr);
            if let Some(oid) = o.browser_id {
                shared.browser_id_to_tab.remove(&oid);
            }
            o.browser_ptr
        });
        let queued = shared.pending_nav_urls.remove(&tab_id);
        let init_z = shared.pending_initial_zooms.remove(&tab_id).filter(|&z| z != 100);
        shared.status_messages.remove(&tab_id);
        shared.active_tooltips.remove(&tab_id);
        shared.browser_to_tab.insert(bptr, tab_id.clone());
        if let Some(id) = bid {
            shared.browser_id_to_tab.insert(id, tab_id.clone());
        }
        shared.tabs.insert(
            tab_id,
            TabCefEntry {
                browser_ptr: bptr,
                browser_id: bid,
                child_hwnd,
                title: None,
                url: None,
                favicon_url: None,
                is_loading: Some(true),
                loading_progress: Some(0.08),
                can_go_back: false,
                can_go_forward: false,
                zoom_percent: None,
                last_zoom_percent: init_z,
                zoom_sync_hold_until: init_z
                    .map(|_| std::time::Instant::now() + std::time::Duration::from_millis(250)),
                nav_history: None,
                last_nav_history: None,
            },
        );
        (old, queued, init_z)
    } else {
        (None, None, None)
    };
    if let Some(old_ptr) = old_to_release {
        let old_b = old_ptr as *mut CefBrowser;
        if !old_b.is_null() {
            if let Some(rel) = (*old_b).base.release {
                rel(&mut (*old_b).base);
            }
        }
    }
    if let Some(pct) = initial_zoom {
        if let Some(get_host) = (*browser).get_host {
            let host = get_host(browser);
            if !host.is_null() {
                if let Some(set_z) = (*host).set_zoom_level {
                    set_z(host, percent_to_cef_zoom_level(pct));
                }
                if let Some(rel) = (*host).base.release {
                    rel(&mut (*host).base);
                }
            }
        }
    }
    if let Some(next_url) = queued_nav_url {
        if !next_url.is_empty() {
            if let Some(get_frame) = (*browser).get_main_frame {
                let frame = get_frame(browser);
                if !frame.is_null() {
                    if let Some(load_url) = (*frame).load_url {
                        let url_s = OwnedCefString::from_str(&next_url);
                        load_url(frame, &url_s.raw);
                    }
                    if let Some(rel) = (*frame).base.release {
                        rel(&mut (*frame).base);
                    }
                }
            }
        }
    }
}

unsafe extern "system" fn lsh_do_close(
    self_: *mut CefLifeSpanHandler,
    browser: *mut CefBrowser,
) -> c_int {
    if !self_.is_null() {
        let this = &*(self_ as *const AuroraLifeSpanHandler);
        if this.tab_id == "__devtools__" || this.tab_id.starts_with("__popup_") {
            return 0;
        }
    }
    #[cfg(target_os = "windows")]
    {
        if !browser.is_null() {
            if let Some(get_host) = (*browser).get_host {
                let host = get_host(browser);
                if !host.is_null() {
                    if let Some(get_hwnd) = (*host).get_window_handle {
                        let child_hwnd = get_hwnd(host);
                        if child_hwnd != 0 {
                            use windows_sys::Win32::UI::WindowsAndMessaging::{
                                DestroyWindow, IsWindow, ShowWindow, SW_HIDE,
                            };
                            let h = child_hwnd as windows_sys::Win32::Foundation::HWND;
                            if IsWindow(h) != 0 {
                                ShowWindow(h, SW_HIDE);
                                DestroyWindow(h);
                            }
                        }
                    }
                    if let Some(rel) = (*host).base.release {
                        rel(&mut (*host).base);
                    }
                }
            }
        }
    }
    // Return 1 (true) so CEF does NOT post WM_CLOSE to the parent/root Slint window.
    1
}

unsafe extern "system" fn lsh_on_before_close(
    _self: *mut CefLifeSpanHandler,
    browser: *mut CefBrowser,
) {
    if browser.is_null() {
        return;
    }
    let bptr = browser as usize;
    let bid = cef_browser_id(browser);
    trace_log(&format!("on_before_close bptr={:#x} id={:?}", bptr, bid));
    let (removed_ptr, orphaned_cert_cbs, orphaned_js_cbs, orphaned_perm_cbs) =
        if let Ok(mut shared) = shared_state().lock() {
            let match_ptr = canonical_browser_ptr(&shared, bid, bptr);
            let mut cbs = Vec::new();
            let drop_ids: Vec<u64> = shared
                .pending_cert_callbacks
                .iter()
                .filter(|(_, e)| e.browser_ptr == bptr || e.browser_ptr == match_ptr)
                .map(|(&id, _)| id)
                .collect();
            for id in drop_ids {
                if let Some(entry) = shared.pending_cert_callbacks.remove(&id) {
                    cbs.push(entry.callback_ptr);
                }
            }
            let st = &mut *shared;
            let keep = &st.pending_cert_callbacks;
            st.pending_cert_prompts
                .retain(|p| keep.contains_key(&p.id));

            let mut js_cbs = Vec::new();
            let drop_js_ids: Vec<u64> = shared
                .pending_js_callbacks
                .iter()
                .filter(|(_, e)| e.browser_ptr == bptr || e.browser_ptr == match_ptr)
                .map(|(&id, _)| id)
                .collect();
            for id in drop_js_ids {
                if let Some(entry) = shared.pending_js_callbacks.remove(&id) {
                    js_cbs.push(entry.callback_ptr);
                }
                shared.cancelled_js_dialog_ids.push(id);
            }
            let st = &mut *shared;
            let keep = &st.pending_js_callbacks;
            st.pending_js_dialogs
                .retain(|p| keep.contains_key(&p.id));
            shared.js_dialog_counts_by_browser.remove(&bptr);
            shared.js_dialog_counts_by_browser.remove(&match_ptr);
            shared.suppressed_js_browsers.remove(&bptr);
            shared.suppressed_js_browsers.remove(&match_ptr);

            let mut perm_cbs = Vec::new();
            let drop_perm_ids: Vec<u64> = shared
                .pending_permission_callbacks
                .iter()
                .filter(|(_, e)| e.browser_ptr == bptr || e.browser_ptr == match_ptr)
                .map(|(&id, _)| id)
                .collect();
            for id in drop_perm_ids {
                if let Some(entry) = shared.pending_permission_callbacks.remove(&id) {
                    perm_cbs.push((entry.kind, entry.callback_ptr));
                }
                shared.cancelled_permission_prompt_ids.push(id);
            }
            let st = &mut *shared;
            let keep = &st.pending_permission_callbacks;
            st.pending_permission_prompts
                .retain(|p| keep.contains_key(&p.id));

            let drop_ext_ids: Vec<u64> = shared
                .pending_external_entries
                .iter()
                .filter(|(_, e)| e.browser_ptr == bptr || e.browser_ptr == match_ptr)
                .map(|(&id, _)| id)
                .collect();
            for id in drop_ext_ids {
                shared.pending_external_entries.remove(&id);
                shared.cancelled_external_prompt_ids.push(id);
            }
            let st = &mut *shared;
            let keep = &st.pending_external_entries;
            st.pending_external_prompts
                .retain(|p| keep.contains_key(&p.id));
            shared
                .recent_external_triggers
                .retain(|&(ptr, _), _| ptr != bptr && ptr != match_ptr);

            let ptr = if let Some(popup) = remove_popup_browser_mapping(&mut shared, bid, bptr) {
                Some(popup.browser_ptr)
            } else if let Some(tab_id) = remove_tab_browser_mapping(&mut shared, bid, bptr) {
                shared.incognito_tabs.remove(&tab_id);
                shared.error_tab_urls.remove(&tab_id);
                shared.status_messages.remove(&tab_id);
                shared.active_tooltips.remove(&tab_id);
                shared.tabs.remove(&tab_id).map(|e| e.browser_ptr)
            } else {
                None
            };
            (ptr, cbs, js_cbs, perm_cbs)
        } else {
            (None, Vec::new(), Vec::new(), Vec::new())
        };
    for cb_ptr in orphaned_cert_cbs {
        let cb = cb_ptr as *mut CefCallback;
        if !cb.is_null() {
            if let Some(cancel_fn) = (*cb).cancel {
                cancel_fn(cb);
            }
            if let Some(rel) = (*cb).base.release {
                rel(&mut (*cb).base);
            }
        }
    }
    for cb_ptr in orphaned_js_cbs {
        let cb = cb_ptr as *mut CefJSDialogCallback;
        if !cb.is_null() {
            if let Some(cont_fn) = (*cb).cont {
                cont_fn(cb, 0, std::ptr::null());
            }
            if let Some(rel) = (*cb).base.release {
                rel(&mut (*cb).base);
            }
        }
    }
    for (kind, cb_ptr) in orphaned_perm_cbs {
        dismiss_and_release_permission_callback(kind, cb_ptr);
    }
    if let Some(ptr) = removed_ptr {
        let b = ptr as *mut CefBrowser;
        if !b.is_null() {
            if let Some(rel) = (*b).base.release {
                rel(&mut (*b).base);
            }
        }
    }
}

#[repr(C)]
struct AuroraLoadHandler {
    raw: CefLoadHandler,
    ref_count: AtomicUsize,
}

impl AuroraLoadHandler {
    fn new_raw() -> *mut Self {
        Box::into_raw(Box::new(Self {
            raw: CefLoadHandler {
                base: CefBaseRefCounted {
                    size: std::mem::size_of::<CefLoadHandler>(),
                    add_ref: Some(lh_add_ref),
                    release: Some(lh_release),
                    has_one_ref: Some(lh_has_one_ref),
                    has_at_least_one_ref: Some(lh_has_at_least_one_ref),
                },
                on_loading_state_change: Some(lh_on_loading_state_change),
                on_load_start: Some(lh_on_load_start),
                on_load_end: Some(lh_on_load_end),
                on_load_error: Some(lh_on_load_error),
            },
            ref_count: AtomicUsize::new(1),
        }))
    }
}

unsafe extern "system" fn lh_add_ref(base: *mut CefBaseRefCounted) {
    if base.is_null() {
        return;
    }
    let this = &*(base as *const AuroraLoadHandler);
    this.ref_count.fetch_add(1, Ordering::Relaxed);
}

unsafe extern "system" fn lh_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut AuroraLoadHandler;
    if (*this).ref_count.fetch_sub(1, Ordering::Release) == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this));
        return 1;
    }
    0
}

unsafe extern "system" fn lh_has_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const AuroraLoadHandler);
    if this.ref_count.load(Ordering::Acquire) == 1 { 1 } else { 0 }
}

unsafe extern "system" fn lh_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const AuroraLoadHandler);
    if this.ref_count.load(Ordering::Acquire) > 0 { 1 } else { 0 }
}

unsafe extern "system" fn lh_on_loading_state_change(
    _self: *mut CefLoadHandler,
    browser: *mut CefBrowser,
    is_loading: c_int,
    can_go_back: c_int,
    can_go_forward: c_int,
) {
    if browser.is_null() {
        return;
    }
    let bptr = browser as usize;
    let bid = cef_browser_id(browser);
    if let Ok(mut shared) = shared_state().lock() {
        if let Some(tab_id) = lookup_tab_id(&shared, bid, bptr) {
            if let Some(entry) = shared.tabs.get_mut(&tab_id) {
                let loading = is_loading != 0;
                entry.is_loading = Some(loading);
                if !loading {
                    entry.loading_progress = Some(1.0);
                }
                entry.can_go_back = can_go_back != 0;
                entry.can_go_forward = can_go_forward != 0;
            }
        }
    }
    sync_browser_zoom_on_ui(browser);
    sync_browser_nav_history_on_ui(browser);
}

#[repr(C)]
struct AuroraNavEntryVisitor {
    raw: CefNavigationEntryVisitor,
    ref_count: AtomicUsize,
    entries: Vec<String>,
    current_index: Option<usize>,
    error_tab_url: Option<String>,
}

impl AuroraNavEntryVisitor {
    fn new_raw(error_tab_url: Option<String>) -> *mut Self {
        Box::into_raw(Box::new(Self {
            raw: CefNavigationEntryVisitor {
                base: CefBaseRefCounted {
                    size: std::mem::size_of::<CefNavigationEntryVisitor>(),
                    add_ref: Some(nev_add_ref),
                    release: Some(nev_release),
                    has_one_ref: Some(nev_has_one_ref),
                    has_at_least_one_ref: Some(nev_has_at_least_one_ref),
                },
                visit: Some(nev_visit),
            },
            ref_count: AtomicUsize::new(1),
            entries: Vec::new(),
            current_index: None,
            error_tab_url,
        }))
    }
}

unsafe extern "system" fn nev_add_ref(base: *mut CefBaseRefCounted) {
    if base.is_null() {
        return;
    }
    let this = &*(base as *const AuroraNavEntryVisitor);
    this.ref_count.fetch_add(1, Ordering::Relaxed);
}

unsafe extern "system" fn nev_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut AuroraNavEntryVisitor;
    if (*this).ref_count.fetch_sub(1, Ordering::Release) == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this));
        return 1;
    }
    0
}

unsafe extern "system" fn nev_has_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const AuroraNavEntryVisitor);
    if this.ref_count.load(Ordering::Acquire) == 1 { 1 } else { 0 }
}

unsafe extern "system" fn nev_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const AuroraNavEntryVisitor);
    if this.ref_count.load(Ordering::Acquire) > 0 { 1 } else { 0 }
}

unsafe extern "system" fn nev_visit(
    self_: *mut CefNavigationEntryVisitor,
    entry: *mut CefNavigationEntry,
    current: c_int,
    _index: c_int,
    _total: c_int,
) -> c_int {
    if self_.is_null() || entry.is_null() {
        return 1;
    }
    let this = &mut *(self_ as *mut AuroraNavEntryVisitor);
    let valid = (*entry).is_valid.map(|f| f(entry) != 0).unwrap_or(false);
    if !valid {
        return 1;
    }
    let mut url = (*entry)
        .get_url
        .map(|f| consume_cef_userfree_string(f(entry)))
        .unwrap_or_default();
    if url.starts_with("data:text/html") && url.contains("aurora-error") {
        if let Some(ref orig) = this.error_tab_url {
            url = orig.clone();
        } else {
            return 1;
        }
    }
    if !url.is_empty() && !url.starts_with("about:") {
        if current != 0 {
            this.current_index = Some(this.entries.len());
        }
        this.entries.push(url);
    }
    1
}

unsafe fn sync_browser_nav_history_on_ui(browser: *mut CefBrowser) {
    if browser.is_null() {
        return;
    }
    let bptr = browser as usize;
    let bid = cef_browser_id(browser);
    let (tab_id, error_tab_url) = match shared_state().lock() {
        Ok(s) => {
            let Some(tid) = lookup_tab_id(&s, bid, bptr) else {
                return;
            };
            if tid == "__split_pane__" || tid == "__ext_popup__" {
                return;
            }
            let err_u = s.error_tab_urls.get(&tid).cloned();
            (tid, err_u)
        }
        Err(_) => return,
    };
    let Some(get_host) = (*browser).get_host else {
        return;
    };
    let host = get_host(browser);
    if host.is_null() {
        return;
    }
    let mut snapshot: Option<(Vec<String>, usize)> = None;
    if let Some(get_nav_fn) = (*host).get_navigation_entries {
        let visitor = AuroraNavEntryVisitor::new_raw(error_tab_url);
        // Retain one ref for reading results below; CEF's get_navigation_entries adopts one ref.
        nev_add_ref(&mut (*visitor).raw.base);
        get_nav_fn(host, &mut (*visitor).raw, 0);
        if let Some(cur_idx) = (*visitor).current_index {
            if !(*visitor).entries.is_empty() && cur_idx < (*visitor).entries.len() {
                snapshot = Some(((*visitor).entries.clone(), cur_idx));
            }
        }
        nev_release(&mut (*visitor).raw.base);
    }
    if let Some(rel) = (*host).base.release {
        rel(&mut (*host).base);
    }
    let Some(snap) = snapshot else {
        return;
    };
    if let Ok(mut shared) = shared_state().lock() {
        if let Some(entry) = shared.tabs.get_mut(&tab_id) {
            if entry.last_nav_history.as_ref() != Some(&snap) {
                entry.last_nav_history = Some(snap.clone());
                entry.nav_history = Some(snap);
            }
        }
    }
}

unsafe fn sync_browser_zoom_on_ui(browser: *mut CefBrowser) {
    if browser.is_null() {
        return;
    }
    let Some(get_host) = (*browser).get_host else {
        return;
    };
    let host = get_host(browser);
    if host.is_null() {
        return;
    }
    let level_opt = (*host).get_zoom_level.map(|f| f(host));
    if let Some(rel) = (*host).base.release {
        rel(&mut (*host).base);
    }
    let Some(level) = level_opt else {
        return;
    };
    let pct = cef_zoom_level_to_percent(level);
    let bptr = browser as usize;
    let bid = cef_browser_id(browser);
    let now = std::time::Instant::now();
    if let Ok(mut shared) = shared_state().lock() {
        if let Some(tab_id) = lookup_tab_id(&shared, bid, bptr) {
            if let Some(entry) = shared.tabs.get_mut(&tab_id) {
                if entry
                    .zoom_sync_hold_until
                    .map(|until| now < until)
                    .unwrap_or(false)
                {
                    return;
                }
                if entry.last_zoom_percent != Some(pct) {
                    entry.last_zoom_percent = Some(pct);
                    entry.zoom_percent = Some(pct);
                }
            }
        }
    }
}

#[repr(C)]
struct AuroraZoomSyncTask {
    raw: CefTask,
    ref_count: AtomicUsize,
    browser_ptr: usize,
}

impl AuroraZoomSyncTask {
    /// `browser_ptr` must already be `add_ref`'d while holding `shared_state()`.
    unsafe fn new_retained_raw(browser_ptr: usize) -> *mut Self {
        Box::into_raw(Box::new(Self {
            raw: CefTask {
                base: CefBaseRefCounted {
                    size: std::mem::size_of::<CefTask>(),
                    add_ref: Some(zst_add_ref),
                    release: Some(zst_release),
                    has_one_ref: Some(zst_has_one_ref),
                    has_at_least_one_ref: Some(zst_has_at_least_one_ref),
                },
                execute: Some(zst_execute),
            },
            ref_count: AtomicUsize::new(1),
            browser_ptr,
        }))
    }
}

impl Drop for AuroraZoomSyncTask {
    fn drop(&mut self) {
        let browser = self.browser_ptr as *mut CefBrowser;
        if !browser.is_null() {
            unsafe {
                if let Some(rel) = (*browser).base.release {
                    rel(&mut (*browser).base);
                }
            }
        }
    }
}

unsafe extern "system" fn zst_add_ref(base: *mut CefBaseRefCounted) {
    if base.is_null() {
        return;
    }
    let this = &*(base as *const AuroraZoomSyncTask);
    this.ref_count.fetch_add(1, Ordering::Relaxed);
}

unsafe extern "system" fn zst_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut AuroraZoomSyncTask;
    if (*this).ref_count.fetch_sub(1, Ordering::Release) == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this));
        return 1;
    }
    0
}

unsafe extern "system" fn zst_has_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const AuroraZoomSyncTask);
    if this.ref_count.load(Ordering::Acquire) == 1 { 1 } else { 0 }
}

unsafe extern "system" fn zst_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const AuroraZoomSyncTask);
    if this.ref_count.load(Ordering::Acquire) > 0 { 1 } else { 0 }
}

unsafe extern "system" fn zst_execute(self_: *mut CefTask) {
    if self_.is_null() {
        return;
    }
    let this = &*(self_ as *const AuroraZoomSyncTask);
    let browser = this.browser_ptr as *mut CefBrowser;
    if browser.is_null() {
        return;
    }
    let valid = (*browser).is_valid.map(|f| f(browser) != 0).unwrap_or(false);
    if valid {
        sync_browser_zoom_on_ui(browser);
    }
}

struct RetainedCefBrowser(*mut CefBrowser);

impl RetainedCefBrowser {
    fn as_ptr(&self) -> *mut CefBrowser {
        self.0
    }

    fn into_raw_usize(self) -> usize {
        let md = std::mem::ManuallyDrop::new(self);
        md.0 as usize
    }
}

impl Drop for RetainedCefBrowser {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                if let Some(rel) = (*self.0).base.release {
                    rel(&mut (*self.0).base);
                }
            }
        }
    }
}

static NEXT_CDP_CAPTURE_ID: std::sync::atomic::AtomicI32 =
    std::sync::atomic::AtomicI32::new(71000);

fn decode_base64_std(input: &str) -> Option<Vec<u8>> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let clean: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if clean.is_empty() {
        return Some(Vec::new());
    }
    let mut out = Vec::with_capacity((clean.len() / 4) * 3);
    let mut i = 0usize;
    while i < clean.len() {
        let c0 = val(*clean.get(i)?)?;
        let c1 = val(*clean.get(i + 1)?)?;
        out.push((c0 << 2) | (c1 >> 4));
        if let Some(&b2) = clean.get(i + 2) {
            if b2 != b'=' {
                let c2 = val(b2)?;
                out.push(((c1 & 0x0F) << 4) | (c2 >> 2));
                if let Some(&b3) = clean.get(i + 3) {
                    if b3 != b'=' {
                        let c3 = val(b3)?;
                        out.push(((c2 & 0x03) << 6) | c3);
                    }
                }
            }
        }
        i += 4;
    }
    Some(out)
}

fn push_export_result(ok: bool, message: String) {
    if let Ok(mut shared) = shared_state().lock() {
        shared.pending_export_results.push((ok, message));
        if shared.pending_export_results.len() > 16 {
            shared.pending_export_results.remove(0);
        }
    }
}

#[repr(C)]
struct AuroraCdpCaptureObserver {
    raw: CefDevToolsMessageObserver,
    ref_count: AtomicUsize,
    expected_id: c_int,
    output_path: PathBuf,
    label: &'static str,
    registration_ptr: AtomicUsize,
    completed: AtomicBool,
}

impl AuroraCdpCaptureObserver {
    fn new_raw(expected_id: c_int, output_path: PathBuf, label: &'static str) -> *mut Self {
        Box::into_raw(Box::new(Self {
            raw: CefDevToolsMessageObserver {
                base: CefBaseRefCounted {
                    size: std::mem::size_of::<CefDevToolsMessageObserver>(),
                    add_ref: Some(cdp_obs_add_ref),
                    release: Some(cdp_obs_release),
                    has_one_ref: Some(cdp_obs_has_one_ref),
                    has_at_least_one_ref: Some(cdp_obs_has_at_least_one_ref),
                },
                on_dev_tools_message: None,
                on_dev_tools_method_result: Some(cdp_obs_on_method_result),
                on_dev_tools_event: None,
                on_dev_tools_agent_attached: None,
                on_dev_tools_agent_detached: Some(cdp_obs_on_detached),
            },
            ref_count: AtomicUsize::new(1),
            expected_id,
            output_path,
            label,
            registration_ptr: AtomicUsize::new(0),
            completed: AtomicBool::new(false),
        }))
    }

    fn release_registration(&self) {
        let reg = self.registration_ptr.swap(0, Ordering::AcqRel);
        if reg != 0 {
            let base = reg as *mut CefBaseRefCounted;
            unsafe {
                if let Some(rel) = (*base).release {
                    rel(base);
                }
            }
        }
    }
}

impl Drop for AuroraCdpCaptureObserver {
    fn drop(&mut self) {
        self.release_registration();
    }
}

unsafe extern "system" fn cdp_obs_add_ref(base: *mut CefBaseRefCounted) {
    if !base.is_null() {
        (*(base as *const AuroraCdpCaptureObserver))
            .ref_count
            .fetch_add(1, Ordering::Relaxed);
    }
}

unsafe extern "system" fn cdp_obs_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut AuroraCdpCaptureObserver;
    if (*this).ref_count.fetch_sub(1, Ordering::Release) == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this));
        return 1;
    }
    0
}

unsafe extern "system" fn cdp_obs_has_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    if (*(base as *const AuroraCdpCaptureObserver))
        .ref_count
        .load(Ordering::Relaxed)
        == 1
    {
        1
    } else {
        0
    }
}

unsafe extern "system" fn cdp_obs_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    if (*(base as *const AuroraCdpCaptureObserver))
        .ref_count
        .load(Ordering::Relaxed)
        >= 1
    {
        1
    } else {
        0
    }
}

unsafe extern "system" fn cdp_obs_on_method_result(
    self_: *mut CefDevToolsMessageObserver,
    _browser: *mut CefBrowser,
    message_id: c_int,
    success: c_int,
    result: *const c_void,
    result_size: usize,
) {
    if self_.is_null() {
        return;
    }
    let this = &*(self_ as *const AuroraCdpCaptureObserver);
    if message_id != this.expected_id {
        return;
    }
    if this.completed.swap(true, Ordering::AcqRel) {
        return;
    }
    if success == 0 || result.is_null() || result_size == 0 {
        push_export_result(false, format!("{} export failed", this.label));
        this.release_registration();
        return;
    }
    let slice = std::slice::from_raw_parts(result as *const u8, result_size);
    let parsed = serde_json::from_slice::<serde_json::Value>(slice).ok();
    let data_b64 = parsed
        .as_ref()
        .and_then(|v| v.get("data"))
        .and_then(|v| v.as_str());
    let Some(b64) = data_b64 else {
        push_export_result(false, format!("{} returned no data", this.label));
        this.release_registration();
        return;
    };
    let Some(bytes) = decode_base64_std(b64) else {
        push_export_result(false, format!("{} decode error", this.label));
        this.release_registration();
        return;
    };
    if let Some(parent) = this.output_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = this.output_path.with_extension("aurora_tmp");
    let write_ok = std::fs::write(&tmp, &bytes)
        .and_then(|_| std::fs::rename(&tmp, &this.output_path));
    match write_ok {
        Ok(_) => {
            let name = this
                .output_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("file");
            push_export_result(true, format!("{} saved to {}", this.label, name));
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            push_export_result(false, format!("{} save failed: {}", this.label, e));
        }
    }
    this.release_registration();
}

unsafe extern "system" fn cdp_obs_on_detached(
    self_: *mut CefDevToolsMessageObserver,
    _browser: *mut CefBrowser,
) {
    if self_.is_null() {
        return;
    }
    let this = &*(self_ as *const AuroraCdpCaptureObserver);
    if !this.completed.swap(true, Ordering::AcqRel) {
        push_export_result(false, format!("{} cancelled (page detached)", this.label));
    }
    this.release_registration();
}

#[repr(C)]
struct AuroraCdpCaptureTask {
    raw: CefTask,
    ref_count: AtomicUsize,
    browser_ptr: usize,
    message_id: c_int,
    payload: String,
    output_path: PathBuf,
    label: &'static str,
}

impl AuroraCdpCaptureTask {
    unsafe fn new_retained_raw(
        browser_ptr: usize,
        message_id: c_int,
        payload: String,
        output_path: PathBuf,
        label: &'static str,
    ) -> *mut Self {
        Box::into_raw(Box::new(Self {
            raw: CefTask {
                base: CefBaseRefCounted {
                    size: std::mem::size_of::<CefTask>(),
                    add_ref: Some(cdp_task_add_ref),
                    release: Some(cdp_task_release),
                    has_one_ref: Some(cdp_task_has_one_ref),
                    has_at_least_one_ref: Some(cdp_task_has_at_least_one_ref),
                },
                execute: Some(cdp_task_execute),
            },
            ref_count: AtomicUsize::new(1),
            browser_ptr,
            message_id,
            payload,
            output_path,
            label,
        }))
    }
}

impl Drop for AuroraCdpCaptureTask {
    fn drop(&mut self) {
        let browser = self.browser_ptr as *mut CefBrowser;
        if !browser.is_null() {
            unsafe {
                if let Some(rel) = (*browser).base.release {
                    rel(&mut (*browser).base);
                }
            }
        }
    }
}

unsafe extern "system" fn cdp_task_add_ref(base: *mut CefBaseRefCounted) {
    if !base.is_null() {
        (*(base as *const AuroraCdpCaptureTask))
            .ref_count
            .fetch_add(1, Ordering::Relaxed);
    }
}

unsafe extern "system" fn cdp_task_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut AuroraCdpCaptureTask;
    if (*this).ref_count.fetch_sub(1, Ordering::Release) == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this));
        return 1;
    }
    0
}

unsafe extern "system" fn cdp_task_has_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    if (*(base as *const AuroraCdpCaptureTask))
        .ref_count
        .load(Ordering::Relaxed)
        == 1
    {
        1
    } else {
        0
    }
}

unsafe extern "system" fn cdp_task_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    if (*(base as *const AuroraCdpCaptureTask))
        .ref_count
        .load(Ordering::Relaxed)
        >= 1
    {
        1
    } else {
        0
    }
}

unsafe extern "system" fn cdp_task_execute(task: *mut CefTask) {
    if task.is_null() {
        return;
    }
    let this = &*(task as *const AuroraCdpCaptureTask);
    let browser = this.browser_ptr as *mut CefBrowser;
    if browser.is_null() {
        return;
    }
    let valid = (*browser).is_valid.map(|f| f(browser) != 0).unwrap_or(false);
    if !valid {
        push_export_result(false, format!("{} failed (tab unavailable)", this.label));
        return;
    }
    let Some(get_host) = (*browser).get_host else {
        return;
    };
    let host = get_host(browser);
    if host.is_null() {
        return;
    }
    if let (Some(add_obs), Some(send_cdp)) = (
        (*host).add_dev_tools_message_observer,
        (*host).send_dev_tools_message,
    ) {
        let obs = AuroraCdpCaptureObserver::new_raw(
            this.message_id,
            this.output_path.clone(),
            this.label,
        );
        let reg = add_obs(host, &mut (*obs).raw as *mut CefDevToolsMessageObserver);
        if !reg.is_null() {
            (*obs).registration_ptr.store(reg as usize, Ordering::Release);
            let sent = send_cdp(
                host,
                this.payload.as_ptr() as *const c_void,
                this.payload.len(),
            );
            if sent == 0 {
                if !(*obs).completed.swap(true, Ordering::AcqRel) {
                    push_export_result(false, format!("{} command failed", this.label));
                }
                (*obs).release_registration();
            }
        } else {
            push_export_result(false, format!("{} observer unavailable", this.label));
        }
        if let Some(rel_obs) = (*obs).raw.base.release {
            rel_obs(&mut (*obs).raw.base);
        }
    } else {
        push_export_result(false, format!("{} requires DevTools support", this.label));
    }
    if let Some(rel) = (*host).base.release {
        rel(&mut (*host).base);
    }
}

#[repr(C)]
struct AuroraStopFindingTask {
    raw: CefTask,
    ref_count: AtomicUsize,
    browser_ptr: usize,
    clear_selection: bool,
}

impl AuroraStopFindingTask {
    /// `browser_ptr` must already be `add_ref`'d while holding `shared_state()`.
    unsafe fn new_retained_raw(browser_ptr: usize, clear_selection: bool) -> *mut Self {
        Box::into_raw(Box::new(Self {
            raw: CefTask {
                base: CefBaseRefCounted {
                    size: std::mem::size_of::<CefTask>(),
                    add_ref: Some(sft_add_ref),
                    release: Some(sft_release),
                    has_one_ref: Some(sft_has_one_ref),
                    has_at_least_one_ref: Some(sft_has_at_least_one_ref),
                },
                execute: Some(sft_execute),
            },
            ref_count: AtomicUsize::new(1),
            browser_ptr,
            clear_selection,
        }))
    }
}

impl Drop for AuroraStopFindingTask {
    fn drop(&mut self) {
        let browser = self.browser_ptr as *mut CefBrowser;
        if !browser.is_null() {
            unsafe {
                if let Some(rel) = (*browser).base.release {
                    rel(&mut (*browser).base);
                }
            }
        }
    }
}

unsafe extern "system" fn sft_add_ref(base: *mut CefBaseRefCounted) {
    if !base.is_null() {
        (*(base as *const AuroraStopFindingTask))
            .ref_count
            .fetch_add(1, Ordering::Relaxed);
    }
}

unsafe extern "system" fn sft_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut AuroraStopFindingTask;
    if (*this).ref_count.fetch_sub(1, Ordering::Release) == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this));
        return 1;
    }
    0
}

unsafe extern "system" fn sft_has_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    if (*(base as *const AuroraStopFindingTask))
        .ref_count
        .load(Ordering::Acquire)
        == 1
    {
        1
    } else {
        0
    }
}

unsafe extern "system" fn sft_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    if (*(base as *const AuroraStopFindingTask))
        .ref_count
        .load(Ordering::Acquire)
        > 0
    {
        1
    } else {
        0
    }
}

unsafe extern "system" fn sft_execute(self_: *mut CefTask) {
    if self_.is_null() {
        return;
    }
    let this = &*(self_ as *const AuroraStopFindingTask);
    let browser = this.browser_ptr as *mut CefBrowser;
    if browser.is_null() {
        return;
    }
    let valid = (*browser).is_valid.map(|f| f(browser) != 0).unwrap_or(false);
    if !valid {
        return;
    }
    if let Some(get_host) = (*browser).get_host {
        let host = get_host(browser);
        if !host.is_null() {
            if let Some(stop_fn) = (*host).stop_finding {
                stop_fn(host, if this.clear_selection { 1 } else { 0 });
            }
            if let Some(rel) = (*host).base.release {
                rel(&mut (*host).base);
            }
        }
    }
}

#[repr(C)]
struct AuroraFocusTask {
    raw: CefTask,
    ref_count: AtomicUsize,
    browser_ptrs: Vec<usize>,
    focus: bool,
}

impl AuroraFocusTask {
    /// Each pointer in `browser_ptrs` must already be `add_ref`'d while holding `shared_state()`.
    unsafe fn new_retained_raw(browser_ptrs: Vec<usize>, focus: bool) -> *mut Self {
        Box::into_raw(Box::new(Self {
            raw: CefTask {
                base: CefBaseRefCounted {
                    size: std::mem::size_of::<CefTask>(),
                    add_ref: Some(ft_add_ref),
                    release: Some(ft_release),
                    has_one_ref: Some(ft_has_one_ref),
                    has_at_least_one_ref: Some(ft_has_at_least_one_ref),
                },
                execute: Some(ft_execute),
            },
            ref_count: AtomicUsize::new(1),
            browser_ptrs,
            focus,
        }))
    }
}

impl Drop for AuroraFocusTask {
    fn drop(&mut self) {
        for ptr in self.browser_ptrs.drain(..) {
            let browser = ptr as *mut CefBrowser;
            if !browser.is_null() {
                unsafe {
                    if let Some(rel) = (*browser).base.release {
                        rel(&mut (*browser).base);
                    }
                }
            }
        }
    }
}

unsafe extern "system" fn ft_add_ref(base: *mut CefBaseRefCounted) {
    if !base.is_null() {
        (*(base as *const AuroraFocusTask))
            .ref_count
            .fetch_add(1, Ordering::Relaxed);
    }
}

unsafe extern "system" fn ft_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut AuroraFocusTask;
    if (*this).ref_count.fetch_sub(1, Ordering::Release) == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this));
        return 1;
    }
    0
}

unsafe extern "system" fn ft_has_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    if (*(base as *const AuroraFocusTask))
        .ref_count
        .load(Ordering::Acquire)
        == 1
    {
        1
    } else {
        0
    }
}

unsafe extern "system" fn ft_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    if (*(base as *const AuroraFocusTask))
        .ref_count
        .load(Ordering::Acquire)
        > 0
    {
        1
    } else {
        0
    }
}

unsafe extern "system" fn ft_execute(self_: *mut CefTask) {
    if self_.is_null() {
        return;
    }
    let this = &*(self_ as *const AuroraFocusTask);
    let flag = if this.focus { 1 } else { 0 };
    for &ptr in &this.browser_ptrs {
        let browser = ptr as *mut CefBrowser;
        if browser.is_null() {
            continue;
        }
        let valid = (*browser).is_valid.map(|f| f(browser) != 0).unwrap_or(false);
        if !valid {
            continue;
        }
        if let Some(get_host) = (*browser).get_host {
            let host = get_host(browser);
            if !host.is_null() {
                if let Some(set_focus) = (*host).set_focus {
                    set_focus(host, flag);
                }
                if let Some(rel) = (*host).base.release {
                    rel(&mut (*host).base);
                }
            }
        }
    }
}

#[derive(Clone)]
enum HostActionOp {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    ViewSource,
    Print,
    InspectAt(i32, i32),
    StartDownload(String),
    SetZoom(f64, i32),
    ToggleDevTools,
    OpenDevToolsKeepOpen,
}

impl HostActionOp {
    fn from_edit_cmd(cmd: &str) -> Option<Self> {
        match cmd {
            "undo" => Some(Self::Undo),
            "redo" => Some(Self::Redo),
            "cut" => Some(Self::Cut),
            "copy" => Some(Self::Copy),
            "paste" => Some(Self::Paste),
            "select_all" => Some(Self::SelectAll),
            "view_source" => Some(Self::ViewSource),
            "print" => Some(Self::Print),
            _ => None,
        }
    }

    fn is_edit_cmd(&self) -> bool {
        matches!(
            self,
            Self::Undo | Self::Redo | Self::Cut | Self::Copy | Self::Paste | Self::SelectAll
        )
    }
}

#[repr(C)]
struct AuroraHostActionTask {
    raw: CefTask,
    ref_count: AtomicUsize,
    browser_ptr: usize,
    op: HostActionOp,
}

impl AuroraHostActionTask {
    /// `browser_ptr` must already be `add_ref`'d (e.g. via `RetainedBrowser::into_raw_usize()`).
    unsafe fn new_retained_raw(browser_ptr: usize, op: HostActionOp) -> *mut Self {
        Box::into_raw(Box::new(Self {
            raw: CefTask {
                base: CefBaseRefCounted {
                    size: std::mem::size_of::<CefTask>(),
                    add_ref: Some(hat_add_ref),
                    release: Some(hat_release),
                    has_one_ref: Some(hat_has_one_ref),
                    has_at_least_one_ref: Some(hat_has_at_least_one_ref),
                },
                execute: Some(hat_execute),
            },
            ref_count: AtomicUsize::new(1),
            browser_ptr,
            op,
        }))
    }
}

impl Drop for AuroraHostActionTask {
    fn drop(&mut self) {
        let browser = self.browser_ptr as *mut CefBrowser;
        if !browser.is_null() {
            unsafe {
                if let Some(rel) = (*browser).base.release {
                    rel(&mut (*browser).base);
                }
            }
        }
    }
}

unsafe extern "system" fn hat_add_ref(base: *mut CefBaseRefCounted) {
    if !base.is_null() {
        (*(base as *const AuroraHostActionTask))
            .ref_count
            .fetch_add(1, Ordering::Relaxed);
    }
}

unsafe extern "system" fn hat_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut AuroraHostActionTask;
    if (*this).ref_count.fetch_sub(1, Ordering::Release) == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this));
        return 1;
    }
    0
}

unsafe extern "system" fn hat_has_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    if (*(base as *const AuroraHostActionTask))
        .ref_count
        .load(Ordering::Acquire)
        == 1
    {
        1
    } else {
        0
    }
}

unsafe extern "system" fn hat_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    if (*(base as *const AuroraHostActionTask))
        .ref_count
        .load(Ordering::Acquire)
        > 0
    {
        1
    } else {
        0
    }
}

unsafe extern "system" fn hat_execute(self_: *mut CefTask) {
    if self_.is_null() {
        return;
    }
    let this = &*(self_ as *const AuroraHostActionTask);
    let browser = this.browser_ptr as *mut CefBrowser;
    if browser.is_null() {
        return;
    }
    let valid = (*browser).is_valid.map(|f| f(browser) != 0).unwrap_or(false);
    if !valid {
        return;
    }

    let get_host_fn = (*browser).get_host;
    let host = get_host_fn
        .map(|f| f(browser))
        .unwrap_or(std::ptr::null_mut());

    // Restore browser focus on TID_UI before firing edit commands so focused inputs and
    // selection ranges are active when undo/redo/cut/copy/paste/select_all run.
    if this.op.is_edit_cmd() && !host.is_null() {
        if let Some(set_focus) = (*host).set_focus {
            set_focus(host, 1);
        }
    }

    match &this.op {
        HostActionOp::Print => {
            let mut printed = false;
            if !host.is_null() {
                if let Some(print_fn) = (*host).print {
                    print_fn(host);
                    printed = true;
                }
            }
            if !printed {
                if let Some(get_main) = (*browser).get_main_frame {
                    let frame = get_main(browser);
                    if !frame.is_null() {
                        if let Some(f) = (*frame).execute_java_script {
                            let js = OwnedCefString::from_str("window.print();");
                            let src = OwnedCefString::from_str("aurora://page-action");
                            f(frame, &js.raw, &src.raw, 0);
                        }
                        if let Some(rel) = (*frame).base.release {
                            rel(&mut (*frame).base);
                        }
                    }
                }
            }
        }
        HostActionOp::InspectAt(x, y) => {
            if !host.is_null() {
                let already_open = (*host)
                    .has_dev_tools
                    .map(|f| f(host) != 0)
                    .unwrap_or(false);
                let _ = BrowserEngineModule::show_devtools_on_host(
                    host,
                    already_open,
                    CefPoint {
                        x: (*x).max(0),
                        y: (*y).max(0),
                    },
                );
            }
        }
        HostActionOp::StartDownload(url) => {
            if !host.is_null() {
                if let Some(start_fn) = (*host).start_download {
                    let url_s = OwnedCefString::from_str(url);
                    start_fn(host, &url_s.raw);
                }
            }
        }
        HostActionOp::SetZoom(level, clamped) => {
            if !host.is_null() {
                if let Some(set_z) = (*host).set_zoom_level {
                    set_z(host, *level);
                } else if let Some(zoom_fn) = (*host).zoom {
                    let cmd = if *clamped == 100 {
                        1
                    } else if *clamped > 100 {
                        2
                    } else {
                        0
                    };
                    zoom_fn(host, cmd);
                }
            }
        }
        HostActionOp::ToggleDevTools => {
            if !host.is_null() {
                let already_open = (*host)
                    .has_dev_tools
                    .map(|f| f(host) != 0)
                    .unwrap_or(false);
                if already_open {
                    if let Some(close_dt) = (*host).close_dev_tools {
                        close_dt(host);
                    }
                } else {
                    let _ = BrowserEngineModule::show_devtools_on_host(
                        host,
                        false,
                        CefPoint { x: 0, y: 0 },
                    );
                }
            }
        }
        HostActionOp::OpenDevToolsKeepOpen => {
            if !host.is_null() {
                let already_open = (*host)
                    .has_dev_tools
                    .map(|f| f(host) != 0)
                    .unwrap_or(false);
                if !already_open {
                    let _ = BrowserEngineModule::show_devtools_on_host(
                        host,
                        false,
                        CefPoint { x: 0, y: 0 },
                    );
                }
            }
        }
        HostActionOp::Undo
        | HostActionOp::Redo
        | HostActionOp::Cut
        | HostActionOp::Copy
        | HostActionOp::Paste
        | HostActionOp::SelectAll
        | HostActionOp::ViewSource => {
            let mut frame: *mut CefFrame = std::ptr::null_mut();
            if this.op.is_edit_cmd() {
                if let Some(get_focused) = (*browser).get_focused_frame {
                    let focused = get_focused(browser);
                    if !focused.is_null() {
                        let f_valid = (*focused)
                            .is_valid
                            .map(|f| f(focused) != 0)
                            .unwrap_or(false);
                        if f_valid {
                            frame = focused;
                        } else if let Some(rel) = (*focused).base.release {
                            rel(&mut (*focused).base);
                        }
                    }
                }
            }
            if frame.is_null() {
                if let Some(get_main) = (*browser).get_main_frame {
                    frame = get_main(browser);
                }
            }
            if !frame.is_null() {
                match &this.op {
                    HostActionOp::Undo => {
                        if let Some(f) = (*frame).undo {
                            f(frame);
                        }
                    }
                    HostActionOp::Redo => {
                        if let Some(f) = (*frame).redo {
                            f(frame);
                        }
                    }
                    HostActionOp::Cut => {
                        if let Some(f) = (*frame).cut {
                            f(frame);
                        }
                    }
                    HostActionOp::Copy => {
                        if let Some(f) = (*frame).copy {
                            f(frame);
                        }
                    }
                    HostActionOp::Paste => {
                        if let Some(f) = (*frame).paste {
                            f(frame);
                        }
                    }
                    HostActionOp::SelectAll => {
                        if let Some(f) = (*frame).select_all {
                            f(frame);
                        }
                    }
                    HostActionOp::ViewSource => {
                        if let Some(f) = (*frame).view_source {
                            f(frame);
                        }
                    }
                    _ => {}
                }
                if let Some(rel) = (*frame).base.release {
                    rel(&mut (*frame).base);
                }
            }
        }
    }

    if !host.is_null() {
        if let Some(rel) = (*host).base.release {
            rel(&mut (*host).base);
        }
    }
}

fn cutout_generations() -> &'static Mutex<HashMap<isize, u64>> {
    static MAP: OnceLock<Mutex<HashMap<isize, u64>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn next_cutout_generation(child_hwnd: isize) -> u64 {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let gen = SEQ.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut map) = cutout_generations().lock() {
        map.insert(child_hwnd, gen);
    }
    gen
}

fn is_latest_cutout_generation(child_hwnd: isize, gen: u64) -> bool {
    cutout_generations()
        .lock()
        .map(|map| map.get(&child_hwnd).copied() == Some(gen))
        .unwrap_or(false)
}

fn clear_cutout_generation(child_hwnd: isize) {
    if let Ok(mut map) = cutout_generations().lock() {
        map.remove(&child_hwnd);
    }
}

#[repr(C)]
struct AuroraHwndCutoutTask {
    raw: CefTask,
    ref_count: AtomicUsize,
    tab_id: String,
    child_hwnd: isize,
    visible: bool,
    child_x: i32,
    child_y: i32,
    child_w: i32,
    child_h: i32,
    cutouts: [Option<(i32, i32, i32, i32, i32)>; 3],
    generation: u64,
    update_region: bool,
    bring_to_top: bool,
    visibility_action: i8,
    notify_moved: bool,
    force_surface_reset: bool,
    resized: bool,
}

impl AuroraHwndCutoutTask {
    #[allow(clippy::too_many_arguments)]
    fn new_raw(
        tab_id: String,
        child_hwnd: isize,
        visible: bool,
        child_x: i32,
        child_y: i32,
        child_w: i32,
        child_h: i32,
        cutouts: [Option<(i32, i32, i32, i32, i32)>; 3],
        generation: u64,
        update_region: bool,
        bring_to_top: bool,
        visibility_action: i8,
        notify_moved: bool,
        force_surface_reset: bool,
        resized: bool,
    ) -> *mut Self {
        Box::into_raw(Box::new(Self {
            raw: CefTask {
                base: CefBaseRefCounted {
                    size: std::mem::size_of::<CefTask>(),
                    add_ref: Some(hct_add_ref),
                    release: Some(hct_release),
                    has_one_ref: Some(hct_has_one_ref),
                    has_at_least_one_ref: Some(hct_has_at_least_one_ref),
                },
                execute: Some(hct_execute),
            },
            ref_count: AtomicUsize::new(1),
            tab_id,
            child_hwnd,
            visible,
            child_x,
            child_y,
            child_w,
            child_h,
            cutouts,
            generation,
            update_region,
            bring_to_top,
            visibility_action,
            notify_moved,
            force_surface_reset,
            resized,
        }))
    }
}

unsafe extern "system" fn hct_add_ref(base: *mut CefBaseRefCounted) {
    if !base.is_null() {
        (*(base as *const AuroraHwndCutoutTask))
            .ref_count
            .fetch_add(1, Ordering::Relaxed);
    }
}

unsafe extern "system" fn hct_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut AuroraHwndCutoutTask;
    if (*this).ref_count.fetch_sub(1, Ordering::Release) == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this));
        return 1;
    }
    0
}

unsafe extern "system" fn hct_has_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    if (*(base as *const AuroraHwndCutoutTask))
        .ref_count
        .load(Ordering::Acquire)
        == 1
    {
        1
    } else {
        0
    }
}

unsafe extern "system" fn hct_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    if (*(base as *const AuroraHwndCutoutTask))
        .ref_count
        .load(Ordering::Acquire)
        > 0
    {
        1
    } else {
        0
    }
}

unsafe extern "system" fn hct_execute(self_: *mut CefTask) {
    if self_.is_null() {
        return;
    }
    let this = &*(self_ as *const AuroraHwndCutoutTask);
    if !is_valid_win32_window(this.child_hwnd) {
        return;
    }
    // Discard stale out-of-order cutout/visibility/bounds tasks so an older popup hole
    // or hidden tab transition can never blend over a newly activated tab.
    if !is_latest_cutout_generation(this.child_hwnd, this.generation) {
        return;
    }

    // Authoritative stale-tab guard: if an async show task arrives after the user switched to
    // another tab or an internal Slint page, force-hide instead of painting over the active tab.
    let (mut effective_visible, parent_hwnd) = shared_state()
        .lock()
        .ok()
        .map(|s| {
            let is_main_tab = this.tab_id != "__ext_popup__"
                && this.tab_id != "__ext_side_panel__"
                && this.tab_id != "__split_pane__"
                && this.tab_id != "__ext_bg__";
            let vis = if this.visible && is_main_tab && !s.active_main_tab_id.is_empty() {
                s.main_viewport_visible && s.active_main_tab_id == this.tab_id
            } else {
                this.visible
            };
            (vis, s.parent_hwnd)
        })
        .unwrap_or((this.visible, 0));
    if effective_visible && is_win32_window_iconic(parent_hwnd) {
        effective_visible = false;
    }

    #[cfg(target_os = "windows")]
    let h = this.child_hwnd as windows_sys::Win32::Foundation::HWND;

    let mut did_hide = false;
    if !effective_visible {
        // Hide strictly FIRST (bottom Z-order + SWP_HIDEWINDOW + SW_HIDE), then clear stale
        // window region with bRedraw=0 so an outgoing tab never repaints over the incoming tab.
        #[cfg(target_os = "windows")]
        {
            use windows_sys::Win32::Graphics::Gdi::SetWindowRgn;
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                SetWindowPos, ShowWindow, HWND_BOTTOM, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE,
                SWP_NOSIZE, SW_HIDE,
            };
            SetWindowPos(
                h,
                HWND_BOTTOM,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_HIDEWINDOW,
            );
            ShowWindow(h, SW_HIDE);
            if this.update_region || this.visible {
                SetWindowRgn(h, std::ptr::null_mut(), 0);
            }
        }
        did_hide = true;
    } else {
        // Apply/clear window region BEFORE positioning & showing so no stale clip hole flashes.
        if this.update_region {
            apply_hwnd_cutouts(
                this.child_hwnd,
                this.child_x,
                this.child_y,
                this.child_w,
                this.child_h,
                &this.cutouts,
                this.visibility_action > 0 || this.force_surface_reset,
            );
        }
        #[cfg(target_os = "windows")]
        {
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                SetWindowPos, ShowWindow, HWND_TOP, SWP_NOACTIVATE, SWP_NOCOPYBITS, SWP_NOZORDER,
                SWP_SHOWWINDOW, SW_SHOWNA,
            };
            let insert_after = if this.bring_to_top {
                HWND_TOP
            } else {
                std::ptr::null_mut()
            };
            let mut flags = SWP_NOACTIVATE | SWP_NOCOPYBITS;
            if !this.bring_to_top {
                flags |= SWP_NOZORDER;
            }
            if this.visibility_action > 0 {
                flags |= SWP_SHOWWINDOW;
            }
            SetWindowPos(
                h,
                insert_after,
                this.child_x,
                this.child_y,
                this.child_w.max(180),
                this.child_h.max(160),
                flags,
            );
            if this.visibility_action > 0 {
                ShowWindow(h, SW_SHOWNA);
            }
        }
    }

    if this.visibility_action != 0
        || this.notify_moved
        || this.force_surface_reset
        || this.resized
        || did_hide
        || (effective_visible && this.update_region)
    {
        let browser_ptr = shared_state().lock().ok().and_then(|s| {
            let entry = s.tabs.get(&this.tab_id)?;
            let b = entry.browser_ptr as *mut CefBrowser;
            if !b.is_null() {
                if let Some(add_ref) = (*b).base.add_ref {
                    add_ref(&mut (*b).base);
                }
                Some(entry.browser_ptr)
            } else {
                None
            }
        });
        if let Some(bptr) = browser_ptr {
            let browser = bptr as *mut CefBrowser;
            if let Some(get_host) = (*browser).get_host {
                let host = get_host(browser);
                if !host.is_null() {
                    if this.notify_moved {
                        if let Some(f) = (*host).notify_move_or_resize_started {
                            f(host);
                        }
                    }
                    if !effective_visible || this.visibility_action < 0 {
                        if let Some(f) = (*host).was_hidden {
                            f(host, 1);
                        }
                    } else if this.force_surface_reset {
                        // Restore visibility and request a fresh compositor frame without bouncing
                        // through `was_hidden(1)` (which tears down the live DelegatedFrameHost
                        // swapchain on Windows 11 and exposes windows behind Aurora).
                        if let Some(f) = (*host).was_hidden {
                            f(host, 0);
                        }
                        if let Some(f) = (*host).was_resized {
                            f(host);
                        }
                        if let Some(f) = (*host).invalidate {
                            f(host, 0); // PET_VIEW
                        }
                    } else if this.visibility_action > 0 {
                        if let Some(f) = (*host).was_hidden {
                            f(host, 0);
                        }
                        if let Some(f) = (*host).was_resized {
                            f(host);
                        }
                        if let Some(f) = (*host).invalidate {
                            f(host, 0); // PET_VIEW
                        }
                    } else if this.resized {
                        // Notify Chromium immediately when split-screen toggles or window resizes
                        // alter pane width/height so CSS @media queries and JS resize events reflow.
                        if let Some(f) = (*host).was_resized {
                            f(host);
                        }
                        if let Some(f) = (*host).invalidate {
                            f(host, 0); // PET_VIEW
                        }
                    } else if this.update_region {
                        // Force Chromium's compositor to repaint newly uncovered pixels when a
                        // floating context menu moves or closes so old menu frames never ghost.
                        if let Some(f) = (*host).invalidate {
                            f(host, 0); // PET_VIEW
                        }
                    }
                    if let Some(rel) = (*host).base.release {
                        rel(&mut (*host).base);
                    }
                }
            }
            if let Some(rel) = (*browser).base.release {
                rel(&mut (*browser).base);
            }
        }
        if did_hide
            || this.visibility_action > 0
            || this.force_surface_reset
            || this.resized
            || this.update_region
        {
            invalidate_parent_hwnd(parent_hwnd);
        }
    }
}

unsafe extern "system" fn lh_on_load_start(
    _self: *mut CefLoadHandler,
    browser: *mut CefBrowser,
    frame: *mut CefFrame,
    _transition_type: c_int,
) {
    if browser.is_null() || frame.is_null() {
        return;
    }
    let is_main = (*frame).is_main.map(|f| f(frame) != 0).unwrap_or(false);
    let frame_url = (*frame)
        .get_url
        .map(|f| consume_cef_userfree_string(f(frame)))
        .unwrap_or_default();
    if frame_url.is_empty() {
        return;
    }
    let Some(exec_js) = (*frame).execute_java_script else {
        return;
    };

    let bptr = browser as usize;
    let bid = cef_browser_id(browser);
    let frame_url_low = frame_url.trim().to_ascii_lowercase();
    let is_real_doc_nav =
        !frame_url_low.starts_with("data:") && !frame_url_low.starts_with("about:");
    let nav_origin = if frame_url.starts_with("http://") || frame_url.starts_with("https://") {
        canonical_origin_key(&extract_origin_label(&frame_url))
    } else {
        String::new()
    };
    let mut stale_media_cbs: Vec<(PermissionCallbackKind, usize)> = Vec::new();
    let (tab_id, scripts, installed_ids, active_url, active_title) = match shared_state().lock() {
        Ok(mut s) => {
            let match_ptr = canonical_browser_ptr(&s, bid, bptr);
            let tid = lookup_tab_id(&s, bid, bptr).unwrap_or_default();
            if !tid.is_empty() {
                if !frame_url_low.starts_with("data:text/html") {
                    s.error_tab_urls.remove(&tid);
                }
                s.status_messages.remove(&tid);
                s.active_tooltips.remove(&tid);
                if is_real_doc_nav {
                    if let Some(entry) = s.tabs.get_mut(&tid) {
                        entry.is_loading = Some(true);
                        entry.loading_progress = Some(0.05);
                    }
                }
            }
            if !nav_origin.is_empty() {
                let drop_media_ids: Vec<u64> = s
                    .pending_permission_callbacks
                    .iter()
                    .filter(|(_, e)| {
                        (e.browser_ptr == bptr || e.browser_ptr == match_ptr)
                            && matches!(e.kind, PermissionCallbackKind::Media { .. })
                            && !e.origin.is_empty()
                            && e.origin != nav_origin
                    })
                    .map(|(&id, _)| id)
                    .collect();
                for id in drop_media_ids {
                    if let Some(entry) = s.pending_permission_callbacks.remove(&id) {
                        stale_media_cbs.push((entry.kind, entry.callback_ptr));
                    }
                    s.cancelled_permission_prompt_ids.push(id);
                }
                if !stale_media_cbs.is_empty() {
                    let st = &mut *s;
                    let keep = &st.pending_permission_callbacks;
                    st.pending_permission_prompts
                        .retain(|p| keep.contains_key(&p.id));
                }
            }
            (
                tid,
                s.live_scripts.clone(),
                s.installed_ext_ids.clone(),
                s.active_tab_url.clone(),
                s.active_tab_title.clone(),
            )
        }
        Err(_) => return,
    };
    for (kind, cb_ptr) in stale_media_cbs {
        dismiss_and_release_permission_callback(kind, cb_ptr);
    }

    let is_incog = shared_state()
        .lock()
        .map(|s| s.incognito_tab_ids.contains(&tab_id))
        .unwrap_or(false);
    let is_file_url = frame_url_low.starts_with("file:///");
    let is_about_blank = frame_url_low == "about:blank" || frame_url_low == "about:srcdoc";

    if (tab_id == "__ext_popup__" || tab_id == "__ext_side_panel__")
        && !frame_url.starts_with("http://127.0.0.1:")
    {
        let shim = build_chrome_api_shim(&active_url, &active_title);
        let code_s = OwnedCefString::from_str(&shim);
        let src_s = OwnedCefString::from_str("aurora://extension-shim");
        exec_js(frame, &code_s.raw, &src_s.raw, 0);
        return;
    }

    if tab_id == "__ext_popup__"
        || tab_id == "__ext_side_panel__"
        || tab_id == "__ext_bg__"
        || crate::modules::webui_server::is_webui_http_url(&frame_url)
    {
        return;
    }

    let is_http = frame_url.starts_with("http://") || frame_url.starts_with("https://");
    if !is_http && !is_file_url && !is_about_blank {
        return;
    }

    if is_http && is_main && is_webstore_page(&frame_url) {
        let bridge_js = build_webstore_bridge_js(&installed_ids);
        let code_s = OwnedCefString::from_str(&bridge_js);
        let src_s = OwnedCefString::from_str("aurora://webstore-bridge");
        exec_js(frame, &code_s.raw, &src_s.raw, 0);
    }

    if is_http
        && is_main
        && tab_id != "__ext_popup__"
        && tab_id != "__ext_side_panel__"
        && tab_id != "__ext_bg__"
        && !crate::modules::webui_server::is_webui_http_url(&frame_url)
    {
        let media_js = build_media_observer_js();
        let code_s = OwnedCefString::from_str(&media_js);
        let src_s = OwnedCefString::from_str("aurora://media-observer");
        exec_js(frame, &code_s.raw, &src_s.raw, 0);
    }

    let mut injected_any = false;
    for rule in scripts.iter().filter(|r| {
        rule_allowed_for_context(r, &frame_url, is_incog, is_file_url, is_about_blank, is_main)
            && r.run_at == "document_start"
    }) {
        injected_any = true;
        let payload = build_extension_inject_js(rule, &frame_url, &active_title, is_incog);
        let code_s = OwnedCefString::from_str(&payload);
        let src_url = format!("aurora://extension/{}/document_start", rule.ext_id);
        let src_s = OwnedCefString::from_str(&src_url);
        exec_js(frame, &code_s.raw, &src_s.raw, 0);
    }
    if is_file_url && !injected_any {
        let shim = build_chrome_api_shim(&active_url, &active_title);
        let code_s = OwnedCefString::from_str(&shim);
        let src_s = OwnedCefString::from_str("aurora://extension-shim");
        exec_js(frame, &code_s.raw, &src_s.raw, 0);
    }
}

unsafe extern "system" fn lh_on_load_end(
    _self: *mut CefLoadHandler,
    browser: *mut CefBrowser,
    frame: *mut CefFrame,
    _http_status_code: c_int,
) {
    if browser.is_null() || frame.is_null() {
        return;
    }
    let is_main = (*frame).is_main.map(|f| f(frame) != 0).unwrap_or(false);
    let bptr = browser as usize;
    let bid = cef_browser_id(browser);
    let (tab_id, scripts, installed_ids, active_url, active_title) = match shared_state().lock() {
        Ok(mut s) => {
            let tid = lookup_tab_id(&s, bid, bptr).unwrap_or_default();
            if is_main && !tid.is_empty() {
                if let Some(entry) = s.tabs.get_mut(&tid) {
                    entry.is_loading = Some(false);
                    entry.loading_progress = Some(1.0);
                }
            }
            let tab_title = s
                .tabs
                .get(&tid)
                .and_then(|e| e.title.clone())
                .unwrap_or_else(|| s.active_tab_title.clone());
            (
                tid,
                s.live_scripts.clone(),
                s.installed_ext_ids.clone(),
                s.active_tab_url.clone(),
                tab_title,
            )
        }
        Err(_) => return,
    };
    if is_main {
        sync_browser_zoom_on_ui(browser);
        sync_browser_nav_history_on_ui(browser);
    }
    let frame_url = (*frame)
        .get_url
        .map(|f| consume_cef_userfree_string(f(frame)))
        .unwrap_or_default();
    if frame_url.is_empty() {
        return;
    }
    let Some(exec_js) = (*frame).execute_java_script else {
        return;
    };

    let is_incog = shared_state()
        .lock()
        .map(|s| s.incognito_tab_ids.contains(&tab_id))
        .unwrap_or(false);
    let frame_url_low = frame_url.trim().to_ascii_lowercase();
    let is_file_url = frame_url_low.starts_with("file:///");
    let is_about_blank = frame_url_low == "about:blank" || frame_url_low == "about:srcdoc";
    let is_http = frame_url.starts_with("http://") || frame_url.starts_with("https://");

    if is_main
        && (tab_id == "__ext_popup__" || tab_id == "__ext_side_panel__")
        && !frame_url.starts_with("http://127.0.0.1:")
    {
        let shim = build_chrome_api_shim(&active_url, &active_title);
        let code_s = OwnedCefString::from_str(&shim);
        let src_s = OwnedCefString::from_str("aurora://extension-shim");
        exec_js(frame, &code_s.raw, &src_s.raw, 0);
        return;
    }

    if !is_http && !is_file_url && !is_about_blank {
        return;
    }

    // Enforce global minimal floating-pill scrollbars with a 100px minimum thumb size on web pages
    // (WebUI pages already inherit these tokens from /styles/theme.css).
    if tab_id != "__ext_bg__" && !crate::modules::webui_server::is_webui_http_url(&frame_url) {
        const GLOBAL_SCROLLBAR_JS: &str = r##"(function(){try{
            var id='__aurora_scrollbar_style__';
            if(document.getElementById(id))return;
            var root=document.head||document.documentElement;
            if(!root)return;
            var s=document.createElement('style');
            s.id=id;
            s.textContent='*::-webkit-scrollbar{width:10px;height:10px;}'
              +'*::-webkit-scrollbar-track{background:transparent;}'
              +'*::-webkit-scrollbar-button{display:none;width:0;height:0;}'
              +'*::-webkit-scrollbar-corner{background:transparent;}'
              +'*::-webkit-scrollbar-thumb{background-color:rgba(29,29,31,0.26);border-radius:999px;border:2px solid transparent;background-clip:content-box;}'
              +'*::-webkit-scrollbar-thumb:vertical{min-height:100px !important;}'
              +'*::-webkit-scrollbar-thumb:horizontal{min-width:100px !important;}'
              +'*::-webkit-scrollbar-thumb:hover{background-color:rgba(29,29,31,0.44);}'
              +'*::-webkit-scrollbar-thumb:active{background-color:rgba(29,29,31,0.62);}'
              +'@media(prefers-color-scheme:dark){'
              +'*::-webkit-scrollbar-thumb{background-color:rgba(245,245,247,0.28);}'
              +'*::-webkit-scrollbar-thumb:hover{background-color:rgba(245,245,247,0.46);}'
              +'*::-webkit-scrollbar-thumb:active{background-color:rgba(245,245,247,0.64);}'
              +'}';
            root.appendChild(s);
        }catch(_e){}})();"##;
        let sb_code = OwnedCefString::from_str(GLOBAL_SCROLLBAR_JS);
        let sb_src = OwnedCefString::from_str("aurora://global-scrollbar");
        exec_js(frame, &sb_code.raw, &sb_src.raw, 0);

        if is_http {
            let privacy = current_privacy_policy();
            if privacy.block_cookie_banners {
                const COOKIE_BANNER_BLOCK_JS: &str = r##"(function(){try{
                    if(window.__aurora_cookie_block__)return;
                    window.__aurora_cookie_block__=true;
                    var sid='__aurora_cookie_block_style__';
                    if(!document.getElementById(sid)){
                        var root=document.head||document.documentElement;
                        if(root){
                            var st=document.createElement('style');
                            st.id=sid;
                            st.textContent='#onetrust-consent-sdk,#onetrust-banner-sdk,#CybotCookiebotDialog,#CybotCookiebotDialogBodyUnderlay,.qc-cmp2-container,#didomi-host,#didomi-popup,.fc-consent-root,.cc-window,.cc-banner,#cookie-law-info-bar,#cookie-notice,#cookieConsent,#cookie-consent,#cookie-banner,.cookie-banner,.cookie-consent,.cookie-notice,.gdpr-banner,#gdpr-consent-tool-wrapper,#sp_message_container_,.evidon-banner,.truste_box_overlay,.truste_overlay,#usercentrics-root,[aria-label*="cookie consent" i],[aria-label*="cookie banner" i]{display:none !important;visibility:hidden !important;opacity:0 !important;pointer-events:none !important;}';
                            root.appendChild(st);
                        }
                    }
                    var tryReject=function(){
                        var btns=document.querySelectorAll('button,a[role="button"]');
                        for(var i=0;i<btns.length;i++){
                            var b=btns[i];
                            var idc=((b.id||'')+' '+(b.className||'')+' '+(b.getAttribute('aria-label')||'')).toLowerCase();
                            var txt=(b.textContent||'').trim().toLowerCase();
                            if(txt.length>36)continue;
                            var isReject=/(onetrust-reject-all-handler|cybotcookiebotdialogbodybuttondecline|reject-all|decline-all)/.test(idc)
                              || /^(reject all|decline all|deny all|accept necessary|only necessary|essential only|reject cookies|decline cookies|no, thanks)$/.test(txt);
                            if(isReject){try{b.click();}catch(_e){}break;}
                        }
                        if(document.documentElement&&getComputedStyle(document.documentElement).overflow==='hidden'){
                            if(document.querySelector('#onetrust-consent-sdk,#CybotCookiebotDialog,.qc-cmp2-container,#didomi-host,.fc-consent-root')){
                                document.documentElement.style.overflow='auto';
                            }
                        }
                        if(document.body&&getComputedStyle(document.body).overflow==='hidden'){
                            if(document.querySelector('#onetrust-consent-sdk,#CybotCookiebotDialog,.qc-cmp2-container,#didomi-host,.fc-consent-root')){
                                document.body.style.overflow='auto';
                            }
                        }
                    };
                    setTimeout(tryReject,350);
                    setTimeout(tryReject,1400);
                }catch(_e){}})();"##;
                let cb_code = OwnedCefString::from_str(COOKIE_BANNER_BLOCK_JS);
                let cb_src = OwnedCefString::from_str("aurora://cookie-banner-block");
                exec_js(frame, &cb_code.raw, &cb_src.raw, 0);
            }
            if privacy.fingerprint_protection {
                const FINGERPRINT_GUARD_JS: &str = r##"(function(){try{
                    if(window.__aurora_fp_guard__)return;
                    window.__aurora_fp_guard__=true;
                    var seed=(location.hostname||'').split('').reduce(function(a,c){return((a<<5)-a+c.charCodeAt(0))|0;},17);
                    var defProp=function(obj,k,val){try{Object.defineProperty(obj,k,{get:function(){return val;},configurable:true});}catch(_e){}};
                    if(navigator.hardwareConcurrency&&navigator.hardwareConcurrency>4){defProp(navigator,'hardwareConcurrency',4);}
                    if(typeof navigator.deviceMemory==='number'&&navigator.deviceMemory!==8){defProp(navigator,'deviceMemory',8);}
                    if(window.CanvasRenderingContext2D&&CanvasRenderingContext2D.prototype.getImageData){
                        var origGID=CanvasRenderingContext2D.prototype.getImageData;
                        CanvasRenderingContext2D.prototype.getImageData=function(){
                            var d=origGID.apply(this,arguments);
                            try{
                                var arr=d.data;
                                if(arr&&arr.length>=16){
                                    var step=Math.max(4,Math.floor(arr.length/32)&~3);
                                    for(var i=0;i<arr.length;i+=step){
                                        arr[i]=arr[i]^((seed+i)&1);
                                    }
                                }
                            }catch(_e){}
                            return d;
                        };
                    }
                    if(window.WebGLRenderingContext&&WebGLRenderingContext.prototype.getParameter){
                        var origGP=WebGLRenderingContext.prototype.getParameter;
                        WebGLRenderingContext.prototype.getParameter=function(p){
                            if(p===37445)return 'Generic Vendor';
                            if(p===37446)return 'Generic Renderer';
                            return origGP.apply(this,arguments);
                        };
                    }
                    if(window.WebGL2RenderingContext&&WebGL2RenderingContext.prototype.getParameter){
                        var origGP2=WebGL2RenderingContext.prototype.getParameter;
                        WebGL2RenderingContext.prototype.getParameter=function(p){
                            if(p===37445)return 'Generic Vendor';
                            if(p===37446)return 'Generic Renderer';
                            return origGP2.apply(this,arguments);
                        };
                    }
                }catch(_e){}})();"##;
                let fp_code = OwnedCefString::from_str(FINGERPRINT_GUARD_JS);
                let fp_src = OwnedCefString::from_str("aurora://fingerprint-guard");
                exec_js(frame, &fp_code.raw, &fp_src.raw, 0);
            }
            if privacy.force_dark_mode {
                let dark_code = OwnedCefString::from_str(FORCE_DARK_MODE_ENABLE_JS);
                let dark_src = OwnedCefString::from_str("aurora://force-dark-mode");
                exec_js(frame, &dark_code.raw, &dark_src.raw, 0);
            }
            if privacy.password_generator_enabled && !is_incog {
                let pg_code = OwnedCefString::from_str(PASSWORD_GENERATOR_PILL_JS);
                let pg_src = OwnedCefString::from_str("aurora://password-generator");
                exec_js(frame, &pg_code.raw, &pg_src.raw, 0);
            }
        }
    }

    if is_http && is_main && is_webstore_page(&frame_url) {
        let bridge_js = build_webstore_bridge_js(&installed_ids);
        let code_s = OwnedCefString::from_str(&bridge_js);
        let src_s = OwnedCefString::from_str("aurora://webstore-bridge");
        exec_js(frame, &code_s.raw, &src_s.raw, 0);
    }

    let mut injected_any = false;
    if tab_id != "__ext_popup__"
        && tab_id != "__ext_side_panel__"
        && tab_id != "__ext_bg__"
        && !crate::modules::webui_server::is_webui_http_url(&frame_url)
    {
        let matching: Vec<&LiveExtensionScript> = scripts
            .iter()
            .filter(|r| {
                rule_allowed_for_context(
                    r,
                    &frame_url,
                    is_incog,
                    is_file_url,
                    is_about_blank,
                    is_main,
                ) && r.run_at != "document_start"
            })
            .collect();
        for rule in matching {
            injected_any = true;
            let payload = build_extension_inject_js(rule, &frame_url, &active_title, is_incog);
            let code_s = OwnedCefString::from_str(&payload);
            let src_url = format!("aurora://extension/{}", rule.ext_id);
            let src_s = OwnedCefString::from_str(&src_url);
            exec_js(frame, &code_s.raw, &src_s.raw, 0);
        }
    }
    if is_main && is_file_url && !injected_any {
        let shim = build_chrome_api_shim(&active_url, &active_title);
        let code_s = OwnedCefString::from_str(&shim);
        let src_s = OwnedCefString::from_str("aurora://extension-shim");
        exec_js(frame, &code_s.raw, &src_s.raw, 0);
    }

    // Built-in Password Manager Autofill (main frame only) & Save-Login Capture (http(s) main frame + iframes, never WebUI/extension hosts)
    let is_http_frame = frame_url.starts_with("http://") || frame_url.starts_with("https://");
    if is_http_frame
        && tab_id != "__ext_popup__"
        && tab_id != "__ext_side_panel__"
        && tab_id != "__ext_bg__"
        && !crate::modules::webui_server::is_extension_http_url(&frame_url)
        && !crate::modules::webui_server::is_webui_http_url(&frame_url)
    {
        let (pm_opt, is_incog) = shared_state()
            .lock()
            .map(|s| (s.password_store.clone(), s.incognito_tab_ids.contains(&tab_id)))
            .unwrap_or((None, false));
        if let Some(pm) = pm_opt {
            let settings = pm.settings();
            let policy_url = if is_main || active_url.is_empty() {
                frame_url.as_str()
            } else {
                active_url.as_str()
            };
            let never_save = pm.is_origin_never_saved(policy_url);
            // Only autofill in the main frame so third-party iframes never silently receive credentials.
            let matches = if is_main && settings.autofill_enabled {
                pm.matches_for_autofill(&frame_url)
            } else {
                Vec::new()
            };
            let should_capture = !is_incog && settings.offer_save_enabled && !never_save;
            if !matches.is_empty() || should_capture {
                let js = build_autofill_script(
                    &matches,
                    pm_bridge_prefix(),
                    false,
                    is_main && settings.autofill_enabled,
                    should_capture,
                );
                let code_s = OwnedCefString::from_str(&js);
                let src_s = OwnedCefString::from_str("aurora://password-autofill");
                exec_js(frame, &code_s.raw, &src_s.raw, 0);
            }
        }
    }
}

unsafe extern "system" fn lh_on_load_error(
    _self: *mut CefLoadHandler,
    browser: *mut CefBrowser,
    frame: *mut CefFrame,
    error_code: c_int,
    error_text: *const CefStringUtf16,
    failed_url: *const CefStringUtf16,
) {
    // ERR_ABORTED (-3) fires routinely on cancelled navigations & redirects.
    if browser.is_null() || frame.is_null() || error_code == 0 || error_code == -3 {
        return;
    }
    let is_main = (*frame).is_main.map(|f| f(frame) != 0).unwrap_or(false);
    if !is_main {
        return;
    }
    let url = cef_string_to_rust(failed_url);
    let low = url.trim().to_ascii_lowercase();
    if low.is_empty()
        || low.starts_with("data:")
        || low.starts_with("chrome-extension:")
        || low.starts_with("devtools:")
        || low.starts_with("about:")
    {
        return;
    }
    let err_str = cef_string_to_rust(error_text);
    let bptr = browser as usize;
    let bid = cef_browser_id(browser);
    let dark_mode = if let Ok(mut shared) = shared_state().lock() {
        if let Some(tab_id) = lookup_tab_id(&shared, bid, bptr) {
            shared.error_tab_urls.insert(tab_id.clone(), url.clone());
            if let Some(entry) = shared.tabs.get_mut(&tab_id) {
                entry.url = Some(url.clone());
                entry.is_loading = Some(false);
                entry.loading_progress = Some(1.0);
                if entry.title.is_none() {
                    let host = extract_host_from_url(&url);
                    entry.title = Some(if host.is_empty() {
                        "Problem loading page".to_string()
                    } else {
                        host
                    });
                }
            }
        }
        shared.dark_mode
    } else {
        false
    };

    if let Some(load_url) = (*frame).load_url {
        let data_url = build_net_error_page_data_url(error_code, &err_str, &url, dark_mode);
        let data_s = OwnedCefString::from_str(&data_url);
        load_url(frame, &data_s.raw);
    }
}

fn glob_match_ascii(pattern: &str, text: &str) -> bool {
    let p: Vec<u8> = pattern.bytes().collect();
    let t: Vec<u8> = text.bytes().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_idx: Option<usize> = None;
    let mut match_idx = 0usize;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi].eq_ignore_ascii_case(&t[ti])) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(si) = star_idx {
            pi = si + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

fn url_matches_pattern(url: &str, pattern: &str) -> bool {
    let pat = pattern.trim();
    let u = url.trim();
    if pat == "<all_urls>" || pat == "*://*/*" || pat == "*" {
        return u.starts_with("http://") || u.starts_with("https://");
    }
    let url_norm = if (u.starts_with("http://") || u.starts_with("https://"))
        && u.find("://").and_then(|i| u[i + 3..].find('/')).is_none()
    {
        format!("{}/", u)
    } else {
        u.to_string()
    };
    let expand_scheme = |p: &str| -> Vec<String> {
        if let Some(rest) = p.strip_prefix("*://") {
            vec![format!("http://{}", rest), format!("https://{}", rest)]
        } else {
            vec![p.to_string()]
        }
    };
    let expand_apex = |p: &str| -> Vec<String> {
        if let Some(pos) = p.find("://*.") {
            let scheme = &p[..pos + 3];
            let rest = &p[pos + 5..];
            vec![p.to_string(), format!("{}{}", scheme, rest)]
        } else {
            vec![p.to_string()]
        }
    };
    for sp in expand_scheme(pat) {
        for cand in expand_apex(&sp) {
            if glob_match_ascii(&cand, &url_norm) {
                return true;
            }
        }
    }
    false
}

fn rule_matches_url(rule: &LiveExtensionScript, url: &str) -> bool {
    let included = rule.matches.iter().any(|m| url_matches_pattern(url, m));
    if !included {
        return false;
    }
    !rule
        .exclude_matches
        .iter()
        .any(|ex| url_matches_pattern(url, ex))
}

fn rule_allowed_for_context(
    rule: &LiveExtensionScript,
    frame_url: &str,
    is_incognito: bool,
    is_file_url: bool,
    is_about_blank: bool,
    is_main: bool,
) -> bool {
    if !is_main && !rule.all_frames {
        return false;
    }
    if is_incognito && !rule.allow_incognito {
        return false;
    }
    if is_file_url && !rule.allow_file_urls {
        return false;
    }
    if is_about_blank && !rule.match_about_blank {
        return false;
    }
    match rule.site_access.as_str() {
        "On click" => return false,
        "On specific sites" => {
            if !is_about_blank
                && !rule
                    .granted_origins
                    .iter()
                    .any(|pat| url_matches_pattern(frame_url, pat))
            {
                return false;
            }
        }
        _ => {}
    }
    if is_about_blank {
        true
    } else {
        rule_matches_url(rule, frame_url)
    }
}

fn build_chrome_api_shim(active_url: &str, active_title: &str) -> String {
    let url_json = serde_json::to_string(active_url).unwrap_or_else(|_| "\"\"".to_string());
    let title_json = serde_json::to_string(active_title).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        r#"(function(){{
  if (window.__auroraPolyfillLoaded) return;
  var c = window.chrome = window.chrome || {{}};
  window.browser = window.browser || c;
  if (!c.runtime) {{
    c.runtime = {{
      id: 'aurora-ext',
      lastError: null,
      getManifest: function(){{ return {{ manifest_version: 3, name: 'Aurora Extension', version: '1.0' }}; }},
      getURL: function(p){{ try{{ return new URL(String(p || '').replace(/^\/+/, ''), window.location.href).href; }}catch(e){{ return String(p || ''); }} }},
      sendMessage: function(_m, cb){{ if (typeof cb === 'function') setTimeout(function(){{ cb(undefined); }}, 0); }},
      onMessage: {{ addListener: function(){{}}, removeListener: function(){{}} }},
      onInstalled: {{ addListener: function(){{}} }}
    }};
  }}
  if (!c.storage) {{
    var makeArea = function(prefix){{
      return {{
        get: function(keys, cb){{
          var out = {{}};
          try {{
            if (keys == null) {{
              for (var i = 0; i < localStorage.length; i++) {{
                var k = localStorage.key(i);
                if (k && k.indexOf(prefix) === 0) {{
                  try {{ out[k.slice(prefix.length)] = JSON.parse(localStorage.getItem(k)); }} catch(_e){{}}
                }}
              }}
            }} else if (typeof keys === 'string') {{
              var raw = localStorage.getItem(prefix + keys);
              if (raw != null) try {{ out[keys] = JSON.parse(raw); }} catch(_e){{}}
            }} else if (Array.isArray(keys)) {{
              keys.forEach(function(k){{
                var raw = localStorage.getItem(prefix + k);
                if (raw != null) try {{ out[k] = JSON.parse(raw); }} catch(_e){{}}
              }});
            }} else if (typeof keys === 'object') {{
              Object.keys(keys).forEach(function(k){{
                var raw = localStorage.getItem(prefix + k);
                out[k] = raw != null ? (function(){{ try{{ return JSON.parse(raw); }}catch(_e){{ return keys[k]; }} }})() : keys[k];
              }});
            }}
          }} catch(_e) {{}}
          if (typeof cb === 'function') cb(out);
          return Promise.resolve(out);
        }},
        set: function(items, cb){{
          try {{
            Object.keys(items || {{}}).forEach(function(k){{
              localStorage.setItem(prefix + k, JSON.stringify(items[k]));
            }});
          }} catch(_e) {{}}
          if (typeof cb === 'function') cb();
          return Promise.resolve();
        }},
        remove: function(keys, cb){{
          var arr = Array.isArray(keys) ? keys : [keys];
          arr.forEach(function(k){{ try{{ localStorage.removeItem(prefix + k); }}catch(_e){{}} }});
          if (typeof cb === 'function') cb();
          return Promise.resolve();
        }}
      }};
    }};
    c.storage = {{
      local: makeArea('aurora_ext_local_'),
      sync: makeArea('aurora_ext_sync_'),
      session: makeArea('aurora_ext_session_'),
      managed: makeArea('aurora_ext_managed_'),
      onChanged: {{ addListener: function(){{}}, removeListener: function(){{}}, hasListener: function(){{ return false; }}, hasListeners: function(){{ return false; }} }}
    }};
  }}
  if (!c.tabs) {{
    var tabObj = {{ id: 1, index: 0, windowId: 1, active: true, highlighted: true, url: {url_json}, title: {title_json} }};
    c.tabs = {{
      query: function(_q, cb){{ if (typeof cb === 'function') cb([tabObj]); return Promise.resolve([tabObj]); }},
      create: function(opts, cb){{ if (opts && opts.url) window.open(opts.url, '_blank'); if (typeof cb === 'function') cb(tabObj); return Promise.resolve(tabObj); }},
      update: function(_id, opts, cb){{ if (opts && opts.url) window.open(opts.url, '_blank'); if (typeof cb === 'function') cb(tabObj); return Promise.resolve(tabObj); }}
    }};
  }}
  if (!c.i18n) {{
    c.i18n = {{ getMessage: function(k){{ return k || ''; }}, getUILanguage: function(){{ return navigator.language || 'en'; }} }};
  }}
  if (!c.action) {{
    c.action = {{
      setBadgeText: function(_o, cb){{ if (typeof cb === 'function') cb(); return Promise.resolve(); }},
      setBadgeBackgroundColor: function(_o, cb){{ if (typeof cb === 'function') cb(); return Promise.resolve(); }},
      setIcon: function(_o, cb){{ if (typeof cb === 'function') cb(); return Promise.resolve(); }},
      setTitle: function(_o, cb){{ if (typeof cb === 'function') cb(); return Promise.resolve(); }}
    }};
  }}
  if (!c.scripting) {{
    c.scripting = {{
      executeScript: function(_o, cb){{ if (typeof cb === 'function') cb([]); return Promise.resolve([]); }},
      insertCSS: function(_o, cb){{ if (typeof cb === 'function') cb(); return Promise.resolve(); }}
    }};
  }}
}})();"#,
        url_json = url_json,
        title_json = title_json
    )
}

fn build_extension_inject_js(
    rule: &LiveExtensionScript,
    active_url: &str,
    active_title: &str,
    is_incognito: bool,
) -> String {
    let mut out = String::new();
    let ext_id_json = serde_json::to_string(&rule.ext_id).unwrap_or_else(|_| "\"ext\"".to_string());
    if !rule.css_contents.is_empty() {
        let combined_css = rule.css_contents.join("\n");
        let css_json = serde_json::to_string(&combined_css).unwrap_or_else(|_| "\"\"".to_string());
        out.push_str(&format!(
            "(function(){{try{{var id={};document.querySelectorAll('style[data-aurora-ext=\"'+id+'\"]').forEach(function(n){{n.remove();}});var s=document.createElement('style');s.setAttribute('data-aurora-ext',id);s.textContent={};(document.head||document.documentElement).appendChild(s);}}catch(e){{}}}})();\n",
            ext_id_json, css_json
        ));
    }
    if rule.js_contents.is_empty() {
        return out;
    }
    let api_base = crate::modules::webui_server::webui_base_url().unwrap_or_default();
    let api_base_json = serde_json::to_string(&api_base).unwrap_or_else(|_| "\"\"".to_string());
    let name_json =
        serde_json::to_string(&rule.manifest_name).unwrap_or_else(|_| "\"Extension\"".to_string());
    let ver_json =
        serde_json::to_string(&rule.manifest_version_str).unwrap_or_else(|_| "\"1.0\"".to_string());
    let manifest_raw = if rule.manifest_raw_json.trim().is_empty() {
        format!(
            "{{ manifest_version: 3, name: {}, version: {} }}",
            name_json, ver_json
        )
    } else {
        rule.manifest_raw_json
            .replace("</", "<\\/")
            .replace('\u{2028}', "\\u2028")
            .replace('\u{2029}', "\\u2029")
    };
    let granted_perms_json =
        serde_json::to_string(&rule.granted_permissions).unwrap_or_else(|_| "[]".to_string());
    let granted_origins_json =
        serde_json::to_string(&rule.granted_origins).unwrap_or_else(|_| "[]".to_string());
    let url_json = serde_json::to_string(active_url).unwrap_or_else(|_| "\"\"".to_string());
    let title_json = serde_json::to_string(active_title).unwrap_or_else(|_| "\"\"".to_string());
    let incog_js = if is_incognito { "true" } else { "false" };
    let allow_incog_js = if rule.allow_incognito { "true" } else { "false" };
    let allow_file_js = if rule.allow_file_urls { "true" } else { "false" };
    let messages_raw = if rule.messages_raw_json.trim().is_empty() {
        "{}".to_string()
    } else {
        rule.messages_raw_json
            .replace("</", "<\\/")
            .replace('\u{2028}', "\\u2028")
            .replace('\u{2029}', "\\u2029")
    };
    let joined_js = rule.js_contents.join("\n;\n");
    out.push_str(&format!(
        r#"(function(){{
  var EXT_ID = {ext_id_json};
  var API_BASE = {api_base_json};
  var EXT_BASE = API_BASE ? (API_BASE + '/ext/' + encodeURIComponent(EXT_ID) + '/') : '';
  var I18N_MESSAGES = {messages_raw};
  var MANIFEST_OBJ = {manifest_raw};
  var GRANTED_PERMS = Array.isArray({granted_perms_json}) ? {granted_perms_json} : [];
  var GRANTED_ORIGINS = Array.isArray({granted_origins_json}) ? {granted_origins_json} : [];
  var ALLOW_INCOGNITO = {allow_incog_js};
  var ALLOW_FILE_URLS = {allow_file_js};
  var TAB_OBJ = {{ id: 1, index: 0, windowId: 1, active: true, highlighted: true, selected: true, incognito: {incog_js}, status: 'complete', url: {url_json}, title: {title_json} }};
  var CLIENT_ID = 'cs_' + EXT_ID.slice(0, 8) + '_' + Math.random().toString(36).slice(2) + '_' + Date.now().toString(36);
  var pendingReplies = {{}};
  var openPorts = {{}};
  var seenBusIds = {{}};
  var busSeq = 0;

  function cloneVal(v){{
    if (v === undefined) return undefined;
    try {{ return JSON.parse(JSON.stringify(v)); }} catch(_e) {{ return v; }}
  }}
  function makeEvent(){{
    var listeners = [];
    return {{
      addListener: function(fn){{ if (typeof fn === 'function' && listeners.indexOf(fn) === -1) listeners.push(fn); }},
      removeListener: function(fn){{ var i = listeners.indexOf(fn); if (i !== -1) listeners.splice(i, 1); }},
      hasListener: function(fn){{ return listeners.indexOf(fn) !== -1; }},
      hasListeners: function(){{ return listeners.length > 0; }},
      _getListeners: function(){{ return listeners.slice(); }},
      dispatch: function(){{
        var args = arguments;
        listeners.slice().forEach(function(fn){{ try {{ fn.apply(null, args); }} catch(_e) {{}} }});
      }}
    }};
  }}
  function makePromiseOrCb(val, cb){{
    if (typeof cb === 'function') {{
      Promise.resolve().then(function(){{
        kChrome.runtime.lastError = null;
        try {{ cb(val); }} catch(_e) {{}}
      }});
    }}
    return Promise.resolve(val);
  }}
  function resolveExtUrl(p){{
    var s = String(p || '');
    var cePrefix = 'chrome-extension://' + EXT_ID + '/';
    if (s.toLowerCase().indexOf(cePrefix.toLowerCase()) === 0) {{
      s = s.slice(cePrefix.length);
    }} else if (/^chrome-extension:\/\/[^/]+\//i.test(s)) {{
      s = s.replace(/^chrome-extension:\/\/[^/]+\//i, '');
    }}
    s = s.replace(/^\/+/, '');
    if (EXT_BASE) {{
      try {{ return new URL(s, EXT_BASE).href; }} catch(_e) {{ return EXT_BASE + s; }}
    }}
    return s;
  }}

  // Rewrite chrome-extension:// fetches & XHRs transparently to local HTTP extension host
  try {{
    var origFetch = window.fetch;
    if (typeof origFetch === 'function' && !window.__auroraExtFetchPatched) {{
      window.__auroraExtFetchPatched = true;
      window.fetch = function(input, init){{
        try {{
          if (typeof input === 'string' && /^chrome-extension:\/\//i.test(input)) {{
            input = resolveExtUrl(input);
          }} else if (input && typeof input.url === 'string' && /^chrome-extension:\/\//i.test(input.url)) {{
            input = new Request(resolveExtUrl(input.url), input);
          }}
        }} catch(_e) {{}}
        return origFetch.call(this, input, init);
      }};
    }}
    var origXhrOpen = window.XMLHttpRequest && XMLHttpRequest.prototype && XMLHttpRequest.prototype.open;
    if (typeof origXhrOpen === 'function' && !XMLHttpRequest.prototype.__auroraExtXhrPatched) {{
      XMLHttpRequest.prototype.__auroraExtXhrPatched = true;
      XMLHttpRequest.prototype.open = function(_method, url){{
        try {{
          if (typeof url === 'string' && /^chrome-extension:\/\//i.test(url)) {{
            arguments[1] = resolveExtUrl(url);
          }}
        }} catch(_e) {{}}
        return origXhrOpen.apply(this, arguments);
      }};
    }}
  }} catch(_e) {{}}

  function isUrlPattern(p){{
    if (typeof p !== 'string') return false;
    var t = p.trim();
    return t === '<all_urls>' || /^(https?|ftp|file|wss?|\*):\/\//i.test(t);
  }}
  var manifestRawPerms = (MANIFEST_OBJ && Array.isArray(MANIFEST_OBJ.permissions)) ? MANIFEST_OBJ.permissions.filter(function(p){{ return typeof p === 'string'; }}) : [];
  var manifestPerms = manifestRawPerms.filter(function(p){{ return !isUrlPattern(p); }});
  var manifestOrigins = manifestRawPerms.filter(isUrlPattern);
  if (MANIFEST_OBJ && Array.isArray(MANIFEST_OBJ.host_permissions)) {{
    MANIFEST_OBJ.host_permissions.forEach(function(o){{ if (typeof o === 'string' && manifestOrigins.indexOf(o) === -1) manifestOrigins.push(o); }});
  }}
  function uniqueMerge(a, b){{
    var out = [];
    (a || []).concat(b || []).forEach(function(x){{ if (typeof x === 'string' && x && out.indexOf(x) === -1) out.push(x); }});
    return out;
  }}
  function uniqueMergeOrigins(a, b){{
    var out = [];
    (a || []).concat(b || []).forEach(function(x){{
      var s = typeof x === 'string' ? x.trim() : '';
      if (!s) return;
      if (!out.some(function(e){{ return e.toLowerCase() === s.toLowerCase(); }})) out.push(s);
    }});
    return out;
  }}
  function escapeRe(s){{
    return String(s).replace(/[.+?^${{}}()|[\]\\]/g, '\\$&');
  }}
  function parseMatchPattern(raw){{
    var p = String(raw || '').trim();
    if (!p) return null;
    if (p === '<all_urls>' || p === '*') return {{ all: true, scheme: '*', host: '*', path: '/*' }};
    var m = p.match(/^(\*|https?|ftp|file|wss?):\/\/([^\/]*)(\/.*)?$/i);
    if (!m) return null;
    var scheme = m[1].toLowerCase();
    var host = (m[2] || '').toLowerCase();
    var path = m[3] || '/*';
    if (scheme !== 'file' && !host) return null;
    return {{ all: false, scheme: scheme, host: host, path: path }};
  }}
  function normalizeOriginKey(raw){{
    var pp = parseMatchPattern(raw);
    if (!pp) return String(raw || '').trim().toLowerCase();
    if (pp.all) return '<all_urls>';
    var normPath = (pp.path === '/' || pp.path === '') ? '/*' : pp.path;
    return pp.scheme + '://' + pp.host + normPath;
  }}
  function originPatternsEquivalent(a, b){{
    var sa = String(a || '').trim().toLowerCase();
    var sb = String(b || '').trim().toLowerCase();
    if (!sa || !sb) return false;
    if (sa === sb) return true;
    return normalizeOriginKey(sa) === normalizeOriginKey(sb);
  }}
  function schemeCovers(gScheme, tScheme){{
    if (gScheme === '*') return tScheme === 'http' || tScheme === 'https' || tScheme === '*';
    return gScheme === tScheme;
  }}
  function hostMatchesPattern(gHost, tHost){{
    if (!gHost || gHost === '*') return true;
    if (!tHost) return false;
    if (gHost === tHost) return true;
    var gNoPort = gHost.replace(/:\*$/, '');
    var tNoPort = tHost.replace(/:\*$/, '');
    if (gNoPort === tNoPort) return true;
    var gParts = gNoPort.match(/^(\*\.)?([^:]+)(?::(\d+))?$/);
    var tParts = tNoPort.match(/^(\*\.)?([^:]+)(?::(\d+))?$/);
    if (!gParts || !tParts) {{
      var re = new RegExp('^' + escapeRe(gHost).replace(/\*/g, '.*') + '$', 'i');
      return re.test(tHost);
    }}
    if (gParts[3] && tParts[3] && gParts[3] !== tParts[3]) return false;
    if (gParts[3] && !tParts[3] && !gHost.endsWith(':*')) return false;
    var gWildSub = !!gParts[1];
    var tWildSub = !!tParts[1];
    var gDom = gParts[2];
    var tDom = tParts[2];
    if (gWildSub) return tDom === gDom || tDom.endsWith('.' + gDom);
    if (tWildSub) return false;
    return gDom === tDom;
  }}
  function pathMatchesPattern(gPath, tPath){{
    var gp = (!gPath || gPath === '') ? '/' : gPath;
    var tp = (!tPath || tPath === '') ? '/' : tPath;
    if (gp === '/*' || gp === '*') return true;
    if (gp === tp) return true;
    var re = new RegExp('^' + escapeRe(gp).replace(/\*/g, '.*') + '$', 'i');
    return re.test(tp);
  }}
  function globPatternMatch(pat, url){{
    if (!pat || !url) return false;
    var p = String(pat).trim();
    var u = String(url).trim();
    if (p === '<all_urls>' || p === '*://*/*' || p === '*') return /^(https?|ftp|file|wss?):/i.test(u);
    if (p.toLowerCase() === u.toLowerCase()) return true;
    var pp = parseMatchPattern(p);
    var up = parseMatchPattern(u);
    if (!pp || !up) return false;
    if (!schemeCovers(pp.scheme, up.scheme)) return false;
    if (pp.scheme !== 'file' && !hostMatchesPattern(pp.host, up.host)) return false;
    return pathMatchesPattern(pp.path, up.path);
  }}
  function hasOriginGrant(targetOrigin, originsList){{
    var t = String(targetOrigin || '').trim();
    if (!t) return true;
    var tp = parseMatchPattern(t);
    for (var i = 0; i < originsList.length; i++) {{
      var g = String(originsList[i] || '').trim();
      if (!g) continue;
      if (g.toLowerCase() === t.toLowerCase() || g === '<all_urls>' || g === '*') return true;
      var gp = parseMatchPattern(g);
      if (gp && tp) {{
        if (gp.all) return true;
        if (gp.scheme === '*' && gp.host === '*' && (gp.path === '/*' || gp.path === '*') && (tp.scheme === 'http' || tp.scheme === 'https' || tp.scheme === '*')) return true;
        if (schemeCovers(gp.scheme, tp.scheme) && (gp.scheme === 'file' || hostMatchesPattern(gp.host, tp.host)) && pathMatchesPattern(gp.path, tp.path)) return true;
      }} else if (globPatternMatch(g, t)) {{
        return true;
      }}
    }}
    if (tp && !tp.all && tp.scheme === '*') {{
      return hasOriginGrant('http://' + tp.host + tp.path, originsList) && hasOriginGrant('https://' + tp.host + tp.path, originsList);
    }}
    return false;
  }}
  function currentPermissions(){{ return uniqueMerge(manifestPerms, GRANTED_PERMS); }}
  function currentOrigins(){{ return uniqueMergeOrigins(manifestOrigins, GRANTED_ORIGINS); }}

  function markSeen(id){{
    if (!id) return false;
    if (seenBusIds[id]) return true;
    seenBusIds[id] = 1;
    var keys = Object.keys(seenBusIds);
    if (keys.length > 300) {{ for (var i = 0; i < 150; i++) delete seenBusIds[keys[i]]; }}
    return false;
  }}
  function postJson(path, payload){{
    if (!API_BASE) return Promise.resolve(null);
    try {{
      return fetch(API_BASE + path, {{
        method: 'POST',
        headers: {{ 'Content-Type': 'application/json' }},
        body: JSON.stringify(payload || {{}}),
        keepalive: true
      }}).then(function(r){{ return r.ok ? r.json().catch(function(){{ return null; }}) : null; }}).catch(function(){{ return null; }});
    }} catch(_e) {{ return Promise.resolve(null); }}
  }}
  function busEmit(ev){{
    ev = ev || {{}};
    ev.fromClient = CLIENT_ID;
    ev.fromRole = 'content';
    if (!ev.busId) ev.busId = CLIENT_ID + ':' + Math.random().toString(36).slice(2);
    markSeen(ev.busId);
    if (API_BASE) {{
      var ep = ev.kind === 'reply' ? '/bus/reply' : '/bus/send';
      postJson('/api/ext/' + encodeURIComponent(EXT_ID) + ep, ev);
    }}
  }}
  function formatI18n(entry, substitutions){{
    if (!entry || typeof entry.message !== 'string') return '';
    var subs = Array.isArray(substitutions) ? substitutions : (substitutions != null ? [substitutions] : []);
    var msg = entry.message;
    var ph = entry.placeholders;
    if (ph && typeof ph === 'object') {{
      var phMap = {{}};
      Object.keys(ph).forEach(function(pk){{
        var def = ph[pk];
        if (def && typeof def.content === 'string') {{
          phMap[pk.toLowerCase()] = def.content.replace(/\$(\d+)/g, function(_m, idx){{
            var n = parseInt(idx, 10) - 1;
            return (n >= 0 && n < subs.length && subs[n] != null) ? String(subs[n]) : '';
          }});
        }}
      }});
      msg = msg.replace(/\$([A-Za-z0-9_@]+)\$/g, function(full, pk){{
        var low = pk.toLowerCase();
        return Object.prototype.hasOwnProperty.call(phMap, low) ? phMap[low] : full;
      }});
    }}
    return msg.replace(/\$\$|\$(\d+)/g, function(m, idx){{
      if (m === '$$') return '$';
      var n = parseInt(idx, 10) - 1;
      return (n >= 0 && n < subs.length && subs[n] != null) ? String(subs[n]) : '';
    }});
  }}

  var rtOnMessage = makeEvent();
  var rtOnConnect = makeEvent();
  var tabsOnUpdated = makeEvent();
  var tabsOnActivated = makeEvent();
  var permOnAdded = makeEvent();
  var permOnRemoved = makeEvent();
  var storageOnChanged = makeEvent();
  var storageAreas = {{}};
  var memByArea = {{ local: {{}}, sync: {{}}, session: {{}}, managed: {{}} }};
  var hydrated = !API_BASE;
  var hydratePromise = hydrated ? Promise.resolve() : new Promise(function(resolve){{
    var done = false;
    var finish = function(){{ if (!done) {{ done = true; hydrated = true; resolve(); }} }};
    var timer = setTimeout(finish, 250);
    fetch(API_BASE + '/api/ext/' + encodeURIComponent(EXT_ID) + '/storage')
      .then(function(r){{ return r.ok ? r.json() : null; }})
      .then(function(data){{
        if (data && data.local && typeof data.local === 'object') {{
          Object.keys(data.local).forEach(function(k){{
            if (!Object.prototype.hasOwnProperty.call(memByArea.local, k)) memByArea.local[k] = data.local[k];
          }});
        }}
        if (data && data.sync && typeof data.sync === 'object') {{
          Object.keys(data.sync).forEach(function(k){{
            if (!Object.prototype.hasOwnProperty.call(memByArea.sync, k)) memByArea.sync[k] = data.sync[k];
          }});
        }}
        if (data && data.session && typeof data.session === 'object') {{
          Object.keys(data.session).forEach(function(k){{
            if (!Object.prototype.hasOwnProperty.call(memByArea.session, k)) memByArea.session[k] = data.session[k];
          }});
        }}
      }})
      .catch(function(){{}})
      .then(function(){{ clearTimeout(timer); finish(); }});
  }});

  function makeArea(areaName, persist){{
    var areaOnChanged = makeEvent();
    function readMem(keys){{
      var mem = memByArea[areaName] || {{}};
      var out = {{}};
      if (keys == null) {{
        Object.keys(mem).forEach(function(k){{ out[k] = cloneVal(mem[k]); }});
      }} else if (typeof keys === 'string') {{
        if (Object.prototype.hasOwnProperty.call(mem, keys)) out[keys] = cloneVal(mem[keys]);
      }} else if (Array.isArray(keys)) {{
        keys.forEach(function(k){{ if (Object.prototype.hasOwnProperty.call(mem, k)) out[k] = cloneVal(mem[k]); }});
      }} else if (typeof keys === 'object') {{
        Object.keys(keys).forEach(function(k){{
          out[k] = Object.prototype.hasOwnProperty.call(mem, k) ? cloneVal(mem[k]) : cloneVal(keys[k]);
        }});
      }}
      return out;
    }}
    var api = {{
      _applyRemote: function(changes){{
        if (!changes || typeof changes !== 'object') return;
        var mem = memByArea[areaName] || {{}};
        Object.keys(changes).forEach(function(k){{
          var ch = changes[k];
          if (!ch) return;
          if (Object.prototype.hasOwnProperty.call(ch, 'newValue')) mem[k] = cloneVal(ch.newValue);
          else delete mem[k];
        }});
        areaOnChanged.dispatch(changes, areaName);
        storageOnChanged.dispatch(changes, areaName);
      }},
      get: function(keys, cb){{
        if (typeof keys === 'function') {{ cb = keys; keys = null; }}
        var p = hydratePromise.then(function(){{
          var out = readMem(keys);
          if (typeof cb === 'function') {{ kChrome.runtime.lastError = null; try {{ cb(out); }} catch(_e) {{}} }}
          return out;
        }});
        return p;
      }},
      set: function(items, cb){{
        var mem = memByArea[areaName] || {{}};
        var changes = {{}};
        var toPersist = {{}};
        if (items && typeof items === 'object') {{
          Object.keys(items).forEach(function(k){{
            var oldV = Object.prototype.hasOwnProperty.call(mem, k) ? cloneVal(mem[k]) : undefined;
            var newV = cloneVal(items[k]);
            mem[k] = newV;
            toPersist[k] = newV;
            var ch = {{ newValue: cloneVal(newV) }};
            if (oldV !== undefined) ch.oldValue = oldV;
            changes[k] = ch;
          }});
          if (persist && API_BASE && Object.keys(toPersist).length > 0) {{
            postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/storage', {{ area: areaName, set: toPersist, broadcast: true, fromClient: CLIENT_ID }});
          }}
        }}
        if (Object.keys(changes).length > 0) {{
          areaOnChanged.dispatch(changes, areaName);
          storageOnChanged.dispatch(changes, areaName);
          busEmit({{ kind: 'storage_change', area: areaName, changes: changes }});
        }}
        return makePromiseOrCb(undefined, cb);
      }},
      remove: function(keys, cb){{
        var mem = memByArea[areaName] || {{}};
        var arr = Array.isArray(keys) ? keys : (keys != null ? [keys] : []);
        var changes = {{}};
        arr.forEach(function(k){{
          if (Object.prototype.hasOwnProperty.call(mem, k)) {{
            changes[k] = {{ oldValue: cloneVal(mem[k]) }};
            delete mem[k];
          }}
        }});
        if (persist && API_BASE && arr.length > 0) {{
          postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/storage', {{ area: areaName, remove: arr, broadcast: true, fromClient: CLIENT_ID }});
        }}
        if (Object.keys(changes).length > 0) {{
          areaOnChanged.dispatch(changes, areaName);
          storageOnChanged.dispatch(changes, areaName);
          busEmit({{ kind: 'storage_change', area: areaName, changes: changes }});
        }}
        return makePromiseOrCb(undefined, cb);
      }},
      clear: function(cb){{
        var mem = memByArea[areaName] || {{}};
        var changes = {{}};
        Object.keys(mem).forEach(function(k){{ changes[k] = {{ oldValue: cloneVal(mem[k]) }}; }});
        memByArea[areaName] = {{}};
        if (persist && API_BASE) {{
          postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/storage', {{ area: areaName, clear: true, broadcast: true, fromClient: CLIENT_ID }});
        }}
        if (Object.keys(changes).length > 0) {{
          areaOnChanged.dispatch(changes, areaName);
          storageOnChanged.dispatch(changes, areaName);
          busEmit({{ kind: 'storage_change', area: areaName, changes: changes }});
        }}
        return makePromiseOrCb(undefined, cb);
      }},
      getBytesInUse: function(_keys, cb){{
        if (typeof _keys === 'function') cb = _keys;
        var bytes = 0;
        try {{ bytes = JSON.stringify(memByArea[areaName] || {{}}).length; }} catch(_e) {{}}
        return makePromiseOrCb(bytes, cb);
      }},
      onChanged: areaOnChanged
    }};
    storageAreas[areaName] = api;
    return api;
  }}

  function makeLivePort(portId, name, remoteClient, senderObj){{
    var onMsg = makeEvent();
    var onDisc = makeEvent();
    var closed = false;
    var port = {{
      name: name || '',
      sender: senderObj || {{ id: EXT_ID, url: window.location.href, tab: TAB_OBJ }},
      onMessage: onMsg,
      onDisconnect: onDisc,
      postMessage: function(msg){{
        if (closed) return;
        busEmit({{ kind: 'port_msg', portId: portId, toClient: remoteClient || '', message: cloneVal(msg) }});
      }},
      disconnect: function(){{
        if (closed) return;
        closed = true;
        delete openPorts[portId];
        busEmit({{ kind: 'port_disc', portId: portId, toClient: remoteClient || '' }});
        onDisc.dispatch(port);
      }},
      _deliver: function(msg){{ if (!closed) onMsg.dispatch(cloneVal(msg), port); }},
      _remoteDisconnect: function(){{
        if (closed) return;
        closed = true;
        delete openPorts[portId];
        onDisc.dispatch(port);
      }}
    }};
    openPorts[portId] = port;
    return port;
  }}

  function handleBusEvent(ev){{
    if (!ev || typeof ev !== 'object') return;
    if (ev.fromClient === CLIENT_ID) return;
    if (ev.busId && markSeen(ev.busId)) return;
    if (ev.toClient && ev.toClient !== CLIENT_ID) return;
    if (ev.kind === 'msg') {{
      if (ev.target === 'bg') return;
      var listeners = rtOnMessage._getListeners();
      if (!listeners.length) return;
      var responded = false;
      var sendResp = function(resp){{
        if (responded) return;
        responded = true;
        busEmit({{ kind: 'reply', toClient: ev.fromClient, reqId: ev.reqId, response: cloneVal(resp) }});
      }};
      var sender = ev.sender || {{ id: EXT_ID, url: '', tab: TAB_OBJ }};
      for (var i = 0; i < listeners.length; i++) {{
        try {{
          var r = listeners[i](cloneVal(ev.message), sender, sendResp);
          if (r && typeof r.then === 'function') {{
            r.then(function(val){{ if (val !== undefined) sendResp(val); }}).catch(function(){{}});
          }}
        }} catch(_e) {{}}
      }}
    }} else if (ev.kind === 'reply') {{
      var p = pendingReplies[ev.reqId];
      if (p) {{ delete pendingReplies[ev.reqId]; p.resolve(ev.response); }}
    }} else if (ev.kind === 'port_open') {{
      if (ev.target === 'bg') return;
      rtOnConnect.dispatch(makeLivePort(ev.portId, ev.name || '', ev.fromClient, ev.sender));
    }} else if (ev.kind === 'port_msg') {{
      var tp = openPorts[ev.portId];
      if (tp) tp._deliver(ev.message);
    }} else if (ev.kind === 'port_disc') {{
      var dp = openPorts[ev.portId];
      if (dp) dp._remoteDisconnect();
    }} else if (ev.kind === 'storage_change') {{
      var a = storageAreas[ev.area];
      if (a && a._applyRemote) a._applyRemote(ev.changes || {{}});
    }} else if (ev.kind === 'permissions_change') {{
      var rawP = Array.isArray(ev.permissions) ? ev.permissions : [];
      var addP = rawP.filter(function(p){{ return !isUrlPattern(p); }});
      var addO = (Array.isArray(ev.origins) ? ev.origins : []).concat(rawP.filter(isUrlPattern));
      if (ev.action === 'add' || ev.added === true) {{
        GRANTED_PERMS = uniqueMerge(GRANTED_PERMS, addP);
        GRANTED_ORIGINS = uniqueMergeOrigins(GRANTED_ORIGINS, addO);
        permOnAdded.dispatch({{ permissions: addP.slice(), origins: addO.slice() }});
      }} else if (ev.action === 'remove' || ev.added === false) {{
        GRANTED_PERMS = GRANTED_PERMS.filter(function(x){{ return addP.indexOf(x) === -1; }});
        GRANTED_ORIGINS = GRANTED_ORIGINS.filter(function(x){{
          return !addO.some(function(r){{ return originPatternsEquivalent(x, r); }});
        }});
        permOnRemoved.dispatch({{ permissions: addP.slice(), origins: addO.slice() }});
      }}
    }} else if (ev.kind === 'tab_event') {{
      if (ev.tab && typeof ev.tab === 'object') {{
        if (typeof ev.tab.url === 'string') TAB_OBJ.url = ev.tab.url;
        if (typeof ev.tab.title === 'string') TAB_OBJ.title = ev.tab.title;
      }}
      if (ev.event === 'updated') tabsOnUpdated.dispatch(1, ev.changeInfo || {{}}, cloneVal(ev.tab || TAB_OBJ));
      else if (ev.event === 'activated') tabsOnActivated.dispatch({{ tabId: 1, windowId: 1 }});
    }}
  }}

  if (API_BASE) {{
    var pollActive = false;
    var poll = function(){{
      if (pollActive) return;
      pollActive = true;
      fetch(API_BASE + '/api/ext/' + encodeURIComponent(EXT_ID) + '/bus/poll?client=' + encodeURIComponent(CLIENT_ID) + '&since=' + busSeq + '&role=content')
        .then(function(r){{ return r.ok ? r.json() : null; }})
        .then(function(data){{
          if (data && typeof data.seq === 'number') busSeq = data.seq;
          if (data && Array.isArray(data.events)) data.events.forEach(handleBusEvent);
        }})
        .catch(function(){{}})
        .then(function(){{ pollActive = false; }});
    }};
    setTimeout(poll, 100);
    setInterval(poll, 350);
  }}

  function sendMsg(msg, cb){{
    var reqId = CLIENT_ID + '_r_' + Math.random().toString(36).slice(2);
    var resolved = false;
    var p = new Promise(function(resolve){{
      var timer = setTimeout(function(){{
        if (resolved) return;
        resolved = true;
        delete pendingReplies[reqId];
        kChrome.runtime.lastError = null;
        if (typeof cb === 'function') {{ try {{ cb(undefined); }} catch(_e) {{}} }}
        resolve(undefined);
      }}, 4500);
      pendingReplies[reqId] = {{
        resolve: function(resp){{
          if (resolved) return;
          resolved = true;
          clearTimeout(timer);
          kChrome.runtime.lastError = null;
          if (typeof cb === 'function') {{ try {{ cb(resp); }} catch(_e) {{}} }}
          resolve(resp);
        }}
      }};
    }});
    busEmit({{
      kind: 'msg',
      target: 'bg',
      reqId: reqId,
      message: cloneVal(msg),
      sender: {{ id: EXT_ID, url: window.location.href, tab: TAB_OBJ }}
    }});
    return p;
  }}

  var noopAction = {{
    setBadgeText: function(o, cb){{ if (o && typeof o.text === 'string' && API_BASE) postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/action', {{ badgeText: o.text }}); return makePromiseOrCb(undefined, cb); }},
    getBadgeText: function(_o, cb){{ return makePromiseOrCb('', cb); }},
    setBadgeBackgroundColor: function(o, cb){{ return makePromiseOrCb(undefined, cb); }},
    setTitle: function(_o, cb){{ return makePromiseOrCb(undefined, cb); }},
    onClicked: makeEvent()
  }};
  var winObj = {{ id: 1, focused: true, top: 0, left: 0, width: window.screen.availWidth || 1280, height: window.screen.availHeight || 800, incognito: {incog_js}, type: 'normal', state: 'normal', tabs: [TAB_OBJ] }};

  var kChrome = {{
    runtime: {{
      id: EXT_ID,
      lastError: null,
      getManifest: function(){{ return cloneVal(MANIFEST_OBJ); }},
      getURL: resolveExtUrl,
      getPlatformInfo: function(cb){{ return makePromiseOrCb({{ os: 'win', arch: 'x86-64', nacl_arch: 'x86-64' }}, cb); }},
      getBrowserInfo: function(cb){{ return makePromiseOrCb({{ name: 'Aurora', vendor: 'Aurora', version: '131.0', buildID: '' }}, cb); }},
      openOptionsPage: function(cb){{
        if (API_BASE && MANIFEST_OBJ && (MANIFEST_OBJ.options_page || (MANIFEST_OBJ.options_ui && MANIFEST_OBJ.options_ui.page))) {{
          var optPage = MANIFEST_OBJ.options_page || MANIFEST_OBJ.options_ui.page;
          window.open(resolveExtUrl(optPage), '_blank');
        }}
        return makePromiseOrCb(undefined, cb);
      }},
      sendMessage: function(){{
        var args = Array.prototype.slice.call(arguments);
        var cb = (args.length > 0 && typeof args[args.length - 1] === 'function') ? args.pop() : null;
        var msg = args.length >= 2 && typeof args[0] === 'string' ? args[1] : args[0];
        return sendMsg(msg, cb);
      }},
      connect: function(_id, info){{
        var opts = (typeof _id === 'object' && _id !== null) ? _id : (info || {{}});
        var portId = CLIENT_ID + '_p_' + Math.random().toString(36).slice(2);
        var port = makeLivePort(portId, opts.name || '', '', {{ id: EXT_ID, url: window.location.href, tab: TAB_OBJ }});
        busEmit({{ kind: 'port_open', target: 'bg', portId: portId, name: opts.name || '', sender: {{ id: EXT_ID, url: window.location.href, tab: TAB_OBJ }} }});
        return port;
      }},
      onMessage: rtOnMessage,
      onConnect: rtOnConnect,
      onInstalled: makeEvent()
    }},
    extension: {{
      getURL: resolveExtUrl,
      inIncognitoContext: {incog_js},
      getBackgroundPage: function(){{ return null; }},
      isAllowedIncognitoAccess: function(cb){{ return makePromiseOrCb(ALLOW_INCOGNITO, cb); }},
      isAllowedFileSchemeAccess: function(cb){{ return makePromiseOrCb(ALLOW_FILE_URLS, cb); }},
      sendMessage: function(){{ return kChrome.runtime.sendMessage.apply(null, arguments); }},
      sendRequest: function(){{ return kChrome.runtime.sendMessage.apply(null, arguments); }},
      onMessage: rtOnMessage,
      onRequest: rtOnMessage
    }},
    storage: {{
      local: makeArea('local', true),
      sync: makeArea('sync', true),
      session: makeArea('session', true),
      managed: makeArea('managed', false),
      onChanged: storageOnChanged
    }},
    i18n: {{
      getUILanguage: function(){{ return navigator.language || 'en-US'; }},
      getAcceptLanguages: function(cb){{ return makePromiseOrCb([navigator.language || 'en-US', 'en'], cb); }},
      detectLanguage: function(_text, cb){{ return makePromiseOrCb({{ isReliable: true, languages: [{{ language: 'en', percentage: 100 }}] }}, cb); }},
      getMessage: function(name, subs){{
        if (!name) return '';
        var key = String(name);
        if (key === '@@ui_locale') return (navigator.language || 'en-US').replace('-', '_');
        if (key === '@@extension_id') return EXT_ID;
        if (key === '@@bidi_dir') return 'ltr';
        if (key === '@@bidi_reversed_dir') return 'rtl';
        if (key === '@@bidi_start_edge') return 'left';
        if (key === '@@bidi_end_edge') return 'right';
        var entry = I18N_MESSAGES && I18N_MESSAGES[key.toLowerCase()];
        return entry ? formatI18n(entry, subs) : '';
      }}
    }},
    tabs: {{
      query: function(_q, cb){{ return makePromiseOrCb([cloneVal(TAB_OBJ)], cb); }},
      get: function(_id, cb){{ return makePromiseOrCb(cloneVal(TAB_OBJ), cb); }},
      getCurrent: function(cb){{ return makePromiseOrCb(cloneVal(TAB_OBJ), cb); }},
      create: function(opts, cb){{
        if (API_BASE) postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/tabs-action', {{ op: 'create', active: !(opts && opts.active === false) }});
        if (opts && opts.url) try {{ window.open(String(opts.url), '_blank'); }} catch(_e) {{}}
        return makePromiseOrCb(cloneVal(TAB_OBJ), cb);
      }},
      update: function(_id, opts, cb){{
        if (typeof _id === 'object' && _id !== null) {{ cb = opts; opts = _id; }}
        if (opts && opts.url) try {{ window.location.href = String(opts.url); }} catch(_e) {{}}
        return makePromiseOrCb(cloneVal(TAB_OBJ), cb);
      }},
      reload: function(_id, _o, cb){{
        if (typeof _id === 'function') cb = _id;
        if (API_BASE) postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/tabs-action', {{ op: 'reload' }});
        return makePromiseOrCb(undefined, cb);
      }},
      remove: function(_ids, cb){{
        if (API_BASE) postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/tabs-action', {{ op: 'remove' }});
        return makePromiseOrCb(undefined, cb);
      }},
      sendMessage: function(){{
        var args = Array.prototype.slice.call(arguments);
        var cb = (args.length > 0 && typeof args[args.length - 1] === 'function') ? args.pop() : null;
        var msg = args.length >= 2 ? args[1] : args[0];
        return sendMsg(msg, cb);
      }},
      onUpdated: tabsOnUpdated,
      onActivated: tabsOnActivated
    }},
    windows: {{
      getCurrent: function(_o, cb){{ if (typeof _o === 'function') cb = _o; return makePromiseOrCb(cloneVal(winObj), cb); }},
      getLastFocused: function(_o, cb){{ if (typeof _o === 'function') cb = _o; return makePromiseOrCb(cloneVal(winObj), cb); }},
      getAll: function(_o, cb){{ if (typeof _o === 'function') cb = _o; return makePromiseOrCb([cloneVal(winObj)], cb); }}
    }},
    action: noopAction,
    browserAction: noopAction,
    pageAction: noopAction,
    scripting: {{
      executeScript: function(o, cb){{
        if (API_BASE) postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/scripting', {{ op: 'executeScript', code: o && typeof o.code === 'string' ? o.code : null, files: (o && Array.isArray(o.files)) ? o.files : [] }});
        return makePromiseOrCb([], cb);
      }},
      insertCSS: function(o, cb){{
        if (API_BASE) postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/scripting', {{ op: 'insertCSS', css: o && typeof o.css === 'string' ? o.css : null, files: (o && Array.isArray(o.files)) ? o.files : [] }});
        return makePromiseOrCb(undefined, cb);
      }},
      removeCSS: function(o, cb){{
        if (API_BASE) postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/scripting', {{ op: 'removeCSS', css: o && typeof o.css === 'string' ? o.css : null, files: (o && Array.isArray(o.files)) ? o.files : [] }});
        return makePromiseOrCb(undefined, cb);
      }}
    }},
    permissions: {{
      getAll: function(cb){{
        return makePromiseOrCb({{ permissions: currentPermissions(), origins: currentOrigins() }}, cb);
      }},
      contains: function(q, cb){{
        var allP = currentPermissions();
        var allO = currentOrigins();
        var ok = true;
        if (q && Array.isArray(q.permissions)) {{
          ok = ok && q.permissions.every(function(p){{
            return isUrlPattern(p) ? hasOriginGrant(p, allO) : allP.indexOf(p) !== -1;
          }});
        }}
        if (q && Array.isArray(q.origins)) {{
          ok = ok && q.origins.every(function(o){{ return hasOriginGrant(o, allO); }});
        }}
        return makePromiseOrCb(ok, cb);
      }},
      request: function(q, cb){{
        var rawP = (q && Array.isArray(q.permissions)) ? q.permissions.filter(function(x){{ return typeof x === 'string' && x; }}) : [];
        var reqP = rawP.filter(function(x){{ return !isUrlPattern(x); }});
        var reqO = uniqueMergeOrigins(
          (q && Array.isArray(q.origins)) ? q.origins.filter(function(x){{ return typeof x === 'string' && x; }}) : [],
          rawP.filter(isUrlPattern)
        );
        GRANTED_PERMS = uniqueMerge(GRANTED_PERMS, reqP);
        GRANTED_ORIGINS = uniqueMergeOrigins(GRANTED_ORIGINS, reqO);
        var emit = function(serverRes){{
          if (serverRes && typeof serverRes === 'object') {{
            if (Array.isArray(serverRes.permissions)) GRANTED_PERMS = uniqueMerge(GRANTED_PERMS, serverRes.permissions);
            if (Array.isArray(serverRes.origins)) GRANTED_ORIGINS = uniqueMergeOrigins(GRANTED_ORIGINS, serverRes.origins);
          }}
          permOnAdded.dispatch({{ permissions: reqP.slice(), origins: reqO.slice() }});
          busEmit({{ kind: 'permissions_change', action: 'add', permissions: reqP, origins: reqO }});
          if (typeof cb === 'function') {{ kChrome.runtime.lastError = null; try {{ cb(true); }} catch(_e) {{}} }}
          return true;
        }};
        if (API_BASE) return postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/permissions/request', {{ permissions: reqP, origins: reqO }}).then(emit, function(){{ return emit(null); }});
        return Promise.resolve(emit(null));
      }},
      remove: function(q, cb){{
        var rawP = (q && Array.isArray(q.permissions)) ? q.permissions.filter(function(x){{ return typeof x === 'string' && x; }}) : [];
        var remP = rawP.filter(function(x){{ return !isUrlPattern(x); }});
        var remO = uniqueMergeOrigins(
          (q && Array.isArray(q.origins)) ? q.origins.filter(function(x){{ return typeof x === 'string' && x; }}) : [],
          rawP.filter(isUrlPattern)
        );
        GRANTED_PERMS = GRANTED_PERMS.filter(function(p){{ return remP.indexOf(p) === -1; }});
        GRANTED_ORIGINS = GRANTED_ORIGINS.filter(function(o){{
          return !remO.some(function(r){{ return originPatternsEquivalent(o, r); }});
        }});
        var emit = function(serverRes){{
          if (serverRes && typeof serverRes === 'object') {{
            if (Array.isArray(serverRes.permissions)) GRANTED_PERMS = serverRes.permissions.slice();
            if (Array.isArray(serverRes.origins)) GRANTED_ORIGINS = serverRes.origins.slice();
          }}
          permOnRemoved.dispatch({{ permissions: remP.slice(), origins: remO.slice() }});
          busEmit({{ kind: 'permissions_change', action: 'remove', permissions: remP, origins: remO }});
          if (typeof cb === 'function') {{ kChrome.runtime.lastError = null; try {{ cb(true); }} catch(_e) {{}} }}
          return true;
        }};
        if (API_BASE) return postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/permissions/remove', {{ permissions: remP, origins: remO }}).then(emit, function(){{ return emit(null); }});
        return Promise.resolve(emit(null));
      }},
      onAdded: permOnAdded,
      onRemoved: permOnRemoved
    }}
  }};

  (function(chrome, browser){{
    try {{
{joined_js}
    }} catch(e) {{
      try {{ console.warn('[Aurora Ext]', EXT_ID, e); }} catch(_e) {{}}
    }}
  }})(kChrome, kChrome);
}})();
"#,
        ext_id_json = ext_id_json,
        api_base_json = api_base_json,
        messages_raw = messages_raw,
        manifest_raw = manifest_raw,
        granted_perms_json = granted_perms_json,
        granted_origins_json = granted_origins_json,
        incog_js = incog_js,
        allow_incog_js = allow_incog_js,
        allow_file_js = allow_file_js,
        url_json = url_json,
        title_json = title_json,
        joined_js = joined_js
    ));
    out
}

fn is_webstore_page(url: &str) -> bool {
    let low = url.trim().to_ascii_lowercase();
    low.contains("chromewebstore.google.com")
        || low.contains("chrome.google.com/webstore")
        || low.contains("microsoftedge.microsoft.com/addons")
}

fn percent_decode_str(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            ) {
                out.push(((hi << 4) | lo) as u8);
                i += 3;
                continue;
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn extract_aurora_install_request(url: &str) -> Option<String> {
    let trimmed = url.trim();
    let low = trimmed.to_ascii_lowercase();
    if !low.starts_with("https://aurora-install.local/")
        && !low.starts_with("http://aurora-install.local/")
        && !low.starts_with("aurora-install://")
    {
        return None;
    }
    let query = trimmed.split_once('?')?.1;
    let mut is_manage = false;
    let mut target = String::new();
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k.eq_ignore_ascii_case("manage") && (v == "1" || v.eq_ignore_ascii_case("true")) {
                is_manage = true;
            } else if k.eq_ignore_ascii_case("target") || k.eq_ignore_ascii_case("id") {
                target = percent_decode_str(v);
            }
        }
    }
    if is_manage {
        return Some(format!("manage:{}", target));
    }
    if target.trim().is_empty() {
        None
    } else {
        Some(target.trim().to_string())
    }
}

fn build_webstore_bridge_js(installed_ids: &[String]) -> String {
    let ids_json = serde_json::to_string(installed_ids).unwrap_or_else(|_| "[]".to_string());
    format!(
        r#"(function(){{
  var c = window.chrome = window.chrome || {{}};
  if (!c.webstorePrivate) {{
    c.webstorePrivate = {{
      getBrowserLogin: function(cb){{ if (typeof cb === 'function') cb({{}}); }},
      getStoreLogin: function(cb){{ if (typeof cb === 'function') cb(''); }},
      getWebGLStatus: function(cb){{ if (typeof cb === 'function') cb('webgl_allowed'); }},
      isPendingCustodianApproval: function(_id, cb){{ if (typeof cb === 'function') cb(false); }},
      getExtensionsStatus: function(cb){{ if (typeof cb === 'function') cb({{}}); }},
      beginInstallWithManifest3: function(_d, cb){{ if (typeof cb === 'function') cb(''); }},
      completeInstall: function(_id, cb){{ if (typeof cb === 'function') cb(); }},
      install: function(_id, cb){{ if (typeof cb === 'function') cb(''); }}
    }};
  }}
  function setIds(ids){{
    var map = {{}};
    if (Array.isArray(ids)) {{
      ids.forEach(function(id){{ if (id) map[String(id).toLowerCase()] = true; }});
    }}
    window.__auroraInstalledExtIds = map;
  }}
  setIds({ids_json});

  function extractExtId(str){{
    if (!str) return '';
    var m = String(str).toLowerCase().match(/(?:^|\/|=|id%3d)([a-p]{{32}})(?:$|\/|\?|#|&)/);
    return m ? m[1] : '';
  }}

  function resolveButtonExtId(btn){{
    if (!btn) return '';
    var explicit = btn.getAttribute('data-aurora-ws-id');
    if (explicit && /^[a-p]{{32}}$/.test(explicit)) return explicit;
    var link = btn.closest ? btn.closest('a[href*="/detail/"]') : null;
    if (link && link.href) {{
      var fromLink = extractExtId(link.href);
      if (fromLink) return fromLink;
    }}
    var card = btn.closest ? btn.closest('[data-item-id], c-wiz, section, article, div') : null;
    if (card) {{
      var itemId = card.getAttribute && card.getAttribute('data-item-id');
      if (itemId && /^[a-p]{{32}}$/i.test(itemId)) return itemId.toLowerCase();
      var anchor = card.querySelector ? card.querySelector('a[href*="/detail/"]') : null;
      if (anchor && anchor.href) {{
        var fromAnchor = extractExtId(anchor.href);
        if (fromAnchor) return fromAnchor;
      }}
    }}
    return extractExtId(window.location.href);
  }}

  function setButtonLabel(btn, nextLabel){{
    if (!btn) return;
    var spans = btn.querySelectorAll('span');
    for (var i = 0; i < spans.length; i++) {{
      var s = spans[i];
      if (s.children.length === 0 && (s.textContent || '').trim().length > 0) {{
        s.textContent = nextLabel;
        return;
      }}
    }}
    var walker = document.createTreeWalker(btn, NodeFilter.SHOW_TEXT, null);
    var node;
    while ((node = walker.nextNode())) {{
      if (node.nodeValue && node.nodeValue.trim().length > 0) {{
        node.nodeValue = nextLabel;
        return;
      }}
    }}
    btn.textContent = nextLabel;
  }}

  function normalizeText(el){{
    return (el && el.textContent ? el.textContent : '').replace(/\s+/g, ' ').trim().toLowerCase();
  }}

  function isInstallActionLabel(txt){{
    return txt === 'add to chrome'
      || txt === 'add to chromium'
      || txt === 'add to edge'
      || txt === 'add extension'
      || txt === 'get'
      || txt === 'add to aurora'
      || txt === 'installing...'
      || txt === 'installed in aurora ✓';
  }}

  function refreshButtons(){{
    var map = window.__auroraInstalledExtIds || {{}};
    var candidates = document.querySelectorAll('button, [role="button"]');
    for (var i = 0; i < candidates.length; i++) {{
      var btn = candidates[i];
      var txt = normalizeText(btn);
      var tracked = btn.hasAttribute('data-aurora-ws-id');
      if (!tracked && !isInstallActionLabel(txt)) continue;
      var extId = resolveButtonExtId(btn);
      if (!extId) continue;
      btn.setAttribute('data-aurora-ws-id', extId);
      btn.disabled = false;
      btn.removeAttribute('disabled');
      btn.setAttribute('aria-disabled', 'false');
      btn.style.pointerEvents = 'auto';
      btn.style.opacity = '1';
      btn.style.cursor = 'pointer';
      if (map[extId]) {{
        btn.setAttribute('data-aurora-ws-state', 'installed');
        if (txt !== 'installed in aurora ✓') {{
          setButtonLabel(btn, 'Installed in Aurora ✓');
        }}
      }} else if (btn.getAttribute('data-aurora-ws-state') !== 'installing') {{
        btn.setAttribute('data-aurora-ws-state', 'ready');
        if (txt !== 'add to aurora') {{
          setButtonLabel(btn, 'Add to Aurora');
        }}
      }}
    }}
  }}

  window.__auroraRefreshWebstoreButtons = function(ids){{
    if (Array.isArray(ids)) setIds(ids);
    var tracked = document.querySelectorAll('[data-aurora-ws-id]');
    for (var i = 0; i < tracked.length; i++) {{
      if (tracked[i].getAttribute('data-aurora-ws-state') === 'installing') {{
        tracked[i].setAttribute('data-aurora-ws-state', 'ready');
      }}
    }}
    refreshButtons();
  }};

  if (!window.__auroraWsBridgeReady) {{
    window.__auroraWsBridgeReady = true;
    document.addEventListener('click', function(e){{
      var target = e.target;
      var btn = target && target.closest ? target.closest('[data-aurora-ws-id], button, [role="button"]') : null;
      if (!btn) return;
      var txt = normalizeText(btn);
      var tracked = btn.hasAttribute('data-aurora-ws-id');
      if (!tracked && !isInstallActionLabel(txt)) return;
      var extId = resolveButtonExtId(btn);
      if (!extId) return;
      e.preventDefault();
      e.stopPropagation();
      e.stopImmediatePropagation();
      var map = window.__auroraInstalledExtIds || {{}};
      if (map[extId] || btn.getAttribute('data-aurora-ws-state') === 'installed') {{
        window.open('https://aurora-install.local/?manage=1&target=' + encodeURIComponent(extId), '_blank');
        return;
      }}
      btn.setAttribute('data-aurora-ws-id', extId);
      btn.setAttribute('data-aurora-ws-state', 'installing');
      setButtonLabel(btn, 'Installing...');
      var targetHref = window.location.href;
      if (extractExtId(targetHref) !== extId) {{
        var isEdge = window.location.hostname.indexOf('microsoftedge.microsoft.com') !== -1;
        targetHref = isEdge
          ? ('https://microsoftedge.microsoft.com/addons/detail/' + extId)
          : ('https://chromewebstore.google.com/detail/' + extId);
      }}
      window.open('https://aurora-install.local/?target=' + encodeURIComponent(targetHref), '_blank');
    }}, true);

    var timer = null;
    var schedule = function(){{
      if (timer) return;
      timer = setTimeout(function(){{ timer = null; refreshButtons(); }}, 120);
    }};
    if (document.documentElement) {{
      var mo = new MutationObserver(schedule);
      mo.observe(document.documentElement, {{ childList: true, subtree: true }});
    }}
    window.addEventListener('popstate', schedule);
  }}
  refreshButtons();
}})();"#,
        ids_json = ids_json
    )
}

#[repr(C)]
struct AuroraDisplayHandler {
    raw: CefDisplayHandler,
    ref_count: AtomicUsize,
}

impl AuroraDisplayHandler {
    fn new_raw() -> *mut Self {
        Box::into_raw(Box::new(Self {
            raw: CefDisplayHandler {
                base: CefBaseRefCounted {
                    size: std::mem::size_of::<CefDisplayHandler>(),
                    add_ref: Some(dh_add_ref),
                    release: Some(dh_release),
                    has_one_ref: Some(dh_has_one_ref),
                    has_at_least_one_ref: Some(dh_has_at_least_one_ref),
                },
                on_address_change: Some(dh_on_address_change),
                on_title_change: Some(dh_on_title_change),
                on_favicon_urlchange: Some(dh_on_favicon_urlchange),
                on_fullscreen_mode_change: Some(dh_on_fullscreen_mode_change),
                on_tooltip: Some(dh_on_tooltip),
                on_status_message: Some(dh_on_status_message),
                on_console_message: Some(dh_on_console_message),
                on_auto_resize: std::ptr::null(),
                on_loading_progress_change: Some(dh_on_loading_progress_change),
                on_cursor_change: std::ptr::null(),
                on_media_access_change: std::ptr::null(),
            },
            ref_count: AtomicUsize::new(1),
        }))
    }
}

unsafe extern "system" fn dh_add_ref(base: *mut CefBaseRefCounted) {
    if base.is_null() {
        return;
    }
    let this = &*(base as *const AuroraDisplayHandler);
    this.ref_count.fetch_add(1, Ordering::Relaxed);
}

unsafe extern "system" fn dh_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut AuroraDisplayHandler;
    if (*this).ref_count.fetch_sub(1, Ordering::Release) == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this));
        return 1;
    }
    0
}

unsafe extern "system" fn dh_has_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const AuroraDisplayHandler);
    if this.ref_count.load(Ordering::Acquire) == 1 { 1 } else { 0 }
}

unsafe extern "system" fn dh_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const AuroraDisplayHandler);
    if this.ref_count.load(Ordering::Acquire) > 0 { 1 } else { 0 }
}

unsafe extern "system" fn dh_on_address_change(
    _self: *mut CefDisplayHandler,
    browser: *mut CefBrowser,
    frame: *mut CefFrame,
    url: *const CefStringUtf16,
) {
    if browser.is_null() || frame.is_null() {
        return;
    }
    let is_main = (*frame).is_main.map(|f| f(frame) != 0).unwrap_or(false);
    if !is_main {
        return;
    }
    let new_url = cef_string_to_rust(url);
    if new_url.starts_with("data:text/html") && new_url.contains("aurora-error") {
        return;
    }
    let can_back = (*browser).can_go_back.map(|f| f(browser) != 0).unwrap_or(false);
    let can_fwd = (*browser)
        .can_go_forward
        .map(|f| f(browser) != 0)
        .unwrap_or(false);
    let bptr = browser as usize;
    let bid = cef_browser_id(browser);
    let mut is_popup = false;
    let mut popup_title_update: Option<(isize, String)> = None;
    if let Ok(mut shared) = shared_state().lock() {
        if let Some(pptr) = lookup_popup_ptr(&shared, bid, bptr) {
            if let Some(popup) = shared.popup_browsers.get_mut(&pptr) {
                is_popup = true;
                let origin = extract_origin_label(&new_url);
                if !origin.is_empty() {
                    popup.origin = origin;
                }
                if popup.hwnd != 0 {
                    popup_title_update = Some((
                        popup.hwnd,
                        format_popup_window_title(&popup.title, &popup.origin),
                    ));
                }
            }
        } else if let Some(tab_id) = lookup_tab_id(&shared, bid, bptr) {
            if !new_url.is_empty() {
                shared.error_tab_urls.remove(&tab_id);
            }
            if let Some(entry) = shared.tabs.get_mut(&tab_id) {
                if !new_url.is_empty() {
                    entry.url = Some(new_url);
                }
                entry.can_go_back = can_back;
                entry.can_go_forward = can_fwd;
            }
        }
    }
    if let Some((hwnd, full_title)) = popup_title_update {
        set_win32_window_title(hwnd, &full_title);
    } else if !is_popup {
        sync_browser_nav_history_on_ui(browser);
    }
}

unsafe extern "system" fn dh_on_title_change(
    _self: *mut CefDisplayHandler,
    browser: *mut CefBrowser,
    title: *const CefStringUtf16,
) {
    if browser.is_null() {
        return;
    }
    let new_title = cef_string_to_rust(title);
    if new_title.is_empty() {
        return;
    }
    let bptr = browser as usize;
    let bid = cef_browser_id(browser);
    let mut popup_title_update: Option<(isize, String)> = None;
    if let Ok(mut shared) = shared_state().lock() {
        if let Some(pptr) = lookup_popup_ptr(&shared, bid, bptr) {
            if let Some(popup) = shared.popup_browsers.get_mut(&pptr) {
                popup.title = new_title;
                if popup.hwnd != 0 {
                    popup_title_update = Some((
                        popup.hwnd,
                        format_popup_window_title(&popup.title, &popup.origin),
                    ));
                }
            }
        } else if let Some(tab_id) = lookup_tab_id(&shared, bid, bptr) {
            if let Some(entry) = shared.tabs.get_mut(&tab_id) {
                entry.title = Some(new_title);
            }
        }
    }
    if let Some((hwnd, full_title)) = popup_title_update {
        set_win32_window_title(hwnd, &full_title);
    }
}

unsafe extern "system" fn dh_on_favicon_urlchange(
    _self: *mut CefDisplayHandler,
    browser: *mut CefBrowser,
    icon_urls: *mut c_void,
) {
    if browser.is_null() || icon_urls.is_null() {
        return;
    }
    let urls = extract_cef_string_list(icon_urls);
    if urls.is_empty() {
        return;
    }
    let chosen = urls
        .iter()
        .find(|u| {
            let low = u.to_ascii_lowercase();
            low.ends_with(".png") || low.ends_with(".ico") || low.contains(".png?") || low.contains(".ico?")
        })
        .or_else(|| {
            urls.iter()
                .find(|u| !u.to_ascii_lowercase().contains(".svg"))
        })
        .or_else(|| urls.first())
        .cloned();
    let Some(fav_url) = chosen else {
        return;
    };
    let bptr = browser as usize;
    let bid = cef_browser_id(browser);
    if let Ok(mut shared) = shared_state().lock() {
        if let Some(tab_id) = lookup_tab_id(&shared, bid, bptr) {
            if let Some(entry) = shared.tabs.get_mut(&tab_id) {
                entry.favicon_url = Some(fav_url);
            }
        }
    }
}

unsafe extern "system" fn dh_on_fullscreen_mode_change(
    _self: *mut CefDisplayHandler,
    browser: *mut CefBrowser,
    fullscreen: c_int,
) {
    if browser.is_null() {
        return;
    }
    let bptr = browser as usize;
    let bid = cef_browser_id(browser);
    let enter = fullscreen != 0;
    let mut popup_fs_target: Option<(isize, Option<(i32, i32, i32, i32, i32)>)> = None;
    let mut popup_to_update = false;
    if let Ok(mut shared) = shared_state().lock() {
        if let Some(pptr) = lookup_popup_ptr(&shared, bid, bptr) {
            if let Some(popup) = shared.popup_browsers.get_mut(&pptr) {
                if popup.hwnd != 0 {
                    popup_fs_target = Some((popup.hwnd, popup.saved_fs));
                    popup_to_update = true;
                }
            }
        } else if let Some(tab_id) = lookup_tab_id(&shared, bid, bptr) {
            if tab_id != "__ext_popup__" {
                shared.pending_fullscreen_events.push_back((tab_id, enter));
            }
        }
    }
    if popup_to_update {
        if let Some((hwnd, mut saved)) = popup_fs_target {
            set_popup_win32_fullscreen(hwnd, enter, &mut saved);
            if let Ok(mut shared) = shared_state().lock() {
                if let Some(pptr) = lookup_popup_ptr(&shared, bid, bptr) {
                    if let Some(popup) = shared.popup_browsers.get_mut(&pptr) {
                        popup.saved_fs = saved;
                    }
                }
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn current_cursor_client_pos(parent_hwnd: isize) -> Option<(i32, i32)> {
    if parent_hwnd == 0 {
        return None;
    }
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut pt) != 0
            && ScreenToClient(parent_hwnd as windows_sys::Win32::Foundation::HWND, &mut pt) != 0
        {
            return Some((pt.x, pt.y));
        }
    }
    None
}

#[cfg(not(target_os = "windows"))]
fn current_cursor_client_pos(_parent_hwnd: isize) -> Option<(i32, i32)> {
    None
}

fn normalize_tooltip_text(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut out: String = trimmed.chars().take(320).collect();
    if trimmed.chars().count() > 320 {
        out.push_str("...");
    }
    out
}

unsafe extern "system" fn dh_on_tooltip(
    _self: *mut CefDisplayHandler,
    browser: *mut CefBrowser,
    text: *mut CefStringUtf16,
) -> c_int {
    if browser.is_null() {
        return 0;
    }
    let bptr = browser as usize;
    let bid = cef_browser_id(browser);
    let tip = normalize_tooltip_text(&cef_string_to_rust(text as *const CefStringUtf16));
    if let Ok(mut shared) = shared_state().lock() {
        if is_popup_browser(&shared, bid, bptr) {
            return 0;
        }
        let Some(tab_id) = lookup_tab_id(&shared, bid, bptr) else {
            return 0;
        };
        if tab_id == "__ext_popup__" {
            return 0;
        }
        if tip.is_empty() {
            shared.active_tooltips.remove(&tab_id);
            return 1;
        }
        if let Some((cx, cy)) = current_cursor_client_pos(shared.parent_hwnd) {
            shared.active_tooltips.insert(tab_id, (tip, cx, cy));
            return 1;
        }
    }
    0
}

unsafe extern "system" fn dh_on_status_message(
    _self: *mut CefDisplayHandler,
    browser: *mut CefBrowser,
    value: *const CefStringUtf16,
) {
    if browser.is_null() {
        return;
    }
    let bptr = browser as usize;
    let bid = cef_browser_id(browser);
    let msg = cef_string_to_rust(value).trim().to_string();
    if let Ok(mut shared) = shared_state().lock() {
        if is_popup_browser(&shared, bid, bptr) {
            return;
        }
        let Some(tab_id) = lookup_tab_id(&shared, bid, bptr) else {
            return;
        };
        if tab_id == "__ext_popup__" {
            return;
        }
        if msg.is_empty() {
            shared.status_messages.remove(&tab_id);
        } else {
            shared.status_messages.insert(tab_id, msg);
        }
    }
}

unsafe extern "system" fn dh_on_console_message(
    _self: *mut CefDisplayHandler,
    browser: *mut CefBrowser,
    _level: c_int,
    message: *const CefStringUtf16,
    _source: *const CefStringUtf16,
    _line: c_int,
) -> c_int {
    if browser.is_null() || message.is_null() {
        return 0;
    }
    let msg = cef_string_to_rust(message);
    let link_prefix = ctx_link_bridge_prefix();
    if let Some(json_str) = msg.strip_prefix(link_prefix) {
        if json_str.len() <= 8192 {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(json_str) {
                let text = val
                    .get("text")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let link_url = val
                    .get("url")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if !text.is_empty() && text.len() <= 2048 && !link_url.is_empty() {
                    let bptr = browser as usize;
                    let bid = cef_browser_id(browser);
                    if let Ok(mut shared) = shared_state().lock() {
                        if let Some(tab_id) = lookup_tab_id(&shared, bid, bptr) {
                            shared.pending_ctx_link_texts.push((tab_id, link_url, text));
                            if shared.pending_ctx_link_texts.len() > 8 {
                                shared.pending_ctx_link_texts.remove(0);
                            }
                        }
                    }
                }
            }
        }
        return 1;
    }
    let media_prefix = media_bridge_prefix();
    if let Some(json_str) = msg.strip_prefix(media_prefix) {
        if json_str.len() <= 512 {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(json_str) {
                let has_media = val.get("h").and_then(|v| v.as_bool()).unwrap_or(false);
                let is_playing = val.get("p").and_then(|v| v.as_bool()).unwrap_or(false);
                let is_pip = val.get("pip").and_then(|v| v.as_bool()).unwrap_or(false);
                let bptr = browser as usize;
                let bid = cef_browser_id(browser);
                if let Ok(mut shared) = shared_state().lock() {
                    if let Some(tab_id) = lookup_tab_id(&shared, bid, bptr) {
                        shared
                            .pending_media_events
                            .push((tab_id, has_media, is_playing, is_pip));
                        if shared.pending_media_events.len() > 32 {
                            shared.pending_media_events.remove(0);
                        }
                    }
                }
            }
        }
        return 1;
    }
    let site_info_prefix = site_info_bridge_prefix();
    if let Some(json_str) = msg.strip_prefix(site_info_prefix) {
        if json_str.len() <= 65536 {
            if let Ok(mut parsed) = serde_json::from_str::<SiteDetailsRaw>(json_str) {
                let bptr = browser as usize;
                let bid = cef_browser_id(browser);
                // Trust CEF's live main-frame URL instead of any JS-reported URL
                let live_url = if let Some(get_main) = (*browser).get_main_frame {
                    let frame = get_main(browser);
                    if frame.is_null() {
                        String::new()
                    } else {
                        let u = (*frame)
                            .get_url
                            .map(|f| consume_cef_userfree_string(f(frame)))
                            .unwrap_or_default();
                        if let Some(rel) = (*frame).base.release {
                            rel(&mut (*frame).base);
                        }
                        u
                    }
                } else {
                    String::new()
                };
                if let Ok(mut shared) = shared_state().lock() {
                    if let Some(tab_id) = lookup_tab_id(&shared, bid, bptr) {
                        parsed.tab_id = tab_id;
                        parsed.page_url = live_url;
                        if parsed.items.len() > MAX_MEDIA_ITEMS {
                            parsed.items.truncate(MAX_MEDIA_ITEMS);
                        }
                        shared.pending_site_details.push(parsed);
                        if shared.pending_site_details.len() > 8 {
                            shared.pending_site_details.remove(0);
                        }
                    }
                }
            }
        }
        return 1;
    }
    let prefix = pm_bridge_prefix();
    let Some(json_str) = msg.strip_prefix(prefix) else {
        return 0;
    };
    // Always suppress internal bridge messages from DevTools console
    if json_str.len() > 8192 {
        return 1;
    }
    let Ok(val) = serde_json::from_str::<serde_json::Value>(json_str) else {
        return 1;
    };
    if val.get("type").and_then(|v| v.as_str()) != Some("submit") {
        return 1;
    }
    let username = val
        .get("username")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let password = val
        .get("password")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if password.is_empty() || password.len() > 512 || username.len() > 256 {
        return 1;
    }

    // Trust the live main-frame URL from CEF rather than any JS-reported origin string
    let frame_url = if let Some(get_main) = (*browser).get_main_frame {
        let frame = get_main(browser);
        if frame.is_null() {
            String::new()
        } else {
            let u = (*frame)
                .get_url
                .map(|f| consume_cef_userfree_string(f(frame)))
                .unwrap_or_default();
            if let Some(rel) = (*frame).base.release {
                rel(&mut (*frame).base);
            }
            u
        }
    } else {
        String::new()
    };
    let Some(origin) = normalize_origin(&frame_url) else {
        return 1;
    };

    let bptr = browser as usize;
    let bid = cef_browser_id(browser);
    if let Ok(mut shared) = shared_state().lock() {
        if is_popup_browser(&shared, bid, bptr) {
            return 1;
        }
        let Some(tab_id) = lookup_tab_id(&shared, bid, bptr) else {
            return 1;
        };
        if tab_id == "__ext_popup__"
            || tab_id == "__ext_side_panel__"
            || tab_id == "__ext_bg__"
            || shared.incognito_tab_ids.contains(&tab_id)
        {
            return 1;
        }
        if shared.pending_login_captures.len() < 16 {
            shared.pending_login_captures.push(RawLoginCapture {
                tab_id,
                origin,
                username,
                password,
            });
        }
    }
    1
}

fn build_autofill_script(
    creds: &[AutofillMatch],
    prefix: &str,
    force_fill: bool,
    auto_fill_enabled: bool,
    offer_save_enabled: bool,
) -> String {
    let creds_json = serde_json::to_string(creds).unwrap_or_else(|_| "[]".to_string());
    let prefix_json = serde_json::to_string(prefix).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        r#"(function(){{
  var CREDS = {creds_json};
  var PREFIX = {prefix_json};
  var FORCE = {force};
  var AUTOFILL = {autofill};
  var CAPTURE = {capture};

  function isVisible(el) {{
    if (!el || el.disabled || el.readOnly) return false;
    var t = (el.type || '').toLowerCase();
    if (t === 'hidden' || t === 'submit' || t === 'button' || t === 'checkbox' || t === 'radio' || t === 'file') return false;
    if (el.getAttribute('aria-hidden') === 'true') return false;
    var st = window.getComputedStyle ? window.getComputedStyle(el) : null;
    if (st && (st.display === 'none' || st.visibility === 'hidden' || parseFloat(st.opacity || '1') === 0)) return false;
    var r = el.getBoundingClientRect ? el.getBoundingClientRect() : {{ width: 1, height: 1 }};
    return r.width > 4 && r.height > 4;
  }}

  function setNativeValue(el, val) {{
    if (!el) return false;
    try {{
      var proto = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value');
      if (proto && proto.set) {{
        proto.set.call(el, val);
      }} else {{
        el.value = val;
      }}
      el.dispatchEvent(new Event('input', {{ bubbles: true, cancelable: true }}));
      el.dispatchEvent(new Event('change', {{ bubbles: true, cancelable: true }}));
      el.dispatchEvent(new Event('blur', {{ bubbles: true, cancelable: true }}));
      el.setAttribute('data-aurora-filled', '1');
      return true;
    }} catch (_e) {{
      return false;
    }}
  }}

  function attrHint(el) {{
    return [
      el.getAttribute('autocomplete') || '',
      el.name || '',
      el.id || '',
      el.placeholder || '',
      el.getAttribute('aria-label') || ''
    ].join(' ').toLowerCase();
  }}

  function isCreditCardOrNoise(el) {{
    var ac = (el.getAttribute('autocomplete') || '').toLowerCase();
    if (ac.indexOf('cc-') === 0) return true;
    if ((el.type || '').toLowerCase() === 'search') return true;
    var h = attrHint(el);
    if (/\b(search|query|coupon|promo|captcha)\b/.test(h)) return true;
    return false;
  }}

  function queryAllDeep(root, selector) {{
    var results = [];
    var scope = root || document;
    try {{
      var found = scope.querySelectorAll(selector);
      for (var i = 0; i < found.length; i++) results.push(found[i]);
    }} catch (_e) {{}}
    // Shallow traversal into open Shadow DOM hosts (depth-capped to avoid runaway walks)
    try {{
      var stack = [scope];
      var visited = 0;
      while (stack.length > 0 && visited < 4000) {{
        var cur = stack.pop();
        var nodes = cur.querySelectorAll ? cur.querySelectorAll('*') : [];
        for (var j = 0; j < nodes.length && visited < 4000; j++) {{
          visited++;
          var sr = nodes[j].shadowRoot;
          if (sr) {{
            try {{
              var inner = sr.querySelectorAll(selector);
              for (var k = 0; k < inner.length; k++) results.push(inner[k]);
            }} catch (_e) {{}}
            stack.push(sr);
          }}
        }}
      }}
    }} catch (_e) {{}}
    return results;
  }}

  function isPasswordField(el) {{
    if (!el || el.tagName !== 'INPUT') return false;
    var t = (el.type || '').toLowerCase();
    var ac = (el.getAttribute('autocomplete') || '').toLowerCase();
    return t === 'password' || ac === 'current-password' || ac === 'new-password';
  }}

  function findPasswordInputs(root, includeHidden) {{
    var all = queryAllDeep(root || document, 'input[type="password"], input[autocomplete="current-password"], input[autocomplete="new-password"]');
    var out = [];
    var seen = [];
    for (var i = 0; i < all.length; i++) {{
      var el = all[i];
      if (seen.indexOf(el) !== -1) continue;
      seen.push(el);
      if ((includeHidden || isVisible(el)) && !isCreditCardOrNoise(el)) out.push(el);
    }}
    return out;
  }}

  function scoreUsernameCandidate(el) {{
    if (!isVisible(el) || isCreditCardOrNoise(el)) return -999;
    var t = (el.type || 'text').toLowerCase();
    if (t === 'password') return -999;
    if (t !== 'text' && t !== 'email' && t !== 'tel' && t !== 'number' && t !== '') return -999;
    var ac = (el.getAttribute('autocomplete') || '').toLowerCase();
    var h = attrHint(el);
    if (ac.indexOf('one-time-code') !== -1) return -999;
    var score = 0;
    if (ac === 'username' || ac.indexOf('username') !== -1) score += 120;
    if (ac === 'email' || ac.indexOf('email') !== -1) score += 100;
    if (t === 'email') score += 70;
    if (/\b(email|e-mail|user|username|login|signin|account|identifier|phone|mobile)\b/.test(h)) score += 50;
    if (/\b(totp|otp|2fa|mfa|code|pin)\b/.test(h)) score -= 80;
    if (/\b(first|last|fname|lname|city|zip|postal|address)\b/.test(h)) score -= 70;
    return score;
  }}

  function findUsernameForPassword(pwEl) {{
    var scope = (pwEl && pwEl.form) || document;
    var inputs = scope.querySelectorAll('input');
    var best = null;
    var bestScore = -1;
    var pwPos = -1;
    for (var i = 0; i < inputs.length; i++) {{
      if (inputs[i] === pwEl) {{ pwPos = i; break; }}
    }}
    for (var j = 0; j < inputs.length; j++) {{
      if (pwPos !== -1 && j > pwPos) continue;
      var sc = scoreUsernameCandidate(inputs[j]);
      if (sc > bestScore) {{
        bestScore = sc;
        best = inputs[j];
      }}
    }}
    if (!best && scope !== document) {{
      return findUsernameForPassword(null);
    }}
    return bestScore >= 0 ? best : null;
  }}

  function findStandaloneUsername() {{
    var inputs = document.querySelectorAll('input');
    var best = null;
    var bestScore = 30;
    for (var i = 0; i < inputs.length; i++) {{
      var sc = scoreUsernameCandidate(inputs[i]);
      if (sc > bestScore) {{ bestScore = sc; best = inputs[i]; }}
    }}
    return best;
  }}

  function findTotpInput() {{
    var inputs = document.querySelectorAll('input');
    for (var i = 0; i < inputs.length; i++) {{
      var el = inputs[i];
      if (!isVisible(el)) continue;
      var ac = (el.getAttribute('autocomplete') || '').toLowerCase();
      var h = attrHint(el);
      if (ac.indexOf('one-time-code') !== -1 || /\b(totp|otp|2fa|mfa|auth.*code|verification.*code)\b/.test(h)) {{
        return el;
      }}
    }}
    return null;
  }}

  function tryFill(forceNow) {{
    if (!CREDS || CREDS.length === 0) return false;
    if (!AUTOFILL && !forceNow) return false;
    var cred = CREDS[0];
    var pws = findPasswordInputs(document);
    var filledAny = false;
    if (pws.length > 0) {{
      var pw = pws[0];
      var ac = (pw.getAttribute('autocomplete') || '').toLowerCase();
      if (!forceNow && ac === 'new-password') return false;
      var u = findUsernameForPassword(pw);
      if (u && cred.username && (forceNow || (!u.value && !u.getAttribute('data-aurora-filled')))) {{
        filledAny = setNativeValue(u, cred.username) || filledAny;
      }}
      if (cred.password && (forceNow || (!pw.value && !pw.getAttribute('data-aurora-filled')))) {{
        filledAny = setNativeValue(pw, cred.password) || filledAny;
      }}
    }} else if (forceNow) {{
      var standalone = findStandaloneUsername();
      if (standalone && cred.username) {{
        filledAny = setNativeValue(standalone, cred.username) || filledAny;
      }}
    }}
    if (cred.totp) {{
      var otp = findTotpInput();
      if (otp && (forceNow || !otp.value)) {{
        filledAny = setNativeValue(otp, cred.totp) || filledAny;
      }}
    }}
    return filledAny;
  }}

  if (FORCE) {{
    tryFill(true);
  }} else if (AUTOFILL && CREDS.length > 0) {{
    tryFill(false);
    setTimeout(function(){{ tryFill(false); }}, 350);
    setTimeout(function(){{ tryFill(false); }}, 1100);
    if (!window.__auroraPmObserver && window.MutationObserver && document.documentElement) {{
      var obsTimer = null;
      var mo = new MutationObserver(function(){{
        if (obsTimer) return;
        obsTimer = setTimeout(function(){{
          obsTimer = null;
          tryFill(false);
        }}, 180);
      }});
      mo.observe(document.documentElement, {{ childList: true, subtree: true }});
      window.__auroraPmObserver = mo;
      setTimeout(function(){{ try {{ mo.disconnect(); }} catch(_e){{}} window.__auroraPmObserver = null; }}, 15000);
    }}
  }}

  if (CAPTURE && !window.__auroraPmCaptureReady) {{
    window.__auroraPmCaptureReady = true;
    var origDebug = (typeof console !== 'undefined' && typeof console.debug === 'function')
      ? console.debug.bind(console)
      : null;
    var USER_STORE_KEY = '__aurora_pm_last_user';
    var USER_TTL_MS = 5 * 60 * 1000;
    var lastUser = '';
    var lastPassword = '';
    var lastPasswordEl = null;
    var lastSentKey = '';
    var lastSentAt = 0;

    try {{
      var stored = sessionStorage.getItem(USER_STORE_KEY);
      if (stored) {{
        var parsed = JSON.parse(stored);
        if (parsed && parsed.u && (Date.now() - (parsed.t || 0)) < USER_TTL_MS) {{
          lastUser = String(parsed.u);
        }} else {{
          sessionStorage.removeItem(USER_STORE_KEY);
        }}
      }}
    }} catch (_e) {{}}

    function persistUser(u) {{
      lastUser = u;
      try {{
        if (u) {{
          sessionStorage.setItem(USER_STORE_KEY, JSON.stringify({{ u: u, t: Date.now() }}));
        }} else {{
          sessionStorage.removeItem(USER_STORE_KEY);
        }}
      }} catch (_e) {{}}
    }}

    function deepEventTarget(e) {{
      try {{
        if (e && typeof e.composedPath === 'function') {{
          var p = e.composedPath();
          if (p && p.length > 0) return p[0];
        }}
      }} catch (_e) {{}}
      return e ? e.target : null;
    }}

    function rememberField(el, isTrustedEvent) {{
      if (!el || el.tagName !== 'INPUT') return;
      if (isPasswordField(el)) {{
        if (el.value && el.value.length > 0 && el.value.length <= 512) {{
          if (isTrustedEvent || el.getAttribute('data-aurora-filled') !== '1') {{
            lastPassword = el.value;
            lastPasswordEl = el;
          }}
        }}
        return;
      }}
      if (scoreUsernameCandidate(el) >= 20 && el.value && el.value.trim().length > 0 && el.value.trim().length <= 200) {{
        persistUser(el.value.trim());
      }}
    }}

    document.addEventListener('input', function(e){{ rememberField(deepEventTarget(e), e.isTrusted !== false); }}, true);
    document.addEventListener('change', function(e){{ rememberField(deepEventTarget(e), e.isTrusted !== false); }}, true);
    document.addEventListener('blur', function(e){{ rememberField(deepEventTarget(e), e.isTrusted !== false); }}, true);

    function sendBridge(user, pw) {{
      if (!pw || pw.length > 512) return;
      var cleanUser = (user || '').trim();
      var key = cleanUser + '\n' + pw;
      var now = Date.now();
      if (key === lastSentKey && now - lastSentAt < 2500) return;
      lastSentKey = key;
      lastSentAt = now;
      lastPassword = '';
      lastPasswordEl = null;
      try {{ sessionStorage.removeItem(USER_STORE_KEY); }} catch (_e) {{}}
      var payload = PREFIX + JSON.stringify({{ type: 'submit', username: cleanUser, password: pw }});
      try {{
        if (origDebug) {{
          origDebug(payload);
        }} else if (typeof console !== 'undefined' && typeof console.debug === 'function') {{
          console.debug(payload);
        }}
      }} catch (_e) {{}}
    }}

    function emitCapture(pwEl) {{
      var livePw = (pwEl && pwEl.value) ? pwEl.value : lastPassword;
      if (!livePw) return;
      var refEl = (pwEl && pwEl.tagName === 'INPUT') ? pwEl : lastPasswordEl;
      var uEl = null;
      try {{
        if (refEl) uEl = findUsernameForPassword(refEl);
      }} catch (_e) {{}}
      var user = (uEl && uEl.value ? uEl.value.trim() : '') || lastUser;
      sendBridge(user, livePw);
    }}

    function emitFromScope(scope) {{
      var pws = findPasswordInputs(scope || document, false);
      if (pws.length === 0) pws = findPasswordInputs(scope || document, true);
      var withVal = null;
      for (var i = 0; i < pws.length; i++) {{
        if (pws[i].value) {{ withVal = pws[i]; break; }}
      }}
      if (withVal) {{
        emitCapture(withVal);
      }} else if (lastPassword) {{
        emitCapture(lastPasswordEl);
      }}
    }}

    document.addEventListener('submit', function(e){{
      var form = deepEventTarget(e);
      emitFromScope(form && form.querySelectorAll ? form : document);
    }}, true);

    document.addEventListener('keydown', function(e){{
      if (e.key !== 'Enter') return;
      var target = deepEventTarget(e);
      if (!target || target.tagName !== 'INPUT') return;
      if (isPasswordField(target)) {{
        emitCapture(target);
      }} else if (lastPassword) {{
        emitCapture(lastPasswordEl);
      }} else {{
        emitFromScope(target.form || document);
      }}
    }}, true);

    document.addEventListener('click', function(e){{
      var target = deepEventTarget(e);
      var btn = target && target.closest ? target.closest('button, input[type="submit"], [role="button"]') : null;
      if (!btn) return;
      var txt = (btn.innerText || btn.value || btn.getAttribute('aria-label') || '').toLowerCase();
      var btnType = (btn.type || '').toLowerCase();
      if (btnType === 'submit' || /(sign\s*in|log\s*in|login|sign\s*up|signup|register|create\s*account|join|submit|continue|next|verify|confirm|done|save|enter)/.test(txt)) {{
        emitFromScope(btn.form || document);
      }}
    }}, true);

    window.addEventListener('pagehide', function(){{
      if (lastPassword) emitCapture(lastPasswordEl);
    }}, true);

    window.addEventListener('beforeunload', function(){{
      if (lastPassword) emitCapture(lastPasswordEl);
    }}, true);
  }}
}})();"#,
        creds_json = creds_json,
        prefix_json = prefix_json,
        force = if force_fill { "true" } else { "false" },
        autofill = if auto_fill_enabled { "true" } else { "false" },
        capture = if offer_save_enabled { "true" } else { "false" }
    )
}

unsafe extern "system" fn dh_on_loading_progress_change(
    _self: *mut CefDisplayHandler,
    browser: *mut CefBrowser,
    progress: f64,
) {
    if browser.is_null() {
        return;
    }
    let bptr = browser as usize;
    let bid = cef_browser_id(browser);
    let clamped = progress.clamp(0.0, 1.0) as f32;
    if let Ok(mut shared) = shared_state().lock() {
        if is_popup_browser(&shared, bid, bptr) {
            return;
        }
        if let Some(tab_id) = lookup_tab_id(&shared, bid, bptr) {
            if let Some(entry) = shared.tabs.get_mut(&tab_id) {
                entry.loading_progress = Some(clamped);
            }
        }
    }
}

#[repr(C)]
struct AuroraContextMenuHandler {
    raw: CefContextMenuHandler,
    ref_count: AtomicUsize,
}

impl AuroraContextMenuHandler {
    fn new_raw() -> *mut Self {
        Box::into_raw(Box::new(Self {
            raw: CefContextMenuHandler {
                base: CefBaseRefCounted {
                    size: std::mem::size_of::<CefContextMenuHandler>(),
                    add_ref: Some(cmh_add_ref),
                    release: Some(cmh_release),
                    has_one_ref: Some(cmh_has_one_ref),
                    has_at_least_one_ref: Some(cmh_has_at_least_one_ref),
                },
                on_before_context_menu: Some(cmh_on_before_context_menu),
                run_context_menu: Some(cmh_run_context_menu),
                on_context_menu_command: std::ptr::null(),
                on_context_menu_dismissed: std::ptr::null(),
                run_quick_menu: std::ptr::null(),
                on_quick_menu_command: std::ptr::null(),
                on_quick_menu_dismissed: std::ptr::null(),
            },
            ref_count: AtomicUsize::new(1),
        }))
    }
}

unsafe extern "system" fn cmh_add_ref(base: *mut CefBaseRefCounted) {
    if base.is_null() {
        return;
    }
    let this = &*(base as *const AuroraContextMenuHandler);
    this.ref_count.fetch_add(1, Ordering::Relaxed);
}

unsafe extern "system" fn cmh_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut AuroraContextMenuHandler;
    if (*this).ref_count.fetch_sub(1, Ordering::Release) == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this));
        return 1;
    }
    0
}

unsafe extern "system" fn cmh_has_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const AuroraContextMenuHandler);
    if this.ref_count.load(Ordering::Acquire) == 1 { 1 } else { 0 }
}

unsafe extern "system" fn cmh_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const AuroraContextMenuHandler);
    if this.ref_count.load(Ordering::Acquire) > 0 { 1 } else { 0 }
}

unsafe extern "system" fn cmh_on_before_context_menu(
    _self: *mut CefContextMenuHandler,
    browser: *mut CefBrowser,
    _frame: *mut CefFrame,
    _params: *mut CefContextMenuParams,
    _model: *mut CefMenuModel,
) {
    // IMPORTANT: Do NOT call `model->clear()` here!
    // In CEF/Chromium, an empty CefMenuModel (count == 0) causes CEF to short-circuit
    // and never call `run_context_menu`, which completely breaks custom page context menus.
    // Leaving the default model populated guarantees `cmh_run_context_menu` fires, where
    // we cancel the native Win32 menu via `callback->cancel()` and show Aurora's `page-menu`.
    let _ = browser;
}

unsafe extern "system" fn cmh_run_context_menu(
    _self: *mut CefContextMenuHandler,
    browser: *mut CefBrowser,
    frame: *mut CefFrame,
    params: *mut CefContextMenuParams,
    _model: *mut CefMenuModel,
    callback: *mut CefRunContextMenuCallback,
) -> c_int {
    if !browser.is_null() {
        let bptr = browser as usize;
        let bid = cef_browser_id(browser);
        let use_native_menu = shared_state()
            .lock()
            .map(|s| {
                if is_popup_browser(&s, bid, bptr) {
                    return true;
                }
                match lookup_tab_id(&s, bid, bptr) {
                    Some(tid) => tid == "__ext_popup__",
                    None => true,
                }
            })
            .unwrap_or(false);
        if use_native_menu {
            return 0;
        }
    }
    if !callback.is_null() {
        if let Some(cancel_fn) = (*callback).cancel {
            cancel_fn(callback);
        }
    }
    if browser.is_null() || params.is_null() {
        return 1;
    }

    let x = (*params).get_xcoord.map(|f| f(params)).unwrap_or(160);
    let y = (*params).get_ycoord.map(|f| f(params)).unwrap_or(120);
    let link_url = (*params)
        .get_unfiltered_link_url
        .map(|f| consume_cef_userfree_string(f(params)))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            (*params)
                .get_link_url
                .map(|f| consume_cef_userfree_string(f(params)))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_default();
    let src_url = (*params)
        .get_source_url
        .map(|f| consume_cef_userfree_string(f(params)))
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let page_url = (*params)
        .get_page_url
        .map(|f| consume_cef_userfree_string(f(params)))
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let selection_text = (*params)
        .get_selection_text
        .map(|f| consume_cef_userfree_string(f(params)))
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let title_text = (*params)
        .get_title_text
        .map(|f| consume_cef_userfree_string(f(params)))
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let edit_state_flags = (*params)
        .get_edit_state_flags
        .map(|f| f(params))
        .unwrap_or(0);
    let is_editable = (*params).is_editable.map(|f| f(params) != 0).unwrap_or(false);
    let has_img = (*params)
        .has_image_contents
        .map(|f| f(params) != 0)
        .unwrap_or(false);
    let media_type = (*params).get_media_type.map(|f| f(params)).unwrap_or(0);
    let is_image = has_img || media_type == 1;

    // CEF's `get_title_text` is often empty on normal `<a href>` links (it only exposes
    // `title="..."` attributes). Probe the actual clicked anchor text via our nonce-protected
    // console bridge so "Copy link text" works on every webpage link like Chrome/Edge.
    if !link_url.is_empty() && title_text.is_empty() && selection_text.is_empty() && !frame.is_null() {
        if let Some(exec_js) = (*frame).execute_java_script {
            if let (Ok(prefix_json), Ok(url_json)) = (
                serde_json::to_string(ctx_link_bridge_prefix()),
                serde_json::to_string(&link_url),
            ) {
                let js = format!(
                    "(function(){{try{{var target={url};var el=document.elementFromPoint({x},{y});var a=el&&el.closest?el.closest('a[href]'):null;if(!a){{var list=document.querySelectorAll('a[href]');for(var i=0;i<list.length;i++){{if(list[i].href===target){{a=list[i];break;}}}}}}var txt=a?((a.innerText||a.textContent||a.getAttribute('aria-label')||a.getAttribute('title')||'').replace(/\\s+/g,' ').trim()):'';if(txt){{console.info({prefix}+JSON.stringify({{url:target,text:txt.slice(0,2048)}}));}}}}catch(e){{}}}})();",
                    url = url_json,
                    x = x,
                    y = y,
                    prefix = prefix_json
                );
                let code_s = OwnedCefString::from_str(&js);
                let src_s = OwnedCefString::from_str("aurora://ctx-link-probe");
                exec_js(frame, &code_s.raw, &src_s.raw, 0);
            }
        }
    }

    let bptr = browser as usize;
    let bid = cef_browser_id(browser);
    if let Ok(mut shared) = shared_state().lock() {
        if let Some(tab_id) = lookup_tab_id(&shared, bid, bptr) {
            trace_log(&format!(
                "ctx_menu tab={} x={} y={} link={} img={} sel={} edit={} ef={:#x}",
                tab_id,
                x,
                y,
                !link_url.is_empty(),
                is_image,
                !selection_text.is_empty(),
                is_editable,
                edit_state_flags
            ));
            shared.last_context_menu = Some((tab_id.clone(), x, y));
            shared.pending_context_menus.push(PageContextMenuEvent {
                tab_id,
                x,
                y,
                link_url,
                src_url,
                page_url,
                selection_text,
                title_text,
                edit_state_flags,
                is_editable,
                is_image,
            });
        }
    }
    1
}

#[repr(C)]
struct AuroraFindHandler {
    raw: CefFindHandler,
    ref_count: AtomicUsize,
}

impl AuroraFindHandler {
    fn new_raw() -> *mut Self {
        Box::into_raw(Box::new(Self {
            raw: CefFindHandler {
                base: CefBaseRefCounted {
                    size: std::mem::size_of::<CefFindHandler>(),
                    add_ref: Some(fh_add_ref),
                    release: Some(fh_release),
                    has_one_ref: Some(fh_has_one_ref),
                    has_at_least_one_ref: Some(fh_has_at_least_one_ref),
                },
                on_find_result: Some(fh_on_find_result),
            },
            ref_count: AtomicUsize::new(1),
        }))
    }
}

unsafe extern "system" fn fh_add_ref(base: *mut CefBaseRefCounted) {
    if base.is_null() {
        return;
    }
    let this = &*(base as *const AuroraFindHandler);
    this.ref_count.fetch_add(1, Ordering::Relaxed);
}

unsafe extern "system" fn fh_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut AuroraFindHandler;
    if (*this).ref_count.fetch_sub(1, Ordering::Release) == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this));
        return 1;
    }
    0
}

unsafe extern "system" fn fh_has_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const AuroraFindHandler);
    if this.ref_count.load(Ordering::Acquire) == 1 { 1 } else { 0 }
}

unsafe extern "system" fn fh_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const AuroraFindHandler);
    if this.ref_count.load(Ordering::Acquire) > 0 { 1 } else { 0 }
}

unsafe extern "system" fn fh_on_find_result(
    _self: *mut CefFindHandler,
    browser: *mut CefBrowser,
    _identifier: c_int,
    count: c_int,
    _selection_rect: *const CefRect,
    active_match_ordinal: c_int,
    _final_update: c_int,
) {
    if browser.is_null() {
        return;
    }
    let bptr = browser as usize;
    let bid = cef_browser_id(browser);
    if let Ok(mut shared) = shared_state().lock() {
        if let Some(tab_id) = lookup_tab_id(&shared, bid, bptr) {
            shared
                .find_results
                .insert(tab_id, (count.max(0), active_match_ordinal.max(0)));
        }
    }
}

#[repr(C)]
struct AuroraDownloadHandler {
    raw: CefDownloadHandler,
    ref_count: AtomicUsize,
}

impl AuroraDownloadHandler {
    fn new_raw() -> *mut Self {
        Box::into_raw(Box::new(Self {
            raw: CefDownloadHandler {
                base: CefBaseRefCounted {
                    size: std::mem::size_of::<CefDownloadHandler>(),
                    add_ref: Some(dlh_add_ref),
                    release: Some(dlh_release),
                    has_one_ref: Some(dlh_has_one_ref),
                    has_at_least_one_ref: Some(dlh_has_at_least_one_ref),
                },
                can_download: Some(dlh_can_download),
                on_before_download: Some(dlh_on_before_download),
                on_download_updated: Some(dlh_on_download_updated),
            },
            ref_count: AtomicUsize::new(1),
        }))
    }
}

unsafe extern "system" fn dlh_add_ref(base: *mut CefBaseRefCounted) {
    if base.is_null() {
        return;
    }
    let this = &*(base as *const AuroraDownloadHandler);
    this.ref_count.fetch_add(1, Ordering::Relaxed);
}

unsafe extern "system" fn dlh_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut AuroraDownloadHandler;
    if (*this).ref_count.fetch_sub(1, Ordering::Release) == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this));
        return 1;
    }
    0
}

unsafe extern "system" fn dlh_has_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const AuroraDownloadHandler);
    if this.ref_count.load(Ordering::Acquire) == 1 { 1 } else { 0 }
}

unsafe extern "system" fn dlh_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const AuroraDownloadHandler);
    if this.ref_count.load(Ordering::Acquire) > 0 { 1 } else { 0 }
}

unsafe extern "system" fn dlh_can_download(
    _self: *mut CefDownloadHandler,
    _browser: *mut CefBrowser,
    _url: *const CefStringUtf16,
    _request_method: *const CefStringUtf16,
) -> c_int {
    1
}

unsafe extern "system" fn dlh_on_before_download(
    _self: *mut CefDownloadHandler,
    browser: *mut CefBrowser,
    download_item: *mut CefDownloadItem,
    suggested_name: *const CefStringUtf16,
    callback: *mut CefBeforeDownloadCallback,
) -> c_int {
    if callback.is_null() {
        return 0;
    }
    let suggested = cef_string_to_rust(suggested_name);
    let (cef_id, url, original_url, mime_type, total_bytes, received_bytes, percent, speed_bps) =
        if !download_item.is_null() {
            (
                (*download_item).get_id.map(|f| f(download_item)).unwrap_or(0),
                (*download_item)
                    .get_url
                    .map(|f| consume_cef_userfree_string(f(download_item)))
                    .unwrap_or_default(),
                (*download_item)
                    .get_original_url
                    .map(|f| consume_cef_userfree_string(f(download_item)))
                    .unwrap_or_default(),
                (*download_item)
                    .get_mime_type
                    .map(|f| consume_cef_userfree_string(f(download_item)))
                    .unwrap_or_default(),
                (*download_item)
                    .get_total_bytes
                    .map(|f| f(download_item))
                    .unwrap_or(-1),
                (*download_item)
                    .get_received_bytes
                    .map(|f| f(download_item))
                    .unwrap_or(0),
                (*download_item)
                    .get_percent_complete
                    .map(|f| f(download_item))
                    .unwrap_or(-1),
                (*download_item)
                    .get_current_speed
                    .map(|f| f(download_item))
                    .unwrap_or(0),
            )
        } else {
            (0, String::new(), String::new(), String::new(), -1, 0, -1, 0)
        };

    let is_crx_download = suggested.to_ascii_lowercase().ends_with(".crx")
        || mime_type.eq_ignore_ascii_case("application/x-chrome-extension")
        || url.to_ascii_lowercase().contains("/service/update2/crx")
        || original_url.to_ascii_lowercase().contains("/service/update2/crx");

    if is_crx_download {
        let temp_crx = std::env::temp_dir().join(format!(
            "aurora_dl_crx_{}_{}.crx",
            std::process::id(),
            cef_id
        ));
        let temp_str = temp_crx.to_string_lossy().to_string();
        if cef_id != 0 {
            if let Ok(mut shared) = shared_state().lock() {
                let src = if original_url.is_empty() { url } else { original_url };
                shared.crx_download_ids.insert(cef_id, src);
            }
        }
        if let Some(cont_fn) = (*callback).cont {
            let path_s = OwnedCefString::from_str(&temp_str);
            cont_fn(callback, &path_s.raw, 0);
            return 1;
        }
        return 0;
    }

    let bptr = browser as usize;
    let bid = cef_browser_id(browser);
    let (dl_dir, ask_where, is_incognito) = match shared_state().lock() {
        Ok(s) => {
            let dir = if s.download_dir.as_os_str().is_empty() {
                dirs::download_dir()
                    .or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
                    .unwrap_or_else(|| PathBuf::from("."))
            } else {
                s.download_dir.clone()
            };
            let tab_incog = lookup_tab_id(&s, bid, bptr)
                .map(|tid| s.incognito_tabs.contains(&tid))
                .unwrap_or(false)
                || lookup_popup_ptr(&s, bid, bptr)
                    .and_then(|pptr| s.popup_browsers.get(&pptr))
                    .map(|p| p.is_incognito)
                    .unwrap_or(false);
            (dir, s.ask_where_to_save, s.is_incognito_window || tab_incog)
        }
        Err(_) => (
            dirs::download_dir()
                .or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
                .unwrap_or_else(|| PathBuf::from(".")),
            false,
            false,
        ),
    };

    let target_path = unique_download_path(&dl_dir, &suggested);
    let target_str = target_path.to_string_lossy().to_string();

    if cef_id != 0 {
        if let Ok(mut shared) = shared_state().lock() {
            shared.pending_downloads.insert(
                cef_id,
                CefDownloadSnapshot {
                    cef_id,
                    url,
                    original_url,
                    suggested_name: suggested.clone(),
                    full_path: target_str.clone(),
                    mime_type,
                    total_bytes,
                    received_bytes,
                    percent,
                    speed_bps,
                    is_in_progress: true,
                    is_complete: false,
                    is_canceled: false,
                    is_interrupted: false,
                    interrupt_reason: 0,
                    is_incognito,
                },
            );
        }
    }

    if let Some(cont_fn) = (*callback).cont {
        let path_s = OwnedCefString::from_str(&target_str);
        cont_fn(callback, &path_s.raw, if ask_where { 1 } else { 0 });
        return 1;
    }
    0
}

unsafe extern "system" fn dlh_on_download_updated(
    _self: *mut CefDownloadHandler,
    browser: *mut CefBrowser,
    download_item: *mut CefDownloadItem,
    callback: *mut CefDownloadItemCallback,
) {
    if download_item.is_null() {
        return;
    }
    let valid = (*download_item)
        .is_valid
        .map(|f| f(download_item) != 0)
        .unwrap_or(true);
    if !valid {
        return;
    }

    let cef_id = (*download_item).get_id.map(|f| f(download_item)).unwrap_or(0);
    if cef_id == 0 {
        return;
    }
    let is_in_progress = (*download_item)
        .is_in_progress
        .map(|f| f(download_item) != 0)
        .unwrap_or(false);
    let is_complete = (*download_item)
        .is_complete
        .map(|f| f(download_item) != 0)
        .unwrap_or(false);
    let is_canceled = (*download_item)
        .is_canceled
        .map(|f| f(download_item) != 0)
        .unwrap_or(false);
    let is_interrupted = (*download_item)
        .is_interrupted
        .map(|f| f(download_item) != 0)
        .unwrap_or(false);
    let interrupt_reason = (*download_item)
        .get_interrupt_reason
        .map(|f| f(download_item))
        .unwrap_or(0);
    let speed_bps = (*download_item)
        .get_current_speed
        .map(|f| f(download_item))
        .unwrap_or(0);
    let percent = (*download_item)
        .get_percent_complete
        .map(|f| f(download_item))
        .unwrap_or(-1);
    let total_bytes = (*download_item)
        .get_total_bytes
        .map(|f| f(download_item))
        .unwrap_or(-1);
    let received_bytes = (*download_item)
        .get_received_bytes
        .map(|f| f(download_item))
        .unwrap_or(0);
    let full_path = (*download_item)
        .get_full_path
        .map(|f| consume_cef_userfree_string(f(download_item)))
        .unwrap_or_default();
    let url = (*download_item)
        .get_url
        .map(|f| consume_cef_userfree_string(f(download_item)))
        .unwrap_or_default();
    let original_url = (*download_item)
        .get_original_url
        .map(|f| consume_cef_userfree_string(f(download_item)))
        .unwrap_or_default();
    let suggested_name = (*download_item)
        .get_suggested_file_name
        .map(|f| consume_cef_userfree_string(f(download_item)))
        .unwrap_or_default();
    let mime_type = (*download_item)
        .get_mime_type
        .map(|f| consume_cef_userfree_string(f(download_item)))
        .unwrap_or_default();

    let is_crx_dl = shared_state()
        .lock()
        .map(|s| s.crx_download_ids.contains_key(&cef_id))
        .unwrap_or(false);
    if is_crx_dl {
        if is_complete {
            if let Ok(mut shared) = shared_state().lock() {
                let src = shared.crx_download_ids.remove(&cef_id).unwrap_or(url);
                if !full_path.trim().is_empty() {
                    shared
                        .pending_crx_installs
                        .push((src, PathBuf::from(full_path)));
                }
            }
        } else if is_canceled || is_interrupted {
            if let Ok(mut shared) = shared_state().lock() {
                shared.crx_download_ids.remove(&cef_id);
            }
            if !full_path.trim().is_empty() {
                let _ = std::fs::remove_file(&full_path);
            }
        }
        return;
    }

    let bptr = browser as usize;
    let bid = cef_browser_id(browser);
    let is_finished = is_complete || is_canceled || is_interrupted;
    let mut old_cb_to_release: Option<usize> = None;

    if let Ok(mut shared) = shared_state().lock() {
        let tab_incog = lookup_tab_id(&shared, bid, bptr)
            .map(|tid| shared.incognito_tabs.contains(&tid))
            .unwrap_or(false)
            || lookup_popup_ptr(&shared, bid, bptr)
                .and_then(|pptr| shared.popup_browsers.get(&pptr))
                .map(|p| p.is_incognito)
                .unwrap_or(false);
        let is_incognito = shared.is_incognito_window || tab_incog;

        if !is_finished && !callback.is_null() {
            let new_ptr = callback as usize;
            let prev = shared.download_callbacks.get(&cef_id).copied();
            if prev != Some(new_ptr) {
                if let Some(add_ref) = (*callback).base.add_ref {
                    add_ref(&mut (*callback).base);
                }
                old_cb_to_release = shared.download_callbacks.insert(cef_id, new_ptr);
            }
        } else if is_finished {
            old_cb_to_release = shared.download_callbacks.remove(&cef_id);
        }

        shared.pending_downloads.insert(
            cef_id,
            CefDownloadSnapshot {
                cef_id,
                url,
                original_url,
                suggested_name,
                full_path,
                mime_type,
                total_bytes,
                received_bytes,
                percent,
                speed_bps,
                is_in_progress,
                is_complete,
                is_canceled,
                is_interrupted,
                interrupt_reason,
                is_incognito,
            },
        );
    }

    if let Some(old_ptr) = old_cb_to_release {
        let cb = old_ptr as *mut CefDownloadItemCallback;
        if !cb.is_null() {
            if let Some(rel) = (*cb).base.release {
                rel(&mut (*cb).base);
            }
        }
    }
}

#[repr(C)]
struct AuroraKeyboardHandler {
    raw: CefKeyboardHandler,
    ref_count: AtomicUsize,
}

impl AuroraKeyboardHandler {
    fn new_raw() -> *mut Self {
        Box::into_raw(Box::new(Self {
            raw: CefKeyboardHandler {
                base: CefBaseRefCounted {
                    size: std::mem::size_of::<CefKeyboardHandler>(),
                    add_ref: Some(kh_add_ref),
                    release: Some(kh_release),
                    has_one_ref: Some(kh_has_one_ref),
                    has_at_least_one_ref: Some(kh_has_at_least_one_ref),
                },
                on_pre_key_event: Some(kh_on_pre_key_event),
                on_key_event: Some(kh_on_key_event),
            },
            ref_count: AtomicUsize::new(1),
        }))
    }
}

unsafe extern "system" fn kh_add_ref(base: *mut CefBaseRefCounted) {
    if base.is_null() {
        return;
    }
    let this = &*(base as *const AuroraKeyboardHandler);
    this.ref_count.fetch_add(1, Ordering::Relaxed);
}

unsafe extern "system" fn kh_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut AuroraKeyboardHandler;
    if (*this).ref_count.fetch_sub(1, Ordering::Release) == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this));
        return 1;
    }
    0
}

unsafe extern "system" fn kh_has_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const AuroraKeyboardHandler);
    if this.ref_count.load(Ordering::Acquire) == 1 { 1 } else { 0 }
}

unsafe extern "system" fn kh_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const AuroraKeyboardHandler);
    if this.ref_count.load(Ordering::Acquire) > 0 { 1 } else { 0 }
}

unsafe extern "system" fn kh_on_pre_key_event(
    _self: *mut CefKeyboardHandler,
    browser: *mut CefBrowser,
    event: *const CefKeyEvent,
    _os_event: *mut c_void,
    is_keyboard_shortcut: *mut c_int,
) -> c_int {
    if event.is_null() {
        return 0;
    }
    let ev = &*event;
    if ev.type_ != KEYEVENT_RAWKEYDOWN {
        return 0;
    }
    let ctrl = (ev.modifiers & EVENTFLAG_CONTROL_DOWN) != 0;
    let shift = (ev.modifiers & EVENTFLAG_SHIFT_DOWN) != 0;
    let alt = (ev.modifiers & EVENTFLAG_ALT_DOWN) != 0;
    let vk = ev.windows_key_code;

    if !browser.is_null() {
        let bptr = browser as usize;
        let bid = cef_browser_id(browser);
        let is_popup_window = shared_state()
            .lock()
            .map(|s| is_popup_browser(&s, bid, bptr))
            .unwrap_or(false);
        if is_popup_window {
            let handled = if ctrl && !shift && !alt {
                match vk {
                    0x57 => {
                        if let Some(get_host) = (*browser).get_host {
                            let host = get_host(browser);
                            if !host.is_null() {
                                if let Some(close_fn) = (*host).close_browser {
                                    close_fn(host, 0);
                                }
                                if let Some(rel) = (*host).base.release {
                                    rel(&mut (*host).base);
                                }
                            }
                        }
                        true
                    }
                    0x52 => {
                        if let Some(reload_fn) = (*browser).reload {
                            reload_fn(browser);
                        }
                        true
                    }
                    0xBB | 0x6B => {
                        if let Some(get_host) = (*browser).get_host {
                            let host = get_host(browser);
                            if !host.is_null() {
                                let cur_pct = (*host)
                                    .get_zoom_level
                                    .map(|f| cef_zoom_level_to_percent(f(host)))
                                    .unwrap_or(100);
                                let next_pct = step_zoom_percent(cur_pct, 1);
                                if let Some(set_z) = (*host).set_zoom_level {
                                    set_z(host, percent_to_cef_zoom_level(next_pct));
                                } else if let Some(zoom_fn) = (*host).zoom {
                                    zoom_fn(host, 2);
                                }
                                if let Some(rel) = (*host).base.release {
                                    rel(&mut (*host).base);
                                }
                            }
                        }
                        true
                    }
                    0xBD | 0x6D => {
                        if let Some(get_host) = (*browser).get_host {
                            let host = get_host(browser);
                            if !host.is_null() {
                                let cur_pct = (*host)
                                    .get_zoom_level
                                    .map(|f| cef_zoom_level_to_percent(f(host)))
                                    .unwrap_or(100);
                                let next_pct = step_zoom_percent(cur_pct, -1);
                                if let Some(set_z) = (*host).set_zoom_level {
                                    set_z(host, percent_to_cef_zoom_level(next_pct));
                                } else if let Some(zoom_fn) = (*host).zoom {
                                    zoom_fn(host, 0);
                                }
                                if let Some(rel) = (*host).base.release {
                                    rel(&mut (*host).base);
                                }
                            }
                        }
                        true
                    }
                    0x30 | 0x60 => {
                        if let Some(get_host) = (*browser).get_host {
                            let host = get_host(browser);
                            if !host.is_null() {
                                if let Some(set_z) = (*host).set_zoom_level {
                                    set_z(host, 0.0);
                                }
                                if let Some(rel) = (*host).base.release {
                                    rel(&mut (*host).base);
                                }
                            }
                        }
                        true
                    }
                    _ => false,
                }
            } else if alt && !ctrl && !shift {
                match vk {
                    0x25 => {
                        if let Some(gb) = (*browser).go_back {
                            gb(browser);
                        }
                        true
                    }
                    0x27 => {
                        if let Some(gf) = (*browser).go_forward {
                            gf(browser);
                        }
                        true
                    }
                    _ => false,
                }
            } else if !ctrl && !shift && !alt && vk == 0x74 {
                if let Some(reload_fn) = (*browser).reload {
                    reload_fn(browser);
                }
                true
            } else {
                false
            };
            if handled {
                if !is_keyboard_shortcut.is_null() {
                    *is_keyboard_shortcut = 1;
                }
                return 1;
            }
            return 0;
        }
    }

    let action: Option<&'static str> = if ctrl && shift && !alt {
        match vk {
            0x41 => Some("tab-manager"),
            0x42 => Some("toggle-bookmarks-bar"),
            0x56 => Some("toggle-vertical-tabs"),
            0x54 => Some("reopen-closed"),
            0x4F => Some("bookmarks"),
            0x4C => Some("autofill-login"),
            0x45 => Some("extensions"),
            0x4E => Some("incognito-window"),
            0x50 => Some("incognito-tab"),
            0x49 => Some("devtools"),
            0xBB => Some("zoom-in"),
            _ => None,
        }
    } else if alt && shift && !ctrl {
        match vk {
            0x51 => Some("share-qr"),
            _ => None,
        }
    } else if shift && !ctrl && !alt {
        match vk {
            0x1B => Some("task-manager"),
            _ => None,
        }
    } else if ctrl && !shift && !alt {
        match vk {
            0x4B => Some("command-palette"),
            0x4C => Some("focus-address"),
            0x54 => Some("new-tab"),
            0x57 => Some("close-tab"),
            0x4E => Some("new-window"),
            0x52 => Some("reload"),
            0x46 => Some("find"),
            0x48 => Some("history"),
            0x4A => Some("downloads"),
            0xBC => Some("settings"),
            0x50 => Some("print"),
            0x55 => Some("view-source"),
            0xBB | 0x6B => Some("zoom-in"),
            0xBD | 0x6D => Some("zoom-out"),
            0x30 | 0x60 => Some("zoom-reset"),
            0x09 => Some("cycle-tab"),
            _ => None,
        }
    } else if alt && !ctrl && !shift {
        match vk {
            0x44 => Some("focus-address"),
            0x54 => Some("translate-page"),
            0x25 => Some("back"),
            0x27 => Some("forward"),
            _ => None,
        }
    } else if !ctrl && !shift && !alt {
        match vk {
            0x74 => Some("reload"),
            0x75 => Some("focus-address"),
            0x7A => Some("fullscreen"),
            0x7B => Some("devtools"),
            0x1B => {
                let intercept = shared_state()
                    .lock()
                    .map(|s| s.intercept_escape_shortcut)
                    .unwrap_or(false);
                if intercept { Some("escape") } else { None }
            }
            _ => None,
        }
    } else {
        None
    };

    if let Some(cmd) = action {
        if let Ok(mut shared) = shared_state().lock() {
            shared.pending_shortcuts.push(cmd.to_string());
        }
        if !is_keyboard_shortcut.is_null() {
            *is_keyboard_shortcut = 1;
        }
        return 1;
    }
    0
}

unsafe extern "system" fn kh_on_key_event(
    _self: *mut CefKeyboardHandler,
    _browser: *mut CefBrowser,
    _event: *const CefKeyEvent,
    _os_event: *mut c_void,
) -> c_int {
    0
}

#[repr(C)]
struct AuroraFocusHandler {
    raw: CefFocusHandler,
    ref_count: AtomicUsize,
}

impl AuroraFocusHandler {
    fn new_raw() -> *mut Self {
        Box::into_raw(Box::new(Self {
            raw: CefFocusHandler {
                base: CefBaseRefCounted {
                    size: std::mem::size_of::<CefFocusHandler>(),
                    add_ref: Some(fch_add_ref),
                    release: Some(fch_release),
                    has_one_ref: Some(fch_has_one_ref),
                    has_at_least_one_ref: Some(fch_has_at_least_one_ref),
                },
                on_take_focus: Some(fch_on_take_focus),
                on_set_focus: Some(fch_on_set_focus),
                on_got_focus: Some(fch_on_got_focus),
            },
            ref_count: AtomicUsize::new(1),
        }))
    }
}

unsafe extern "system" fn fch_add_ref(base: *mut CefBaseRefCounted) {
    if base.is_null() {
        return;
    }
    let this = &*(base as *const AuroraFocusHandler);
    this.ref_count.fetch_add(1, Ordering::Relaxed);
}

unsafe extern "system" fn fch_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut AuroraFocusHandler;
    if (*this).ref_count.fetch_sub(1, Ordering::Release) == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this));
        return 1;
    }
    0
}

unsafe extern "system" fn fch_has_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const AuroraFocusHandler);
    if this.ref_count.load(Ordering::Acquire) == 1 { 1 } else { 0 }
}

unsafe extern "system" fn fch_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const AuroraFocusHandler);
    if this.ref_count.load(Ordering::Acquire) > 0 { 1 } else { 0 }
}

unsafe extern "system" fn fch_on_take_focus(
    _self: *mut CefFocusHandler,
    browser: *mut CefBrowser,
    _next: c_int,
) {
    if browser.is_null() {
        return;
    }
    let bptr = browser as usize;
    let bid = cef_browser_id(browser);
    if let Ok(mut shared) = shared_state().lock() {
        if is_popup_browser(&shared, bid, bptr)
            || matches!(
                lookup_tab_id(&shared, bid, bptr).as_deref(),
                Some("__ext_popup__") | Some("__ext_side_panel__") | Some("__ext_bg__")
            )
        {
            return;
        }
        shared.pending_shortcuts.push("focus-address".to_string());
    }
}

unsafe extern "system" fn fch_on_set_focus(
    _self: *mut CefFocusHandler,
    browser: *mut CefBrowser,
    source: c_int,
) -> c_int {
    if browser.is_null() {
        return 0;
    }
    let bptr = browser as usize;
    let bid = cef_browser_id(browser);
    if let Ok(shared) = shared_state().lock() {
        if is_popup_browser(&shared, bid, bptr)
            || matches!(
                lookup_tab_id(&shared, bid, bptr).as_deref(),
                Some("__ext_popup__") | Some("__ext_side_panel__") | Some("__ext_bg__")
            )
        {
            return 0;
        }
        let now = std::time::Instant::now();
        let grace_active = shared
            .parent_focus_grace_until
            .map(|t| now < t)
            .unwrap_or(false);
        let bounce_active = shared
            .parent_focus_bounce_until
            .map(|t| now < t)
            .unwrap_or(false);
        if (source == FOCUS_SOURCE_NAVIGATION && (shared.ui_holds_focus || grace_active))
            || bounce_active
        {
            return 1;
        }
    }
    0
}

unsafe extern "system" fn fch_on_got_focus(
    _self: *mut CefFocusHandler,
    browser: *mut CefBrowser,
) {
    if browser.is_null() {
        return;
    }
    let bptr = browser as usize;
    let bid = cef_browser_id(browser);
    if let Ok(mut shared) = shared_state().lock() {
        if is_popup_browser(&shared, bid, bptr)
            || matches!(
                lookup_tab_id(&shared, bid, bptr).as_deref(),
                Some("__ext_popup__") | Some("__ext_side_panel__")
            )
        {
            return;
        }
        let now = std::time::Instant::now();
        let bounce_active = shared
            .parent_focus_bounce_until
            .map(|t| now < t)
            .unwrap_or(false);
        if !bounce_active {
            shared.pending_cef_got_focus = true;
        }
    }
}

const FORCE_DARK_MODE_ENABLE_JS: &str = r##"(function(){try{
    var id='__aurora_force_dark__';
    if(document.getElementById(id))return;
    var parseRgb=function(s){
        var m=(s||'').match(/rgba?\((\d+),\s*(\d+),\s*(\d+)(?:,\s*([\d.]+))?\)/);
        if(!m)return null;
        var a=m[4]!==undefined?parseFloat(m[4]):1;
        if(a<0.15)return null;
        return [parseInt(m[1],10),parseInt(m[2],10),parseInt(m[3],10)];
    };
    var lum=function(c){return 0.2126*c[0]+0.7152*c[1]+0.0722*c[2];};
    var cs=getComputedStyle(document.documentElement);
    var bs=document.body?getComputedStyle(document.body):null;
    var bg=parseRgb(bs&&bs.backgroundColor)||parseRgb(cs.backgroundColor);
    var isAlreadyDark=(bg&&lum(bg)<96)||(cs.colorScheme==='dark');
    if(isAlreadyDark)return;
    var st=document.createElement('style');
    st.id=id;
    st.textContent='html{filter:invert(0.92) hue-rotate(180deg)!important;background:#fff!important;min-height:100%!important;}'+
        'img,video,picture,canvas,svg image,iframe{filter:invert(1) hue-rotate(180deg)!important;}'+
        'body{background:#fff!important;min-height:100vh!important;}';
    (document.head||document.documentElement).appendChild(st);
}catch(_e){}})();"##;

const FORCE_DARK_MODE_DISABLE_JS: &str = r##"(function(){try{var el=document.getElementById('__aurora_force_dark__');if(el)el.remove();}catch(_e){}})();"##;

const PASSWORD_GENERATOR_PILL_JS: &str = r##"(function(){try{
    if(window.__aurora_pw_gen__)return;
    window.__aurora_pw_gen__=true;
    var pill=null,activeInput=null;
    function genPassword(){
        var sets=['abcdefghjkmnpqrstuvwxyz','ABCDEFGHJKMNPQRSTUVWXYZ','23456789','!@#$%&*_-+='];
        var all=sets.join('');
        var arr=new Uint32Array(20);
        crypto.getRandomValues(arr);
        var out=[];
        for(var s=0;s<sets.length;s++){out.push(sets[s][arr[s]%sets[s].length]);}
        for(var i=sets.length;i<20;i++){out.push(all[arr[i]%all.length]);}
        for(var j=out.length-1;j>0;j--){var k=arr[j]%(j+1);var t=out[j];out[j]=out[k];out[k]=t;}
        return out.join('');
    }
    function isSignupPw(el){
        if(!el||el.tagName!=='INPUT'||el.type!=='password'||el.readOnly||el.disabled)return false;
        var ac=(el.getAttribute('autocomplete')||'').toLowerCase();
        if(ac.indexOf('new-password')>=0)return true;
        var form=el.form;
        if(form&&form.querySelectorAll('input[type="password"]').length>=2)return true;
        var hint=((el.name||'')+' '+(el.id||'')+' '+(el.placeholder||'')).toLowerCase();
        return /new|confirm|signup|register|create/.test(hint);
    }
    function hide(){if(pill){pill.remove();pill=null;}activeInput=null;}
    function show(el){
        hide();
        activeInput=el;
        var r=el.getBoundingClientRect();
        if(r.width<60||r.height<18)return;
        pill=document.createElement('button');
        pill.type='button';
        pill.textContent='Suggest strong password';
        pill.style.cssText='position:fixed;z-index:2147483646;left:'+Math.max(8,Math.min(window.innerWidth-210,r.left))+'px;top:'+Math.min(window.innerHeight-40,r.bottom+6)+'px;padding:6px 12px;border-radius:999px;border:1px solid rgba(0,122,255,0.45);background:#1b1d24;color:#f5f5f7;font:600 12px/1 "Segoe UI",system-ui,sans-serif;cursor:pointer;box-shadow:0 6px 18px rgba(0,0,0,0.28);';
        pill.onmousedown=function(ev){
            ev.preventDefault();
            var pw=genPassword();
            var setVal=function(inp){
                var setter=Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set;
                if(setter)setter.call(inp,pw);else inp.value=pw;
                inp.dispatchEvent(new Event('input',{bubbles:true}));
                inp.dispatchEvent(new Event('change',{bubbles:true}));
            };
            setVal(el);
            if(el.form){
                var pws=el.form.querySelectorAll('input[type="password"]');
                for(var i=0;i<pws.length;i++){if(pws[i]!==el&&!pws[i].value)setVal(pws[i]);}
            }
            if(navigator.clipboard&&navigator.clipboard.writeText){navigator.clipboard.writeText(pw).catch(function(){});}
            pill.textContent='Filled & copied!';
            setTimeout(hide,1400);
        };
        document.body.appendChild(pill);
    }
    document.addEventListener('focusin',function(ev){
        var el=ev.target;
        if(isSignupPw(el)&&!el.value)show(el);
    },true);
    document.addEventListener('input',function(ev){
        if(ev.target===activeInput&&ev.target.value)hide();
    },true);
    document.addEventListener('focusout',function(){setTimeout(function(){if(document.activeElement!==activeInput)hide();},120);},true);
    window.addEventListener('scroll',hide,true);
    window.addEventListener('resize',hide);
    document.addEventListener('keydown',function(ev){if(ev.key==='Escape')hide();},true);
}catch(_e){}})();"##;

#[derive(Debug, Clone)]
struct PrivacyPolicySnapshot {
    tracking_prevention: String,
    do_not_track: bool,
    block_third_party_cookies: bool,
    https_only_mode: bool,
    block_cookie_banners: bool,
    webrtc_protection: bool,
    fingerprint_protection: bool,
    force_dark_mode: bool,
    password_generator_enabled: bool,
}

fn current_privacy_policy() -> PrivacyPolicySnapshot {
    if let Ok(shared) = shared_state().lock() {
        if shared.privacy_initialized {
            let mode = shared.tracking_prevention.trim().to_ascii_lowercase();
            let normalized = match mode.as_str() {
                "basic" | "balanced" | "strict" => mode,
                _ => "balanced".to_string(),
            };
            return PrivacyPolicySnapshot {
                tracking_prevention: normalized,
                do_not_track: shared.do_not_track,
                block_third_party_cookies: shared.block_third_party_cookies,
                https_only_mode: shared.https_only_mode,
                block_cookie_banners: shared.block_cookie_banners,
                webrtc_protection: shared.webrtc_protection,
                fingerprint_protection: shared.fingerprint_protection,
                force_dark_mode: shared.force_dark_mode,
                password_generator_enabled: shared.password_generator_enabled,
            };
        }
    }
    PrivacyPolicySnapshot {
        tracking_prevention: "balanced".to_string(),
        do_not_track: true,
        block_third_party_cookies: true,
        https_only_mode: false,
        block_cookie_banners: true,
        webrtc_protection: true,
        fingerprint_protection: false,
        force_dark_mode: false,
        password_generator_enabled: true,
    }
}

fn is_loopback_or_local_host(host: &str) -> bool {
    let h = host.trim().to_ascii_lowercase();
    h.is_empty() || h == "localhost" || h == "127.0.0.1" || h == "::1" || h.ends_with(".local")
}

fn registrable_domain(host: &str) -> String {
    let clean = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if clean.is_empty() || clean.parse::<std::net::IpAddr>().is_ok() {
        return clean;
    }
    let parts: Vec<&str> = clean.split('.').collect();
    if parts.len() <= 2 {
        return clean;
    }
    let last_two = format!("{}.{}", parts[parts.len() - 2], parts[parts.len() - 1]);
    let is_multi_part_tld = matches!(
        last_two.as_str(),
        "co.uk"
            | "org.uk"
            | "gov.uk"
            | "ac.uk"
            | "com.au"
            | "net.au"
            | "org.au"
            | "com.bd"
            | "net.bd"
            | "org.bd"
            | "co.in"
            | "co.jp"
            | "co.nz"
            | "com.br"
            | "com.mx"
            | "co.za"
            | "com.sg"
    );
    if is_multi_part_tld && parts.len() >= 3 {
        format!(
            "{}.{}.{}",
            parts[parts.len() - 3],
            parts[parts.len() - 2],
            parts[parts.len() - 1]
        )
    } else {
        last_two
    }
}

fn is_http_or_https(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

fn host_matches_domain_list(host: &str, list: &[&str]) -> bool {
    let h = host.trim().to_ascii_lowercase();
    list.iter().any(|domain| {
        h == *domain
            || (h.len() > domain.len()
                && h.ends_with(domain)
                && h.as_bytes()[h.len() - domain.len() - 1] == b'.')
    })
}

const TRACKERS_BASIC: &[&str] = &[
    "coinhive.com",
    "coin-hive.com",
    "cryptoloot.pro",
    "minero.cc",
    "popads.net",
    "popcash.net",
    "propellerads.com",
    "exoclick.com",
];

const TRACKERS_BALANCED: &[&str] = &[
    "doubleclick.net",
    "googlesyndication.com",
    "googleadservices.com",
    "google-analytics.com",
    "analytics.google.com",
    "scorecardresearch.com",
    "quantserve.com",
    "criteo.com",
    "criteo.net",
    "outbrain.com",
    "taboola.com",
    "hotjar.com",
    "clarity.ms",
    "adnxs.com",
    "pubmatic.com",
    "rubiconproject.com",
    "openx.net",
    "casalemedia.com",
    "advertising.com",
    "adsrvr.org",
    "bat.bing.com",
    "analytics.tiktok.com",
];

const TRACKERS_STRICT: &[&str] = &[
    "googletagmanager.com",
    "connect.facebook.net",
    "pixel.facebook.com",
    "analytics.twitter.com",
    "ads-twitter.com",
    "snap.licdn.com",
    "px.ads.linkedin.com",
    "segment.io",
    "segment.com",
    "mixpanel.com",
    "amplitude.com",
    "heapanalytics.com",
    "fullstory.com",
    "mouseflow.com",
    "luckyorange.com",
    "newrelic.com",
    "nr-data.net",
    "bugsnag.com",
];

fn should_block_tracker(host: &str, mode: &str) -> bool {
    if host_matches_domain_list(host, TRACKERS_BASIC) {
        return true;
    }
    if matches!(mode, "balanced" | "strict") && host_matches_domain_list(host, TRACKERS_BALANCED) {
        return true;
    }
    if mode == "strict" && host_matches_domain_list(host, TRACKERS_STRICT) {
        return true;
    }
    false
}

unsafe fn request_first_party_host(
    request: *mut CefRequest,
    frame: *mut CefFrame,
) -> String {
    let mut fp_url = if !request.is_null() {
        (*request)
            .get_first_party_for_cookies
            .map(|f| consume_cef_userfree_string(f(request)))
            .unwrap_or_default()
    } else {
        String::new()
    };
    if fp_url.trim().is_empty() && !frame.is_null() {
        fp_url = (*frame)
            .get_url
            .map(|f| consume_cef_userfree_string(f(frame)))
            .unwrap_or_default();
    }
    if !is_http_or_https(&fp_url) {
        return String::new();
    }
    extract_host_from_url(&fp_url)
}

unsafe fn should_allow_cookie_for_request(
    request: *mut CefRequest,
    frame: *mut CefFrame,
) -> c_int {
    let policy = current_privacy_policy();
    if !policy.block_third_party_cookies && policy.tracking_prevention != "strict" {
        return 1;
    }
    if request.is_null() {
        return 1;
    }
    let resource_type = (*request)
        .get_resource_type
        .map(|f| f(request))
        .unwrap_or(RT_MAIN_FRAME);
    if resource_type == RT_MAIN_FRAME {
        return 1;
    }
    let req_url = (*request)
        .get_url
        .map(|f| consume_cef_userfree_string(f(request)))
        .unwrap_or_default();
    if !is_http_or_https(&req_url) {
        return 1;
    }
    let req_host = extract_host_from_url(&req_url);
    if is_loopback_or_local_host(&req_host) {
        return 1;
    }
    let fp_host = request_first_party_host(request, frame);
    if is_loopback_or_local_host(&fp_host) {
        return 1;
    }
    if registrable_domain(&req_host) != registrable_domain(&fp_host) {
        0
    } else {
        1
    }
}

#[repr(C)]
struct AuroraCookieAccessFilter {
    raw: CefCookieAccessFilter,
    ref_count: AtomicUsize,
}

impl AuroraCookieAccessFilter {
    fn new_raw() -> *mut Self {
        Box::into_raw(Box::new(Self {
            raw: CefCookieAccessFilter {
                base: CefBaseRefCounted {
                    size: std::mem::size_of::<CefCookieAccessFilter>(),
                    add_ref: Some(caf_add_ref),
                    release: Some(caf_release),
                    has_one_ref: Some(caf_has_one_ref),
                    has_at_least_one_ref: Some(caf_has_at_least_one_ref),
                },
                can_send_cookie: Some(caf_can_send_cookie),
                can_save_cookie: Some(caf_can_save_cookie),
            },
            ref_count: AtomicUsize::new(1),
        }))
    }
}

unsafe extern "system" fn caf_add_ref(base: *mut CefBaseRefCounted) {
    if !base.is_null() {
        (*(base as *const AuroraCookieAccessFilter))
            .ref_count
            .fetch_add(1, Ordering::Relaxed);
    }
}

unsafe extern "system" fn caf_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut AuroraCookieAccessFilter;
    if (*this).ref_count.fetch_sub(1, Ordering::Release) == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this));
        return 1;
    }
    0
}

unsafe extern "system" fn caf_has_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    if (*(base as *const AuroraCookieAccessFilter))
        .ref_count
        .load(Ordering::Acquire)
        == 1
    {
        1
    } else {
        0
    }
}

unsafe extern "system" fn caf_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    if (*(base as *const AuroraCookieAccessFilter))
        .ref_count
        .load(Ordering::Acquire)
        > 0
    {
        1
    } else {
        0
    }
}

unsafe extern "system" fn caf_can_send_cookie(
    _self: *mut CefCookieAccessFilter,
    _browser: *mut CefBrowser,
    frame: *mut CefFrame,
    request: *mut CefRequest,
    _cookie: *const c_void,
) -> c_int {
    should_allow_cookie_for_request(request, frame)
}

unsafe extern "system" fn caf_can_save_cookie(
    _self: *mut CefCookieAccessFilter,
    _browser: *mut CefBrowser,
    frame: *mut CefFrame,
    request: *mut CefRequest,
    _response: *mut c_void,
    _cookie: *const c_void,
) -> c_int {
    should_allow_cookie_for_request(request, frame)
}

#[repr(C)]
struct AuroraResourceRequestHandler {
    raw: CefResourceRequestHandler,
    ref_count: AtomicUsize,
    cookie_filter: *mut AuroraCookieAccessFilter,
}

impl AuroraResourceRequestHandler {
    fn new_raw() -> *mut Self {
        let cookie_filter = AuroraCookieAccessFilter::new_raw();
        Box::into_raw(Box::new(Self {
            raw: CefResourceRequestHandler {
                base: CefBaseRefCounted {
                    size: std::mem::size_of::<CefResourceRequestHandler>(),
                    add_ref: Some(rrh_add_ref),
                    release: Some(rrh_release),
                    has_one_ref: Some(rrh_has_one_ref),
                    has_at_least_one_ref: Some(rrh_has_at_least_one_ref),
                },
                get_cookie_access_filter: Some(rrh_get_cookie_access_filter),
                on_before_resource_load: Some(rrh_on_before_resource_load),
                get_resource_handler: std::ptr::null(),
                on_resource_redirect: std::ptr::null(),
                on_resource_response: std::ptr::null(),
                get_resource_response_filter: std::ptr::null(),
                on_resource_load_complete: std::ptr::null(),
                on_protocol_execution: std::ptr::null(),
            },
            ref_count: AtomicUsize::new(1),
            cookie_filter,
        }))
    }
}

unsafe extern "system" fn rrh_add_ref(base: *mut CefBaseRefCounted) {
    if !base.is_null() {
        (*(base as *const AuroraResourceRequestHandler))
            .ref_count
            .fetch_add(1, Ordering::Relaxed);
    }
}

unsafe extern "system" fn rrh_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut AuroraResourceRequestHandler;
    if (*this).ref_count.fetch_sub(1, Ordering::Release) == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        let boxed = Box::from_raw(this);
        if !boxed.cookie_filter.is_null() {
            caf_release(&mut (*boxed.cookie_filter).raw.base);
        }
        return 1;
    }
    0
}

unsafe extern "system" fn rrh_has_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    if (*(base as *const AuroraResourceRequestHandler))
        .ref_count
        .load(Ordering::Acquire)
        == 1
    {
        1
    } else {
        0
    }
}

unsafe extern "system" fn rrh_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    if (*(base as *const AuroraResourceRequestHandler))
        .ref_count
        .load(Ordering::Acquire)
        > 0
    {
        1
    } else {
        0
    }
}

unsafe extern "system" fn rrh_get_cookie_access_filter(
    self_: *mut CefResourceRequestHandler,
    _browser: *mut CefBrowser,
    _frame: *mut CefFrame,
    _request: *mut CefRequest,
) -> *mut CefCookieAccessFilter {
    if self_.is_null() {
        return std::ptr::null_mut();
    }
    let this = &*(self_ as *const AuroraResourceRequestHandler);
    if !this.cookie_filter.is_null() {
        caf_add_ref(&mut (*this.cookie_filter).raw.base);
    }
    this.cookie_filter as *mut CefCookieAccessFilter
}

#[derive(Debug, Clone)]
pub struct CapturedWebRequestEvent {
    pub url: String,
    pub method: String,
    pub resource_type: String,
    pub initiator_host: String,
    pub blocked: bool,
    pub phase: &'static str,
}

static DNR_RULES_CACHE: OnceLock<RwLock<Vec<CompiledDnrRule>>> = OnceLock::new();
static DNR_BLOCKED_DELTAS: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
static WEB_REQUEST_QUEUE: OnceLock<Mutex<VecDeque<CapturedWebRequestEvent>>> = OnceLock::new();

pub fn set_compiled_dnr_rules(rules: Vec<CompiledDnrRule>) {
    let lock = DNR_RULES_CACHE.get_or_init(|| RwLock::new(Vec::new()));
    if let Ok(mut g) = lock.write() {
        *g = rules;
    }
}

pub fn drain_dnr_blocked_deltas() -> Vec<(String, u64)> {
    let lock = DNR_BLOCKED_DELTAS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(mut g) = lock.lock() {
        g.drain().collect()
    } else {
        Vec::new()
    }
}

pub fn drain_web_request_events() -> Vec<CapturedWebRequestEvent> {
    let lock = WEB_REQUEST_QUEUE.get_or_init(|| Mutex::new(VecDeque::new()));
    if let Ok(mut g) = lock.lock() {
        g.drain(..).collect()
    } else {
        Vec::new()
    }
}

fn cef_resource_type_to_dnr_str(resource_type: c_int) -> &'static str {
    match resource_type {
        0 => "main_frame",
        1 => "sub_frame",
        2 => "stylesheet",
        3 => "script",
        4 => "image",
        5 => "font",
        6 | 7 | 8 => "object",
        10 => "media",
        13 => "xmlhttprequest",
        14 => "ping",
        16 => "csp_report",
        19 => "websocket",
        _ => "other",
    }
}

fn push_web_request_event(ev: CapturedWebRequestEvent) {
    let lock = WEB_REQUEST_QUEUE.get_or_init(|| Mutex::new(VecDeque::new()));
    if let Ok(mut q) = lock.try_lock() {
        if q.len() >= 64 {
            q.pop_front();
        }
        q.push_back(ev);
    }
}

unsafe extern "system" fn rrh_on_before_resource_load(
    _self: *mut CefResourceRequestHandler,
    _browser: *mut CefBrowser,
    frame: *mut CefFrame,
    request: *mut CefRequest,
    _callback: *mut CefCallback,
) -> c_int {
    if request.is_null() {
        return RV_CONTINUE;
    }
    let url = (*request)
        .get_url
        .map(|f| consume_cef_userfree_string(f(request)))
        .unwrap_or_default();
    if !is_http_or_https(&url) {
        return RV_CONTINUE;
    }
    let req_host = extract_host_from_url(&url);
    if is_loopback_or_local_host(&req_host) {
        return RV_CONTINUE;
    }

    let policy = current_privacy_policy();
    let resource_type = (*request)
        .get_resource_type
        .map(|f| f(request))
        .unwrap_or(RT_MAIN_FRAME);
    let fp_host = request_first_party_host(request, frame);
    let dnr_rtype = cef_resource_type_to_dnr_str(resource_type);
    let method = (*request)
        .get_method
        .map(|f| consume_cef_userfree_string(f(request)))
        .unwrap_or_else(|| "GET".to_string());
    let is_ro = (*request).is_read_only.map(|f| f(request) != 0).unwrap_or(true);

    // 1) Native Declarative Net Request (DNR) enforcement from enabled extensions
    let mut dnr_allowed = false;
    if let Some(lock) = DNR_RULES_CACHE.get() {
        if let Ok(rules) = lock.try_read() {
            if !rules.is_empty() {
                if let Some(matched) =
                    evaluate_dnr_rules(&rules, &url, &req_host, &fp_host, dnr_rtype)
                {
                    match matched {
                        DnrRuleMatch::Allow => {
                            dnr_allowed = true;
                        }
                        DnrRuleMatch::Block { ext_id } => {
                            let deltas =
                                DNR_BLOCKED_DELTAS.get_or_init(|| Mutex::new(HashMap::new()));
                            if let Ok(mut d) = deltas.try_lock() {
                                *d.entry(ext_id).or_insert(0) += 1;
                            }
                            push_web_request_event(CapturedWebRequestEvent {
                                url,
                                method,
                                resource_type: dnr_rtype.to_string(),
                                initiator_host: fp_host,
                                blocked: true,
                                phase: "before",
                            });
                            return RV_CANCEL;
                        }
                        DnrRuleMatch::Redirect {
                            ext_id: _,
                            url: redir_url,
                        } => {
                            if !is_ro && is_http_or_https(&redir_url) {
                                if let Some(set_url) = (*request).set_url {
                                    let next_s = OwnedCefString::from_str(&redir_url);
                                    set_url(request, &next_s.raw);
                                }
                            }
                        }
                        DnrRuleMatch::ModifyHeaders { ext_id: _, headers } => {
                            if !is_ro {
                                if let Some(set_hdr) = (*request).set_header_by_name {
                                    for (name, op, value) in headers {
                                        let h_name = OwnedCefString::from_str(&name);
                                        if op == "remove" {
                                            let empty = OwnedCefString::from_str("");
                                            set_hdr(request, &h_name.raw, &empty.raw, 1);
                                        } else {
                                            let h_val = OwnedCefString::from_str(&value);
                                            set_hdr(request, &h_name.raw, &h_val.raw, 1);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if !dnr_allowed && resource_type != RT_MAIN_FRAME {
        let is_third_party = !is_loopback_or_local_host(&fp_host)
            && registrable_domain(&req_host) != registrable_domain(&fp_host);
        if is_third_party && should_block_tracker(&req_host, &policy.tracking_prevention) {
            return RV_CANCEL;
        }
    }

    if !is_ro {
        if let Some(set_hdr) = (*request).set_header_by_name {
            if policy.do_not_track {
                let dnt_name = OwnedCefString::from_str("DNT");
                let dnt_val = OwnedCefString::from_str("1");
                set_hdr(request, &dnt_name.raw, &dnt_val.raw, 1);
            }
            if policy.tracking_prevention == "strict" {
                let gpc_name = OwnedCefString::from_str("Sec-GPC");
                let gpc_val = OwnedCefString::from_str("1");
                set_hdr(request, &gpc_name.raw, &gpc_val.raw, 1);
            }
        }
    }
    if resource_type == RT_MAIN_FRAME || dnr_rtype == "xmlhttprequest" || dnr_rtype == "script" {
        push_web_request_event(CapturedWebRequestEvent {
            url,
            method,
            resource_type: dnr_rtype.to_string(),
            initiator_host: fp_host,
            blocked: false,
            phase: "before",
        });
    }
    RV_CONTINUE
}

#[repr(C)]
struct AuroraDeleteCookiesCallback {
    raw: CefDeleteCookiesCallback,
    ref_count: AtomicUsize,
}

impl AuroraDeleteCookiesCallback {
    fn new_raw() -> *mut Self {
        Box::into_raw(Box::new(Self {
            raw: CefDeleteCookiesCallback {
                base: CefBaseRefCounted {
                    size: std::mem::size_of::<CefDeleteCookiesCallback>(),
                    add_ref: Some(dcc_add_ref),
                    release: Some(dcc_release),
                    has_one_ref: Some(dcc_has_one_ref),
                    has_at_least_one_ref: Some(dcc_has_at_least_one_ref),
                },
                on_complete: Some(dcc_on_complete),
            },
            ref_count: AtomicUsize::new(1),
        }))
    }
}

unsafe extern "system" fn dcc_add_ref(base: *mut CefBaseRefCounted) {
    if !base.is_null() {
        (*(base as *const AuroraDeleteCookiesCallback))
            .ref_count
            .fetch_add(1, Ordering::Relaxed);
    }
}

unsafe extern "system" fn dcc_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut AuroraDeleteCookiesCallback;
    if (*this).ref_count.fetch_sub(1, Ordering::Release) == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this));
        return 1;
    }
    0
}

unsafe extern "system" fn dcc_has_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    if (*(base as *const AuroraDeleteCookiesCallback))
        .ref_count
        .load(Ordering::Acquire)
        == 1
    {
        1
    } else {
        0
    }
}

unsafe extern "system" fn dcc_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    if (*(base as *const AuroraDeleteCookiesCallback))
        .ref_count
        .load(Ordering::Acquire)
        > 0
    {
        1
    } else {
        0
    }
}

unsafe extern "system" fn dcc_on_complete(
    _self: *mut CefDeleteCookiesCallback,
    num_deleted: c_int,
) {
    tracing::info!(num_deleted, "Cleared CEF cookie store");
}

#[repr(C)]
struct AuroraClearDataTask {
    raw: CefTask,
    ref_count: AtomicUsize,
    browser_ptrs: Vec<usize>,
    clear_cookies: bool,
    clear_cache_and_storage: bool,
    /// Empty means clear all browsing data; non-empty restricts deletion strictly to these concrete HTTP(S) origins.
    target_origins: Vec<String>,
    /// When true, clears only HTTP/cache storage (preserves cookies, localStorage & IndexedDB).
    cache_only: bool,
    /// When true, triggers `reload_ignore_cache` on the first browser right after CDP cache clear is sent.
    reload_after_clear_cache: bool,
}

impl AuroraClearDataTask {
    /// `browser_ptrs` must already be `add_ref`'d by the caller while holding `shared_state()`.
    unsafe fn new_raw(
        browser_ptrs: Vec<usize>,
        clear_cookies: bool,
        clear_cache_and_storage: bool,
        target_origins: Vec<String>,
        cache_only: bool,
        reload_after_clear_cache: bool,
    ) -> *mut Self {
        Box::into_raw(Box::new(Self {
            raw: CefTask {
                base: CefBaseRefCounted {
                    size: std::mem::size_of::<CefTask>(),
                    add_ref: Some(cdt_add_ref),
                    release: Some(cdt_release),
                    has_one_ref: Some(cdt_has_one_ref),
                    has_at_least_one_ref: Some(cdt_has_at_least_one_ref),
                },
                execute: Some(cdt_execute),
            },
            ref_count: AtomicUsize::new(1),
            browser_ptrs,
            clear_cookies,
            clear_cache_and_storage,
            target_origins,
            cache_only,
            reload_after_clear_cache,
        }))
    }
}

impl Drop for AuroraClearDataTask {
    fn drop(&mut self) {
        for ptr in self.browser_ptrs.drain(..) {
            let b = ptr as *mut CefBrowser;
            if !b.is_null() {
                unsafe {
                    if let Some(rel) = (*b).base.release {
                        rel(&mut (*b).base);
                    }
                }
            }
        }
    }
}

unsafe extern "system" fn cdt_add_ref(base: *mut CefBaseRefCounted) {
    if !base.is_null() {
        (*(base as *const AuroraClearDataTask))
            .ref_count
            .fetch_add(1, Ordering::Relaxed);
    }
}

unsafe extern "system" fn cdt_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut AuroraClearDataTask;
    if (*this).ref_count.fetch_sub(1, Ordering::Release) == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this));
        return 1;
    }
    0
}

unsafe extern "system" fn cdt_has_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    if (*(base as *const AuroraClearDataTask))
        .ref_count
        .load(Ordering::Acquire)
        == 1
    {
        1
    } else {
        0
    }
}

unsafe extern "system" fn cdt_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    if (*(base as *const AuroraClearDataTask))
        .ref_count
        .load(Ordering::Acquire)
        > 0
    {
        1
    } else {
        0
    }
}

unsafe extern "system" fn cdt_execute(self_: *mut CefTask) {
    if self_.is_null() {
        return;
    }
    let this = &*(self_ as *const AuroraClearDataTask);
    if this.clear_cookies {
        let cm = get_global_cookie_manager();
        if !cm.is_null() {
            if let Some(del_fn) = (*cm).delete_cookies {
                if !this.target_origins.is_empty() {
                    for origin in &this.target_origins {
                        if origin.contains('*')
                            || (!origin.starts_with("http://") && !origin.starts_with("https://"))
                        {
                            continue;
                        }
                        // Each `delete_cookies` call adopts the callback's initial reference via CefCToCpp::Wrap.
                        let cb = AuroraDeleteCookiesCallback::new_raw();
                        let owned_url = OwnedCefString::from_str(origin);
                        del_fn(
                            cm,
                            &owned_url.raw,
                            std::ptr::null(),
                            cb as *mut CefDeleteCookiesCallback,
                        );
                    }
                } else {
                    let cb = AuroraDeleteCookiesCallback::new_raw();
                    del_fn(
                        cm,
                        std::ptr::null(),
                        std::ptr::null(),
                        cb as *mut CefDeleteCookiesCallback,
                    );
                }
            }
            if let Some(flush_fn) = (*cm).flush_store {
                flush_fn(cm, std::ptr::null_mut());
            }
            if let Some(rel) = (*cm).base.release {
                rel(&mut (*cm).base);
            }
        }
    }
    if let Some(&first_ptr) = this.browser_ptrs.first() {
        let browser = first_ptr as *mut CefBrowser;
        if !browser.is_null() {
            let valid = (*browser).is_valid.map(|f| f(browser) != 0).unwrap_or(false);
            if valid {
                if let Some(get_host) = (*browser).get_host {
                    let host = get_host(browser);
                    if !host.is_null() {
                        if let Some(send_cdp) = (*host).send_dev_tools_message {
                            let storage_types = if this.cache_only {
                                "appcache,cache_storage,service_workers,shader_cache"
                            } else if this.clear_cookies {
                                "all"
                            } else {
                                "appcache,cache_storage,file_systems,indexeddb,local_storage,service_workers,shader_cache,websql"
                            };
                            if !this.target_origins.is_empty() {
                                if this.clear_cache_and_storage {
                                    if this.cache_only {
                                        let cache_msg = br#"{"id":9101,"method":"Network.clearBrowserCache"}"#;
                                        send_cdp(host, cache_msg.as_ptr() as *const c_void, cache_msg.len());
                                    }
                                    for (idx, origin) in this.target_origins.iter().enumerate() {
                                        if origin.contains('*')
                                            || (!origin.starts_with("http://")
                                                && !origin.starts_with("https://"))
                                        {
                                            continue;
                                        }
                                        let payload = serde_json::json!({
                                            "id": 9104_i64.saturating_add(idx as i64),
                                            "method": "Storage.clearDataForOrigin",
                                            "params": {
                                                "origin": origin,
                                                "storageTypes": storage_types
                                            }
                                        })
                                        .to_string();
                                        send_cdp(
                                            host,
                                            payload.as_ptr() as *const c_void,
                                            payload.len(),
                                        );
                                    }
                                }
                            } else {
                                if this.clear_cache_and_storage {
                                    let cache_msg = br#"{"id":9101,"method":"Network.clearBrowserCache"}"#;
                                    send_cdp(host, cache_msg.as_ptr() as *const c_void, cache_msg.len());
                                    if !this.cache_only {
                                        let storage_msg = serde_json::json!({
                                            "id": 9102,
                                            "method": "Storage.clearDataForOrigin",
                                            "params": {
                                                "origin": "*",
                                                "storageTypes": storage_types
                                            }
                                        })
                                        .to_string();
                                        send_cdp(host, storage_msg.as_ptr() as *const c_void, storage_msg.len());
                                    }
                                }
                                if this.clear_cookies {
                                    let cookies_msg = br#"{"id":9103,"method":"Network.clearBrowserCookies"}"#;
                                    send_cdp(host, cookies_msg.as_ptr() as *const c_void, cookies_msg.len());
                                }
                            }
                        }
                        if let Some(rel) = (*host).base.release {
                            rel(&mut (*host).base);
                        }
                    }
                }
                if this.reload_after_clear_cache {
                    if let Some(reload_ic) = (*browser).reload_ignore_cache {
                        reload_ic(browser);
                    }
                }
            }
        }
    }
}

#[repr(C)]
struct AuroraRequestHandler {
    raw: CefRequestHandler,
    ref_count: AtomicUsize,
    resource_handler: *mut AuroraResourceRequestHandler,
}

impl AuroraRequestHandler {
    fn new_raw() -> *mut Self {
        let resource_handler = AuroraResourceRequestHandler::new_raw();
        Box::into_raw(Box::new(Self {
            raw: CefRequestHandler {
                base: CefBaseRefCounted {
                    size: std::mem::size_of::<CefRequestHandler>(),
                    add_ref: Some(rh_add_ref),
                    release: Some(rh_release),
                    has_one_ref: Some(rh_has_one_ref),
                    has_at_least_one_ref: Some(rh_has_at_least_one_ref),
                },
                on_before_browse: Some(rh_on_before_browse),
                on_open_urlfrom_tab: std::ptr::null(),
                get_resource_request_handler: Some(rh_get_resource_request_handler),
                get_auth_credentials: std::ptr::null(),
                on_certificate_error: Some(rh_on_certificate_error),
                on_select_client_certificate: std::ptr::null(),
                on_render_view_ready: std::ptr::null(),
                on_render_process_unresponsive: std::ptr::null(),
                on_render_process_responsive: std::ptr::null(),
                on_render_process_terminated: std::ptr::null(),
                on_document_available_in_main_frame: std::ptr::null(),
            },
            ref_count: AtomicUsize::new(1),
            resource_handler,
        }))
    }
}

unsafe extern "system" fn rh_get_resource_request_handler(
    self_: *mut CefRequestHandler,
    _browser: *mut CefBrowser,
    _frame: *mut CefFrame,
    _request: *mut CefRequest,
    _is_navigation: c_int,
    _is_download: c_int,
    _request_initiator: *const CefStringUtf16,
    _disable_default_handling: *mut c_int,
) -> *mut CefResourceRequestHandler {
    if self_.is_null() {
        return std::ptr::null_mut();
    }
    let this = &*(self_ as *const AuroraRequestHandler);
    if !this.resource_handler.is_null() {
        rrh_add_ref(&mut (*this.resource_handler).raw.base);
    }
    this.resource_handler as *mut CefResourceRequestHandler
}

unsafe extern "system" fn rh_add_ref(base: *mut CefBaseRefCounted) {
    if base.is_null() {
        return;
    }
    let this = &*(base as *const AuroraRequestHandler);
    this.ref_count.fetch_add(1, Ordering::Relaxed);
}

unsafe extern "system" fn rh_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut AuroraRequestHandler;
    if (*this).ref_count.fetch_sub(1, Ordering::Release) == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        let boxed = Box::from_raw(this);
        if !boxed.resource_handler.is_null() {
            rrh_release(&mut (*boxed.resource_handler).raw.base);
        }
        return 1;
    }
    0
}

unsafe extern "system" fn rh_has_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const AuroraRequestHandler);
    if this.ref_count.load(Ordering::Acquire) == 1 { 1 } else { 0 }
}

unsafe extern "system" fn rh_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const AuroraRequestHandler);
    if this.ref_count.load(Ordering::Acquire) > 0 { 1 } else { 0 }
}

fn friendly_external_app_label(scheme: &str) -> String {
    match scheme {
        "mailto" => "Email App".to_string(),
        "tel" | "callto" => "Phone / Calling App".to_string(),
        "sms" | "smsto" => "Messaging App".to_string(),
        "magnet" => "Torrent Client".to_string(),
        "vscode" | "vscode-insiders" => "Visual Studio Code".to_string(),
        "cursor" => "Cursor".to_string(),
        "jetbrains" => "JetBrains Toolbox".to_string(),
        "zoommtg" | "zoomus" => "Zoom".to_string(),
        "msteams" => "Microsoft Teams".to_string(),
        "slack" => "Slack".to_string(),
        "discord" => "Discord".to_string(),
        "tg" => "Telegram".to_string(),
        "whatsapp" => "WhatsApp".to_string(),
        "signal" => "Signal".to_string(),
        "spotify" => "Spotify".to_string(),
        "steam" => "Steam".to_string(),
        "epic" => "Epic Games Launcher".to_string(),
        "itms" | "itmss" | "itms-apps" => "Apple / iTunes".to_string(),
        "obsidian" => "Obsidian".to_string(),
        "notion" => "Notion".to_string(),
        "figma" => "Figma".to_string(),
        "linear" => "Linear".to_string(),
        "postman" => "Postman".to_string(),
        "ms-windows-store" => "Microsoft Store".to_string(),
        "ms-settings" => "Windows Settings".to_string(),
        "ms-word" => "Microsoft Word".to_string(),
        "ms-excel" => "Microsoft Excel".to_string(),
        "ms-powerpoint" => "Microsoft PowerPoint".to_string(),
        _ => format!("{} handler", scheme.to_ascii_uppercase()),
    }
}

pub fn classify_external_protocol_url(raw_url: &str) -> ExternalUrlAction {
    let trimmed = raw_url.trim();
    let Some((raw_scheme, rest)) = trimmed.split_once(':') else {
        return ExternalUrlAction::NotExternal;
    };
    let sbytes = raw_scheme.as_bytes();
    if sbytes.len() < 2
        || sbytes.len() > 32
        || !sbytes[0].is_ascii_alphabetic()
        || !sbytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(*b, b'+' | b'-' | b'.'))
    {
        return ExternalUrlAction::NotExternal;
    }
    let scheme = raw_scheme.to_ascii_lowercase();
    if matches!(
        scheme.as_str(),
        "http"
            | "https"
            | "ws"
            | "wss"
            | "about"
            | "data"
            | "blob"
            | "filesystem"
            | "devtools"
            | "chrome"
            | "chrome-extension"
            | "chrome-search"
            | "chrome-untrusted"
            | "isolated-app"
            | "view-source"
            | "aurora"
            | "edge"
            | "file"
            | "javascript"
            | "ftp"
            | "sftp"
    ) {
        return ExternalUrlAction::NotExternal;
    }
    if rest.trim().is_empty()
        || rest.trim() == "//"
        || trimmed.len() > 4096
        || trimmed.bytes().any(|b| b < 0x20 || b == 0x7F)
    {
        return ExternalUrlAction::BlockSilently;
    }
    if matches!(
        scheme.as_str(),
        "ms-msdt"
            | "search"
            | "search-ms"
            | "shell"
            | "cmd"
            | "powershell"
            | "pwsh"
            | "wscript"
            | "cscript"
            | "jscript"
            | "vbscript"
            | "hcp"
            | "its"
            | "mk"
            | "res"
            | "mhtml"
            | "jar"
            | "smb"
            | "ms-cxh"
            | "ms-cxh-full"
            | "ms-appinstaller"
            | "ldap"
            | "ldaps"
    ) {
        return ExternalUrlAction::BlockSilently;
    }
    ExternalUrlAction::External {
        app_label: friendly_external_app_label(&scheme),
        scheme,
        url: trimmed.to_string(),
    }
}

pub fn is_safe_external_protocol_uri(raw_url: &str) -> bool {
    matches!(
        classify_external_protocol_url(raw_url),
        ExternalUrlAction::External { .. }
    )
}

pub fn is_omnibox_external_protocol_input(raw_input: &str) -> bool {
    let trimmed = raw_input.trim();
    if trimmed.is_empty() || trimmed.contains(char::is_whitespace) {
        return false;
    }
    let Some((raw_scheme, rest)) = trimmed.split_once(':') else {
        return false;
    };
    let scheme = raw_scheme.to_ascii_lowercase();
    let has_authority_sep = rest.starts_with("//");
    let known_no_slash_scheme = matches!(
        scheme.as_str(),
        "mailto"
            | "tel"
            | "sms"
            | "smsto"
            | "callto"
            | "magnet"
            | "skype"
            | "facetime"
            | "itms"
            | "itmss"
            | "itms-apps"
            | "ms-settings"
            | "ms-windows-store"
            | "ms-word"
            | "ms-excel"
            | "ms-powerpoint"
    );
    if !has_authority_sep && !known_no_slash_scheme {
        return false;
    }
    !matches!(
        classify_external_protocol_url(trimmed),
        ExternalUrlAction::NotExternal
    )
}

fn external_protocol_allowlist_key(origin: &str, scheme: &str) -> Option<String> {
    let clean_origin = canonical_origin_key(origin);
    if clean_origin.starts_with("http://") || clean_origin.starts_with("https://") {
        Some(format!("{}|{}", clean_origin, scheme.to_ascii_lowercase()))
    } else {
        None
    }
}

unsafe fn handle_external_protocol_attempt(
    browser: *mut CefBrowser,
    raw_origin: &str,
    scheme: &str,
    clean_url: &str,
    app_label: &str,
) {
    let bptr = browser as usize;
    let origin = if let Some(key_origin) = Some(canonical_origin_key(raw_origin))
        .filter(|o| o.starts_with("http://") || o.starts_with("https://"))
    {
        key_origin
    } else {
        String::new()
    };

    if let Ok(mut shared) = shared_state().lock() {
        let now = std::time::Instant::now();
        shared
            .recent_external_triggers
            .retain(|_, ts| now.duration_since(*ts) < std::time::Duration::from_secs(3));
        let bid = cef_browser_id(browser);
        let match_ptr = canonical_browser_ptr(&shared, bid, bptr);
        let dedup_key = (match_ptr, clean_url.to_string());
        if let Some(prev) = shared.recent_external_triggers.get(&dedup_key) {
            if now.duration_since(*prev) < std::time::Duration::from_millis(1200) {
                return;
            }
        }
        shared.recent_external_triggers.insert(dedup_key, now);

        let tab_id = lookup_tab_id(&shared, bid, bptr).unwrap_or_else(|| "popup".to_string());
        let is_incognito = shared.is_incognito_window
            || shared.incognito_tabs.contains(&tab_id)
            || lookup_popup_ptr(&shared, bid, bptr)
                .and_then(|pptr| shared.popup_browsers.get(&pptr))
                .map(|p| p.is_incognito)
                .unwrap_or(false);

        if let Some(allow_key) = external_protocol_allowlist_key(&origin, scheme) {
            let already_allowed = if is_incognito {
                shared.incognito_external_protocols.contains(&allow_key)
            } else {
                shared.persistent_external_protocols.contains(&allow_key)
            };
            if already_allowed {
                shared.pending_external_launches.push(clean_url.to_string());
                return;
            }
        }

        if shared
            .pending_external_entries
            .values()
            .any(|e| e.browser_ptr == bptr && e.url == clean_url)
            || shared.pending_external_entries.len() >= 8
        {
            return;
        }

        let id = NEXT_EXT_PROTOCOL_PROMPT_ID.fetch_add(1, Ordering::Relaxed);
        let can_remember = !is_incognito && !origin.is_empty();
        shared.pending_external_entries.insert(
            id,
            PendingExternalProtocolEntry {
                tab_id: tab_id.clone(),
                browser_ptr: bptr,
                origin: origin.clone(),
                scheme: scheme.to_string(),
                url: clean_url.to_string(),
                is_incognito,
            },
        );
        shared
            .pending_external_prompts
            .push_back(ExternalProtocolPrompt {
                id,
                tab_id,
                scheme: scheme.to_string(),
                app_label: app_label.to_string(),
                origin,
                url: clean_url.to_string(),
                is_incognito,
                can_remember,
            });
    }
}

unsafe extern "system" fn rh_on_before_browse(
    _self: *mut CefRequestHandler,
    browser: *mut CefBrowser,
    frame: *mut CefFrame,
    request: *mut CefRequest,
    _user_gesture: c_int,
    is_redirect: c_int,
) -> c_int {
    if browser.is_null() || request.is_null() {
        return 0;
    }
    let url = if let Some(get_url) = (*request).get_url {
        consume_cef_userfree_string(get_url(request))
    } else {
        String::new()
    };
    if url.trim().is_empty() {
        return 0;
    }
    // HTTPS-Only Mode: upgrade non-redirect main-frame http:// navigations to https://
    // (skipping loopback, .local, raw IP addresses, and internal WebUI endpoints).
    if is_redirect == 0
        && !frame.is_null()
        && url.len() >= 7
        && url[..7].eq_ignore_ascii_case("http://")
        && !crate::modules::webui_server::is_webui_http_url(&url)
    {
        let is_main = (*frame).is_main.map(|f| f(frame) != 0).unwrap_or(false);
        if is_main && current_privacy_policy().https_only_mode {
            let host = extract_host_from_url(&url);
            let is_ip = host.starts_with('[') || host.parse::<std::net::IpAddr>().is_ok();
            if !host.is_empty() && !is_ip && !is_loopback_or_local_host(&host) {
                let upgraded = format!("https://{}", &url[7..]);
                if let Some(load_url) = (*frame).load_url {
                    let url_s = OwnedCefString::from_str(&upgraded);
                    load_url(frame, &url_s.raw);
                    return 1;
                }
            }
        }
    }
    match classify_external_protocol_url(&url) {
        ExternalUrlAction::NotExternal => 0,
        ExternalUrlAction::BlockSilently => 1,
        ExternalUrlAction::External {
            scheme,
            url: clean_url,
            app_label,
        } => {
            let mut origin = browser_current_origin_label(browser);
            if origin.is_empty() && !frame.is_null() {
                if let Some(get_frame_url) = (*frame).get_url {
                    let fu = consume_cef_userfree_string(get_frame_url(frame));
                    let lbl = extract_origin_label(&fu);
                    if !lbl.is_empty() && !lbl.starts_with(&format!("{}:", scheme)) {
                        origin = lbl;
                    }
                }
            }
            handle_external_protocol_attempt(browser, &origin, &scheme, &clean_url, &app_label);
            1
        }
    }
}

unsafe extern "system" fn rh_on_certificate_error(
    _self: *mut CefRequestHandler,
    browser: *mut CefBrowser,
    cert_error: c_int,
    request_url: *const CefStringUtf16,
    _ssl_info: *mut c_void,
    callback: *mut CefCallback,
) -> c_int {
    if browser.is_null() || callback.is_null() {
        return 0;
    }
    let url = cef_string_to_rust(request_url);
    let host = extract_host_from_url(&url);
    if host.is_empty() {
        return 0;
    }
    let bptr = browser as usize;

    let current_main_url = (*browser)
        .get_main_frame
        .and_then(|get_frame| {
            let frame = get_frame(browser);
            if frame.is_null() {
                None
            } else {
                let u = (*frame)
                    .get_url
                    .map(|gf| consume_cef_userfree_string(gf(frame)))
                    .unwrap_or_default();
                if let Some(rel) = (*frame).base.release {
                    rel(&mut (*frame).base);
                }
                Some(u)
            }
        })
        .unwrap_or_default();
    let is_loading_now = (*browser).is_loading.map(|f| f(browser) != 0).unwrap_or(true);

    if let Ok(mut shared) = shared_state().lock() {
        if shared.allowed_insecure_hosts.contains(&host) {
            if let Some(cont_fn) = (*callback).cont {
                cont_fn(callback);
            }
            return 1;
        }
        // Silently block untrusted third-party subresources once the page is already idle.
        let main_host = extract_host_from_url(&current_main_url);
        if !is_loading_now && !main_host.is_empty() && main_host != host {
            return 0;
        }
        let bid = cef_browser_id(browser);
        let tab_id = lookup_tab_id(&shared, bid, bptr).unwrap_or_else(|| "popup".to_string());
        let already_prompting_host = shared
            .pending_cert_callbacks
            .values()
            .any(|e| e.host == host);
        if let Some(add_ref) = (*callback).base.add_ref {
            add_ref(&mut (*callback).base);
        }
        let id = NEXT_CERT_PROMPT_ID.fetch_add(1, Ordering::Relaxed);
        let (_, _, err_label) = describe_net_error(cert_error, "");
        shared.pending_cert_callbacks.insert(
            id,
            PendingCertCallbackEntry {
                tab_id: tab_id.clone(),
                browser_ptr: bptr,
                host: host.clone(),
                callback_ptr: callback as usize,
            },
        );
        if !already_prompting_host {
            shared.pending_cert_prompts.push_back(CertErrorPrompt {
                id,
                tab_id,
                url,
                host,
                error_code: cert_error,
                error_label: format!("{} ({})", err_label, cert_error),
            });
        }
        return 1;
    }
    0
}

#[repr(C)]
struct AuroraJSDialogHandler {
    raw: CefJSDialogHandler,
    ref_count: AtomicUsize,
}

impl AuroraJSDialogHandler {
    fn new_raw() -> *mut Self {
        Box::into_raw(Box::new(Self {
            raw: CefJSDialogHandler {
                base: CefBaseRefCounted {
                    size: std::mem::size_of::<CefJSDialogHandler>(),
                    add_ref: Some(jsd_add_ref),
                    release: Some(jsd_release),
                    has_one_ref: Some(jsd_has_one_ref),
                    has_at_least_one_ref: Some(jsd_has_at_least_one_ref),
                },
                on_jsdialog: Some(jsd_on_jsdialog),
                on_before_unload_dialog: Some(jsd_on_before_unload_dialog),
                on_reset_dialog_state: Some(jsd_on_reset_dialog_state),
                on_dialog_closed: Some(jsd_on_dialog_closed),
            },
            ref_count: AtomicUsize::new(1),
        }))
    }
}

unsafe extern "system" fn jsd_add_ref(base: *mut CefBaseRefCounted) {
    if base.is_null() {
        return;
    }
    let this = &*(base as *const AuroraJSDialogHandler);
    this.ref_count.fetch_add(1, Ordering::Relaxed);
}

unsafe extern "system" fn jsd_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut AuroraJSDialogHandler;
    if (*this).ref_count.fetch_sub(1, Ordering::Release) == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this));
        return 1;
    }
    0
}

unsafe extern "system" fn jsd_has_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const AuroraJSDialogHandler);
    if this.ref_count.load(Ordering::Acquire) == 1 { 1 } else { 0 }
}

unsafe extern "system" fn jsd_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const AuroraJSDialogHandler);
    if this.ref_count.load(Ordering::Acquire) > 0 { 1 } else { 0 }
}

unsafe fn browser_current_origin_label(browser: *mut CefBrowser) -> String {
    if browser.is_null() {
        return String::new();
    }
    let url = (*browser)
        .get_main_frame
        .and_then(|get_frame| {
            let frame = get_frame(browser);
            if frame.is_null() {
                None
            } else {
                let u = (*frame)
                    .get_url
                    .map(|gf| consume_cef_userfree_string(gf(frame)))
                    .unwrap_or_default();
                if let Some(rel) = (*frame).base.release {
                    rel(&mut (*frame).base);
                }
                Some(u)
            }
        })
        .unwrap_or_default();
    extract_origin_label(&url)
}

unsafe extern "system" fn jsd_on_jsdialog(
    _self: *mut CefJSDialogHandler,
    browser: *mut CefBrowser,
    origin_url: *const CefStringUtf16,
    dialog_type: c_int,
    message_text: *const CefStringUtf16,
    default_prompt_text: *const CefStringUtf16,
    callback: *mut CefJSDialogCallback,
    suppress_message: *mut c_int,
) -> c_int {
    if browser.is_null() || callback.is_null() {
        return 0;
    }
    let bptr = browser as usize;
    let origin_raw = cef_string_to_rust(origin_url);
    let mut origin = extract_origin_label(&origin_raw);
    if origin.is_empty() {
        origin = browser_current_origin_label(browser);
    }
    let message = cef_string_to_rust(message_text);
    let default_text = cef_string_to_rust(default_prompt_text);
    let kind = match dialog_type {
        JSDIALOGTYPE_CONFIRM => "confirm",
        JSDIALOGTYPE_PROMPT => "prompt",
        JSDIALOGTYPE_ALERT => "alert",
        _ => "alert",
    };

    if let Ok(mut shared) = shared_state().lock() {
        let bid = cef_browser_id(browser);
        let match_ptr = canonical_browser_ptr(&shared, bid, bptr);
        if shared.suppressed_js_browsers.contains(&bptr)
            || shared.suppressed_js_browsers.contains(&match_ptr)
        {
            if !suppress_message.is_null() {
                *suppress_message = 1;
            }
            return 0;
        }
        let count_entry = shared
            .js_dialog_counts_by_browser
            .entry(match_ptr)
            .or_insert(0);
        *count_entry = count_entry.saturating_add(1);
        let can_suppress = *count_entry >= 2;
        let tab_id = lookup_tab_id(&shared, bid, bptr).unwrap_or_else(|| "popup".to_string());
        if let Some(add_ref) = (*callback).base.add_ref {
            add_ref(&mut (*callback).base);
        }
        let id = NEXT_JS_DIALOG_ID.fetch_add(1, Ordering::Relaxed);
        let host = extract_host_from_url(&origin);
        let title_label = if !host.is_empty() {
            format!("{} says", host)
        } else if !origin.is_empty() {
            format!("{} says", origin)
        } else {
            "This page says".to_string()
        };
        shared.pending_js_callbacks.insert(
            id,
            PendingJsDialogCallbackEntry {
                tab_id: tab_id.clone(),
                browser_ptr: bptr,
                callback_ptr: callback as usize,
            },
        );
        shared.pending_js_dialogs.push_back(JsDialogPrompt {
            id,
            tab_id,
            kind: kind.to_string(),
            title: title_label,
            origin,
            message,
            default_text,
            can_suppress,
        });
        return 1;
    }
    0
}

unsafe extern "system" fn jsd_on_before_unload_dialog(
    _self: *mut CefJSDialogHandler,
    browser: *mut CefBrowser,
    message_text: *const CefStringUtf16,
    is_reload: c_int,
    callback: *mut CefJSDialogCallback,
) -> c_int {
    if browser.is_null() || callback.is_null() {
        return 0;
    }
    let bptr = browser as usize;
    let origin = browser_current_origin_label(browser);
    let raw_msg = cef_string_to_rust(message_text);
    let message = if raw_msg.trim().is_empty() {
        "Changes you made may not be saved.".to_string()
    } else {
        raw_msg
    };
    let title = if is_reload != 0 {
        "Reload site?".to_string()
    } else {
        "Leave site?".to_string()
    };
    if let Ok(mut shared) = shared_state().lock() {
        let bid = cef_browser_id(browser);
        let tab_id = lookup_tab_id(&shared, bid, bptr).unwrap_or_else(|| "popup".to_string());
        if let Some(add_ref) = (*callback).base.add_ref {
            add_ref(&mut (*callback).base);
        }
        let id = NEXT_JS_DIALOG_ID.fetch_add(1, Ordering::Relaxed);
        shared.pending_js_callbacks.insert(
            id,
            PendingJsDialogCallbackEntry {
                tab_id: tab_id.clone(),
                browser_ptr: bptr,
                callback_ptr: callback as usize,
            },
        );
        shared.pending_js_dialogs.push_back(JsDialogPrompt {
            id,
            tab_id,
            kind: "beforeunload".to_string(),
            title,
            origin,
            message,
            default_text: String::new(),
            can_suppress: false,
        });
        return 1;
    }
    0
}

unsafe extern "system" fn jsd_on_reset_dialog_state(
    _self: *mut CefJSDialogHandler,
    browser: *mut CefBrowser,
) {
    if browser.is_null() {
        return;
    }
    let bptr = browser as usize;
    let bid = cef_browser_id(browser);
    let orphaned_cbs: Vec<usize> = if let Ok(mut shared) = shared_state().lock() {
        let match_ptr = canonical_browser_ptr(&shared, bid, bptr);
        shared.js_dialog_counts_by_browser.remove(&bptr);
        shared.js_dialog_counts_by_browser.remove(&match_ptr);
        shared.suppressed_js_browsers.remove(&bptr);
        shared.suppressed_js_browsers.remove(&match_ptr);
        let drop_ids: Vec<u64> = shared
            .pending_js_callbacks
            .iter()
            .filter(|(_, e)| e.browser_ptr == bptr || e.browser_ptr == match_ptr)
            .map(|(&id, _)| id)
            .collect();
        let mut cbs = Vec::with_capacity(drop_ids.len());
        for id in drop_ids {
            if let Some(entry) = shared.pending_js_callbacks.remove(&id) {
                cbs.push(entry.callback_ptr);
            }
            shared.cancelled_js_dialog_ids.push(id);
        }
        let st = &mut *shared;
        let keep = &st.pending_js_callbacks;
        st.pending_js_dialogs
            .retain(|p| keep.contains_key(&p.id));
        cbs
    } else {
        Vec::new()
    };
    for cb_ptr in orphaned_cbs {
        let cb = cb_ptr as *mut CefJSDialogCallback;
        if !cb.is_null() {
            if let Some(cont_fn) = (*cb).cont {
                cont_fn(cb, 0, std::ptr::null());
            }
            if let Some(rel) = (*cb).base.release {
                rel(&mut (*cb).base);
            }
        }
    }
}

unsafe extern "system" fn jsd_on_dialog_closed(
    _self: *mut CefJSDialogHandler,
    _browser: *mut CefBrowser,
) {
}

unsafe fn dismiss_and_release_permission_callback(
    kind: PermissionCallbackKind,
    cb_ptr: usize,
) {
    if cb_ptr == 0 {
        return;
    }
    match kind {
        PermissionCallbackKind::Media { .. } => {
            let cb = cb_ptr as *mut CefMediaAccessCallback;
            if let Some(cancel_fn) = (*cb).cancel {
                cancel_fn(cb);
            }
            if let Some(rel) = (*cb).base.release {
                rel(&mut (*cb).base);
            }
        }
        PermissionCallbackKind::Prompt => {
            let cb = cb_ptr as *mut CefPermissionPromptCallback;
            if let Some(cont_fn) = (*cb).cont {
                cont_fn(cb, CEF_PERMISSION_RESULT_DISMISS);
            }
            if let Some(rel) = (*cb).base.release {
                rel(&mut (*cb).base);
            }
        }
    }
}

fn canonical_origin_key(raw: &str) -> String {
    let label = extract_origin_label(raw);
    if !label.is_empty() {
        return label.to_ascii_lowercase();
    }
    raw.trim().to_ascii_lowercase()
}

fn format_permission_list(labels: &[&str]) -> String {
    match labels.len() {
        0 => "Site Permission".to_string(),
        1 => labels[0].to_string(),
        2 => format!("{} and {}", labels[0], labels[1]),
        _ => {
            let head = labels[..labels.len() - 1].join(", ");
            format!("{}, and {}", head, labels[labels.len() - 1])
        }
    }
}

fn describe_media_permissions(mask: u32) -> (Vec<String>, String, String, String, bool) {
    let mut keys = Vec::new();
    let mut labels = Vec::new();
    let mut category = "media";
    let has_cam = (mask & CEF_MEDIA_PERMISSION_DEVICE_VIDEO_CAPTURE) != 0;
    let has_mic = (mask & CEF_MEDIA_PERMISSION_DEVICE_AUDIO_CAPTURE) != 0;
    let has_screen = (mask
        & (CEF_MEDIA_PERMISSION_DESKTOP_VIDEO_CAPTURE | CEF_MEDIA_PERMISSION_DESKTOP_AUDIO_CAPTURE))
        != 0;
    if has_cam {
        keys.push("camera".to_string());
        labels.push("Camera");
    }
    if has_mic {
        keys.push("microphone".to_string());
        labels.push("Microphone");
    }
    if has_screen {
        keys.push("screen_share".to_string());
        labels.push("Screen Sharing");
        category = "screen";
    }
    if keys.is_empty() {
        keys.push("media".to_string());
        labels.push("Media Devices");
    }
    let joined = format_permission_list(&labels);
    let summary = format!("Use your {}", joined);
    let detail = if has_screen {
        "Allow this site to view and capture content from your screen or audio?".to_string()
    } else if has_cam && has_mic {
        "Allow this site to access your camera and microphone?".to_string()
    } else if has_cam {
        "Allow this site to access your camera?".to_string()
    } else if has_mic {
        "Allow this site to access your microphone?".to_string()
    } else {
        "Allow this site to access your requested media devices?".to_string()
    };
    (keys, summary, detail, category.to_string(), !has_screen)
}

fn describe_prompt_permissions(mask: u32) -> (Vec<String>, String, String, String, bool) {
    let mut keys = Vec::new();
    let mut labels = Vec::new();
    let mut category = "permission";

    if (mask & (CEF_PERMISSION_TYPE_CAMERA_STREAM | CEF_PERMISSION_TYPE_CAMERA_PAN_TILT_ZOOM)) != 0
    {
        keys.push("camera".to_string());
        labels.push("Camera");
        category = "media";
    }
    if (mask & CEF_PERMISSION_TYPE_MIC_STREAM) != 0 {
        keys.push("microphone".to_string());
        labels.push("Microphone");
        category = "media";
    }
    if (mask & CEF_PERMISSION_TYPE_GEOLOCATION) != 0 {
        keys.push("geolocation".to_string());
        labels.push("Location");
        if category == "permission" {
            category = "location";
        }
    }
    if (mask & CEF_PERMISSION_TYPE_NOTIFICATIONS) != 0 {
        keys.push("notifications".to_string());
        labels.push("Notifications");
        if category == "permission" {
            category = "notifications";
        }
    }
    if (mask & CEF_PERMISSION_TYPE_CLIPBOARD) != 0 {
        keys.push("clipboard".to_string());
        labels.push("Clipboard");
        if category == "permission" {
            category = "clipboard";
        }
    }
    if (mask & CEF_PERMISSION_TYPE_MULTIPLE_DOWNLOADS) != 0 {
        keys.push("multiple_downloads".to_string());
        labels.push("Multiple File Downloads");
        if category == "permission" {
            category = "downloads";
        }
    }
    if (mask & CEF_PERMISSION_TYPE_LOCAL_FONTS) != 0 {
        keys.push("local_fonts".to_string());
        labels.push("Local Fonts");
    }
    if (mask & CEF_PERMISSION_TYPE_IDLE_DETECTION) != 0 {
        keys.push("idle_detection".to_string());
        labels.push("Device Activity");
    }
    if (mask & CEF_PERMISSION_TYPE_MIDI_SYSEX) != 0 {
        keys.push("midi".to_string());
        labels.push("MIDI Devices");
    }
    if (mask & (CEF_PERMISSION_TYPE_STORAGE_ACCESS | CEF_PERMISSION_TYPE_TOP_LEVEL_STORAGE_ACCESS))
        != 0
    {
        keys.push("storage_access".to_string());
        labels.push("Embedded Cookies & Storage");
    }
    if (mask & CEF_PERMISSION_TYPE_WINDOW_MANAGEMENT) != 0 {
        keys.push("window_management".to_string());
        labels.push("Window Placement");
        if category == "permission" {
            category = "screen";
        }
    }
    if (mask
        & (CEF_PERMISSION_TYPE_AR_SESSION
            | CEF_PERMISSION_TYPE_VR_SESSION
            | CEF_PERMISSION_TYPE_HAND_TRACKING))
        != 0
    {
        keys.push("xr_sensors".to_string());
        labels.push("VR / AR Sensors");
    }
    if keys.is_empty() {
        keys.push("site_permission".to_string());
        labels.push("Site Feature Access");
    }

    let joined = format_permission_list(&labels);
    let summary = if keys.as_slice() == ["notifications"] {
        "Show notifications".to_string()
    } else if keys.as_slice() == ["geolocation"] {
        "Know your location".to_string()
    } else if keys.as_slice() == ["clipboard"] {
        "See text & images copied to clipboard".to_string()
    } else if keys.as_slice() == ["multiple_downloads"] {
        "Download multiple files".to_string()
    } else {
        format!("Access {}", joined)
    };
    let detail = match keys.as_slice() {
        [k] if k == "geolocation" => {
            "Allow this site to request your geographic location?".to_string()
        }
        [k] if k == "notifications" => {
            "Allow this site to display desktop notifications?".to_string()
        }
        [k] if k == "clipboard" => {
            "Allow this site to read text and images stored on your clipboard?".to_string()
        }
        [k] if k == "multiple_downloads" => {
            "Allow this site to automatically start multiple file downloads?".to_string()
        }
        _ => format!("Allow this site to use {}?", joined),
    };
    (keys, summary, detail, category.to_string(), true)
}

fn lookup_stored_permission(
    shared: &CefRuntimeShared,
    is_incognito: bool,
    origin: &str,
    keys: &[String],
) -> Option<bool> {
    if origin.is_empty() || keys.is_empty() {
        return None;
    }
    let store = if is_incognito {
        &shared.incognito_site_permissions
    } else {
        &shared.persistent_site_permissions
    };
    let site_map = store.get(origin)?;
    if keys
        .iter()
        .any(|k| site_map.get(k).map(|v| v == "block").unwrap_or(false))
    {
        return Some(false);
    }
    if keys
        .iter()
        .all(|k| site_map.get(k).map(|v| v == "allow").unwrap_or(false))
    {
        return Some(true);
    }
    None
}

#[repr(C)]
struct AuroraPermissionHandler {
    raw: CefPermissionHandler,
    ref_count: AtomicUsize,
}

impl AuroraPermissionHandler {
    fn new_raw() -> *mut Self {
        Box::into_raw(Box::new(Self {
            raw: CefPermissionHandler {
                base: CefBaseRefCounted {
                    size: std::mem::size_of::<CefPermissionHandler>(),
                    add_ref: Some(ph_add_ref),
                    release: Some(ph_release),
                    has_one_ref: Some(ph_has_one_ref),
                    has_at_least_one_ref: Some(ph_has_at_least_one_ref),
                },
                on_request_media_access_permission: Some(ph_on_request_media_access_permission),
                on_show_permission_prompt: Some(ph_on_show_permission_prompt),
                on_dismiss_permission_prompt: Some(ph_on_dismiss_permission_prompt),
            },
            ref_count: AtomicUsize::new(1),
        }))
    }
}

unsafe extern "system" fn ph_add_ref(base: *mut CefBaseRefCounted) {
    if base.is_null() {
        return;
    }
    let this = &*(base as *const AuroraPermissionHandler);
    this.ref_count.fetch_add(1, Ordering::Relaxed);
}

unsafe extern "system" fn ph_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut AuroraPermissionHandler;
    if (*this).ref_count.fetch_sub(1, Ordering::Release) == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this));
        return 1;
    }
    0
}

unsafe extern "system" fn ph_has_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const AuroraPermissionHandler);
    if this.ref_count.load(Ordering::Acquire) == 1 { 1 } else { 0 }
}

unsafe extern "system" fn ph_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const AuroraPermissionHandler);
    if this.ref_count.load(Ordering::Acquire) > 0 { 1 } else { 0 }
}

unsafe extern "system" fn ph_on_request_media_access_permission(
    _self: *mut CefPermissionHandler,
    browser: *mut CefBrowser,
    _frame: *mut CefFrame,
    requesting_origin: *const CefStringUtf16,
    requested_permissions: u32,
    callback: *mut CefMediaAccessCallback,
) -> c_int {
    if browser.is_null() || callback.is_null() || requested_permissions == 0 {
        return 0;
    }
    let bptr = browser as usize;
    let raw_origin = cef_string_to_rust(requesting_origin);
    let fallback_origin = if raw_origin.trim().is_empty() {
        browser_current_origin_label(browser)
    } else {
        raw_origin
    };
    let origin = canonical_origin_key(&fallback_origin);
    if origin.is_empty() {
        return 0;
    }
    let (perm_keys, summary, detail, category, can_remember_default) =
        describe_media_permissions(requested_permissions);

    let immediate_decision = if let Ok(mut shared) = shared_state().lock() {
        let bid = cef_browser_id(browser);
        let tab_id = lookup_tab_id(&shared, bid, bptr).unwrap_or_else(|| "popup".to_string());
        let is_incognito = shared.is_incognito_window
            || shared.incognito_tabs.contains(&tab_id)
            || lookup_popup_ptr(&shared, bid, bptr)
                .and_then(|pptr| shared.popup_browsers.get(&pptr))
                .map(|p| p.is_incognito)
                .unwrap_or(false);

        if let Some(decision) = lookup_stored_permission(&shared, is_incognito, &origin, &perm_keys)
        {
            Some(decision)
        } else {
            if let Some(add_ref) = (*callback).base.add_ref {
                add_ref(&mut (*callback).base);
            }
            let id = NEXT_PERMISSION_PROMPT_ID.fetch_add(1, Ordering::Relaxed);
            shared.pending_permission_callbacks.insert(
                id,
                PendingPermissionCallbackEntry {
                    tab_id: tab_id.clone(),
                    browser_ptr: bptr,
                    origin: origin.clone(),
                    perm_keys,
                    is_incognito,
                    cef_prompt_id: None,
                    kind: PermissionCallbackKind::Media {
                        requested_mask: requested_permissions,
                    },
                    callback_ptr: callback as usize,
                },
            );
            shared.pending_permission_prompts.push_back(SitePermissionPrompt {
                id,
                tab_id,
                origin,
                summary,
                detail,
                category,
                is_incognito,
                can_remember_default: can_remember_default && !is_incognito,
            });
            return 1;
        }
    } else {
        None
    };

    if let Some(allowed) = immediate_decision {
        if allowed {
            if let Some(cont_fn) = (*callback).cont {
                cont_fn(callback, requested_permissions);
            }
        } else if let Some(cancel_fn) = (*callback).cancel {
            cancel_fn(callback);
        }
        return 1;
    }
    0
}

unsafe extern "system" fn ph_on_show_permission_prompt(
    _self: *mut CefPermissionHandler,
    browser: *mut CefBrowser,
    prompt_id: u64,
    requesting_origin: *const CefStringUtf16,
    requested_permissions: u32,
    callback: *mut CefPermissionPromptCallback,
) -> c_int {
    if browser.is_null() || callback.is_null() || requested_permissions == 0 {
        return 0;
    }
    let bptr = browser as usize;
    let raw_origin = cef_string_to_rust(requesting_origin);
    let fallback_origin = if raw_origin.trim().is_empty() {
        browser_current_origin_label(browser)
    } else {
        raw_origin
    };
    let origin = canonical_origin_key(&fallback_origin);
    if origin.is_empty() {
        return 0;
    }
    let (perm_keys, summary, detail, category, can_remember_default) =
        describe_prompt_permissions(requested_permissions);

    let immediate_decision = if let Ok(mut shared) = shared_state().lock() {
        let bid = cef_browser_id(browser);
        let tab_id = lookup_tab_id(&shared, bid, bptr).unwrap_or_else(|| "popup".to_string());
        let is_incognito = shared.is_incognito_window
            || shared.incognito_tabs.contains(&tab_id)
            || lookup_popup_ptr(&shared, bid, bptr)
                .and_then(|pptr| shared.popup_browsers.get(&pptr))
                .map(|p| p.is_incognito)
                .unwrap_or(false);

        if let Some(decision) = lookup_stored_permission(&shared, is_incognito, &origin, &perm_keys)
        {
            Some(decision)
        } else {
            if let Some(add_ref) = (*callback).base.add_ref {
                add_ref(&mut (*callback).base);
            }
            let id = NEXT_PERMISSION_PROMPT_ID.fetch_add(1, Ordering::Relaxed);
            shared.pending_permission_callbacks.insert(
                id,
                PendingPermissionCallbackEntry {
                    tab_id: tab_id.clone(),
                    browser_ptr: bptr,
                    origin: origin.clone(),
                    perm_keys,
                    is_incognito,
                    cef_prompt_id: Some(prompt_id),
                    kind: PermissionCallbackKind::Prompt,
                    callback_ptr: callback as usize,
                },
            );
            shared.pending_permission_prompts.push_back(SitePermissionPrompt {
                id,
                tab_id,
                origin,
                summary,
                detail,
                category,
                is_incognito,
                can_remember_default: can_remember_default && !is_incognito,
            });
            return 1;
        }
    } else {
        None
    };

    if let Some(allowed) = immediate_decision {
        if let Some(cont_fn) = (*callback).cont {
            cont_fn(
                callback,
                if allowed {
                    CEF_PERMISSION_RESULT_ACCEPT
                } else {
                    CEF_PERMISSION_RESULT_DENY
                },
            );
        }
        return 1;
    }
    0
}

unsafe extern "system" fn ph_on_dismiss_permission_prompt(
    _self: *mut CefPermissionHandler,
    browser: *mut CefBrowser,
    prompt_id: u64,
    _result: c_int,
) {
    if browser.is_null() {
        return;
    }
    let bptr = browser as usize;
    let dismissed_cbs: Vec<usize> = if let Ok(mut shared) = shared_state().lock() {
        let drop_ids: Vec<u64> = shared
            .pending_permission_callbacks
            .iter()
            .filter(|(_, e)| e.browser_ptr == bptr && e.cef_prompt_id == Some(prompt_id))
            .map(|(&id, _)| id)
            .collect();
        let mut cbs = Vec::with_capacity(drop_ids.len());
        for id in drop_ids {
            if let Some(entry) = shared.pending_permission_callbacks.remove(&id) {
                cbs.push(entry.callback_ptr);
            }
            shared.cancelled_permission_prompt_ids.push(id);
        }
        let st = &mut *shared;
        let keep = &st.pending_permission_callbacks;
        st.pending_permission_prompts
            .retain(|p| keep.contains_key(&p.id));
        cbs
    } else {
        Vec::new()
    };
    for cb_ptr in dismissed_cbs {
        let cb = cb_ptr as *mut CefPermissionPromptCallback;
        if !cb.is_null() {
            if let Some(rel) = (*cb).base.release {
                rel(&mut (*cb).base);
            }
        }
    }
}

#[repr(C)]
struct AuroraClient {
    raw: CefClient,
    ref_count: AtomicUsize,
    life_span: *mut AuroraLifeSpanHandler,
    display: *mut AuroraDisplayHandler,
    load: *mut AuroraLoadHandler,
    context_menu: *mut AuroraContextMenuHandler,
    download_handler: *mut AuroraDownloadHandler,
    find_handler: *mut AuroraFindHandler,
    focus_handler: *mut AuroraFocusHandler,
    permission_handler: *mut AuroraPermissionHandler,
    jsdialog_handler: *mut AuroraJSDialogHandler,
    keyboard_handler: *mut AuroraKeyboardHandler,
    request_handler: *mut AuroraRequestHandler,
}

impl AuroraClient {
    fn new_raw(tab_id: String) -> *mut CefClient {
        Self::new_raw_with_options(tab_id, false, true)
    }

    fn new_raw_with_options(
        tab_id: String,
        is_incognito: bool,
        initially_visible: bool,
    ) -> *mut CefClient {
        let life_span = AuroraLifeSpanHandler::new_raw(tab_id, is_incognito, initially_visible);
        let display = AuroraDisplayHandler::new_raw();
        let load = AuroraLoadHandler::new_raw();
        let context_menu = AuroraContextMenuHandler::new_raw();
        let download_handler = AuroraDownloadHandler::new_raw();
        let find_handler = AuroraFindHandler::new_raw();
        let focus_handler = AuroraFocusHandler::new_raw();
        let permission_handler = AuroraPermissionHandler::new_raw();
        let jsdialog_handler = AuroraJSDialogHandler::new_raw();
        let keyboard_handler = AuroraKeyboardHandler::new_raw();
        let request_handler = AuroraRequestHandler::new_raw();
        let boxed = Box::new(Self {
            raw: CefClient {
                base: CefBaseRefCounted {
                    size: std::mem::size_of::<CefClient>(),
                    add_ref: Some(client_add_ref),
                    release: Some(client_release),
                    has_one_ref: Some(client_has_one_ref),
                    has_at_least_one_ref: Some(client_has_at_least_one_ref),
                },
                get_audio_handler: std::ptr::null(),
                get_command_handler: std::ptr::null(),
                get_context_menu_handler: Some(client_get_context_menu_handler),
                get_dialog_handler: std::ptr::null(),
                get_display_handler: Some(client_get_display_handler),
                get_download_handler: Some(client_get_download_handler),
                get_drag_handler: std::ptr::null(),
                get_find_handler: Some(client_get_find_handler),
                get_focus_handler: Some(client_get_focus_handler),
                get_frame_handler: std::ptr::null(),
                get_permission_handler: Some(client_get_permission_handler),
                get_jsdialog_handler: Some(client_get_jsdialog_handler),
                get_keyboard_handler: Some(client_get_keyboard_handler),
                get_life_span_handler: Some(client_get_life_span_handler),
                get_load_handler: Some(client_get_load_handler),
                get_print_handler: std::ptr::null(),
                get_render_handler: std::ptr::null(),
                get_request_handler: Some(client_get_request_handler),
                on_process_message_received: std::ptr::null(),
            },
            ref_count: AtomicUsize::new(1),
            life_span,
            display,
            load,
            context_menu,
            download_handler,
            find_handler,
            focus_handler,
            permission_handler,
            jsdialog_handler,
            keyboard_handler,
            request_handler,
        });
        Box::into_raw(boxed) as *mut CefClient
    }
}

unsafe extern "system" fn client_add_ref(base: *mut CefBaseRefCounted) {
    if base.is_null() {
        return;
    }
    let this = &*(base as *const AuroraClient);
    this.ref_count.fetch_add(1, Ordering::Relaxed);
}

unsafe extern "system" fn client_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut AuroraClient;
    if (*this).ref_count.fetch_sub(1, Ordering::Release) == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        let boxed = Box::from_raw(this);
        if !boxed.life_span.is_null() {
            lsh_release(&mut (*boxed.life_span).raw.base);
        }
        if !boxed.display.is_null() {
            dh_release(&mut (*boxed.display).raw.base);
        }
        if !boxed.load.is_null() {
            lh_release(&mut (*boxed.load).raw.base);
        }
        if !boxed.context_menu.is_null() {
            cmh_release(&mut (*boxed.context_menu).raw.base);
        }
        if !boxed.download_handler.is_null() {
            dlh_release(&mut (*boxed.download_handler).raw.base);
        }
        if !boxed.find_handler.is_null() {
            fh_release(&mut (*boxed.find_handler).raw.base);
        }
        if !boxed.focus_handler.is_null() {
            fch_release(&mut (*boxed.focus_handler).raw.base);
        }
        if !boxed.permission_handler.is_null() {
            ph_release(&mut (*boxed.permission_handler).raw.base);
        }
        if !boxed.jsdialog_handler.is_null() {
            jsd_release(&mut (*boxed.jsdialog_handler).raw.base);
        }
        if !boxed.keyboard_handler.is_null() {
            kh_release(&mut (*boxed.keyboard_handler).raw.base);
        }
        if !boxed.request_handler.is_null() {
            rh_release(&mut (*boxed.request_handler).raw.base);
        }
        return 1;
    }
    0
}

unsafe extern "system" fn client_has_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const AuroraClient);
    if this.ref_count.load(Ordering::Acquire) == 1 { 1 } else { 0 }
}

unsafe extern "system" fn client_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const AuroraClient);
    if this.ref_count.load(Ordering::Acquire) > 0 { 1 } else { 0 }
}

unsafe extern "system" fn client_get_permission_handler(
    self_: *mut CefClient,
) -> *mut CefPermissionHandler {
    if self_.is_null() {
        return std::ptr::null_mut();
    }
    let this = &*(self_ as *const AuroraClient);
    if !this.permission_handler.is_null() {
        ph_add_ref(&mut (*this.permission_handler).raw.base);
    }
    this.permission_handler as *mut CefPermissionHandler
}

unsafe extern "system" fn client_get_jsdialog_handler(
    self_: *mut CefClient,
) -> *mut CefJSDialogHandler {
    if self_.is_null() {
        return std::ptr::null_mut();
    }
    let this = &*(self_ as *const AuroraClient);
    if !this.jsdialog_handler.is_null() {
        jsd_add_ref(&mut (*this.jsdialog_handler).raw.base);
    }
    this.jsdialog_handler as *mut CefJSDialogHandler
}

unsafe extern "system" fn client_get_focus_handler(self_: *mut CefClient) -> *mut CefFocusHandler {
    if self_.is_null() {
        return std::ptr::null_mut();
    }
    let this = &*(self_ as *const AuroraClient);
    if !this.focus_handler.is_null() {
        fch_add_ref(&mut (*this.focus_handler).raw.base);
    }
    this.focus_handler as *mut CefFocusHandler
}

unsafe extern "system" fn client_get_keyboard_handler(
    self_: *mut CefClient,
) -> *mut CefKeyboardHandler {
    if self_.is_null() {
        return std::ptr::null_mut();
    }
    let this = &*(self_ as *const AuroraClient);
    if !this.keyboard_handler.is_null() {
        kh_add_ref(&mut (*this.keyboard_handler).raw.base);
    }
    this.keyboard_handler as *mut CefKeyboardHandler
}

unsafe extern "system" fn client_get_download_handler(
    self_: *mut CefClient,
) -> *mut CefDownloadHandler {
    if self_.is_null() {
        return std::ptr::null_mut();
    }
    let this = &*(self_ as *const AuroraClient);
    if !this.download_handler.is_null() {
        dlh_add_ref(&mut (*this.download_handler).raw.base);
    }
    this.download_handler as *mut CefDownloadHandler
}

unsafe extern "system" fn client_get_context_menu_handler(
    self_: *mut CefClient,
) -> *mut CefContextMenuHandler {
    if self_.is_null() {
        return std::ptr::null_mut();
    }
    let this = &*(self_ as *const AuroraClient);
    if !this.context_menu.is_null() {
        cmh_add_ref(&mut (*this.context_menu).raw.base);
    }
    this.context_menu as *mut CefContextMenuHandler
}

unsafe extern "system" fn client_get_find_handler(self_: *mut CefClient) -> *mut CefFindHandler {
    if self_.is_null() {
        return std::ptr::null_mut();
    }
    let this = &*(self_ as *const AuroraClient);
    if !this.find_handler.is_null() {
        fh_add_ref(&mut (*this.find_handler).raw.base);
    }
    this.find_handler as *mut CefFindHandler
}

unsafe extern "system" fn client_get_life_span_handler(
    self_: *mut CefClient,
) -> *mut CefLifeSpanHandler {
    if self_.is_null() {
        return std::ptr::null_mut();
    }
    let this = &*(self_ as *const AuroraClient);
    if !this.life_span.is_null() {
        lsh_add_ref(&mut (*this.life_span).raw.base);
    }
    this.life_span as *mut CefLifeSpanHandler
}

unsafe extern "system" fn client_get_display_handler(
    self_: *mut CefClient,
) -> *mut CefDisplayHandler {
    if self_.is_null() {
        return std::ptr::null_mut();
    }
    let this = &*(self_ as *const AuroraClient);
    if !this.display.is_null() {
        dh_add_ref(&mut (*this.display).raw.base);
    }
    this.display as *mut CefDisplayHandler
}

unsafe extern "system" fn client_get_load_handler(
    self_: *mut CefClient,
) -> *mut CefLoadHandler {
    if self_.is_null() {
        return std::ptr::null_mut();
    }
    let this = &*(self_ as *const AuroraClient);
    if !this.load.is_null() {
        lh_add_ref(&mut (*this.load).raw.base);
    }
    this.load as *mut CefLoadHandler
}

unsafe extern "system" fn client_get_request_handler(
    self_: *mut CefClient,
) -> *mut CefRequestHandler {
    if self_.is_null() {
        return std::ptr::null_mut();
    }
    let this = &*(self_ as *const AuroraClient);
    if !this.request_handler.is_null() {
        rh_add_ref(&mut (*this.request_handler).raw.base);
    }
    this.request_handler as *mut CefRequestHandler
}

// ============================================================================
// Win32 Child HWND Positioning & Clipping
// ============================================================================

#[cfg(target_os = "windows")]
fn ensure_parent_clip_children(parent_hwnd: isize) {
    if parent_hwnd == 0 || !is_valid_win32_window(parent_hwnd) {
        return;
    }
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongW, SetWindowLongW, SetWindowPos, GWL_EXSTYLE, GWL_STYLE, SWP_FRAMECHANGED,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WS_CLIPCHILDREN, WS_CLIPSIBLINGS,
        WS_EX_TRANSPARENT,
    };
    unsafe {
        let h = parent_hwnd as windows_sys::Win32::Foundation::HWND;
        let style = GetWindowLongW(h, GWL_STYLE);
        let ex_style = GetWindowLongW(h, GWL_EXSTYLE);
        let clip_flags = (WS_CLIPCHILDREN | WS_CLIPSIBLINGS) as i32;
        let mut changed = false;
        if (style & clip_flags) != clip_flags {
            SetWindowLongW(h, GWL_STYLE, style | clip_flags);
            changed = true;
        }
        if (ex_style & (WS_EX_TRANSPARENT as i32)) != 0 {
            SetWindowLongW(h, GWL_EXSTYLE, ex_style & !(WS_EX_TRANSPARENT as i32));
            changed = true;
        }
        if changed {
            // Commit frame/clipping style change immediately for Windows 11 DWM.
            SetWindowPos(
                h,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
            trace_log(&format!(
                "ensure_parent_clip_children updated hwnd={} style=0x{:x} ex_style=0x{:x}",
                parent_hwnd,
                style | clip_flags,
                ex_style & !(WS_EX_TRANSPARENT as i32)
            ));
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn ensure_parent_clip_children(_parent_hwnd: isize) {}

#[cfg(target_os = "windows")]
fn is_valid_win32_window(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::IsWindow(
            hwnd as windows_sys::Win32::Foundation::HWND,
        ) != 0
    }
}

#[cfg(target_os = "windows")]
fn is_win32_window_visible(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(
            hwnd as windows_sys::Win32::Foundation::HWND,
        ) != 0
    }
}

#[cfg(not(target_os = "windows"))]
fn is_win32_window_visible(_hwnd: isize) -> bool {
    false
}

#[cfg(target_os = "windows")]
fn is_win32_window_iconic(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::IsIconic(
            hwnd as windows_sys::Win32::Foundation::HWND,
        ) != 0
    }
}

#[cfg(not(target_os = "windows"))]
fn is_win32_window_iconic(_hwnd: isize) -> bool {
    false
}

#[cfg(not(target_os = "windows"))]
fn is_valid_win32_window(_hwnd: isize) -> bool {
    false
}

#[cfg(target_os = "windows")]
fn set_win32_window_title(hwnd: isize, title: &str) {
    if hwnd == 0 || !is_valid_win32_window(hwnd) {
        return;
    }
    use windows_sys::Win32::UI::WindowsAndMessaging::SetWindowTextW;
    let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        SetWindowTextW(
            hwnd as windows_sys::Win32::Foundation::HWND,
            wide.as_ptr(),
        );
    }
}

#[cfg(not(target_os = "windows"))]
fn set_win32_window_title(_hwnd: isize, _title: &str) {}

#[cfg(target_os = "windows")]
fn set_popup_win32_fullscreen(
    hwnd: isize,
    enter: bool,
    saved: &mut Option<(i32, i32, i32, i32, i32)>,
) {
    if hwnd == 0 || !is_valid_win32_window(hwnd) {
        return;
    }
    use windows_sys::Win32::Foundation::{HWND, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongW, GetWindowRect, SetWindowLongW, SetWindowPos, GWL_STYLE, SWP_FRAMECHANGED,
        SWP_NOACTIVATE, SWP_NOZORDER, WS_CAPTION, WS_THICKFRAME,
    };
    unsafe {
        let h = hwnd as HWND;
        let frame_mask = (WS_CAPTION | WS_THICKFRAME) as i32;
        if enter {
            if saved.is_none() {
                let style = GetWindowLongW(h, GWL_STYLE);
                let mut rc: RECT = std::mem::zeroed();
                if GetWindowRect(h, &mut rc) != 0 {
                    *saved = Some((style, rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top));
                }
            }
            let hmon = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if !hmon.is_null() && GetMonitorInfoW(hmon, &mut info) != 0 {
                let cur_style = GetWindowLongW(h, GWL_STYLE);
                SetWindowLongW(h, GWL_STYLE, cur_style & !frame_mask);
                let mr = info.rcMonitor;
                SetWindowPos(
                    h,
                    std::ptr::null_mut(),
                    mr.left,
                    mr.top,
                    (mr.right - mr.left).max(320),
                    (mr.bottom - mr.top).max(240),
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
        } else if let Some((style, x, y, w, h_px)) = saved.take() {
            SetWindowLongW(h, GWL_STYLE, style);
            SetWindowPos(
                h,
                std::ptr::null_mut(),
                x,
                y,
                w.max(320),
                h_px.max(240),
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn set_popup_win32_fullscreen(
    _hwnd: isize,
    _enter: bool,
    _saved: &mut Option<(i32, i32, i32, i32, i32)>,
) {
}

#[cfg(target_os = "windows")]
fn apply_hwnd_cutouts(
    child_hwnd: isize,
    child_x: i32,
    child_y: i32,
    child_w: i32,
    child_h: i32,
    cutouts: &[Option<(i32, i32, i32, i32, i32)>],
    force_repaint: bool,
) {
    use windows_sys::Win32::Graphics::Gdi::{
        CombineRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject, RedrawWindow, SetWindowRgn,
        HGDIOBJ, RDW_ALLCHILDREN, RDW_FRAME, RDW_INVALIDATE, RGN_DIFF,
    };
    let _ = force_repaint;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    if !is_valid_win32_window(child_hwnd) {
        return;
    }
    unsafe {
        let h = child_hwnd as windows_sys::Win32::Foundation::HWND;
        let mut owner_pid: u32 = 0;
        let tid = GetWindowThreadProcessId(h, &mut owner_pid);
        if tid == 0 || owner_pid != std::process::id() {
            return;
        }
        let cw = child_w.max(1);
        let ch = child_h.max(1);
        let mut cur_rgn = CreateRectRgn(0, 0, cw, ch);
        if cur_rgn.is_null() {
            return;
        }
        let mut any_cutout = false;
        for hole in cutouts.iter().flatten() {
            let (px, py, pw, ph, radius) = *hole;
            if pw <= 0
                || ph <= 0
                || px + pw <= child_x
                || px >= child_x + cw
                || py + ph <= child_y
                || py >= child_y + ch
            {
                continue;
            }
            // Inset the cutout hole 1px inside the inscribed card bounds with a concentric
            // corner radius so raw un-shadowed CEF webpage pixels can never leak through the
            // right, bottom, or rounded corners of floating dark/light menus at any DPI scale.
            let inset = if pw > 4 && ph > 4 { 1 } else { 0 };
            let raw_left = px - child_x + inset;
            let raw_top = py - child_y + inset;
            let raw_right = px + pw - child_x - inset;
            let raw_bottom = py + ph - child_y - inset;
            let hole_w = raw_right - raw_left;
            let hole_h = raw_bottom - raw_top;
            if hole_w <= 0 || hole_h <= 0 {
                continue;
            }
            let hole_rgn = if radius > inset {
                let r_inset = radius.saturating_sub(inset);
                let diam = r_inset.saturating_mul(2).min(hole_w).min(hole_h);
                CreateRoundRectRgn(raw_left, raw_top, raw_right, raw_bottom, diam, diam)
            } else {
                CreateRectRgn(raw_left, raw_top, raw_right, raw_bottom)
            };
            let next_rgn = CreateRectRgn(0, 0, 0, 0);
            if !hole_rgn.is_null() && !next_rgn.is_null() {
                let rc = CombineRgn(next_rgn, cur_rgn, hole_rgn, RGN_DIFF);
                DeleteObject(hole_rgn as HGDIOBJ);
                if rc != 0 {
                    DeleteObject(cur_rgn as HGDIOBJ);
                    cur_rgn = next_rgn;
                    any_cutout = true;
                } else {
                    DeleteObject(next_rgn as HGDIOBJ);
                    trace_log("apply_hwnd_cutouts CombineRgn failed");
                }
            } else {
                if !hole_rgn.is_null() {
                    DeleteObject(hole_rgn as HGDIOBJ);
                }
                if !next_rgn.is_null() {
                    DeleteObject(next_rgn as HGDIOBJ);
                }
            }
        }
        if any_cutout {
            // Update the clip mask and asynchronously invalidate child surfaces (without
            // RDW_ERASE / RDW_UPDATENOW) so moved context menus never leave ghost copies behind.
            if SetWindowRgn(h, cur_rgn, 1) == 0 {
                DeleteObject(cur_rgn as HGDIOBJ);
                trace_log("apply_hwnd_cutouts SetWindowRgn failed");
            } else {
                RedrawWindow(
                    h,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_FRAME,
                );
            }
        } else {
            DeleteObject(cur_rgn as HGDIOBJ);
            // Clear region with bRedraw=1 and invalidate descendants asynchronously so dismissed
            // context menus always repaint cleanly back to live webpage pixels.
            SetWindowRgn(h, std::ptr::null_mut(), 1);
            RedrawWindow(
                h,
                std::ptr::null(),
                std::ptr::null_mut(),
                RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_FRAME,
            );
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn apply_hwnd_cutouts(
    _child_hwnd: isize,
    _child_x: i32,
    _child_y: i32,
    _child_w: i32,
    _child_h: i32,
    _cutouts: &[Option<(i32, i32, i32, i32, i32)>],
    _force_repaint: bool,
) {
}

#[cfg(target_os = "windows")]
#[allow(clippy::too_many_arguments)]
fn post_hwnd_cutouts_async(
    tab_id: &str,
    child_hwnd: isize,
    visible: bool,
    child_x: i32,
    child_y: i32,
    child_w: i32,
    child_h: i32,
    cutouts: &[Option<(i32, i32, i32, i32, i32)>],
    update_region: bool,
    bring_to_top: bool,
    visibility_action: i8,
    notify_moved: bool,
    force_surface_reset: bool,
    resized: bool,
) {
    let mut fixed = [None; 3];
    for (idx, item) in cutouts.iter().take(3).enumerate() {
        fixed[idx] = *item;
    }
    let gen = next_cutout_generation(child_hwnd);
    unsafe {
        let task = AuroraHwndCutoutTask::new_raw(
            tab_id.to_string(),
            child_hwnd,
            visible,
            child_x,
            child_y,
            child_w,
            child_h,
            fixed,
            gen,
            update_region,
            bring_to_top,
            visibility_action,
            notify_moved,
            force_surface_reset,
            resized,
        );
        let raw_task = &mut (*task).raw as *mut CefTask;
        // Ownership of `task`'s initial ref transfers to `post_cef_ui_task`.
        let _posted = post_cef_ui_task(raw_task);
    }
}

#[cfg(target_os = "windows")]
fn hide_child_hwnd_immediately_for_close(child_hwnd: isize) {
    if !is_valid_win32_window(child_hwnd) {
        return;
    }
    unsafe {
        use windows_sys::Win32::Graphics::Gdi::SetWindowRgn;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, ShowWindowAsync, HWND_BOTTOM, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE,
            SWP_NOSIZE, SW_HIDE,
        };
        let hw = child_hwnd as windows_sys::Win32::Foundation::HWND;
        SetWindowPos(
            hw,
            HWND_BOTTOM,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_HIDEWINDOW,
        );
        ShowWindowAsync(hw, SW_HIDE);
        SetWindowRgn(hw, std::ptr::null_mut(), 0);
    }
}

#[cfg(not(target_os = "windows"))]
fn hide_child_hwnd_immediately_for_close(_child_hwnd: isize) {}

#[cfg(target_os = "windows")]
#[allow(clippy::too_many_arguments)]
fn position_child_hwnd(
    tab_id: &str,
    child_hwnd: isize,
    visible: bool,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    cutouts: &[Option<(i32, i32, i32, i32, i32)>],
    update_cutout: bool,
    bring_to_top: bool,
    visibility_action: i8,
    notify_moved: bool,
    force_surface_reset: bool,
    resized: bool,
) {
    if !is_valid_win32_window(child_hwnd) {
        return;
    }
    let w = width.max(180);
    let h_px = height.max(160);
    // Marshal ALL child HWND operations (SetWindowRgn, SetWindowPos, ShowWindow, RedrawWindow,
    // and CEF visibility/repaint calls) sequentially onto TID_UI so the Slint main thread never
    // races cross-thread or leaves blended DWM surfaces across tab switches on Windows 11.
    post_hwnd_cutouts_async(
        tab_id,
        child_hwnd,
        visible,
        x,
        y,
        w,
        h_px,
        if visible { cutouts } else { &[] },
        update_cutout,
        bring_to_top,
        visibility_action,
        notify_moved,
        force_surface_reset,
        resized,
    );
}

#[cfg(not(target_os = "windows"))]
#[allow(clippy::too_many_arguments)]
fn position_child_hwnd(
    _tab_id: &str,
    _child_hwnd: isize,
    _visible: bool,
    _x: i32,
    _y: i32,
    _width: i32,
    _height: i32,
    _cutouts: &[Option<(i32, i32, i32, i32, i32)>],
    _update_cutout: bool,
    _bring_to_top: bool,
    _visibility_action: i8,
    _notify_moved: bool,
    _force_surface_reset: bool,
    _resized: bool,
) {
}

#[cfg(target_os = "windows")]
fn invalidate_parent_hwnd(parent_hwnd: isize) {
    if !is_valid_win32_window(parent_hwnd) {
        return;
    }
    unsafe {
        use windows_sys::Win32::Graphics::Gdi::{RedrawWindow, RDW_FRAME, RDW_INVALIDATE};
        RedrawWindow(
            parent_hwnd as windows_sys::Win32::Foundation::HWND,
            std::ptr::null(),
            std::ptr::null_mut(),
            RDW_INVALIDATE | RDW_FRAME,
        );
    }
}

#[cfg(not(target_os = "windows"))]
fn invalidate_parent_hwnd(_parent_hwnd: isize) {}

#[derive(Clone, Copy, PartialEq, Eq)]
struct HwndLayoutState {
    visible: bool,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    cutouts: [Option<(i32, i32, i32, i32, i32)>; 3],
}

pub struct ViewportLayout {
    pub hwnd: isize,
    pub active_tab_id: String,
    pub main_visible: bool,
    pub main_rect: (i32, i32, i32, i32),
    pub split_visible: bool,
    pub split_rect: (i32, i32, i32, i32),
    pub side_panel_visible: bool,
    pub side_panel_rect: (i32, i32, i32, i32),
    pub popup_cutout: Option<(i32, i32, i32, i32, i32)>,
    pub status_cutout: Option<(i32, i32, i32, i32, i32)>,
    pub tooltip_cutout: Option<(i32, i32, i32, i32, i32)>,
    pub ext_popup_visible: bool,
    pub ext_popup_rect: (i32, i32, i32, i32),
}

// ============================================================================
// BrowserEngineModule
// ============================================================================

/// Hosts Chromium Embedded Framework (`libcef.dll`) cleanly using
/// `multi_threaded_message_loop = 1` + ref-counted `AuroraClient` / `AuroraApp`.
pub struct BrowserEngineModule {
    config: ChromiumConfig,
    status: RwLock<EngineStatus>,
    extension_flags: RwLock<Vec<String>>,
    cef_api: Mutex<Option<LoadedCefApi>>,
    launch_attempted: AtomicBool,
    cef_initialized: RwLock<bool>,
    cef_error: RwLock<Option<String>>,
    parent_hwnd: RwLock<Option<isize>>,
    tab_hwnds: Mutex<HashMap<String, isize>>,
    last_hwnd_layouts: Mutex<HashMap<isize, HwndLayoutState>>,
    hwnds_with_rgn: Mutex<HashSet<isize>>,
    pending_tabs: Mutex<HashSet<String>>,
    app_ptr: Mutex<usize>,
    incognito_ctx_ptr: Mutex<usize>,
}

impl BrowserEngineModule {
    pub fn new(config: ChromiumConfig) -> Self {
        Self {
            config,
            status: RwLock::new(EngineStatus::Ready),
            extension_flags: RwLock::new(Vec::new()),
            cef_api: Mutex::new(None),
            launch_attempted: AtomicBool::new(false),
            cef_initialized: RwLock::new(false),
            cef_error: RwLock::new(None),
            parent_hwnd: RwLock::new(None),
            tab_hwnds: Mutex::new(HashMap::new()),
            last_hwnd_layouts: Mutex::new(HashMap::new()),
            hwnds_with_rgn: Mutex::new(HashSet::new()),
            pending_tabs: Mutex::new(HashSet::new()),
            app_ptr: Mutex::new(0),
            incognito_ctx_ptr: Mutex::new(0),
        }
    }

    fn ensure_cef_loaded(guard: &mut Option<LoadedCefApi>) {
        if guard.is_none() {
            *guard = LoadedCefApi::load();
        }
    }

    /// Executes CEF subprocesses (renderer, GPU, utility, extension service workers).
    /// Only loads `libcef.dll` when `--type=` is present in CLI args.
    pub fn execute_subprocess_if_needed(&self) -> Option<i32> {
        let is_cef_subprocess = std::env::args().any(|arg| arg.starts_with("--type="));
        if !is_cef_subprocess {
            return None;
        }
        let mut guard = self.cef_api.lock().ok()?;
        Self::ensure_cef_loaded(&mut guard);
        let api = guard.as_ref()?;
        let exec_fn = api.execute_process?;

        #[cfg(target_os = "windows")]
        let hinstance = unsafe {
            windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null())
        };
        #[cfg(not(target_os = "windows"))]
        let hinstance = std::ptr::null_mut();

        let main_args = CefMainArgs {
            instance: hinstance,
        };
        let exit_code = unsafe { exec_fn(&main_args, std::ptr::null_mut(), std::ptr::null_mut()) };
        if exit_code >= 0 {
            Some(exit_code)
        } else {
            None
        }
    }

    pub fn attach_extension_flags(&self, flags: Vec<String>) {
        if let Ok(mut f) = self.extension_flags.write() {
            *f = flags;
        }
    }

    pub fn set_live_scripts(&self, scripts: Vec<LiveExtensionScript>) {
        if let Ok(mut shared) = shared_state().lock() {
            shared.live_scripts = scripts;
        }
    }

    pub fn set_installed_extension_ids(&self, ids: Vec<String>) {
        if let Ok(mut shared) = shared_state().lock() {
            shared.installed_ext_ids = ids;
        }
    }

    pub fn notify_webstore_tabs_installed(&self) {
        let (browsers, ids_json) = match shared_state().lock() {
            Ok(s) => {
                let mut retained = Vec::new();
                for (tid, e) in s.tabs.iter() {
                    if tid.as_str() == "__ext_popup__" {
                        continue;
                    }
                    let b = e.browser_ptr as *mut CefBrowser;
                    if !b.is_null() {
                        unsafe {
                            if let Some(add_ref) = (*b).base.add_ref {
                                add_ref(&mut (*b).base);
                            }
                        }
                        retained.push(RetainedCefBrowser(b));
                    }
                }
                (
                    retained,
                    serde_json::to_string(&s.installed_ext_ids).unwrap_or_else(|_| "[]".to_string()),
                )
            }
            Err(_) => return,
        };
        let js = format!(
            "if (window.__auroraRefreshWebstoreButtons) window.__auroraRefreshWebstoreButtons({});",
            ids_json
        );
        for retained in browsers {
            let browser = retained.as_ptr();
            unsafe {
                let valid = (*browser).is_valid.map(|f| f(browser) != 0).unwrap_or(false);
                if !valid {
                    continue;
                }
                if let Some(get_frame) = (*browser).get_main_frame {
                    let frame = get_frame(browser);
                    if !frame.is_null() {
                        let url = (*frame)
                            .get_url
                            .map(|f| consume_cef_userfree_string(f(frame)))
                            .unwrap_or_default();
                        if is_webstore_page(&url) {
                            if let Some(exec_js) = (*frame).execute_java_script {
                                let code_s = OwnedCefString::from_str(&js);
                                let src_s = OwnedCefString::from_str("aurora://webstore-bridge");
                                exec_js(frame, &code_s.raw, &src_s.raw, 0);
                            }
                        }
                        if let Some(rel) = (*frame).base.release {
                            rel(&mut (*frame).base);
                        }
                    }
                }
            }
        }
    }

    pub fn drain_webstore_install_requests(&self) -> Vec<String> {
        shared_state()
            .lock()
            .map(|mut s| s.pending_webstore_installs.drain(..).collect())
            .unwrap_or_default()
    }

    pub fn drain_crx_install_paths(&self) -> Vec<(String, PathBuf)> {
        shared_state()
            .lock()
            .map(|mut s| s.pending_crx_installs.drain(..).collect())
            .unwrap_or_default()
    }

    pub fn set_password_store(&self, store: Arc<PasswordStoreModule>) {
        if let Ok(mut shared) = shared_state().lock() {
            shared.password_store = Some(store);
        }
    }

    pub fn drain_password_captures(&self) -> Vec<RawLoginCapture> {
        shared_state()
            .lock()
            .map(|mut s| s.pending_login_captures.drain(..).collect())
            .unwrap_or_default()
    }

    pub fn autofill_tab_credentials(
        &self,
        tab_id: &str,
        expected_url: &str,
        creds: &[AutofillMatch],
    ) -> bool {
        if creds.is_empty() {
            return false;
        }
        let retained_opt = shared_state().lock().ok().and_then(|s| {
            s.tabs.get(tab_id).and_then(|e| {
                let b = e.browser_ptr as *mut CefBrowser;
                if b.is_null() {
                    None
                } else {
                    unsafe {
                        if let Some(add_ref) = (*b).base.add_ref {
                            add_ref(&mut (*b).base);
                        }
                    }
                    Some(RetainedCefBrowser(b))
                }
            })
        });
        let Some(retained) = retained_opt else {
            return false;
        };
        let browser = retained.as_ptr();
        unsafe {
            let valid = (*browser).is_valid.map(|f| f(browser) != 0).unwrap_or(false);
            if !valid {
                return false;
            }
            let Some(get_frame) = (*browser).get_main_frame else {
                return false;
            };
            let frame = get_frame(browser);
            if frame.is_null() {
                return false;
            }
            let live_url = (*frame)
                .get_url
                .map(|f| consume_cef_userfree_string(f(frame)))
                .unwrap_or_default();
            let same_origin = origin_matches_for_autofill(expected_url, &live_url);
            let mut ok = false;
            if same_origin {
                if let Some(exec_js) = (*frame).execute_java_script {
                    let js = build_autofill_script(creds, pm_bridge_prefix(), true, true, false);
                    let code_s = OwnedCefString::from_str(&js);
                    let src_s = OwnedCefString::from_str("aurora://password-autofill");
                    exec_js(frame, &code_s.raw, &src_s.raw, 0);
                    ok = true;
                }
            }
            if let Some(rel) = (*frame).base.release {
                rel(&mut (*frame).base);
            }
            ok
        }
    }

    pub fn set_active_tab_snapshot(&self, url: &str, title: &str) {
        if let Ok(mut shared) = shared_state().lock() {
            shared.active_tab_url = url.to_string();
            shared.active_tab_title = title.to_string();
        }
    }

    pub fn apply_extension_now(&self, tab_id: &str, ext_id: &str, current_url: &str) {
        if !current_url.starts_with("http://") && !current_url.starts_with("https://") {
            return;
        }
        let (retained_opt, rules) = match shared_state().lock() {
            Ok(s) => {
                let ret = s.tabs.get(tab_id).and_then(|e| {
                    let b = e.browser_ptr as *mut CefBrowser;
                    if b.is_null() {
                        None
                    } else {
                        unsafe {
                            if let Some(add_ref) = (*b).base.add_ref {
                                add_ref(&mut (*b).base);
                            }
                        }
                        Some(RetainedCefBrowser(b))
                    }
                });
                (
                    ret,
                    s.live_scripts
                        .iter()
                        .filter(|r| r.ext_id == ext_id && rule_matches_url(r, current_url))
                        .cloned()
                        .collect::<Vec<_>>(),
                )
            }
            Err(_) => return,
        };
        let Some(retained) = retained_opt else {
            return;
        };
        if rules.is_empty() {
            return;
        }
        let browser = retained.as_ptr();
        unsafe {
            let valid = (*browser).is_valid.map(|f| f(browser) != 0).unwrap_or(false);
            if !valid {
                return;
            }
            if let Some(get_frame) = (*browser).get_main_frame {
                let frame = get_frame(browser);
                if !frame.is_null() {
                    if let Some(exec_js) = (*frame).execute_java_script {
                        let is_incog = shared_state()
                            .lock()
                            .map(|s| s.incognito_tab_ids.contains(tab_id))
                            .unwrap_or(false);
                        for rule in &rules {
                            let code =
                                build_extension_inject_js(rule, current_url, "", is_incog);
                            let code_s = OwnedCefString::from_str(&code);
                            let src = OwnedCefString::from_str(&format!("aurora://extension/{}", ext_id));
                            exec_js(frame, &code_s.raw, &src.raw, 0);
                        }
                    }
                    if let Some(rel) = (*frame).base.release {
                        rel(&mut (*frame).base);
                    }
                }
            }
        }
    }

    pub fn execute_extension_js_on_tab(&self, tab_id: &str, ext_id: &str, code: &str) {
        if code.trim().is_empty() {
            return;
        }
        let retained_opt = shared_state().lock().ok().and_then(|s| {
            s.tabs.get(tab_id).and_then(|e| {
                let b = e.browser_ptr as *mut CefBrowser;
                if b.is_null() {
                    None
                } else {
                    unsafe {
                        if let Some(add_ref) = (*b).base.add_ref {
                            add_ref(&mut (*b).base);
                        }
                    }
                    Some(RetainedCefBrowser(b))
                }
            })
        });
        let Some(retained) = retained_opt else {
            return;
        };
        let browser = retained.as_ptr();
        unsafe {
            let valid = (*browser).is_valid.map(|f| f(browser) != 0).unwrap_or(false);
            if !valid {
                return;
            }
            if let Some(get_frame) = (*browser).get_main_frame {
                let frame = get_frame(browser);
                if !frame.is_null() {
                    if let Some(exec_js) = (*frame).execute_java_script {
                        let code_s = OwnedCefString::from_str(code);
                        let src =
                            OwnedCefString::from_str(&format!("aurora://scripting/{}", ext_id));
                        exec_js(frame, &code_s.raw, &src.raw, 0);
                    }
                    if let Some(rel) = (*frame).base.release {
                        rel(&mut (*frame).base);
                    }
                }
            }
        }
    }

    pub fn insert_extension_css_on_tab(&self, tab_id: &str, ext_id: &str, css: &str) {
        if css.trim().is_empty() {
            return;
        }
        let ext_json = serde_json::to_string(ext_id).unwrap_or_else(|_| "\"ext\"".to_string());
        let css_json = serde_json::to_string(css).unwrap_or_else(|_| "\"\"".to_string());
        let code = format!(
            "(function(){{try{{var s=document.createElement('style');s.setAttribute('data-aurora-ext-css',{});s.textContent={};(document.head||document.documentElement).appendChild(s);}}catch(_e){{}}}})();",
            ext_json, css_json
        );
        self.execute_extension_js_on_tab(tab_id, ext_id, &code);
    }

    pub fn remove_extension_css_on_tab(&self, tab_id: &str, ext_id: &str, css: &str) {
        let ext_json = serde_json::to_string(ext_id).unwrap_or_else(|_| "\"ext\"".to_string());
        let css_json = serde_json::to_string(css).unwrap_or_else(|_| "\"\"".to_string());
        let code = format!(
            "(function(){{try{{var id={};var target={};document.querySelectorAll('style[data-aurora-ext-css=\"'+id+'\"]').forEach(function(n){{if(!target||n.textContent===target)n.remove();}});}}catch(_e){{}}}})();",
            ext_json, css_json
        );
        self.execute_extension_js_on_tab(tab_id, ext_id, &code);
    }

    pub fn remove_extension_effects_from_all_tabs(&self, ext_id: &str) {
        let browsers: Vec<RetainedCefBrowser> = match shared_state().lock() {
            Ok(s) => {
                let mut retained = Vec::new();
                for (tid, e) in s.tabs.iter() {
                    if tid.as_str() == "__ext_popup__" {
                        continue;
                    }
                    let b = e.browser_ptr as *mut CefBrowser;
                    if !b.is_null() {
                        unsafe {
                            if let Some(add_ref) = (*b).base.add_ref {
                                add_ref(&mut (*b).base);
                            }
                        }
                        retained.push(RetainedCefBrowser(b));
                    }
                }
                retained
            }
            Err(_) => return,
        };
        let ext_id_json = serde_json::to_string(ext_id).unwrap_or_else(|_| "\"\"".to_string());
        let cleanup_js = format!(
            "(function(){{try{{document.querySelectorAll('style[data-aurora-ext=\"'+{}+'\"]').forEach(function(n){{n.remove();}});}}catch(e){{}}}})();",
            ext_id_json
        );
        for retained in browsers {
            let browser = retained.as_ptr();
            unsafe {
                let valid = (*browser).is_valid.map(|f| f(browser) != 0).unwrap_or(false);
                if !valid {
                    continue;
                }
                if let Some(get_frame) = (*browser).get_main_frame {
                    let frame = get_frame(browser);
                    if !frame.is_null() {
                        if let Some(exec_js) = (*frame).execute_java_script {
                            let code_s = OwnedCefString::from_str(&cleanup_js);
                            let src_s = OwnedCefString::from_str("aurora://extension-cleanup");
                            exec_js(frame, &code_s.raw, &src_s.raw, 0);
                        }
                        if let Some(rel) = (*frame).base.release {
                            rel(&mut (*frame).base);
                        }
                    }
                }
            }
        }
    }

    pub fn is_cef_ready(&self) -> bool {
        self.cef_initialized.read().map(|v| *v).unwrap_or(false)
    }

    pub fn last_error(&self) -> Option<String> {
        self.cef_error.read().ok().and_then(|e| e.clone())
    }

    pub fn launch_cef(&self) -> Result<(), String> {
        if self.is_cef_ready() || self.launch_attempted.swap(true, Ordering::SeqCst) {
            return Ok(());
        }

        if let Ok(mut st) = self.status.write() {
            *st = EngineStatus::Initializing;
        }

        std::fs::create_dir_all(&self.config.user_data_dir)
            .map_err(|e| format!("Failed to create CEF profile dir: {}", e))?;
        std::fs::create_dir_all(&self.config.cache_path)
            .map_err(|e| format!("Failed to create CEF cache dir: {}", e))?;

        let mut args = self
            .extension_flags
            .read()
            .map(|f| f.clone())
            .unwrap_or_default();
        if self.config.remote_debugging_port > 0 {
            args.push("--remote-allow-origins=*".to_string());
        }
        if !self.config.hardware_acceleration {
            args.push("--disable-gpu".to_string());
        }
        // DNS-over-HTTPS (DoH) startup switches
        match self.config.doh_mode.trim().to_ascii_lowercase().as_str() {
            "secure" => {
                let tpl =
                    crate::modules::settings_store::sanitize_doh_template(&self.config.doh_template);
                if !tpl.is_empty() {
                    args.push("--dns-over-https-mode=secure".to_string());
                    args.push(format!("--dns-over-https-templates={}", tpl));
                } else {
                    args.push("--dns-over-https-mode=automatic".to_string());
                }
            }
            "automatic" => {
                args.push("--dns-over-https-mode=automatic".to_string());
                let tpl =
                    crate::modules::settings_store::sanitize_doh_template(&self.config.doh_template);
                if !tpl.is_empty() {
                    args.push(format!("--dns-over-https-templates={}", tpl));
                }
            }
            _ => {
                args.push("--dns-over-https-mode=off".to_string());
            }
        }
        // Custom Proxy startup switches
        match self.config.proxy_mode.trim().to_ascii_lowercase().as_str() {
            "direct" => {
                args.push("--no-proxy-server".to_string());
            }
            "custom" => {
                let server = crate::modules::settings_store::sanitize_proxy_value(
                    &self.config.proxy_server,
                );
                if !server.is_empty() {
                    args.push(format!("--proxy-server={}", server));
                    let bypass = crate::modules::settings_store::sanitize_proxy_value(
                        &self.config.proxy_bypass,
                    );
                    if !bypass.is_empty() {
                        args.push(format!("--proxy-bypass-list={}", bypass));
                    }
                }
            }
            _ => {}
        }
        // WebRTC local IP leak protection
        if self.config.webrtc_protection {
            args.push("--force-webrtc-ip-handling-policy=disable_non_proxied_udp".to_string());
        }
        if let Ok(mut shared) = shared_state().lock() {
            if shared.spellcheck_enabled {
                args.push("--enable-spellcheck".to_string());
                if !shared.spellcheck_language.trim().is_empty() {
                    args.push(format!("--lang={}", shared.spellcheck_language.trim()));
                }
            } else {
                args.push("--disable-spell-checking".to_string());
            }
            shared.app_args = args.clone();
            shared.is_incognito_window = self.config.is_incognito_window;
        }

        if let Ok(mut guard) = self.cef_api.lock() {
            trace_log("cef_load_start");
            Self::ensure_cef_loaded(&mut guard);
            let Some(api) = guard.as_ref() else {
                trace_log("cef_load_missing_libcef");
                let msg = "libcef.dll not found next to aurora-browser.exe".to_string();
                if let Ok(mut err) = self.cef_error.write() {
                    *err = Some(msg.clone());
                }
                tracing::warn!("{}", msg);
                return Ok(());
            };

            let cef_major = api.chromium_major_version();
            trace_log(&format!("cef_loaded major={:?}", cef_major));
            if cef_major != Some(131) {
                let msg = format!(
                    "Loaded libcef.dll version {:?} differs from CEF 131 ABI",
                    cef_major
                );
                if let Ok(mut err) = self.cef_error.write() {
                    *err = Some(msg.clone());
                }
                tracing::warn!("{}", msg);
                return Ok(());
            }

            if let Some(init_fn) = api.initialize {
                let cache_str =
                    OwnedCefString::from_str(&self.config.cache_path.to_string_lossy());
                let root_cache_str =
                    OwnedCefString::from_str(&self.config.user_data_dir.to_string_lossy());
                let log_str = OwnedCefString::from_str(&self.config.log_file.to_string_lossy());
                let exe_str = std::env::current_exe()
                    .ok()
                    .map(|p| OwnedCefString::from_str(&p.to_string_lossy()));
                let exe_dir = LoadedCefApi::exe_dir();
                let res_str = exe_dir
                    .as_ref()
                    .map(|d| OwnedCefString::from_str(&d.to_string_lossy()));
                let locales_str = exe_dir
                    .as_ref()
                    .map(|d| OwnedCefString::from_str(&d.join("locales").to_string_lossy()));

                let mut settings = CefSettings::default();
                settings.no_sandbox = 1;
                settings.multi_threaded_message_loop = 1;
                settings.external_message_pump = 0;
                settings.pack_loading_disabled = 0;
                settings.remote_debugging_port = self.config.remote_debugging_port as i32;
                settings.cache_path = cache_str.raw;
                settings.root_cache_path = root_cache_str.raw;
                settings.log_file = log_str.raw;
                settings.log_severity = 4; // LOGSEVERITY_ERROR (cuts runtime cef.log disk writes)
                if let Some(ref s) = exe_str {
                    settings.browser_subprocess_path = s.raw;
                }
                if let Some(ref s) = res_str {
                    settings.resources_dir_path = s.raw;
                }
                if let Some(ref s) = locales_str {
                    settings.locales_dir_path = s.raw;
                }

                let app_raw = AuroraApp::new_raw();
                if let Ok(mut ap) = self.app_ptr.lock() {
                    *ap = app_raw as usize;
                }
                // Keep one ref for `self.app_ptr` so `shutdown()` cannot double-free
                // if `cef_initialize` adopts the caller's initial reference.
                unsafe {
                    app_add_ref(&mut (*app_raw).base);
                }

                #[cfg(target_os = "windows")]
                let hinstance = unsafe {
                    windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null())
                };
                #[cfg(not(target_os = "windows"))]
                let hinstance = std::ptr::null_mut();

                let main_args = CefMainArgs {
                    instance: hinstance,
                };

                trace_log(&format!(
                    "cef_init_start settings_size={}",
                    settings.size
                ));
                let ok = unsafe { init_fn(&main_args, &settings, app_raw, std::ptr::null_mut()) };
                trace_log(&format!("cef_init_done ok={}", ok));
                if ok != 0 {
                    if let Ok(mut init_flag) = self.cef_initialized.write() {
                        *init_flag = true;
                    }
                    if let Ok(mut err) = self.cef_error.write() {
                        *err = None;
                    }
                    tracing::info!(
                        chromium_major = ?cef_major,
                        args = ?args,
                        "Chromium/CEF initialized in multi-threaded message loop mode"
                    );
                } else {
                    let msg = format!(
                        "cef_initialize returned false; check {}",
                        self.config.log_file.display()
                    );
                    if let Ok(mut err) = self.cef_error.write() {
                        *err = Some(msg.clone());
                    }
                    tracing::error!("{}", msg);
                }
            }
        }

        if let Ok(mut st) = self.status.write() {
            *st = EngineStatus::Running;
        }
        Ok(())
    }

    pub fn has_pending_browsers(&self) -> bool {
        self.pending_tabs
            .lock()
            .map(|p| !p.is_empty())
            .unwrap_or(false)
    }

    pub fn drain_tab_updates(&self) -> (Vec<TabCefUpdate>, Vec<PendingPopupTab>) {
        let mut updates = Vec::new();
        let mut popups = Vec::new();
        let mut ready_hwnds: Vec<(String, isize)> = Vec::new();
        if let Ok(mut shared) = shared_state().lock() {
            for (tab_id, entry) in shared.tabs.iter_mut() {
                if entry.title.is_some()
                    || entry.url.is_some()
                    || entry.favicon_url.is_some()
                    || entry.is_loading.is_some()
                    || entry.loading_progress.is_some()
                    || entry.zoom_percent.is_some()
                    || entry.nav_history.is_some()
                {
                    updates.push(TabCefUpdate {
                        tab_id: tab_id.clone(),
                        title: entry.title.take(),
                        url: entry.url.take(),
                        favicon_url: entry.favicon_url.take(),
                        is_loading: entry.is_loading.take(),
                        loading_progress: entry.loading_progress.take(),
                        can_go_back: entry.can_go_back,
                        can_go_forward: entry.can_go_forward,
                        zoom_percent: entry.zoom_percent.take(),
                        nav_history: entry.nav_history.take(),
                    });
                }
                if let Some(ch) = entry.child_hwnd {
                    ready_hwnds.push((tab_id.clone(), ch));
                }
            }
            popups.extend(shared.pending_popup_tabs.drain(..));
        }
        if !ready_hwnds.is_empty() {
            if let Ok(mut map) = self.tab_hwnds.lock() {
                for (tid, ch) in &ready_hwnds {
                    map.insert(tid.clone(), *ch);
                }
            }
            if let Ok(mut pending) = self.pending_tabs.lock() {
                for (tid, _) in &ready_hwnds {
                    pending.remove(tid);
                }
            }
        }
        (updates, popups)
    }

    pub fn active_display_overlays(
        &self,
        active_tab_id: &str,
        main_active: bool,
        split_active: bool,
    ) -> (String, bool, String, i32, i32) {
        if let Ok(shared) = shared_state().lock() {
            let (status, status_in_split) = if main_active {
                if let Some(s) = shared.status_messages.get(active_tab_id) {
                    (s.clone(), false)
                } else if split_active {
                    if let Some(s) = shared.status_messages.get("__split_pane__") {
                        (s.clone(), true)
                    } else {
                        (String::new(), false)
                    }
                } else {
                    (String::new(), false)
                }
            } else if split_active {
                if let Some(s) = shared.status_messages.get("__split_pane__") {
                    (s.clone(), true)
                } else {
                    (String::new(), false)
                }
            } else {
                (String::new(), false)
            };
            let (tip, tx, ty) = if main_active {
                if let Some((t, x, y)) = shared.active_tooltips.get(active_tab_id) {
                    (t.clone(), *x, *y)
                } else if split_active {
                    if let Some((t, x, y)) = shared.active_tooltips.get("__split_pane__") {
                        (t.clone(), *x, *y)
                    } else {
                        (String::new(), 0, 0)
                    }
                } else {
                    (String::new(), 0, 0)
                }
            } else if split_active {
                if let Some((t, x, y)) = shared.active_tooltips.get("__split_pane__") {
                    (t.clone(), *x, *y)
                } else {
                    (String::new(), 0, 0)
                }
            } else {
                (String::new(), 0, 0)
            };
            return (status, status_in_split, tip, tx, ty);
        }
        (String::new(), false, String::new(), 0, 0)
    }

    pub fn drain_context_menu_events(&self) -> Vec<PageContextMenuEvent> {
        shared_state()
            .lock()
            .map(|mut s| s.pending_context_menus.drain(..).collect())
            .unwrap_or_default()
    }

    pub fn drain_ctx_link_texts(&self) -> Vec<(String, String, String)> {
        shared_state()
            .lock()
            .map(|mut s| s.pending_ctx_link_texts.drain(..).collect())
            .unwrap_or_default()
    }

    pub fn set_dark_mode(&self, dark: bool) {
        if let Ok(mut shared) = shared_state().lock() {
            shared.dark_mode = dark;
        }
    }

    /// Push live appearance settings (dark mode, accent, surface, density, corners,
    /// font scale, motion/contrast flags) to all open local WebUI pages without reloading.
    #[allow(clippy::too_many_arguments)]
    pub fn sync_webui_appearance_live(
        &self,
        dark_mode: bool,
        accent: &str,
        surface: &str,
        density: &str,
        corners: &str,
        font_size: u16,
        reduce_motion: bool,
        high_contrast: bool,
    ) {
        if !self.is_cef_ready() {
            return;
        }
        let accent = match accent {
            "indigo" | "purple" | "pink" | "rose" | "orange" | "amber" | "green" | "teal" => accent,
            _ => "blue",
        };
        let surface = match surface {
            "graphite" | "slate" | "nord" | "warm" => surface,
            _ => "default",
        };
        let density = match density {
            "compact" | "spacious" => density,
            _ => "comfortable",
        };
        let corners = match corners {
            "sharp" | "pill" => corners,
            _ => "rounded",
        };
        let fs_scale = (font_size.clamp(12, 16) as f32) / 13.0;
        let js = format!(
            "(function(){{var r=document.documentElement;if(!r)return;r.classList.toggle('dark',{});r.classList.toggle('reduce-motion',{});r.classList.toggle('high-contrast',{});r.setAttribute('data-accent','{}');r.setAttribute('data-surface','{}');r.setAttribute('data-density','{}');r.setAttribute('data-corners','{}');r.style.setProperty('--fs-scale','{:.3}');}})();",
            dark_mode, reduce_motion, high_contrast, accent, surface, density, corners, fs_scale
        );
        let retained_ptrs: Vec<usize> = if let Ok(shared) = shared_state().lock() {
            shared
                .tabs
                .values()
                .filter_map(|entry| {
                    if entry.browser_ptr == 0 {
                        return None;
                    }
                    let u = entry.url.as_deref().unwrap_or("");
                    let is_local_webui = u.starts_with("http://127.0.0.1:")
                        || u.starts_with("aurora://");
                    if !is_local_webui {
                        return None;
                    }
                    let b = entry.browser_ptr as *mut CefBrowser;
                    unsafe {
                        if let Some(add_ref) = (*b).base.add_ref {
                            add_ref(&mut (*b).base);
                        }
                    }
                    Some(entry.browser_ptr)
                })
                .collect()
        } else {
            return;
        };
        for ptr in retained_ptrs {
            let b = ptr as *mut CefBrowser;
            unsafe {
                if let Some(get_frame) = (*b).get_main_frame {
                    let frame = get_frame(b);
                    if !frame.is_null() {
                        if let Some(exec_js) = (*frame).execute_java_script {
                            let code = OwnedCefString::from_str(&js);
                            let src = OwnedCefString::from_str("aurora://theme-sync");
                            exec_js(frame, &code.raw, &src.raw, 0);
                        }
                        if let Some(rel) = (*frame).base.release {
                            rel(&mut (*frame).base);
                        }
                    }
                }
                if let Some(rel) = (*b).base.release {
                    rel(&mut (*b).base);
                }
            }
        }
    }

    pub fn pop_next_cert_prompt(&self) -> Option<CertErrorPrompt> {
        shared_state()
            .lock()
            .ok()
            .and_then(|mut s| s.pending_cert_prompts.pop_front())
    }

    pub fn resolve_cert_prompt(&self, prompt_id: u64, allow: bool) -> Option<String> {
        let (tab_id, cbs) = shared_state().lock().ok().and_then(|mut s| {
            let primary = s.pending_cert_callbacks.remove(&prompt_id)?;
            let host = primary.host.clone();
            let tab_id = primary.tab_id;
            let mut callbacks = vec![primary.callback_ptr];
            if !host.is_empty() {
                let same_host_ids: Vec<u64> = s
                    .pending_cert_callbacks
                    .iter()
                    .filter(|(_, e)| e.host == host)
                    .map(|(&id, _)| id)
                    .collect();
                for id in same_host_ids {
                    if let Some(extra) = s.pending_cert_callbacks.remove(&id) {
                        callbacks.push(extra.callback_ptr);
                    }
                }
                s.pending_cert_prompts.retain(|p| p.host != host);
                if allow {
                    s.allowed_insecure_hosts.insert(host);
                }
            }
            Some((tab_id, callbacks))
        })?;
        for cb_ptr in cbs {
            let cb = cb_ptr as *mut CefCallback;
            if !cb.is_null() {
                unsafe {
                    if allow {
                        if let Some(cont_fn) = (*cb).cont {
                            cont_fn(cb);
                        }
                    } else if let Some(cancel_fn) = (*cb).cancel {
                        cancel_fn(cb);
                    }
                    if let Some(rel) = (*cb).base.release {
                        rel(&mut (*cb).base);
                    }
                }
            }
        }
        Some(tab_id)
    }

    pub fn drain_fullscreen_events(&self) -> Vec<(String, bool)> {
        shared_state()
            .lock()
            .map(|mut s| s.pending_fullscreen_events.drain(..).collect())
            .unwrap_or_default()
    }

    pub fn pop_next_js_dialog(&self) -> Option<JsDialogPrompt> {
        shared_state()
            .lock()
            .ok()
            .and_then(|mut s| s.pending_js_dialogs.pop_front())
    }

    pub fn drain_cancelled_js_dialogs(&self) -> Vec<u64> {
        shared_state()
            .lock()
            .map(|mut s| std::mem::take(&mut s.cancelled_js_dialog_ids))
            .unwrap_or_default()
    }

    pub fn resolve_js_dialog(
        &self,
        prompt_id: u64,
        accept: bool,
        user_input: &str,
        suppress_more: bool,
    ) -> Option<String> {
        let (tab_id, cb_ptr) = shared_state().lock().ok().and_then(|mut s| {
            let entry = s.pending_js_callbacks.remove(&prompt_id)?;
            s.pending_js_dialogs.retain(|p| p.id != prompt_id);
            if suppress_more && entry.browser_ptr != 0 {
                s.suppressed_js_browsers.insert(entry.browser_ptr);
            }
            Some((entry.tab_id, entry.callback_ptr))
        })?;
        let cb = cb_ptr as *mut CefJSDialogCallback;
        if !cb.is_null() {
            unsafe {
                let input_s = OwnedCefString::from_str(user_input);
                if let Some(cont_fn) = (*cb).cont {
                    cont_fn(cb, if accept { 1 } else { 0 }, &input_s.raw);
                }
                if let Some(rel) = (*cb).base.release {
                    rel(&mut (*cb).base);
                }
            }
        }
        Some(tab_id)
    }

    pub fn set_site_permissions(&self, perms: HashMap<String, HashMap<String, String>>) {
        if let Ok(mut shared) = shared_state().lock() {
            shared.persistent_site_permissions = perms;
        }
    }

    pub fn origin_key_from_url(url: &str) -> String {
        canonical_origin_key(url)
    }

    pub fn get_origin_permissions(
        &self,
        is_incognito: bool,
        origin: &str,
    ) -> HashMap<String, String> {
        let key = canonical_origin_key(origin);
        if key.is_empty() {
            return HashMap::new();
        }
        shared_state()
            .lock()
            .ok()
            .and_then(|s| {
                let store = if is_incognito {
                    &s.incognito_site_permissions
                } else {
                    &s.persistent_site_permissions
                };
                store.get(&key).cloned()
            })
            .unwrap_or_default()
    }

    pub fn set_origin_permission(
        &self,
        is_incognito: bool,
        origin: &str,
        perm_key: &str,
        decision: &str,
    ) {
        let key = canonical_origin_key(origin);
        if key.is_empty() || perm_key.trim().is_empty() {
            return;
        }
        if let Ok(mut s) = shared_state().lock() {
            let store = if is_incognito {
                &mut s.incognito_site_permissions
            } else {
                &mut s.persistent_site_permissions
            };
            match decision {
                "allow" | "block" => {
                    store
                        .entry(key)
                        .or_default()
                        .insert(perm_key.to_string(), decision.to_string());
                }
                _ => {
                    if let Some(map) = store.get_mut(&key) {
                        map.remove(perm_key);
                        if map.is_empty() {
                            store.remove(&key);
                        }
                    }
                }
            }
        }
    }

    pub fn reset_origin_permissions(&self, is_incognito: bool, origin: &str) {
        let key = canonical_origin_key(origin);
        if key.is_empty() {
            return;
        }
        if let Ok(mut s) = shared_state().lock() {
            let store = if is_incognito {
                &mut s.incognito_site_permissions
            } else {
                &mut s.persistent_site_permissions
            };
            store.remove(&key);
        }
    }

    pub fn reset_hosts_permissions(&self, hosts: &[String]) {
        let targets: HashSet<String> = hosts
            .iter()
            .filter_map(|h| normalize_site_host(h))
            .collect();
        if targets.is_empty() {
            return;
        }
        if let Ok(mut s) = shared_state().lock() {
            s.persistent_site_permissions
                .retain(|origin, _| !site_host_matches(origin, &targets));
            s.incognito_site_permissions
                .retain(|origin, _| !site_host_matches(origin, &targets));
        }
    }

    pub fn pop_next_permission_prompt(&self) -> Option<SitePermissionPrompt> {
        shared_state()
            .lock()
            .ok()
            .and_then(|mut s| s.pending_permission_prompts.pop_front())
    }

    pub fn drain_cancelled_permission_prompts(&self) -> Vec<u64> {
        shared_state()
            .lock()
            .map(|mut s| std::mem::take(&mut s.cancelled_permission_prompt_ids))
            .unwrap_or_default()
    }

    pub fn resolve_permission_prompt(
        &self,
        prompt_id: u64,
        action: &str,
        remember: bool,
    ) -> Option<(String, Option<(String, Vec<String>, String)>)> {
        let decision = match action {
            "allow" => Some("allow"),
            "block" => Some("block"),
            _ => None,
        };
        let (tab_id, kind, cb_ptr, persistent_update) =
            shared_state().lock().ok().and_then(|mut s| {
                let entry = s.pending_permission_callbacks.remove(&prompt_id)?;
                s.pending_permission_prompts.retain(|p| p.id != prompt_id);
                let mut persist = None;
                if remember && !entry.origin.is_empty() && !entry.perm_keys.is_empty() {
                    if let Some(val) = decision {
                        if entry.is_incognito {
                            let map = s
                                .incognito_site_permissions
                                .entry(entry.origin.clone())
                                .or_default();
                            for k in &entry.perm_keys {
                                map.insert(k.clone(), val.to_string());
                            }
                        } else {
                            let map = s
                                .persistent_site_permissions
                                .entry(entry.origin.clone())
                                .or_default();
                            for k in &entry.perm_keys {
                                map.insert(k.clone(), val.to_string());
                            }
                            persist = Some((
                                entry.origin.clone(),
                                entry.perm_keys.clone(),
                                val.to_string(),
                            ));
                        }
                    }
                }
                Some((entry.tab_id, entry.kind, entry.callback_ptr, persist))
            })?;

        if cb_ptr != 0 {
            unsafe {
                match kind {
                    PermissionCallbackKind::Media { requested_mask } => {
                        let cb = cb_ptr as *mut CefMediaAccessCallback;
                        if action == "allow" {
                            if let Some(cont_fn) = (*cb).cont {
                                cont_fn(cb, requested_mask);
                            }
                        } else if let Some(cancel_fn) = (*cb).cancel {
                            cancel_fn(cb);
                        }
                        if let Some(rel) = (*cb).base.release {
                            rel(&mut (*cb).base);
                        }
                    }
                    PermissionCallbackKind::Prompt => {
                        let cb = cb_ptr as *mut CefPermissionPromptCallback;
                        let cef_res = match action {
                            "allow" => CEF_PERMISSION_RESULT_ACCEPT,
                            "block" => CEF_PERMISSION_RESULT_DENY,
                            _ => CEF_PERMISSION_RESULT_DISMISS,
                        };
                        if let Some(cont_fn) = (*cb).cont {
                            cont_fn(cb, cef_res);
                        }
                        if let Some(rel) = (*cb).base.release {
                            rel(&mut (*cb).base);
                        }
                    }
                }
            }
        }
        Some((tab_id, persistent_update))
    }

    pub fn set_external_protocol_allowlist(&self, entries: Vec<String>) {
        if let Ok(mut shared) = shared_state().lock() {
            shared.persistent_external_protocols = entries
                .into_iter()
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| s.contains('|'))
                .collect();
        }
    }

    pub fn set_privacy_preferences(
        &self,
        tracking_prevention: &str,
        do_not_track: bool,
        block_third_party_cookies: bool,
    ) {
        let mode = match tracking_prevention.trim().to_ascii_lowercase().as_str() {
            "basic" => "basic",
            "strict" => "strict",
            _ => "balanced",
        };
        if let Ok(mut shared) = shared_state().lock() {
            shared.privacy_initialized = true;
            shared.tracking_prevention = mode.to_string();
            shared.do_not_track = do_not_track;
            shared.block_third_party_cookies = block_third_party_cookies;
        }
    }

    pub fn set_extended_privacy_preferences(
        &self,
        https_only_mode: bool,
        block_cookie_banners: bool,
        webrtc_protection: bool,
        fingerprint_protection: bool,
    ) {
        if let Ok(mut shared) = shared_state().lock() {
            shared.https_only_mode = https_only_mode;
            shared.block_cookie_banners = block_cookie_banners;
            shared.webrtc_protection = webrtc_protection;
            shared.fingerprint_protection = fingerprint_protection;
        }
    }

    pub fn set_page_ux_preferences(&self, force_dark_mode: bool, password_generator_enabled: bool) {
        if let Ok(mut shared) = shared_state().lock() {
            shared.force_dark_mode = force_dark_mode;
            shared.password_generator_enabled = password_generator_enabled;
        }
    }

    pub fn set_force_dark_mode_live(&self, tab_id: &str, enabled: bool) {
        let js = if enabled {
            FORCE_DARK_MODE_ENABLE_JS
        } else {
            FORCE_DARK_MODE_DISABLE_JS
        };
        self.execute_extension_js_on_tab(tab_id, "force-dark-mode", js);
    }

    pub fn set_force_dark_mode_live_all(&self, enabled: bool) {
        let tab_ids: Vec<String> = shared_state()
            .lock()
            .map(|s| {
                s.tabs
                    .iter()
                    .filter(|(id, entry)| {
                        if id.starts_with("__ext_") {
                            return false;
                        }
                        if let Some(ref u) = entry.url {
                            if crate::modules::webui_server::is_webui_http_url(u)
                                || u.starts_with("aurora://")
                            {
                                return false;
                            }
                        }
                        true
                    })
                    .map(|(id, _)| id.clone())
                    .collect()
            })
            .unwrap_or_default();
        for tid in tab_ids {
            self.set_force_dark_mode_live(&tid, enabled);
        }
    }

    pub fn set_spellcheck_preferences(&self, enabled: bool, language: &str) {
        let lang = language.trim();
        if let Ok(mut shared) = shared_state().lock() {
            shared.spellcheck_enabled = enabled;
            shared.spellcheck_language = if lang.is_empty() {
                "en-US".to_string()
            } else {
                lang.to_string()
            };
        }
    }

    pub fn pop_media_events(&self) -> Vec<(String, bool, bool, bool)> {
        if let Ok(mut shared) = shared_state().lock() {
            std::mem::take(&mut shared.pending_media_events)
        } else {
            Vec::new()
        }
    }

    pub fn inspect_site_details(&self, tab_id: &str) -> bool {
        let js = build_site_details_inspector_js();
        self.execute_extension_js_on_tab(tab_id, "site_info", &js);
        true
    }

    pub fn pop_site_details(&self) -> Vec<SiteDetailsRaw> {
        if let Ok(mut shared) = shared_state().lock() {
            std::mem::take(&mut shared.pending_site_details)
        } else {
            Vec::new()
        }
    }

    pub fn pop_export_results(&self) -> Vec<(bool, String)> {
        if let Ok(mut shared) = shared_state().lock() {
            std::mem::take(&mut shared.pending_export_results)
        } else {
            Vec::new()
        }
    }

    pub fn clear_browsing_data(&self, clear_cookies: bool, clear_cache_and_storage: bool) {
        if !clear_cookies && !clear_cache_and_storage {
            return;
        }
        let cef_ready = self.is_cef_ready();
        let browser_ptrs: Vec<usize> = if let Ok(mut shared) = shared_state().lock() {
            if clear_cookies {
                shared.allowed_insecure_hosts.clear();
            }
            if !cef_ready {
                return;
            }
            let mut retained = Vec::new();
            for (tab_id, entry) in shared.tabs.iter() {
                if !shared.incognito_tabs.contains(tab_id) && entry.browser_ptr != 0 {
                    let b = entry.browser_ptr as *mut CefBrowser;
                    unsafe {
                        if let Some(add_ref) = (*b).base.add_ref {
                            add_ref(&mut (*b).base);
                        }
                    }
                    retained.push(entry.browser_ptr);
                }
            }
            retained
        } else {
            return;
        };
        unsafe {
            let task = AuroraClearDataTask::new_raw(
                browser_ptrs,
                clear_cookies,
                clear_cache_and_storage,
                Vec::new(),
                false,
                false,
            );
            let raw_task = task as *mut CefTask;
            // Ownership of `task`'s initial ref transfers to `post_cef_ui_task`.
            let _posted = post_cef_ui_task(raw_task);
        }
    }

    pub fn clear_site_data(&self, tab_id: &str, origin: &str) {
        let clean_origin = canonical_origin_key(origin);
        if clean_origin.is_empty()
            || clean_origin.contains('*')
            || (!clean_origin.starts_with("http://") && !clean_origin.starts_with("https://"))
        {
            return;
        }
        let host = extract_host_from_url(&clean_origin);
        let cef_ready = self.is_cef_ready();
        let browser_ptrs: Vec<usize> = if let Ok(mut shared) = shared_state().lock() {
            if !host.is_empty() {
                shared.allowed_insecure_hosts.remove(&host);
            }
            if !cef_ready {
                return;
            }
            let mut retained = Vec::new();
            if let Some(entry) = shared.tabs.get(tab_id) {
                if entry.browser_ptr != 0 {
                    let b = entry.browser_ptr as *mut CefBrowser;
                    unsafe {
                        if let Some(add_ref) = (*b).base.add_ref {
                            add_ref(&mut (*b).base);
                        }
                    }
                    retained.push(entry.browser_ptr);
                }
            }
            retained
        } else {
            return;
        };
        unsafe {
            let task = AuroraClearDataTask::new_raw(
                browser_ptrs,
                true,
                true,
                vec![clean_origin],
                false,
                false,
            );
            let raw_task = task as *mut CefTask;
            // Ownership of `task`'s initial ref transfers to `post_cef_ui_task`.
            let _posted = post_cef_ui_task(raw_task);
        }
    }

    /// Batched granular site clearing for one or more exact hosts or HTTP(S) origins.
    /// Strictly rejects wildcards, empty entries, and internal schemes; never falls back to clear-all.
    pub fn clear_site_categories(
        &self,
        origins_or_hosts: &[String],
        clear_cookies: bool,
        clear_storage: bool,
    ) -> usize {
        if !clear_cookies && !clear_storage {
            return 0;
        }
        let mut seen = HashSet::new();
        let mut expanded_origins = Vec::new();
        let mut hosts_to_clear = HashSet::new();
        for item in origins_or_hosts {
            if let Some(h) = normalize_site_host(item) {
                hosts_to_clear.insert(h);
            }
            for origin in expand_host_origins(item) {
                if seen.insert(origin.clone()) {
                    expanded_origins.push(origin);
                }
            }
        }
        if expanded_origins.is_empty() {
            return 0;
        }
        let cef_ready = self.is_cef_ready();
        let browser_ptrs: Vec<usize> = if let Ok(mut shared) = shared_state().lock() {
            if clear_cookies {
                for h in &hosts_to_clear {
                    shared.allowed_insecure_hosts.remove(h);
                }
            }
            if !cef_ready {
                return hosts_to_clear.len();
            }
            let mut retained = Vec::new();
            for (tab_id, entry) in shared.tabs.iter() {
                if !shared.incognito_tabs.contains(tab_id) && entry.browser_ptr != 0 {
                    let b = entry.browser_ptr as *mut CefBrowser;
                    unsafe {
                        if let Some(add_ref) = (*b).base.add_ref {
                            add_ref(&mut (*b).base);
                        }
                    }
                    retained.push(entry.browser_ptr);
                    break;
                }
            }
            retained
        } else {
            return 0;
        };
        unsafe {
            let task = AuroraClearDataTask::new_raw(
                browser_ptrs,
                clear_cookies,
                clear_storage,
                expanded_origins,
                false,
                false,
            );
            let raw_task = task as *mut CefTask;
            let _posted = post_cef_ui_task(raw_task);
        }
        hosts_to_clear.len()
    }

    /// Clears only HTTP disk cache & Cache Storage globally (preserves cookies, logins & localStorage).
    pub fn clear_cache_only(&self) {
        let cef_ready = self.is_cef_ready();
        if !cef_ready {
            return;
        }
        let browser_ptrs: Vec<usize> = if let Ok(shared) = shared_state().lock() {
            let mut retained = Vec::new();
            for (tab_id, entry) in shared.tabs.iter() {
                if !shared.incognito_tabs.contains(tab_id) && entry.browser_ptr != 0 {
                    let b = entry.browser_ptr as *mut CefBrowser;
                    unsafe {
                        if let Some(add_ref) = (*b).base.add_ref {
                            add_ref(&mut (*b).base);
                        }
                    }
                    retained.push(entry.browser_ptr);
                    break;
                }
            }
            retained
        } else {
            return;
        };
        unsafe {
            let task = AuroraClearDataTask::new_raw(
                browser_ptrs,
                false,
                true,
                Vec::new(),
                true,
                false,
            );
            let raw_task = task as *mut CefTask;
            let _posted = post_cef_ui_task(raw_task);
        }
    }

    /// Clears only Cache Storage / Service Workers / Shader Cache for specific hosts (preserves cookies & logins).
    pub fn clear_site_cache_only(&self, origins_or_hosts: &[String]) -> usize {
        let mut seen = HashSet::new();
        let mut expanded_origins = Vec::new();
        let mut hosts_to_clear = HashSet::new();
        for item in origins_or_hosts {
            if let Some(h) = normalize_site_host(item) {
                hosts_to_clear.insert(h);
            }
            for origin in expand_host_origins(item) {
                if seen.insert(origin.clone()) {
                    expanded_origins.push(origin);
                }
            }
        }
        if expanded_origins.is_empty() {
            return 0;
        }
        if !self.is_cef_ready() {
            return hosts_to_clear.len();
        }
        let browser_ptrs: Vec<usize> = if let Ok(shared) = shared_state().lock() {
            let mut retained = Vec::new();
            for (tab_id, entry) in shared.tabs.iter() {
                if !shared.incognito_tabs.contains(tab_id) && entry.browser_ptr != 0 {
                    let b = entry.browser_ptr as *mut CefBrowser;
                    unsafe {
                        if let Some(add_ref) = (*b).base.add_ref {
                            add_ref(&mut (*b).base);
                        }
                    }
                    retained.push(entry.browser_ptr);
                    break;
                }
            }
            retained
        } else {
            return 0;
        };
        unsafe {
            let task = AuroraClearDataTask::new_raw(
                browser_ptrs,
                false,
                true,
                expanded_origins,
                true,
                false,
            );
            let raw_task = task as *mut CefTask;
            let _posted = post_cef_ui_task(raw_task);
        }
        hosts_to_clear.len()
    }

    pub fn pop_next_external_prompt(&self) -> Option<ExternalProtocolPrompt> {
        shared_state()
            .lock()
            .ok()
            .and_then(|mut s| s.pending_external_prompts.pop_front())
    }

    pub fn drain_cancelled_external_prompts(&self) -> Vec<u64> {
        shared_state()
            .lock()
            .map(|mut s| std::mem::take(&mut s.cancelled_external_prompt_ids))
            .unwrap_or_default()
    }

    pub fn drain_external_launches(&self) -> Vec<String> {
        shared_state()
            .lock()
            .map(|mut s| std::mem::take(&mut s.pending_external_launches))
            .unwrap_or_default()
    }

    pub fn queue_external_protocol_from_ui(
        &self,
        tab_id: &str,
        page_origin_url: &str,
        raw_url: &str,
        is_incognito: bool,
    ) -> bool {
        match classify_external_protocol_url(raw_url) {
            ExternalUrlAction::NotExternal => false,
            ExternalUrlAction::BlockSilently => true,
            ExternalUrlAction::External {
                scheme,
                url: clean_url,
                app_label,
            } => {
                let origin = canonical_origin_key(page_origin_url);
                let clean_origin = if origin.starts_with("http://") || origin.starts_with("https://")
                {
                    origin
                } else {
                    String::new()
                };
                if let Ok(mut shared) = shared_state().lock() {
                    if let Some(allow_key) = external_protocol_allowlist_key(&clean_origin, &scheme)
                    {
                        let already_allowed = if is_incognito {
                            shared.incognito_external_protocols.contains(&allow_key)
                        } else {
                            shared.persistent_external_protocols.contains(&allow_key)
                        };
                        if already_allowed {
                            shared.pending_external_launches.push(clean_url);
                            return true;
                        }
                    }
                    if shared.pending_external_entries.len() < 8 {
                        let id = NEXT_EXT_PROTOCOL_PROMPT_ID.fetch_add(1, Ordering::Relaxed);
                        let bptr = shared
                            .tabs
                            .get(tab_id)
                            .map(|t| t.browser_ptr)
                            .unwrap_or(0);
                        let can_remember = !is_incognito && !clean_origin.is_empty();
                        shared.pending_external_entries.insert(
                            id,
                            PendingExternalProtocolEntry {
                                tab_id: tab_id.to_string(),
                                browser_ptr: bptr,
                                origin: clean_origin.clone(),
                                scheme: scheme.clone(),
                                url: clean_url.clone(),
                                is_incognito,
                            },
                        );
                        shared
                            .pending_external_prompts
                            .push_back(ExternalProtocolPrompt {
                                id,
                                tab_id: tab_id.to_string(),
                                scheme,
                                app_label,
                                origin: clean_origin,
                                url: clean_url,
                                is_incognito,
                                can_remember,
                            });
                    }
                }
                true
            }
        }
    }

    pub fn resolve_external_prompt(
        &self,
        prompt_id: u64,
        allow: bool,
        remember: bool,
    ) -> Option<(String, Option<String>, Option<String>)> {
        shared_state().lock().ok().and_then(|mut s| {
            let entry = s.pending_external_entries.remove(&prompt_id)?;
            s.pending_external_prompts.retain(|p| p.id != prompt_id);
            let launch_url = if allow && is_safe_external_protocol_uri(&entry.url) {
                Some(entry.url)
            } else {
                None
            };
            let mut new_allowlist_entry = None;
            if allow && remember {
                if let Some(key) = external_protocol_allowlist_key(&entry.origin, &entry.scheme) {
                    if entry.is_incognito {
                        s.incognito_external_protocols.insert(key);
                    } else if s.persistent_external_protocols.insert(key.clone()) {
                        new_allowlist_entry = Some(key);
                    }
                }
            }
            Some((entry.tab_id, launch_url, new_allowlist_entry))
        })
    }

    pub fn drain_find_results(&self) -> HashMap<String, (i32, i32)> {
        shared_state()
            .lock()
            .map(|mut s| std::mem::take(&mut s.find_results))
            .unwrap_or_default()
    }

    pub fn set_intercept_escape_shortcut(&self, intercept: bool) {
        if let Ok(mut shared) = shared_state().lock() {
            shared.intercept_escape_shortcut = intercept;
        }
    }

    pub fn drain_shortcut_events(&self) -> Vec<String> {
        shared_state()
            .lock()
            .map(|mut s| s.pending_shortcuts.drain(..).collect())
            .unwrap_or_default()
    }

    pub fn set_ui_holds_focus(&self, holds: bool) {
        if let Ok(mut shared) = shared_state().lock() {
            shared.ui_holds_focus = holds;
        }
    }

    pub fn is_parent_focus_grace_active(&self) -> bool {
        shared_state()
            .lock()
            .ok()
            .and_then(|s| s.parent_focus_grace_until)
            .map(|t| std::time::Instant::now() < t)
            .unwrap_or(false)
    }

    pub fn take_cef_got_focus(&self) -> bool {
        shared_state()
            .lock()
            .map(|mut s| std::mem::take(&mut s.pending_cef_got_focus))
            .unwrap_or(false)
    }

    pub fn focus_parent_window_if_child_focused(&self) {
        if self.is_child_hwnd_focused() {
            self.focus_parent_window();
        }
    }

    pub fn focus_parent_window(&self) {
        let now = std::time::Instant::now();
        let ptrs: Vec<usize> = shared_state()
            .lock()
            .map(|mut s| {
                s.parent_focus_grace_until =
                    Some(now + std::time::Duration::from_millis(280));
                s.parent_focus_bounce_until =
                    Some(now + std::time::Duration::from_millis(110));
                s.pending_cef_got_focus = false;
                let mut retained = Vec::new();
                for (tid, entry) in s.tabs.iter() {
                    if tid.as_str() == "__ext_popup__" || entry.browser_ptr == 0 {
                        continue;
                    }
                    let browser = entry.browser_ptr as *mut CefBrowser;
                    if !browser.is_null() {
                        unsafe {
                            if let Some(add_ref) = (*browser).base.add_ref {
                                add_ref(&mut (*browser).base);
                            }
                        }
                        retained.push(entry.browser_ptr);
                    }
                }
                retained
            })
            .unwrap_or_default();

        trace_log(&format!("focus_parent_window ptrs={}", ptrs.len()));

        // Never call AttachThreadInput or synchronous SetFocus inside Slint/winit
        // input callbacks: that triggers re-entrant WM_SETFOCUS/WM_KILLFOCUS and
        // cross-thread deadlocks with CEF TID_UI. Release CEF focus asynchronously;
        // callers outside event dispatch may follow up with `focus_parent_hwnd_no_attach`.
        if !ptrs.is_empty() {
            unsafe {
                let task = AuroraFocusTask::new_retained_raw(ptrs, false);
                let raw_task = &mut (*task).raw as *mut CefTask;
                // Ownership of `task`'s initial ref transfers to `post_cef_ui_task`.
                let _posted = post_cef_ui_task(raw_task);
            }
        }
    }

    /// Moves Win32 keyboard focus back to the parent Slint window WITHOUT calling
    /// `AttachThreadInput`. Must only be called outside active Slint/winit event
    /// callbacks (e.g., from a deferred `Timer::single_shot`).
    pub fn focus_parent_hwnd_no_attach(&self) {
        #[cfg(target_os = "windows")]
        {
            use windows_sys::Win32::Foundation::HWND;
            use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                GetForegroundWindow, GetWindowThreadProcessId, IsChild,
            };
            let hwnd = self.parent_hwnd.read().ok().and_then(|g| *g).unwrap_or(0);
            if hwnd == 0 || !is_valid_win32_window(hwnd) {
                return;
            }
            unsafe {
                let parent_h = hwnd as HWND;
                let mut owner_pid: u32 = 0;
                let tid = GetWindowThreadProcessId(parent_h, &mut owner_pid);
                if tid == 0 || owner_pid != std::process::id() {
                    return;
                }
                let fg = GetForegroundWindow();
                let fg_is_ours =
                    fg == parent_h || (!fg.is_null() && IsChild(parent_h, fg) != 0);
                if !fg_is_ours {
                    return;
                }
                if GetFocus() != parent_h {
                    SetFocus(parent_h);
                }
            }
        }
    }

    pub fn focus_tab_browser(&self, tab_id: &str) {
        if let Ok(mut shared) = shared_state().lock() {
            shared.parent_focus_grace_until = None;
            shared.parent_focus_bounce_until = None;
        }
        if let Some(retained) = self.retain_tab_browser(tab_id) {
            unsafe {
                let task = AuroraFocusTask::new_retained_raw(vec![retained.into_raw_usize()], true);
                let raw_task = &mut (*task).raw as *mut CefTask;
                // Ownership of `task`'s initial ref transfers to `post_cef_ui_task`.
                let _posted = post_cef_ui_task(raw_task);
            }
        }
    }

    pub fn is_child_hwnd_focused(&self) -> bool {
        #[cfg(target_os = "windows")]
        {
            use windows_sys::Win32::Foundation::HWND;
            use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus;
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId, IsChild,
                GUITHREADINFO,
            };
            let parent = self.parent_hwnd.read().ok().and_then(|g| *g).unwrap_or(0);
            if parent == 0 {
                return false;
            }
            let parent_h = parent as HWND;
            unsafe {
                let fg = GetForegroundWindow();
                if fg != parent_h && (fg.is_null() || IsChild(parent_h, fg) == 0) {
                    return false;
                }
                let local_focus = GetFocus();
                if !local_focus.is_null()
                    && local_focus != parent_h
                    && IsChild(parent_h, local_focus) != 0
                {
                    return true;
                }
                let mut gui: GUITHREADINFO = std::mem::zeroed();
                gui.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
                if GetGUIThreadInfo(0, &mut gui) != 0
                    && !gui.hwndFocus.is_null()
                    && gui.hwndFocus != parent_h
                    && IsChild(parent_h, gui.hwndFocus) != 0
                {
                    return true;
                }
                if let Ok(map) = self.tab_hwnds.lock() {
                    let mut checked_tids = HashSet::new();
                    for &ch in map.values() {
                        if ch == 0 {
                            continue;
                        }
                        let ctid = GetWindowThreadProcessId(ch as HWND, std::ptr::null_mut());
                        if ctid != 0 && checked_tids.insert(ctid) {
                            let mut cgui: GUITHREADINFO = std::mem::zeroed();
                            cgui.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
                            if GetGUIThreadInfo(ctid, &mut cgui) != 0
                                && !cgui.hwndFocus.is_null()
                                && cgui.hwndFocus != parent_h
                                && IsChild(parent_h, cgui.hwndFocus) != 0
                            {
                                return true;
                            }
                        }
                    }
                }
                false
            }
        }
        #[cfg(not(target_os = "windows"))]
        false
    }

    pub fn set_download_preferences(&self, dir: PathBuf, ask_where_to_save: bool) {
        if let Ok(mut shared) = shared_state().lock() {
            shared.download_dir = dir;
            shared.ask_where_to_save = ask_where_to_save;
        }
    }

    pub fn drain_download_events(&self) -> Vec<CefDownloadSnapshot> {
        shared_state()
            .lock()
            .map(|mut s| s.pending_downloads.drain().map(|(_, v)| v).collect())
            .unwrap_or_default()
    }

    pub fn start_download(&self, tab_id: &str, url: &str) -> bool {
        let Some(retained) = self.retain_tab_browser(tab_id) else {
            return false;
        };
        unsafe {
            let task = AuroraHostActionTask::new_retained_raw(
                retained.into_raw_usize(),
                HostActionOp::StartDownload(url.to_string()),
            );
            let raw_task = &mut (*task).raw as *mut CefTask;
            post_cef_ui_task(raw_task)
        }
    }

    fn take_download_callback_ref(&self, cef_id: u32) -> Option<*mut CefDownloadItemCallback> {
        let shared = shared_state().lock().ok()?;
        let ptr = *shared.download_callbacks.get(&cef_id)?;
        let cb = ptr as *mut CefDownloadItemCallback;
        if cb.is_null() {
            return None;
        }
        unsafe {
            if let Some(add_ref) = (*cb).base.add_ref {
                add_ref(&mut (*cb).base);
            }
        }
        Some(cb)
    }

    pub fn pause_download(&self, cef_id: u32) -> bool {
        let Some(cb) = self.take_download_callback_ref(cef_id) else {
            return false;
        };
        unsafe {
            let ok = if let Some(pause_fn) = (*cb).pause {
                pause_fn(cb);
                true
            } else {
                false
            };
            if let Some(rel) = (*cb).base.release {
                rel(&mut (*cb).base);
            }
            ok
        }
    }

    pub fn resume_download(&self, cef_id: u32) -> bool {
        let Some(cb) = self.take_download_callback_ref(cef_id) else {
            return false;
        };
        unsafe {
            let ok = if let Some(resume_fn) = (*cb).resume {
                resume_fn(cb);
                true
            } else {
                false
            };
            if let Some(rel) = (*cb).base.release {
                rel(&mut (*cb).base);
            }
            ok
        }
    }

    pub fn cancel_download(&self, cef_id: u32) -> bool {
        let Some(cb) = self.take_download_callback_ref(cef_id) else {
            return false;
        };
        unsafe {
            let ok = if let Some(cancel_fn) = (*cb).cancel {
                cancel_fn(cb);
                true
            } else {
                false
            };
            if let Some(rel) = (*cb).base.release {
                rel(&mut (*cb).base);
            }
            ok
        }
    }

    fn retain_tab_browser(&self, tab_id: &str) -> Option<RetainedCefBrowser> {
        let browser = {
            let shared = shared_state().lock().ok()?;
            let ptr = shared.tabs.get(tab_id)?.browser_ptr;
            let b = ptr as *mut CefBrowser;
            if b.is_null() {
                return None;
            }
            unsafe {
                if let Some(add_ref) = (*b).base.add_ref {
                    add_ref(&mut (*b).base);
                }
            }
            b
        };
        let retained = RetainedCefBrowser(browser);
        let valid = unsafe {
            (*retained.as_ptr())
                .is_valid
                .map(|f| f(retained.as_ptr()) != 0)
                .unwrap_or(false)
        };
        if valid {
            Some(retained)
        } else {
            None
        }
    }

    pub fn find_in_tab(
        &self,
        tab_id: &str,
        search_text: &str,
        forward: bool,
        match_case: bool,
        find_next: bool,
    ) -> bool {
        if search_text.is_empty() {
            self.stop_finding(tab_id, true);
            return false;
        }
        let Some(retained) = self.retain_tab_browser(tab_id) else {
            return false;
        };
        let browser = retained.as_ptr();
        if let Ok(mut shared) = shared_state().lock() {
            shared.active_find_tabs.insert(tab_id.to_string());
        }
        unsafe {
            if let Some(get_host) = (*browser).get_host {
                let host = get_host(browser);
                if !host.is_null() {
                    if let Some(find_fn) = (*host).find {
                        let query_s = OwnedCefString::from_str(search_text);
                        find_fn(
                            host,
                            &query_s.raw,
                            if forward { 1 } else { 0 },
                            if match_case { 1 } else { 0 },
                            if find_next { 1 } else { 0 },
                        );
                    }
                    if let Some(rel) = (*host).base.release {
                        rel(&mut (*host).base);
                    }
                    return true;
                }
            }
        }
        false
    }

    pub fn toggle_tab_pip(&self, tab_id: &str) -> bool {
        let js = "(function(){try{\
            if(document.pictureInPictureElement){document.exitPictureInPicture().catch(function(){});return;}\
            var vids=[].slice.call(document.querySelectorAll('video')).filter(function(v){return v.readyState>=1;});\
            if(!vids.length)return;\
            vids.sort(function(a,b){return ((b.clientWidth*b.clientHeight)+(b.paused?0:1e9))-((a.clientWidth*a.clientHeight)+(a.paused?0:1e9));});\
            if(typeof vids[0].requestPictureInPicture==='function'){vids[0].requestPictureInPicture().catch(function(){});}\
        }catch(_e){}})();";
        self.execute_extension_js_on_tab(tab_id, "pip", js);
        true
    }

    pub fn toggle_tab_media_play_pause(&self, tab_id: &str) -> bool {
        let js = "(function(){try{\
            var els=[].slice.call(document.querySelectorAll('video,audio'));\
            var playing=els.filter(function(e){return !e.paused&&!e.ended;});\
            if(playing.length){playing.forEach(function(e){e.pause();});}\
            else if(els.length){els[0].play().catch(function(){});}\
        }catch(_e){}})();";
        self.execute_extension_js_on_tab(tab_id, "media", js);
        true
    }

    pub fn toggle_reader_mode(&self, tab_id: &str) -> bool {
        let js = r##"(function(){try{
            var id='__aurora_reader_overlay__';
            var existing=document.getElementById(id);
            if(existing){
                if(existing.__krKey){window.removeEventListener('keydown',existing.__krKey);}
                existing.remove();
                document.documentElement.style.overflow='';
                return;
            }
            var root=document.querySelector('article')||document.querySelector('[role="main"]')||document.querySelector('main');
            if(!root){
                var best=null,bestScore=0;
                var candidates=document.querySelectorAll('div,section');
                for(var i=0;i<candidates.length;i++){
                    var el=candidates[i];
                    var ps=el.querySelectorAll('p');
                    if(ps.length<2)continue;
                    var len=0;
                    for(var j=0;j<ps.length;j++){len+=(ps[j].innerText||'').length;}
                    if(len>bestScore){bestScore=len;best=el;}
                }
                root=best||document.body;
            }
            var titleEl=document.querySelector('article h1, main h1, h1');
            var pageTitle=(titleEl&&titleEl.innerText?titleEl.innerText:document.title||'Reading View').trim();
            var clone=root.cloneNode(true);
            var drop=clone.querySelectorAll('script,style,noscript,iframe,nav,aside,footer,header,form,button,input,svg,[role="navigation"],[role="banner"],[aria-hidden="true"]');
            for(var k=0;k<drop.length;k++){drop[k].remove();}
            var rawText=(clone.innerText||'').replace(/\s+/g,' ').trim();
            var words=rawText?rawText.split(' ').length:0;
            var mins=Math.max(1,Math.round(words/220));
            var theme=localStorage.getItem('__aurora_reader_theme__')||'sepia';
            var size=parseInt(localStorage.getItem('__aurora_reader_size__')||'19',10);
            if(isNaN(size)||size<14||size>30)size=19;
            var palettes={
                light:{bg:'#fafaf9',fg:'#1c1917',muted:'#57534e',bar:'#f5f5f4',border:'#e7e5e4',btn:'#ffffff',accent:'#2563eb'},
                sepia:{bg:'#f6f1e4',fg:'#3a2e1f',muted:'#6f5d47',bar:'#efe8d6',border:'#dfd4bc',btn:'#faf6ec',accent:'#b45309'},
                dark:{bg:'#14161a',fg:'#e5e7eb',muted:'#9ca3af',bar:'#1c1f26',border:'#2a2f3a',btn:'#242933',accent:'#60a5fa'}
            };
            var overlay=document.createElement('div');
            overlay.id=id;
            overlay.style.cssText='position:fixed;inset:0;z-index:2147483647;overflow-y:auto;font-family:Georgia,Cambria,"Times New Roman",serif;transition:background .18s,color .18s;';
            var bar=document.createElement('div');
            bar.style.cssText='position:sticky;top:0;display:flex;align-items:center;justify-content:space-between;gap:12px;padding:10px 24px;font-family:"Segoe UI",system-ui,sans-serif;font-size:13px;z-index:2;';
            var meta=document.createElement('div');
            meta.style.cssText='display:flex;align-items:center;gap:10px;min-width:0;';
            var badge=document.createElement('span');
            badge.textContent='Reading Mode';
            badge.style.cssText='font-weight:600;white-space:nowrap;';
            var readInfo=document.createElement('span');
            readInfo.textContent=mins+' min read · '+words+' words';
            readInfo.style.cssText='opacity:.78;white-space:nowrap;';
            meta.appendChild(badge);
            meta.appendChild(readInfo);
            var controls=document.createElement('div');
            controls.style.cssText='display:flex;align-items:center;gap:6px;';
            function mkBtn(label,fn){
                var b=document.createElement('button');
                b.type='button';
                b.textContent=label;
                b.style.cssText='padding:4px 10px;border-radius:6px;cursor:pointer;font-size:12px;font-weight:500;';
                b.onclick=fn;
                return b;
            }
            var bodyWrap=document.createElement('div');
            bodyWrap.style.cssText='max-width:740px;margin:0 auto;padding:36px 28px 96px;line-height:1.72;';
            var h1=document.createElement('h1');
            h1.textContent=pageTitle;
            h1.style.cssText='font-size:2em;line-height:1.25;margin:0 0 10px;font-weight:700;';
            var srcUrl=document.createElement('div');
            srcUrl.textContent=location.hostname.replace(/^www\./,'');
            srcUrl.style.cssText='font-family:"Segoe UI",system-ui,sans-serif;font-size:13px;margin:0 0 28px;opacity:.72;';
            var content=document.createElement('div');
            content.appendChild(clone);
            var imgs=content.querySelectorAll('img');
            for(var im=0;im<imgs.length;im++){imgs[im].style.cssText='max-width:100%;height:auto;border-radius:8px;margin:18px 0;';}
            var pres=content.querySelectorAll('pre,code');
            for(var pr=0;pr<pres.length;pr++){pres[pr].style.fontFamily='Consolas,monospace';pres[pr].style.overflowX='auto';}
            bodyWrap.appendChild(h1);
            bodyWrap.appendChild(srcUrl);
            bodyWrap.appendChild(content);
            var buttons=[];
            function applyStyle(){
                var p=palettes[theme]||palettes.sepia;
                overlay.style.background=p.bg;
                overlay.style.color=p.fg;
                bar.style.background=p.bar;
                bar.style.borderBottom='1px solid '+p.border;
                bodyWrap.style.fontSize=size+'px';
                for(var bi=0;bi<buttons.length;bi++){
                    var b=buttons[bi];
                    b.style.background=p.btn;
                    b.style.color=p.fg;
                    b.style.border='1px solid '+p.border;
                }
                localStorage.setItem('__aurora_reader_theme__',theme);
                localStorage.setItem('__aurora_reader_size__',String(size));
            }
            var stopSpeech=function(){try{if(window.speechSynthesis){window.speechSynthesis.cancel();}}catch(_e){}};
            var speaking=false;
            var bListen=mkBtn('Listen',function(){
                try{
                    if(!window.speechSynthesis)return;
                    if(speaking){stopSpeech();speaking=false;bListen.textContent='Listen';return;}
                    stopSpeech();
                    var u=new SpeechSynthesisUtterance((pageTitle+'. '+rawText).slice(0,12000));
                    u.rate=1.0;
                    u.onend=function(){speaking=false;bListen.textContent='Listen';};
                    u.onerror=function(){speaking=false;bListen.textContent='Listen';};
                    speaking=true;
                    bListen.textContent='Stop';
                    window.speechSynthesis.speak(u);
                }catch(_e){}
            });
            var bMinus=mkBtn('A−',function(){size=Math.max(14,size-1);applyStyle();});
            var bPlus=mkBtn('A+',function(){size=Math.min(30,size+1);applyStyle();});
            var bLight=mkBtn('Light',function(){theme='light';applyStyle();});
            var bSepia=mkBtn('Sepia',function(){theme='sepia';applyStyle();});
            var bDark=mkBtn('Dark',function(){theme='dark';applyStyle();});
            var bClose=mkBtn('Close (Esc)',function(){
                stopSpeech();
                if(overlay.__krKey){window.removeEventListener('keydown',overlay.__krKey);}
                overlay.remove();
                document.documentElement.style.overflow='';
            });
            buttons=[bListen,bMinus,bPlus,bLight,bSepia,bDark,bClose];
            buttons.forEach(function(b){controls.appendChild(b);});
            bar.appendChild(meta);
            bar.appendChild(controls);
            overlay.appendChild(bar);
            overlay.appendChild(bodyWrap);
            var onKey=function(ev){
                if(ev.key==='Escape'){
                    ev.preventDefault();
                    stopSpeech();
                    window.removeEventListener('keydown',onKey);
                    overlay.remove();
                    document.documentElement.style.overflow='';
                }
            };
            overlay.__krKey=onKey;
            window.addEventListener('keydown',onKey);
            document.documentElement.style.overflow='hidden';
            document.body.appendChild(overlay);
            applyStyle();
        }catch(_e){}})();"##;
        self.execute_extension_js_on_tab(tab_id, "reader", js);
        true
    }

    /// Explicitly fills address fields on the target tab from user-triggered Autofill Vault action.
    pub fn fill_address_on_tab(&self, tab_id: &str, data: &serde_json::Value) -> bool {
        if !self.is_cef_ready() {
            return false;
        }
        let Ok(raw_json) = serde_json::to_string(data) else {
            return false;
        };
        let safe_json = raw_json
            .replace("</", "<\\/")
            .replace('\u{2028}', "\\u2028")
            .replace('\u{2029}', "\\u2029");
        let js = format!(
            r##"(function(){{try{{
            var d = {safe_json};
            function isVisible(el){{
                if(!el||el.disabled||el.readOnly)return false;
                var t=(el.type||'').toLowerCase();
                if(t==='hidden'||t==='submit'||t==='button'||t==='checkbox'||t==='radio'||t==='password'||t==='file')return false;
                var r=el.getBoundingClientRect();
                return r.width>0&&r.height>0;
            }}
            function setVal(el,val){{
                if(!val)return false;
                try{{
                    if(el.tagName==='SELECT'){{
                        var vl=String(val).toLowerCase();
                        for(var i=0;i<el.options.length;i++){{
                            var o=el.options[i];
                            if(String(o.value).toLowerCase()===vl||String(o.text).toLowerCase()===vl){{
                                el.selectedIndex=i;
                                el.dispatchEvent(new Event('change',{{bubbles:true}}));
                                return true;
                            }}
                        }}
                        return false;
                    }}
                    var proto=el.tagName==='TEXTAREA'?window.HTMLTextAreaElement.prototype:window.HTMLInputElement.prototype;
                    var desc=Object.getOwnPropertyDescriptor(proto,'value');
                    if(desc&&desc.set)desc.set.call(el,String(val));
                    else el.value=String(val);
                    el.dispatchEvent(new Event('input',{{bubbles:true}}));
                    el.dispatchEvent(new Event('change',{{bubbles:true}}));
                    return true;
                }}catch(_e){{return false;}}
            }}
            var rules=[
                {{val:d.email,ac:['email'],re:/(^|[^a-z])(e-?mail)([^a-z]|$)/i}},
                {{val:d.phone,ac:['tel','tel-national'],re:/(^|[^a-z])(phone|tel|mobile|cell)([^a-z]|$)/i}},
                {{val:d.firstName,ac:['given-name'],re:/(first.?name|fname|given.?name)/i}},
                {{val:d.lastName,ac:['family-name'],re:/(last.?name|lname|surname|family.?name)/i}},
                {{val:d.fullName,ac:['name'],re:/(full.?name|your.?name|recipient|^name$)/i}},
                {{val:d.organization,ac:['organization'],re:/(company|organization|org|business)/i}},
                {{val:d.apartment,ac:['address-line2'],re:/(apt|suite|unit|address.?2|line.?2|flat)/i}},
                {{val:d.street,ac:['street-address','address-line1'],re:/(street|address.?1|line.?1|addr(?!ess.?2))/i}},
                {{val:d.city,ac:['address-level2'],re:/(^|[^a-z])(city|town|locality)([^a-z]|$)/i}},
                {{val:d.state,ac:['address-level1'],re:/(^|[^a-z])(state|province|region|county)([^a-z]|$)/i}},
                {{val:d.postalCode,ac:['postal-code'],re:/(postal|zip|post.?code)/i}},
                {{val:d.country,ac:['country','country-name'],re:/(^|[^a-z])(country)([^a-z]|$)/i}}
            ];
            var fields=document.querySelectorAll('input,textarea,select');
            var count=0;
            for(var i=0;i<fields.length;i++){{
                var el=fields[i];
                if(!isVisible(el))continue;
                var ac=(el.getAttribute('autocomplete')||'').toLowerCase().trim();
                var acTok=ac.split(/\s+/).pop()||'';
                var meta=[el.name||'',el.id||'',el.getAttribute('placeholder')||'',el.getAttribute('aria-label')||''].join(' ');
                var matched=null;
                for(var r=0;r<rules.length;r++){{
                    if(rules[r].val&&rules[r].ac.indexOf(acTok)>=0){{matched=rules[r].val;break;}}
                }}
                if(!matched){{
                    for(var r2=0;r2<rules.length;r2++){{
                        if(rules[r2].val&&rules[r2].re.test(meta)){{matched=rules[r2].val;break;}}
                    }}
                }}
                if(matched&&setVal(el,matched))count++;
            }}
            var t=document.getElementById('__aurora_af_toast__');
            if(!t){{t=document.createElement('div');t.id='__aurora_af_toast__';document.body.appendChild(t);}}
            t.textContent=count>0?('Aurora filled '+count+' address field'+(count===1?'':'s')):'No matching address fields found';
            t.style.cssText='position:fixed;bottom:20px;right:20px;z-index:2147483647;background:#1c1c1e;color:#f5f5f7;padding:10px 14px;border-radius:10px;font:500 13px system-ui,sans-serif;box-shadow:0 8px 24px rgba(0,0,0,.28);pointer-events:none;';
            clearTimeout(t.__tm);t.__tm=setTimeout(function(){{try{{t.remove();}}catch(_){{}}}},2600);
        }}catch(_e){{}}}})();"##
        );
        self.execute_extension_js_on_tab(tab_id, "autofill", &js);
        true
    }

    /// Explicitly fills payment card fields on the target tab upon direct user action only.
    pub fn fill_card_on_tab(&self, tab_id: &str, data: &serde_json::Value) -> bool {
        if !self.is_cef_ready() {
            return false;
        }
        let Ok(raw_json) = serde_json::to_string(data) else {
            return false;
        };
        let safe_json = raw_json
            .replace("</", "<\\/")
            .replace('\u{2028}', "\\u2028")
            .replace('\u{2029}', "\\u2029");
        let js = format!(
            r##"(function(){{try{{
            var d = {safe_json};
            function isVisible(el){{
                if(!el||el.disabled||el.readOnly)return false;
                var t=(el.type||'').toLowerCase();
                if(t==='hidden'||t==='submit'||t==='button'||t==='checkbox'||t==='radio'||t==='file')return false;
                var r=el.getBoundingClientRect();
                return r.width>0&&r.height>0;
            }}
            function setVal(el,val){{
                if(!val)return false;
                try{{
                    if(el.tagName==='SELECT'){{
                        var vl=String(val).toLowerCase();
                        var num=String(parseInt(vl,10));
                        for(var i=0;i<el.options.length;i++){{
                            var o=el.options[i];
                            var ov=String(o.value).toLowerCase();
                            var ot=String(o.text).toLowerCase();
                            if(ov===vl||ot===vl||ov===num||ot===num||ot.indexOf(vl)===0){{
                                el.selectedIndex=i;
                                el.dispatchEvent(new Event('change',{{bubbles:true}}));
                                return true;
                            }}
                        }}
                        return false;
                    }}
                    var desc=Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype,'value');
                    if(desc&&desc.set)desc.set.call(el,String(val));
                    else el.value=String(val);
                    el.dispatchEvent(new Event('input',{{bubbles:true}}));
                    el.dispatchEvent(new Event('change',{{bubbles:true}}));
                    return true;
                }}catch(_e){{return false;}}
            }}
            var rules=[
                {{val:d.cardNumber,ac:['cc-number'],re:/(card.?num|cc.?num|cardnumber|pan)/i}},
                {{val:d.cardholderName,ac:['cc-name'],re:/(name.?on.?card|card.?holder|cc.?name)/i}},
                {{val:d.expCombined,ac:['cc-exp'],re:/(exp(iry|iration)?(\s*date)?|mm\s*\/\s*yy)/i}},
                {{val:d.expMonth,ac:['cc-exp-month'],re:/(exp.?month|cc.?month|month)/i}},
                {{val:d.expYear,ac:['cc-exp-year'],re:/(exp.?year|cc.?year|year)/i}},
                {{val:d.cvv,ac:['cc-csc'],re:/(cvv|cvc|csc|security.?code)/i}},
                {{val:d.billingZip,ac:['postal-code'],re:/(billing.?zip|zip|postal)/i}}
            ];
            var fields=document.querySelectorAll('input,select');
            var count=0;
            for(var i=0;i<fields.length;i++){{
                var el=fields[i];
                if(!isVisible(el))continue;
                var ac=(el.getAttribute('autocomplete')||'').toLowerCase().trim();
                var acTok=ac.split(/\s+/).pop()||'';
                var meta=[el.name||'',el.id||'',el.getAttribute('placeholder')||'',el.getAttribute('aria-label')||''].join(' ');
                var matched=null;
                for(var r=0;r<rules.length;r++){{
                    if(rules[r].val&&rules[r].ac.indexOf(acTok)>=0){{matched=rules[r].val;break;}}
                }}
                if(!matched){{
                    for(var r2=0;r2<rules.length;r2++){{
                        if(rules[r2].val&&rules[r2].re.test(meta)){{matched=rules[r2].val;break;}}
                    }}
                }}
                if(matched&&setVal(el,matched))count++;
            }}
            var t=document.getElementById('__aurora_af_toast__');
            if(!t){{t=document.createElement('div');t.id='__aurora_af_toast__';document.body.appendChild(t);}}
            t.textContent=count>0?('Aurora filled '+count+' payment field'+(count===1?'':'s')):'No matching payment fields found';
            t.style.cssText='position:fixed;bottom:20px;right:20px;z-index:2147483647;background:#1c1c1e;color:#f5f5f7;padding:10px 14px;border-radius:10px;font:500 13px system-ui,sans-serif;box-shadow:0 8px 24px rgba(0,0,0,.28);pointer-events:none;';
            clearTimeout(t.__tm);t.__tm=setTimeout(function(){{try{{t.remove();}}catch(_){{}}}},2600);
        }}catch(_e){{}}}})();"##
        );
        self.execute_extension_js_on_tab(tab_id, "autofill", &js);
        true
    }

    pub fn print_page_to_pdf(&self, tab_id: &str, output_path: PathBuf) -> bool {
        let params = serde_json::json!({
            "printBackground": true,
            "preferCSSPageSize": true,
            "marginTop": 0.4,
            "marginBottom": 0.4,
            "marginLeft": 0.4,
            "marginRight": 0.4
        });
        self.capture_page_via_cdp(tab_id, "Page.printToPDF", params, output_path, "PDF")
    }

    pub fn capture_page_screenshot(&self, tab_id: &str, output_path: PathBuf) -> bool {
        let params = serde_json::json!({
            "format": "png",
            "captureBeyondViewport": true,
            "fromSurface": true
        });
        self.capture_page_via_cdp(
            tab_id,
            "Page.captureScreenshot",
            params,
            output_path,
            "Screenshot",
        )
    }

    fn capture_page_via_cdp(
        &self,
        tab_id: &str,
        method: &'static str,
        params: serde_json::Value,
        output_path: PathBuf,
        label: &'static str,
    ) -> bool {
        if !self.is_cef_ready() {
            return false;
        }
        let Some(retained) = self.retain_tab_browser(tab_id) else {
            return false;
        };
        let message_id = NEXT_CDP_CAPTURE_ID.fetch_add(1, Ordering::Relaxed);
        let payload = serde_json::json!({
            "id": message_id,
            "method": method,
            "params": params
        })
        .to_string();
        unsafe {
            let task = AuroraCdpCaptureTask::new_retained_raw(
                retained.into_raw_usize(),
                message_id,
                payload,
                output_path,
                label,
            );
            let raw_task = &mut (*task).raw as *mut CefTask;
            post_cef_ui_task(raw_task)
        }
    }

    pub fn sleep_tab_browser(&self, tab_id: &str) {
        self.close_tab_browser(tab_id);
    }

    pub fn stop_finding(&self, tab_id: &str, clear_selection: bool) {
        let should_stop = shared_state()
            .lock()
            .map(|mut s| {
                let had_result = s.find_results.remove(tab_id).is_some();
                let was_active = s.active_find_tabs.remove(tab_id);
                had_result || was_active
            })
            .unwrap_or(false);
        if !should_stop {
            return;
        }
        let Some(retained) = self.retain_tab_browser(tab_id) else {
            return;
        };
        unsafe {
            let task = AuroraStopFindingTask::new_retained_raw(
                retained.into_raw_usize(),
                clear_selection,
            );
            let raw_task = &mut (*task).raw as *mut CefTask;
            // Ownership of `task`'s initial ref transfers to `post_cef_ui_task`.
            let _posted = post_cef_ui_task(raw_task);
        }
    }

    pub fn set_pending_zoom_percent(&self, tab_id: &str, percent: i32) {
        let clamped = percent.clamp(25, 500);
        if let Ok(mut shared) = shared_state().lock() {
            if clamped == 100 {
                shared.pending_initial_zooms.remove(tab_id);
            } else {
                shared.pending_initial_zooms.insert(tab_id.to_string(), clamped);
            }
        }
    }

    pub fn request_zoom_sync(&self, tab_id: &str) {
        let Some(retained) = self.retain_tab_browser(tab_id) else {
            return;
        };
        unsafe {
            let task = AuroraZoomSyncTask::new_retained_raw(retained.into_raw_usize());
            let raw_task = &mut (*task).raw as *mut CefTask;
            // Ownership of `task`'s initial ref transfers to `post_cef_ui_task`.
            let _posted = post_cef_ui_task(raw_task);
        }
    }

    pub fn set_tab_zoom_percent(&self, tab_id: &str, percent: i32) -> bool {
        let clamped = percent.clamp(25, 500);
        let Some(retained) = self.retain_tab_browser(tab_id) else {
            return false;
        };
        let level = percent_to_cef_zoom_level(clamped);
        let posted = unsafe {
            let task = AuroraHostActionTask::new_retained_raw(
                retained.into_raw_usize(),
                HostActionOp::SetZoom(level, clamped),
            );
            let raw_task = &mut (*task).raw as *mut CefTask;
            post_cef_ui_task(raw_task)
        };
        if posted {
            if let Ok(mut shared) = shared_state().lock() {
                if let Some(entry) = shared.tabs.get_mut(tab_id) {
                    entry.last_zoom_percent = Some(clamped);
                    entry.zoom_percent = None;
                    entry.zoom_sync_hold_until =
                        Some(std::time::Instant::now() + std::time::Duration::from_millis(220));
                }
            }
            self.request_zoom_sync(tab_id);
        }
        posted
    }

    pub fn zoom_tab(&self, tab_id: &str, command: i32) -> bool {
        let current = shared_state()
            .lock()
            .ok()
            .and_then(|s| s.tabs.get(tab_id).and_then(|e| e.last_zoom_percent))
            .unwrap_or(100);
        let next = match command {
            1 => 100,
            2 => step_zoom_percent(current, 1),
            0 => step_zoom_percent(current, -1),
            _ => return false,
        };
        self.set_tab_zoom_percent(tab_id, next)
    }

    pub fn set_tab_audio_muted(&self, tab_id: &str, muted: bool) -> bool {
        let Some(retained) = self.retain_tab_browser(tab_id) else {
            return false;
        };
        let browser = retained.as_ptr();
        unsafe {
            if let Some(get_host) = (*browser).get_host {
                let host = get_host(browser);
                if !host.is_null() {
                    if let Some(mute_fn) = (*host).set_audio_muted {
                        mute_fn(host, if muted { 1 } else { 0 });
                    }
                    if let Some(rel) = (*host).base.release {
                        rel(&mut (*host).base);
                    }
                    return true;
                }
            }
        }
        false
    }

    pub fn print_tab(&self, tab_id: &str) -> bool {
        self.exec_frame_edit_cmd(tab_id, "print")
    }

    unsafe fn show_devtools_on_host(
        host: *mut CefBrowserHost,
        already_open: bool,
        inspect_at: CefPoint,
    ) -> bool {
        let Some(show_dt) = (*host).show_dev_tools else {
            return false;
        };
        const WS_OVERLAPPEDWINDOW_VISIBLE: u32 = 0x00CF_0000 | 0x1000_0000 | 0x0200_0000;
        const CEF_RUNTIME_STYLE_ALLOY: i32 = 2;
        let title_str = OwnedCefString::from_str("Aurora DevTools");
        let mut win_info = CefWindowInfo::default();
        win_info.style = WS_OVERLAPPEDWINDOW_VISIBLE;
        win_info.window_name = title_str.raw;
        win_info.runtime_style = CEF_RUNTIME_STYLE_ALLOY;
        win_info.bounds = CefRect {
            x: 110,
            y: 90,
            width: 980,
            height: 680,
        };
        let mut browser_settings = CefBrowserSettings::default();
        let dark = shared_state().lock().map(|s| s.dark_mode).unwrap_or(false);
        browser_settings.background_color = if dark { 0xFF18_1823 } else { 0xFFFF_FFFF };
        let dt_client = if already_open {
            std::ptr::null_mut()
        } else {
            AuroraClient::new_raw("__devtools__".to_string())
        };
        show_dt(host, &win_info, dt_client, &browser_settings, &inspect_at);
        true
    }

    pub fn open_devtools_keep_open(&self, tab_id: &str) -> bool {
        let Some(retained) = self.retain_tab_browser(tab_id) else {
            return false;
        };
        unsafe {
            let task = AuroraHostActionTask::new_retained_raw(
                retained.into_raw_usize(),
                HostActionOp::OpenDevToolsKeepOpen,
            );
            let raw_task = &mut (*task).raw as *mut CefTask;
            post_cef_ui_task(raw_task)
        }
    }

    pub fn open_devtools(&self, tab_id: &str) -> bool {
        let Some(retained) = self.retain_tab_browser(tab_id) else {
            return false;
        };
        unsafe {
            let task = AuroraHostActionTask::new_retained_raw(
                retained.into_raw_usize(),
                HostActionOp::ToggleDevTools,
            );
            let raw_task = &mut (*task).raw as *mut CefTask;
            post_cef_ui_task(raw_task)
        }
    }

    pub fn inspect_element_at(&self, tab_id: &str, x: i32, y: i32) -> bool {
        let Some(retained) = self.retain_tab_browser(tab_id) else {
            return false;
        };
        unsafe {
            let task = AuroraHostActionTask::new_retained_raw(
                retained.into_raw_usize(),
                HostActionOp::InspectAt(x, y),
            );
            let raw_task = &mut (*task).raw as *mut CefTask;
            post_cef_ui_task(raw_task)
        }
    }

    pub fn inspect_last_context_element(&self, fallback_tab_id: Option<&str>) -> bool {
        let target = shared_state()
            .lock()
            .ok()
            .and_then(|s| s.last_context_menu.clone());
        if let Some((tab_id, x, y)) = target {
            if self.inspect_element_at(&tab_id, x, y) {
                return true;
            }
        }
        if let Some(fid) = fallback_tab_id {
            return self.inspect_element_at(fid, 0, 0);
        }
        false
    }

    pub fn exec_context_menu_edit_cmd(&self, fallback_tab_id: Option<&str>, cmd: &str) -> bool {
        let target_tab_id = shared_state()
            .lock()
            .ok()
            .and_then(|s| s.last_context_menu.as_ref().map(|(tid, _, _)| tid.clone()))
            .filter(|tid| self.has_tab_browser(tid));
        if let Some(tid) = target_tab_id {
            return self.exec_frame_edit_cmd(&tid, cmd);
        }
        if let Some(fid) = fallback_tab_id {
            return self.exec_frame_edit_cmd(fid, cmd);
        }
        false
    }

    pub fn exec_frame_edit_cmd(&self, tab_id: &str, cmd: &str) -> bool {
        let Some(op) = HostActionOp::from_edit_cmd(cmd) else {
            return false;
        };
        if op.is_edit_cmd() {
            if let Ok(mut shared) = shared_state().lock() {
                shared.parent_focus_grace_until = None;
                shared.parent_focus_bounce_until = None;
            }
        }
        let Some(retained) = self.retain_tab_browser(tab_id) else {
            return false;
        };
        unsafe {
            let task = AuroraHostActionTask::new_retained_raw(retained.into_raw_usize(), op);
            let raw_task = &mut (*task).raw as *mut CefTask;
            post_cef_ui_task(raw_task)
        }
    }

    pub fn navigate_existing_tab(&self, tab_id: &str, url: &str) -> bool {
        if !url.starts_with("data:text/html") {
            if let Ok(mut s) = shared_state().lock() {
                s.error_tab_urls.remove(tab_id);
            }
        }
        let Some(retained) = self.retain_tab_browser(tab_id) else {
            return false;
        };
        let browser = retained.as_ptr();
        unsafe {
            if let Some(get_frame) = (*browser).get_main_frame {
                let frame = get_frame(browser);
                if !frame.is_null() {
                    if let Some(load_url) = (*frame).load_url {
                        let url_s = OwnedCefString::from_str(url);
                        load_url(frame, &url_s.raw);
                    }
                    if let Some(rel) = (*frame).base.release {
                        rel(&mut (*frame).base);
                    }
                    return true;
                }
            }
        }
        false
    }

    pub fn reload_tab(&self, tab_id: &str) -> bool {
        let failed_url = shared_state()
            .lock()
            .ok()
            .and_then(|s| s.error_tab_urls.get(tab_id).cloned());
        if let Some(ref url) = failed_url {
            if !url.is_empty() && self.navigate_existing_tab(tab_id, url) {
                return true;
            }
        }
        if let Some(cur) = self.browser_current_url(tab_id) {
            if cur.starts_with("data:text/html") {
                return false;
            }
        }
        let Some(retained) = self.retain_tab_browser(tab_id) else {
            return false;
        };
        let browser = retained.as_ptr();
        unsafe {
            if let Some(reload) = (*browser).reload {
                reload(browser);
                return true;
            }
        }
        false
    }

    pub fn hard_reload_tab(&self, tab_id: &str) -> bool {
        let failed_url = shared_state()
            .lock()
            .ok()
            .and_then(|s| s.error_tab_urls.get(tab_id).cloned());
        if let Some(ref url) = failed_url {
            if !url.is_empty() && self.navigate_existing_tab(tab_id, url) {
                return true;
            }
        }
        if let Some(cur) = self.browser_current_url(tab_id) {
            if cur.starts_with("data:text/html") {
                return false;
            }
        }
        let Some(retained) = self.retain_tab_browser(tab_id) else {
            return false;
        };
        let browser = retained.as_ptr();
        unsafe {
            if let Some(reload_ic) = (*browser).reload_ignore_cache {
                reload_ic(browser);
                return true;
            }
            if let Some(reload) = (*browser).reload {
                reload(browser);
                return true;
            }
        }
        false
    }

    pub fn empty_cache_and_hard_reload_tab(&self, tab_id: &str, origin: &str) -> bool {
        let failed_url = shared_state()
            .lock()
            .ok()
            .and_then(|s| s.error_tab_urls.get(tab_id).cloned());
        if let Some(ref url) = failed_url {
            if !url.is_empty() && self.navigate_existing_tab(tab_id, url) {
                return true;
            }
        }
        if let Some(cur) = self.browser_current_url(tab_id) {
            if cur.starts_with("data:text/html") {
                return false;
            }
        }
        if !self.is_cef_ready() {
            return self.hard_reload_tab(tab_id);
        }
        let clean_origin = canonical_origin_key(origin);
        if clean_origin.is_empty()
            || clean_origin.contains('*')
            || (!clean_origin.starts_with("http://") && !clean_origin.starts_with("https://"))
        {
            return self.hard_reload_tab(tab_id);
        }
        let target_origins = vec![clean_origin];
        let browser_ptrs: Vec<usize> = if let Ok(shared) = shared_state().lock() {
            let mut retained = Vec::new();
            if let Some(entry) = shared.tabs.get(tab_id) {
                if entry.browser_ptr != 0 {
                    let b = entry.browser_ptr as *mut CefBrowser;
                    unsafe {
                        if let Some(add_ref) = (*b).base.add_ref {
                            add_ref(&mut (*b).base);
                        }
                    }
                    retained.push(entry.browser_ptr);
                }
            }
            retained
        } else {
            return false;
        };
        if browser_ptrs.is_empty() {
            return self.hard_reload_tab(tab_id);
        }
        unsafe {
            let task = AuroraClearDataTask::new_raw(
                browser_ptrs,
                false,
                true,
                target_origins,
                true,
                true,
            );
            let raw_task = task as *mut CefTask;
            post_cef_ui_task(raw_task)
        }
    }

    pub fn stop_tab_load(&self, tab_id: &str) -> bool {
        let Some(retained) = self.retain_tab_browser(tab_id) else {
            return false;
        };
        let browser = retained.as_ptr();
        unsafe {
            if let Some(stop_fn) = (*browser).stop_load {
                stop_fn(browser);
                return true;
            }
        }
        false
    }

    pub fn exit_dom_fullscreen(&self, tab_id: &str) -> bool {
        let Some(retained) = self.retain_tab_browser(tab_id) else {
            return false;
        };
        let browser = retained.as_ptr();
        unsafe {
            let Some(get_host) = (*browser).get_host else {
                return false;
            };
            let host = get_host(browser);
            if host.is_null() {
                return false;
            }
            let is_fs = (*host)
                .is_fullscreen
                .map(|f| f(host) != 0)
                .unwrap_or(true);
            let mut exited = false;
            if is_fs {
                if let Some(exit_fn) = (*host).exit_fullscreen {
                    exit_fn(host, 1);
                    exited = true;
                }
            }
            if let Some(rel) = (*host).base.release {
                rel(&mut (*host).base);
            }
            exited
        }
    }

    pub fn go_back_in_browser(&self, tab_id: &str) -> bool {
        let Some(retained) = self.retain_tab_browser(tab_id) else {
            return false;
        };
        let browser = retained.as_ptr();
        unsafe {
            let can = (*browser)
                .can_go_back
                .map(|f| f(browser) != 0)
                .unwrap_or(false);
            if can {
                if let Some(gb) = (*browser).go_back {
                    gb(browser);
                    return true;
                }
            }
        }
        false
    }

    pub fn go_forward_in_browser(&self, tab_id: &str) -> bool {
        let Some(retained) = self.retain_tab_browser(tab_id) else {
            return false;
        };
        let browser = retained.as_ptr();
        unsafe {
            let can = (*browser)
                .can_go_forward
                .map(|f| f(browser) != 0)
                .unwrap_or(false);
            if can {
                if let Some(gf) = (*browser).go_forward {
                    gf(browser);
                    return true;
                }
            }
        }
        false
    }

    pub fn browser_nav_caps(&self, tab_id: &str) -> (bool, bool) {
        shared_state()
            .lock()
            .ok()
            .and_then(|s| {
                s.tabs
                    .get(tab_id)
                    .map(|e| (e.can_go_back, e.can_go_forward))
            })
            .unwrap_or((false, false))
    }

    pub fn browser_current_url(&self, tab_id: &str) -> Option<String> {
        let retained = self.retain_tab_browser(tab_id)?;
        let browser = retained.as_ptr();
        unsafe {
            let get_frame = (*browser).get_main_frame?;
            let frame = get_frame(browser);
            if frame.is_null() {
                return None;
            }
            let url = (*frame)
                .get_url
                .map(|f| consume_cef_userfree_string(f(frame)))
                .filter(|u| !u.is_empty());
            if let Some(rel) = (*frame).base.release {
                rel(&mut (*frame).base);
            }
            url
        }
    }

    fn ensure_incognito_request_context(&self) -> *mut c_void {
        if let Ok(guard) = self.incognito_ctx_ptr.lock() {
            if *guard != 0 {
                return *guard as *mut c_void;
            }
        }
        let create_ctx = self
            .cef_api
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().and_then(|api| api.create_request_context));
        let Some(create_fn) = create_ctx else {
            return std::ptr::null_mut();
        };
        let settings = CefRequestContextSettings::default();
        let ctx_ptr = unsafe { create_fn(&settings, std::ptr::null_mut()) };
        if !ctx_ptr.is_null() {
            if let Ok(mut guard) = self.incognito_ctx_ptr.lock() {
                *guard = ctx_ptr as usize;
            }
        }
        ctx_ptr
    }

    pub fn mount_tab_in_hwnd(
        &self,
        tab_id: &str,
        hwnd: isize,
        url: &str,
        x_px: i32,
        y_px: i32,
        width_px: i32,
        height_px: i32,
    ) {
        self.mount_tab_in_hwnd_with_options(
            tab_id,
            hwnd,
            url,
            x_px,
            y_px,
            width_px,
            height_px,
            self.config.is_incognito_window,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn mount_tab_in_hwnd_with_options(
        &self,
        tab_id: &str,
        hwnd: isize,
        url: &str,
        x_px: i32,
        y_px: i32,
        width_px: i32,
        height_px: i32,
        incognito: bool,
    ) {
        self.mount_tab_in_hwnd_full(
            tab_id,
            hwnd,
            url,
            x_px,
            y_px,
            width_px,
            height_px,
            incognito,
            true,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn mount_tab_in_hwnd_full(
        &self,
        tab_id: &str,
        hwnd: isize,
        url: &str,
        x_px: i32,
        y_px: i32,
        width_px: i32,
        height_px: i32,
        incognito: bool,
        initially_visible: bool,
    ) {
        if let Ok(mut guard) = self.parent_hwnd.write() {
            *guard = Some(hwnd);
        }
        ensure_parent_clip_children(hwnd);

        let _ = self.launch_cef();
        if !self.is_cef_ready() {
            return;
        }

        // Reuse existing live CefBrowser when navigating inside an already mounted tab.
        if self.navigate_existing_tab(tab_id, url) {
            return;
        }

        // Prevent duplicate concurrent child CefBrowser spawns while initial creation is still async.
        {
            let already_pending = self
                .pending_tabs
                .lock()
                .map(|p| p.contains(tab_id))
                .unwrap_or(false);
            if already_pending {
                if let Ok(mut shared) = shared_state().lock() {
                    shared
                        .pending_nav_urls
                        .insert(tab_id.to_string(), url.to_string());
                }
                return;
            }
        }

        if incognito {
            if let Ok(mut shared) = shared_state().lock() {
                shared.incognito_tab_ids.insert(tab_id.to_string());
            }
        }
        if let Ok(mut pending) = self.pending_tabs.lock() {
            pending.insert(tab_id.to_string());
        }

        let use_incognito = incognito || self.config.is_incognito_window;
        if let Ok(mut shared) = shared_state().lock() {
            if use_incognito {
                shared.incognito_tabs.insert(tab_id.to_string());
            } else {
                shared.incognito_tabs.remove(tab_id);
            }
        }
        let req_ctx = if use_incognito {
            self.ensure_incognito_request_context()
        } else {
            std::ptr::null_mut()
        };

        let create_fn = self
            .cef_api
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().and_then(|api| api.create_browser));

        if let Some(create_fn) = create_fn {
            const WS_CHILD_BASE: u32 = 0x4000_0000 | 0x0200_0000 | 0x0400_0000;
            const WS_VISIBLE_FLAG: u32 = 0x1000_0000;
            const CEF_RUNTIME_STYLE_ALLOY: i32 = 2;

            let title_str = OwnedCefString::from_str("Aurora Browser Viewport");
            let url_str = OwnedCefString::from_str(url);

            let mut win_info = CefWindowInfo::default();
            win_info.style = if initially_visible {
                WS_CHILD_BASE | WS_VISIBLE_FLAG
            } else {
                WS_CHILD_BASE
            };
            win_info.parent_window = hwnd;
            win_info.window_name = title_str.raw;
            win_info.runtime_style = CEF_RUNTIME_STYLE_ALLOY;
            win_info.bounds = CefRect {
                x: x_px,
                y: y_px,
                width: width_px.max(200),
                height: height_px.max(160),
            };

            let mut browser_settings = CefBrowserSettings::default();
            let dark = shared_state().lock().map(|s| s.dark_mode).unwrap_or(false);
            browser_settings.background_color = if dark { 0xFF18_1823 } else { 0xFFFF_FFFF };
            let client_ptr =
                AuroraClient::new_raw_with_options(tab_id.to_string(), use_incognito, initially_visible);
            let created = unsafe {
                create_fn(
                    &win_info,
                    client_ptr,
                    &url_str.raw,
                    &browser_settings,
                    std::ptr::null_mut(),
                    req_ctx,
                )
            };
            if created == 0 {
                tracing::error!(tab_id = tab_id, url = url, "cef_browser_host_create_browser returned 0");
                if let Ok(mut pending) = self.pending_tabs.lock() {
                    pending.remove(tab_id);
                }
                if let Ok(mut shared) = shared_state().lock() {
                    shared.pending_nav_urls.remove(tab_id);
                }
            }
        } else {
            if let Ok(mut pending) = self.pending_tabs.lock() {
                pending.remove(tab_id);
            }
            if let Ok(mut shared) = shared_state().lock() {
                shared.pending_nav_urls.remove(tab_id);
            }
        }
    }

    pub fn close_tab_browser(&self, tab_id: &str) {
        if let Ok(mut pending) = self.pending_tabs.lock() {
            pending.remove(tab_id);
        }
        let removed_hwnd = self
            .tab_hwnds
            .lock()
            .ok()
            .and_then(|mut map| map.remove(tab_id));
        if let Some(ch) = removed_hwnd {
            if let Ok(mut layouts) = self.last_hwnd_layouts.lock() {
                layouts.remove(&ch);
            }
            if let Ok(mut rgns) = self.hwnds_with_rgn.lock() {
                rgns.remove(&ch);
            }
            clear_cutout_generation(ch);
            hide_child_hwnd_immediately_for_close(ch);
        }
        let (bptr, orphaned_cert_cbs, orphaned_js_cbs, orphaned_perm_cbs) = shared_state()
            .lock()
            .ok()
            .map(|mut s| {
                s.incognito_tabs.remove(tab_id);
                s.pending_nav_urls.remove(tab_id);
                s.pending_initial_zooms.remove(tab_id);
                s.error_tab_urls.remove(tab_id);
                s.status_messages.remove(tab_id);
                s.active_tooltips.remove(tab_id);
                s.find_results.remove(tab_id);
                s.active_find_tabs.remove(tab_id);
                if s
                    .last_context_menu
                    .as_ref()
                    .map(|(tid, _, _)| tid == tab_id)
                    .unwrap_or(false)
                {
                    s.last_context_menu = None;
                }
                let mut cbs = Vec::new();
                let drop_ids: Vec<u64> = s
                    .pending_cert_callbacks
                    .iter()
                    .filter(|(_, e)| e.tab_id == tab_id)
                    .map(|(&id, _)| id)
                    .collect();
                for id in drop_ids {
                    if let Some(entry) = s.pending_cert_callbacks.remove(&id) {
                        cbs.push(entry.callback_ptr);
                    }
                }
                let st = &mut *s;
                let keep = &st.pending_cert_callbacks;
                st.pending_cert_prompts
                    .retain(|p| keep.contains_key(&p.id));

                let mut js_cbs = Vec::new();
                let drop_js_ids: Vec<u64> = s
                    .pending_js_callbacks
                    .iter()
                    .filter(|(_, e)| e.tab_id == tab_id)
                    .map(|(&id, _)| id)
                    .collect();
                for id in drop_js_ids {
                    if let Some(entry) = s.pending_js_callbacks.remove(&id) {
                        js_cbs.push(entry.callback_ptr);
                    }
                    s.cancelled_js_dialog_ids.push(id);
                }
                let st = &mut *s;
                let keep = &st.pending_js_callbacks;
                st.pending_js_dialogs
                    .retain(|p| keep.contains_key(&p.id));
                let mut perm_cbs = Vec::new();
                let drop_perm_ids: Vec<u64> = s
                    .pending_permission_callbacks
                    .iter()
                    .filter(|(_, e)| e.tab_id == tab_id)
                    .map(|(&id, _)| id)
                    .collect();
                for id in drop_perm_ids {
                    if let Some(entry) = s.pending_permission_callbacks.remove(&id) {
                        perm_cbs.push((entry.kind, entry.callback_ptr));
                    }
                    s.cancelled_permission_prompt_ids.push(id);
                }
                let st = &mut *s;
                let keep = &st.pending_permission_callbacks;
                st.pending_permission_prompts
                    .retain(|p| keep.contains_key(&p.id));
                let drop_ext_ids: Vec<u64> = s
                    .pending_external_entries
                    .iter()
                    .filter(|(_, e)| e.tab_id == tab_id)
                    .map(|(&id, _)| id)
                    .collect();
                for id in drop_ext_ids {
                    s.pending_external_entries.remove(&id);
                    s.cancelled_external_prompt_ids.push(id);
                }
                let st = &mut *s;
                let keep = &st.pending_external_entries;
                st.pending_external_prompts
                    .retain(|p| keep.contains_key(&p.id));
                s.pending_fullscreen_events.retain(|(tid, _)| tid != tab_id);
                let removed = s.tabs.remove(tab_id);
                let ptr = removed.as_ref().map(|e| e.browser_ptr);
                if let Some(entry) = removed {
                    s.browser_to_tab.remove(&entry.browser_ptr);
                    if let Some(id) = entry.browser_id {
                        s.browser_id_to_tab.remove(&id);
                    }
                    s.js_dialog_counts_by_browser.remove(&entry.browser_ptr);
                    s.suppressed_js_browsers.remove(&entry.browser_ptr);
                }
                (ptr, cbs, js_cbs, perm_cbs)
            })
            .unwrap_or((None, Vec::new(), Vec::new(), Vec::new()));
        for cb_ptr in orphaned_cert_cbs {
            let cb = cb_ptr as *mut CefCallback;
            if !cb.is_null() {
                unsafe {
                    if let Some(cancel_fn) = (*cb).cancel {
                        cancel_fn(cb);
                    }
                    if let Some(rel) = (*cb).base.release {
                        rel(&mut (*cb).base);
                    }
                }
            }
        }
        for cb_ptr in orphaned_js_cbs {
            let cb = cb_ptr as *mut CefJSDialogCallback;
            if !cb.is_null() {
                unsafe {
                    if let Some(cont_fn) = (*cb).cont {
                        cont_fn(cb, 0, std::ptr::null());
                    }
                    if let Some(rel) = (*cb).base.release {
                        rel(&mut (*cb).base);
                    }
                }
            }
        }
        for (kind, cb_ptr) in orphaned_perm_cbs {
            unsafe { dismiss_and_release_permission_callback(kind, cb_ptr) };
        }
        if let Some(ptr) = bptr {
            let browser = ptr as *mut CefBrowser;
            if !browser.is_null() {
                unsafe {
                    if let Some(get_host) = (*browser).get_host {
                        let host = get_host(browser);
                        if !host.is_null() {
                            if let Some(close_fn) = (*host).close_browser {
                                close_fn(host, 1);
                            }
                            if let Some(rel) = (*host).base.release {
                                rel(&mut (*host).base);
                            }
                        }
                    }
                    if let Some(rel) = (*browser).base.release {
                        rel(&mut (*browser).base);
                    }
                }
            }
        }
    }

    pub fn has_tab_browser(&self, tab_id: &str) -> bool {
        if let Ok(shared) = shared_state().lock() {
            if shared.tabs.contains_key(tab_id) {
                return true;
            }
        }
        self.tab_hwnds
            .lock()
            .map(|m| m.contains_key(tab_id))
            .unwrap_or(false)
    }

    pub fn has_tab_browser_or_pending(&self, tab_id: &str) -> bool {
        self.has_tab_browser(tab_id)
            || self
                .pending_tabs
                .lock()
                .map(|p| p.contains(tab_id))
                .unwrap_or(false)
    }

    /// Shows & resizes active main + optional split-pane Chromium child HWNDs with popup region cutouts.
    /// Returns `true` when visibility or cutout state changed and the parent UI window should repaint.
    pub fn sync_viewports(&self, layout: &ViewportLayout) -> bool {
        if let Ok(mut guard) = self.parent_hwnd.write() {
            *guard = Some(layout.hwnd);
        }
        ensure_parent_clip_children(layout.hwnd);

        if !self.is_cef_ready() {
            return false;
        }

        // Sync real child HWNDs captured in `on_after_created` and publish the active tab ID
        // so asynchronously created browsers never flash visible over a switched tab.
        let mut ready_hwnds: Vec<(String, isize)> = Vec::new();
        if let Ok(mut shared) = shared_state().lock() {
            shared.parent_hwnd = layout.hwnd;
            shared.active_main_tab_id = layout.active_tab_id.clone();
            shared.main_viewport_visible = layout.main_visible;
            for (tid, entry) in shared.tabs.iter() {
                if let Some(ch) = entry.child_hwnd {
                    ready_hwnds.push((tid.clone(), ch));
                }
            }
        }
        if !ready_hwnds.is_empty() {
            if let Ok(mut map) = self.tab_hwnds.lock() {
                for (tid, ch) in ready_hwnds {
                    map.insert(tid, ch);
                }
            }
        }

        // Prune any destroyed HWNDs directly via Win32 IsWindow without allocations.
        let parent_iconic = is_win32_window_iconic(layout.hwnd);
        let mut updates: Vec<(String, isize, HwndLayoutState, bool, bool, i8, bool, bool)> =
            Vec::new();
        let mut ext_popup_hwnd: Option<(isize, HwndLayoutState)> = None;
        let mut any_visibility_change = false;
        let mut any_cutout_change = false;
        let mut any_resize_change = false;
        let combined_cutouts = [
            layout.popup_cutout,
            layout.status_cutout,
            layout.tooltip_cutout,
        ];
        if let Ok(mut map) = self.tab_hwnds.lock() {
            map.retain(|_, h| is_valid_win32_window(*h));
            let mut layouts = self.last_hwnd_layouts.lock().ok();
            if let Some(ref mut lmap) = layouts {
                lmap.retain(|h, _| is_valid_win32_window(*h));
            }
            let mut rgn_set = self.hwnds_with_rgn.lock().ok();
            if let Some(ref mut rset) = rgn_set {
                rset.retain(|h| is_valid_win32_window(*h));
            }
            let (mx, my, mw, mh) = layout.main_rect;
            let (sx, sy, sw, sh) = layout.split_rect;
            let (spx, spy, spw, sph) = layout.side_panel_rect;
            let (epx, epy, epw, eph) = layout.ext_popup_rect;
            for (tid, child_hwnd) in map.iter() {
                let prev = layouts.as_ref().and_then(|lmap| lmap.get(child_hwnd).copied());
                let is_ext_popup = tid == "__ext_popup__";
                if tid == "__ext_bg__" {
                    // Background worker host stays strictly invisible and off-layout.
                    continue;
                }
                let desired = if is_ext_popup {
                    HwndLayoutState {
                        visible: layout.ext_popup_visible,
                        x: epx,
                        y: epy,
                        w: epw.max(180),
                        h: eph.max(160),
                        cutouts: [None, None, None],
                    }
                } else if tid == "__ext_side_panel__" {
                    if layout.side_panel_visible {
                        HwndLayoutState {
                            visible: true,
                            x: spx,
                            y: spy,
                            w: spw.max(240),
                            h: sph.max(180),
                            cutouts: [None, None, None],
                        }
                    } else {
                        HwndLayoutState {
                            visible: false,
                            x: prev.map(|p| p.x).unwrap_or(spx),
                            y: prev.map(|p| p.y).unwrap_or(spy),
                            w: prev.map(|p| p.w).unwrap_or(spw.max(240)),
                            h: prev.map(|p| p.h).unwrap_or(sph.max(180)),
                            cutouts: [None, None, None],
                        }
                    }
                } else if tid == "__split_pane__" {
                    if layout.split_visible {
                        HwndLayoutState {
                            visible: true,
                            x: sx,
                            y: sy,
                            w: sw.max(180),
                            h: sh.max(160),
                            cutouts: combined_cutouts,
                        }
                    } else {
                        HwndLayoutState {
                            visible: false,
                            x: prev.map(|p| p.x).unwrap_or(sx),
                            y: prev.map(|p| p.y).unwrap_or(sy),
                            w: prev.map(|p| p.w).unwrap_or(sw.max(180)),
                            h: prev.map(|p| p.h).unwrap_or(sh.max(160)),
                            cutouts: [None, None, None],
                        }
                    }
                } else if tid == &layout.active_tab_id && layout.main_visible {
                    HwndLayoutState {
                        visible: true,
                        x: mx,
                        y: my,
                        w: mw.max(180),
                        h: mh.max(160),
                        cutouts: combined_cutouts,
                    }
                } else {
                    // Keep last bounds for hidden background tabs so window resizes never spam
                    // SetWindowPos across every inactive tab HWND.
                    HwndLayoutState {
                        visible: false,
                        x: prev.map(|p| p.x).unwrap_or(mx),
                        y: prev.map(|p| p.y).unwrap_or(my),
                        w: prev.map(|p| p.w).unwrap_or(mw.max(180)),
                        h: prev.map(|p| p.h).unwrap_or(mh.max(160)),
                        cutouts: [None, None, None],
                    }
                };
                if is_ext_popup && desired.visible {
                    ext_popup_hwnd = Some((*child_hwnd, desired));
                }

                let actual_visible = is_win32_window_visible(*child_hwnd);
                let visibility_drifted = if desired.visible {
                    !actual_visible && !parent_iconic
                } else {
                    actual_visible
                };
                if prev == Some(desired) && !visibility_drifted {
                    continue;
                }
                let became_visible = desired.visible
                    && (prev.map(|p| !p.visible).unwrap_or(true) || !actual_visible);
                let became_hidden = !desired.visible
                    && (prev.map(|p| p.visible).unwrap_or(false) || actual_visible);
                let resized = desired.visible
                    && prev
                        .map(|p| p.w != desired.w || p.h != desired.h)
                        .unwrap_or(true);
                if resized {
                    any_resize_change = true;
                }
                if became_visible || became_hidden {
                    any_visibility_change = true;
                }
                let visibility_action: i8 = if became_visible {
                    1
                } else if became_hidden {
                    -1
                } else {
                    0
                };
                let has_cutout = desired.cutouts.iter().any(|c| c.is_some());
                let had_rgn = rgn_set
                    .as_ref()
                    .map(|s| s.contains(child_hwnd))
                    .unwrap_or(false);
                let update_cutout = if became_visible || became_hidden {
                    // Always rebuild/clear the child region on visibility transition so no stale
                    // Windows 11 clip hole can survive across tab switches.
                    true
                } else if has_cutout {
                    match prev {
                        Some(p) => {
                            p.cutouts != desired.cutouts
                                || p.x != desired.x
                                || p.y != desired.y
                                || p.w != desired.w
                                || p.h != desired.h
                        }
                        None => true,
                    }
                } else {
                    had_rgn
                };
                if update_cutout {
                    any_cutout_change = true;
                    if let Some(ref mut rset) = rgn_set {
                        if has_cutout && desired.visible {
                            rset.insert(*child_hwnd);
                        } else {
                            rset.remove(child_hwnd);
                        }
                    }
                }
                if let Some(ref mut lmap) = layouts {
                    lmap.insert(*child_hwnd, desired);
                }
                let bring_to_top = is_ext_popup || became_visible;
                let force_reset = prev == Some(desired) && visibility_drifted && desired.visible;
                updates.push((
                    tid.clone(),
                    *child_hwnd,
                    desired,
                    update_cutout,
                    bring_to_top,
                    visibility_action,
                    force_reset,
                    resized,
                ));
            }
        }
        // Strict z-order & transition sequencing:
        // 0 = HIDE inactive tabs first, 1 = SHOW/update main & split, 2 = raise __ext_popup__ last.
        updates.sort_by_key(|(tid, _, desired, _, _, _, _, _)| {
            if !desired.visible {
                0u8
            } else if tid == "__ext_popup__" {
                2u8
            } else {
                1u8
            }
        });
        let had_updates = !updates.is_empty();
        let mut ext_popup_updated = false;
        for (
            tid,
            child_hwnd,
            desired,
            update_cutout,
            bring_to_top,
            visibility_action,
            force_reset,
            resized,
        ) in updates
        {
            if tid == "__ext_popup__" && desired.visible {
                ext_popup_updated = true;
            }
            position_child_hwnd(
                &tid,
                child_hwnd,
                desired.visible,
                desired.x,
                desired.y,
                desired.w,
                desired.h,
                &desired.cutouts,
                update_cutout,
                bring_to_top,
                visibility_action,
                false,
                force_reset,
                resized,
            );
        }
        if had_updates && !ext_popup_updated {
            if let Some((ep_hwnd, desired)) = ext_popup_hwnd {
                position_child_hwnd(
                    "__ext_popup__",
                    ep_hwnd,
                    desired.visible,
                    desired.x,
                    desired.y,
                    desired.w,
                    desired.h,
                    &desired.cutouts,
                    false,
                    true,
                    0,
                    false,
                    false,
                    false,
                );
            }
        }
        if any_visibility_change || any_cutout_change || any_resize_change {
            invalidate_parent_hwnd(layout.hwnd);
            true
        } else {
            false
        }
    }

    /// Forces inactive sibling HWNDs to stay hidden and resets the active tab (and optional split
    /// pane) surface sequentially on TID_UI (recovers cleanly after Alt+Tab, monitor moves, or
    /// Windows 11 occlusion glitches without disturbing open popups).
    pub fn request_active_viewport_repaint(
        &self,
        active_tab_id: &str,
        split_visible: bool,
        side_panel_visible: bool,
        notify_moved: bool,
    ) {
        if !self.is_cef_ready() {
            return;
        }
        let parent_hwnd = self.parent_hwnd.read().ok().and_then(|g| *g).unwrap_or(0);
        if is_win32_window_iconic(parent_hwnd) {
            return;
        }
        let mut hide_targets: Vec<(String, isize)> = Vec::new();
        let mut targets: Vec<(String, isize, HwndLayoutState)> = Vec::new();
        let mut ext_popup_target: Option<(isize, HwndLayoutState)> = None;
        if let (Ok(map), Ok(layouts)) = (self.tab_hwnds.lock(), self.last_hwnd_layouts.lock()) {
            for (tid, &ch) in map.iter() {
                if !is_valid_win32_window(ch) {
                    continue;
                }
                let is_active_main = tid == active_tab_id;
                let is_active_split = split_visible && tid == "__split_pane__";
                let is_active_side_panel = side_panel_visible && tid == "__ext_side_panel__";
                let is_ext_popup = tid == "__ext_popup__";
                if tid == "__ext_bg__" {
                    continue;
                }
                if is_ext_popup {
                    if let Some(&ep_st) = layouts.get(&ch) {
                        if ep_st.visible {
                            ext_popup_target = Some((ch, ep_st));
                        }
                    }
                } else if is_active_main || is_active_split || is_active_side_panel {
                    if let Some(&st) = layouts.get(&ch) {
                        if st.visible {
                            targets.push((tid.clone(), ch, st));
                        }
                    }
                } else if layouts.get(&ch).map(|s| s.visible).unwrap_or(false)
                    || is_win32_window_visible(ch)
                {
                    hide_targets.push((tid.clone(), ch));
                }
            }
        }
        let any_changed = !hide_targets.is_empty() || !targets.is_empty();
        for (tid, ch) in hide_targets {
            position_child_hwnd(
                &tid, ch, false, 0, 0, 180, 160, &[], true, false, -1, false, false, false,
            );
        }
        let force_surface_reset = !notify_moved;
        for (tid, ch, st) in targets {
            position_child_hwnd(
                &tid,
                ch,
                true,
                st.x,
                st.y,
                st.w,
                st.h,
                &st.cutouts,
                true,
                !notify_moved,
                1,
                notify_moved,
                force_surface_reset,
                true,
            );
        }
        if let Some((ep_ch, ep_st)) = ext_popup_target {
            position_child_hwnd(
                "__ext_popup__",
                ep_ch,
                true,
                ep_st.x,
                ep_st.y,
                ep_st.w,
                ep_st.h,
                &ep_st.cutouts,
                false,
                true,
                0,
                false,
                false,
                false,
            );
        }
        if any_changed {
            invalidate_parent_hwnd(parent_hwnd);
        }
    }
}

impl BrowserModule for BrowserEngineModule {
    fn descriptor(&self) -> ModuleDescriptor {
        ModuleDescriptor {
            id: "chromium.engine",
            name: "Chromium / CEF Engine Host",
            version: APP_VERSION,
            dependencies: &[
                "core.command_bus",
                "chromium.extension_host",
                "browser.tab_manager",
            ],
            phase: ModulePhase::Initialized,
        }
    }

    fn on_init(&self, _registry: &ModuleRegistry) -> Result<(), String> {
        Ok(())
    }

    fn on_shutdown(&self) -> Result<(), String> {
        let popup_ptrs: Vec<usize> = shared_state()
            .lock()
            .map(|mut s| {
                s.popup_id_to_ptr.clear();
                s.popup_browsers
                    .drain()
                    .map(|(_, m)| m.browser_ptr)
                    .collect()
            })
            .unwrap_or_default();
        for ptr in &popup_ptrs {
            let browser = *ptr as *mut CefBrowser;
            if !browser.is_null() {
                unsafe {
                    if let Some(get_host) = (*browser).get_host {
                        let host = get_host(browser);
                        if !host.is_null() {
                            if let Some(close_fn) = (*host).close_browser {
                                close_fn(host, 1);
                            }
                            if let Some(rel) = (*host).base.release {
                                rel(&mut (*host).base);
                            }
                        }
                    }
                    if let Some(rel) = (*browser).base.release {
                        rel(&mut (*browser).base);
                    }
                }
            }
        }
        let tab_ids: Vec<String> = shared_state()
            .lock()
            .map(|s| s.tabs.keys().cloned().collect())
            .unwrap_or_default();
        for tid in &tab_ids {
            self.close_tab_browser(tid);
        }
        let (leftover_cert_cbs, leftover_js_cbs, leftover_perm_cbs) = shared_state()
            .lock()
            .map(|mut s| {
                s.pending_cert_prompts.clear();
                let certs: Vec<usize> = s
                    .pending_cert_callbacks
                    .drain()
                    .map(|(_, e)| e.callback_ptr)
                    .collect();
                s.pending_js_dialogs.clear();
                let jss: Vec<usize> = s
                    .pending_js_callbacks
                    .drain()
                    .map(|(_, e)| e.callback_ptr)
                    .collect();
                s.pending_permission_prompts.clear();
                let perms: Vec<(PermissionCallbackKind, usize)> = s
                    .pending_permission_callbacks
                    .drain()
                    .map(|(_, e)| (e.kind, e.callback_ptr))
                    .collect();
                s.incognito_site_permissions.clear();
                s.pending_external_prompts.clear();
                s.pending_external_entries.clear();
                s.cancelled_external_prompt_ids.clear();
                s.pending_external_launches.clear();
                s.incognito_external_protocols.clear();
                s.recent_external_triggers.clear();
                s.status_messages.clear();
                s.active_tooltips.clear();
                (certs, jss, perms)
            })
            .unwrap_or_default();
        for cb_ptr in leftover_cert_cbs {
            let cb = cb_ptr as *mut CefCallback;
            if !cb.is_null() {
                unsafe {
                    if let Some(cancel_fn) = (*cb).cancel {
                        cancel_fn(cb);
                    }
                    if let Some(rel) = (*cb).base.release {
                        rel(&mut (*cb).base);
                    }
                }
            }
        }
        for cb_ptr in leftover_js_cbs {
            let cb = cb_ptr as *mut CefJSDialogCallback;
            if !cb.is_null() {
                unsafe {
                    if let Some(cont_fn) = (*cb).cont {
                        cont_fn(cb, 0, std::ptr::null());
                    }
                    if let Some(rel) = (*cb).base.release {
                        rel(&mut (*cb).base);
                    }
                }
            }
        }
        for (kind, cb_ptr) in leftover_perm_cbs {
            unsafe { dismiss_and_release_permission_callback(kind, cb_ptr) };
        }
        let leftover_cbs: Vec<usize> = shared_state()
            .lock()
            .map(|mut s| s.download_callbacks.drain().map(|(_, p)| p).collect())
            .unwrap_or_default();
        for ptr in leftover_cbs {
            let cb = ptr as *mut CefDownloadItemCallback;
            if !cb.is_null() {
                unsafe {
                    if let Some(rel) = (*cb).base.release {
                        rel(&mut (*cb).base);
                    }
                }
            }
        }
        if let Ok(mut cp) = self.incognito_ctx_ptr.lock() {
            let ptr = *cp as *mut CefBaseRefCounted;
            *cp = 0;
            if !ptr.is_null() {
                unsafe {
                    if let Some(rel) = (*ptr).release {
                        rel(ptr);
                    }
                }
            }
        }
        if self.is_cef_ready() {
            if !popup_ptrs.is_empty() || !tab_ids.is_empty() {
                std::thread::sleep(std::time::Duration::from_millis(120));
            }
            let shutdown_fn = self
                .cef_api
                .lock()
                .ok()
                .and_then(|guard| guard.as_ref().and_then(|api| api.shutdown));
            if let Some(shutdown_fn) = shutdown_fn {
                trace_log("shutdown_cef_start");
                unsafe { shutdown_fn() };
                trace_log("shutdown_cef_done");
            }
        }
        if let Ok(mut ap) = self.app_ptr.lock() {
            let ptr = *ap as *mut AuroraApp;
            *ap = 0;
            if !ptr.is_null() {
                unsafe {
                    app_release(&mut (*ptr).raw.base);
                }
            }
        }
        if let Some(ref cleanup_dir) = self.config.cleanup_dir_on_shutdown {
            let _ = std::fs::remove_dir_all(cleanup_dir);
        }
        if let Ok(mut st) = self.status.write() {
            *st = EngineStatus::Shutdown;
        }
        Ok(())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
