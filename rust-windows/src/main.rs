#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod modules;
mod registry;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use slint::winit_030::WinitWindowAccessor;
use slint::{ModelRc, SharedString, VecModel};

use modules::bookmark_store::BookmarkStoreModule;
use modules::browser_engine::{BrowserEngineModule, ChromiumConfig, ViewportLayout};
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

fn compute_viewport_layout_rects(ui: &AppWindow) -> ((i32, i32, i32, i32), (i32, i32, i32, i32)) {
    let size = ui.window().size();
    let scale = ui.window().scale_factor().max(1.0);
    let win_w = size.width as i32;
    let win_h = size.height as i32;
    let top_offset = (76.0 * scale).round() as i32;
    let content_h = (win_h - top_offset).max(160);

    if ui.get_split_tabs_enabled() {
        let divider_px = (2.0 * scale).round() as i32;
        let primary_w = ((win_w - divider_px) / 2).max(200);
        let split_x = primary_w + divider_px;
        let split_w = (win_w - split_x).max(200);
        let split_bar_h = (38.0 * scale).round() as i32;
        let split_y = top_offset + split_bar_h;
        let split_h = (win_h - split_y).max(160);
        (
            (0, top_offset, primary_w, content_h),
            (split_x, split_y, split_w, split_h),
        )
    } else {
        (
            (0, top_offset, win_w.max(200), content_h),
            (0, top_offset, 200, 160),
        )
    }
}

fn compute_popup_cutout(ui: &AppWindow) -> Option<(i32, i32, i32, i32)> {
    if ui.get_active_panel().is_empty() {
        return None;
    }
    let rw = ui.get_popup_rect_w();
    let rh = ui.get_popup_rect_h();
    if rw <= 1.0 || rh <= 1.0 {
        return None;
    }
    let scale = ui.window().scale_factor().max(1.0);
    let px = (ui.get_popup_rect_x() * scale).round() as i32;
    let py = (ui.get_popup_rect_y() * scale).round() as i32;
    let pw = (rw * scale).round() as i32;
    let ph = (rh * scale).round() as i32;
    Some((px, py, pw, ph))
}

fn sync_cef_viewport_for_active_tab(
    ui: &AppWindow,
    tm: &TabManagerModule,
    eng: &BrowserEngineModule,
) {
    if let Some(hwnd) = resolve_win32_hwnd(ui.window()) {
        if let Some(active) = tm.active_tab() {
            let main_visible = !active.url.starts_with("kestrel://");
            let split_url = ui.get_split_url().to_string();
            let split_visible = ui.get_split_tabs_enabled()
                && !split_url.trim().is_empty()
                && !split_url.starts_with("kestrel://");
            let (main_rect, split_rect) = compute_viewport_layout_rects(ui);
            let popup_cutout = compute_popup_cutout(ui);
            eng.sync_viewports(&ViewportLayout {
                hwnd,
                active_tab_id: active.id,
                main_visible,
                main_rect,
                split_visible,
                split_rect,
                popup_cutout,
            });
        }
    }
}

fn navigate_tab_and_sync(
    ui: &AppWindow,
    tab_id: &str,
    url: &str,
    force_remount: bool,
    tm: &TabManagerModule,
    eh: &ExtensionHostModule,
    bs: &BookmarkStoreModule,
    eng: &BrowserEngineModule,
    active_profile_id: &str,
    downloads: &[SessionDownload],
) {
    if !url.starts_with("kestrel://") && !force_remount && eng.has_tab_browser(tab_id) {
        let (cef_back, cef_fwd) = eng.browser_nav_caps(tab_id);
        tm.sync_nav_caps(tab_id, cef_back, cef_fwd);
    }
    sync_ui_from_state(ui, tm, eh, bs, eng, active_profile_id, downloads);
    if !url.starts_with("kestrel://") && (force_remount || !eng.has_tab_browser(tab_id)) {
        if let Some(hwnd) = resolve_win32_hwnd(ui.window()) {
            let ((mx, my, mw, mh), _) = compute_viewport_layout_rects(ui);
            eng.mount_tab_in_hwnd(tab_id, hwnd, url, mx, my, mw, mh);
        }
    }
    sync_cef_viewport_for_active_tab(ui, tm, eng);
}

fn open_folder_in_explorer(path: &PathBuf) {
    let _ = std::fs::create_dir_all(path);
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer").arg(path).spawn();
    }
}

fn install_panic_logger() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(base) = dirs::data_local_dir() {
            let log_dir = base.join("KestrelBrowser");
            let _ = std::fs::create_dir_all(&log_dir);
            let msg = format!("Kestrel Panic ({}): {}\n", APP_VERSION, info);
            let _ = std::fs::write(log_dir.join("kestrel-panic.log"), msg);
        }
        default_hook(info);
    }));
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Handle Chromium child subprocesses before creating any Slint UI window.
    let engine = BrowserEngineModule::new(ChromiumConfig::default());
    if let Some(subprocess_exit) = engine.execute_subprocess_if_needed() {
        std::process::exit(subprocess_exit);
    }

    install_panic_logger();

    tracing_subscriber::fmt()
        .with_env_filter("kestrel_browser=info")
        .init();

    tracing::info!(version = APP_VERSION, "Starting Kestrel Browser (Rust + Slint + Chromium)");

    let registry = ModuleRegistry::new();

    let command_bus_arc = Arc::new(CommandBusModule::new());
    let tab_manager_arc = Arc::new(TabManagerModule::new());
    let extensions_dir = {
        let exe_ext = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("extensions")));
        let cwd_ext = PathBuf::from("extensions");
        match exe_ext {
            Some(ref p) if p.exists() => p.clone(),
            _ if cwd_ext.exists() => cwd_ext,
            Some(p) => p,
            None => cwd_ext,
        }
    };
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

    // Pre-initialize Chromium/CEF on the main thread before showing the window so
    // clicking Quick Links or entering URLs never stalls the UI loop with cold DLL loading.
    let _ = engine_arc.launch_cef();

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
        &engine_arc,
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
    let allow_window_close = Rc::new(Cell::new(false));
    let suppress_window_close_until: Rc<RefCell<Option<Instant>>> = Rc::new(RefCell::new(None));

    {
        let allow_close = allow_window_close.clone();
        let suppress_until = suppress_window_close_until.clone();
        app.window().on_close_requested(move || {
            if allow_close.get() {
                return slint::CloseRequestResponse::HideWindow;
            }
            if let Some(deadline) = *suppress_until.borrow() {
                if Instant::now() < deadline {
                    return slint::CloseRequestResponse::KeepWindowShown;
                }
            }
            slint::CloseRequestResponse::HideWindow
        });
    }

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
        let allow_close = allow_window_close.clone();
        app.on_close_window_requested(move || {
            allow_close.set(true);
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
            let prev_was_start = tm
                .active_tab()
                .map(|t| t.url == "kestrel://start")
                .unwrap_or(false);
            if let Some(tab) = tm.navigate_active(input.as_str()) {
                let _ = cb.dispatch(
                    "navigation",
                    &BrowserCommand::Navigate {
                        tab_id: tab.id.clone(),
                        url: tab.url.clone(),
                    },
                );
                if let Some(ui) = app_weak.upgrade() {
                    if !tab.url.starts_with("kestrel://") && prev_was_start && eng.has_tab_browser(&tab.id) {
                        // Leaving Home to open a brand-new URL: reset Chromium's internal stack so Prev steps back to Home first.
                        eng.close_tab_browser(&tab.id);
                    }
                    navigate_tab_and_sync(
                        &ui,
                        &tab.id,
                        &tab.url,
                        true,
                        &tm,
                        &eh,
                        &bs,
                        &eng,
                        &prof.borrow(),
                        &dl.borrow(),
                    );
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
                    if !active.url.starts_with("kestrel://") && eng.reload_tab(&active.id) {
                        sync_cef_viewport_for_active_tab(&ui, &tm, &eng);
                        return;
                    }
                    navigate_tab_and_sync(
                        &ui,
                        &active.id,
                        &active.url,
                        true,
                        &tm,
                        &eh,
                        &bs,
                        &eng,
                        &prof.borrow(),
                        &dl.borrow(),
                    );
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
        app.on_reload_tab_requested(move |tab_id| {
            if let Some(target) = tm.get_tab(tab_id.as_str()) {
                let _ = cb.dispatch(
                    "navigation",
                    &BrowserCommand::Reload {
                        tab_id: target.id.clone(),
                    },
                );
                if let Some(ui) = app_weak.upgrade() {
                    if !target.url.starts_with("kestrel://") && eng.reload_tab(&target.id) {
                        sync_cef_viewport_for_active_tab(&ui, &tm, &eng);
                        return;
                    }
                    if tm.active_tab().map(|a| a.id == target.id).unwrap_or(false) {
                        navigate_tab_and_sync(
                            &ui,
                            &target.id,
                            &target.url,
                            true,
                            &tm,
                            &eh,
                            &bs,
                            &eng,
                            &prof.borrow(),
                            &dl.borrow(),
                        );
                    }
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
                } else if trimmed.starts_with("localhost:") || trimmed == "localhost" {
                    format!("http://{}", trimmed)
                } else if trimmed.contains('.') && !trimmed.contains(' ') {
                    format!("https://{}", trimmed)
                } else {
                    let encoded = modules::tab_manager::encode_query_component(trimmed);
                    match engine_name.as_str() {
                        "google" => format!("https://www.google.com/search?q={}", encoded),
                        "github" => format!("https://github.com/search?q={}", encoded),
                        _ => format!("https://duckduckgo.com/?q={}", encoded),
                    }
                };
                let prev_was_start = tm
                    .active_tab()
                    .map(|t| t.url == "kestrel://start")
                    .unwrap_or(false);
                if let Some(tab) = tm.navigate_active(&target) {
                    if !tab.url.starts_with("kestrel://") && prev_was_start && eng.has_tab_browser(&tab.id) {
                        eng.close_tab_browser(&tab.id);
                    }
                    if let Some(ui) = app_weak.upgrade() {
                        navigate_tab_and_sync(
                            &ui,
                            &tab.id,
                            &tab.url,
                            true,
                            &tm,
                            &eh,
                            &bs,
                            &eng,
                            &prof.borrow(),
                            &dl.borrow(),
                        );
                        return;
                    }
                }
            }
            if let Some(ui) = app_weak.upgrade() {
                sync_ui_from_state(&ui, &tm, &eh, &bs, &eng, &prof.borrow(), &dl.borrow());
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
            if let Some(active) = tm.active_tab() {
                if !active.url.starts_with("kestrel://") && eng.go_back_in_browser(&active.id) {
                    if let Some(ui) = app_weak.upgrade() {
                        sync_cef_viewport_for_active_tab(&ui, &tm, &eng);
                    }
                    return;
                }
            }
            if let Some(tab) = tm.go_back() {
                if let Some(ui) = app_weak.upgrade() {
                    // Preserve any live dormant CefBrowser so Home <-> Prev toggles instantaneously with history intact.
                    navigate_tab_and_sync(
                        &ui,
                        &tab.id,
                        &tab.url,
                        false,
                        &tm,
                        &eh,
                        &bs,
                        &eng,
                        &prof.borrow(),
                        &dl.borrow(),
                    );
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
            if let Some(active) = tm.active_tab() {
                if !active.url.starts_with("kestrel://") && eng.go_forward_in_browser(&active.id) {
                    if let Some(ui) = app_weak.upgrade() {
                        sync_cef_viewport_for_active_tab(&ui, &tm, &eng);
                    }
                    return;
                }
            }
            if let Some(tab) = tm.go_forward() {
                if let Some(ui) = app_weak.upgrade() {
                    navigate_tab_and_sync(
                        &ui,
                        &tab.id,
                        &tab.url,
                        false,
                        &tm,
                        &eh,
                        &bs,
                        &eng,
                        &prof.borrow(),
                        &dl.borrow(),
                    );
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
            // Switch active tab to empty Start Page while keeping the live Chromium browser hidden so Prev restores it.
            let _ = tm.navigate_active("kestrel://start");
            if let Some(ui) = app_weak.upgrade() {
                sync_ui_from_state(&ui, &tm, &eh, &bs, &eng, &prof.borrow(), &dl.borrow());
                sync_cef_viewport_for_active_tab(&ui, &tm, &eng);
                ui.invoke_focus_address_bar();
            }
        });
    }

    // Tab Lifecycle Callbacks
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
                sync_ui_from_state(&ui, &tm, &eh, &bs, &eng, &prof.borrow(), &dl.borrow());
                sync_cef_viewport_for_active_tab(&ui, &tm, &eng);
                ui.invoke_focus_address_bar();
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
        app.on_duplicate_tab_requested(move || {
            if let Some(tab) = tm.duplicate_active_tab() {
                if let Some(ui) = app_weak.upgrade() {
                    navigate_tab_and_sync(
                        &ui,
                        &tab.id,
                        &tab.url,
                        true,
                        &tm,
                        &eh,
                        &bs,
                        &eng,
                        &prof.borrow(),
                        &dl.borrow(),
                    );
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
        app.on_duplicate_specific_tab_requested(move |tab_id| {
            if let Some(tab) = tm.duplicate_tab(tab_id.as_str()) {
                if let Some(ui) = app_weak.upgrade() {
                    navigate_tab_and_sync(
                        &ui,
                        &tab.id,
                        &tab.url,
                        true,
                        &tm,
                        &eh,
                        &bs,
                        &eng,
                        &prof.borrow(),
                        &dl.borrow(),
                    );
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
        app.on_select_tab_requested(move |tab_id| {
            tm.set_active(tab_id.as_str());
            if let Some(ui) = app_weak.upgrade() {
                if let Some(active) = tm.active_tab() {
                    navigate_tab_and_sync(
                        &ui,
                        &active.id,
                        &active.url,
                        false,
                        &tm,
                        &eh,
                        &bs,
                        &eng,
                        &prof.borrow(),
                        &dl.borrow(),
                    );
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
        app.on_cycle_next_tab_requested(move || {
            if let Some(tab) = tm.cycle_next_tab() {
                if let Some(ui) = app_weak.upgrade() {
                    navigate_tab_and_sync(
                        &ui,
                        &tab.id,
                        &tab.url,
                        false,
                        &tm,
                        &eh,
                        &bs,
                        &eng,
                        &prof.borrow(),
                        &dl.borrow(),
                    );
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
        let suppress_until = suppress_window_close_until.clone();
        app.on_close_tab_requested(move |tab_id| {
            *suppress_until.borrow_mut() = Some(Instant::now() + Duration::from_millis(600));
            if tm.close_tab(tab_id.as_str()) {
                eng.close_tab_browser(tab_id.as_str());
            }
            if let Some(ui) = app_weak.upgrade() {
                if let Some(active) = tm.active_tab() {
                    navigate_tab_and_sync(
                        &ui,
                        &active.id,
                        &active.url,
                        false,
                        &tm,
                        &eh,
                        &bs,
                        &eng,
                        &prof.borrow(),
                        &dl.borrow(),
                    );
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
        let suppress_until = suppress_window_close_until.clone();
        app.on_close_active_tab_requested(move || {
            *suppress_until.borrow_mut() = Some(Instant::now() + Duration::from_millis(600));
            if let Some(closed_id) = tm.close_active_tab() {
                eng.close_tab_browser(&closed_id);
            }
            if let Some(ui) = app_weak.upgrade() {
                if let Some(active) = tm.active_tab() {
                    navigate_tab_and_sync(
                        &ui,
                        &active.id,
                        &active.url,
                        false,
                        &tm,
                        &eh,
                        &bs,
                        &eng,
                        &prof.borrow(),
                        &dl.borrow(),
                    );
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
        let suppress_until = suppress_window_close_until.clone();
        app.on_close_other_tabs_requested(move || {
            *suppress_until.borrow_mut() = Some(Instant::now() + Duration::from_millis(600));
            for closed_id in tm.close_other_tabs() {
                eng.close_tab_browser(&closed_id);
            }
            if let Some(ui) = app_weak.upgrade() {
                sync_ui_from_state(&ui, &tm, &eh, &bs, &eng, &prof.borrow(), &dl.borrow());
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
        let suppress_until = suppress_window_close_until.clone();
        app.on_close_other_tabs_except_requested(move |keep_id| {
            *suppress_until.borrow_mut() = Some(Instant::now() + Duration::from_millis(600));
            for closed_id in tm.close_other_tabs_except(keep_id.as_str()) {
                eng.close_tab_browser(&closed_id);
            }
            if let Some(ui) = app_weak.upgrade() {
                if let Some(active) = tm.active_tab() {
                    navigate_tab_and_sync(
                        &ui,
                        &active.id,
                        &active.url,
                        false,
                        &tm,
                        &eh,
                        &bs,
                        &eng,
                        &prof.borrow(),
                        &dl.borrow(),
                    );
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
        app.on_toggle_pin_tab_requested(move |tab_id| {
            tm.toggle_pin_tab(tab_id.as_str());
            if let Some(ui) = app_weak.upgrade() {
                sync_ui_from_state(&ui, &tm, &eh, &bs, &eng, &prof.borrow(), &dl.borrow());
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
        app.on_toggle_pin_active_tab_requested(move || {
            tm.toggle_pin_active();
            if let Some(ui) = app_weak.upgrade() {
                sync_ui_from_state(&ui, &tm, &eh, &bs, &eng, &prof.borrow(), &dl.borrow());
            }
        });
    }

    // Bookmarks, Extensions, Downloads, Split Tabs, Profiles
    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eh = extension_host_arc.clone();
        let bs = bookmark_store_arc.clone();
        let prof = active_profile_id.clone();
        let dl = downloads_state.clone();
        let eng = engine_arc.clone();
        app.on_toggle_bookmark_requested(move || {
            if let Some(active) = tm.active_tab() {
                if !active.url.starts_with("kestrel://") {
                    bs.toggle_bookmark(&active.url, &active.title);
                }
            }
            if let Some(ui) = app_weak.upgrade() {
                sync_ui_from_state(&ui, &tm, &eh, &bs, &eng, &prof.borrow(), &dl.borrow());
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
        app.on_remove_bookmark_requested(move |url| {
            bs.remove_bookmark_by_url(url.as_str());
            if let Some(ui) = app_weak.upgrade() {
                sync_ui_from_state(&ui, &tm, &eh, &bs, &eng, &prof.borrow(), &dl.borrow());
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
                sync_ui_from_state(&ui, &tm, &eh, &bs, &eng, &prof.borrow(), &dl.borrow());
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
                sync_ui_from_state(&ui, &tm, &eh, &bs, &eng, &prof.borrow(), &dl.borrow());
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
        let eng = engine_arc.clone();
        app.on_clear_downloads_requested(move || {
            dl.borrow_mut().clear();
            if let Some(ui) = app_weak.upgrade() {
                sync_ui_from_state(&ui, &tm, &eh, &bs, &eng, &prof.borrow(), &dl.borrow());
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
                if next {
                    let cur_split = ui.get_split_url().to_string();
                    if !cur_split.trim().is_empty() && !cur_split.starts_with("kestrel://") {
                        if let Some(hwnd) = resolve_win32_hwnd(ui.window()) {
                            let (_, (sx, sy, sw, sh)) = compute_viewport_layout_rects(&ui);
                            eng.mount_tab_in_hwnd("__split_pane__", hwnd, &cur_split, sx, sy, sw, sh);
                        }
                    }
                } else {
                    eng.close_tab_browser("__split_pane__");
                }
                sync_cef_viewport_for_active_tab(&ui, &tm, &eng);
            }
        });
    }

    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eng = engine_arc.clone();
        app.on_split_navigate_requested(move |input| {
            let normalized = modules::tab_manager::normalize_omnibox_input(input.as_str());
            if let Some(ui) = app_weak.upgrade() {
                if normalized == "kestrel://start" {
                    eng.close_tab_browser("__split_pane__");
                    ui.set_split_url(SharedString::from(""));
                } else {
                    ui.set_split_url(SharedString::from(normalized.as_str()));
                    if ui.get_split_tabs_enabled() {
                        if let Some(hwnd) = resolve_win32_hwnd(ui.window()) {
                            let (_, (sx, sy, sw, sh)) = compute_viewport_layout_rects(&ui);
                            eng.mount_tab_in_hwnd(
                                "__split_pane__",
                                hwnd,
                                &normalized,
                                sx,
                                sy,
                                sw,
                                sh,
                            );
                        }
                    }
                }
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
        app.on_open_split_in_main_requested(move || {
            if let Some(ui) = app_weak.upgrade() {
                let raw = ui.get_split_url().to_string();
                let target = if raw.trim().is_empty() {
                    "kestrel://start".to_string()
                } else {
                    raw
                };
                let prev_was_start = tm
                    .active_tab()
                    .map(|t| t.url == "kestrel://start")
                    .unwrap_or(false);
                if let Some(tab) = tm.navigate_active(&target) {
                    if !tab.url.starts_with("kestrel://") && prev_was_start && eng.has_tab_browser(&tab.id) {
                        eng.close_tab_browser(&tab.id);
                    }
                    navigate_tab_and_sync(
                        &ui,
                        &tab.id,
                        &tab.url,
                        true,
                        &tm,
                        &eh,
                        &bs,
                        &eng,
                        &prof.borrow(),
                        &dl.borrow(),
                    );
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
        app.on_select_profile_requested(move |profile_id| {
            *prof.borrow_mut() = profile_id.to_string();
            if let Some(ui) = app_weak.upgrade() {
                ui.set_active_panel(SharedString::from(""));
                sync_ui_from_state(&ui, &tm, &eh, &bs, &eng, &prof.borrow(), &dl.borrow());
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

    // Periodic timer to pull Chromium title/URL/popup updates and sync child HWND viewport on resize.
    let sync_timer = slint::Timer::default();
    {
        let app_weak = app.as_weak();
        let tm = tab_manager_arc.clone();
        let eh = extension_host_arc.clone();
        let bs = bookmark_store_arc.clone();
        let prof = active_profile_id.clone();
        let dl = downloads_state.clone();
        let eng = engine_arc.clone();
        let last_size = Rc::new(RefCell::new((0u32, 0u32)));
        let last_popup = Rc::new(RefCell::new((String::new(), 0i32, 0i32, 0i32, 0i32)));

        sync_timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(80),
            move || {
                let Some(ui) = app_weak.upgrade() else {
                    return;
                };
                let (updates, popups) = eng.drain_tab_updates();
                let mut ui_dirty = false;

                for upd in updates {
                    if upd.tab_id == "__split_pane__" {
                        continue;
                    }
                    if tm.update_tab_metadata(
                        &upd.tab_id,
                        upd.title,
                        upd.url,
                        upd.can_go_back,
                        upd.can_go_forward,
                    ) {
                        ui_dirty = true;
                    }
                }

                for popup_url in popups {
                    let tab = tm.open_tab(&popup_url, None);
                    if let Some(hwnd) = resolve_win32_hwnd(ui.window()) {
                        let ((mx, my, mw, mh), _) = compute_viewport_layout_rects(&ui);
                        eng.mount_tab_in_hwnd(&tab.id, hwnd, &tab.url, mx, my, mw, mh);
                    }
                    ui_dirty = true;
                }

                if let Some(actual_max) = ui.window().with_winit_window(|w| w.is_maximized()) {
                    if ui.get_is_maximized() != actual_max {
                        ui.set_is_maximized(actual_max);
                    }
                }

                let cur_size = ui.window().size();
                let size_changed = {
                    let mut prev = last_size.borrow_mut();
                    if *prev != (cur_size.width, cur_size.height) {
                        *prev = (cur_size.width, cur_size.height);
                        true
                    } else {
                        false
                    }
                };

                let cur_popup_tuple = {
                    let panel = ui.get_active_panel().to_string();
                    let (px, py, pw, ph) = compute_popup_cutout(&ui).unwrap_or((0, 0, 0, 0));
                    (panel, px, py, pw, ph)
                };
                let popup_changed = {
                    let mut prev = last_popup.borrow_mut();
                    if *prev != cur_popup_tuple {
                        *prev = cur_popup_tuple;
                        true
                    } else {
                        false
                    }
                };

                if ui_dirty {
                    sync_ui_from_state(&ui, &tm, &eh, &bs, &eng, &prof.borrow(), &dl.borrow());
                }
                if ui_dirty || size_changed || popup_changed || eng.has_pending_browsers() {
                    sync_cef_viewport_for_active_tab(&ui, &tm, &eng);
                }
            },
        );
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
    eng: &BrowserEngineModule,
    active_profile_id: &str,
    downloads: &[SessionDownload],
) {
    let active = tm.active_tab();
    let active_id = active.as_ref().map(|t| t.id.clone()).unwrap_or_default();

    let tab_items: Vec<TabItemData> = tm
        .list_tabs()
        .into_iter()
        .map(|t| {
            let monogram = t
                .title
                .chars()
                .find(|c| c.is_alphanumeric())
                .unwrap_or('K')
                .to_uppercase()
                .to_string();
            TabItemData {
                id: SharedString::from(t.id.clone()),
                title: SharedString::from(t.title),
                monogram: SharedString::from(monogram),
                url: SharedString::from(t.url),
                active: t.id == active_id,
                pinned: t.is_pinned,
            }
        })
        .collect();
    ui.set_tabs(ModelRc::from(Rc::new(VecModel::from(tab_items))));

    if let Some(tab) = active {
        let is_start = tab.url == "kestrel://start" || tab.url.is_empty();
        ui.set_active_page_url(SharedString::from(tab.url.clone()));
        ui.set_url_input(if is_start {
            SharedString::from("")
        } else {
            SharedString::from(tab.url.clone())
        });
        ui.set_current_title(SharedString::from(tab.title));
        ui.set_can_go_back(tab.can_go_back);
        ui.set_can_go_forward(tab.can_go_forward);
        ui.set_is_bookmarked(bs.is_bookmarked(&tab.url));
        ui.set_active_tab_pinned(tab.is_pinned);
    }
    ui.set_cef_runtime_ready(eng.is_cef_ready());
    ui.set_cef_error_message(SharedString::from(eng.last_error().unwrap_or_default()));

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
