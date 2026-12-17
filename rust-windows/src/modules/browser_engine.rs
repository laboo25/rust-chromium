use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::os::raw::c_int;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};

use crate::modules::cef_bindings::{
    cef_string_to_rust, consume_cef_userfree_string, extract_cef_string_list, CefApp,
    CefBaseRefCounted, CefBeforeDownloadCallback, CefBrowser, CefBrowserSettings, CefClient,
    CefCommandLine, CefContextMenuHandler, CefContextMenuParams, CefDisplayHandler,
    CefDownloadHandler, CefDownloadItem, CefDownloadItemCallback, CefFindHandler,
    CefFocusHandler, CefFrame, CefKeyEvent, CefKeyboardHandler, CefLifeSpanHandler,
    CefLoadHandler, CefMainArgs, CefMenuModel, CefPoint, CefRect, CefRequestContextSettings,
    CefRunContextMenuCallback, CefSettings, CefStringUtf16, CefWindowInfo, LoadedCefApi,
    OwnedCefString, EVENTFLAG_ALT_DOWN, EVENTFLAG_CONTROL_DOWN, EVENTFLAG_SHIFT_DOWN,
    FOCUS_SOURCE_NAVIGATION, KEYEVENT_RAWKEYDOWN,
};
use crate::modules::download_store::{unique_download_path, CefDownloadSnapshot};
use crate::modules::extension_host::LiveExtensionScript;
use crate::registry::{BrowserModule, ModuleDescriptor, ModulePhase, ModuleRegistry, APP_VERSION};

#[derive(Debug, Clone)]
pub struct ChromiumConfig {
    pub cache_path: PathBuf,
    pub user_data_dir: PathBuf,
    pub log_file: PathBuf,
    pub remote_debugging_port: u16,
    pub enable_extensions: bool,
    pub hardware_acceleration: bool,
    pub is_incognito_window: bool,
    pub cleanup_dir_on_shutdown: Option<PathBuf>,
}

impl Default for ChromiumConfig {
    fn default() -> Self {
        let base = dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("KestrelBrowser");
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
            is_incognito_window: false,
            cleanup_dir_on_shutdown: None,
        }
    }
}

impl ChromiumConfig {
    pub fn for_cli(incognito: bool, new_window: bool) -> Self {
        let mut cfg = Self::default();
        if incognito {
            let temp_root = std::env::temp_dir().join(format!(
                "KestrelIncognito_{}_{}",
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
        } else if new_window {
            let base = dirs::data_local_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("KestrelBrowser");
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
    pub can_go_back: bool,
    pub can_go_forward: bool,
}

struct TabCefEntry {
    browser_ptr: usize,
    child_hwnd: Option<isize>,
    title: Option<String>,
    url: Option<String>,
    favicon_url: Option<String>,
    is_loading: Option<bool>,
    can_go_back: bool,
    can_go_forward: bool,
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
    pub is_editable: bool,
    pub is_image: bool,
}

#[derive(Default)]
struct CefRuntimeShared {
    tabs: HashMap<String, TabCefEntry>,
    browser_to_tab: HashMap<usize, String>,
    incognito_tabs: HashSet<String>,
    is_incognito_window: bool,
    pending_nav_urls: HashMap<String, String>,
    pending_popup_urls: Vec<String>,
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
    find_results: HashMap<String, (i32, i32)>,
    download_dir: PathBuf,
    ask_where_to_save: bool,
    pending_downloads: HashMap<u32, CefDownloadSnapshot>,
    download_callbacks: HashMap<u32, usize>,
    app_args: Vec<String>,
    live_scripts: Vec<LiveExtensionScript>,
    installed_ext_ids: Vec<String>,
    active_tab_url: String,
    active_tab_title: String,
}

static CEF_SHARED: OnceLock<Mutex<CefRuntimeShared>> = OnceLock::new();

fn shared_state() -> &'static Mutex<CefRuntimeShared> {
    CEF_SHARED.get_or_init(|| Mutex::new(CefRuntimeShared::default()))
}

// ============================================================================
// Ref-counted CEF C-API Handlers (prevent NULL CefClient / lifetime crashes)
// ============================================================================

#[repr(C)]
struct KestrelApp {
    raw: CefApp,
    ref_count: AtomicUsize,
}

impl KestrelApp {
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
    let this = &*(base as *const KestrelApp);
    this.ref_count.fetch_add(1, Ordering::Relaxed);
}

unsafe extern "system" fn app_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut KestrelApp;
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
    let this = &*(base as *const KestrelApp);
    if this.ref_count.load(Ordering::Acquire) == 1 { 1 } else { 0 }
}

unsafe extern "system" fn app_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const KestrelApp);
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

    for flag in flags {
        let trimmed = flag.trim().trim_start_matches("--");
        if trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case("enable-extensions")
            || trimmed.starts_with("load-extension")
        {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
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
    if let Some(f) = (*command_line).append_switch {
        for sw in [
            "disable-extensions",
            "disable-component-extensions-with-background-pages",
        ] {
            let key_s = OwnedCefString::from_str(sw);
            f(command_line, &key_s.raw);
        }
    }
}

#[repr(C)]
struct KestrelLifeSpanHandler {
    raw: CefLifeSpanHandler,
    ref_count: AtomicUsize,
    tab_id: String,
}

impl KestrelLifeSpanHandler {
    fn new_raw(tab_id: String) -> *mut Self {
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
        }))
    }
}

unsafe extern "system" fn lsh_add_ref(base: *mut CefBaseRefCounted) {
    if base.is_null() {
        return;
    }
    let this = &*(base as *const KestrelLifeSpanHandler);
    this.ref_count.fetch_add(1, Ordering::Relaxed);
}

unsafe extern "system" fn lsh_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut KestrelLifeSpanHandler;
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
    let this = &*(base as *const KestrelLifeSpanHandler);
    if this.ref_count.load(Ordering::Acquire) == 1 { 1 } else { 0 }
}

unsafe extern "system" fn lsh_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const KestrelLifeSpanHandler);
    if this.ref_count.load(Ordering::Acquire) > 0 { 1 } else { 0 }
}

unsafe extern "system" fn lsh_on_before_popup(
    _self: *mut CefLifeSpanHandler,
    _browser: *mut CefBrowser,
    _frame: *mut CefFrame,
    _popup_id: c_int,
    target_url: *const CefStringUtf16,
    _target_frame_name: *const CefStringUtf16,
    _target_disposition: c_int,
    _user_gesture: c_int,
    _popup_features: *const c_void,
    _window_info: *mut CefWindowInfo,
    _client: *mut *mut CefClient,
    _settings: *mut CefBrowserSettings,
    _extra_info: *mut *mut c_void,
    _no_javascript_access: *mut c_int,
) -> c_int {
    let url = cef_string_to_rust(target_url);
    if let Some(install_req) = extract_kestrel_install_request(&url) {
        if let Ok(mut shared) = shared_state().lock() {
            shared.pending_webstore_installs.push(install_req);
        }
        return 1;
    }
    let low = url.trim().to_ascii_lowercase();
    let blocked_internal_popup = low.is_empty()
        || low == "about:blank"
        || low.starts_with("chrome://")
        || low.starts_with("chrome-extension://")
        || low.starts_with("devtools://");
    if !blocked_internal_popup {
        if let Ok(mut shared) = shared_state().lock() {
            shared.pending_popup_urls.push(url);
        }
    }
    // Suppress rogue unmanaged popup window; host opens target URL in a managed Kestrel tab.
    1
}

unsafe extern "system" fn lsh_on_after_created(
    self_: *mut CefLifeSpanHandler,
    browser: *mut CefBrowser,
) {
    if self_.is_null() || browser.is_null() {
        return;
    }
    let this = &*(self_ as *const KestrelLifeSpanHandler);
    let tab_id = this.tab_id.clone();

    if let Some(add_ref) = (*browser).base.add_ref {
        add_ref(&mut (*browser).base);
    }

    let should_unfocus_new_browser = tab_id != "__ext_popup__"
        && shared_state()
            .lock()
            .map(|s| {
                s.ui_holds_focus
                    || s.parent_focus_grace_until
                        .map(|t| std::time::Instant::now() < t)
                        .unwrap_or(false)
            })
            .unwrap_or(false);

    let child_hwnd = if let Some(get_host) = (*browser).get_host {
        let host = get_host(browser);
        if !host.is_null() {
            if should_unfocus_new_browser {
                if let Some(set_focus) = (*host).set_focus {
                    set_focus(host, 0);
                }
            }
            let hwnd = (*host)
                .get_window_handle
                .map(|f| f(host))
                .filter(|&h| h != 0);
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
    let (old_to_release, queued_nav_url) = if let Ok(mut shared) = shared_state().lock() {
        let old = shared.tabs.remove(&tab_id).map(|o| {
            shared.browser_to_tab.remove(&o.browser_ptr);
            o.browser_ptr
        });
        let queued = shared.pending_nav_urls.remove(&tab_id);
        shared.browser_to_tab.insert(bptr, tab_id.clone());
        shared.tabs.insert(
            tab_id,
            TabCefEntry {
                browser_ptr: bptr,
                child_hwnd,
                title: None,
                url: None,
                favicon_url: None,
                is_loading: Some(true),
                can_go_back: false,
                can_go_forward: false,
            },
        );
        (old, queued)
    } else {
        (None, None)
    };
    if let Some(old_ptr) = old_to_release {
        let old_b = old_ptr as *mut CefBrowser;
        if !old_b.is_null() {
            if let Some(rel) = (*old_b).base.release {
                rel(&mut (*old_b).base);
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
        let this = &*(self_ as *const KestrelLifeSpanHandler);
        if this.tab_id == "__devtools__" {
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
    let removed_ptr = if let Ok(mut shared) = shared_state().lock() {
        if let Some(tab_id) = shared.browser_to_tab.remove(&bptr) {
            shared.incognito_tabs.remove(&tab_id);
            shared.tabs.remove(&tab_id).map(|e| e.browser_ptr)
        } else {
            None
        }
    } else {
        None
    };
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
struct KestrelLoadHandler {
    raw: CefLoadHandler,
    ref_count: AtomicUsize,
}

impl KestrelLoadHandler {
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
                on_load_error: std::ptr::null(),
            },
            ref_count: AtomicUsize::new(1),
        }))
    }
}

unsafe extern "system" fn lh_add_ref(base: *mut CefBaseRefCounted) {
    if base.is_null() {
        return;
    }
    let this = &*(base as *const KestrelLoadHandler);
    this.ref_count.fetch_add(1, Ordering::Relaxed);
}

unsafe extern "system" fn lh_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut KestrelLoadHandler;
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
    let this = &*(base as *const KestrelLoadHandler);
    if this.ref_count.load(Ordering::Acquire) == 1 { 1 } else { 0 }
}

unsafe extern "system" fn lh_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const KestrelLoadHandler);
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
    if let Ok(mut shared) = shared_state().lock() {
        if let Some(tab_id) = shared.browser_to_tab.get(&bptr).cloned() {
            if let Some(entry) = shared.tabs.get_mut(&tab_id) {
                entry.is_loading = Some(is_loading != 0);
                entry.can_go_back = can_go_back != 0;
                entry.can_go_forward = can_go_forward != 0;
            }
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
    if !is_main {
        return;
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

    let bptr = browser as usize;
    let (tab_id, scripts, installed_ids, active_url, active_title) = match shared_state().lock() {
        Ok(s) => (
            s.browser_to_tab.get(&bptr).cloned().unwrap_or_default(),
            s.live_scripts.clone(),
            s.installed_ext_ids.clone(),
            s.active_tab_url.clone(),
            s.active_tab_title.clone(),
        ),
        Err(_) => return,
    };

    if tab_id == "__ext_popup__" || frame_url.starts_with("file:///") {
        let shim = build_chrome_api_shim(&active_url, &active_title);
        let code_s = OwnedCefString::from_str(&shim);
        let src_s = OwnedCefString::from_str("kestrel://extension-shim");
        exec_js(frame, &code_s.raw, &src_s.raw, 0);
        return;
    }

    if !frame_url.starts_with("http://") && !frame_url.starts_with("https://") {
        return;
    }

    if is_webstore_page(&frame_url) {
        let bridge_js = build_webstore_bridge_js(&installed_ids);
        let code_s = OwnedCefString::from_str(&bridge_js);
        let src_s = OwnedCefString::from_str("kestrel://webstore-bridge");
        exec_js(frame, &code_s.raw, &src_s.raw, 0);
    }

    let has_matching = scripts
        .iter()
        .any(|r| r.site_access != "On click" && rule_matches_url(r, &frame_url));
    if has_matching {
        let shim = build_chrome_api_shim(&frame_url, "");
        let shim_s = OwnedCefString::from_str(&shim);
        let shim_src = OwnedCefString::from_str("kestrel://extension-shim");
        exec_js(frame, &shim_s.raw, &shim_src.raw, 0);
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
    if !is_main {
        return;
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

    let bptr = browser as usize;
    let (tab_id, scripts, installed_ids, active_url, active_title) = match shared_state().lock() {
        Ok(s) => (
            s.browser_to_tab.get(&bptr).cloned().unwrap_or_default(),
            s.live_scripts.clone(),
            s.installed_ext_ids.clone(),
            s.active_tab_url.clone(),
            s.active_tab_title.clone(),
        ),
        Err(_) => return,
    };

    if tab_id == "__ext_popup__" || frame_url.starts_with("file:///") {
        let shim = build_chrome_api_shim(&active_url, &active_title);
        let code_s = OwnedCefString::from_str(&shim);
        let src_s = OwnedCefString::from_str("kestrel://extension-shim");
        exec_js(frame, &code_s.raw, &src_s.raw, 0);
        return;
    }

    if !frame_url.starts_with("http://") && !frame_url.starts_with("https://") {
        return;
    }

    if is_webstore_page(&frame_url) {
        let bridge_js = build_webstore_bridge_js(&installed_ids);
        let code_s = OwnedCefString::from_str(&bridge_js);
        let src_s = OwnedCefString::from_str("kestrel://webstore-bridge");
        exec_js(frame, &code_s.raw, &src_s.raw, 0);
    }

    let matching: Vec<&LiveExtensionScript> = scripts
        .iter()
        .filter(|r| r.site_access != "On click" && rule_matches_url(r, &frame_url))
        .collect();
    if matching.is_empty() {
        return;
    }

    let shim = build_chrome_api_shim(&frame_url, "");
    let shim_s = OwnedCefString::from_str(&shim);
    let shim_src = OwnedCefString::from_str("kestrel://extension-shim");
    exec_js(frame, &shim_s.raw, &shim_src.raw, 0);

    for rule in matching {
        let payload = build_extension_inject_js(rule);
        let code_s = OwnedCefString::from_str(&payload);
        let src_url = format!("kestrel://extension/{}", rule.ext_id);
        let src_s = OwnedCefString::from_str(&src_url);
        exec_js(frame, &code_s.raw, &src_s.raw, 0);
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
    if pat == "<all_urls>" || pat == "*://*/*" || pat == "*" {
        return url.starts_with("http://") || url.starts_with("https://");
    }
    if let Some(rest) = pat.strip_prefix("*://") {
        let http_pat = format!("http://{}", rest);
        let https_pat = format!("https://{}", rest);
        return glob_match_ascii(&http_pat, url) || glob_match_ascii(&https_pat, url);
    }
    glob_match_ascii(pat, url)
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

fn build_chrome_api_shim(active_url: &str, active_title: &str) -> String {
    let url_json = serde_json::to_string(active_url).unwrap_or_else(|_| "\"\"".to_string());
    let title_json = serde_json::to_string(active_title).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        r#"(function(){{
  var c = window.chrome = window.chrome || {{}};
  if (!c.runtime) {{
    c.runtime = {{
      id: 'kestrel-ext',
      lastError: null,
      getManifest: function(){{ return {{ manifest_version: 3, name: 'Kestrel Extension', version: '1.0' }}; }},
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
      local: makeArea('kestrel_ext_local_'),
      sync: makeArea('kestrel_ext_sync_'),
      onChanged: {{ addListener: function(){{}}, removeListener: function(){{}} }}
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

fn build_extension_inject_js(rule: &LiveExtensionScript) -> String {
    let mut out = String::new();
    let ext_id_json = serde_json::to_string(&rule.ext_id).unwrap_or_else(|_| "\"ext\"".to_string());
    if !rule.css_contents.is_empty() {
        let combined_css = rule.css_contents.join("\n");
        let css_json = serde_json::to_string(&combined_css).unwrap_or_else(|_| "\"\"".to_string());
        out.push_str(&format!(
            "(function(){{try{{var id={};document.querySelectorAll('style[data-kestrel-ext=\"'+id+'\"]').forEach(function(n){{n.remove();}});var s=document.createElement('style');s.setAttribute('data-kestrel-ext',id);s.textContent={};(document.head||document.documentElement).appendChild(s);}}catch(e){{}}}})();\n",
            ext_id_json, css_json
        ));
    }
    for js in &rule.js_contents {
        out.push_str("(function(){try{\n");
        out.push_str(js);
        out.push_str("\n}catch(e){console.warn('[Kestrel Ext]', e);}})();\n");
    }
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

fn extract_kestrel_install_request(url: &str) -> Option<String> {
    let trimmed = url.trim();
    let low = trimmed.to_ascii_lowercase();
    if !low.starts_with("https://kestrel-install.local/")
        && !low.starts_with("http://kestrel-install.local/")
        && !low.starts_with("kestrel-install://")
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
    window.__kestrelInstalledExtIds = map;
  }}
  setIds({ids_json});

  function extractExtId(str){{
    if (!str) return '';
    var m = String(str).toLowerCase().match(/(?:^|\/|=|id%3d)([a-p]{{32}})(?:$|\/|\?|#|&)/);
    return m ? m[1] : '';
  }}

  function resolveButtonExtId(btn){{
    if (!btn) return '';
    var explicit = btn.getAttribute('data-kestrel-ws-id');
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
      || txt === 'add to kestrel'
      || txt === 'installing...'
      || txt === 'installed in kestrel ✓';
  }}

  function refreshButtons(){{
    var map = window.__kestrelInstalledExtIds || {{}};
    var candidates = document.querySelectorAll('button, [role="button"]');
    for (var i = 0; i < candidates.length; i++) {{
      var btn = candidates[i];
      var txt = normalizeText(btn);
      var tracked = btn.hasAttribute('data-kestrel-ws-id');
      if (!tracked && !isInstallActionLabel(txt)) continue;
      var extId = resolveButtonExtId(btn);
      if (!extId) continue;
      btn.setAttribute('data-kestrel-ws-id', extId);
      btn.disabled = false;
      btn.removeAttribute('disabled');
      btn.setAttribute('aria-disabled', 'false');
      btn.style.pointerEvents = 'auto';
      btn.style.opacity = '1';
      btn.style.cursor = 'pointer';
      if (map[extId]) {{
        btn.setAttribute('data-kestrel-ws-state', 'installed');
        if (txt !== 'installed in kestrel ✓') {{
          setButtonLabel(btn, 'Installed in Kestrel ✓');
        }}
      }} else if (btn.getAttribute('data-kestrel-ws-state') !== 'installing') {{
        btn.setAttribute('data-kestrel-ws-state', 'ready');
        if (txt !== 'add to kestrel') {{
          setButtonLabel(btn, 'Add to Kestrel');
        }}
      }}
    }}
  }}

  window.__kestrelRefreshWebstoreButtons = function(ids){{
    if (Array.isArray(ids)) setIds(ids);
    var tracked = document.querySelectorAll('[data-kestrel-ws-id]');
    for (var i = 0; i < tracked.length; i++) {{
      if (tracked[i].getAttribute('data-kestrel-ws-state') === 'installing') {{
        tracked[i].setAttribute('data-kestrel-ws-state', 'ready');
      }}
    }}
    refreshButtons();
  }};

  if (!window.__kestrelWsBridgeReady) {{
    window.__kestrelWsBridgeReady = true;
    document.addEventListener('click', function(e){{
      var target = e.target;
      var btn = target && target.closest ? target.closest('[data-kestrel-ws-id], button, [role="button"]') : null;
      if (!btn) return;
      var txt = normalizeText(btn);
      var tracked = btn.hasAttribute('data-kestrel-ws-id');
      if (!tracked && !isInstallActionLabel(txt)) return;
      var extId = resolveButtonExtId(btn);
      if (!extId) return;
      e.preventDefault();
      e.stopPropagation();
      e.stopImmediatePropagation();
      var map = window.__kestrelInstalledExtIds || {{}};
      if (map[extId] || btn.getAttribute('data-kestrel-ws-state') === 'installed') {{
        window.open('https://kestrel-install.local/?manage=1&target=' + encodeURIComponent(extId), '_blank');
        return;
      }}
      btn.setAttribute('data-kestrel-ws-id', extId);
      btn.setAttribute('data-kestrel-ws-state', 'installing');
      setButtonLabel(btn, 'Installing...');
      var targetHref = window.location.href;
      if (extractExtId(targetHref) !== extId) {{
        var isEdge = window.location.hostname.indexOf('microsoftedge.microsoft.com') !== -1;
        targetHref = isEdge
          ? ('https://microsoftedge.microsoft.com/addons/detail/' + extId)
          : ('https://chromewebstore.google.com/detail/' + extId);
      }}
      window.open('https://kestrel-install.local/?target=' + encodeURIComponent(targetHref), '_blank');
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
struct KestrelDisplayHandler {
    raw: CefDisplayHandler,
    ref_count: AtomicUsize,
}

impl KestrelDisplayHandler {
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
                on_fullscreen_mode_change: std::ptr::null(),
                on_tooltip: std::ptr::null(),
                on_status_message: std::ptr::null(),
                on_console_message: std::ptr::null(),
                on_auto_resize: std::ptr::null(),
                on_loading_progress_change: std::ptr::null(),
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
    let this = &*(base as *const KestrelDisplayHandler);
    this.ref_count.fetch_add(1, Ordering::Relaxed);
}

unsafe extern "system" fn dh_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut KestrelDisplayHandler;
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
    let this = &*(base as *const KestrelDisplayHandler);
    if this.ref_count.load(Ordering::Acquire) == 1 { 1 } else { 0 }
}

unsafe extern "system" fn dh_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const KestrelDisplayHandler);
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
    let can_back = (*browser).can_go_back.map(|f| f(browser) != 0).unwrap_or(false);
    let can_fwd = (*browser)
        .can_go_forward
        .map(|f| f(browser) != 0)
        .unwrap_or(false);
    let bptr = browser as usize;
    if let Ok(mut shared) = shared_state().lock() {
        if let Some(tab_id) = shared.browser_to_tab.get(&bptr).cloned() {
            if let Some(entry) = shared.tabs.get_mut(&tab_id) {
                if !new_url.is_empty() {
                    entry.url = Some(new_url);
                }
                entry.can_go_back = can_back;
                entry.can_go_forward = can_fwd;
            }
        }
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
    if let Ok(mut shared) = shared_state().lock() {
        if let Some(tab_id) = shared.browser_to_tab.get(&bptr).cloned() {
            if let Some(entry) = shared.tabs.get_mut(&tab_id) {
                entry.title = Some(new_title);
            }
        }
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
    if let Ok(mut shared) = shared_state().lock() {
        if let Some(tab_id) = shared.browser_to_tab.get(&bptr).cloned() {
            if let Some(entry) = shared.tabs.get_mut(&tab_id) {
                entry.favicon_url = Some(fav_url);
            }
        }
    }
}

#[repr(C)]
struct KestrelContextMenuHandler {
    raw: CefContextMenuHandler,
    ref_count: AtomicUsize,
}

impl KestrelContextMenuHandler {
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
    let this = &*(base as *const KestrelContextMenuHandler);
    this.ref_count.fetch_add(1, Ordering::Relaxed);
}

unsafe extern "system" fn cmh_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut KestrelContextMenuHandler;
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
    let this = &*(base as *const KestrelContextMenuHandler);
    if this.ref_count.load(Ordering::Acquire) == 1 { 1 } else { 0 }
}

unsafe extern "system" fn cmh_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const KestrelContextMenuHandler);
    if this.ref_count.load(Ordering::Acquire) > 0 { 1 } else { 0 }
}

unsafe extern "system" fn cmh_on_before_context_menu(
    _self: *mut CefContextMenuHandler,
    _browser: *mut CefBrowser,
    _frame: *mut CefFrame,
    _params: *mut CefContextMenuParams,
    model: *mut CefMenuModel,
) {
    if !model.is_null() {
        if let Some(clear_fn) = (*model).clear {
            clear_fn(model);
        }
    }
}

unsafe extern "system" fn cmh_run_context_menu(
    _self: *mut CefContextMenuHandler,
    browser: *mut CefBrowser,
    _frame: *mut CefFrame,
    params: *mut CefContextMenuParams,
    _model: *mut CefMenuModel,
    callback: *mut CefRunContextMenuCallback,
) -> c_int {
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
        .filter(|s| !s.is_empty())
        .or_else(|| {
            (*params)
                .get_link_url
                .map(|f| consume_cef_userfree_string(f(params)))
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_default();
    let src_url = (*params)
        .get_source_url
        .map(|f| consume_cef_userfree_string(f(params)))
        .unwrap_or_default();
    let page_url = (*params)
        .get_page_url
        .map(|f| consume_cef_userfree_string(f(params)))
        .unwrap_or_default();
    let selection_text = (*params)
        .get_selection_text
        .map(|f| consume_cef_userfree_string(f(params)))
        .unwrap_or_default();
    let is_editable = (*params).is_editable.map(|f| f(params) != 0).unwrap_or(false);
    let has_img = (*params)
        .has_image_contents
        .map(|f| f(params) != 0)
        .unwrap_or(false);
    let media_type = (*params).get_media_type.map(|f| f(params)).unwrap_or(0);
    let is_image = has_img || media_type == 1;

    let bptr = browser as usize;
    if let Ok(mut shared) = shared_state().lock() {
        if let Some(tab_id) = shared.browser_to_tab.get(&bptr).cloned() {
            shared.pending_context_menus.push(PageContextMenuEvent {
                tab_id,
                x,
                y,
                link_url,
                src_url,
                page_url,
                selection_text,
                is_editable,
                is_image,
            });
        }
    }
    1
}

#[repr(C)]
struct KestrelFindHandler {
    raw: CefFindHandler,
    ref_count: AtomicUsize,
}

impl KestrelFindHandler {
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
    let this = &*(base as *const KestrelFindHandler);
    this.ref_count.fetch_add(1, Ordering::Relaxed);
}

unsafe extern "system" fn fh_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut KestrelFindHandler;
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
    let this = &*(base as *const KestrelFindHandler);
    if this.ref_count.load(Ordering::Acquire) == 1 { 1 } else { 0 }
}

unsafe extern "system" fn fh_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const KestrelFindHandler);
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
    if let Ok(mut shared) = shared_state().lock() {
        if let Some(tab_id) = shared.browser_to_tab.get(&bptr).cloned() {
            shared
                .find_results
                .insert(tab_id, (count.max(0), active_match_ordinal.max(0)));
        }
    }
}

#[repr(C)]
struct KestrelDownloadHandler {
    raw: CefDownloadHandler,
    ref_count: AtomicUsize,
}

impl KestrelDownloadHandler {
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
    let this = &*(base as *const KestrelDownloadHandler);
    this.ref_count.fetch_add(1, Ordering::Relaxed);
}

unsafe extern "system" fn dlh_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut KestrelDownloadHandler;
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
    let this = &*(base as *const KestrelDownloadHandler);
    if this.ref_count.load(Ordering::Acquire) == 1 { 1 } else { 0 }
}

unsafe extern "system" fn dlh_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const KestrelDownloadHandler);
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
            "kestrel_dl_crx_{}_{}.crx",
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
    let (dl_dir, ask_where, is_incognito) = match shared_state().lock() {
        Ok(s) => {
            let dir = if s.download_dir.as_os_str().is_empty() {
                dirs::download_dir()
                    .or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
                    .unwrap_or_else(|| PathBuf::from("."))
            } else {
                s.download_dir.clone()
            };
            let tab_incog = s
                .browser_to_tab
                .get(&bptr)
                .map(|tid| s.incognito_tabs.contains(tid))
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
    let is_finished = is_complete || is_canceled || is_interrupted;
    let mut old_cb_to_release: Option<usize> = None;

    if let Ok(mut shared) = shared_state().lock() {
        let tab_incog = shared
            .browser_to_tab
            .get(&bptr)
            .map(|tid| shared.incognito_tabs.contains(tid))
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
struct KestrelKeyboardHandler {
    raw: CefKeyboardHandler,
    ref_count: AtomicUsize,
}

impl KestrelKeyboardHandler {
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
    let this = &*(base as *const KestrelKeyboardHandler);
    this.ref_count.fetch_add(1, Ordering::Relaxed);
}

unsafe extern "system" fn kh_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut KestrelKeyboardHandler;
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
    let this = &*(base as *const KestrelKeyboardHandler);
    if this.ref_count.load(Ordering::Acquire) == 1 { 1 } else { 0 }
}

unsafe extern "system" fn kh_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const KestrelKeyboardHandler);
    if this.ref_count.load(Ordering::Acquire) > 0 { 1 } else { 0 }
}

unsafe extern "system" fn kh_on_pre_key_event(
    _self: *mut CefKeyboardHandler,
    _browser: *mut CefBrowser,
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

    let action: Option<&'static str> = if ctrl && shift && !alt {
        match vk {
            0x41 => Some("tab-manager"),
            0x54 => Some("reopen-closed"),
            0x4F => Some("bookmarks"),
            0x45 => Some("extensions"),
            0x4E => Some("incognito-window"),
            0x50 => Some("incognito-tab"),
            0x49 => Some("devtools"),
            0xBB => Some("zoom-in"),
            _ => None,
        }
    } else if ctrl && !shift && !alt {
        match vk {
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
struct KestrelFocusHandler {
    raw: CefFocusHandler,
    ref_count: AtomicUsize,
}

impl KestrelFocusHandler {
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
    let this = &*(base as *const KestrelFocusHandler);
    this.ref_count.fetch_add(1, Ordering::Relaxed);
}

unsafe extern "system" fn fch_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut KestrelFocusHandler;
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
    let this = &*(base as *const KestrelFocusHandler);
    if this.ref_count.load(Ordering::Acquire) == 1 { 1 } else { 0 }
}

unsafe extern "system" fn fch_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const KestrelFocusHandler);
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
    if let Ok(mut shared) = shared_state().lock() {
        if shared.browser_to_tab.get(&bptr).map(|s| s.as_str()) == Some("__ext_popup__") {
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
    if let Ok(shared) = shared_state().lock() {
        if shared.browser_to_tab.get(&bptr).map(|s| s.as_str()) == Some("__ext_popup__") {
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
    if let Ok(mut shared) = shared_state().lock() {
        if shared.browser_to_tab.get(&bptr).map(|s| s.as_str()) == Some("__ext_popup__") {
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

#[repr(C)]
struct KestrelClient {
    raw: CefClient,
    ref_count: AtomicUsize,
    life_span: *mut KestrelLifeSpanHandler,
    display: *mut KestrelDisplayHandler,
    load: *mut KestrelLoadHandler,
    context_menu: *mut KestrelContextMenuHandler,
    download_handler: *mut KestrelDownloadHandler,
    find_handler: *mut KestrelFindHandler,
    focus_handler: *mut KestrelFocusHandler,
    keyboard_handler: *mut KestrelKeyboardHandler,
}

impl KestrelClient {
    fn new_raw(tab_id: String) -> *mut CefClient {
        let life_span = KestrelLifeSpanHandler::new_raw(tab_id);
        let display = KestrelDisplayHandler::new_raw();
        let load = KestrelLoadHandler::new_raw();
        let context_menu = KestrelContextMenuHandler::new_raw();
        let download_handler = KestrelDownloadHandler::new_raw();
        let find_handler = KestrelFindHandler::new_raw();
        let focus_handler = KestrelFocusHandler::new_raw();
        let keyboard_handler = KestrelKeyboardHandler::new_raw();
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
                get_permission_handler: std::ptr::null(),
                get_jsdialog_handler: std::ptr::null(),
                get_keyboard_handler: Some(client_get_keyboard_handler),
                get_life_span_handler: Some(client_get_life_span_handler),
                get_load_handler: Some(client_get_load_handler),
                get_print_handler: std::ptr::null(),
                get_render_handler: std::ptr::null(),
                get_request_handler: std::ptr::null(),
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
            keyboard_handler,
        });
        Box::into_raw(boxed) as *mut CefClient
    }
}

unsafe extern "system" fn client_add_ref(base: *mut CefBaseRefCounted) {
    if base.is_null() {
        return;
    }
    let this = &*(base as *const KestrelClient);
    this.ref_count.fetch_add(1, Ordering::Relaxed);
}

unsafe extern "system" fn client_release(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = base as *mut KestrelClient;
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
        if !boxed.keyboard_handler.is_null() {
            kh_release(&mut (*boxed.keyboard_handler).raw.base);
        }
        return 1;
    }
    0
}

unsafe extern "system" fn client_has_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const KestrelClient);
    if this.ref_count.load(Ordering::Acquire) == 1 { 1 } else { 0 }
}

unsafe extern "system" fn client_has_at_least_one_ref(base: *mut CefBaseRefCounted) -> c_int {
    if base.is_null() {
        return 0;
    }
    let this = &*(base as *const KestrelClient);
    if this.ref_count.load(Ordering::Acquire) > 0 { 1 } else { 0 }
}

unsafe extern "system" fn client_get_focus_handler(self_: *mut CefClient) -> *mut CefFocusHandler {
    if self_.is_null() {
        return std::ptr::null_mut();
    }
    let this = &*(self_ as *const KestrelClient);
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
    let this = &*(self_ as *const KestrelClient);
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
    let this = &*(self_ as *const KestrelClient);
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
    let this = &*(self_ as *const KestrelClient);
    if !this.context_menu.is_null() {
        cmh_add_ref(&mut (*this.context_menu).raw.base);
    }
    this.context_menu as *mut CefContextMenuHandler
}

unsafe extern "system" fn client_get_find_handler(self_: *mut CefClient) -> *mut CefFindHandler {
    if self_.is_null() {
        return std::ptr::null_mut();
    }
    let this = &*(self_ as *const KestrelClient);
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
    let this = &*(self_ as *const KestrelClient);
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
    let this = &*(self_ as *const KestrelClient);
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
    let this = &*(self_ as *const KestrelClient);
    if !this.load.is_null() {
        lh_add_ref(&mut (*this.load).raw.base);
    }
    this.load as *mut CefLoadHandler
}

// ============================================================================
// Win32 Child HWND Positioning & Clipping
// ============================================================================

#[cfg(target_os = "windows")]
fn ensure_parent_clip_children(parent_hwnd: isize) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongW, SetWindowLongW, GWL_STYLE, WS_CLIPCHILDREN,
    };
    unsafe {
        let h = parent_hwnd as windows_sys::Win32::Foundation::HWND;
        let style = GetWindowLongW(h, GWL_STYLE);
        let clip_flag = WS_CLIPCHILDREN as i32;
        if (style & clip_flag) == 0 {
            SetWindowLongW(h, GWL_STYLE, style | clip_flag);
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

#[cfg(not(target_os = "windows"))]
fn is_valid_win32_window(_hwnd: isize) -> bool {
    false
}

#[cfg(target_os = "windows")]
fn apply_hwnd_cutout(
    child_hwnd: isize,
    child_x: i32,
    child_y: i32,
    child_w: i32,
    child_h: i32,
    cutout: Option<(i32, i32, i32, i32)>,
) {
    use windows_sys::Win32::Graphics::Gdi::{
        CombineRgn, CreateRectRgn, DeleteObject, InvalidateRect, SetWindowRgn, HGDIOBJ, RGN_DIFF,
    };
    unsafe {
        let h = child_hwnd as windows_sys::Win32::Foundation::HWND;
        let Some((px, py, pw, ph)) = cutout else {
            SetWindowRgn(h, std::ptr::null_mut(), 0);
            InvalidateRect(h, std::ptr::null(), 0);
            return;
        };
        let cw = child_w.max(1);
        let ch = child_h.max(1);
        if px + pw <= child_x || px >= child_x + cw || py + ph <= child_y || py >= child_y + ch {
            SetWindowRgn(h, std::ptr::null_mut(), 0);
            InvalidateRect(h, std::ptr::null(), 0);
            return;
        }
        let left = (px - child_x - 2).clamp(0, cw);
        let top = (py - child_y - 2).clamp(0, ch);
        let right = (px + pw - child_x + 2).clamp(0, cw);
        let bottom = (py + ph - child_y + 2).clamp(0, ch);
        if right <= left || bottom <= top {
            SetWindowRgn(h, std::ptr::null_mut(), 0);
            InvalidateRect(h, std::ptr::null(), 0);
            return;
        }
        let full_rgn = CreateRectRgn(0, 0, cw, ch);
        let hole_rgn = CreateRectRgn(left, top, right, bottom);
        let dest_rgn = CreateRectRgn(0, 0, 0, 0);
        if !full_rgn.is_null() && !hole_rgn.is_null() && !dest_rgn.is_null() {
            CombineRgn(dest_rgn, full_rgn, hole_rgn, RGN_DIFF);
            DeleteObject(full_rgn as HGDIOBJ);
            DeleteObject(hole_rgn as HGDIOBJ);
            if SetWindowRgn(h, dest_rgn, 0) == 0 {
                DeleteObject(dest_rgn as HGDIOBJ);
            } else {
                InvalidateRect(h, std::ptr::null(), 0);
            }
        } else {
            if !full_rgn.is_null() {
                DeleteObject(full_rgn as HGDIOBJ);
            }
            if !hole_rgn.is_null() {
                DeleteObject(hole_rgn as HGDIOBJ);
            }
            if !dest_rgn.is_null() {
                DeleteObject(dest_rgn as HGDIOBJ);
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn apply_hwnd_cutout(
    _child_hwnd: isize,
    _child_x: i32,
    _child_y: i32,
    _child_w: i32,
    _child_h: i32,
    _cutout: Option<(i32, i32, i32, i32)>,
) {
}

#[cfg(target_os = "windows")]
fn position_child_hwnd(
    child_hwnd: isize,
    visible: bool,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    cutout: Option<(i32, i32, i32, i32)>,
    update_cutout: bool,
    bring_to_top: bool,
) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, ShowWindowAsync, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOZORDER, SW_HIDE,
        SW_SHOWNA,
    };
    let w = width.max(200);
    let h_px = height.max(160);
    unsafe {
        let h = child_hwnd as windows_sys::Win32::Foundation::HWND;
        if visible {
            let flags = if bring_to_top {
                SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS
            } else {
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS
            };
            SetWindowPos(h, std::ptr::null_mut(), x, y, w, h_px, flags);
            if update_cutout {
                apply_hwnd_cutout(child_hwnd, x, y, w, h_px, cutout);
            }
            ShowWindowAsync(h, SW_SHOWNA);
        } else {
            if update_cutout {
                apply_hwnd_cutout(child_hwnd, x, y, w, h_px, None);
            }
            ShowWindowAsync(h, SW_HIDE);
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn position_child_hwnd(
    _child_hwnd: isize,
    _visible: bool,
    _x: i32,
    _y: i32,
    _width: i32,
    _height: i32,
    _cutout: Option<(i32, i32, i32, i32)>,
    _update_cutout: bool,
    _bring_to_top: bool,
) {
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct HwndLayoutState {
    visible: bool,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    cutout: Option<(i32, i32, i32, i32)>,
}

pub struct ViewportLayout {
    pub hwnd: isize,
    pub active_tab_id: String,
    pub main_visible: bool,
    pub main_rect: (i32, i32, i32, i32),
    pub split_visible: bool,
    pub split_rect: (i32, i32, i32, i32),
    pub popup_cutout: Option<(i32, i32, i32, i32)>,
    pub ext_popup_visible: bool,
    pub ext_popup_rect: (i32, i32, i32, i32),
}

// ============================================================================
// BrowserEngineModule
// ============================================================================

/// Hosts Chromium Embedded Framework (`libcef.dll`) cleanly using
/// `multi_threaded_message_loop = 1` + ref-counted `KestrelClient` / `KestrelApp`.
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
        let (ptrs, ids_json) = match shared_state().lock() {
            Ok(s) => (
                s.tabs
                    .iter()
                    .filter(|(tid, _)| tid.as_str() != "__ext_popup__")
                    .map(|(_, e)| e.browser_ptr)
                    .collect::<Vec<_>>(),
                serde_json::to_string(&s.installed_ext_ids).unwrap_or_else(|_| "[]".to_string()),
            ),
            Err(_) => return,
        };
        let js = format!(
            "if (window.__kestrelRefreshWebstoreButtons) window.__kestrelRefreshWebstoreButtons({});",
            ids_json
        );
        for ptr in ptrs {
            let browser = ptr as *mut CefBrowser;
            if browser.is_null() {
                continue;
            }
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
                                let src_s = OwnedCefString::from_str("kestrel://webstore-bridge");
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
        let (bptr_opt, rules) = match shared_state().lock() {
            Ok(s) => (
                s.tabs.get(tab_id).map(|e| e.browser_ptr),
                s.live_scripts
                    .iter()
                    .filter(|r| r.ext_id == ext_id && rule_matches_url(r, current_url))
                    .cloned()
                    .collect::<Vec<_>>(),
            ),
            Err(_) => return,
        };
        let Some(ptr) = bptr_opt else {
            return;
        };
        if rules.is_empty() {
            return;
        }
        let browser = ptr as *mut CefBrowser;
        if browser.is_null() {
            return;
        }
        unsafe {
            let valid = (*browser).is_valid.map(|f| f(browser) != 0).unwrap_or(false);
            if !valid {
                return;
            }
            if let Some(get_frame) = (*browser).get_main_frame {
                let frame = get_frame(browser);
                if !frame.is_null() {
                    if let Some(exec_js) = (*frame).execute_java_script {
                        let shim = build_chrome_api_shim(current_url, "");
                        let shim_s = OwnedCefString::from_str(&shim);
                        let shim_src = OwnedCefString::from_str("kestrel://extension-shim");
                        exec_js(frame, &shim_s.raw, &shim_src.raw, 0);
                        for rule in &rules {
                            let code = build_extension_inject_js(rule);
                            let code_s = OwnedCefString::from_str(&code);
                            let src = OwnedCefString::from_str(&format!("kestrel://extension/{}", ext_id));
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

    pub fn remove_extension_effects_from_all_tabs(&self, ext_id: &str) {
        let ptrs: Vec<usize> = match shared_state().lock() {
            Ok(s) => s
                .tabs
                .iter()
                .filter(|(tid, _)| tid.as_str() != "__ext_popup__")
                .map(|(_, e)| e.browser_ptr)
                .collect(),
            Err(_) => return,
        };
        let ext_id_json = serde_json::to_string(ext_id).unwrap_or_else(|_| "\"\"".to_string());
        let cleanup_js = format!(
            "(function(){{try{{document.querySelectorAll('style[data-kestrel-ext=\"'+{}+'\"]').forEach(function(n){{n.remove();}});}}catch(e){{}}}})();",
            ext_id_json
        );
        for ptr in ptrs {
            let browser = ptr as *mut CefBrowser;
            if browser.is_null() {
                continue;
            }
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
                            let src_s = OwnedCefString::from_str("kestrel://extension-cleanup");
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
        if let Ok(mut shared) = shared_state().lock() {
            shared.app_args = args.clone();
            shared.is_incognito_window = self.config.is_incognito_window;
        }

        if let Ok(mut guard) = self.cef_api.lock() {
            Self::ensure_cef_loaded(&mut guard);
            let Some(api) = guard.as_ref() else {
                let msg = "libcef.dll not found next to kestrel-browser.exe".to_string();
                if let Ok(mut err) = self.cef_error.write() {
                    *err = Some(msg.clone());
                }
                tracing::warn!("{}", msg);
                return Ok(());
            };

            let cef_major = api.chromium_major_version();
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
                settings.remote_debugging_port = self.config.remote_debugging_port as i32;
                settings.cache_path = cache_str.raw;
                settings.root_cache_path = root_cache_str.raw;
                settings.log_file = log_str.raw;
                settings.log_severity = 3; // LOGSEVERITY_WARNING
                if let Some(ref s) = exe_str {
                    settings.browser_subprocess_path = s.raw;
                }
                if let Some(ref s) = res_str {
                    settings.resources_dir_path = s.raw;
                }
                if let Some(ref s) = locales_str {
                    settings.locales_dir_path = s.raw;
                }

                let app_raw = KestrelApp::new_raw();
                if let Ok(mut ap) = self.app_ptr.lock() {
                    *ap = app_raw as usize;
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

                let ok = unsafe { init_fn(&main_args, &settings, app_raw, std::ptr::null_mut()) };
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
                    let msg = "cef_initialize returned false; check cef.log in AppData\\Local\\KestrelBrowser".to_string();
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

    pub fn drain_tab_updates(&self) -> (Vec<TabCefUpdate>, Vec<String>) {
        let mut updates = Vec::new();
        let mut popups = Vec::new();
        if let Ok(mut shared) = shared_state().lock() {
            for (tab_id, entry) in shared.tabs.iter_mut() {
                if entry.title.is_some()
                    || entry.url.is_some()
                    || entry.favicon_url.is_some()
                    || entry.is_loading.is_some()
                {
                    updates.push(TabCefUpdate {
                        tab_id: tab_id.clone(),
                        title: entry.title.take(),
                        url: entry.url.take(),
                        favicon_url: entry.favicon_url.take(),
                        is_loading: entry.is_loading.take(),
                        can_go_back: entry.can_go_back,
                        can_go_forward: entry.can_go_forward,
                    });
                }
                if let Some(ch) = entry.child_hwnd {
                    if let Ok(mut map) = self.tab_hwnds.lock() {
                        map.insert(tab_id.clone(), ch);
                    }
                    if let Ok(mut pending) = self.pending_tabs.lock() {
                        pending.remove(tab_id);
                    }
                }
            }
            popups.extend(shared.pending_popup_urls.drain(..));
        }
        (updates, popups)
    }

    pub fn drain_context_menu_events(&self) -> Vec<PageContextMenuEvent> {
        shared_state()
            .lock()
            .map(|mut s| s.pending_context_menus.drain(..).collect())
            .unwrap_or_default()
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
                s.tabs
                    .iter()
                    .filter(|(tid, _)| tid.as_str() != "__ext_popup__")
                    .map(|(_, e)| e.browser_ptr)
                    .collect()
            })
            .unwrap_or_default();

        for ptr in ptrs {
            let browser = ptr as *mut CefBrowser;
            if browser.is_null() {
                continue;
            }
            unsafe {
                if let Some(get_host) = (*browser).get_host {
                    let host = get_host(browser);
                    if !host.is_null() {
                        if let Some(set_focus) = (*host).set_focus {
                            set_focus(host, 0);
                        }
                        if let Some(rel) = (*host).base.release {
                            rel(&mut (*host).base);
                        }
                    }
                }
            }
        }

        #[cfg(target_os = "windows")]
        {
            use windows_sys::Win32::Foundation::HWND;
            use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
            use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId, IsChild,
                GUITHREADINFO,
            };
            if let Ok(guard) = self.parent_hwnd.read() {
                if let Some(hwnd) = *guard {
                    if hwnd != 0 && is_valid_win32_window(hwnd) {
                        unsafe {
                            let parent_h = hwnd as HWND;
                            let fg = GetForegroundWindow();
                            let fg_is_ours = fg == parent_h || (!fg.is_null() && IsChild(parent_h, fg) != 0);
                            if !fg_is_ours {
                                return;
                            }
                            let cur_tid = GetCurrentThreadId();
                            let mut attach_tids: Vec<u32> = Vec::new();
                            let mut gui: GUITHREADINFO = std::mem::zeroed();
                            gui.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
                            if GetGUIThreadInfo(0, &mut gui) != 0 && !gui.hwndFocus.is_null() {
                                let ftid = GetWindowThreadProcessId(gui.hwndFocus, std::ptr::null_mut());
                                if ftid != 0 && ftid != cur_tid && !attach_tids.contains(&ftid) {
                                    attach_tids.push(ftid);
                                }
                            }
                            if let Ok(map) = self.tab_hwnds.lock() {
                                for (tid_key, &ch) in map.iter() {
                                    if tid_key == "__ext_popup__" || ch == 0 {
                                        continue;
                                    }
                                    let ctid = GetWindowThreadProcessId(ch as HWND, std::ptr::null_mut());
                                    if ctid != 0 && ctid != cur_tid && !attach_tids.contains(&ctid) {
                                        attach_tids.push(ctid);
                                    }
                                }
                            }
                            let mut attached_list: Vec<u32> = Vec::new();
                            for otid in attach_tids {
                                if AttachThreadInput(cur_tid, otid, 1) != 0 {
                                    attached_list.push(otid);
                                }
                            }
                            if GetFocus() != parent_h || !attached_list.is_empty() {
                                SetFocus(parent_h);
                            }
                            for otid in attached_list {
                                AttachThreadInput(cur_tid, otid, 0);
                            }
                        }
                    }
                }
            }
        }
    }

    pub fn focus_tab_browser(&self, tab_id: &str) {
        if let Ok(mut shared) = shared_state().lock() {
            shared.parent_focus_grace_until = None;
            shared.parent_focus_bounce_until = None;
        }
        if let Some(browser) = self.get_tab_browser_ptr(tab_id) {
            unsafe {
                if let Some(get_host) = (*browser).get_host {
                    let host = get_host(browser);
                    if !host.is_null() {
                        if let Some(set_focus) = (*host).set_focus {
                            set_focus(host, 1);
                        }
                        if let Some(rel) = (*host).base.release {
                            rel(&mut (*host).base);
                        }
                    }
                }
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
        let Some(browser) = self.get_tab_browser_ptr(tab_id) else {
            return false;
        };
        unsafe {
            if let Some(get_host) = (*browser).get_host {
                let host = get_host(browser);
                if !host.is_null() {
                    let ok = if let Some(start_fn) = (*host).start_download {
                        let url_s = OwnedCefString::from_str(url);
                        start_fn(host, &url_s.raw);
                        true
                    } else {
                        false
                    };
                    if let Some(rel) = (*host).base.release {
                        rel(&mut (*host).base);
                    }
                    return ok;
                }
            }
        }
        false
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

    fn get_tab_browser_ptr(&self, tab_id: &str) -> Option<*mut CefBrowser> {
        let bptr = shared_state()
            .lock()
            .ok()
            .and_then(|s| s.tabs.get(tab_id).map(|e| e.browser_ptr))?;
        let browser = bptr as *mut CefBrowser;
        if browser.is_null() {
            return None;
        }
        unsafe {
            let valid = (*browser).is_valid.map(|f| f(browser) != 0).unwrap_or(false);
            if valid {
                Some(browser)
            } else {
                None
            }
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
        let Some(browser) = self.get_tab_browser_ptr(tab_id) else {
            return false;
        };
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

    pub fn stop_finding(&self, tab_id: &str, clear_selection: bool) {
        if let Ok(mut shared) = shared_state().lock() {
            shared.find_results.remove(tab_id);
        }
        let Some(browser) = self.get_tab_browser_ptr(tab_id) else {
            return;
        };
        unsafe {
            if let Some(get_host) = (*browser).get_host {
                let host = get_host(browser);
                if !host.is_null() {
                    if let Some(stop_fn) = (*host).stop_finding {
                        stop_fn(host, if clear_selection { 1 } else { 0 });
                    }
                    if let Some(rel) = (*host).base.release {
                        rel(&mut (*host).base);
                    }
                }
            }
        }
    }

    pub fn zoom_tab(&self, tab_id: &str, command: i32) -> bool {
        let Some(browser) = self.get_tab_browser_ptr(tab_id) else {
            return false;
        };
        unsafe {
            if let Some(get_host) = (*browser).get_host {
                let host = get_host(browser);
                if !host.is_null() {
                    if command == 1 {
                        if let Some(set_z) = (*host).set_zoom_level {
                            set_z(host, 0.0);
                        } else if let Some(zoom_fn) = (*host).zoom {
                            zoom_fn(host, command);
                        }
                    } else if let Some(zoom_fn) = (*host).zoom {
                        zoom_fn(host, command);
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

    pub fn set_tab_audio_muted(&self, tab_id: &str, muted: bool) -> bool {
        let Some(browser) = self.get_tab_browser_ptr(tab_id) else {
            return false;
        };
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
        let Some(browser) = self.get_tab_browser_ptr(tab_id) else {
            return false;
        };
        unsafe {
            if let Some(get_host) = (*browser).get_host {
                let host = get_host(browser);
                if !host.is_null() {
                    if let Some(print_fn) = (*host).print {
                        print_fn(host);
                        if let Some(rel) = (*host).base.release {
                            rel(&mut (*host).base);
                        }
                        return true;
                    }
                    if let Some(rel) = (*host).base.release {
                        rel(&mut (*host).base);
                    }
                }
            }
        }
        self.exec_frame_edit_cmd(tab_id, "print")
    }

    pub fn open_devtools(&self, tab_id: &str) -> bool {
        let Some(browser) = self.get_tab_browser_ptr(tab_id) else {
            return false;
        };
        unsafe {
            if let Some(get_host) = (*browser).get_host {
                let host = get_host(browser);
                if !host.is_null() {
                    let already_open = (*host)
                        .has_dev_tools
                        .map(|f| f(host) != 0)
                        .unwrap_or(false);
                    if already_open {
                        if let Some(close_dt) = (*host).close_dev_tools {
                            close_dt(host);
                        }
                    } else if let Some(show_dt) = (*host).show_dev_tools {
                        const WS_OVERLAPPEDWINDOW_VISIBLE: u32 =
                            0x00CF_0000 | 0x1000_0000 | 0x0200_0000;
                        const CEF_RUNTIME_STYLE_ALLOY: i32 = 2;
                        let title_str = OwnedCefString::from_str("Kestrel DevTools");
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
                        let browser_settings = CefBrowserSettings::default();
                        let dt_client = KestrelClient::new_raw("__devtools__".to_string());
                        let pt = CefPoint { x: 0, y: 0 };
                        show_dt(host, &win_info, dt_client, &browser_settings, &pt);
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

    pub fn exec_frame_edit_cmd(&self, tab_id: &str, cmd: &str) -> bool {
        let bptr = shared_state()
            .lock()
            .ok()
            .and_then(|s| s.tabs.get(tab_id).map(|e| e.browser_ptr));
        let Some(ptr) = bptr else {
            return false;
        };
        let browser = ptr as *mut CefBrowser;
        if browser.is_null() {
            return false;
        }
        unsafe {
            let valid = (*browser).is_valid.map(|f| f(browser) != 0).unwrap_or(false);
            if !valid {
                return false;
            }
            if let Some(get_frame) = (*browser).get_main_frame {
                let frame = get_frame(browser);
                if !frame.is_null() {
                    let ok = match cmd {
                        "undo" => {
                            if let Some(f) = (*frame).undo {
                                f(frame);
                                true
                            } else {
                                false
                            }
                        }
                        "redo" => {
                            if let Some(f) = (*frame).redo {
                                f(frame);
                                true
                            } else {
                                false
                            }
                        }
                        "cut" => {
                            if let Some(f) = (*frame).cut {
                                f(frame);
                                true
                            } else {
                                false
                            }
                        }
                        "copy" => {
                            if let Some(f) = (*frame).copy {
                                f(frame);
                                true
                            } else {
                                false
                            }
                        }
                        "paste" => {
                            if let Some(f) = (*frame).paste {
                                f(frame);
                                true
                            } else {
                                false
                            }
                        }
                        "select_all" => {
                            if let Some(f) = (*frame).select_all {
                                f(frame);
                                true
                            } else {
                                false
                            }
                        }
                        "view_source" => {
                            if let Some(f) = (*frame).view_source {
                                f(frame);
                                true
                            } else {
                                false
                            }
                        }
                        "print" => {
                            if let Some(f) = (*frame).execute_java_script {
                                let js = OwnedCefString::from_str("window.print();");
                                let src = OwnedCefString::from_str("kestrel://page-action");
                                f(frame, &js.raw, &src.raw, 0);
                                true
                            } else {
                                false
                            }
                        }
                        _ => false,
                    };
                    if let Some(rel) = (*frame).base.release {
                        rel(&mut (*frame).base);
                    }
                    return ok;
                }
            }
        }
        false
    }

    pub fn navigate_existing_tab(&self, tab_id: &str, url: &str) -> bool {
        let bptr = shared_state()
            .lock()
            .ok()
            .and_then(|s| s.tabs.get(tab_id).map(|e| e.browser_ptr));
        let Some(ptr) = bptr else {
            return false;
        };
        let browser = ptr as *mut CefBrowser;
        if browser.is_null() {
            return false;
        }
        unsafe {
            let valid = (*browser).is_valid.map(|f| f(browser) != 0).unwrap_or(false);
            if !valid {
                return false;
            }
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
        let bptr = shared_state()
            .lock()
            .ok()
            .and_then(|s| s.tabs.get(tab_id).map(|e| e.browser_ptr));
        let Some(ptr) = bptr else {
            return false;
        };
        let browser = ptr as *mut CefBrowser;
        if browser.is_null() {
            return false;
        }
        unsafe {
            let valid = (*browser).is_valid.map(|f| f(browser) != 0).unwrap_or(false);
            if !valid {
                return false;
            }
            if let Some(reload) = (*browser).reload {
                reload(browser);
                return true;
            }
        }
        false
    }

    pub fn stop_tab_load(&self, tab_id: &str) -> bool {
        let bptr = shared_state()
            .lock()
            .ok()
            .and_then(|s| s.tabs.get(tab_id).map(|e| e.browser_ptr));
        let Some(ptr) = bptr else {
            return false;
        };
        let browser = ptr as *mut CefBrowser;
        if browser.is_null() {
            return false;
        }
        unsafe {
            let valid = (*browser).is_valid.map(|f| f(browser) != 0).unwrap_or(false);
            if !valid {
                return false;
            }
            if let Some(stop_fn) = (*browser).stop_load {
                stop_fn(browser);
                return true;
            }
        }
        false
    }

    pub fn go_back_in_browser(&self, tab_id: &str) -> bool {
        let bptr = shared_state()
            .lock()
            .ok()
            .and_then(|s| s.tabs.get(tab_id).map(|e| e.browser_ptr));
        let Some(ptr) = bptr else {
            return false;
        };
        let browser = ptr as *mut CefBrowser;
        if browser.is_null() {
            return false;
        }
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
        let bptr = shared_state()
            .lock()
            .ok()
            .and_then(|s| s.tabs.get(tab_id).map(|e| e.browser_ptr));
        let Some(ptr) = bptr else {
            return false;
        };
        let browser = ptr as *mut CefBrowser;
        if browser.is_null() {
            return false;
        }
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
        let bptr = shared_state()
            .lock()
            .ok()
            .and_then(|s| s.tabs.get(tab_id).map(|e| e.browser_ptr));
        let Some(ptr) = bptr else {
            return (false, false);
        };
        let browser = ptr as *mut CefBrowser;
        if browser.is_null() {
            return (false, false);
        }
        unsafe {
            let back = (*browser)
                .can_go_back
                .map(|f| f(browser) != 0)
                .unwrap_or(false);
            let fwd = (*browser)
                .can_go_forward
                .map(|f| f(browser) != 0)
                .unwrap_or(false);
            (back, fwd)
        }
    }

    pub fn browser_current_url(&self, tab_id: &str) -> Option<String> {
        let browser = self.get_tab_browser_ptr(tab_id)?;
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
            const WS_CHILD_VISIBLE: u32 =
                0x4000_0000 | 0x0200_0000 | 0x0400_0000 | 0x1000_0000;
            const CEF_RUNTIME_STYLE_ALLOY: i32 = 2;

            let title_str = OwnedCefString::from_str("Kestrel Chromium Viewport");
            let url_str = OwnedCefString::from_str(url);

            let mut win_info = CefWindowInfo::default();
            win_info.style = WS_CHILD_VISIBLE;
            win_info.parent_window = hwnd;
            win_info.window_name = title_str.raw;
            win_info.runtime_style = CEF_RUNTIME_STYLE_ALLOY;
            win_info.bounds = CefRect {
                x: x_px,
                y: y_px,
                width: width_px.max(200),
                height: height_px.max(160),
            };

            let browser_settings = CefBrowserSettings::default();
            let client_ptr = KestrelClient::new_raw(tab_id.to_string());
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
            position_child_hwnd(ch, false, 0, 0, 200, 160, None, false, false);
        }
        let bptr = shared_state()
            .lock()
            .ok()
            .and_then(|mut s| {
                s.incognito_tabs.remove(tab_id);
                s.pending_nav_urls.remove(tab_id);
                s.tabs.remove(tab_id).map(|e| e.browser_ptr)
            });
        if let Some(ptr) = bptr {
            if let Ok(mut s) = shared_state().lock() {
                s.browser_to_tab.remove(&ptr);
            }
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
    pub fn sync_viewports(&self, layout: &ViewportLayout) {
        if let Ok(mut guard) = self.parent_hwnd.write() {
            *guard = Some(layout.hwnd);
        }
        ensure_parent_clip_children(layout.hwnd);

        if !self.is_cef_ready() {
            return;
        }

        // Sync real child HWNDs captured in `on_after_created` first.
        if let Ok(shared) = shared_state().lock() {
            if let Ok(mut map) = self.tab_hwnds.lock() {
                for (tid, entry) in shared.tabs.iter() {
                    if let Some(ch) = entry.child_hwnd {
                        map.insert(tid.clone(), ch);
                    }
                }
            }
        }

        // Prune any destroyed HWNDs directly via Win32 IsWindow without allocations.
        let mut updates: Vec<(isize, HwndLayoutState, bool, bool)> = Vec::new();
        let mut ext_popup_hwnd: Option<(isize, HwndLayoutState)> = None;
        if let Ok(mut map) = self.tab_hwnds.lock() {
            map.retain(|_, h| is_valid_win32_window(*h));
            let mut layouts = self.last_hwnd_layouts.lock().ok();
            if let Some(ref mut lmap) = layouts {
                lmap.retain(|h, _| is_valid_win32_window(*h));
            }
            let (mx, my, mw, mh) = layout.main_rect;
            let (sx, sy, sw, sh) = layout.split_rect;
            let (epx, epy, epw, eph) = layout.ext_popup_rect;
            for (tid, child_hwnd) in map.iter() {
                let is_ext_popup = tid == "__ext_popup__";
                let desired = if is_ext_popup {
                    HwndLayoutState {
                        visible: layout.ext_popup_visible,
                        x: epx,
                        y: epy,
                        w: epw.max(200),
                        h: eph.max(160),
                        cutout: None,
                    }
                } else if tid == "__split_pane__" {
                    HwndLayoutState {
                        visible: layout.split_visible,
                        x: sx,
                        y: sy,
                        w: sw.max(200),
                        h: sh.max(160),
                        cutout: if layout.split_visible {
                            layout.popup_cutout
                        } else {
                            None
                        },
                    }
                } else if tid == &layout.active_tab_id && layout.main_visible {
                    HwndLayoutState {
                        visible: true,
                        x: mx,
                        y: my,
                        w: mw.max(200),
                        h: mh.max(160),
                        cutout: layout.popup_cutout,
                    }
                } else {
                    HwndLayoutState {
                        visible: false,
                        x: mx,
                        y: my,
                        w: mw.max(200),
                        h: mh.max(160),
                        cutout: None,
                    }
                };
                if is_ext_popup && desired.visible {
                    ext_popup_hwnd = Some((*child_hwnd, desired));
                }

                let prev = layouts.as_ref().and_then(|lmap| lmap.get(child_hwnd).copied());
                if prev == Some(desired) {
                    continue;
                }
                let update_cutout = match prev {
                    Some(p) => {
                        p.cutout != desired.cutout
                            || (desired.cutout.is_some()
                                && (p.x != desired.x
                                    || p.y != desired.y
                                    || p.w != desired.w
                                    || p.h != desired.h))
                    }
                    None => desired.cutout.is_some(),
                };
                if let Some(ref mut lmap) = layouts {
                    lmap.insert(*child_hwnd, desired);
                }
                updates.push((*child_hwnd, desired, update_cutout, is_ext_popup));
            }
        }
        let had_updates = !updates.is_empty();
        let mut ext_popup_updated = false;
        for (child_hwnd, desired, update_cutout, is_ext_popup) in updates {
            if is_ext_popup && desired.visible {
                ext_popup_updated = true;
            }
            position_child_hwnd(
                child_hwnd,
                desired.visible,
                desired.x,
                desired.y,
                desired.w,
                desired.h,
                desired.cutout,
                update_cutout,
                is_ext_popup,
            );
        }
        if had_updates && !ext_popup_updated {
            if let Some((ep_hwnd, desired)) = ext_popup_hwnd {
                position_child_hwnd(
                    ep_hwnd,
                    desired.visible,
                    desired.x,
                    desired.y,
                    desired.w,
                    desired.h,
                    desired.cutout,
                    false,
                    true,
                );
            }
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
        let tab_ids: Vec<String> = shared_state()
            .lock()
            .map(|s| s.tabs.keys().cloned().collect())
            .unwrap_or_default();
        for tid in tab_ids {
            self.close_tab_browser(&tid);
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
            if let Ok(guard) = self.cef_api.lock() {
                if let Some(api) = guard.as_ref() {
                    if let Some(shutdown_fn) = api.shutdown {
                        unsafe { shutdown_fn() };
                    }
                }
            }
        }
        if let Ok(mut ap) = self.app_ptr.lock() {
            let ptr = *ap as *mut KestrelApp;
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
