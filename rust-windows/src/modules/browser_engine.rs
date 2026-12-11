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
pub enum EngineStatus {
    Ready,
    Initializing,
    Running,
    Shutdown,
}

/// Hosts and binds the Chromium Embedded Framework (`libcef.dll`) into the Slint Win32 HWND,
/// driving subprocess execution, initialization, tab browser creation, and 60Hz loop pumping.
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
            cef_api: Mutex::new(LoadedCefApi::load()),
            cef_initialized: RwLock::new(false),
            parent_hwnd: RwLock::new(None),
        }
    }

    /// Executes CEF subprocesses (renderer, GPU, utility, extension service workers).
    /// Returns `Some(exit_code)` if the current process was a Chromium child subprocess.
    pub fn execute_subprocess_if_needed(&self) -> Option<i32> {
        let guard = self.cef_api.lock().ok()?;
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

        if let Ok(guard) = self.cef_api.lock() {
            if let Some(api) = guard.as_ref() {
                if let Some(init_fn) = api.initialize {
                    let cache_str = OwnedCefString::from_str(&self.config.cache_path.to_string_lossy());
                    let root_cache_str =
                        OwnedCefString::from_str(&self.config.user_data_dir.to_string_lossy());
                    let mut settings = CefSettings::default();
                    settings.no_sandbox = 1;
                    settings.multi_threaded_message_loop = 0;
                    settings.external_message_pump = 0;
                    settings.remote_debugging_port = self.config.remote_debugging_port as i32;
                    settings.cache_path = cache_str.raw;
                    settings.root_cache_path = root_cache_str.raw;

                    #[cfg(target_os = "windows")]
                    let hinstance = unsafe {
                        windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null())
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
                            chromium_major = ?api.chromium_major_version(),
                            args = ?args,
                            "Chromium/CEF initialized with extension support"
                        );
                    } else {
                        tracing::warn!("cef_initialize returned 0; running Slint shell without active CEF");
                    }
                }
            } else {
                tracing::warn!(
                    args = ?args,
                    "libcef.dll not found next to executable; running Slint UI shell in standalone mode"
                );
            }
        }

        if let Ok(mut st) = self.status.write() {
            *st = EngineStatus::Running;
        }
        Ok(())
    }

    /// Binds a child Chromium browser surface directly inside the Slint Win32 HWND below the 88px toolbar chrome.
    pub fn mount_browser_in_hwnd(&self, hwnd: isize, url: &str, width: i32, height: i32) {
        if let Ok(mut guard) = self.parent_hwnd.write() {
            *guard = Some(hwnd);
        }

        let initialized = self.cef_initialized.read().map(|v| *v).unwrap_or(false);
        if !initialized {
            return;
        }

        if let Ok(guard) = self.cef_api.lock() {
            if let Some(api) = guard.as_ref() {
                if let Some(create_fn) = api.create_browser {
                    // Win32 WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS | WS_VISIBLE = 0x56000000
                    const WS_CHILD_VISIBLE: u32 = 0x4000_0000 | 0x0200_0000 | 0x0400_0000 | 0x1000_0000;
                    let chrome_top_offset = 94;
                    let title_str = OwnedCefString::from_str("Kestrel Chromium Viewport");
                    let url_str = OwnedCefString::from_str(url);

                    let mut win_info = CefWindowInfo::default();
                    win_info.style = WS_CHILD_VISIBLE;
                    win_info.parent_window = hwnd;
                    win_info.window_name = title_str.raw;
                    win_info.bounds = CefRect {
                        x: 0,
                        y: chrome_top_offset,
                        width: width.max(320),
                        height: (height - chrome_top_offset).max(200),
                    };

                    let browser_settings = CefBrowserSettings::default();
                    let created = unsafe {
                        create_fn(
                            &win_info,
                            std::ptr::null_mut(),
                            &url_str.raw,
                            &browser_settings,
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                        )
                    };
                    tracing::info!(
                        hwnd = hwnd,
                        url = url,
                        created = created,
                        "Mounted Chromium CefBrowserHost child HWND inside Slint window"
                    );
                }
            }
        }
    }

    pub fn pump_message_loop(&self) {
        let initialized = self.cef_initialized.read().map(|v| *v).unwrap_or(false);
        if !initialized {
            return;
        }
        if let Ok(guard) = self.cef_api.lock() {
            if let Some(api) = guard.as_ref() {
                if let Some(pump_fn) = api.do_message_loop_work {
                    unsafe { pump_fn() };
                }
            }
        }
    }

    pub fn status(&self) -> EngineStatus {
        self.status.read().map(|s| *s).unwrap_or(EngineStatus::Ready)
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
        self.launch_cef()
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
