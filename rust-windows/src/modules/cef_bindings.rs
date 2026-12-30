//! Dynamic C-ABI bindings to Chromium Embedded Framework (`libcef.dll`) on Windows.
//! Matches CEF branch 6778 (Chromium 131) C structs and ref-counted handlers byte-for-byte.

use std::ffi::c_void;
use std::os::raw::{c_char, c_int};
use std::path::PathBuf;
use std::sync::OnceLock;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct CefRect {
    pub x: c_int,
    pub y: c_int,
    pub width: c_int,
    pub height: c_int,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct CefPoint {
    pub x: c_int,
    pub y: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CefStringUtf16 {
    pub str_ptr: *mut u16,
    pub length: usize,
    pub dtor: Option<unsafe extern "C" fn(*mut u16)>,
}

impl Default for CefStringUtf16 {
    fn default() -> Self {
        Self {
            str_ptr: std::ptr::null_mut(),
            length: 0,
            dtor: None,
        }
    }
}

pub struct OwnedCefString {
    _buf: Vec<u16>,
    pub raw: CefStringUtf16,
}

impl OwnedCefString {
    pub fn from_str(value: &str) -> Self {
        let mut buf: Vec<u16> = value.encode_utf16().collect();
        let len = buf.len();
        buf.push(0);
        let ptr = buf.as_mut_ptr();
        Self {
            _buf: buf,
            raw: CefStringUtf16 {
                str_ptr: ptr,
                length: len,
                dtor: None,
            },
        }
    }
}

pub unsafe fn cef_string_to_rust(s: *const CefStringUtf16) -> String {
    if s.is_null() {
        return String::new();
    }
    let val = &*s;
    if val.str_ptr.is_null() || val.length == 0 || val.length > 16 * 1024 * 1024 {
        return String::new();
    }
    let slice = std::slice::from_raw_parts(val.str_ptr, val.length);
    String::from_utf16_lossy(slice)
}

#[repr(C)]
pub struct CefMainArgs {
    pub instance: *mut c_void,
}

/// Exact `_cef_settings_t` layout for CEF 131 (branch 6778) on Windows.
/// Note: `disable_signal_handlers` is POSIX-only in CEF 131 and omitted on Windows.
#[repr(C)]
pub struct CefSettings {
    pub size: usize,
    pub no_sandbox: c_int,
    pub browser_subprocess_path: CefStringUtf16,
    pub framework_dir_path: CefStringUtf16,
    pub main_bundle_path: CefStringUtf16,
    pub multi_threaded_message_loop: c_int,
    pub external_message_pump: c_int,
    pub windowless_rendering_enabled: c_int,
    pub command_line_args_disabled: c_int,
    pub cache_path: CefStringUtf16,
    pub root_cache_path: CefStringUtf16,
    pub persist_session_cookies: c_int,
    pub user_agent: CefStringUtf16,
    pub user_agent_product: CefStringUtf16,
    pub locale: CefStringUtf16,
    pub log_file: CefStringUtf16,
    pub log_severity: c_int,
    pub log_items: c_int,
    pub javascript_flags: CefStringUtf16,
    pub resources_dir_path: CefStringUtf16,
    pub locales_dir_path: CefStringUtf16,
    pub pack_loading_disabled: c_int,
    pub remote_debugging_port: c_int,
    pub uncaught_exception_stack_size: c_int,
    pub background_color: u32,
    pub accept_language_list: CefStringUtf16,
    pub cookieable_schemes_list: CefStringUtf16,
    pub cookieable_schemes_exclude_defaults: c_int,
    pub chrome_policy_id: CefStringUtf16,
    pub chrome_app_icon_id: c_int,
    #[cfg(unix)]
    pub disable_signal_handlers: c_int,
}

impl Default for CefSettings {
    fn default() -> Self {
        let mut s: Self = unsafe { std::mem::zeroed() };
        s.size = std::mem::size_of::<Self>();
        s.background_color = 0xFFFF_FFFF;
        s
    }
}

/// Exact `_cef_window_info_t` layout for CEF 131 (branch 6778) on Windows.
/// IMPORTANT: `_cef_window_info_t` has NO `size` field in CEF!
#[repr(C)]
pub struct CefWindowInfo {
    pub ex_style: u32,
    pub window_name: CefStringUtf16,
    pub style: u32,
    pub bounds: CefRect,
    pub parent_window: isize,
    pub menu: isize,
    pub windowless_rendering_enabled: c_int,
    pub shared_texture_enabled: c_int,
    pub external_begin_frame_enabled: c_int,
    pub window: isize,
    pub runtime_style: c_int,
}

impl Default for CefWindowInfo {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
pub struct CefBrowserSettings {
    pub size: usize,
    pub windowless_frame_rate: c_int,
    pub standard_font_family: CefStringUtf16,
    pub fixed_font_family: CefStringUtf16,
    pub serif_font_family: CefStringUtf16,
    pub sans_serif_font_family: CefStringUtf16,
    pub cursive_font_family: CefStringUtf16,
    pub fantasy_font_family: CefStringUtf16,
    pub default_font_size: c_int,
    pub default_fixed_font_size: c_int,
    pub minimum_font_size: c_int,
    pub minimum_logical_font_size: c_int,
    pub default_encoding: CefStringUtf16,
    pub remote_fonts: c_int,
    pub javascript: c_int,
    pub javascript_close_windows: c_int,
    pub javascript_access_clipboard: c_int,
    pub javascript_dom_paste: c_int,
    pub image_loading: c_int,
    pub image_shrink_standalone_to_fit: c_int,
    pub text_area_resize: c_int,
    pub tab_to_links: c_int,
    pub local_storage: c_int,
    pub databases: c_int,
    pub webgl: c_int,
    pub background_color: u32,
    pub chrome_status_bubble: c_int,
    pub chrome_zoom_bubble: c_int,
}

impl Default for CefBrowserSettings {
    fn default() -> Self {
        let mut b: Self = unsafe { std::mem::zeroed() };
        b.size = std::mem::size_of::<Self>();
        b.background_color = 0xFFFF_FFFF;
        b
    }
}

/// Exact `_cef_request_context_settings_t` layout for CEF 131 (branch 6778).
/// Leaving `cache_path` empty creates an off-the-record in-memory incognito context.
#[repr(C)]
pub struct CefRequestContextSettings {
    pub size: usize,
    pub cache_path: CefStringUtf16,
    pub persist_session_cookies: c_int,
    pub accept_language_list: CefStringUtf16,
    pub cookieable_schemes_list: CefStringUtf16,
    pub cookieable_schemes_exclude_defaults: c_int,
}

impl Default for CefRequestContextSettings {
    fn default() -> Self {
        let mut s: Self = unsafe { std::mem::zeroed() };
        s.size = std::mem::size_of::<Self>();
        s
    }
}

#[repr(C)]
pub struct CefBaseRefCounted {
    pub size: usize,
    pub add_ref: Option<unsafe extern "system" fn(self_: *mut CefBaseRefCounted)>,
    pub release: Option<unsafe extern "system" fn(self_: *mut CefBaseRefCounted) -> c_int>,
    pub has_one_ref: Option<unsafe extern "system" fn(self_: *mut CefBaseRefCounted) -> c_int>,
    pub has_at_least_one_ref:
        Option<unsafe extern "system" fn(self_: *mut CefBaseRefCounted) -> c_int>,
}

pub const TID_UI: c_int = 0;

#[repr(C)]
pub struct CefTask {
    pub base: CefBaseRefCounted,
    pub execute: Option<unsafe extern "system" fn(self_: *mut CefTask)>,
}

/// Exact `_cef_dev_tools_message_observer_t` layout for CEF 131 (branch 6778).
#[repr(C)]
pub struct CefDevToolsMessageObserver {
    pub base: CefBaseRefCounted,
    pub on_dev_tools_message: Option<
        unsafe extern "system" fn(
            self_: *mut CefDevToolsMessageObserver,
            browser: *mut CefBrowser,
            message: *const c_void,
            message_size: usize,
        ) -> c_int,
    >,
    pub on_dev_tools_method_result: Option<
        unsafe extern "system" fn(
            self_: *mut CefDevToolsMessageObserver,
            browser: *mut CefBrowser,
            message_id: c_int,
            success: c_int,
            result: *const c_void,
            result_size: usize,
        ),
    >,
    pub on_dev_tools_event: Option<
        unsafe extern "system" fn(
            self_: *mut CefDevToolsMessageObserver,
            browser: *mut CefBrowser,
            method: *const CefStringUtf16,
            params: *const c_void,
            params_size: usize,
        ),
    >,
    pub on_dev_tools_agent_attached: Option<
        unsafe extern "system" fn(
            self_: *mut CefDevToolsMessageObserver,
            browser: *mut CefBrowser,
        ),
    >,
    pub on_dev_tools_agent_detached: Option<
        unsafe extern "system" fn(
            self_: *mut CefDevToolsMessageObserver,
            browser: *mut CefBrowser,
        ),
    >,
}

#[repr(C)]
pub struct CefNavigationEntry {
    pub base: CefBaseRefCounted,
    pub is_valid: Option<unsafe extern "system" fn(self_: *mut CefNavigationEntry) -> c_int>,
    pub get_url: Option<
        unsafe extern "system" fn(self_: *mut CefNavigationEntry) -> *mut CefStringUtf16,
    >,
}

#[repr(C)]
pub struct CefNavigationEntryVisitor {
    pub base: CefBaseRefCounted,
    pub visit: Option<
        unsafe extern "system" fn(
            self_: *mut CefNavigationEntryVisitor,
            entry: *mut CefNavigationEntry,
            current: c_int,
            index: c_int,
            total: c_int,
        ) -> c_int,
    >,
}

#[repr(C)]
pub struct CefCommandLine {
    pub base: CefBaseRefCounted,
    pub is_valid: *const c_void,
    pub is_read_only: *const c_void,
    pub copy: *const c_void,
    pub init_from_argv: *const c_void,
    pub init_from_string: *const c_void,
    pub reset: *const c_void,
    pub get_argv: *const c_void,
    pub get_command_line_string: *const c_void,
    pub get_program: *const c_void,
    pub set_program: *const c_void,
    pub has_switches: *const c_void,
    pub has_switch: *const c_void,
    pub get_switch_value: *const c_void,
    pub get_switches: *const c_void,
    pub append_switch:
        Option<unsafe extern "system" fn(self_: *mut CefCommandLine, name: *const CefStringUtf16)>,
    pub append_switch_with_value: Option<
        unsafe extern "system" fn(
            self_: *mut CefCommandLine,
            name: *const CefStringUtf16,
            value: *const CefStringUtf16,
        ),
    >,
    pub has_arguments: *const c_void,
    pub get_arguments: *const c_void,
    pub append_argument: *const c_void,
    pub prepend_wrapper: *const c_void,
}

#[repr(C)]
pub struct CefApp {
    pub base: CefBaseRefCounted,
    pub on_before_command_line_processing: Option<
        unsafe extern "system" fn(
            self_: *mut CefApp,
            process_type: *const CefStringUtf16,
            command_line: *mut CefCommandLine,
        ),
    >,
    pub on_register_custom_schemes: *const c_void,
    pub get_resource_bundle_handler: *const c_void,
    pub get_browser_process_handler: *const c_void,
    pub get_render_process_handler: *const c_void,
}

#[repr(C)]
pub struct CefFrame {
    pub base: CefBaseRefCounted,
    pub is_valid: Option<unsafe extern "system" fn(self_: *mut CefFrame) -> c_int>,
    pub undo: Option<unsafe extern "system" fn(self_: *mut CefFrame)>,
    pub redo: Option<unsafe extern "system" fn(self_: *mut CefFrame)>,
    pub cut: Option<unsafe extern "system" fn(self_: *mut CefFrame)>,
    pub copy: Option<unsafe extern "system" fn(self_: *mut CefFrame)>,
    pub paste: Option<unsafe extern "system" fn(self_: *mut CefFrame)>,
    pub paste_and_match_style: Option<unsafe extern "system" fn(self_: *mut CefFrame)>,
    pub del: Option<unsafe extern "system" fn(self_: *mut CefFrame)>,
    pub select_all: Option<unsafe extern "system" fn(self_: *mut CefFrame)>,
    pub view_source: Option<unsafe extern "system" fn(self_: *mut CefFrame)>,
    pub get_source: *const c_void,
    pub get_text: *const c_void,
    pub load_request: *const c_void,
    pub load_url:
        Option<unsafe extern "system" fn(self_: *mut CefFrame, url: *const CefStringUtf16)>,
    pub execute_java_script: Option<
        unsafe extern "system" fn(
            self_: *mut CefFrame,
            code: *const CefStringUtf16,
            script_url: *const CefStringUtf16,
            start_line: c_int,
        ),
    >,
    pub is_main: Option<unsafe extern "system" fn(self_: *mut CefFrame) -> c_int>,
    pub is_focused: *const c_void,
    pub get_name: *const c_void,
    pub get_identifier: *const c_void,
    pub get_parent: *const c_void,
    pub get_url: Option<unsafe extern "system" fn(self_: *mut CefFrame) -> *mut CefStringUtf16>,
    pub get_browser: *const c_void,
    pub get_v8context: *const c_void,
    pub visit_dom: *const c_void,
    pub create_urlrequest: *const c_void,
    pub send_process_message: *const c_void,
}

#[repr(C)]
pub struct CefBrowserHost {
    pub base: CefBaseRefCounted,
    pub get_browser: *const c_void,
    pub close_browser:
        Option<unsafe extern "system" fn(self_: *mut CefBrowserHost, force_close: c_int)>,
    pub try_close_browser: Option<unsafe extern "system" fn(self_: *mut CefBrowserHost) -> c_int>,
    pub is_ready_to_be_closed:
        Option<unsafe extern "system" fn(self_: *mut CefBrowserHost) -> c_int>,
    pub set_focus: Option<unsafe extern "system" fn(self_: *mut CefBrowserHost, focus: c_int)>,
    pub get_window_handle: Option<unsafe extern "system" fn(self_: *mut CefBrowserHost) -> isize>,
    pub get_opener_window_handle: *const c_void,
    pub get_opener_identifier: *const c_void,
    pub has_view: *const c_void,
    pub get_client: *const c_void,
    pub get_request_context: *const c_void,
    pub can_zoom: *const c_void,
    pub zoom: Option<unsafe extern "system" fn(self_: *mut CefBrowserHost, command: c_int)>,
    pub get_default_zoom_level:
        Option<unsafe extern "system" fn(self_: *mut CefBrowserHost) -> f64>,
    pub get_zoom_level: Option<unsafe extern "system" fn(self_: *mut CefBrowserHost) -> f64>,
    pub set_zoom_level:
        Option<unsafe extern "system" fn(self_: *mut CefBrowserHost, zoom_level: f64)>,
    pub run_file_dialog: *const c_void,
    pub start_download:
        Option<unsafe extern "system" fn(self_: *mut CefBrowserHost, url: *const CefStringUtf16)>,
    pub download_image: *const c_void,
    pub print: Option<unsafe extern "system" fn(self_: *mut CefBrowserHost)>,
    pub print_to_pdf: *const c_void,
    pub find: Option<
        unsafe extern "system" fn(
            self_: *mut CefBrowserHost,
            search_text: *const CefStringUtf16,
            forward: c_int,
            match_case: c_int,
            find_next: c_int,
        ),
    >,
    pub stop_finding:
        Option<unsafe extern "system" fn(self_: *mut CefBrowserHost, clear_selection: c_int)>,
    pub show_dev_tools: Option<
        unsafe extern "system" fn(
            self_: *mut CefBrowserHost,
            window_info: *const CefWindowInfo,
            client: *mut CefClient,
            settings: *const CefBrowserSettings,
            inspect_element_at: *const CefPoint,
        ),
    >,
    pub close_dev_tools: Option<unsafe extern "system" fn(self_: *mut CefBrowserHost)>,
    pub has_dev_tools: Option<unsafe extern "system" fn(self_: *mut CefBrowserHost) -> c_int>,
    pub send_dev_tools_message: Option<
        unsafe extern "system" fn(
            self_: *mut CefBrowserHost,
            message: *const c_void,
            message_size: usize,
        ) -> c_int,
    >,
    pub execute_dev_tools_method: *const c_void,
    pub add_dev_tools_message_observer: Option<
        unsafe extern "system" fn(
            self_: *mut CefBrowserHost,
            observer: *mut CefDevToolsMessageObserver,
        ) -> *mut CefBaseRefCounted,
    >,
    pub get_navigation_entries: Option<
        unsafe extern "system" fn(
            self_: *mut CefBrowserHost,
            visitor: *mut CefNavigationEntryVisitor,
            current_only: c_int,
        ),
    >,
    pub replace_misspelling: *const c_void,
    pub add_word_to_dictionary: *const c_void,
    pub is_window_rendering_disabled: *const c_void,
    pub was_resized: Option<unsafe extern "system" fn(self_: *mut CefBrowserHost)>,
    pub was_hidden: Option<unsafe extern "system" fn(self_: *mut CefBrowserHost, hidden: c_int)>,
    pub notify_screen_info_changed: *const c_void,
    pub invalidate: Option<unsafe extern "system" fn(self_: *mut CefBrowserHost, type_: c_int)>,
    pub send_external_begin_frame: *const c_void,
    pub send_key_event: *const c_void,
    pub send_mouse_click_event: *const c_void,
    pub send_mouse_move_event: *const c_void,
    pub send_mouse_wheel_event: *const c_void,
    pub send_touch_event: *const c_void,
    pub send_capture_lost_event: *const c_void,
    pub notify_move_or_resize_started: Option<unsafe extern "system" fn(self_: *mut CefBrowserHost)>,
    pub get_windowless_frame_rate: *const c_void,
    pub set_windowless_frame_rate: *const c_void,
    pub ime_set_composition: *const c_void,
    pub ime_commit_text: *const c_void,
    pub ime_finish_composing_text: *const c_void,
    pub ime_cancel_composition: *const c_void,
    pub drag_target_drag_enter: *const c_void,
    pub drag_target_drag_over: *const c_void,
    pub drag_target_drag_leave: *const c_void,
    pub drag_target_drop: *const c_void,
    pub drag_source_ended_at: *const c_void,
    pub drag_source_system_drag_ended: *const c_void,
    pub get_visible_navigation_entry: *const c_void,
    pub set_accessibility_state: *const c_void,
    pub set_auto_resize_enabled: *const c_void,
    pub set_audio_muted: Option<unsafe extern "system" fn(self_: *mut CefBrowserHost, mute: c_int)>,
    pub is_audio_muted: Option<unsafe extern "system" fn(self_: *mut CefBrowserHost) -> c_int>,
    pub is_fullscreen: Option<unsafe extern "system" fn(self_: *mut CefBrowserHost) -> c_int>,
    pub exit_fullscreen:
        Option<unsafe extern "system" fn(self_: *mut CefBrowserHost, will_cause_resize: c_int)>,
    pub can_execute_chrome_command: *const c_void,
    pub execute_chrome_command: *const c_void,
    pub is_render_process_unresponsive: *const c_void,
    pub get_runtime_style: *const c_void,
}

#[repr(C)]
pub struct CefBrowser {
    pub base: CefBaseRefCounted,
    pub is_valid: Option<unsafe extern "system" fn(self_: *mut CefBrowser) -> c_int>,
    pub get_host:
        Option<unsafe extern "system" fn(self_: *mut CefBrowser) -> *mut CefBrowserHost>,
    pub can_go_back: Option<unsafe extern "system" fn(self_: *mut CefBrowser) -> c_int>,
    pub go_back: Option<unsafe extern "system" fn(self_: *mut CefBrowser)>,
    pub can_go_forward: Option<unsafe extern "system" fn(self_: *mut CefBrowser) -> c_int>,
    pub go_forward: Option<unsafe extern "system" fn(self_: *mut CefBrowser)>,
    pub is_loading: Option<unsafe extern "system" fn(self_: *mut CefBrowser) -> c_int>,
    pub reload: Option<unsafe extern "system" fn(self_: *mut CefBrowser)>,
    pub reload_ignore_cache: Option<unsafe extern "system" fn(self_: *mut CefBrowser)>,
    pub stop_load: Option<unsafe extern "system" fn(self_: *mut CefBrowser)>,
    pub get_identifier: Option<unsafe extern "system" fn(self_: *mut CefBrowser) -> c_int>,
    pub is_same: *const c_void,
    pub is_popup: Option<unsafe extern "system" fn(self_: *mut CefBrowser) -> c_int>,
    pub has_document: *const c_void,
    pub get_main_frame:
        Option<unsafe extern "system" fn(self_: *mut CefBrowser) -> *mut CefFrame>,
    pub get_focused_frame:
        Option<unsafe extern "system" fn(self_: *mut CefBrowser) -> *mut CefFrame>,
}

pub const CEF_WOD_UNKNOWN: c_int = 0;
pub const CEF_WOD_CURRENT_TAB: c_int = 1;
pub const CEF_WOD_SINGLETON_TAB: c_int = 2;
pub const CEF_WOD_NEW_FOREGROUND_TAB: c_int = 3;
pub const CEF_WOD_NEW_BACKGROUND_TAB: c_int = 4;
pub const CEF_WOD_NEW_POPUP: c_int = 5;
pub const CEF_WOD_NEW_WINDOW: c_int = 6;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct CefPopupFeatures {
    pub size: usize,
    pub x: c_int,
    pub x_set: c_int,
    pub y: c_int,
    pub y_set: c_int,
    pub width: c_int,
    pub width_set: c_int,
    pub height: c_int,
    pub height_set: c_int,
    pub is_popup: c_int,
}

#[repr(C)]
pub struct CefLifeSpanHandler {
    pub base: CefBaseRefCounted,
    pub on_before_popup: Option<
        unsafe extern "system" fn(
            self_: *mut CefLifeSpanHandler,
            browser: *mut CefBrowser,
            frame: *mut CefFrame,
            popup_id: c_int,
            target_url: *const CefStringUtf16,
            target_frame_name: *const CefStringUtf16,
            target_disposition: c_int,
            user_gesture: c_int,
            popup_features: *const CefPopupFeatures,
            window_info: *mut CefWindowInfo,
            client: *mut *mut CefClient,
            settings: *mut CefBrowserSettings,
            extra_info: *mut *mut c_void,
            no_javascript_access: *mut c_int,
        ) -> c_int,
    >,
    pub on_before_popup_aborted: *const c_void,
    pub on_before_dev_tools_popup: *const c_void,
    pub on_after_created:
        Option<unsafe extern "system" fn(self_: *mut CefLifeSpanHandler, browser: *mut CefBrowser)>,
    pub do_close: Option<
        unsafe extern "system" fn(self_: *mut CefLifeSpanHandler, browser: *mut CefBrowser) -> c_int,
    >,
    pub on_before_close:
        Option<unsafe extern "system" fn(self_: *mut CefLifeSpanHandler, browser: *mut CefBrowser)>,
}

#[repr(C)]
pub struct CefLoadHandler {
    pub base: CefBaseRefCounted,
    pub on_loading_state_change: Option<
        unsafe extern "system" fn(
            self_: *mut CefLoadHandler,
            browser: *mut CefBrowser,
            is_loading: c_int,
            can_go_back: c_int,
            can_go_forward: c_int,
        ),
    >,
    pub on_load_start: Option<
        unsafe extern "system" fn(
            self_: *mut CefLoadHandler,
            browser: *mut CefBrowser,
            frame: *mut CefFrame,
            transition_type: c_int,
        ),
    >,
    pub on_load_end: Option<
        unsafe extern "system" fn(
            self_: *mut CefLoadHandler,
            browser: *mut CefBrowser,
            frame: *mut CefFrame,
            http_status_code: c_int,
        ),
    >,
    pub on_load_error: Option<
        unsafe extern "system" fn(
            self_: *mut CefLoadHandler,
            browser: *mut CefBrowser,
            frame: *mut CefFrame,
            error_code: c_int,
            error_text: *const CefStringUtf16,
            failed_url: *const CefStringUtf16,
        ),
    >,
}

#[repr(C)]
pub struct CefCallback {
    pub base: CefBaseRefCounted,
    pub cont: Option<unsafe extern "system" fn(self_: *mut CefCallback)>,
    pub cancel: Option<unsafe extern "system" fn(self_: *mut CefCallback)>,
}

pub const RV_CANCEL: c_int = 0;
pub const RV_CONTINUE: c_int = 1;

pub const RT_MAIN_FRAME: c_int = 0;
pub const RT_SUB_FRAME: c_int = 1;

/// Exact `_cef_request_t` layout for CEF 131 (branch 6778).
#[repr(C)]
pub struct CefRequest {
    pub base: CefBaseRefCounted,
    pub is_read_only: Option<unsafe extern "system" fn(self_: *mut CefRequest) -> c_int>,
    pub get_url:
        Option<unsafe extern "system" fn(self_: *mut CefRequest) -> *mut CefStringUtf16>,
    pub set_url:
        Option<unsafe extern "system" fn(self_: *mut CefRequest, url: *const CefStringUtf16)>,
    pub get_method:
        Option<unsafe extern "system" fn(self_: *mut CefRequest) -> *mut CefStringUtf16>,
    pub set_method:
        Option<unsafe extern "system" fn(self_: *mut CefRequest, method: *const CefStringUtf16)>,
    pub set_referrer: Option<
        unsafe extern "system" fn(
            self_: *mut CefRequest,
            referrer_url: *const CefStringUtf16,
            policy: c_int,
        ),
    >,
    pub get_referrer_url:
        Option<unsafe extern "system" fn(self_: *mut CefRequest) -> *mut CefStringUtf16>,
    pub get_referrer_policy: Option<unsafe extern "system" fn(self_: *mut CefRequest) -> c_int>,
    pub get_post_data: *const c_void,
    pub set_post_data: *const c_void,
    pub get_header_map: *const c_void,
    pub set_header_map: *const c_void,
    pub get_header_by_name: Option<
        unsafe extern "system" fn(
            self_: *mut CefRequest,
            name: *const CefStringUtf16,
        ) -> *mut CefStringUtf16,
    >,
    pub set_header_by_name: Option<
        unsafe extern "system" fn(
            self_: *mut CefRequest,
            name: *const CefStringUtf16,
            value: *const CefStringUtf16,
            overwrite: c_int,
        ),
    >,
    pub set: *const c_void,
    pub get_flags: Option<unsafe extern "system" fn(self_: *mut CefRequest) -> c_int>,
    pub set_flags: Option<unsafe extern "system" fn(self_: *mut CefRequest, flags: c_int)>,
    pub get_first_party_for_cookies:
        Option<unsafe extern "system" fn(self_: *mut CefRequest) -> *mut CefStringUtf16>,
    pub set_first_party_for_cookies:
        Option<unsafe extern "system" fn(self_: *mut CefRequest, url: *const CefStringUtf16)>,
    pub get_resource_type: Option<unsafe extern "system" fn(self_: *mut CefRequest) -> c_int>,
    pub get_transition_type: Option<unsafe extern "system" fn(self_: *mut CefRequest) -> c_int>,
    pub get_identifier: Option<unsafe extern "system" fn(self_: *mut CefRequest) -> u64>,
}

/// Exact `_cef_cookie_access_filter_t` layout for CEF 131 (branch 6778).
#[repr(C)]
pub struct CefCookieAccessFilter {
    pub base: CefBaseRefCounted,
    pub can_send_cookie: Option<
        unsafe extern "system" fn(
            self_: *mut CefCookieAccessFilter,
            browser: *mut CefBrowser,
            frame: *mut CefFrame,
            request: *mut CefRequest,
            cookie: *const c_void,
        ) -> c_int,
    >,
    pub can_save_cookie: Option<
        unsafe extern "system" fn(
            self_: *mut CefCookieAccessFilter,
            browser: *mut CefBrowser,
            frame: *mut CefFrame,
            request: *mut CefRequest,
            response: *mut c_void,
            cookie: *const c_void,
        ) -> c_int,
    >,
}

/// Exact `_cef_resource_request_handler_t` layout for CEF 131 (branch 6778).
#[repr(C)]
pub struct CefResourceRequestHandler {
    pub base: CefBaseRefCounted,
    pub get_cookie_access_filter: Option<
        unsafe extern "system" fn(
            self_: *mut CefResourceRequestHandler,
            browser: *mut CefBrowser,
            frame: *mut CefFrame,
            request: *mut CefRequest,
        ) -> *mut CefCookieAccessFilter,
    >,
    pub on_before_resource_load: Option<
        unsafe extern "system" fn(
            self_: *mut CefResourceRequestHandler,
            browser: *mut CefBrowser,
            frame: *mut CefFrame,
            request: *mut CefRequest,
            callback: *mut CefCallback,
        ) -> c_int,
    >,
    pub get_resource_handler: *const c_void,
    pub on_resource_redirect: *const c_void,
    pub on_resource_response: *const c_void,
    pub get_resource_response_filter: *const c_void,
    pub on_resource_load_complete: *const c_void,
    pub on_protocol_execution: *const c_void,
}

/// Exact `_cef_delete_cookies_callback_t` layout for CEF 131 (branch 6778).
#[repr(C)]
pub struct CefDeleteCookiesCallback {
    pub base: CefBaseRefCounted,
    pub on_complete:
        Option<unsafe extern "system" fn(self_: *mut CefDeleteCookiesCallback, num_deleted: c_int)>,
}

/// Exact `_cef_cookie_manager_t` layout for CEF 131 (branch 6778; NetworkService era).
#[repr(C)]
pub struct CefCookieManager {
    pub base: CefBaseRefCounted,
    pub visit_all_cookies: *const c_void,
    pub visit_url_cookies: *const c_void,
    pub set_cookie: *const c_void,
    pub delete_cookies: Option<
        unsafe extern "system" fn(
            self_: *mut CefCookieManager,
            url: *const CefStringUtf16,
            cookie_name: *const CefStringUtf16,
            callback: *mut CefDeleteCookiesCallback,
        ) -> c_int,
    >,
    pub flush_store: Option<
        unsafe extern "system" fn(
            self_: *mut CefCookieManager,
            callback: *mut c_void,
        ) -> c_int,
    >,
}

/// Exact `_cef_request_handler_t` layout for CEF 131 (branch 6778).
#[repr(C)]
pub struct CefRequestHandler {
    pub base: CefBaseRefCounted,
    pub on_before_browse: Option<
        unsafe extern "system" fn(
            self_: *mut CefRequestHandler,
            browser: *mut CefBrowser,
            frame: *mut CefFrame,
            request: *mut CefRequest,
            user_gesture: c_int,
            is_redirect: c_int,
        ) -> c_int,
    >,
    pub on_open_urlfrom_tab: *const c_void,
    pub get_resource_request_handler: Option<
        unsafe extern "system" fn(
            self_: *mut CefRequestHandler,
            browser: *mut CefBrowser,
            frame: *mut CefFrame,
            request: *mut CefRequest,
            is_navigation: c_int,
            is_download: c_int,
            request_initiator: *const CefStringUtf16,
            disable_default_handling: *mut c_int,
        ) -> *mut CefResourceRequestHandler,
    >,
    pub get_auth_credentials: *const c_void,
    pub on_certificate_error: Option<
        unsafe extern "system" fn(
            self_: *mut CefRequestHandler,
            browser: *mut CefBrowser,
            cert_error: c_int,
            request_url: *const CefStringUtf16,
            ssl_info: *mut c_void,
            callback: *mut CefCallback,
        ) -> c_int,
    >,
    pub on_select_client_certificate: *const c_void,
    pub on_render_view_ready: *const c_void,
    pub on_render_process_unresponsive: *const c_void,
    pub on_render_process_responsive: *const c_void,
    pub on_render_process_terminated: *const c_void,
    pub on_document_available_in_main_frame: *const c_void,
}

pub const JSDIALOGTYPE_ALERT: c_int = 0;
pub const JSDIALOGTYPE_CONFIRM: c_int = 1;
pub const JSDIALOGTYPE_PROMPT: c_int = 2;

#[repr(C)]
pub struct CefJSDialogCallback {
    pub base: CefBaseRefCounted,
    pub cont: Option<
        unsafe extern "system" fn(
            self_: *mut CefJSDialogCallback,
            success: c_int,
            user_input: *const CefStringUtf16,
        ),
    >,
}

/// Exact `_cef_jsdialog_handler_t` layout for CEF 131 (branch 6778).
#[repr(C)]
pub struct CefJSDialogHandler {
    pub base: CefBaseRefCounted,
    pub on_jsdialog: Option<
        unsafe extern "system" fn(
            self_: *mut CefJSDialogHandler,
            browser: *mut CefBrowser,
            origin_url: *const CefStringUtf16,
            dialog_type: c_int,
            message_text: *const CefStringUtf16,
            default_prompt_text: *const CefStringUtf16,
            callback: *mut CefJSDialogCallback,
            suppress_message: *mut c_int,
        ) -> c_int,
    >,
    pub on_before_unload_dialog: Option<
        unsafe extern "system" fn(
            self_: *mut CefJSDialogHandler,
            browser: *mut CefBrowser,
            message_text: *const CefStringUtf16,
            is_reload: c_int,
            callback: *mut CefJSDialogCallback,
        ) -> c_int,
    >,
    pub on_reset_dialog_state:
        Option<unsafe extern "system" fn(self_: *mut CefJSDialogHandler, browser: *mut CefBrowser)>,
    pub on_dialog_closed:
        Option<unsafe extern "system" fn(self_: *mut CefJSDialogHandler, browser: *mut CefBrowser)>,
}

#[repr(C)]
pub struct CefDisplayHandler {
    pub base: CefBaseRefCounted,
    pub on_address_change: Option<
        unsafe extern "system" fn(
            self_: *mut CefDisplayHandler,
            browser: *mut CefBrowser,
            frame: *mut CefFrame,
            url: *const CefStringUtf16,
        ),
    >,
    pub on_title_change: Option<
        unsafe extern "system" fn(
            self_: *mut CefDisplayHandler,
            browser: *mut CefBrowser,
            title: *const CefStringUtf16,
        ),
    >,
    pub on_favicon_urlchange: Option<
        unsafe extern "system" fn(
            self_: *mut CefDisplayHandler,
            browser: *mut CefBrowser,
            icon_urls: *mut c_void,
        ),
    >,
    pub on_fullscreen_mode_change: Option<
        unsafe extern "system" fn(
            self_: *mut CefDisplayHandler,
            browser: *mut CefBrowser,
            fullscreen: c_int,
        ),
    >,
    pub on_tooltip: Option<
        unsafe extern "system" fn(
            self_: *mut CefDisplayHandler,
            browser: *mut CefBrowser,
            text: *mut CefStringUtf16,
        ) -> c_int,
    >,
    pub on_status_message: Option<
        unsafe extern "system" fn(
            self_: *mut CefDisplayHandler,
            browser: *mut CefBrowser,
            value: *const CefStringUtf16,
        ),
    >,
    pub on_console_message: Option<
        unsafe extern "system" fn(
            self_: *mut CefDisplayHandler,
            browser: *mut CefBrowser,
            level: c_int,
            message: *const CefStringUtf16,
            source: *const CefStringUtf16,
            line: c_int,
        ) -> c_int,
    >,
    pub on_auto_resize: *const c_void,
    pub on_loading_progress_change: Option<
        unsafe extern "system" fn(
            self_: *mut CefDisplayHandler,
            browser: *mut CefBrowser,
            progress: f64,
        ),
    >,
    pub on_cursor_change: *const c_void,
    pub on_media_access_change: *const c_void,
}

#[repr(C)]
pub struct CefMenuModel {
    pub base: CefBaseRefCounted,
    pub is_sub_menu: *const c_void,
    pub clear: Option<unsafe extern "system" fn(self_: *mut CefMenuModel) -> c_int>,
}

#[repr(C)]
pub struct CefContextMenuParams {
    pub base: CefBaseRefCounted,
    pub get_xcoord: Option<unsafe extern "system" fn(self_: *mut CefContextMenuParams) -> c_int>,
    pub get_ycoord: Option<unsafe extern "system" fn(self_: *mut CefContextMenuParams) -> c_int>,
    pub get_type_flags: Option<unsafe extern "system" fn(self_: *mut CefContextMenuParams) -> u32>,
    pub get_link_url:
        Option<unsafe extern "system" fn(self_: *mut CefContextMenuParams) -> *mut CefStringUtf16>,
    pub get_unfiltered_link_url:
        Option<unsafe extern "system" fn(self_: *mut CefContextMenuParams) -> *mut CefStringUtf16>,
    pub get_source_url:
        Option<unsafe extern "system" fn(self_: *mut CefContextMenuParams) -> *mut CefStringUtf16>,
    pub has_image_contents:
        Option<unsafe extern "system" fn(self_: *mut CefContextMenuParams) -> c_int>,
    pub get_title_text:
        Option<unsafe extern "system" fn(self_: *mut CefContextMenuParams) -> *mut CefStringUtf16>,
    pub get_page_url:
        Option<unsafe extern "system" fn(self_: *mut CefContextMenuParams) -> *mut CefStringUtf16>,
    pub get_frame_url:
        Option<unsafe extern "system" fn(self_: *mut CefContextMenuParams) -> *mut CefStringUtf16>,
    pub get_frame_charset:
        Option<unsafe extern "system" fn(self_: *mut CefContextMenuParams) -> *mut CefStringUtf16>,
    pub get_media_type:
        Option<unsafe extern "system" fn(self_: *mut CefContextMenuParams) -> c_int>,
    pub get_media_state_flags:
        Option<unsafe extern "system" fn(self_: *mut CefContextMenuParams) -> u32>,
    pub get_selection_text:
        Option<unsafe extern "system" fn(self_: *mut CefContextMenuParams) -> *mut CefStringUtf16>,
    pub get_misspelled_word:
        Option<unsafe extern "system" fn(self_: *mut CefContextMenuParams) -> *mut CefStringUtf16>,
    pub get_dictionary_suggestions: *const c_void,
    pub is_spell_check_enabled:
        Option<unsafe extern "system" fn(self_: *mut CefContextMenuParams) -> c_int>,
    pub get_edit_state_flags:
        Option<unsafe extern "system" fn(self_: *mut CefContextMenuParams) -> u32>,
    pub is_editable: Option<unsafe extern "system" fn(self_: *mut CefContextMenuParams) -> c_int>,
    pub is_custom_menu:
        Option<unsafe extern "system" fn(self_: *mut CefContextMenuParams) -> c_int>,
}

#[repr(C)]
pub struct CefRunContextMenuCallback {
    pub base: CefBaseRefCounted,
    pub cont: Option<
        unsafe extern "system" fn(
            self_: *mut CefRunContextMenuCallback,
            command_id: c_int,
            event_flags: u32,
        ),
    >,
    pub cancel: Option<unsafe extern "system" fn(self_: *mut CefRunContextMenuCallback)>,
}

#[repr(C)]
pub struct CefContextMenuHandler {
    pub base: CefBaseRefCounted,
    pub on_before_context_menu: Option<
        unsafe extern "system" fn(
            self_: *mut CefContextMenuHandler,
            browser: *mut CefBrowser,
            frame: *mut CefFrame,
            params: *mut CefContextMenuParams,
            model: *mut CefMenuModel,
        ),
    >,
    pub run_context_menu: Option<
        unsafe extern "system" fn(
            self_: *mut CefContextMenuHandler,
            browser: *mut CefBrowser,
            frame: *mut CefFrame,
            params: *mut CefContextMenuParams,
            model: *mut CefMenuModel,
            callback: *mut CefRunContextMenuCallback,
        ) -> c_int,
    >,
    pub on_context_menu_command: *const c_void,
    pub on_context_menu_dismissed: *const c_void,
    pub run_quick_menu: *const c_void,
    pub on_quick_menu_command: *const c_void,
    pub on_quick_menu_dismissed: *const c_void,
}

#[repr(C)]
pub struct CefFindHandler {
    pub base: CefBaseRefCounted,
    pub on_find_result: Option<
        unsafe extern "system" fn(
            self_: *mut CefFindHandler,
            browser: *mut CefBrowser,
            identifier: c_int,
            count: c_int,
            selection_rect: *const CefRect,
            active_match_ordinal: c_int,
            final_update: c_int,
        ),
    >,
}

#[repr(C)]
pub struct CefDownloadItem {
    pub base: CefBaseRefCounted,
    pub is_valid: Option<unsafe extern "system" fn(self_: *mut CefDownloadItem) -> c_int>,
    pub is_in_progress: Option<unsafe extern "system" fn(self_: *mut CefDownloadItem) -> c_int>,
    pub is_complete: Option<unsafe extern "system" fn(self_: *mut CefDownloadItem) -> c_int>,
    pub is_canceled: Option<unsafe extern "system" fn(self_: *mut CefDownloadItem) -> c_int>,
    pub is_interrupted: Option<unsafe extern "system" fn(self_: *mut CefDownloadItem) -> c_int>,
    pub get_interrupt_reason:
        Option<unsafe extern "system" fn(self_: *mut CefDownloadItem) -> c_int>,
    pub get_current_speed: Option<unsafe extern "system" fn(self_: *mut CefDownloadItem) -> i64>,
    pub get_percent_complete:
        Option<unsafe extern "system" fn(self_: *mut CefDownloadItem) -> c_int>,
    pub get_total_bytes: Option<unsafe extern "system" fn(self_: *mut CefDownloadItem) -> i64>,
    pub get_received_bytes: Option<unsafe extern "system" fn(self_: *mut CefDownloadItem) -> i64>,
    pub get_start_time: Option<unsafe extern "system" fn(self_: *mut CefDownloadItem) -> i64>,
    pub get_end_time: Option<unsafe extern "system" fn(self_: *mut CefDownloadItem) -> i64>,
    pub get_full_path:
        Option<unsafe extern "system" fn(self_: *mut CefDownloadItem) -> *mut CefStringUtf16>,
    pub get_id: Option<unsafe extern "system" fn(self_: *mut CefDownloadItem) -> u32>,
    pub get_url:
        Option<unsafe extern "system" fn(self_: *mut CefDownloadItem) -> *mut CefStringUtf16>,
    pub get_original_url:
        Option<unsafe extern "system" fn(self_: *mut CefDownloadItem) -> *mut CefStringUtf16>,
    pub get_suggested_file_name:
        Option<unsafe extern "system" fn(self_: *mut CefDownloadItem) -> *mut CefStringUtf16>,
    pub get_content_disposition:
        Option<unsafe extern "system" fn(self_: *mut CefDownloadItem) -> *mut CefStringUtf16>,
    pub get_mime_type:
        Option<unsafe extern "system" fn(self_: *mut CefDownloadItem) -> *mut CefStringUtf16>,
}

#[repr(C)]
pub struct CefBeforeDownloadCallback {
    pub base: CefBaseRefCounted,
    pub cont: Option<
        unsafe extern "system" fn(
            self_: *mut CefBeforeDownloadCallback,
            download_path: *const CefStringUtf16,
            show_dialog: c_int,
        ),
    >,
}

#[repr(C)]
pub struct CefDownloadItemCallback {
    pub base: CefBaseRefCounted,
    pub cancel: Option<unsafe extern "system" fn(self_: *mut CefDownloadItemCallback)>,
    pub pause: Option<unsafe extern "system" fn(self_: *mut CefDownloadItemCallback)>,
    pub resume: Option<unsafe extern "system" fn(self_: *mut CefDownloadItemCallback)>,
}

#[repr(C)]
pub struct CefDownloadHandler {
    pub base: CefBaseRefCounted,
    pub can_download: Option<
        unsafe extern "system" fn(
            self_: *mut CefDownloadHandler,
            browser: *mut CefBrowser,
            url: *const CefStringUtf16,
            request_method: *const CefStringUtf16,
        ) -> c_int,
    >,
    pub on_before_download: Option<
        unsafe extern "system" fn(
            self_: *mut CefDownloadHandler,
            browser: *mut CefBrowser,
            download_item: *mut CefDownloadItem,
            suggested_name: *const CefStringUtf16,
            callback: *mut CefBeforeDownloadCallback,
        ) -> c_int,
    >,
    pub on_download_updated: Option<
        unsafe extern "system" fn(
            self_: *mut CefDownloadHandler,
            browser: *mut CefBrowser,
            download_item: *mut CefDownloadItem,
            callback: *mut CefDownloadItemCallback,
        ),
    >,
}

pub const EVENTFLAG_SHIFT_DOWN: u32 = 1 << 1;
pub const EVENTFLAG_CONTROL_DOWN: u32 = 1 << 2;
pub const EVENTFLAG_ALT_DOWN: u32 = 1 << 3;
pub const KEYEVENT_RAWKEYDOWN: c_int = 0;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct CefKeyEvent {
    pub size: usize,
    pub type_: c_int,
    pub modifiers: u32,
    pub windows_key_code: c_int,
    pub native_key_code: c_int,
    pub is_system_key: c_int,
    pub character: u16,
    pub unmodified_character: u16,
    pub focus_on_editable_field: c_int,
}

#[repr(C)]
pub struct CefKeyboardHandler {
    pub base: CefBaseRefCounted,
    pub on_pre_key_event: Option<
        unsafe extern "system" fn(
            self_: *mut CefKeyboardHandler,
            browser: *mut CefBrowser,
            event: *const CefKeyEvent,
            os_event: *mut c_void,
            is_keyboard_shortcut: *mut c_int,
        ) -> c_int,
    >,
    pub on_key_event: Option<
        unsafe extern "system" fn(
            self_: *mut CefKeyboardHandler,
            browser: *mut CefBrowser,
            event: *const CefKeyEvent,
            os_event: *mut c_void,
        ) -> c_int,
    >,
}

pub const FOCUS_SOURCE_NAVIGATION: c_int = 0;

#[repr(C)]
pub struct CefFocusHandler {
    pub base: CefBaseRefCounted,
    pub on_take_focus: Option<
        unsafe extern "system" fn(
            self_: *mut CefFocusHandler,
            browser: *mut CefBrowser,
            next: c_int,
        ),
    >,
    pub on_set_focus: Option<
        unsafe extern "system" fn(
            self_: *mut CefFocusHandler,
            browser: *mut CefBrowser,
            source: c_int,
        ) -> c_int,
    >,
    pub on_got_focus:
        Option<unsafe extern "system" fn(self_: *mut CefFocusHandler, browser: *mut CefBrowser)>,
}

pub const CEF_PERMISSION_RESULT_ACCEPT: c_int = 0;
pub const CEF_PERMISSION_RESULT_DENY: c_int = 1;
pub const CEF_PERMISSION_RESULT_DISMISS: c_int = 2;
#[allow(dead_code)]
pub const CEF_PERMISSION_RESULT_IGNORE: c_int = 3;

pub const CEF_MEDIA_PERMISSION_NONE: u32 = 0;
pub const CEF_MEDIA_PERMISSION_DEVICE_AUDIO_CAPTURE: u32 = 1 << 0;
pub const CEF_MEDIA_PERMISSION_DEVICE_VIDEO_CAPTURE: u32 = 1 << 1;
pub const CEF_MEDIA_PERMISSION_DESKTOP_AUDIO_CAPTURE: u32 = 1 << 2;
pub const CEF_MEDIA_PERMISSION_DESKTOP_VIDEO_CAPTURE: u32 = 1 << 3;

#[allow(dead_code)]
pub const CEF_PERMISSION_TYPE_NONE: u32 = 0;
pub const CEF_PERMISSION_TYPE_AR_SESSION: u32 = 1 << 0;
pub const CEF_PERMISSION_TYPE_CAMERA_PAN_TILT_ZOOM: u32 = 1 << 1;
pub const CEF_PERMISSION_TYPE_CAMERA_STREAM: u32 = 1 << 2;
pub const CEF_PERMISSION_TYPE_CAPTURED_SURFACE_CONTROL: u32 = 1 << 3;
pub const CEF_PERMISSION_TYPE_CLIPBOARD: u32 = 1 << 4;
pub const CEF_PERMISSION_TYPE_TOP_LEVEL_STORAGE_ACCESS: u32 = 1 << 5;
pub const CEF_PERMISSION_TYPE_DISK_QUOTA: u32 = 1 << 6;
pub const CEF_PERMISSION_TYPE_LOCAL_FONTS: u32 = 1 << 7;
pub const CEF_PERMISSION_TYPE_GEOLOCATION: u32 = 1 << 8;
pub const CEF_PERMISSION_TYPE_HAND_TRACKING: u32 = 1 << 9;
pub const CEF_PERMISSION_TYPE_IDENTITY_PROVIDER: u32 = 1 << 10;
pub const CEF_PERMISSION_TYPE_IDLE_DETECTION: u32 = 1 << 11;
pub const CEF_PERMISSION_TYPE_MIC_STREAM: u32 = 1 << 12;
pub const CEF_PERMISSION_TYPE_MIDI_SYSEX: u32 = 1 << 13;
pub const CEF_PERMISSION_TYPE_MULTIPLE_DOWNLOADS: u32 = 1 << 14;
pub const CEF_PERMISSION_TYPE_NOTIFICATIONS: u32 = 1 << 15;
pub const CEF_PERMISSION_TYPE_STORAGE_ACCESS: u32 = 1 << 18;
pub const CEF_PERMISSION_TYPE_VR_SESSION: u32 = 1 << 19;
pub const CEF_PERMISSION_TYPE_WINDOW_MANAGEMENT: u32 = 1 << 20;

#[repr(C)]
pub struct CefMediaAccessCallback {
    pub base: CefBaseRefCounted,
    pub cont: Option<
        unsafe extern "system" fn(self_: *mut CefMediaAccessCallback, allowed_permissions: u32),
    >,
    pub cancel: Option<unsafe extern "system" fn(self_: *mut CefMediaAccessCallback)>,
}

#[repr(C)]
pub struct CefPermissionPromptCallback {
    pub base: CefBaseRefCounted,
    pub cont:
        Option<unsafe extern "system" fn(self_: *mut CefPermissionPromptCallback, result: c_int)>,
}

#[repr(C)]
pub struct CefPermissionHandler {
    pub base: CefBaseRefCounted,
    pub on_request_media_access_permission: Option<
        unsafe extern "system" fn(
            self_: *mut CefPermissionHandler,
            browser: *mut CefBrowser,
            frame: *mut CefFrame,
            requesting_origin: *const CefStringUtf16,
            requested_permissions: u32,
            callback: *mut CefMediaAccessCallback,
        ) -> c_int,
    >,
    pub on_show_permission_prompt: Option<
        unsafe extern "system" fn(
            self_: *mut CefPermissionHandler,
            browser: *mut CefBrowser,
            prompt_id: u64,
            requesting_origin: *const CefStringUtf16,
            requested_permissions: u32,
            callback: *mut CefPermissionPromptCallback,
        ) -> c_int,
    >,
    pub on_dismiss_permission_prompt: Option<
        unsafe extern "system" fn(
            self_: *mut CefPermissionHandler,
            browser: *mut CefBrowser,
            prompt_id: u64,
            result: c_int,
        ),
    >,
}

#[repr(C)]
pub struct CefClient {
    pub base: CefBaseRefCounted,
    pub get_audio_handler: *const c_void,
    pub get_command_handler: *const c_void,
    pub get_context_menu_handler:
        Option<unsafe extern "system" fn(self_: *mut CefClient) -> *mut CefContextMenuHandler>,
    pub get_dialog_handler: *const c_void,
    pub get_display_handler:
        Option<unsafe extern "system" fn(self_: *mut CefClient) -> *mut CefDisplayHandler>,
    pub get_download_handler:
        Option<unsafe extern "system" fn(self_: *mut CefClient) -> *mut CefDownloadHandler>,
    pub get_drag_handler: *const c_void,
    pub get_find_handler:
        Option<unsafe extern "system" fn(self_: *mut CefClient) -> *mut CefFindHandler>,
    pub get_focus_handler:
        Option<unsafe extern "system" fn(self_: *mut CefClient) -> *mut CefFocusHandler>,
    pub get_frame_handler: *const c_void,
    pub get_permission_handler:
        Option<unsafe extern "system" fn(self_: *mut CefClient) -> *mut CefPermissionHandler>,
    pub get_jsdialog_handler:
        Option<unsafe extern "system" fn(self_: *mut CefClient) -> *mut CefJSDialogHandler>,
    pub get_keyboard_handler:
        Option<unsafe extern "system" fn(self_: *mut CefClient) -> *mut CefKeyboardHandler>,
    pub get_life_span_handler:
        Option<unsafe extern "system" fn(self_: *mut CefClient) -> *mut CefLifeSpanHandler>,
    pub get_load_handler:
        Option<unsafe extern "system" fn(self_: *mut CefClient) -> *mut CefLoadHandler>,
    pub get_print_handler: *const c_void,
    pub get_render_handler: *const c_void,
    pub get_request_handler:
        Option<unsafe extern "system" fn(self_: *mut CefClient) -> *mut CefRequestHandler>,
    pub on_process_message_received: *const c_void,
}

pub type FnCefApiHash = unsafe extern "C" fn(entry: c_int) -> *const c_char;
pub type FnCefVersionInfo = unsafe extern "C" fn(entry: c_int) -> c_int;
pub type FnCefExecuteProcess =
    unsafe extern "C" fn(args: *const CefMainArgs, application: *mut CefApp, sandbox: *mut c_void) -> c_int;
pub type FnCefInitialize = unsafe extern "C" fn(
    args: *const CefMainArgs,
    settings: *const CefSettings,
    application: *mut CefApp,
    sandbox: *mut c_void,
) -> c_int;
pub type FnCefCreateBrowser = unsafe extern "C" fn(
    window_info: *const CefWindowInfo,
    client: *mut CefClient,
    url: *const CefStringUtf16,
    settings: *const CefBrowserSettings,
    extra_info: *mut c_void,
    request_context: *mut c_void,
) -> c_int;
pub type FnCefCreateRequestContext = unsafe extern "C" fn(
    settings: *const CefRequestContextSettings,
    handler: *mut c_void,
) -> *mut c_void;
#[allow(dead_code)]
pub type FnCefDoMessageLoopWork = unsafe extern "C" fn();
pub type FnCefShutdown = unsafe extern "C" fn();
pub type FnCefStringListSize = unsafe extern "C" fn(list: *mut c_void) -> usize;
pub type FnCefStringListValue =
    unsafe extern "C" fn(list: *mut c_void, index: usize, value: *mut CefStringUtf16) -> c_int;
pub type FnCefStringUtf16Set = unsafe extern "C" fn(
    src: *const u16,
    src_len: usize,
    output: *mut CefStringUtf16,
    copy: c_int,
) -> c_int;
pub type FnCefStringUtf16Clear = unsafe extern "C" fn(str_ptr: *mut CefStringUtf16);
pub type FnCefStringUserfreeUtf16Free = unsafe extern "C" fn(str_ptr: *mut CefStringUtf16);
pub type FnCefPostTask = unsafe extern "C" fn(thread_id: c_int, task: *mut CefTask) -> c_int;
pub type FnCefCookieManagerGetGlobalManager =
    unsafe extern "C" fn(callback: *mut c_void) -> *mut CefCookieManager;

#[derive(Clone, Copy)]
struct CefStringListFns {
    size: FnCefStringListSize,
    value: FnCefStringListValue,
    clear: Option<FnCefStringUtf16Clear>,
}

static CEF_STRING_LIST_FNS: OnceLock<CefStringListFns> = OnceLock::new();
static CEF_USERFREE_FREE_FN: OnceLock<FnCefStringUserfreeUtf16Free> = OnceLock::new();
static CEF_STRING_UTF16_SET_FN: OnceLock<FnCefStringUtf16Set> = OnceLock::new();
static CEF_POST_TASK_FN: OnceLock<FnCefPostTask> = OnceLock::new();
static CEF_GLOBAL_COOKIE_MANAGER_FN: OnceLock<FnCefCookieManagerGetGlobalManager> = OnceLock::new();

pub fn get_global_cookie_manager() -> *mut CefCookieManager {
    if let Some(f) = CEF_GLOBAL_COOKIE_MANAGER_FN.get() {
        unsafe { f(std::ptr::null_mut()) }
    } else {
        std::ptr::null_mut()
    }
}

/// Transfers ownership of `task`'s single caller reference to CEF's UI thread.
/// In CEF's C API, `cef_post_task` wraps `task` via `CefTaskCToCpp::Wrap`, which
/// adopts the caller's reference even when posting returns 0 (e.g. during shutdown).
/// If `cef_post_task` is unavailable, this function releases `task` directly, so
/// callers must never call `release()` after `post_cef_ui_task`.
pub fn post_cef_ui_task(task: *mut CefTask) -> bool {
    if task.is_null() {
        return false;
    }
    if let Some(f) = CEF_POST_TASK_FN.get() {
        unsafe { f(TID_UI, task) != 0 }
    } else {
        unsafe {
            if let Some(rel) = (*task).base.release {
                rel(&mut (*task).base);
            }
        }
        false
    }
}

pub unsafe fn assign_cef_string_utf16(dest: *mut CefStringUtf16, value: &str) {
    if dest.is_null() {
        return;
    }
    if let Some(set_fn) = CEF_STRING_UTF16_SET_FN.get() {
        let utf16: Vec<u16> = value.encode_utf16().collect();
        set_fn(utf16.as_ptr(), utf16.len(), dest, 1);
    }
}

pub unsafe fn consume_cef_userfree_string(ptr: *mut CefStringUtf16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let text = cef_string_to_rust(ptr);
    if let Some(free_fn) = CEF_USERFREE_FREE_FN.get() {
        free_fn(ptr);
    } else if let Some(dtor) = (*ptr).dtor {
        if !(*ptr).str_ptr.is_null() {
            dtor((*ptr).str_ptr);
        }
    }
    text
}

pub unsafe fn extract_cef_string_list(list: *mut c_void) -> Vec<String> {
    if list.is_null() {
        return Vec::new();
    }
    let Some(fns) = CEF_STRING_LIST_FNS.get() else {
        return Vec::new();
    };
    let count = (fns.size)(list).min(16);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let mut s = CefStringUtf16::default();
        if (fns.value)(list, i, &mut s) != 0 {
            let rust_s = cef_string_to_rust(&s);
            if !rust_s.is_empty() {
                out.push(rust_s);
            }
            if let Some(clear_fn) = fns.clear {
                clear_fn(&mut s);
            } else if let Some(dtor) = s.dtor {
                if !s.str_ptr.is_null() {
                    dtor(s.str_ptr);
                }
            }
        }
    }
    out
}

pub struct LoadedCefApi {
    #[cfg(target_os = "windows")]
    module: *mut c_void,
    #[cfg(target_os = "windows")]
    chrome_elf: *mut c_void,
    pub api_hash: Option<FnCefApiHash>,
    pub version_info: Option<FnCefVersionInfo>,
    pub execute_process: Option<FnCefExecuteProcess>,
    pub initialize: Option<FnCefInitialize>,
    pub create_browser: Option<FnCefCreateBrowser>,
    pub create_request_context: Option<FnCefCreateRequestContext>,
    #[allow(dead_code)]
    pub do_message_loop_work: Option<FnCefDoMessageLoopWork>,
    pub shutdown: Option<FnCefShutdown>,
}

unsafe impl Send for LoadedCefApi {}
unsafe impl Sync for LoadedCefApi {}

impl LoadedCefApi {
    pub fn exe_dir() -> Option<PathBuf> {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
    }

    #[cfg(target_os = "windows")]
    pub fn load() -> Option<Self> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::System::LibraryLoader::{
            GetProcAddress, LoadLibraryExW, LoadLibraryW, LOAD_WITH_ALTERED_SEARCH_PATH,
        };

        let exe_dir = Self::exe_dir();
        unsafe {
            // Preload chrome_elf.dll from exe directory if present so SignalChromeElf succeeds
            // regardless of process working directory.
            let chrome_elf = if let Some(ref dir) = exe_dir {
                let elf_path = dir.join("chrome_elf.dll");
                if elf_path.exists() {
                    let wide: Vec<u16> = elf_path
                        .as_os_str()
                        .encode_wide()
                        .chain(std::iter::once(0))
                        .collect();
                    LoadLibraryW(wide.as_ptr())
                } else {
                    std::ptr::null_mut()
                }
            } else {
                std::ptr::null_mut()
            };

            let module = if let Some(ref dir) = exe_dir {
                let cef_path = dir.join("libcef.dll");
                if cef_path.exists() {
                    let wide: Vec<u16> = cef_path
                        .as_os_str()
                        .encode_wide()
                        .chain(std::iter::once(0))
                        .collect();
                    LoadLibraryExW(
                        wide.as_ptr(),
                        std::ptr::null_mut(),
                        LOAD_WITH_ALTERED_SEARCH_PATH,
                    )
                } else {
                    let wide: Vec<u16> = "libcef.dll\0".encode_utf16().collect();
                    LoadLibraryW(wide.as_ptr())
                }
            } else {
                let wide: Vec<u16> = "libcef.dll\0".encode_utf16().collect();
                LoadLibraryW(wide.as_ptr())
            };

            if module.is_null() {
                if !chrome_elf.is_null() {
                    windows_sys::Win32::Foundation::FreeLibrary(chrome_elf);
                }
                return None;
            }

            let resolve = |name: &[u8]| -> Option<*const c_void> {
                GetProcAddress(module, name.as_ptr()).map(|f| f as *const c_void)
            };

            let api_hash = resolve(b"cef_api_hash\0")
                .map(|p| std::mem::transmute::<*const c_void, FnCefApiHash>(p));
            let version_info = resolve(b"cef_version_info\0")
                .map(|p| std::mem::transmute::<*const c_void, FnCefVersionInfo>(p));
            let execute_process = resolve(b"cef_execute_process\0")
                .map(|p| std::mem::transmute::<*const c_void, FnCefExecuteProcess>(p));
            let initialize = resolve(b"cef_initialize\0")
                .map(|p| std::mem::transmute::<*const c_void, FnCefInitialize>(p));
            let create_browser = resolve(b"cef_browser_host_create_browser\0")
                .map(|p| std::mem::transmute::<*const c_void, FnCefCreateBrowser>(p));
            let create_request_context = resolve(b"cef_request_context_create_context\0")
                .map(|p| std::mem::transmute::<*const c_void, FnCefCreateRequestContext>(p));
            let do_message_loop_work = resolve(b"cef_do_message_loop_work\0")
                .map(|p| std::mem::transmute::<*const c_void, FnCefDoMessageLoopWork>(p));
            let shutdown = resolve(b"cef_shutdown\0")
                .map(|p| std::mem::transmute::<*const c_void, FnCefShutdown>(p));

            if let (Some(sl_size), Some(sl_value)) = (
                resolve(b"cef_string_list_size\0")
                    .map(|p| std::mem::transmute::<*const c_void, FnCefStringListSize>(p)),
                resolve(b"cef_string_list_value\0")
                    .map(|p| std::mem::transmute::<*const c_void, FnCefStringListValue>(p)),
            ) {
                let clear = resolve(b"cef_string_utf16_clear\0")
                    .map(|p| std::mem::transmute::<*const c_void, FnCefStringUtf16Clear>(p));
                let _ = CEF_STRING_LIST_FNS.set(CefStringListFns {
                    size: sl_size,
                    value: sl_value,
                    clear,
                });
            }
            if let Some(free_uf) = resolve(b"cef_string_userfree_utf16_free\0")
                .map(|p| std::mem::transmute::<*const c_void, FnCefStringUserfreeUtf16Free>(p))
            {
                let _ = CEF_USERFREE_FREE_FN.set(free_uf);
            }
            if let Some(set_fn) = resolve(b"cef_string_utf16_set\0")
                .map(|p| std::mem::transmute::<*const c_void, FnCefStringUtf16Set>(p))
            {
                let _ = CEF_STRING_UTF16_SET_FN.set(set_fn);
            }
            if let Some(post_fn) = resolve(b"cef_post_task\0")
                .map(|p| std::mem::transmute::<*const c_void, FnCefPostTask>(p))
            {
                let _ = CEF_POST_TASK_FN.set(post_fn);
            }
            if let Some(cm_fn) = resolve(b"cef_cookie_manager_get_global_manager\0")
                .map(|p| std::mem::transmute::<*const c_void, FnCefCookieManagerGetGlobalManager>(p))
            {
                let _ = CEF_GLOBAL_COOKIE_MANAGER_FN.set(cm_fn);
            }

            Some(Self {
                module,
                chrome_elf,
                api_hash,
                version_info,
                execute_process,
                initialize,
                create_browser,
                create_request_context,
                do_message_loop_work,
                shutdown,
            })
        }
    }

    #[cfg(not(target_os = "windows"))]
    pub fn load() -> Option<Self> {
        None
    }

    pub fn chromium_major_version(&self) -> Option<i32> {
        let f = self.version_info?;
        let major = unsafe { f(4) };
        if major == 131 {
            if let Some(hash_fn) = self.api_hash {
                unsafe {
                    let _ = hash_fn(0);
                }
            }
        }
        Some(major)
    }
}

impl Drop for LoadedCefApi {
    fn drop(&mut self) {
        #[cfg(target_os = "windows")]
        unsafe {
            if !self.module.is_null() {
                windows_sys::Win32::Foundation::FreeLibrary(self.module);
            }
            if !self.chrome_elf.is_null() {
                windows_sys::Win32::Foundation::FreeLibrary(self.chrome_elf);
            }
        }
    }
}
