mod modules;
mod registry;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use slint::{ModelRc, SharedString, Timer, TimerMode, VecModel};

use modules::bookmark_store::BookmarkStoreModule;
use modules::browser_engine::{BrowserEngineModule, ChromiumConfig};
use modules::command_bus::{BrowserCommand, CommandBusModule};
use modules::extension_host::ExtensionHostModule;
use modules::tab_manager::TabManagerModule;
use registry::{BrowserModule, ModuleRegistry, APP_VERSION};

slint::include_modules!();

fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter("kestrel_browser=info")
        .init();

    tracing::info!(version = APP_VERSION, "Starting Kestrel Browser (Rust + Slint + Chromium)");

    let registry = ModuleRegistry::new();

    let command_bus = CommandBusModule::new();
    let tab_manager = TabManagerModule::new();
    let extensions_dir = PathBuf::from("extensions");
    let extension_host = ExtensionHostModule::new(extensions_dir);
    let bookmark_file = dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("KestrelBrowser")
        .join("bookmarks.json");
    let bookmark_store = BookmarkStoreModule::new(bookmark_file);
    let engine = BrowserEngineModule::new(ChromiumConfig::default());
    if let Some(subprocess_exit) = engine.execute_subprocess_if_needed() {
        std::process::exit(subprocess_exit);
    }

    let command_bus_arc = Arc::new(command_bus);
    let tab_manager_arc = Arc::new(tab_manager);
    let extension_host_arc = Arc::new(extension_host);
    let bookmark_store_arc = Arc::new(bookmark_store);
    let engine_arc = Arc::new(engine);

    registry.register(ArcModuleBridge(command_bus_arc.clone()))?;
    registry.register(ArcModuleBridge(tab_manager_arc.clone()))?;
    registry.register(ArcModuleBridge(extension_host_arc.clone()))?;
    registry.register(ArcModuleBridge(bookmark_store_arc.clone()))?;

    let flags = extension_host_arc.cef_extension_flags();
    engine_arc.attach_extension_flags(flags);
    registry.register(ArcModuleBridge(engine_arc.clone()))?;

    registry.init_all()?;

    let app = AppWindow::new()?;
    app.set_app_version(SharedString::from(format!("v{}", APP_VERSION)));
    app.show()?;

    // Extract Win32 HWND from Slint Window for Chromium child view & frameless dragging
    let mut win32_hwnd: Option<isize> = None;
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        if let Ok(handle) = app.window().window_handle().window_handle() {
            if let RawWindowHandle::Win32(win32) = handle.as_raw() {
                let hwnd = win32.hwnd.get();
                win32_hwnd = Some(hwnd);
                let size = app.window().size();
                let initial_url = tab_manager_arc
                    .active_tab()
                    .map(|t| t.url)
                    .unwrap_or_else(|| "kestrel://start".to_string());
                if !initial_url.starts_with("kestrel://") {
                    engine_arc.mount_browser_in_hwnd(
                        hwnd,
                        &initial_url,
                        size.width as i32,
                        size.height as i32,
                    );
                }
            }
        }
    }

    let active_profile_id = Rc::new(RefCell::new("default".to_string()));
    sync_ui_from_state(
        &app,
        &tab_manager_arc,
        &extension_host_arc,
        &bookmark_store_arc,
        &active_profile_id.borrow(),
    );

    command_bus_arc.subscribe(
        "navigation",
        Arc::new(|cmd| {
            tracing::debug!(command = ?cmd, "Dispatched browser navigation command");
            Ok(())
        }),
    );

    // Window Control Bar & Drag Callbacks
    {
        let app_weak = app.as_weak();
        app.on_minimize_window_requested(move || {
            if let Some(ui) = app_weak.upgrade() {
                ui.window().set_minimized(true);
            }
        });
    }

    {
        let app_weak = app.as_weak();
        app.on_maximize_window_requested(move || {
            if let Some(ui) = app_weak.upgrade() {
                let next = !ui.window().is_maximized();
                ui.window().set_maximized(next);
                ui.set_is_maximized(next);
            }
        });
    }

    {
        app.on_close_window_requested(move || {
            let _ = slint::quit_event_loop();
        });
    }

    {
        app.on_start_window_drag(move || {
            #[cfg(target_os = "windows")]
            if let Some(hwnd) = win32_hwnd {
                use windows_sys::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
                use windows_sys::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_NCLBUTTONDOWN};
                const HTCAPTION: usize = 2;
                unsafe {
                    ReleaseCapture();
                    SendMessageW(hwnd as _, WM_NCLBUTTONDOWN, HTCAPTION, 0);
                }
            }
            #[cfg(not(target_os = "windows"))]
            let _ = win32_hwnd;
        });
    }

    // Navigation & Omnibox Callbacks
    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eh = extension_host_arc.clone();
        let bs = bookmark_store_arc.clone();
        let cb = command_bus_arc.clone();
        let prof = active_profile_id.clone();
        app.on_navigate_requested(move |input| {
            if let Some(tab) = tm.navigate_active(input.as_str()) {
                let _ = cb.dispatch(
                    "navigation",
                    &BrowserCommand::Navigate {
                        tab_id: tab.id,
                        url: tab.url,
                    },
                );
            }
            if let Some(ui) = app_weak.upgrade() {
                sync_ui_from_state(&ui, &tm, &eh, &bs, &prof.borrow());
            }
        });
    }

    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eh = extension_host_arc.clone();
        let bs = bookmark_store_arc.clone();
        let prof = active_profile_id.clone();
        app.on_go_back_requested(move || {
            tm.go_back();
            if let Some(ui) = app_weak.upgrade() {
                sync_ui_from_state(&ui, &tm, &eh, &bs, &prof.borrow());
            }
        });
    }

    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eh = extension_host_arc.clone();
        let bs = bookmark_store_arc.clone();
        let prof = active_profile_id.clone();
        app.on_go_forward_requested(move || {
            tm.go_forward();
            if let Some(ui) = app_weak.upgrade() {
                sync_ui_from_state(&ui, &tm, &eh, &bs, &prof.borrow());
            }
        });
    }

    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eh = extension_host_arc.clone();
        let bs = bookmark_store_arc.clone();
        let prof = active_profile_id.clone();
        app.on_go_home_requested(move || {
            tm.navigate_active("kestrel://start");
            if let Some(ui) = app_weak.upgrade() {
                sync_ui_from_state(&ui, &tm, &eh, &bs, &prof.borrow());
            }
        });
    }

    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eh = extension_host_arc.clone();
        let bs = bookmark_store_arc.clone();
        let prof = active_profile_id.clone();
        app.on_new_tab_requested(move || {
            tm.open_tab("kestrel://start", Some("New Tab"));
            if let Some(ui) = app_weak.upgrade() {
                sync_ui_from_state(&ui, &tm, &eh, &bs, &prof.borrow());
            }
        });
    }

    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eh = extension_host_arc.clone();
        let bs = bookmark_store_arc.clone();
        let prof = active_profile_id.clone();
        app.on_select_tab_requested(move |tab_id| {
            tm.set_active(tab_id.as_str());
            if let Some(ui) = app_weak.upgrade() {
                sync_ui_from_state(&ui, &tm, &eh, &bs, &prof.borrow());
            }
        });
    }

    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eh = extension_host_arc.clone();
        let bs = bookmark_store_arc.clone();
        let prof = active_profile_id.clone();
        app.on_close_tab_requested(move |tab_id| {
            tm.close_tab(tab_id.as_str());
            if let Some(ui) = app_weak.upgrade() {
                sync_ui_from_state(&ui, &tm, &eh, &bs, &prof.borrow());
            }
        });
    }

    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eh = extension_host_arc.clone();
        let bs = bookmark_store_arc.clone();
        let prof = active_profile_id.clone();
        app.on_toggle_bookmark_requested(move || {
            if let Some(active) = tm.active_tab() {
                bs.toggle_bookmark(&active.url, &active.title);
            }
            if let Some(ui) = app_weak.upgrade() {
                sync_ui_from_state(&ui, &tm, &eh, &bs, &prof.borrow());
            }
        });
    }

    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eh = extension_host_arc.clone();
        let bs = bookmark_store_arc.clone();
        let prof = active_profile_id.clone();
        app.on_toggle_extension_requested(move |ext_id, enabled| {
            eh.set_enabled(ext_id.as_str(), enabled);
            if let Some(ui) = app_weak.upgrade() {
                sync_ui_from_state(&ui, &tm, &eh, &bs, &prof.borrow());
            }
        });
    }

    {
        let app_weak = app.as_weak();
        app.on_toggle_split_tabs_requested(move || {
            if let Some(ui) = app_weak.upgrade() {
                let next = !ui.get_split_tabs_enabled();
                ui.set_split_tabs_enabled(next);
            }
        });
    }

    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eh = extension_host_arc.clone();
        let bs = bookmark_store_arc.clone();
        let prof = active_profile_id.clone();
        app.on_select_profile_requested(move |profile_id| {
            *prof.borrow_mut() = profile_id.to_string();
            if let Some(ui) = app_weak.upgrade() {
                sync_ui_from_state(&ui, &tm, &eh, &bs, &prof.borrow());
                ui.set_active_panel(SharedString::from(""));
            }
        });
    }

    // Drive Chromium/CEF message loop alongside Slint event loop at ~60Hz
    let cef_pump_timer = Timer::default();
    let engine_timer = engine_arc.clone();
    cef_pump_timer.start(TimerMode::Repeated, Duration::from_millis(16), move || {
        engine_timer.pump_message_loop();
    });

    app.run()?;
    registry.shutdown_all()?;
    Ok(())
}

fn sync_ui_from_state(
    ui: &AppWindow,
    tm: &TabManagerModule,
    eh: &ExtensionHostModule,
    bs: &BookmarkStoreModule,
    active_profile_id: &str,
) {
    let active = tm.active_tab();
    let active_id = active.as_ref().map(|t| t.id.clone()).unwrap_or_default();

    let tab_items: Vec<TabItemData> = tm
        .list_tabs()
        .into_iter()
        .map(|t| TabItemData {
            id: SharedString::from(t.id.clone()),
            title: SharedString::from(t.title),
            url: SharedString::from(t.url),
            active: t.id == active_id,
            pinned: t.is_pinned,
        })
        .collect();
    ui.set_tabs(ModelRc::from(Rc::new(VecModel::from(tab_items))));

    if let Some(tab) = active {
        ui.set_current_url(SharedString::from(tab.url.clone()));
        ui.set_current_title(SharedString::from(tab.title));
        ui.set_can_go_back(tab.can_go_back);
        ui.set_can_go_forward(tab.can_go_forward);
        ui.set_is_bookmarked(bs.is_bookmarked(&tab.url));
    }

    let ext_list = eh.list_extensions();
    let active_ext_count = ext_list.iter().filter(|e| e.enabled).count() as i32;
    let ext_items: Vec<ExtensionItemData> = ext_list
        .into_iter()
        .map(|ext| ExtensionItemData {
            id: SharedString::from(ext.id),
            name: SharedString::from(ext.manifest.name),
            version: SharedString::from(ext.manifest.version),
            enabled: ext.enabled,
            manifest_version: ext.manifest.manifest_version as i32,
        })
        .collect();
    ui.set_active_extension_count(active_ext_count);
    ui.set_extensions(ModelRc::from(Rc::new(VecModel::from(ext_items))));

    let speed_dials = vec![
        SpeedDialItemData {
            id: SharedString::from("ddg"),
            title: SharedString::from("DuckDuckGo"),
            domain: SharedString::from("duckduckgo.com"),
            url: SharedString::from("https://duckduckgo.com"),
            monogram: SharedString::from("D"),
            accent: slint::Color::from_rgb_u8(222, 88, 51),
        },
        SpeedDialItemData {
            id: SharedString::from("github"),
            title: SharedString::from("GitHub"),
            domain: SharedString::from("github.com"),
            url: SharedString::from("https://github.com"),
            monogram: SharedString::from("G"),
            accent: slint::Color::from_rgb_u8(36, 41, 47),
        },
        SpeedDialItemData {
            id: SharedString::from("rust"),
            title: SharedString::from("Rust Docs"),
            domain: SharedString::from("doc.rust-lang.org"),
            url: SharedString::from("https://doc.rust-lang.org"),
            monogram: SharedString::from("R"),
            accent: slint::Color::from_rgb_u8(183, 65, 14),
        },
        SpeedDialItemData {
            id: SharedString::from("slint"),
            title: SharedString::from("Slint UI"),
            domain: SharedString::from("slint.dev"),
            url: SharedString::from("https://slint.dev"),
            monogram: SharedString::from("S"),
            accent: slint::Color::from_rgb_u8(37, 99, 235),
        },
    ];
    ui.set_speed_dials(ModelRc::from(Rc::new(VecModel::from(speed_dials))));

    let bookmark_dials: Vec<SpeedDialItemData> = bs
        .list()
        .into_iter()
        .take(4)
        .enumerate()
        .map(|(idx, bm)| {
            let monogram = bm
                .title
                .chars()
                .next()
                .unwrap_or('B')
                .to_uppercase()
                .to_string();
            SpeedDialItemData {
                id: SharedString::from(format!("bm-{}", idx)),
                title: SharedString::from(bm.title),
                domain: SharedString::from(bm.url.clone()),
                url: SharedString::from(bm.url),
                monogram: SharedString::from(monogram),
                accent: slint::Color::from_rgb_u8(22, 163, 74),
            }
        })
        .collect();
    ui.set_bookmark_dials(ModelRc::from(Rc::new(VecModel::from(bookmark_dials))));

    let profiles = vec![
        UserProfileData {
            id: SharedString::from("default"),
            name: SharedString::from("Default"),
            role: SharedString::from("Standard Profile"),
            active: active_profile_id == "default",
        },
        UserProfileData {
            id: SharedString::from("work"),
            name: SharedString::from("Work"),
            role: SharedString::from("Isolated Extension Sandbox"),
            active: active_profile_id == "work",
        },
    ];
    let active_label = profiles
        .iter()
        .find(|p| p.active)
        .map(|p| p.name.clone())
        .unwrap_or_else(|| SharedString::from("Default"));
    ui.set_active_profile_name(active_label);
    ui.set_profiles(ModelRc::from(Rc::new(VecModel::from(profiles))));
}

struct ArcModuleBridge<M: BrowserModule + 'static>(Arc<M>);

impl<M: BrowserModule + 'static> BrowserModule for ArcModuleBridge<M> {
    fn descriptor(&self) -> registry::ModuleDescriptor {
        self.0.descriptor()
    }
    fn on_init(&self, registry: &ModuleRegistry) -> Result<(), String> {
        self.0.on_init(registry)
    }
    fn on_shutdown(&self) -> Result<(), String> {
        self.0.on_shutdown()
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self.0.as_any()
    }
}
