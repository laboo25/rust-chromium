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
    if val.str_ptr.is_null() || val.length == 0 {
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
    pub send_dev_tools_message: *const c_void,
    pub execute_dev_tools_method: *const c_void,
    pub add_dev_tools_message_observer: *const c_void,
    pub get_navigation_entries: *const c_void,
    pub replace_misspelling: *const c_void,
    pub add_word_to_dictionary: *const c_void,
    pub is_window_rendering_disabled: *const c_void,
    pub was_resized: *const c_void,
    pub was_hidden: *const c_void,
    pub notify_screen_info_changed: *const c_void,
    pub invalidate: *const c_void,
    pub send_external_begin_frame: *const c_void,
    pub send_key_event: *const c_void,
    pub send_mouse_click_event: *const c_void,
    pub send_mouse_move_event: *const c_void,
    pub send_mouse_wheel_event: *const c_void,
    pub send_touch_event: *const c_void,
    pub send_capture_lost_event: *const c_void,
    pub notify_move_or_resize_started: *const c_void,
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
            popup_features: *const c_void,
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
    pub on_load_error: *const c_void,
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
    pub on_fullscreen_mode_change: *const c_void,
    pub on_tooltip: *const c_void,
    pub on_status_message: *const c_void,
    pub on_console_message: *const c_void,
    pub on_auto_resize: *const c_void,
    pub on_loading_progress_change: *const c_void,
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
    pub get_permission_handler: *const c_void,
    pub get_jsdialog_handler: *const c_void,
    pub get_keyboard_handler:
        Option<unsafe extern "system" fn(self_: *mut CefClient) -> *mut CefKeyboardHandler>,
    pub get_life_span_handler:
        Option<unsafe extern "system" fn(self_: *mut CefClient) -> *mut CefLifeSpanHandler>,
    pub get_load_handler:
        Option<unsafe extern "system" fn(self_: *mut CefClient) -> *mut CefLoadHandler>,
    pub get_print_handler: *const c_void,
    pub get_render_handler: *const c_void,
    pub get_request_handler: *const c_void,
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
pub type FnCefStringUtf16Clear = unsafe extern "C" fn(str_ptr: *mut CefStringUtf16);
pub type FnCefStringUserfreeUtf16Free = unsafe extern "C" fn(str_ptr: *mut CefStringUtf16);

#[derive(Clone, Copy)]
struct CefStringListFns {
    size: FnCefStringListSize,
    value: FnCefStringListValue,
    clear: Option<FnCefStringUtf16Clear>,
}

static CEF_STRING_LIST_FNS: OnceLock<CefStringListFns> = OnceLock::new();
static CEF_USERFREE_FREE_FN: OnceLock<FnCefStringUserfreeUtf16Free> = OnceLock::new();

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
