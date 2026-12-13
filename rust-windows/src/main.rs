#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod modules;
mod registry;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use slint::winit_030::WinitWindowAccessor;
use slint::{ModelRc, SharedString, VecModel};

use modules::bookmark_store::BookmarkStoreModule;
use modules::browser_engine::{BrowserEngineModule, ChromiumConfig, ViewportLayout};
use modules::command_bus::{BrowserCommand, CommandBusModule};
use modules::extension_host::ExtensionHostModule;
use modules::favicon_cache::FaviconCacheModule;
use modules::history_store::HistoryStoreModule;
use modules::settings_store::SettingsStoreModule;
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

#[derive(Clone)]
struct AppCtx {
    app_weak: slint::Weak<AppWindow>,
    app_data_dir: PathBuf,
    tm: Arc<TabManagerModule>,
    eh: Arc<ExtensionHostModule>,
    bs: Arc<BookmarkStoreModule>,
    hs: Arc<HistoryStoreModule>,
    ss: Arc<SettingsStoreModule>,
    fc: Arc<FaviconCacheModule>,
    cb: Arc<CommandBusModule>,
    eng: Arc<BrowserEngineModule>,
    active_profile_id: Rc<RefCell<String>>,
    downloads_state: Rc<RefCell<Vec<SessionDownload>>>,
    last_synced_url_tab: Rc<RefCell<String>>,
    cached_bg_image: Rc<RefCell<(String, Option<slint::Image>)>>,
    pending_store_installs: Arc<Mutex<Vec<Result<modules::extension_host::LoadedExtension, String>>>>,
    suppress_window_close_until: Rc<RefCell<Option<Instant>>>,
}

impl AppCtx {
    fn ui(&self) -> Option<AppWindow> {
        self.app_weak.upgrade()
    }

    fn sync(&self, ui: &AppWindow, force_url_sync: bool) {
        sync_ui_from_state(
            ui,
            &self.tm,
            &self.eh,
            &self.bs,
            &self.hs,
            &self.ss,
            &self.eng,
            &self.fc,
            &self.active_profile_id.borrow(),
            &self.downloads_state.borrow(),
            &self.last_synced_url_tab,
            &self.cached_bg_image,
            force_url_sync,
        );
    }

    fn nav_and_sync(&self, ui: &AppWindow, tab_id: &str, url: &str, force_remount: bool) {
        if !url.starts_with("kestrel://") && !url.starts_with("about:") {
            let title = self
                .tm
                .get_tab(tab_id)
                .map(|t| t.title)
                .unwrap_or_else(|| url.to_string());
            self.hs.record_visit(url, &title);
        }
        navigate_tab_and_sync(
            ui,
            tab_id,
            url,
            force_remount,
            &self.tm,
            &self.eh,
            &self.bs,
            &self.hs,
            &self.ss,
            &self.eng,
            &self.fc,
            &self.active_profile_id.borrow(),
            &self.downloads_state.borrow(),
            &self.last_synced_url_tab,
            &self.cached_bg_image,
        );
    }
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

#[allow(clippy::too_many_arguments)]
fn navigate_tab_and_sync(
    ui: &AppWindow,
    tab_id: &str,
    url: &str,
    force_remount: bool,
    tm: &TabManagerModule,
    eh: &ExtensionHostModule,
    bs: &BookmarkStoreModule,
    hs: &HistoryStoreModule,
    ss: &SettingsStoreModule,
    eng: &BrowserEngineModule,
    fc: &FaviconCacheModule,
    active_profile_id: &str,
    downloads: &[SessionDownload],
    last_synced_url_tab: &Rc<RefCell<String>>,
    cached_bg_image: &Rc<RefCell<(String, Option<slint::Image>)>>,
) {
    if ui.get_active_panel() == "omnibox" {
        ui.set_active_panel(SharedString::from(""));
    }
    if !url.starts_with("kestrel://") && !force_remount && eng.has_tab_browser(tab_id) {
        let (cef_back, cef_fwd) = eng.browser_nav_caps(tab_id);
        tm.sync_nav_caps(tab_id, cef_back, cef_fwd);
    }
    sync_ui_from_state(
        ui,
        tm,
        eh,
        bs,
        hs,
        ss,
        eng,
        fc,
        active_profile_id,
        downloads,
        last_synced_url_tab,
        cached_bg_image,
        true,
    );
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

fn copy_string_to_clipboard(text: &str) {
    if text.is_empty() {
        return;
    }
    if let Ok(mut clipboard) = arboard::Clipboard::new() {
        let _ = clipboard.set_text(text.to_string());
    }
}

fn read_clipboard_text() -> String {
    arboard::Clipboard::new()
        .and_then(|mut c| c.get_text())
        .unwrap_or_default()
}

fn extract_display_domain(url: &str) -> String {
    let stripped = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .or_else(|| url.strip_prefix("kestrel://"))
        .unwrap_or(url);
    let host = stripped.split('/').next().unwrap_or(stripped);
    let clean = host.strip_prefix("www.").unwrap_or(host);
    if clean.is_empty() {
        url.to_string()
    } else {
        clean.to_string()
    }
}

fn load_wallpaper_image_cached(
    path: &str,
    cache: &Rc<RefCell<(String, Option<slint::Image>)>>,
) -> Option<slint::Image> {
    let clean = path.trim();
    if clean.is_empty() {
        let mut slot = cache.borrow_mut();
        if !slot.0.is_empty() {
            *slot = (String::new(), None);
        }
        return None;
    }
    {
        let slot = cache.borrow();
        if slot.0 == clean {
            return slot.1.clone();
        }
    }
    let decoded = std::fs::read(clean)
        .ok()
        .and_then(|bytes| image::load_from_memory(&bytes).ok())
        .and_then(|img| {
            let resized = if img.width() > 1920 || img.height() > 1080 {
                img.resize(1920, 1080, image::imageops::FilterType::Triangle)
            } else {
                img
            };
            let rgba = resized.into_rgba8();
            let width = rgba.width();
            let height = rgba.height();
            if width == 0 || height == 0 {
                None
            } else {
                let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
                    rgba.as_raw(),
                    width,
                    height,
                );
                Some(slint::Image::from_rgba8(buf))
            }
        });
    *cache.borrow_mut() = (clean.to_string(), decoded.clone());
    decoded
}

fn format_relative_time(unix_secs: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(unix_secs);
    let diff = now.saturating_sub(unix_secs);
    if diff < 60 {
        "Just now".to_string()
    } else if diff < 3600 {
        format!("{}m ago", diff / 60)
    } else if diff < 86400 {
        format!("{}h ago", diff / 3600)
    } else {
        format!("{}d ago", diff / 86400)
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

    tracing::info!(
        version = APP_VERSION,
        "Starting Kestrel Browser (Rust + Slint + Chromium)"
    );

    let registry = ModuleRegistry::new();
    let app_data_dir = dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("KestrelBrowser");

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
    let bookmark_store_arc = Arc::new(BookmarkStoreModule::new(
        app_data_dir.join("bookmarks.json"),
    ));
    let history_store_arc = Arc::new(HistoryStoreModule::new(app_data_dir.join("history.json")));
    let settings_store_arc = Arc::new(SettingsStoreModule::new(
        app_data_dir.join("settings.json"),
    ));
    let favicon_cache_arc = Arc::new(FaviconCacheModule::new());
    let engine_arc = Arc::new(engine);

    registry.register(ArcModuleBridge(command_bus_arc.clone()))?;
    registry.register(ArcModuleBridge(tab_manager_arc.clone()))?;
    registry.register(ArcModuleBridge(extension_host_arc.clone()))?;
    registry.register(ArcModuleBridge(bookmark_store_arc.clone()))?;
    registry.register(ArcModuleBridge(history_store_arc.clone()))?;
    registry.register(ArcModuleBridge(settings_store_arc.clone()))?;
    registry.register(ArcModuleBridge(favicon_cache_arc.clone()))?;
    registry.register(ArcModuleBridge(engine_arc.clone()))?;

    registry.init_all()?;

    let initial_settings = settings_store_arc.get();
    for disabled_id in &initial_settings.disabled_extensions {
        extension_host_arc.set_enabled(disabled_id, false);
    }
    tab_manager_arc.set_default_search_engine(&initial_settings.default_search_engine);
    engine_arc.attach_extension_flags(extension_host_arc.cef_extension_flags());

    // Pre-initialize Chromium/CEF on the main thread before showing the window so
    // clicking Quick Links or entering URLs never stalls the UI loop with cold DLL loading.
    let _ = engine_arc.launch_cef();

    slint::BackendSelector::new()
        .backend_name("winit".into())
        .select()?;

    let app = AppWindow::new()?;
    app.set_app_version(SharedString::from(format!("v{}", APP_VERSION)));
    app.global::<Theme>()
        .set_dark_mode(initial_settings.dark_mode);

    let ctx = AppCtx {
        app_weak: app.as_weak(),
        app_data_dir,
        tm: tab_manager_arc,
        eh: extension_host_arc,
        bs: bookmark_store_arc,
        hs: history_store_arc,
        ss: settings_store_arc,
        fc: favicon_cache_arc,
        cb: command_bus_arc.clone(),
        eng: engine_arc,
        active_profile_id: Rc::new(RefCell::new("default".to_string())),
        downloads_state: Rc::new(RefCell::new(Vec::<SessionDownload>::new())),
        last_synced_url_tab: Rc::new(RefCell::new(String::new())),
        cached_bg_image: Rc::new(RefCell::new((String::new(), None))),
        pending_store_installs: Arc::new(Mutex::new(Vec::new())),
        suppress_window_close_until: Rc::new(RefCell::new(None)),
    };

    ctx.sync(&app, true);

    command_bus_arc.subscribe(
        "navigation",
        Arc::new(|cmd| {
            tracing::debug!(command = ?cmd, "Dispatched browser navigation command");
            Ok(())
        }),
    );

    // ========================================================================
    // Native winit window controls & frameless dragging
    // ========================================================================
    let allow_window_close = Rc::new(Cell::new(false));
    {
        let allow_close = allow_window_close.clone();
        let suppress_until = ctx.suppress_window_close_until.clone();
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
        let c = ctx.clone();
        app.on_minimize_window_requested(move || {
            if let Some(ui) = c.ui() {
                ui.window().with_winit_window(|w| w.set_minimized(true));
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_maximize_window_requested(move || {
            if let Some(ui) = c.ui() {
                let next = ui
                    .window()
                    .with_winit_window(|w| {
                        let target = !w.is_maximized();
                        w.set_maximized(target);
                        target
                    })
                    .unwrap_or_else(|| !ui.get_is_maximized());
                ui.set_is_maximized(next);
                sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
            }
        });
    }

    {
        let c = ctx.clone();
        let allow_close = allow_window_close.clone();
        app.on_close_window_requested(move || {
            allow_close.set(true);
            if let Some(ui) = c.ui() {
                let _ = ui.hide();
            }
            let _ = slint::quit_event_loop();
        });
    }

    {
        let c = ctx.clone();
        app.on_start_window_drag(move || {
            if let Some(ui) = c.ui() {
                if !ui.get_is_maximized() {
                    ui.window().with_winit_window(|w| {
                        let _ = w.drag_window();
                    });
                }
            }
        });
    }

    // ========================================================================
    // Navigation & Omnibox Callbacks
    // ========================================================================
    {
        let c = ctx.clone();
        app.on_navigate_requested(move |input| {
            let prev_was_internal = c
                .tm
                .active_tab()
                .map(|t| t.url.starts_with("kestrel://"))
                .unwrap_or(false);
            if let Some(tab) = c.tm.navigate_active(input.as_str()) {
                let _ = c.cb.dispatch(
                    "navigation",
                    &BrowserCommand::Navigate {
                        tab_id: tab.id.clone(),
                        url: tab.url.clone(),
                    },
                );
                if let Some(ui) = c.ui() {
                    if !tab.url.starts_with("kestrel://")
                        && prev_was_internal
                        && c.eng.has_tab_browser(&tab.id)
                    {
                        c.eng.close_tab_browser(&tab.id);
                    }
                    c.nav_and_sync(&ui, &tab.id, &tab.url, true);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_open_url_new_tab_requested(move |url| {
            let tab = c.tm.open_tab(url.as_str(), None);
            if let Some(ui) = c.ui() {
                c.nav_and_sync(&ui, &tab.id, &tab.url, true);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_omnibox_query_edited(move |query| {
            let Some(ui) = c.ui() else {
                return;
            };
            let trimmed = query.trim();
            if trimmed.is_empty() {
                ui.set_omnibox_suggestions(ModelRc::from(Rc::new(VecModel::from(Vec::<
                    OmniboxSuggestionData,
                >::new(
                )))));
                if ui.get_active_panel() == "omnibox" {
                    ui.set_active_panel(SharedString::from(""));
                }
                sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                return;
            }
            let items: Vec<OmniboxSuggestionData> = c
                .tm
                .suggest_omnibox(trimmed, &c.bs.list())
                .into_iter()
                .map(|s| OmniboxSuggestionData {
                    title: SharedString::from(s.title),
                    url: SharedString::from(s.url),
                    kind: SharedString::from(s.kind),
                })
                .collect();
            let has_items = !items.is_empty();
            ui.set_omnibox_suggestions(ModelRc::from(Rc::new(VecModel::from(items))));
            if has_items {
                ui.set_active_panel(SharedString::from("omnibox"));
            } else if ui.get_active_panel() == "omnibox" {
                ui.set_active_panel(SharedString::from(""));
            }
            sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
        });
    }

    {
        let c = ctx.clone();
        app.on_reload_requested(move || {
            if let Some(active) = c.tm.active_tab() {
                let _ = c.cb.dispatch(
                    "navigation",
                    &BrowserCommand::Reload {
                        tab_id: active.id.clone(),
                    },
                );
                if let Some(ui) = c.ui() {
                    if !active.url.starts_with("kestrel://") && c.eng.reload_tab(&active.id) {
                        c.tm.set_tab_loading(&active.id, true);
                        c.sync(&ui, false);
                        sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                        return;
                    }
                    c.nav_and_sync(&ui, &active.id, &active.url, true);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_stop_load_requested(move || {
            if let Some(active) = c.tm.active_tab() {
                if !active.url.starts_with("kestrel://") {
                    let _ = c.eng.stop_tab_load(&active.id);
                    c.tm.set_tab_loading(&active.id, false);
                }
                if let Some(ui) = c.ui() {
                    c.sync(&ui, false);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_reload_tab_requested(move |tab_id| {
            if let Some(target) = c.tm.get_tab(tab_id.as_str()) {
                let _ = c.cb.dispatch(
                    "navigation",
                    &BrowserCommand::Reload {
                        tab_id: target.id.clone(),
                    },
                );
                if let Some(ui) = c.ui() {
                    if !target.url.starts_with("kestrel://") && c.eng.reload_tab(&target.id) {
                        c.tm.set_tab_loading(&target.id, true);
                        c.sync(&ui, false);
                        sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                        return;
                    }
                    if c.tm.active_tab().map(|a| a.id == target.id).unwrap_or(false) {
                        c.nav_and_sync(&ui, &target.id, &target.url, true);
                    } else if !target.url.starts_with("kestrel://") {
                        if let Some(hwnd) = resolve_win32_hwnd(ui.window()) {
                            let ((mx, my, mw, mh), _) = compute_viewport_layout_rects(&ui);
                            c.eng.mount_tab_in_hwnd(
                                &target.id,
                                hwnd,
                                &target.url,
                                mx,
                                my,
                                mw,
                                mh,
                            );
                            c.tm.set_tab_loading(&target.id, true);
                            c.sync(&ui, false);
                            sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                        }
                    }
                }
            }
        });
    }

    {
        let c = ctx.clone();
        let copy_reset_timer = Rc::new(slint::Timer::default());
        app.on_copy_url_requested(move || {
            if let Some(active) = c.tm.active_tab() {
                if !active.url.starts_with("kestrel://") {
                    copy_string_to_clipboard(&active.url);
                    if let Some(ui) = c.ui() {
                        ui.set_url_copied(true);
                        let weak2 = c.app_weak.clone();
                        copy_reset_timer.start(
                            slint::TimerMode::SingleShot,
                            Duration::from_millis(1600),
                            move || {
                                if let Some(ui2) = weak2.upgrade() {
                                    ui2.set_url_copied(false);
                                }
                            },
                        );
                    }
                }
            }
        });
    }

    {
        app.on_copy_text_requested(move |text| {
            copy_string_to_clipboard(text.as_str());
        });
    }

    {
        let c = ctx.clone();
        app.on_start_search_requested(move |query, engine_name| {
            let trimmed = query.trim();
            if !trimmed.is_empty() {
                let target = modules::tab_manager::normalize_omnibox_input_with_engine(
                    trimmed,
                    engine_name.as_str(),
                );
                let prev_was_internal = c
                    .tm
                    .active_tab()
                    .map(|t| t.url.starts_with("kestrel://"))
                    .unwrap_or(false);
                if let Some(tab) = c.tm.navigate_active(&target) {
                    if !tab.url.starts_with("kestrel://")
                        && prev_was_internal
                        && c.eng.has_tab_browser(&tab.id)
                    {
                        c.eng.close_tab_browser(&tab.id);
                    }
                    if let Some(ui) = c.ui() {
                        c.nav_and_sync(&ui, &tab.id, &tab.url, true);
                        return;
                    }
                }
            }
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_go_back_requested(move || {
            if let Some(active) = c.tm.active_tab() {
                if !active.url.starts_with("kestrel://") && c.eng.go_back_in_browser(&active.id) {
                    if let Some(ui) = c.ui() {
                        sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                    }
                    return;
                }
            }
            if let Some(tab) = c.tm.go_back() {
                if let Some(ui) = c.ui() {
                    c.nav_and_sync(&ui, &tab.id, &tab.url, false);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_go_forward_requested(move || {
            if let Some(active) = c.tm.active_tab() {
                if !active.url.starts_with("kestrel://") && c.eng.go_forward_in_browser(&active.id)
                {
                    if let Some(ui) = c.ui() {
                        sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                    }
                    return;
                }
            }
            if let Some(tab) = c.tm.go_forward() {
                if let Some(ui) = c.ui() {
                    c.nav_and_sync(&ui, &tab.id, &tab.url, false);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_go_home_requested(move || {
            let home_url = c.ss.get().startup_url;
            let normalized = if home_url.trim().is_empty() {
                "kestrel://start".to_string()
            } else {
                modules::tab_manager::normalize_omnibox_input_with_engine(
                    &home_url,
                    &c.ss.get().default_search_engine,
                )
            };
            if let Some(tab) = c.tm.navigate_active(&normalized) {
                if let Some(ui) = c.ui() {
                    if ui.get_active_panel() == "omnibox" {
                        ui.set_active_panel(SharedString::from(""));
                    }
                    if tab.url.starts_with("kestrel://") {
                        c.sync(&ui, true);
                        sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                        if tab.url == "kestrel://start" {
                            ui.invoke_focus_address_bar();
                        }
                    } else {
                        c.nav_and_sync(&ui, &tab.id, &tab.url, true);
                    }
                }
            }
        });
    }

    // ========================================================================
    // Tab Lifecycle & Tab Right-Click Context Menu Callbacks
    // ========================================================================
    {
        let c = ctx.clone();
        app.on_new_tab_requested(move || {
            c.tm.open_tab("kestrel://start", Some("New Tab"));
            if let Some(ui) = c.ui() {
                if ui.get_active_panel() == "omnibox" {
                    ui.set_active_panel(SharedString::from(""));
                }
                c.sync(&ui, true);
                sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                ui.invoke_focus_address_bar();
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_new_tab_after_requested(move |anchor_id| {
            c.tm.open_tab_after(anchor_id.as_str(), "kestrel://start", Some("New Tab"));
            if let Some(ui) = c.ui() {
                if ui.get_active_panel() == "omnibox" {
                    ui.set_active_panel(SharedString::from(""));
                }
                c.sync(&ui, true);
                sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                ui.invoke_focus_address_bar();
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_reopen_closed_tab_requested(move || {
            if let Some(tab) = c.tm.reopen_last_closed_tab() {
                if let Some(ui) = c.ui() {
                    c.nav_and_sync(&ui, &tab.id, &tab.url, true);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_duplicate_tab_requested(move || {
            if let Some(tab) = c.tm.duplicate_active_tab() {
                if let Some(ui) = c.ui() {
                    c.nav_and_sync(&ui, &tab.id, &tab.url, true);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_duplicate_specific_tab_requested(move |tab_id| {
            if let Some(tab) = c.tm.duplicate_tab(tab_id.as_str()) {
                if let Some(ui) = c.ui() {
                    c.nav_and_sync(&ui, &tab.id, &tab.url, true);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_select_tab_requested(move |tab_id| {
            c.tm.set_active(tab_id.as_str());
            if let Some(ui) = c.ui() {
                if let Some(active) = c.tm.active_tab() {
                    c.nav_and_sync(&ui, &active.id, &active.url, false);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_cycle_next_tab_requested(move || {
            if let Some(tab) = c.tm.cycle_next_tab() {
                if let Some(ui) = c.ui() {
                    c.nav_and_sync(&ui, &tab.id, &tab.url, false);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_close_tab_requested(move |tab_id| {
            *c.suppress_window_close_until.borrow_mut() =
                Some(Instant::now() + Duration::from_millis(600));
            if c.tm.close_tab(tab_id.as_str()) {
                c.eng.close_tab_browser(tab_id.as_str());
            }
            if let Some(ui) = c.ui() {
                if let Some(active) = c.tm.active_tab() {
                    c.nav_and_sync(&ui, &active.id, &active.url, false);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_close_active_tab_requested(move || {
            *c.suppress_window_close_until.borrow_mut() =
                Some(Instant::now() + Duration::from_millis(600));
            if let Some(closed_id) = c.tm.close_active_tab() {
                c.eng.close_tab_browser(&closed_id);
            }
            if let Some(ui) = c.ui() {
                if let Some(active) = c.tm.active_tab() {
                    c.nav_and_sync(&ui, &active.id, &active.url, false);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_close_other_tabs_requested(move || {
            *c.suppress_window_close_until.borrow_mut() =
                Some(Instant::now() + Duration::from_millis(600));
            for closed_id in c.tm.close_other_tabs() {
                c.eng.close_tab_browser(&closed_id);
            }
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
                sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_close_other_tabs_except_requested(move |keep_id| {
            *c.suppress_window_close_until.borrow_mut() =
                Some(Instant::now() + Duration::from_millis(600));
            for closed_id in c.tm.close_other_tabs_except(keep_id.as_str()) {
                c.eng.close_tab_browser(&closed_id);
            }
            if let Some(ui) = c.ui() {
                if let Some(active) = c.tm.active_tab() {
                    c.nav_and_sync(&ui, &active.id, &active.url, false);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_close_tabs_to_right_requested(move |anchor_id| {
            *c.suppress_window_close_until.borrow_mut() =
                Some(Instant::now() + Duration::from_millis(600));
            for closed_id in c.tm.close_tabs_to_right(anchor_id.as_str()) {
                c.eng.close_tab_browser(&closed_id);
            }
            if let Some(ui) = c.ui() {
                if let Some(active) = c.tm.active_tab() {
                    c.nav_and_sync(&ui, &active.id, &active.url, false);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_toggle_pin_tab_requested(move |tab_id| {
            c.tm.toggle_pin_tab(tab_id.as_str());
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_toggle_pin_active_tab_requested(move || {
            c.tm.toggle_pin_active();
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_prepare_tab_context_menu(move |tab_id| {
            if let Some(ui) = c.ui() {
                let target = c.tm.get_tab(tab_id.as_str());
                let is_internal = target
                    .as_ref()
                    .map(|t| t.url.is_empty() || t.url.starts_with("kestrel://"))
                    .unwrap_or(true);
                let is_bm = target
                    .as_ref()
                    .map(|t| !is_internal && c.bs.is_bookmarked(&t.url))
                    .unwrap_or(false);
                ui.set_context_tab_is_start(is_internal);
                ui.set_context_tab_bookmarked(is_bm);
                ui.set_context_has_other_tabs(c.tm.has_other_closable_tabs(tab_id.as_str()));
                ui.set_context_has_tabs_right(c.tm.has_closable_tabs_to_right(tab_id.as_str()));
                ui.set_has_closed_tab(c.tm.has_closed_tabs());
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_toggle_bookmark_tab_requested(move |tab_id| {
            if let Some(target) = c.tm.get_tab(tab_id.as_str()) {
                if !target.url.starts_with("kestrel://") {
                    c.bs.toggle_bookmark(&target.url, &target.title);
                }
            }
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        let copy_reset_timer = Rc::new(slint::Timer::default());
        app.on_copy_tab_url_requested(move |tab_id| {
            if let Some(target) = c.tm.get_tab(tab_id.as_str()) {
                if !target.url.starts_with("kestrel://") {
                    copy_string_to_clipboard(&target.url);
                    if let Some(ui) = c.ui() {
                        if c.tm.active_tab().map(|a| a.id == target.id).unwrap_or(false) {
                            ui.set_url_copied(true);
                            let weak2 = c.app_weak.clone();
                            copy_reset_timer.start(
                                slint::TimerMode::SingleShot,
                                Duration::from_millis(1600),
                                move || {
                                    if let Some(ui2) = weak2.upgrade() {
                                        ui2.set_url_copied(false);
                                    }
                                },
                            );
                        }
                    }
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_open_tab_in_split_requested(move |tab_id| {
            if let Some(target) = c.tm.get_tab(tab_id.as_str()) {
                if let Some(ui) = c.ui() {
                    if !target.url.starts_with("kestrel://") {
                        ui.set_split_tabs_enabled(true);
                        ui.set_split_url(SharedString::from(target.url.as_str()));
                        if let Some(hwnd) = resolve_win32_hwnd(ui.window()) {
                            let (_, (sx, sy, sw, sh)) = compute_viewport_layout_rects(&ui);
                            c.eng.mount_tab_in_hwnd(
                                "__split_pane__",
                                hwnd,
                                &target.url,
                                sx,
                                sy,
                                sw,
                                sh,
                            );
                        }
                        sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                    }
                }
            }
        });
    }

    // ========================================================================
    // URL Bar Context Menu & Page Context Menu Callbacks
    // ========================================================================
    {
        let c = ctx.clone();
        app.on_prepare_url_context_menu(move || {
            if let Some(ui) = c.ui() {
                let clip = read_clipboard_text();
                let trimmed = clip.trim();
                let has_text = !trimmed.is_empty();
                let looks_like_url = trimmed.starts_with("http://")
                    || trimmed.starts_with("https://")
                    || trimmed.starts_with("kestrel://")
                    || trimmed.starts_with("edge://")
                    || trimmed.starts_with("localhost")
                    || (trimmed.contains('.') && !trimmed.contains(' '));
                ui.set_clipboard_has_text(has_text);
                ui.set_paste_go_label(SharedString::from(if looks_like_url {
                    "Paste and Go"
                } else {
                    "Paste and Search"
                }));
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_url_menu_cut_requested(move || {
            if let Some(ui) = c.ui() {
                let val = ui.get_url_input().to_string();
                copy_string_to_clipboard(&val);
                ui.set_url_input(SharedString::from(""));
                ui.invoke_omnibox_query_edited(SharedString::from(""));
                ui.invoke_focus_address_bar();
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_url_menu_copy_requested(move || {
            if let Some(ui) = c.ui() {
                let val = ui.get_url_input().to_string();
                copy_string_to_clipboard(&val);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_url_menu_paste_requested(move || {
            let clip = read_clipboard_text();
            if !clip.is_empty() {
                if let Some(ui) = c.ui() {
                    let clean = clip.replace(['\r', '\n'], " ");
                    ui.set_url_input(SharedString::from(clean.as_str()));
                    ui.invoke_omnibox_query_edited(SharedString::from(clean.as_str()));
                    ui.invoke_focus_address_bar();
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_url_menu_paste_and_go_requested(move || {
            let clip = read_clipboard_text();
            let clean = clip.trim();
            if !clean.is_empty() {
                if let Some(tab) = c.tm.navigate_active(clean) {
                    if let Some(ui) = c.ui() {
                        c.nav_and_sync(&ui, &tab.id, &tab.url, true);
                    }
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_page_menu_edit_cmd_requested(move |cmd| {
            if let Some(active) = c.tm.active_tab() {
                if !active.url.starts_with("kestrel://") {
                    let _ = c.eng.exec_frame_edit_cmd(&active.id, cmd.as_str());
                }
            }
        });
    }

    // ========================================================================
    // Bookmarks & History Callbacks
    // ========================================================================
    {
        let c = ctx.clone();
        app.on_toggle_bookmark_requested(move || {
            if let Some(active) = c.tm.active_tab() {
                if !active.url.starts_with("kestrel://") {
                    c.bs.toggle_bookmark(&active.url, &active.title);
                }
            }
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_add_bookmark_manual_requested(move |raw_url, raw_title| {
            let trimmed_url = raw_url.trim();
            if trimmed_url.is_empty() {
                return;
            }
            let normalized = modules::tab_manager::normalize_omnibox_input_with_engine(
                trimmed_url,
                &c.ss.get().default_search_engine,
            );
            let title = if raw_title.trim().is_empty() {
                modules::tab_manager::derive_tab_title(&normalized)
            } else {
                raw_title.trim().to_string()
            };
            if !c.bs.is_bookmarked(&normalized) {
                c.bs.toggle_bookmark(&normalized, &title);
            }
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_remove_bookmark_requested(move |url| {
            c.bs.remove_bookmark_by_url(url.as_str());
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_history_search_edited(move |q| {
            if let Some(ui) = c.ui() {
                ui.set_history_search_query(q);
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_remove_history_item_requested(move |url| {
            c.hs.remove_by_url(url.as_str());
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_clear_history_requested(move || {
            c.hs.clear_all();
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_bookmarks_search_edited(move |q| {
            if let Some(ui) = c.ui() {
                ui.set_bookmarks_search_query(q);
                c.sync(&ui, false);
            }
        });
    }

    // ========================================================================
    // Extensions Manager & Extension Store Callbacks
    // ========================================================================
    {
        let c = ctx.clone();
        app.on_toggle_extension_requested(move |ext_id, enabled| {
            c.eh.set_enabled(ext_id.as_str(), enabled);
            c.ss.update(|s| {
                if enabled {
                    s.disabled_extensions.retain(|id| id != ext_id.as_str());
                } else if !s.disabled_extensions.iter().any(|id| id == ext_id.as_str()) {
                    s.disabled_extensions.push(ext_id.to_string());
                }
            });
            c.eng.attach_extension_flags(c.eh.cef_extension_flags());
            if let Some(ui) = c.ui() {
                ui.set_ext_status_banner(SharedString::from(if enabled {
                    "Extension enabled (restart Chromium tabs to re-inject flags if needed)."
                } else {
                    "Extension disabled."
                }));
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_toggle_ext_incognito_requested(move |ext_id, val| {
            c.ss.update(|s| {
                let entry = s.extension_prefs.entry(ext_id.to_string()).or_default();
                entry.allow_incognito = val;
            });
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_toggle_ext_file_urls_requested(move |ext_id, val| {
            c.ss.update(|s| {
                let entry = s.extension_prefs.entry(ext_id.to_string()).or_default();
                entry.allow_file_urls = val;
            });
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_cycle_ext_site_access_requested(move |ext_id| {
            c.ss.update(|s| {
                let entry = s.extension_prefs.entry(ext_id.to_string()).or_default();
                entry.site_access = match entry.site_access.as_str() {
                    "On all sites" => "On click".to_string(),
                    "On click" => "On specific sites".to_string(),
                    _ => "On all sites".to_string(),
                };
            });
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_install_store_extension_requested(move |store_id| {
            let sid = store_id.to_string();
            let is_remote = c
                .eh
                .store_catalog()
                .iter()
                .find(|p| p.id == sid)
                .map(|p| p.cws_id.is_some())
                .unwrap_or_else(|| modules::extension_host::parse_chromium_store_target(&sid).is_some());

            if is_remote {
                if let Some(ui) = c.ui() {
                    ui.set_store_installing(true);
                    ui.set_ext_status_banner(SharedString::from(
                        "Downloading and unpacking CRX package from Chrome Web Store...",
                    ));
                }
                let eh = c.eh.clone();
                let queue = c.pending_store_installs.clone();
                std::thread::spawn(move || {
                    let res = eh.install_store_extension(&sid);
                    if let Ok(mut q) = queue.lock() {
                        q.push(res);
                    }
                });
            } else {
                let msg = match c.eh.install_store_extension(&sid) {
                    Ok(ext) => {
                        c.ss.update(|s| {
                            s.disabled_extensions.retain(|id| id != &ext.id);
                        });
                        c.eng.attach_extension_flags(c.eh.cef_extension_flags());
                        format!(
                            "Installed \"{}\" (v{}) from Kestrel Store.",
                            ext.manifest.name, ext.manifest.version
                        )
                    }
                    Err(err) => format!("Failed to install extension: {}", err),
                };
                if let Some(ui) = c.ui() {
                    ui.set_ext_status_banner(SharedString::from(msg.as_str()));
                    c.sync(&ui, false);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_install_chromium_extension_requested(move |target| {
            let raw = target.trim().to_string();
            if raw.is_empty() {
                return;
            }
            if modules::extension_host::parse_chromium_store_target(&raw).is_none() {
                if let Some(ui) = c.ui() {
                    ui.set_ext_status_banner(SharedString::from(
                        "Enter a valid Chrome Web Store URL, Edge Add-ons URL, or 32-character Extension ID.",
                    ));
                }
                return;
            }
            if let Some(ui) = c.ui() {
                ui.set_store_installing(true);
                ui.set_ext_status_banner(SharedString::from(
                    "Downloading and unpacking Chromium extension (.crx)...",
                ));
            }
            let eh = c.eh.clone();
            let queue = c.pending_store_installs.clone();
            std::thread::spawn(move || {
                let res = eh.install_from_chromium_store(&raw);
                if let Ok(mut q) = queue.lock() {
                    q.push(res);
                }
            });
        });
    }

    {
        let c = ctx.clone();
        app.on_install_extension_archive_requested(move || {
            let Some(ui) = c.ui() else {
                return;
            };
            let hwnd = resolve_win32_hwnd(ui.window()).unwrap_or(0);
            if let Some(archive_path) = modules::extension_host::pick_extension_archive_file(hwnd) {
                let msg = match c.eh.install_from_archive_file(&archive_path) {
                    Ok(ext) => {
                        c.ss.update(|s| {
                            s.disabled_extensions.retain(|id| id != &ext.id);
                        });
                        c.eng.attach_extension_flags(c.eh.cef_extension_flags());
                        format!(
                            "Installed \"{}\" (v{}) from CRX/ZIP archive. Restart Kestrel to load into Chromium runtime.",
                            ext.manifest.name, ext.manifest.version
                        )
                    }
                    Err(err) => format!("Failed installing package: {}", err),
                };
                ui.set_ext_status_banner(SharedString::from(msg.as_str()));
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_uninstall_extension_requested(move |ext_id| {
            let msg = match c.eh.uninstall_extension(ext_id.as_str()) {
                Ok(()) => {
                    c.ss.update(|s| {
                        s.disabled_extensions.retain(|id| id != ext_id.as_str());
                        s.extension_prefs.remove(ext_id.as_str());
                    });
                    c.eng.attach_extension_flags(c.eh.cef_extension_flags());
                    format!("Removed extension \"{}\".", ext_id)
                }
                Err(err) => format!("Failed to remove extension: {}", err),
            };
            if let Some(ui) = c.ui() {
                ui.set_ext_status_banner(SharedString::from(msg.as_str()));
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_load_unpacked_extension_requested(move || {
            let Some(ui) = c.ui() else {
                return;
            };
            let hwnd = resolve_win32_hwnd(ui.window()).unwrap_or(0);
            if let Some(folder) = modules::extension_host::pick_unpacked_extension_folder(hwnd) {
                let msg = match c.eh.install_unpacked_from_dir(&folder) {
                    Ok(ext) => {
                        c.ss.update(|s| {
                            s.disabled_extensions.retain(|id| id != &ext.id);
                        });
                        c.eng.attach_extension_flags(c.eh.cef_extension_flags());
                        format!("Loaded unpacked extension \"{}\" (v{}).", ext.manifest.name, ext.manifest.version)
                    }
                    Err(err) => err,
                };
                ui.set_ext_status_banner(SharedString::from(msg.as_str()));
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_reload_extensions_requested(move || {
            c.eh.scan_workspace_extensions();
            let disabled = c.ss.get().disabled_extensions;
            for id in &disabled {
                c.eh.set_enabled(id, false);
            }
            c.eng.attach_extension_flags(c.eh.cef_extension_flags());
            if let Some(ui) = c.ui() {
                ui.set_ext_status_banner(SharedString::from("Scanned extensions/ directory and refreshed MV2/MV3 manifests."));
                c.sync(&ui, false);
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
        let c = ctx.clone();
        app.on_ext_search_edited(move |q| {
            if let Some(ui) = c.ui() {
                ui.set_ext_search_query(q);
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_store_filter_changed(move |q, cat| {
            if let Some(ui) = c.ui() {
                ui.set_store_search_query(q);
                ui.set_store_category(cat);
                c.sync(&ui, false);
            }
        });
    }

    // ========================================================================
    // Settings, Theme, Downloads, Profiles & Split Tabs Callbacks
    // ========================================================================
    {
        let c = ctx.clone();
        app.on_toggle_theme_requested(move || {
            if let Some(ui) = c.ui() {
                let next = !ui.global::<Theme>().get_dark_mode();
                ui.global::<Theme>().set_dark_mode(next);
                c.ss.update(|s| s.dark_mode = next);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_toggle_developer_mode_requested(move |val| {
            c.ss.update(|s| s.developer_mode = val);
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_toggle_home_button_requested(move |val| {
            c.ss.update(|s| s.show_home_button = val);
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_set_default_search_engine_requested(move |engine| {
            let eng_str = engine.to_string();
            c.tm.set_default_search_engine(&eng_str);
            c.ss.update(|s| s.default_search_engine = eng_str.clone());
            if let Some(ui) = c.ui() {
                ui.set_settings_status_banner(SharedString::from(format!(
                    "Default search engine updated to {}.",
                    engine
                )));
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_set_tracking_prevention_requested(move |mode| {
            c.ss.update(|s| s.tracking_prevention = mode.to_string());
            if let Some(ui) = c.ui() {
                ui.set_settings_status_banner(SharedString::from(format!(
                    "Tracking prevention set to \"{}\".",
                    mode
                )));
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_toggle_do_not_track_requested(move |val| {
            c.ss.update(|s| s.do_not_track = val);
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_toggle_block_cookies_requested(move |val| {
            c.ss.update(|s| s.block_third_party_cookies = val);
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_save_startup_url_requested(move |raw_url| {
            let clean = if raw_url.trim().is_empty() {
                "kestrel://start".to_string()
            } else {
                raw_url.trim().to_string()
            };
            c.ss.update(|s| s.startup_url = clean.clone());
            if let Some(ui) = c.ui() {
                ui.set_settings_status_banner(SharedString::from(format!(
                    "Saved Home URL: {}",
                    clean
                )));
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_clear_browsing_data_requested(move || {
            c.hs.clear_all();
            if let Some(ui) = c.ui() {
                ui.set_settings_status_banner(SharedString::from("Cleared browsing history and local cache."));
                c.sync(&ui, false);
            }
        });
    }

    // ========================================================================
    // New Tab Customization: Background Themes, Wallpaper Picker & Shortcuts
    // ========================================================================
    {
        let c = ctx.clone();
        app.on_set_newtab_bg_preset_requested(move |preset| {
            let p = preset.to_string();
            c.ss.update(|s| {
                s.newtab_bg_preset = p;
            });
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_pick_newtab_bg_image_requested(move || {
            let Some(ui) = c.ui() else {
                return;
            };
            let hwnd = resolve_win32_hwnd(ui.window()).unwrap_or(0);
            if let Some(src_path) = modules::settings_store::pick_wallpaper_image_file(hwnd) {
                let ext = src_path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_lowercase())
                    .filter(|e| matches!(e.as_str(), "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif"))
                    .unwrap_or_else(|| "png".to_string());
                let _ = std::fs::create_dir_all(&c.app_data_dir);
                let dest_path = c.app_data_dir.join(format!("newtab-wallpaper.{}", ext));
                if std::fs::copy(&src_path, &dest_path).is_ok() {
                    *c.cached_bg_image.borrow_mut() = (String::new(), None);
                    let dest_str = dest_path.to_string_lossy().to_string();
                    c.ss.update(|s| {
                        s.newtab_bg_image_path = dest_str;
                        s.newtab_bg_preset = "image".to_string();
                    });
                    c.sync(&ui, false);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_clear_newtab_bg_image_requested(move || {
            *c.cached_bg_image.borrow_mut() = (String::new(), None);
            c.ss.update(|s| {
                s.newtab_bg_preset = "default".to_string();
                s.newtab_bg_image_path.clear();
            });
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_add_newtab_shortcut_requested(move |title, url| {
            c.ss.add_shortcut(title.as_str(), url.as_str());
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_remove_newtab_shortcut_requested(move |id| {
            c.ss.remove_shortcut(id.as_str());
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_reset_newtab_shortcuts_requested(move || {
            c.ss.reset_shortcuts();
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        app.on_open_downloads_folder_requested(move || {
            let dl_dir = dirs::download_dir().unwrap_or_else(|| PathBuf::from("."));
            open_folder_in_explorer(&dl_dir);
        });
    }

    {
        let c = ctx.clone();
        app.on_clear_downloads_requested(move || {
            c.downloads_state.borrow_mut().clear();
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_toggle_split_tabs_requested(move || {
            if let Some(ui) = c.ui() {
                let next = !ui.get_split_tabs_enabled();
                ui.set_split_tabs_enabled(next);
                if next {
                    let cur_split = ui.get_split_url().to_string();
                    if !cur_split.trim().is_empty() && !cur_split.starts_with("kestrel://") {
                        if let Some(hwnd) = resolve_win32_hwnd(ui.window()) {
                            let (_, (sx, sy, sw, sh)) = compute_viewport_layout_rects(&ui);
                            c.eng.mount_tab_in_hwnd(
                                "__split_pane__",
                                hwnd,
                                &cur_split,
                                sx,
                                sy,
                                sw,
                                sh,
                            );
                        }
                    }
                } else {
                    c.eng.close_tab_browser("__split_pane__");
                }
                sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_split_navigate_requested(move |input| {
            let engine = c.tm.get_default_search_engine();
            let normalized =
                modules::tab_manager::normalize_omnibox_input_with_engine(input.as_str(), &engine);
            if let Some(ui) = c.ui() {
                if normalized == "kestrel://start" {
                    c.eng.close_tab_browser("__split_pane__");
                    ui.set_split_url(SharedString::from(""));
                } else {
                    ui.set_split_url(SharedString::from(normalized.as_str()));
                    if ui.get_split_tabs_enabled() {
                        if let Some(hwnd) = resolve_win32_hwnd(ui.window()) {
                            let (_, (sx, sy, sw, sh)) = compute_viewport_layout_rects(&ui);
                            c.eng.mount_tab_in_hwnd(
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
                sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_open_split_in_main_requested(move || {
            if let Some(ui) = c.ui() {
                let raw = ui.get_split_url().to_string();
                let target = if raw.trim().is_empty() {
                    "kestrel://start".to_string()
                } else {
                    raw
                };
                let prev_was_internal = c
                    .tm
                    .active_tab()
                    .map(|t| t.url.starts_with("kestrel://"))
                    .unwrap_or(false);
                if let Some(tab) = c.tm.navigate_active(&target) {
                    if !tab.url.starts_with("kestrel://")
                        && prev_was_internal
                        && c.eng.has_tab_browser(&tab.id)
                    {
                        c.eng.close_tab_browser(&tab.id);
                    }
                    c.nav_and_sync(&ui, &tab.id, &tab.url, true);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_select_profile_requested(move |profile_id| {
            *c.active_profile_id.borrow_mut() = profile_id.to_string();
            if let Some(ui) = c.ui() {
                ui.set_active_panel(SharedString::from(""));
                c.sync(&ui, false);
                sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_panel_changed(move |_| {
            if let Some(ui) = c.ui() {
                sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
            }
        });
    }

    // ========================================================================
    // Periodic timer: Chromium updates, context menus, history, and HWND resize
    // ========================================================================
    let sync_timer = slint::Timer::default();
    {
        let c = ctx.clone();
        let last_size = Rc::new(RefCell::new((0u32, 0u32)));
        let last_popup = Rc::new(RefCell::new((String::new(), 0i32, 0i32, 0i32, 0i32)));

        sync_timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(80),
            move || {
                let Some(ui) = c.ui() else {
                    return;
                };
                let (updates, popups) = c.eng.drain_tab_updates();
                let ctx_menus = c.eng.drain_context_menu_events();
                let mut ui_dirty = false;

                for upd in updates {
                    if upd.tab_id == "__split_pane__" {
                        continue;
                    }
                    let new_url_opt = upd.url.clone();
                    let new_title_opt = upd.title.clone();
                    if c.tm.update_tab_metadata(
                        &upd.tab_id,
                        upd.title,
                        upd.url,
                        upd.favicon_url,
                        upd.is_loading,
                        upd.can_go_back,
                        upd.can_go_forward,
                    ) {
                        if let Some(ref u) = new_url_opt {
                            let resolved_title = new_title_opt
                                .or_else(|| c.tm.get_tab(&upd.tab_id).map(|t| t.title))
                                .unwrap_or_else(|| u.clone());
                            c.hs.record_visit(u, &resolved_title);
                        }
                        ui_dirty = true;
                    }
                }

                if c.fc.take_dirty() {
                    ui_dirty = true;
                }

                let finished_installs: Vec<Result<modules::extension_host::LoadedExtension, String>> =
                    c.pending_store_installs
                        .lock()
                        .map(|mut q| q.drain(..).collect())
                        .unwrap_or_default();
                if !finished_installs.is_empty() {
                    ui.set_store_installing(false);
                    for res in finished_installs {
                        match res {
                            Ok(ext) => {
                                c.ss.update(|s| {
                                    s.disabled_extensions.retain(|id| id != &ext.id);
                                });
                                c.eng.attach_extension_flags(c.eh.cef_extension_flags());
                                ui.set_store_import_input(SharedString::from(""));
                                ui.set_ext_status_banner(SharedString::from(format!(
                                    "Installed \"{}\" (v{}) from {}. Restart Kestrel to activate inside Chromium tabs.",
                                    ext.manifest.name, ext.manifest.version, ext.source_label
                                )));
                            }
                            Err(err) => {
                                ui.set_ext_status_banner(SharedString::from(format!(
                                    "Store install failed: {}",
                                    err
                                )));
                            }
                        }
                    }
                    ui_dirty = true;
                }

                for popup_url in popups {
                    let tab = c.tm.open_tab(&popup_url, None);
                    c.hs.record_visit(&tab.url, &tab.title);
                    if let Some(hwnd) = resolve_win32_hwnd(ui.window()) {
                        let ((mx, my, mw, mh), _) = compute_viewport_layout_rects(&ui);
                        c.eng.mount_tab_in_hwnd(&tab.id, hwnd, &tab.url, mx, my, mw, mh);
                    }
                    ui_dirty = true;
                }

                if let Some(ev) = ctx_menus.into_iter().last() {
                    let scale = ui.window().scale_factor().max(1.0);
                    let (px, py) = if ev.tab_id == "__split_pane__" && ui.get_split_tabs_enabled()
                    {
                        let (_, (sx, sy, _, _)) = compute_viewport_layout_rects(&ui);
                        (
                            ev.x as f32 + (sx as f32 / scale),
                            ev.y as f32 + (sy as f32 / scale),
                        )
                    } else {
                        (ev.x as f32, ev.y as f32 + 76.0)
                    };
                    ui.set_ctx_page_x(px);
                    ui.set_ctx_page_y(py);
                    ui.set_ctx_link_url(SharedString::from(ev.link_url));
                    ui.set_ctx_src_url(SharedString::from(ev.src_url));
                    ui.set_ctx_selection_text(SharedString::from(ev.selection_text));
                    ui.set_ctx_page_editable(ev.is_editable);
                    ui.set_ctx_page_is_image(ev.is_image);
                    ui.set_active_panel(SharedString::from("page-menu"));
                    ui.invoke_panel_changed(SharedString::from("page-menu"));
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
                    c.sync(&ui, false);
                }
                if ui_dirty || size_changed || popup_changed || c.eng.has_pending_browsers() {
                    sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                }
            },
        );
    }

    app.run()?;
    registry.shutdown_all()?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn sync_ui_from_state(
    ui: &AppWindow,
    tm: &TabManagerModule,
    eh: &ExtensionHostModule,
    bs: &BookmarkStoreModule,
    hs: &HistoryStoreModule,
    ss: &SettingsStoreModule,
    eng: &BrowserEngineModule,
    fc: &FaviconCacheModule,
    active_profile_id: &str,
    downloads: &[SessionDownload],
    last_synced_url_tab: &Rc<RefCell<String>>,
    cached_bg_image: &Rc<RefCell<(String, Option<slint::Image>)>>,
    force_url_sync: bool,
) {
    let settings = ss.get();
    ui.set_developer_mode(settings.developer_mode);
    ui.set_show_home_button(settings.show_home_button);
    ui.set_default_search_engine(SharedString::from(settings.default_search_engine.clone()));
    ui.set_tracking_prevention(SharedString::from(settings.tracking_prevention.clone()));
    ui.set_do_not_track(settings.do_not_track);
    ui.set_block_third_party_cookies(settings.block_third_party_cookies);
    if force_url_sync {
        ui.set_startup_url(SharedString::from(settings.startup_url.clone()));
    }

    let bg_img = load_wallpaper_image_cached(&settings.newtab_bg_image_path, cached_bg_image);
    let effective_preset = if settings.newtab_bg_preset == "image" && bg_img.is_none() {
        "default".to_string()
    } else {
        settings.newtab_bg_preset.clone()
    };
    ui.set_newtab_bg_preset(SharedString::from(effective_preset));
    ui.set_newtab_has_bg_image(bg_img.is_some());
    ui.set_newtab_bg_image(bg_img.unwrap_or_default());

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
            let fav_img = if !t.url.starts_with("kestrel://") {
                fc.get_or_fetch_slint_image(t.favicon_url.as_deref(), &t.url)
            } else {
                None
            };
            TabItemData {
                id: SharedString::from(t.id.clone()),
                title: SharedString::from(t.title),
                monogram: SharedString::from(monogram),
                url: SharedString::from(t.url),
                active: t.id == active_id,
                pinned: t.is_pinned,
                is_loading: t.is_loading,
                has_favicon: fav_img.is_some(),
                favicon: fav_img.unwrap_or_default(),
            }
        })
        .collect();
    ui.set_tabs(ModelRc::from(Rc::new(VecModel::from(tab_items))));

    if let Some(tab) = active {
        let is_internal = tab.url.starts_with("kestrel://") || tab.url.is_empty();
        let is_start = tab.url == "kestrel://start" || tab.url.is_empty();
        let tab_changed = {
            let mut prev = last_synced_url_tab.borrow_mut();
            if *prev != tab.id {
                *prev = tab.id.clone();
                true
            } else {
                false
            }
        };
        ui.set_active_page_url(SharedString::from(tab.url.clone()));
        ui.set_is_internal_page(is_internal);
        ui.set_is_secure_https(tab.url.starts_with("https://"));
        ui.set_is_page_loading(tab.is_loading);
        ui.set_has_closed_tab(tm.has_closed_tabs());
        if tab_changed || force_url_sync {
            ui.set_url_copied(false);
        }
        if force_url_sync || tab_changed || !ui.get_url_bar_focused() {
            ui.set_url_input(if is_start {
                SharedString::from("")
            } else {
                SharedString::from(tab.url.clone())
            });
        }
        ui.set_current_title(SharedString::from(tab.title));
        ui.set_can_go_back(tab.can_go_back);
        ui.set_can_go_forward(tab.can_go_forward);
        ui.set_is_bookmarked(!is_internal && bs.is_bookmarked(&tab.url));
        ui.set_active_tab_pinned(tab.is_pinned);
        let cws_id = modules::extension_host::extract_store_id_from_browsing_url(&tab.url)
            .map(|(_, id)| id)
            .unwrap_or_default();
        let cws_installed = !cws_id.is_empty() && eh.is_installed(&cws_id);
        ui.set_active_cws_extension_id(SharedString::from(cws_id));
        ui.set_active_cws_installed(cws_installed);
    }
    ui.set_cef_runtime_ready(eng.is_cef_ready());
    ui.set_cef_error_message(SharedString::from(eng.last_error().unwrap_or_default()));

    // Extensions + Filtered Extensions
    let ext_list = eh.list_extensions();
    let active_ext_count = ext_list.iter().filter(|e| e.enabled).count() as i32;
    let ext_q = ui.get_ext_search_query().to_string().to_ascii_lowercase();

    let all_ext_items: Vec<ExtensionItemData> = ext_list
        .iter()
        .map(|ext| {
            let perms = ext
                .manifest
                .permissions
                .as_ref()
                .filter(|p| !p.is_empty())
                .map(|p| p.join(", "))
                .unwrap_or_else(|| "None requested".to_string());
            let prefs = ss.ext_prefs(&ext.id);
            ExtensionItemData {
                id: SharedString::from(ext.id.clone()),
                name: SharedString::from(ext.manifest.name.clone()),
                version: SharedString::from(ext.manifest.version.clone()),
                description: SharedString::from(
                    ext.manifest
                        .description
                        .clone()
                        .unwrap_or_else(|| "Chromium Manifest extension installed in extensions/".to_string()),
                ),
                permissions: SharedString::from(perms),
                source_kind: SharedString::from(ext.source_label.clone()),
                enabled: ext.enabled,
                manifest_version: ext.manifest.manifest_version as i32,
                allow_incognito: prefs.allow_incognito,
                allow_file_urls: prefs.allow_file_urls,
                site_access: SharedString::from(prefs.site_access),
                has_popup: ext
                    .manifest
                    .action
                    .as_ref()
                    .and_then(|a| a.default_popup.as_ref())
                    .is_some(),
            }
        })
        .collect();

    let filtered_ext_items: Vec<ExtensionItemData> = all_ext_items
        .iter()
        .filter(|e| {
            ext_q.is_empty()
                || e.name.to_string().to_ascii_lowercase().contains(&ext_q)
                || e.description.to_string().to_ascii_lowercase().contains(&ext_q)
                || e.permissions.to_string().to_ascii_lowercase().contains(&ext_q)
        })
        .cloned()
        .collect();

    ui.set_active_extension_count(active_ext_count);
    ui.set_extensions(ModelRc::from(Rc::new(VecModel::from(all_ext_items))));
    ui.set_filtered_extensions(ModelRc::from(Rc::new(VecModel::from(filtered_ext_items))));

    // Extension Store Catalog
    let store_q = ui.get_store_search_query().to_string().to_ascii_lowercase();
    let store_cat = ui.get_store_category().to_string();
    let store_items: Vec<StoreExtensionData> = eh
        .store_catalog()
        .iter()
        .filter(|pkg| {
            let cat_ok = store_cat.is_empty()
                || store_cat == "All"
                || (store_cat == "Chrome Web Store" && pkg.cws_id.is_some())
                || pkg.category == store_cat;
            let q_ok = store_q.is_empty()
                || pkg.name.to_ascii_lowercase().contains(&store_q)
                || pkg.description.to_ascii_lowercase().contains(&store_q)
                || pkg.category.to_ascii_lowercase().contains(&store_q)
                || pkg.source_badge.to_ascii_lowercase().contains(&store_q);
            cat_ok && q_ok
        })
        .map(|pkg| {
            let installed_entry = ext_list.iter().find(|e| e.id == pkg.id);
            StoreExtensionData {
                id: SharedString::from(pkg.id),
                name: SharedString::from(pkg.name),
                author: SharedString::from(pkg.author),
                version: SharedString::from(pkg.version),
                category: SharedString::from(pkg.category),
                rating: SharedString::from(pkg.rating),
                users_label: SharedString::from(pkg.users_label),
                description: SharedString::from(pkg.description),
                permissions: SharedString::from(pkg.permissions.join(", ")),
                source_badge: SharedString::from(pkg.source_badge),
                is_web_store: pkg.cws_id.is_some(),
                accent: slint::Color::from_rgb_u8(
                    pkg.accent_rgb.0,
                    pkg.accent_rgb.1,
                    pkg.accent_rgb.2,
                ),
                installed: installed_entry.is_some(),
                enabled: installed_entry.map(|e| e.enabled).unwrap_or(false),
            }
        })
        .collect();
    ui.set_store_items(ModelRc::from(Rc::new(VecModel::from(store_items))));

    // History List (filtered)
    let hist_q = ui.get_history_search_query().to_string().to_ascii_lowercase();
    let history_items: Vec<HistoryItemData> = hs
        .list()
        .into_iter()
        .filter(|h| {
            hist_q.is_empty()
                || h.title.to_ascii_lowercase().contains(&hist_q)
                || h.url.to_ascii_lowercase().contains(&hist_q)
        })
        .map(|h| HistoryItemData {
            id: SharedString::from(h.id),
            title: SharedString::from(h.title),
            url: SharedString::from(h.url),
            time_label: SharedString::from(format_relative_time(h.visited_at_unix)),
            visit_count: h.visit_count as i32,
        })
        .collect();
    ui.set_history_items(ModelRc::from(Rc::new(VecModel::from(history_items))));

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

    let speed_dials: Vec<SpeedDialItemData> = settings
        .newtab_shortcuts
        .iter()
        .take(12)
        .map(|sc| {
            let monogram = sc
                .title
                .chars()
                .find(|c| c.is_alphanumeric())
                .unwrap_or('K')
                .to_uppercase()
                .to_string();
            SpeedDialItemData {
                id: SharedString::from(sc.id.clone()),
                title: SharedString::from(sc.title.clone()),
                domain: SharedString::from(extract_display_domain(&sc.url)),
                url: SharedString::from(sc.url.clone()),
                monogram: SharedString::from(monogram),
                accent: slint::Color::from_rgb_u8(
                    sc.accent_rgb.0,
                    sc.accent_rgb.1,
                    sc.accent_rgb.2,
                ),
            }
        })
        .collect();
    let speed_dials_count = speed_dials.len() as i32;
    let row1: Vec<SpeedDialItemData> = speed_dials.iter().take(4).cloned().collect();
    let row2: Vec<SpeedDialItemData> = speed_dials.iter().skip(4).take(4).cloned().collect();
    let row3: Vec<SpeedDialItemData> = speed_dials.iter().skip(8).take(4).cloned().collect();
    ui.set_speed_dials_count(speed_dials_count);
    ui.set_speed_dials_row1(ModelRc::from(Rc::new(VecModel::from(row1))));
    ui.set_speed_dials_row2(ModelRc::from(Rc::new(VecModel::from(row2))));
    ui.set_speed_dials_row3(ModelRc::from(Rc::new(VecModel::from(row3))));

    let all_bookmarks = bs.list();
    let bookmark_dials: Vec<SpeedDialItemData> = all_bookmarks
        .iter()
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
                title: SharedString::from(bm.title.clone()),
                domain: SharedString::from(bm.url.clone()),
                url: SharedString::from(bm.url.clone()),
                monogram: SharedString::from(monogram),
                accent: slint::Color::from_rgb_u8(22, 163, 74),
            }
        })
        .collect();
    ui.set_bookmark_dials(ModelRc::from(Rc::new(VecModel::from(bookmark_dials))));

    let bm_q = ui.get_bookmarks_search_query().to_string().to_ascii_lowercase();
    let bookmark_list_items: Vec<SpeedDialItemData> = all_bookmarks
        .into_iter()
        .filter(|bm| {
            bm_q.is_empty()
                || bm.title.to_ascii_lowercase().contains(&bm_q)
                || bm.url.to_ascii_lowercase().contains(&bm_q)
        })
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
                id: SharedString::from(format!("bml-{}", idx)),
                title: SharedString::from(bm.title),
                domain: SharedString::from(bm.url.clone()),
                url: SharedString::from(bm.url),
                monogram: SharedString::from(monogram),
                accent: slint::Color::from_rgb_u8(37, 99, 235),
            }
        })
        .collect();
    ui.set_bookmark_list_items(ModelRc::from(Rc::new(VecModel::from(bookmark_list_items))));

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
