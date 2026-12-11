use std::any::Any;
use std::path::PathBuf;
use std::sync::{Mutex, RwLock};

use crate::modules::cef_bindings::{
    CefBrowserSettings, CefMainArgs, CefRect, CefSettings, CefWindowInfo, LoadedCefApi,
    OwnedCefString,
};
use crate::registry::{BrowserModule, ModuleDescriptor, ModulePhase, ModuleRegistry, APP_VERSION};

#[derive(Debug, Clone)]
pub struct ChromiumConfig {
    pub cache_path: PathBuf,
    pub user_data_dir: PathBuf,
    pub remote_debugging_port: u16,
    pub enable_extensions: bool,
    pub hardware_acceleration: bool,
}

impl Default for ChromiumConfig {
    fn default() -> Self {
        let base = dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("KestrelBrowser");
        Self {
            cache_path: base.join("Cache"),
            user_data_dir: base.join("Profile"),
            remote_debugging_port: 9222,
            enable_extensions: true,
            hardware_acceleration: true,
        }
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

#[repr(C)]
struct ViewportSyncParams {
    visible: bool,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

#[cfg(target_os = "windows")]
unsafe extern "system" fn sync_cef_child_proc(
    hwnd: windows_sys::Win32::Foundation::HWND,
    lparam: windows_sys::Win32::Foundation::LPARAM,
) -> i32 {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetClassNameW, SetWindowPos, ShowWindow, SWP_NOACTIVATE, SWP_NOZORDER, SW_HIDE, SW_SHOW,
    };
    let mut buf = [0u16; 64];
    let len = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    if len > 0 {
        let cls = String::from_utf16_lossy(&buf[..len as usize]);
        if cls.contains("CefBrowserWindow") || cls.contains("Chrome_WidgetWin") {
            let params_ptr = lparam as *const ViewportSyncParams;
            if !params_ptr.is_null() {
                let p = &*params_ptr;
                if p.visible {
                    SetWindowPos(
                        hwnd,
                        std::ptr::null_mut(),
                        p.x,
                        p.y,
                        p.width,
                        p.height,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    ShowWindow(hwnd, SW_SHOW);
                } else {
                    ShowWindow(hwnd, SW_HIDE);
                }
            }
        }
    }
    1
}

/// Hosts Chromium Embedded Framework (`libcef.dll`) safely using `multi_threaded_message_loop = 1`
/// so Chromium runs on its own background thread and never blocks Slint's UI event loop.
pub struct BrowserEngineModule {
    config: ChromiumConfig,
    status: RwLock<EngineStatus>,
    extension_flags: RwLock<Vec<String>>,
    cef_api: Mutex<Option<LoadedCefApi>>,
    cef_initialized: RwLock<bool>,
    parent_hwnd: RwLock<Option<isize>>,
}

impl BrowserEngineModule {
    pub fn new(config: ChromiumConfig) -> Self {
        Self {
            config,
            status: RwLock::new(EngineStatus::Ready),
            extension_flags: RwLock::new(Vec::new()),
            cef_api: Mutex::new(None),
            cef_initialized: RwLock::new(false),
            parent_hwnd: RwLock::new(None),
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

    pub fn launch_cef(&self) -> Result<(), String> {
        if self.cef_initialized.read().map(|v| *v).unwrap_or(false) {
            return Ok(());
        }

        if let Ok(mut st) = self.status.write() {
            *st = EngineStatus::Initializing;
        }

        std::fs::create_dir_all(&self.config.cache_path)
            .map_err(|e| format!("Failed to create CEF cache dir: {}", e))?;
        std::fs::create_dir_all(&self.config.user_data_dir)
            .map_err(|e| format!("Failed to create CEF profile dir: {}", e))?;

        let mut args = self.extension_flags.read().map(|f| f.clone()).unwrap_or_default();
        args.push(format!("--remote-debugging-port={}", self.config.remote_debugging_port));
        args.push(format!("--user-data-dir={}", self.config.user_data_dir.display()));
        if !self.config.hardware_acceleration {
            args.push("--disable-gpu".to_string());
        }

        if let Ok(mut guard) = self.cef_api.lock() {
            Self::ensure_cef_loaded(&mut guard);
            if let Some(api) = guard.as_ref() {
                let cef_major = api.chromium_major_version();
                if cef_major == Some(131) {
                    if let Some(init_fn) = api.initialize {
                        let cache_str =
                            OwnedCefString::from_str(&self.config.cache_path.to_string_lossy());
                        let root_cache_str =
                            OwnedCefString::from_str(&self.config.user_data_dir.to_string_lossy());
                        let mut settings = CefSettings::default();
                        settings.no_sandbox = 1;
                        settings.multi_threaded_message_loop = 1;
                        settings.external_message_pump = 0;
                        settings.remote_debugging_port = self.config.remote_debugging_port as i32;
                        settings.cache_path = cache_str.raw;
                        settings.root_cache_path = root_cache_str.raw;

                        #[cfg(target_os = "windows")]
                        let hinstance = unsafe {
                            windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(
                                std::ptr::null(),
                            )
                        };
                        #[cfg(not(target_os = "windows"))]
                        let hinstance = std::ptr::null_mut();

                        let main_args = CefMainArgs {
                            instance: hinstance,
                        };
                        let ok = unsafe {
                            init_fn(
                                &main_args,
                                &settings,
                                std::ptr::null_mut(),
                                std::ptr::null_mut(),
                            )
                        };
                        if ok != 0 {
                            if let Ok(mut init_flag) = self.cef_initialized.write() {
                                *init_flag = true;
                            }
                            tracing::info!(
                                chromium_major = ?cef_major,
                                args = ?args,
                                "Chromium/CEF initialized in multi-threaded message loop mode"
                            );
                        }
                    }
                } else {
                    tracing::warn!(
                        detected_major = ?cef_major,
                        "Loaded libcef.dll major version differs from CEF 131 ABI; skipping unsafe cef_initialize"
                    );
                }
            }
        }

        if let Ok(mut st) = self.status.write() {
            *st = EngineStatus::Running;
        }
        Ok(())
    }

    pub fn mount_browser_in_hwnd(
        &self,
        hwnd: isize,
        url: &str,
        top_offset_px: i32,
        width_px: i32,
        height_px: i32,
    ) {
        if let Ok(mut guard) = self.parent_hwnd.write() {
            *guard = Some(hwnd);
        }

        let _ = self.launch_cef();
        let initialized = self.cef_initialized.read().map(|v| *v).unwrap_or(false);
        if !initialized {
            return;
        }

        if let Ok(guard) = self.cef_api.lock() {
            if let Some(api) = guard.as_ref() {
                if let Some(create_fn) = api.create_browser {
                    const WS_CHILD_VISIBLE: u32 =
                        0x4000_0000 | 0x0200_0000 | 0x0400_0000 | 0x1000_0000;
                    let title_str = OwnedCefString::from_str("Kestrel Chromium Viewport");
                    let url_str = OwnedCefString::from_str(url);

                    let mut win_info = CefWindowInfo::default();
                    win_info.style = WS_CHILD_VISIBLE;
                    win_info.parent_window = hwnd;
                    win_info.window_name = title_str.raw;
                    win_info.bounds = CefRect {
                        x: 0,
                        y: top_offset_px,
                        width: width_px.max(320),
                        height: (height_px - top_offset_px).max(200),
                    };

                    let browser_settings = CefBrowserSettings::default();
                    unsafe {
                        create_fn(
                            &win_info,
                            std::ptr::null_mut(),
                            &url_str.raw,
                            &browser_settings,
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                        );
                    }
                }
            }
        }
    }

    /// Shows, hides, and resizes native CEF child HWNDs so Start Page and Slint drawers
    /// are never covered by the native Chromium viewport.
    pub fn sync_viewport(
        &self,
        hwnd: isize,
        visible: bool,
        top_offset_px: i32,
        width_px: i32,
        height_px: i32,
    ) {
        if let Ok(mut guard) = self.parent_hwnd.write() {
            *guard = Some(hwnd);
        }

        let initialized = self.cef_initialized.read().map(|v| *v).unwrap_or(false);
        if !initialized {
            return;
        }

        #[cfg(target_os = "windows")]
        unsafe {
            let params = ViewportSyncParams {
                visible,
                x: 0,
                y: top_offset_px,
                width: width_px.max(200),
                height: (height_px - top_offset_px).max(160),
            };
            let parent = hwnd as windows_sys::Win32::Foundation::HWND;
            let lparam = &params as *const ViewportSyncParams as windows_sys::Win32::Foundation::LPARAM;
            windows_sys::Win32::UI::WindowsAndMessaging::EnumChildWindows(
                parent,
                Some(sync_cef_child_proc),
                lparam,
            );
        }

        #[cfg(not(target_os = "windows"))]
        let _ = (visible, top_offset_px, width_px, height_px);
    }
}

impl BrowserModule for BrowserEngineModule {
    fn descriptor(&self) -> ModuleDescriptor {
        ModuleDescriptor {
            id: "chromium.engine",
            name: "Chromium / CEF Engine Host",
            version: APP_VERSION,
            dependencies: &["core.command_bus", "chromium.extension_host", "browser.tab_manager"],
            phase: ModulePhase::Initialized,
        }
    }

    fn on_init(&self, _registry: &ModuleRegistry) -> Result<(), String> {
        Ok(())
    }

    fn on_shutdown(&self) -> Result<(), String> {
        let initialized = self.cef_initialized.read().map(|v| *v).unwrap_or(false);
        if initialized {
            if let Ok(guard) = self.cef_api.lock() {
                if let Some(api) = guard.as_ref() {
                    if let Some(shutdown_fn) = api.shutdown {
                        unsafe { shutdown_fn() };
                    }
                }
            }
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
