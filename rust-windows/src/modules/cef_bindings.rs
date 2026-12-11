//! Dynamic C-ABI bindings to Chromium Embedded Framework (`libcef.dll`) on Windows.
//! Resolves CEF symbols at runtime via `LoadLibraryW` + `GetProcAddress` so the Rust
//! binary compiles cleanly without external C++/LLVM build toolchains.

use std::ffi::c_void;
use std::os::raw::c_int;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct CefRect {
    pub x: c_int,
    pub y: c_int,
    pub width: c_int,
    pub height: c_int,
}

#[repr(C)]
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

#[repr(C)]
pub struct CefMainArgs {
    pub instance: *mut c_void,
}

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
    pub disable_signal_handlers: c_int,
}

impl Default for CefSettings {
    fn default() -> Self {
        // Zero-initialized with exact struct size for CEF C-API compatibility.
        let mut s: Self = unsafe { std::mem::zeroed() };
        s.size = std::mem::size_of::<Self>();
        s
    }
}

#[repr(C)]
pub struct CefWindowInfo {
    pub size: usize,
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
        let mut w: Self = unsafe { std::mem::zeroed() };
        w.size = std::mem::size_of::<Self>();
        w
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

pub type FnCefVersionInfo = unsafe extern "C" fn(entry: c_int) -> c_int;
pub type FnCefExecuteProcess =
    unsafe extern "C" fn(args: *const CefMainArgs, application: *mut c_void, sandbox: *mut c_void) -> c_int;
pub type FnCefInitialize = unsafe extern "C" fn(
    args: *const CefMainArgs,
    settings: *const CefSettings,
    application: *mut c_void,
    sandbox: *mut c_void,
) -> c_int;
pub type FnCefCreateBrowser = unsafe extern "C" fn(
    window_info: *const CefWindowInfo,
    client: *mut c_void,
    url: *const CefStringUtf16,
    settings: *const CefBrowserSettings,
    extra_info: *mut c_void,
    request_context: *mut c_void,
) -> c_int;
#[allow(dead_code)]
pub type FnCefDoMessageLoopWork = unsafe extern "C" fn();
pub type FnCefShutdown = unsafe extern "C" fn();

pub struct LoadedCefApi {
    #[cfg(target_os = "windows")]
    module: *mut c_void,
    pub version_info: Option<FnCefVersionInfo>,
    pub execute_process: Option<FnCefExecuteProcess>,
    pub initialize: Option<FnCefInitialize>,
    pub create_browser: Option<FnCefCreateBrowser>,
    #[allow(dead_code)]
    pub do_message_loop_work: Option<FnCefDoMessageLoopWork>,
    pub shutdown: Option<FnCefShutdown>,
}

unsafe impl Send for LoadedCefApi {}
unsafe impl Sync for LoadedCefApi {}

impl LoadedCefApi {
    #[cfg(target_os = "windows")]
    pub fn load() -> Option<Self> {
        use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

        let wide: Vec<u16> = "libcef.dll\0".encode_utf16().collect();
        unsafe {
            let module = LoadLibraryW(wide.as_ptr());
            if module.is_null() {
                return None;
            }

            let resolve = |name: &[u8]| -> Option<*const c_void> {
                GetProcAddress(module, name.as_ptr()).map(|f| f as *const c_void)
            };

            let version_info = resolve(b"cef_version_info\0")
                .map(|p| std::mem::transmute::<*const c_void, FnCefVersionInfo>(p));
            let execute_process = resolve(b"cef_execute_process\0")
                .map(|p| std::mem::transmute::<*const c_void, FnCefExecuteProcess>(p));
            let initialize = resolve(b"cef_initialize\0")
                .map(|p| std::mem::transmute::<*const c_void, FnCefInitialize>(p));
            let create_browser = resolve(b"cef_browser_host_create_browser\0")
                .map(|p| std::mem::transmute::<*const c_void, FnCefCreateBrowser>(p));
            let do_message_loop_work = resolve(b"cef_do_message_loop_work\0")
                .map(|p| std::mem::transmute::<*const c_void, FnCefDoMessageLoopWork>(p));
            let shutdown = resolve(b"cef_shutdown\0")
                .map(|p| std::mem::transmute::<*const c_void, FnCefShutdown>(p));

            Some(Self {
                module,
                version_info,
                execute_process,
                initialize,
                create_browser,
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
        Some(unsafe { f(4) })
    }
}

impl Drop for LoadedCefApi {
    fn drop(&mut self) {
        #[cfg(target_os = "windows")]
        if !self.module.is_null() {
            unsafe {
                windows_sys::Win32::Foundation::FreeLibrary(self.module);
            }
        }
    }
}
