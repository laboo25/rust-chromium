#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod modules;
mod registry;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use slint::winit_030::WinitWindowAccessor;
use slint::{ModelRc, SharedString, VecModel};

use modules::bookmark_store::BookmarkStoreModule;
use modules::browser_engine::{BrowserEngineModule, ChromiumConfig};
use modules::command_bus::{BrowserCommand, CommandBusModule};
use modules::extension_host::ExtensionHostModule;
use modules::tab_manager::TabManagerModule;
use registry::{BrowserModule, ModuleRegistry, APP_VERSION};

slint::include_modules!();

#[derive(Clone)]
struct SessionDownload {
    id: String,
    filename: String,
    size_label: String,
    status: String,
}

fn resolve_win32_hwnd(window: &slint::Window) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    if let Ok(handle) = window.window_handle().window_handle() {
        if let RawWindowHandle::Win32(win32) = handle.as_raw() {
            return Some(win32.hwnd.get());
        }
    }
    None
}

fn compute_viewport_rect(ui: &AppWindow) -> (i32, i32, i32) {
    let size = ui.window().size();
    let scale = ui.window().scale_factor().max(1.0);
    let top_offset = (94.0 * scale).round() as i32;
    let drawer_width = if ui.get_active_panel().is_empty() {
        0
    } else {
        (310.0 * scale).round() as i32
    };
    let available_width = (size.width as i32 - drawer_width).max(240);
    let primary_width = if ui.get_split_tabs_enabled() {
        (available_width / 2).max(200)
    } else {
        available_width
    };
    (top_offset, primary_width, size.height as i32)
}

fn sync_cef_viewport_for_active_tab(
    ui: &AppWindow,
    tm: &TabManagerModule,
    eng: &BrowserEngineModule,
) {
    if let Some(hwnd) = resolve_win32_hwnd(ui.window()) {
        let is_start = tm
            .active_tab()
            .map(|t| t.url.starts_with("kestrel://"))
            .unwrap_or(true);
        let (top_offset, width, height) = compute_viewport_rect(ui);
        eng.sync_viewport(hwnd, !is_start, top_offset, width, height);
    }
}

fn open_folder_in_explorer(path: &PathBuf) {
    let _ = std::fs::create_dir_all(path);
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer").arg(path).spawn();
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Handle Chromium child subprocesses before creating any Slint UI window.
    let engine = BrowserEngineModule::new(ChromiumConfig::default());
    if let Some(subprocess_exit) = engine.execute_subprocess_if_needed() {
        std::process::exit(subprocess_exit);
    }

    tracing_subscriber::fmt()
        .with_env_filter("kestrel_browser=info")
        .init();

    tracing::info!(version = APP_VERSION, "Starting Kestrel Browser (Rust + Slint + Chromium)");

    let registry = ModuleRegistry::new();

    let command_bus_arc = Arc::new(CommandBusModule::new());
    let tab_manager_arc = Arc::new(TabManagerModule::new());
    let extensions_dir = PathBuf::from("extensions");
    let extension_host_arc = Arc::new(ExtensionHostModule::new(extensions_dir.clone()));
    let bookmark_file = dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("KestrelBrowser")
        .join("bookmarks.json");
    let bookmark_store_arc = Arc::new(BookmarkStoreModule::new(bookmark_file));
    let engine_arc = Arc::new(engine);

    registry.register(ArcModuleBridge(command_bus_arc.clone()))?;
    registry.register(ArcModuleBridge(tab_manager_arc.clone()))?;
    registry.register(ArcModuleBridge(extension_host_arc.clone()))?;
    registry.register(ArcModuleBridge(bookmark_store_arc.clone()))?;

    let flags = extension_host_arc.cef_extension_flags();
    engine_arc.attach_extension_flags(flags);
    registry.register(ArcModuleBridge(engine_arc.clone()))?;

    registry.init_all()?;

    slint::BackendSelector::new()
        .backend_name("winit".into())
        .select()?;

    let app = AppWindow::new()?;
    app.set_app_version(SharedString::from(format!("v{}", APP_VERSION)));

    let active_profile_id = Rc::new(RefCell::new("default".to_string()));
    let downloads_state = Rc::new(RefCell::new(Vec::<SessionDownload>::new()));
    sync_ui_from_state(
        &app,
        &tab_manager_arc,
        &extension_host_arc,
        &bookmark_store_arc,
        &active_profile_id.borrow(),
        &downloads_state.borrow(),
    );

    command_bus_arc.subscribe(
        "navigation",
        Arc::new(|cmd| {
            tracing::debug!(command = ?cmd, "Dispatched browser navigation command");
            Ok(())
        }),
    );

    // Native winit window controls & frameless dragging
    {
        let app_weak = app.as_weak();
        app.on_minimize_window_requested(move || {
            if let Some(ui) = app_weak.upgrade() {
                ui.window().with_winit_window(|w| {
                    w.set_minimized(true);
                });
            }
        });
    }

    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eng = engine_arc.clone();
        app.on_maximize_window_requested(move || {
            if let Some(ui) = app_weak.upgrade() {
                let next = ui
                    .window()
                    .with_winit_window(|w| {
                        let target = !w.is_maximized();
                        w.set_maximized(target);
                        target
                    })
                    .unwrap_or_else(|| !ui.get_is_maximized());
                ui.set_is_maximized(next);
                sync_cef_viewport_for_active_tab(&ui, &tm, &eng);
            }
        });
    }

    {
        let app_weak = app.as_weak();
        app.on_close_window_requested(move || {
            if let Some(ui) = app_weak.upgrade() {
                let _ = ui.hide();
            }
            let _ = slint::quit_event_loop();
        });
    }

    {
        let app_weak = app.as_weak();
        app.on_start_window_drag(move || {
            if let Some(ui) = app_weak.upgrade() {
                if !ui.get_is_maximized() {
                    ui.window().with_winit_window(|w| {
                        let _ = w.drag_window();
                    });
                }
            }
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
        let dl = downloads_state.clone();
        let eng = engine_arc.clone();
        app.on_navigate_requested(move |input| {
            if let Some(tab) = tm.navigate_active(input.as_str()) {
                let _ = cb.dispatch(
                    "navigation",
                    &BrowserCommand::Navigate {
                        tab_id: tab.id.clone(),
                        url: tab.url.clone(),
                    },
                );
                if let Some(ui) = app_weak.upgrade() {
                    if !tab.url.starts_with("kestrel://") {
                        if let Some(hwnd) = resolve_win32_hwnd(ui.window()) {
                            let (top_offset, width, height) = compute_viewport_rect(&ui);
                            eng.mount_browser_in_hwnd(hwnd, &tab.url, top_offset, width, height);
                        }
                    }
                    sync_ui_from_state(&ui, &tm, &eh, &bs, &prof.borrow(), &dl.borrow());
                    sync_cef_viewport_for_active_tab(&ui, &tm, &eng);
                }
            }
        });
    }

    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eh = extension_host_arc.clone();
        let bs = bookmark_store_arc.clone();
        let cb = command_bus_arc.clone();
        let prof = active_profile_id.clone();
        let dl = downloads_state.clone();
        let eng = engine_arc.clone();
        app.on_reload_requested(move || {
            if let Some(active) = tm.active_tab() {
                let _ = cb.dispatch(
                    "navigation",
                    &BrowserCommand::Reload {
                        tab_id: active.id.clone(),
                    },
                );
                if let Some(ui) = app_weak.upgrade() {
                    if !active.url.starts_with("kestrel://") {
                        if let Some(hwnd) = resolve_win32_hwnd(ui.window()) {
                            let (top_offset, width, height) = compute_viewport_rect(&ui);
                            eng.mount_browser_in_hwnd(hwnd, &active.url, top_offset, width, height);
                        }
                    }
                    sync_ui_from_state(&ui, &tm, &eh, &bs, &prof.borrow(), &dl.borrow());
                    sync_cef_viewport_for_active_tab(&ui, &tm, &eng);
                }
            }
        });
    }

    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eh = extension_host_arc.clone();
        let bs = bookmark_store_arc.clone();
        let prof = active_profile_id.clone();
        let dl = downloads_state.clone();
        let eng = engine_arc.clone();
        app.on_start_search_requested(move |query, engine_name| {
            let trimmed = query.trim();
            if !trimmed.is_empty() {
                let target = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                    trimmed.to_string()
                } else if trimmed.contains('.') && !trimmed.contains(' ') {
                    format!("https://{}", trimmed)
                } else {
                    let encoded = trimmed.replace(' ', "+");
                    match engine_name.as_str() {
                        "google" => format!("https://www.google.com/search?q={}", encoded),
                        "github" => format!("https://github.com/search?q={}", encoded),
                        _ => format!("https://duckduckgo.com/?q={}", encoded),
                    }
                };
                if let Some(tab) = tm.navigate_active(&target) {
                    if let Some(ui) = app_weak.upgrade() {
                        if let Some(hwnd) = resolve_win32_hwnd(ui.window()) {
                            let (top_offset, width, height) = compute_viewport_rect(&ui);
                            eng.mount_browser_in_hwnd(hwnd, &tab.url, top_offset, width, height);
                        }
                    }
                }
            }
            if let Some(ui) = app_weak.upgrade() {
                sync_ui_from_state(&ui, &tm, &eh, &bs, &prof.borrow(), &dl.borrow());
                sync_cef_viewport_for_active_tab(&ui, &tm, &eng);
            }
        });
    }

    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eh = extension_host_arc.clone();
        let bs = bookmark_store_arc.clone();
        let prof = active_profile_id.clone();
        let dl = downloads_state.clone();
        let eng = engine_arc.clone();
        app.on_go_back_requested(move || {
            if let Some(tab) = tm.go_back() {
                if let Some(ui) = app_weak.upgrade() {
                    if !tab.url.starts_with("kestrel://") {
                        if let Some(hwnd) = resolve_win32_hwnd(ui.window()) {
                            let (top_offset, width, height) = compute_viewport_rect(&ui);
                            eng.mount_browser_in_hwnd(hwnd, &tab.url, top_offset, width, height);
                        }
                    }
                    sync_ui_from_state(&ui, &tm, &eh, &bs, &prof.borrow(), &dl.borrow());
                    sync_cef_viewport_for_active_tab(&ui, &tm, &eng);
                }
            }
        });
    }

    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eh = extension_host_arc.clone();
        let bs = bookmark_store_arc.clone();
        let prof = active_profile_id.clone();
        let dl = downloads_state.clone();
        let eng = engine_arc.clone();
        app.on_go_forward_requested(move || {
            if let Some(tab) = tm.go_forward() {
                if let Some(ui) = app_weak.upgrade() {
                    if !tab.url.starts_with("kestrel://") {
                        if let Some(hwnd) = resolve_win32_hwnd(ui.window()) {
                            let (top_offset, width, height) = compute_viewport_rect(&ui);
                            eng.mount_browser_in_hwnd(hwnd, &tab.url, top_offset, width, height);
                        }
                    }
                    sync_ui_from_state(&ui, &tm, &eh, &bs, &prof.borrow(), &dl.borrow());
                    sync_cef_viewport_for_active_tab(&ui, &tm, &eng);
                }
            }
        });
    }

    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eh = extension_host_arc.clone();
        let bs = bookmark_store_arc.clone();
        let prof = active_profile_id.clone();
        let dl = downloads_state.clone();
        let eng = engine_arc.clone();
        app.on_go_home_requested(move || {
            tm.navigate_active("kestrel://start");
            if let Some(ui) = app_weak.upgrade() {
                sync_ui_from_state(&ui, &tm, &eh, &bs, &prof.borrow(), &dl.borrow());
                sync_cef_viewport_for_active_tab(&ui, &tm, &eng);
            }
        });
    }

    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eh = extension_host_arc.clone();
        let bs = bookmark_store_arc.clone();
        let prof = active_profile_id.clone();
        let dl = downloads_state.clone();
        let eng = engine_arc.clone();
        app.on_new_tab_requested(move || {
            tm.open_tab("kestrel://start", Some("New Tab"));
            if let Some(ui) = app_weak.upgrade() {
                sync_ui_from_state(&ui, &tm, &eh, &bs, &prof.borrow(), &dl.borrow());
                sync_cef_viewport_for_active_tab(&ui, &tm, &eng);
            }
        });
    }

    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eh = extension_host_arc.clone();
        let bs = bookmark_store_arc.clone();
        let prof = active_profile_id.clone();
        let dl = downloads_state.clone();
        let eng = engine_arc.clone();
        app.on_select_tab_requested(move |tab_id| {
            tm.set_active(tab_id.as_str());
            if let Some(ui) = app_weak.upgrade() {
                if let Some(active) = tm.active_tab() {
                    if !active.url.starts_with("kestrel://") {
                        if let Some(hwnd) = resolve_win32_hwnd(ui.window()) {
                            let (top_offset, width, height) = compute_viewport_rect(&ui);
                            eng.mount_browser_in_hwnd(hwnd, &active.url, top_offset, width, height);
                        }
                    }
                }
                sync_ui_from_state(&ui, &tm, &eh, &bs, &prof.borrow(), &dl.borrow());
                sync_cef_viewport_for_active_tab(&ui, &tm, &eng);
            }
        });
    }

    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eh = extension_host_arc.clone();
        let bs = bookmark_store_arc.clone();
        let prof = active_profile_id.clone();
        let dl = downloads_state.clone();
        let eng = engine_arc.clone();
        app.on_close_tab_requested(move |tab_id| {
            tm.close_tab(tab_id.as_str());
            if let Some(ui) = app_weak.upgrade() {
                sync_ui_from_state(&ui, &tm, &eh, &bs, &prof.borrow(), &dl.borrow());
                sync_cef_viewport_for_active_tab(&ui, &tm, &eng);
            }
        });
    }

    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eh = extension_host_arc.clone();
        let bs = bookmark_store_arc.clone();
        let prof = active_profile_id.clone();
        let dl = downloads_state.clone();
        let eng = engine_arc.clone();
        app.on_close_active_tab_requested(move || {
            tm.close_active_tab();
            if let Some(ui) = app_weak.upgrade() {
                sync_ui_from_state(&ui, &tm, &eh, &bs, &prof.borrow(), &dl.borrow());
                sync_cef_viewport_for_active_tab(&ui, &tm, &eng);
            }
        });
    }

    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eh = extension_host_arc.clone();
        let bs = bookmark_store_arc.clone();
        let prof = active_profile_id.clone();
        let dl = downloads_state.clone();
        app.on_toggle_pin_active_tab_requested(move || {
            tm.toggle_pin_active();
            if let Some(ui) = app_weak.upgrade() {
                sync_ui_from_state(&ui, &tm, &eh, &bs, &prof.borrow(), &dl.borrow());
            }
        });
    }

    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eh = extension_host_arc.clone();
        let bs = bookmark_store_arc.clone();
        let prof = active_profile_id.clone();
        let dl = downloads_state.clone();
        app.on_toggle_bookmark_requested(move || {
            if let Some(active) = tm.active_tab() {
                bs.toggle_bookmark(&active.url, &active.title);
            }
            if let Some(ui) = app_weak.upgrade() {
                sync_ui_from_state(&ui, &tm, &eh, &bs, &prof.borrow(), &dl.borrow());
            }
        });
    }

    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eh = extension_host_arc.clone();
        let bs = bookmark_store_arc.clone();
        let prof = active_profile_id.clone();
        let dl = downloads_state.clone();
        app.on_remove_bookmark_requested(move |url| {
            bs.remove_bookmark_by_url(url.as_str());
            if let Some(ui) = app_weak.upgrade() {
                sync_ui_from_state(&ui, &tm, &eh, &bs, &prof.borrow(), &dl.borrow());
            }
        });
    }

    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eh = extension_host_arc.clone();
        let bs = bookmark_store_arc.clone();
        let prof = active_profile_id.clone();
        let dl = downloads_state.clone();
        let eng = engine_arc.clone();
        app.on_toggle_extension_requested(move |ext_id, enabled| {
            eh.set_enabled(ext_id.as_str(), enabled);
            eng.attach_extension_flags(eh.cef_extension_flags());
            if let Some(ui) = app_weak.upgrade() {
                sync_ui_from_state(&ui, &tm, &eh, &bs, &prof.borrow(), &dl.borrow());
            }
        });
    }

    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eh = extension_host_arc.clone();
        let bs = bookmark_store_arc.clone();
        let prof = active_profile_id.clone();
        let dl = downloads_state.clone();
        let eng = engine_arc.clone();
        app.on_reload_extensions_requested(move || {
            eh.scan_workspace_extensions();
            eng.attach_extension_flags(eh.cef_extension_flags());
            if let Some(ui) = app_weak.upgrade() {
                sync_ui_from_state(&ui, &tm, &eh, &bs, &prof.borrow(), &dl.borrow());
            }
        });
    }

    {
        let ext_dir = extensions_dir.clone();
        app.on_open_extensions_folder_requested(move || {
            open_folder_in_explorer(&ext_dir);
        });
    }

    {
        app.on_open_downloads_folder_requested(move || {
            let dl_dir = dirs::download_dir().unwrap_or_else(|| PathBuf::from("."));
            open_folder_in_explorer(&dl_dir);
        });
    }

    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eh = extension_host_arc.clone();
        let bs = bookmark_store_arc.clone();
        let prof = active_profile_id.clone();
        let dl = downloads_state.clone();
        app.on_clear_downloads_requested(move || {
            dl.borrow_mut().clear();
            if let Some(ui) = app_weak.upgrade() {
                sync_ui_from_state(&ui, &tm, &eh, &bs, &prof.borrow(), &dl.borrow());
            }
        });
    }

    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eng = engine_arc.clone();
        app.on_toggle_split_tabs_requested(move || {
            if let Some(ui) = app_weak.upgrade() {
                let next = !ui.get_split_tabs_enabled();
                ui.set_split_tabs_enabled(next);
                sync_cef_viewport_for_active_tab(&ui, &tm, &eng);
            }
        });
    }

    {
        let app_weak = app.as_weak();
        app.on_split_navigate_requested(move |input| {
            let normalized = modules::tab_manager::normalize_omnibox_input(input.as_str());
            if let Some(ui) = app_weak.upgrade() {
                ui.set_split_url(SharedString::from(normalized));
            }
        });
    }

    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eh = extension_host_arc.clone();
        let bs = bookmark_store_arc.clone();
        let prof = active_profile_id.clone();
        let dl = downloads_state.clone();
        let eng = engine_arc.clone();
        app.on_select_profile_requested(move |profile_id| {
            *prof.borrow_mut() = profile_id.to_string();
            if let Some(ui) = app_weak.upgrade() {
                ui.set_active_panel(SharedString::from(""));
                sync_ui_from_state(&ui, &tm, &eh, &bs, &prof.borrow(), &dl.borrow());
                sync_cef_viewport_for_active_tab(&ui, &tm, &eng);
            }
        });
    }

    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eng = engine_arc.clone();
        app.on_panel_changed(move |_| {
            if let Some(ui) = app_weak.upgrade() {
                sync_cef_viewport_for_active_tab(&ui, &tm, &eng);
            }
        });
    }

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
    downloads: &[SessionDownload],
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
        ui.set_active_tab_pinned(tab.is_pinned);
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

    let dl_items: Vec<DownloadItemData> = downloads
        .iter()
        .map(|d| DownloadItemData {
            id: SharedString::from(d.id.clone()),
            filename: SharedString::from(d.filename.clone()),
            size_label: SharedString::from(d.size_label.clone()),
            status: SharedString::from(d.status.clone()),
        })
        .collect();
    ui.set_downloads(ModelRc::from(Rc::new(VecModel::from(dl_items))));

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
