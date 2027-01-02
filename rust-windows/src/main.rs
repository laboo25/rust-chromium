#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod modules;
mod registry;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use slint::winit_030::{winit, EventResult, WinitWindowAccessor};
use slint::{Image, Model, ModelRc, SharedPixelBuffer, SharedString, VecModel};

use modules::autofill_store::AutofillStoreModule;
use modules::bookmark_store::BookmarkStoreModule;
use modules::browser_engine::{
    is_omnibox_external_protocol_input, is_safe_external_protocol_uri, reset_trace_log,
    step_zoom_percent, trace_log, BrowserEngineModule, ChromiumConfig, ViewportLayout,
};
use modules::command_bus::{BrowserCommand, CommandBusModule};
use modules::crash_reporter::{self, CrashReporterModule};
use modules::download_engine::{
    cleanup_part_dir, notify_download_queue, probe_boost_eligibility, spawn_managed_download,
    DownloadControlMap,
};
use modules::download_store::{
    filename_from_url, format_bytes, format_eta, format_speed, now_unix, sanitize_filename,
    DownloadStoreModule,
};
use modules::extension_host::ExtensionHostModule;
use modules::favicon_cache::FaviconCacheModule;
use modules::history_store::{matches_history_filter, HistoryStoreModule};
use modules::password_store::{
    generate_password, generate_totp_now, origin_matches_for_autofill, AutofillMatch,
    GeneratorOptions, PasswordStoreModule, PendingLoginCapture, UpsertPasswordInput,
};
use modules::popup_shadow::{PopupShadowWindow, ShadowPreset};
use modules::qr_code;
use modules::reading_list_store::{reading_list_domain, ReadingListStoreModule};
use modules::settings_store::{
    builtin_wallpaper_bytes, decode_and_resize_wallpaper_bytes, default_browser_shortcuts,
    effective_download_dir, is_builtin_wallpaper_preset, load_profiles_registry,
    pick_download_folder, pick_import_file, pick_save_file, profile_data_dir,
    remove_old_wallpaper_files, resolve_effective_dark_mode, sanitize_profile_id,
    save_profiles_registry, save_recent_wallpaper_from_path, BrowserSettings, ProfileRecord,
    SettingsStoreModule, WALLPAPER_MAX_FILE_BYTES,
};
use modules::site_inspector::{
    derive_media_title, format_compact_bytes, format_dimensions, infer_media_format,
    is_displayable_media_url, short_display_source, spawn_site_media_worker, DecodedRgba,
    SiteDetailsRaw, SiteMediaUpdate,
};
use modules::system_tray::{self, TrayCommand};
use modules::tab_manager::{derive_tab_title, encode_query_component, TabManagerModule};
use modules::updater::{UpdatePhase, UpdateSnapshot, UpdaterModule};
use modules::webui_server::{
    is_cef_webui_url, resolve_cef_url_for_extension, resolve_cef_url_for_internal,
    send_webui_reply, set_updater_snapshot_json, WebUiAction, WebUiServerModule,
};
use registry::{
    internal_url, is_internal_url, normalize_site_host, BrowserModule, ModuleRegistry, APP_VERSION,
};

slint::include_modules!();

fn apply_appearance_to_ui(ui: &AppWindow, eng: &BrowserEngineModule, s: &BrowserSettings) {
    let effective_dark = resolve_effective_dark_mode(s);
    let theme = ui.global::<Theme>();
    theme.set_dark_mode(effective_dark);
    theme.set_accent_preset(SharedString::from(s.accent_color.as_str()));
    theme.set_surface_preset(SharedString::from(s.theme_surface.as_str()));
    theme.set_corner_preset(SharedString::from(s.corner_style.as_str()));
    theme.set_density_preset(SharedString::from(s.ui_density.as_str()));
    theme.set_reduce_motion(s.reduce_motion);
    theme.set_high_contrast(s.high_contrast);
    eng.set_dark_mode(effective_dark);
    eng.sync_webui_appearance_live(
        effective_dark,
        &s.accent_color,
        &s.theme_surface,
        &s.ui_density,
        &s.corner_style,
        s.font_size,
        s.reduce_motion,
        s.high_contrast,
    );
}

struct PendingDownloadBoost {
    id: String,
    url: String,
    connections: u8,
    is_incognito: bool,
    reply: modules::webui_server::WebUiReply<Result<String, String>>,
}

struct SiteDataState {
    selected: HashSet<String>,
    expanded: HashSet<String>,
    opt_cookies: bool,
    opt_storage: bool,
    opt_history: bool,
    opt_permissions: bool,
    opt_downloads: bool,
    opt_passwords: bool,
    opt_bookmarks: bool,
}

impl SiteDataState {
    fn new() -> Self {
        Self {
            selected: HashSet::new(),
            expanded: HashSet::new(),
            opt_cookies: true,
            opt_storage: true,
            opt_history: true,
            opt_permissions: true,
            opt_downloads: false,
            opt_passwords: false,
            opt_bookmarks: false,
        }
    }
}

#[derive(Clone)]
struct AppCtx {
    app_weak: slint::Weak<AppWindow>,
    app_data_dir: PathBuf,
    root_data_dir: PathBuf,
    ephemeral_session: bool,
    is_incognito_window: bool,
    is_secondary_window: bool,
    window_session_file: PathBuf,
    tm: Arc<TabManagerModule>,
    eh: Arc<ExtensionHostModule>,
    bs: Arc<BookmarkStoreModule>,
    hs: Arc<HistoryStoreModule>,
    ps: Arc<PasswordStoreModule>,
    af: Arc<AutofillStoreModule>,
    ss: Arc<SettingsStoreModule>,
    ds: Arc<DownloadStoreModule>,
    fc: Arc<FaviconCacheModule>,
    cb: Arc<CommandBusModule>,
    eng: Arc<BrowserEngineModule>,
    webui: Arc<WebUiServerModule>,
    updater: Arc<UpdaterModule>,
    rl: Arc<ReadingListStoreModule>,
    last_sleep_sweep: Rc<RefCell<Instant>>,
    active_profile_id: Rc<RefCell<String>>,
    direct_download_controls: DownloadControlMap,
    last_synced_url_tab: Rc<RefCell<String>>,
    cached_bg_image: Rc<RefCell<(String, Option<slint::Image>)>>,
    cached_ext_icons: Rc<RefCell<HashMap<String, Option<slint::Image>>>>,
    cached_ext_popup_sizes: Rc<RefCell<HashMap<String, (f32, f32)>>>,
    pending_store_installs: Arc<Mutex<Vec<Result<modules::extension_host::LoadedExtension, String>>>>,
    pending_ext_updates: Arc<Mutex<Vec<modules::extension_host::ExtensionUpdateResult>>>,
    pending_download_boosts: Arc<Mutex<Vec<PendingDownloadBoost>>>,
    pending_save_login: Rc<RefCell<Option<PendingLoginCapture>>>,
    suppress_window_close_until: Rc<RefCell<Option<Instant>>>,
    dom_fs_tab_id: Rc<RefCell<Option<String>>>,
    was_win_fs_before_dom: Rc<Cell<bool>>,
    ctx_page_target: Rc<RefCell<(String, String)>>,
    last_bg_signature: Rc<RefCell<String>>,
    last_page_menu_event: Rc<RefCell<Option<modules::browser_engine::PageContextMenuEvent>>>,
    site_info_target: Rc<RefCell<(String, String, bool)>>,
    site_data_state: Rc<RefCell<SiteDataState>>,
    site_media_state: Rc<RefCell<SiteMediaState>>,
    site_media_request_id: Arc<AtomicU64>,
    site_media_updates: Arc<Mutex<Vec<SiteMediaUpdate>>>,
}

#[derive(Clone)]
struct ResolvedSiteMediaItem {
    kind: String,
    url: String,
    title: String,
    source: String,
    width: u32,
    height: u32,
    format: String,
    size_bytes: Option<u64>,
    thumb: Option<slint::Image>,
}

struct SiteMediaState {
    active_tab_id: String,
    active_url: String,
    filter: String,
    items: Vec<ResolvedSiteMediaItem>,
    image_count: usize,
    file_count: usize,
    loading: bool,
}

impl SiteMediaState {
    fn new() -> Self {
        Self {
            active_tab_id: String::new(),
            active_url: String::new(),
            filter: "all".to_string(),
            items: Vec::new(),
            image_count: 0,
            file_count: 0,
            loading: false,
        }
    }
}

fn root_aurora_data_dir() -> PathBuf {
    modules::browser_engine::aurora_root_data_dir()
}

fn sanitize_export_stem(raw: &str, fallback: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<&str>>()
        .join("_");
    let trimmed = cleaned.trim_matches('_');
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.chars().take(64).collect()
    }
}

fn show_status_toast(ui: &AppWindow, weak: &slint::Weak<AppWindow>, msg: impl Into<String>) {
    let text = msg.into();
    let expected = text.clone();
    ui.set_data_transfer_status(SharedString::from(text));
    let w = weak.clone();
    slint::Timer::single_shot(Duration::from_millis(3200), move || {
        if let Some(u) = w.upgrade() {
            if u.get_data_transfer_status().as_str() == expected.as_str() {
                u.set_data_transfer_status(SharedString::from(""));
            }
        }
    });
}

fn trigger_page_pdf_export(c: &AppCtx, ui: &AppWindow) {
    let Some(tab) = c.tm.active_tab() else {
        return;
    };
    if is_internal_url(&tab.url) {
        show_status_toast(ui, &c.app_weak, "Open a web page first to save as PDF.");
        return;
    }
    let hwnd = resolve_win32_hwnd(ui.window()).unwrap_or(0);
    let default_name = format!("{}.pdf", sanitize_export_stem(&tab.title, "page"));
    let Some(path) = pick_save_file(
        hwnd,
        "Save Page as PDF",
        "PDF Files (*.pdf)\0*.pdf\0All Files (*.*)\0*.*\0\0",
        &default_name,
    ) else {
        return;
    };
    if c.eng.print_page_to_pdf(&tab.id, path) {
        show_status_toast(ui, &c.app_weak, "Generating PDF...");
    } else {
        show_status_toast(ui, &c.app_weak, "Could not start PDF export.");
    }
}

fn trigger_page_screenshot_export(c: &AppCtx, ui: &AppWindow) {
    let Some(tab) = c.tm.active_tab() else {
        return;
    };
    if is_internal_url(&tab.url) {
        show_status_toast(ui, &c.app_weak, "Open a web page first to capture screenshot.");
        return;
    }
    let hwnd = resolve_win32_hwnd(ui.window()).unwrap_or(0);
    let default_name = format!("{}.png", sanitize_export_stem(&tab.title, "screenshot"));
    let Some(path) = pick_save_file(
        hwnd,
        "Save Full-Page Screenshot",
        "PNG Images (*.png)\0*.png\0All Files (*.*)\0*.*\0\0",
        &default_name,
    ) else {
        return;
    };
    if c.eng.capture_page_screenshot(&tab.id, path) {
        show_status_toast(ui, &c.app_weak, "Capturing full-page screenshot...");
    } else {
        show_status_toast(ui, &c.app_weak, "Could not start screenshot capture.");
    }
}

fn sleep_inactive_tabs_now(c: &AppCtx, timeout_secs: u64) -> usize {
    let mut protected = HashSet::new();
    protected.insert("__split_pane__".to_string());
    let targets = c.tm.list_sleepable_tabs(timeout_secs, &protected);
    let mut count = 0usize;
    for tid in targets {
        if c.tm.set_tab_sleeping(&tid, true) {
            c.eng.sleep_tab_browser(&tid);
            count += 1;
        }
    }
    count
}

fn updater_snapshot_to_json(st: &UpdateSnapshot) -> serde_json::Value {
    let phase = match st.phase {
        UpdatePhase::Idle => "idle",
        UpdatePhase::Checking => "checking",
        UpdatePhase::UpToDate => "up_to_date",
        UpdatePhase::Available => "available",
        UpdatePhase::Downloading => "downloading",
        UpdatePhase::ReadyToInstall => "downloaded",
        UpdatePhase::Error => "error",
    };
    serde_json::json!({
        "phase": phase,
        "currentVersion": st.current_version,
        "latestVersion": st.latest_version,
        "releaseName": st.release_title,
        "releaseUrl": st.release_url,
        "assetName": st.asset_name,
        "assetSize": 0,
        "downloadedBytes": 0,
        "progressPercent": st.progress_percent,
        "message": st.status_message,
        "sha256Verified": st.phase == UpdatePhase::ReadyToInstall,
        "downloadedPath": st.downloaded_path.as_ref().map(|p| p.to_string_lossy().to_string()).unwrap_or_default(),
    })
}

fn perform_data_transfer(ctx: &AppCtx, ui: &AppWindow, kind: &str) -> String {
    let hwnd = resolve_win32_hwnd(ui.window()).unwrap_or(0);
    let msg = match kind {
        "import_bookmarks" => {
            match pick_import_file(
                hwnd,
                "Import Bookmarks (HTML / JSON)",
                "Bookmark Files (*.html;*.htm;*.json)\0*.html;*.htm;*.json\0All Files (*.*)\0*.*\0",
            ) {
                Some(path) => match std::fs::read_to_string(&path) {
                    Ok(content) => {
                        let is_json = path
                            .extension()
                            .and_then(|e| e.to_str())
                            .map(|e| e.eq_ignore_ascii_case("json"))
                            .unwrap_or(false)
                            || content.trim_start().starts_with('[')
                            || content.trim_start().starts_with('{');
                        if is_json {
                            match ctx.bs.import_json(&content) {
                                Ok(n) => format!("Imported {} bookmarks from JSON.", n),
                                Err(e) => format!("Bookmark import failed: {}", e),
                            }
                        } else {
                            let n = ctx.bs.import_netscape_html(&content);
                            format!("Imported {} bookmarks from HTML.", n)
                        }
                    }
                    Err(e) => format!("Could not read bookmark file: {}", e),
                },
                None => "Bookmark import canceled.".to_string(),
            }
        }
        "export_bookmarks_html" => {
            match pick_save_file(
                hwnd,
                "Export Bookmarks (Netscape HTML)",
                "HTML Files (*.html)\0*.html\0All Files (*.*)\0*.*\0",
                "bookmarks.html",
            ) {
                Some(path) => {
                    let html = ctx.bs.export_netscape_html();
                    match std::fs::write(&path, html.as_bytes()) {
                        Ok(()) => format!("Exported bookmarks to {}", path.display()),
                        Err(e) => format!("Failed to export bookmarks: {}", e),
                    }
                }
                None => "Bookmark export canceled.".to_string(),
            }
        }
        "export_bookmarks_json" => {
            match pick_save_file(
                hwnd,
                "Export Bookmarks (JSON)",
                "JSON Files (*.json)\0*.json\0All Files (*.*)\0*.*\0",
                "bookmarks.json",
            ) {
                Some(path) => match ctx.bs.export_json() {
                    Ok(json) => match std::fs::write(&path, json.as_bytes()) {
                        Ok(()) => format!("Exported bookmarks to {}", path.display()),
                        Err(e) => format!("Failed to export bookmarks: {}", e),
                    },
                    Err(e) => format!("Failed to serialize bookmarks: {}", e),
                },
                None => "Bookmark export canceled.".to_string(),
            }
        }
        "export_history_json" => {
            match pick_save_file(
                hwnd,
                "Export History (JSON)",
                "JSON Files (*.json)\0*.json\0All Files (*.*)\0*.*\0",
                "history.json",
            ) {
                Some(path) => match ctx.hs.export_json() {
                    Ok(json) => match std::fs::write(&path, json.as_bytes()) {
                        Ok(()) => format!("Exported history to {}", path.display()),
                        Err(e) => format!("Failed to export history: {}", e),
                    },
                    Err(e) => format!("Failed to serialize history: {}", e),
                },
                None => "History export canceled.".to_string(),
            }
        }
        "export_history_csv" => {
            match pick_save_file(
                hwnd,
                "Export History (CSV)",
                "CSV Files (*.csv)\0*.csv\0All Files (*.*)\0*.*\0",
                "history.csv",
            ) {
                Some(path) => {
                    let csv = ctx.hs.export_csv();
                    match std::fs::write(&path, csv.as_bytes()) {
                        Ok(()) => format!("Exported history CSV to {}", path.display()),
                        Err(e) => format!("Failed to export history CSV: {}", e),
                    }
                }
                None => "History CSV export canceled.".to_string(),
            }
        }
        "import_history_json" => {
            match pick_import_file(
                hwnd,
                "Import History (JSON)",
                "JSON Files (*.json)\0*.json\0All Files (*.*)\0*.*\0",
            ) {
                Some(path) => match std::fs::read_to_string(&path) {
                    Ok(content) => match ctx.hs.import_json(&content) {
                        Ok(n) => format!("Imported {} history entries.", n),
                        Err(e) => format!("History import failed: {}", e),
                    },
                    Err(e) => format!("Could not read history file: {}", e),
                },
                None => "History import canceled.".to_string(),
            }
        }
        "import_passwords_csv" => {
            match pick_import_file(
                hwnd,
                "Import Passwords (CSV)",
                "CSV Files (*.csv)\0*.csv\0All Files (*.*)\0*.*\0",
            ) {
                Some(path) => match std::fs::read_to_string(&path) {
                    Ok(content) => match ctx.ps.import_csv(&content) {
                        Ok(res) => format!(
                            "Passwords imported: {} added, {} updated, {} skipped.",
                            res.imported, res.updated, res.skipped
                        ),
                        Err(e) => format!("Password CSV import failed: {}", e),
                    },
                    Err(e) => format!("Could not read password CSV: {}", e),
                },
                None => "Password import canceled.".to_string(),
            }
        }
        "export_passwords_csv" => {
            match pick_save_file(
                hwnd,
                "Export Passwords (CSV)",
                "CSV Files (*.csv)\0*.csv\0All Files (*.*)\0*.*\0",
                "passwords.csv",
            ) {
                Some(path) => match ctx.ps.export_csv() {
                    Ok(csv) => match std::fs::write(&path, csv.as_bytes()) {
                        Ok(()) => format!("Exported passwords to {}", path.display()),
                        Err(e) => format!("Failed to write password CSV: {}", e),
                    },
                    Err(e) => format!("Password export failed: {}", e),
                },
                None => "Password export canceled.".to_string(),
            }
        }
        _ => "Unknown data transfer operation.".to_string(),
    };
    ui.set_data_transfer_status(SharedString::from(msg.as_str()));
    ui.set_settings_status_banner(SharedString::from(msg.as_str()));
    msg
}

impl AppCtx {
    fn ui(&self) -> Option<AppWindow> {
        self.app_weak.upgrade()
    }

    fn refresh_live_extensions(&self) {
        let settings = self.ss.get();
        self.eng
            .set_live_scripts(self.eh.collect_live_scripts(&settings.extension_prefs));
        modules::browser_engine::set_compiled_dnr_rules(self.eh.collect_compiled_dnr_rules());
        let installed_ids: Vec<String> = self
            .eh
            .list_extensions()
            .into_iter()
            .map(|e| e.id)
            .collect();
        self.eng.set_installed_extension_ids(installed_ids);
        self.eng.notify_webstore_tabs_installed();
        self.eng
            .attach_extension_flags(self.eh.cef_extension_flags());
        self.sync_background_worker_host();
    }

    fn open_ext_side_panel(&self, ui: &AppWindow, ext_id: &str, custom_path: Option<&str>) {
        let Some(mut ext) = self.eh.get_extension(ext_id) else {
            return;
        };
        if !ext.enabled {
            self.eh.set_enabled(ext_id, true);
            self.ss.update(|s| {
                s.disabled_extensions.retain(|d| d != ext_id);
            });
            self.refresh_live_extensions();
            ext.enabled = true;
        }
        let rel_path = custom_path
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| ext.manifest.side_panel_rel_path())
            .or_else(|| ext.manifest.popup_rel_path());
        let Some(rel) = rel_path else {
            return;
        };
        let Some(sp_url) = resolve_cef_url_for_extension(ext_id, rel, false) else {
            return;
        };
        let badge_state = self.webui.extension_badge_state(ext_id);
        let icon_img = if !badge_state.icon_data_url.is_empty() {
            decode_data_url_to_slint_image(&badge_state.icon_data_url)
                .or_else(|| load_extension_icon_cached(ext_id, &self.eh, &self.cached_ext_icons))
        } else {
            load_extension_icon_cached(ext_id, &self.eh, &self.cached_ext_icons)
        };
        let monogram = ext
            .manifest
            .name
            .chars()
            .find(|ch| ch.is_alphanumeric())
            .unwrap_or('E')
            .to_uppercase()
            .to_string();

        ui.set_side_panel_ext_id(SharedString::from(ext_id));
        ui.set_side_panel_ext_name(SharedString::from(ext.manifest.name.as_str()));
        ui.set_side_panel_has_icon(icon_img.is_some());
        ui.set_side_panel_icon(icon_img.unwrap_or_default());
        ui.set_side_panel_monogram(SharedString::from(monogram));
        ui.set_side_panel_open(true);

        if let Some(hwnd) = resolve_win32_hwnd(ui.window()) {
            let size = ui.window().size();
            let (_, (spx, spy, spw, sph)) =
                compute_side_panel_rect_for_size(ui, size.width as i32, size.height as i32);
            if self.eng.has_tab_browser("__ext_side_panel__") {
                let _ = self.eng.navigate_existing_tab("__ext_side_panel__", &sp_url);
            } else if !self.eng.has_tab_browser_or_pending("__ext_side_panel__") {
                self.eng
                    .mount_tab_in_hwnd("__ext_side_panel__", hwnd, &sp_url, spx, spy, spw, sph);
            }
        }
        sync_cef_viewport_for_active_tab(ui, &self.tm, &self.eng);
        invalidate_extensions_ui_cache();
        self.sync(ui, false);
    }

    fn close_ext_side_panel(&self, ui: &AppWindow) {
        if ui.get_side_panel_open() || self.eng.has_tab_browser_or_pending("__ext_side_panel__") {
            self.eng.close_tab_browser("__ext_side_panel__");
            ui.set_side_panel_open(false);
            sync_cef_viewport_for_active_tab(ui, &self.tm, &self.eng);
        }
    }

    fn trigger_ext_command(&self, ui: &AppWindow, ext_id: &str, command: &str) {
        if command == "_execute_action" || command == "_execute_browser_action" {
            ui.invoke_open_extension_popup_requested(SharedString::from(ext_id));
            return;
        }
        let (url, title) = self
            .tm
            .active_tab()
            .map(|t| (t.url, t.title))
            .unwrap_or_default();
        self.webui
            .broadcast_ext_command_event(ext_id, command, &url, &title);
    }

    fn sync_background_worker_host(&self) {
        let workers = self.eh.list_background_extensions();
        if workers.is_empty() {
            self.last_bg_signature.borrow_mut().clear();
            if self.eng.has_tab_browser_or_pending("__ext_bg__") {
                self.eng.close_tab_browser("__ext_bg__");
            }
            return;
        }
        let mut sig_parts: Vec<String> = workers
            .iter()
            .map(|(id, _name, spec)| {
                let spec_key = match spec {
                    modules::extension_host::BackgroundSpec::ServiceWorker { path, is_module } => {
                        format!("sw:{}:{}", is_module, path)
                    }
                    modules::extension_host::BackgroundSpec::Scripts { paths } => {
                        format!("mv2:{}", paths.join(","))
                    }
                };
                format!("{}={}", id, spec_key)
            })
            .collect();
        sig_parts.sort();
        let signature = sig_parts.join("|");
        let sig_unchanged = *self.last_bg_signature.borrow() == signature;
        let Some(bg_url) = modules::webui_server::ext_bg_host_url() else {
            return;
        };
        if let Some(ui) = self.ui() {
            if let Some(hwnd) = resolve_win32_hwnd(ui.window()) {
                if self.eng.has_tab_browser("__ext_bg__") {
                    if !sig_unchanged {
                        *self.last_bg_signature.borrow_mut() = signature;
                        let _ = self.eng.navigate_existing_tab("__ext_bg__", &bg_url);
                    }
                } else if !self.eng.has_tab_browser_or_pending("__ext_bg__") {
                    *self.last_bg_signature.borrow_mut() = signature;
                    self.eng.mount_tab_in_hwnd_full(
                        "__ext_bg__",
                        hwnd,
                        &bg_url,
                        0,
                        0,
                        1,
                        1,
                        false,
                        false,
                    );
                }
            }
        }
    }

    fn refresh_download_prefs(&self) {
        let settings = self.ss.get();
        self.eng.set_download_preferences(
            effective_download_dir(&settings),
            settings.ask_where_to_save,
        );
    }

    fn clear_ext_icon_cache(&self, ext_id: Option<&str>) {
        if let Ok(mut map) = self.cached_ext_icons.try_borrow_mut() {
            match ext_id {
                Some(id) => {
                    map.remove(id);
                }
                None => map.clear(),
            }
        }
    }

    fn sync(&self, ui: &AppWindow, force_url_sync: bool) {
        sync_ui_from_state(
            ui,
            &self.tm,
            &self.eh,
            &self.bs,
            &self.hs,
            &self.ss,
            &self.ds,
            &self.eng,
            &self.fc,
            &self.webui,
            &self.active_profile_id.borrow(),
            &self.last_synced_url_tab,
            &self.cached_bg_image,
            &self.cached_ext_icons,
            force_url_sync,
        );
        self.sync_site_data(ui);
        self.sync_reading_list(ui);
    }

    fn sync_reading_list(&self, ui: &AppWindow) {
        let items: Vec<ReadingListItemData> = self
            .rl
            .list()
            .into_iter()
            .map(|e| ReadingListItemData {
                id: SharedString::from(e.id),
                title: SharedString::from(e.title),
                domain: SharedString::from(reading_list_domain(&e.url)),
                url: SharedString::from(e.url),
                read: e.read,
            })
            .collect();
        let unread = items.iter().filter(|i| !i.read).count() as i32;
        ui.set_reading_list_unread_count(unread);
        ui.set_reading_list(ModelRc::from(Rc::new(VecModel::from(items))));
    }

    fn persist_session(&self) {
        if self.ephemeral_session {
            return;
        }
        let _ = self.tm.save_session_to_file(&self.window_session_file);
    }

    fn record_visit_if_allowed(&self, tab_id: &str, url: &str, title: &str) {
        if self.is_incognito_window {
            return;
        }
        if self
            .tm
            .get_tab(tab_id)
            .map(|t| t.is_incognito)
            .unwrap_or(false)
        {
            return;
        }
        self.hs.record_visit(url, title);
    }

    fn nav_and_sync(&self, ui: &AppWindow, tab_id: &str, url: &str, force_remount: bool) {
        if modules::history_store::is_recordable_history_url(url) {
            let current_tab = self.tm.get_tab(tab_id);
            let same_url = current_tab
                .as_ref()
                .map(|t| {
                    modules::history_store::canonical_history_url(&t.url)
                        == modules::history_store::canonical_history_url(url)
                })
                .unwrap_or(false);
            let title = if same_url {
                current_tab.map(|t| t.title).unwrap_or_default()
            } else {
                // Do not attach the previous page's title to the newly navigated URL.
                String::new()
            };
            self.record_visit_if_allowed(tab_id, url, &title);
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
            &self.ds,
            &self.eng,
            &self.fc,
            &self.webui,
            &self.active_profile_id.borrow(),
            &self.last_synced_url_tab,
            &self.cached_bg_image,
            &self.cached_ext_icons,
        );
        if let Some(t) = self.tm.get_tab(tab_id) {
            self.webui
                .broadcast_all_tab_event("updated", &t.url, &t.title, "complete", t.is_incognito);
        }
        self.persist_session();
        self.sync_site_data(ui);
        if ui.get_active_panel() == "site-info" {
            let cur_origin = BrowserEngineModule::origin_key_from_url(url);
            let shown_origin = ui.get_site_info_origin().to_string();
            if cur_origin != shown_origin {
                ui.set_active_panel(SharedString::from(""));
                ui.invoke_panel_changed(SharedString::from(""));
            }
        }
    }

    fn sync_site_data(&self, ui: &AppWindow) {
        if ui.get_active_page_url().as_str() != "aurora://site-data" {
            return;
        }
        #[derive(Default)]
        struct SiteAgg {
            history_count: usize,
            visit_count: u32,
            permission_count: usize,
            protocol_count: usize,
            download_count: usize,
            password_count: usize,
            bookmark_count: usize,
            is_open: bool,
            last_active_unix: u64,
        }

        let mut map: HashMap<String, SiteAgg> = HashMap::new();
        for h in self.hs.list() {
            if let Some(host) = normalize_site_host(&h.url) {
                let agg = map.entry(host).or_default();
                agg.history_count = agg.history_count.saturating_add(1);
                agg.visit_count = agg.visit_count.saturating_add(h.visit_count);
                if h.visited_at_unix > agg.last_active_unix {
                    agg.last_active_unix = h.visited_at_unix;
                }
            }
        }
        let settings = self.ss.get();
        for (origin, rules) in &settings.site_permissions {
            if let Some(host) = normalize_site_host(origin) {
                let agg = map.entry(host).or_default();
                agg.permission_count = agg.permission_count.saturating_add(rules.len().max(1));
            }
        }
        for entry in &settings.external_protocol_allowlist {
            let origin = entry.split('|').next().unwrap_or(entry);
            if let Some(host) = normalize_site_host(origin) {
                let agg = map.entry(host).or_default();
                agg.protocol_count = agg.protocol_count.saturating_add(1);
            }
        }
        for d in self.ds.list() {
            if d.is_incognito {
                continue;
            }
            let h1 = normalize_site_host(&d.url);
            let h2 = normalize_site_host(&d.original_url);
            let mut matched = HashSet::new();
            if let Some(h) = h1 {
                matched.insert(h);
            }
            if let Some(h) = h2 {
                matched.insert(h);
            }
            let ts = d.completed_at_unix.unwrap_or(d.started_at_unix);
            for host in matched {
                let agg = map.entry(host).or_default();
                agg.download_count = agg.download_count.saturating_add(1);
                if ts > agg.last_active_unix {
                    agg.last_active_unix = ts;
                }
            }
        }
        let (pw_counts, vault_unlocked) = self.ps.list_host_counts();
        for (host, count) in pw_counts {
            let agg = map.entry(host).or_default();
            agg.password_count = agg.password_count.saturating_add(count);
        }
        for b in self.bs.list() {
            if let Some(host) = normalize_site_host(&b.url) {
                let agg = map.entry(host).or_default();
                agg.bookmark_count = agg.bookmark_count.saturating_add(1);
                if b.created_at_unix > agg.last_active_unix {
                    agg.last_active_unix = b.created_at_unix;
                }
            }
        }
        for t in self.tm.list_tabs() {
            if t.is_incognito || is_internal_url(&t.url) || t.url.starts_with("about:") {
                continue;
            }
            if let Some(host) = normalize_site_host(&t.url) {
                let agg = map.entry(host).or_default();
                agg.is_open = true;
            }
        }

        let total_sites = map.len() as i32;
        let query = ui.get_site_data_search_query().to_string().trim().to_ascii_lowercase();
        let filter = ui.get_site_data_filter().to_string();
        let sort = ui.get_site_data_sort().to_string();

        let (selected_snapshot, expanded_snapshot, opts) = {
            let mut st = self.site_data_state.borrow_mut();
            st.selected.retain(|h| map.contains_key(h));
            st.expanded.retain(|h| map.contains_key(h));
            (
                st.selected.clone(),
                st.expanded.clone(),
                (
                    st.opt_cookies,
                    st.opt_storage,
                    st.opt_history,
                    st.opt_permissions,
                    st.opt_downloads,
                    st.opt_passwords,
                    st.opt_bookmarks,
                ),
            )
        };

        let mut filtered: Vec<(String, SiteAgg)> = map
            .into_iter()
            .filter(|(host, agg)| {
                if !query.is_empty() && !host.contains(&query) {
                    return false;
                }
                match filter.as_str() {
                    "permissions" => agg.permission_count > 0 || agg.protocol_count > 0,
                    "history" => agg.history_count > 0,
                    "passwords" => agg.password_count > 0,
                    "downloads" => agg.download_count > 0,
                    "open" => agg.is_open,
                    _ => true,
                }
            })
            .collect();

        match sort.as_str() {
            "visits" => filtered.sort_by(|a, b| {
                b.1.visit_count
                    .cmp(&a.1.visit_count)
                    .then_with(|| b.1.last_active_unix.cmp(&a.1.last_active_unix))
                    .then_with(|| a.0.cmp(&b.0))
            }),
            "name" => filtered.sort_by(|a, b| a.0.cmp(&b.0)),
            _ => filtered.sort_by(|a, b| {
                b.1.last_active_unix
                    .cmp(&a.1.last_active_unix)
                    .then_with(|| b.1.is_open.cmp(&a.1.is_open))
                    .then_with(|| b.1.visit_count.cmp(&a.1.visit_count))
                    .then_with(|| a.0.cmp(&b.0))
            }),
        }

        let items: Vec<SiteDataItemData> = filtered
            .into_iter()
            .map(|(host, agg)| {
                let mut parts: Vec<String> = Vec::new();
                if agg.visit_count > 0 {
                    parts.push(format!(
                        "{} {}",
                        agg.visit_count,
                        if agg.visit_count == 1 { "visit" } else { "visits" }
                    ));
                }
                if agg.permission_count > 0 {
                    parts.push(format!(
                        "{} {}",
                        agg.permission_count,
                        if agg.permission_count == 1 { "permission" } else { "permissions" }
                    ));
                }
                if agg.protocol_count > 0 {
                    parts.push(format!(
                        "{} app {}",
                        agg.protocol_count,
                        if agg.protocol_count == 1 { "rule" } else { "rules" }
                    ));
                }
                if agg.download_count > 0 {
                    parts.push(format!(
                        "{} {}",
                        agg.download_count,
                        if agg.download_count == 1 { "download" } else { "downloads" }
                    ));
                }
                if agg.password_count > 0 {
                    parts.push(format!(
                        "{} saved {}",
                        agg.password_count,
                        if agg.password_count == 1 { "login" } else { "logins" }
                    ));
                }
                if agg.bookmark_count > 0 {
                    parts.push(format!(
                        "{} {}",
                        agg.bookmark_count,
                        if agg.bookmark_count == 1 { "bookmark" } else { "bookmarks" }
                    ));
                }
                if agg.is_open {
                    parts.push("Open".to_string());
                }
                let summary_line = if parts.is_empty() {
                    "Site data".to_string()
                } else {
                    parts.join(" · ")
                };
                let monogram = host
                    .strip_prefix("www.")
                    .unwrap_or(&host)
                    .chars()
                    .find(|c| c.is_ascii_alphanumeric())
                    .map(|c| c.to_ascii_uppercase().to_string())
                    .unwrap_or_else(|| "S".to_string());
                let last_active_label = if agg.last_active_unix > 0 {
                    format_relative_time(agg.last_active_unix)
                } else {
                    String::new()
                };
                SiteDataItemData {
                    selected: selected_snapshot.contains(&host),
                    expanded: expanded_snapshot.contains(&host),
                    host: SharedString::from(host),
                    monogram: SharedString::from(monogram),
                    summary_line: SharedString::from(summary_line),
                    history_count: agg.history_count as i32,
                    visit_count: agg.visit_count as i32,
                    permission_count: agg.permission_count as i32,
                    protocol_count: agg.protocol_count as i32,
                    download_count: agg.download_count as i32,
                    password_count: agg.password_count as i32,
                    bookmark_count: agg.bookmark_count as i32,
                    is_open: agg.is_open,
                    last_active_label: SharedString::from(last_active_label),
                }
            })
            .collect();

        ui.set_site_data_items(ModelRc::new(VecModel::from(items)));
        ui.set_site_data_total_count(total_sites);
        ui.set_site_data_selected_count(selected_snapshot.len() as i32);
        ui.set_site_data_vault_unlocked(vault_unlocked);
        ui.set_site_data_opt_cookies(opts.0);
        ui.set_site_data_opt_storage(opts.1);
        ui.set_site_data_opt_history(opts.2);
        ui.set_site_data_opt_permissions(opts.3);
        ui.set_site_data_opt_downloads(opts.4);
        ui.set_site_data_opt_passwords(opts.5);
        ui.set_site_data_opt_bookmarks(opts.6);
    }

    #[allow(clippy::too_many_arguments)]
    fn delete_site_data_for_hosts(
        &self,
        hosts: &[String],
        clear_cookies: bool,
        clear_storage: bool,
        clear_history: bool,
        clear_permissions: bool,
        clear_protocols: bool,
        clear_downloads: bool,
        clear_passwords: bool,
        clear_bookmarks: bool,
    ) -> String {
        let mut valid_hosts = Vec::new();
        let mut seen = HashSet::new();
        for raw in hosts {
            if let Some(h) = normalize_site_host(raw) {
                if seen.insert(h.clone()) {
                    valid_hosts.push(h);
                }
            }
        }
        if valid_hosts.is_empty() {
            return "Enter a valid domain name (no wildcards or internal URLs).".to_string();
        }

        let mut summary = Vec::new();
        if clear_cookies || clear_storage {
            // Preserve custom-port origins (e.g. http://localhost:3000) alongside bare hosts.
            let target_set: HashSet<String> = valid_hosts.iter().cloned().collect();
            let mut origin_targets: Vec<String> = valid_hosts.clone();
            let mut push_if_match = |raw: &str| {
                if let Some(h) = normalize_site_host(raw) {
                    if target_set.contains(&h) {
                        let o = BrowserEngineModule::origin_key_from_url(raw);
                        if !o.is_empty() && !o.contains('*') && (o.starts_with("http://") || o.starts_with("https://")) {
                            origin_targets.push(o);
                        }
                    }
                }
            };
            for h in self.hs.list() {
                push_if_match(&h.url);
            }
            let st_snap = self.ss.get();
            for origin in st_snap.site_permissions.keys() {
                push_if_match(origin);
            }
            for entry in &st_snap.external_protocol_allowlist {
                push_if_match(entry.split('|').next().unwrap_or(entry));
            }
            for d in self.ds.list() {
                if !d.is_incognito {
                    push_if_match(&d.url);
                    push_if_match(&d.original_url);
                }
            }
            for b in self.bs.list() {
                push_if_match(&b.url);
            }
            for t in self.tm.list_tabs() {
                if !t.is_incognito && !is_internal_url(&t.url) {
                    push_if_match(&t.url);
                }
            }
            self.eng
                .clear_site_categories(&origin_targets, clear_cookies, clear_storage);
            if clear_cookies {
                summary.push("cookies".to_string());
            }
            if clear_storage {
                summary.push("storage".to_string());
            }
        }
        if clear_history {
            let n = self.hs.remove_by_hosts(&valid_hosts);
            if n > 0 {
                summary.push(format!("{} history", n));
            }
        }
        if clear_permissions || clear_protocols {
            if clear_permissions {
                self.eng.reset_hosts_permissions(&valid_hosts);
            }
            let (rp, ra) =
                self.ss
                    .remove_site_rules_for_hosts(&valid_hosts, clear_permissions, clear_protocols);
            let updated = self.ss.get();
            if clear_permissions {
                self.eng.set_site_permissions(updated.site_permissions);
                if rp > 0 {
                    summary.push(format!("{} permission rules", rp));
                }
            }
            if clear_protocols {
                self.eng
                    .set_external_protocol_allowlist(updated.external_protocol_allowlist);
                if ra > 0 {
                    summary.push(format!("{} app rules", ra));
                }
            }
        }
        if clear_downloads {
            let n = self.ds.remove_by_hosts(&valid_hosts);
            if n > 0 {
                summary.push(format!("{} download records", n));
            }
        }
        let mut pw_note = String::new();
        if clear_passwords {
            match self.ps.delete_by_hosts(&valid_hosts) {
                Ok(n) if n > 0 => summary.push(format!("{} logins", n)),
                Ok(_) => {}
                Err(e) => pw_note = format!(" (passwords skipped: {})", e),
            }
        }
        if clear_bookmarks {
            let n = self.bs.remove_by_hosts(&valid_hosts);
            if n > 0 {
                summary.push(format!("{} bookmarks", n));
            }
        }

        let target_label = if valid_hosts.len() == 1 {
            valid_hosts[0].clone()
        } else {
            format!("{} sites", valid_hosts.len())
        };
        if summary.is_empty() {
            format!("No matching records removed for {}{}.", target_label, pw_note)
        } else {
            format!(
                "Cleared {} for {}{}.",
                summary.join(", "),
                target_label,
                pw_note
            )
        }
    }
}

fn is_http_origin(origin: &str) -> bool {
    !origin.is_empty() && (origin.starts_with("http://") || origin.starts_with("https://"))
}

fn origin_display_host(origin: &str) -> String {
    origin
        .split_once("://")
        .map(|(_, rest)| rest.to_string())
        .unwrap_or_else(|| origin.to_string())
}

fn normalize_perm_decision(decision: &str) -> &'static str {
    match decision {
        "allow" => "allow",
        "block" => "block",
        _ => "ask",
    }
}

fn set_site_info_perm_ui(ui: &AppWindow, perm_key: &str, value: &str) {
    let ss_val = SharedString::from(normalize_perm_decision(value));
    match perm_key {
        "camera" => ui.set_site_info_perm_camera(ss_val),
        "microphone" => ui.set_site_info_perm_mic(ss_val),
        "geolocation" => ui.set_site_info_perm_location(ss_val),
        "notifications" => ui.set_site_info_perm_notifications(ss_val),
        "clipboard" => ui.set_site_info_perm_clipboard(ss_val),
        "multiple_downloads" => ui.set_site_info_perm_downloads(ss_val),
        _ => {}
    }
}

fn sync_site_info_perms_ui(ui: &AppWindow, perms: &HashMap<String, String>) {
    const KEYS: [&str; 6] = [
        "camera",
        "microphone",
        "geolocation",
        "notifications",
        "clipboard",
        "multiple_downloads",
    ];
    for key in KEYS {
        let val = perms.get(key).map(|v| v.as_str()).unwrap_or("ask");
        set_site_info_perm_ui(ui, key, val);
    }
}

fn decoded_rgba_to_slint(raw: DecodedRgba) -> Option<slint::Image> {
    if raw.width == 0 || raw.height == 0 || raw.pixels.is_empty() {
        return None;
    }
    let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
        &raw.pixels,
        raw.width,
        raw.height,
    );
    Some(slint::Image::from_rgba8(buf))
}

fn sync_site_media_ui(ui: &AppWindow, state: &SiteMediaState) {
    let filter = state.filter.as_str();
    let rows: Vec<PageMediaItemData> = state
        .items
        .iter()
        .filter(|it| match filter {
            "image" => it.kind == "image",
            "file" => it.kind != "image",
            _ => true,
        })
        .map(|it| {
            let (has_thumb, thumb) = match &it.thumb {
                Some(img) => (true, img.clone()),
                None => (false, slint::Image::default()),
            };
            PageMediaItemData {
                kind: SharedString::from(it.kind.as_str()),
                url: SharedString::from(it.url.as_str()),
                title: SharedString::from(it.title.as_str()),
                source: SharedString::from(it.source.as_str()),
                dimensions: SharedString::from(format_dimensions(it.width, it.height)),
                format: SharedString::from(it.format.as_str()),
                size_label: SharedString::from(
                    it.size_bytes.map(format_compact_bytes).unwrap_or_default(),
                ),
                has_thumb,
                thumb,
            }
        })
        .collect();
    ui.set_site_info_image_count(state.image_count as i32);
    ui.set_site_info_file_count(state.file_count as i32);
    ui.set_site_info_media_loading(state.loading);
    ui.set_site_info_media_items(ModelRc::new(VecModel::from(rows)));
}

fn trigger_site_details_scan(c: &AppCtx, ui: &AppWindow, tab_id: &str, url: &str, is_internal: bool) {
    let _req_id = c.site_media_request_id.fetch_add(1, Ordering::Relaxed) + 1;
    if let Ok(mut q) = c.site_media_updates.lock() {
        q.clear();
    }
    let fallback_title = c
        .tm
        .get_tab(tab_id)
        .map(|t| t.title)
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_default();
    ui.set_site_info_has_preview(false);
    ui.set_site_info_preview_image(slint::Image::default());
    ui.set_site_info_page_title(SharedString::from(fallback_title));
    ui.set_site_info_page_desc(SharedString::from(""));
    {
        let mut st = c.site_media_state.borrow_mut();
        st.active_tab_id = tab_id.to_string();
        st.active_url = url.to_string();
        st.items.clear();
        st.image_count = 0;
        st.file_count = 0;
        st.loading = !is_internal;
        sync_site_media_ui(ui, &st);
    }
    if !is_internal && !tab_id.is_empty() {
        let _ = c.eng.inspect_site_details(tab_id);
    }
}

fn apply_site_details_raw(c: &AppCtx, ui: &AppWindow, raw: SiteDetailsRaw) {
    if ui.get_active_panel() != "site-info" {
        return;
    }
    let expected_tab = c.site_info_target.borrow().0.clone();
    if expected_tab.is_empty() || raw.tab_id != expected_tab {
        return;
    }
    let req_id = c.site_media_request_id.fetch_add(1, Ordering::Relaxed) + 1;
    if let Ok(mut q) = c.site_media_updates.lock() {
        q.clear();
    }
    let short_desc = {
        let d = raw.description.trim();
        if d.chars().count() > 135 {
            let mut s: String = d.chars().take(134).collect();
            s.push('…');
            s
        } else {
            d.to_string()
        }
    };
    if !raw.title.trim().is_empty() {
        ui.set_site_info_page_title(SharedString::from(raw.title.trim()));
    }
    ui.set_site_info_page_desc(SharedString::from(short_desc));

    let valid_items: Vec<_> = raw
        .items
        .into_iter()
        .filter(|it| is_displayable_media_url(&it.url))
        .collect();
    let img_count = raw.image_count.max(
        valid_items.iter().filter(|it| it.kind == "image").count(),
    );
    let file_count = raw.file_count.max(
        valid_items.iter().filter(|it| it.kind != "image").count(),
    );
    let resolved: Vec<ResolvedSiteMediaItem> = valid_items
        .iter()
        .map(|it| ResolvedSiteMediaItem {
            kind: if it.kind.is_empty() {
                "image".to_string()
            } else {
                it.kind.clone()
            },
            url: it.url.clone(),
            title: derive_media_title(it),
            source: short_display_source(&it.url),
            width: if it.width > 0 { it.width } else { it.rendered_w },
            height: if it.height > 0 { it.height } else { it.rendered_h },
            format: infer_media_format(&it.url, &it.format, None),
            size_bytes: None,
            thumb: None,
        })
        .collect();

    {
        let mut st = c.site_media_state.borrow_mut();
        st.active_tab_id = raw.tab_id.clone();
        if !raw.page_url.is_empty() {
            st.active_url = raw.page_url.clone();
        }
        st.items = resolved;
        st.image_count = img_count;
        st.file_count = file_count;
        st.loading = false;
        sync_site_media_ui(ui, &st);
    }

    let referer = if !raw.page_url.is_empty() {
        raw.page_url
    } else {
        c.site_info_target.borrow().1.clone()
    };
    spawn_site_media_worker(
        req_id,
        c.site_media_request_id.clone(),
        c.site_media_updates.clone(),
        referer,
        raw.preview_url,
        valid_items,
    );
}

fn populate_site_info_ui(
    c: &AppCtx,
    ui: &AppWindow,
    tab_id: &str,
    url: &str,
    is_incognito: bool,
) {
    let is_internal = !tab_uses_cef(url, &c.eng);
    let origin = if is_internal {
        String::new()
    } else {
        BrowserEngineModule::origin_key_from_url(url)
    };
    let host = if is_internal || origin.is_empty() {
        "Aurora Browser".to_string()
    } else {
        origin_display_host(&origin)
    };
    let perms = if !is_internal && is_http_origin(&origin) {
        c.eng.get_origin_permissions(is_incognito, &origin)
    } else {
        HashMap::new()
    };
    *c.site_info_target.borrow_mut() = (tab_id.to_string(), url.to_string(), is_incognito);
    ui.set_site_info_origin(SharedString::from(origin));
    ui.set_site_info_host(SharedString::from(host));
    ui.set_site_info_is_internal(is_internal);
    ui.set_site_info_is_secure(url.starts_with("https://"));
    ui.set_site_info_is_incognito(is_incognito);
    sync_site_info_perms_ui(ui, &perms);
    ui.set_site_info_status_note(SharedString::from(""));
    ui.set_site_info_needs_reload(false);
    ui.set_site_info_tab(SharedString::from("overview"));
    ui.set_site_info_media_filter(SharedString::from("all"));
    c.site_media_state.borrow_mut().filter = "all".to_string();
    trigger_site_details_scan(c, ui, tab_id, url, is_internal);
    ui.set_active_panel(SharedString::from("site-info"));
    ui.invoke_panel_changed(SharedString::from("site-info"));
}

fn is_safe_openable_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    !(lower.starts_with("javascript:") || lower.starts_with("vbscript:"))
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

#[cfg(target_os = "windows")]
fn apply_window_corner_radius(
    hwnd: isize,
    rounded: bool,
    radius_logical: f32,
    scale: f32,
    w_px: i32,
    h_px: i32,
) {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Gdi::{CreateRoundRectRgn, DeleteObject, SetWindowRgn, HGDIOBJ};

    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: HWND,
            dw_attribute: u32,
            pv_attribute: *const c_void,
            cb_attribute: u32,
        ) -> i32;
    }

    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWCP_DONOTROUND: u32 = 1;
    const DWMWCP_ROUND: u32 = 2;
    const DWMWA_COLOR_NONE: u32 = 0xFFFFFFFE;

    thread_local! {
        static DWM_ROUND_SUPPORTED: RefCell<Option<bool>> = RefCell::new(None);
        static LAST_DWM_STATE: RefCell<HashMap<isize, bool>> = RefCell::new(HashMap::new());
        static LAST_RGN_STATE: RefCell<HashMap<isize, (bool, i32, i32, i32)>> =
            RefCell::new(HashMap::new());
    }

    if hwnd == 0 {
        return;
    }

    // Prefer native Windows 11 DWM rounded corners (hardware anti-aliased + native shadow).
    let dwm_known_unsupported = DWM_ROUND_SUPPORTED.with(|s| *s.borrow()) == Some(false);
    if !dwm_known_unsupported {
        let same_dwm = LAST_DWM_STATE.with(|m| m.borrow().get(&hwnd).copied() == Some(rounded));
        if same_dwm && DWM_ROUND_SUPPORTED.with(|s| *s.borrow()) == Some(true) {
            return;
        }
        let pref: u32 = if rounded {
            DWMWCP_ROUND
        } else {
            DWMWCP_DONOTROUND
        };
        let hr = unsafe {
            DwmSetWindowAttribute(
                hwnd as HWND,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&pref as *const u32).cast::<c_void>(),
                std::mem::size_of::<u32>() as u32,
            )
        };
        if hr == 0 {
            // Suppress extra OS frame stroke so only Slint's theme-matched hairline border renders.
            let border_color: u32 = DWMWA_COLOR_NONE;
            unsafe {
                let _ = DwmSetWindowAttribute(
                    hwnd as HWND,
                    DWMWA_BORDER_COLOR,
                    (&border_color as *const u32).cast::<c_void>(),
                    std::mem::size_of::<u32>() as u32,
                );
            }
            DWM_ROUND_SUPPORTED.with(|s| *s.borrow_mut() = Some(true));
            LAST_DWM_STATE.with(|m| {
                m.borrow_mut().insert(hwnd, rounded);
            });
            return;
        }
        DWM_ROUND_SUPPORTED.with(|s| *s.borrow_mut() = Some(false));
    }

    // Windows 10 fallback: clip the top-level HWND to a rounded rectangle when restored.
    let r_px = (radius_logical.max(0.0) * scale.max(1.0)).round() as i32;
    let cw = w_px.max(1);
    let ch = h_px.max(1);
    let next_state = (rounded, cw, ch, r_px);
    let unchanged = LAST_RGN_STATE.with(|m| m.borrow().get(&hwnd).copied() == Some(next_state));
    if unchanged {
        return;
    }
    LAST_RGN_STATE.with(|m| {
        m.borrow_mut().insert(hwnd, next_state);
    });
    unsafe {
        if rounded && r_px > 0 {
            let diam = r_px.saturating_mul(2).min(cw).min(ch);
            let rgn = CreateRoundRectRgn(0, 0, cw.saturating_add(1), ch.saturating_add(1), diam, diam);
            if !rgn.is_null() && SetWindowRgn(hwnd as HWND, rgn, 1) == 0 {
                DeleteObject(rgn as HGDIOBJ);
            }
        } else {
            SetWindowRgn(hwnd as HWND, std::ptr::null_mut(), 1);
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn apply_window_corner_radius(
    _hwnd: isize,
    _rounded: bool,
    _radius_logical: f32,
    _scale: f32,
    _w_px: i32,
    _h_px: i32,
) {
}

fn sync_window_corner_radius(ui: &AppWindow, override_size: Option<(i32, i32)>) {
    if let Some(hwnd) = resolve_win32_hwnd(ui.window()) {
        let rounded = !ui.get_is_maximized() && !ui.get_is_fullscreen();
        let scale = ui.window().scale_factor().max(1.0);
        let (w_px, h_px) = override_size.unwrap_or_else(|| {
            let sz = ui.window().size();
            (sz.width as i32, sz.height as i32)
        });
        apply_window_corner_radius(hwnd, rounded, ui.get_window_radius(), scale, w_px, h_px);
    }
}

#[cfg(target_os = "windows")]
fn monitor_work_area_for_hwnd(hwnd: isize) -> Option<(i32, i32, i32, i32)> {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    unsafe {
        let hmon = MonitorFromWindow(hwnd as HWND, MONITOR_DEFAULTTONEAREST);
        if hmon.is_null() {
            return None;
        }
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(hmon, &mut info) != 0 {
            let r = info.rcWork;
            Some((
                r.left,
                r.top,
                (r.right - r.left).max(680),
                (r.bottom - r.top).max(460),
            ))
        } else {
            None
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn monitor_work_area_for_hwnd(_hwnd: isize) -> Option<(i32, i32, i32, i32)> {
    None
}

fn chrome_top_inset_logical(ui: &AppWindow) -> f32 {
    if ui.get_is_fullscreen() {
        0.0
    } else {
        76.0
            + if ui.get_show_bookmarks_bar() { 30.0 } else { 0.0 }
            + if ui.get_find_bar_open() { 38.0 } else { 0.0 }
    }
}

fn chrome_left_inset_logical(ui: &AppWindow) -> f32 {
    if !ui.get_is_fullscreen() && ui.get_vertical_tabs() {
        224.0
    } else {
        0.0
    }
}

fn compute_side_panel_rect_for_size(
    ui: &AppWindow,
    win_w: i32,
    win_h: i32,
) -> (bool, (i32, i32, i32, i32)) {
    if !ui.get_side_panel_open() {
        return (false, (0, 0, 280, 160));
    }
    let scale = ui.window().scale_factor().max(1.0);
    let header_logical = chrome_top_inset_logical(ui);
    let top_offset = (header_logical * scale).round() as i32;
    let border_logical = if ui.get_is_maximized() || ui.get_is_fullscreen() {
        0.0
    } else {
        5.0
    };
    let border_px = (border_logical * scale).round() as i32;
    let sp_w_logical = ui.get_side_panel_width().clamp(280.0, 620.0);
    let sp_w_px = (sp_w_logical * scale).round() as i32;
    let panel_header_px = (40.0 * scale).round() as i32;
    let sp_x = (win_w - border_px - sp_w_px).max(border_px);
    let sp_y = top_offset + panel_header_px;
    let sp_h = (win_h - sp_y - border_px).max(120);
    (true, (sp_x, sp_y, sp_w_px, sp_h))
}

fn compute_viewport_layout_rects_for_size(
    ui: &AppWindow,
    win_w: i32,
    win_h: i32,
) -> ((i32, i32, i32, i32), (i32, i32, i32, i32)) {
    let scale = ui.window().scale_factor().max(1.0);
    let header_logical = chrome_top_inset_logical(ui);
    let top_offset = (header_logical * scale).round() as i32;
    let left_offset = (chrome_left_inset_logical(ui) * scale).round() as i32;
    let border_logical = if ui.get_is_maximized() || ui.get_is_fullscreen() {
        0.0
    } else {
        5.0
    };
    let border_px = (border_logical * scale).round() as i32;
    let side_panel_deduct = if ui.get_side_panel_open() {
        let sp_w_px = (ui.get_side_panel_width().clamp(280.0, 620.0) * scale).round() as i32;
        let sp_divider_px = (4.0 * scale).round() as i32;
        sp_w_px + sp_divider_px
    } else {
        0
    };
    let inner_w = (win_w - border_px * 2 - left_offset - side_panel_deduct).max(200);
    let primary_x = border_px + left_offset;
    let content_h = (win_h - top_offset - border_px).max(160);

    if ui.get_split_tabs_enabled() {
        let divider_px = (2.0 * scale).round() as i32;
        let available = (inner_w - divider_px).max(2);
        let primary_w = if available >= 360 {
            (available / 2).max(180).min(available - 180)
        } else {
            (available / 2).max(1)
        };
        let split_x = primary_x + primary_w + divider_px;
        let split_w = (available - primary_w).max(1);
        let split_bar_h = (38.0 * scale).round() as i32;
        let split_y = top_offset + split_bar_h;
        let split_h = (win_h - split_y - border_px).max(160);
        (
            (primary_x, top_offset, primary_w, content_h),
            (split_x, split_y, split_w, split_h),
        )
    } else {
        (
            (primary_x, top_offset, inner_w, content_h),
            (primary_x, top_offset, 200, 160),
        )
    }
}

fn percent_decode_url_param(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hi = (bytes[i + 1] as char).to_digit(16);
                let lo = (bytes[i + 2] as char).to_digit(16);
                if let (Some(h), Some(l)) = (hi, lo) {
                    out.push(((h << 4) | l) as u8);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

fn build_command_palette_items(
    query: &str,
    tm: &TabManagerModule,
    bs: &BookmarkStoreModule,
) -> Vec<CommandPaletteItemData> {
    let q = query.trim().to_ascii_lowercase();
    let mut items: Vec<CommandPaletteItemData> = Vec::new();
    let matches_q = |text: &str, sub: &str| -> bool {
        if q.is_empty() {
            return true;
        }
        text.to_ascii_lowercase().contains(&q) || sub.to_ascii_lowercase().contains(&q)
    };

    // 1. Open tabs
    for tab in tm.list_tabs() {
        if matches_q(&tab.title, &tab.url) {
            items.push(CommandPaletteItemData {
                id: SharedString::from(format!("tab:{}", tab.id)),
                kind: SharedString::from("tab"),
                title: SharedString::from(tab.title.as_str()),
                subtitle: SharedString::from(tab.url.as_str()),
                shortcut: SharedString::from("Tab"),
            });
            if items.len() >= 10 {
                break;
            }
        }
    }

    // 2. Built-in browser commands
    let commands: &[(&str, &str, &str, &str)] = &[
        ("new-tab", "New Tab", "Open a fresh browser tab", "Ctrl+T"),
        ("toggle-vertical-tabs", "Toggle Vertical Tabs", "Switch between horizontal and sidebar tabs", "Ctrl+Shift+V"),
        ("toggle-bookmarks-bar", "Toggle Bookmarks Bar", "Show or hide the bookmarks bar", "Ctrl+Shift+B"),
        ("task-manager", "Open Browser Task Manager", "Inspect tab RAM, CPU & extensions", "Shift+Esc"),
        ("translate-page", "Translate Current Page", "Translate page via free Google Translate", "Alt+T"),
        ("share-qr", "Share Page QR Code", "Generate offline QR code for this page", "Alt+Shift+Q"),
        ("reader-mode", "Toggle Reading Mode", "Clean article view with Read Aloud TTS", "Ctrl+Alt+R"),
        ("toggle-force-dark", "Toggle Force Dark Mode", "Auto-dark websites without a dark theme", "Theme"),
        ("print", "Print Page", "Open print dialog or save as PDF", "Ctrl+P"),
        ("split-view", "Toggle Split View", "View two tabs side by side", "Split"),
        ("sleep-tabs", "Sleep Inactive Tabs", "Free memory from background tabs", "Memory"),
        ("settings", "Open Settings", "Configure privacy, appearance & system", "Ctrl+,"),
        ("downloads", "Open Downloads", "View recent & active downloads", "Ctrl+J"),
        ("history", "Open History", "Browse visited pages", "Ctrl+H"),
        ("bookmarks", "Open Bookmarks", "Manage saved bookmarks", "Ctrl+Shift+O"),
        ("extensions", "Open Extensions", "Manage installed extensions", "Add-ons"),
        ("incognito-window", "New Incognito Window", "Browse privately without saving history", "Ctrl+Shift+N"),
    ];
    for (cid, title, sub, sc) in commands {
        if matches_q(title, sub) {
            items.push(CommandPaletteItemData {
                id: SharedString::from(format!("cmd:{cid}")),
                kind: SharedString::from("command"),
                title: SharedString::from(*title),
                subtitle: SharedString::from(*sub),
                shortcut: SharedString::from(*sc),
            });
        }
    }

    // 3. Saved bookmarks
    for bm in bs.list() {
        if matches_q(&bm.title, &bm.url) {
            items.push(CommandPaletteItemData {
                id: SharedString::from(format!("bm:{}", bm.url)),
                kind: SharedString::from("bookmark"),
                title: SharedString::from(if bm.title.is_empty() { bm.url.as_str() } else { bm.title.as_str() }),
                subtitle: SharedString::from(bm.url.as_str()),
                shortcut: SharedString::from("Bookmark"),
            });
            if items.len() >= 28 {
                break;
            }
        }
    }

    // 4. Direct URL or web search fallback when user types a query
    let raw = query.trim();
    if !raw.is_empty() {
        let looks_like_url = raw.starts_with("http://")
            || raw.starts_with("https://")
            || raw.starts_with("aurora://")
            || (raw.contains('.') && !raw.contains(' '));
        let target_url = if raw.starts_with("http://")
            || raw.starts_with("https://")
            || raw.starts_with("aurora://")
        {
            raw.to_string()
        } else if looks_like_url {
            format!("https://{raw}")
        } else {
            format!("https://duckduckgo.com/?q={}", encode_query_component(raw))
        };
        items.push(CommandPaletteItemData {
            id: SharedString::from(format!("nav:{target_url}")),
            kind: SharedString::from(if looks_like_url { "url" } else { "search" }),
            title: SharedString::from(if looks_like_url {
                format!("Open {target_url}")
            } else {
                format!("Search web for \"{raw}\"")
            }),
            subtitle: SharedString::from(target_url),
            shortcut: SharedString::from("Enter"),
        });
    }

    items.truncate(32);
    items
}

fn translate_active_page(ui: &AppWindow, c: &AppCtx) {
    let Some(tab) = c.tm.active_tab() else {
        return;
    };
    let cur = tab.url.trim();
    if cur.is_empty() || is_internal_url(cur) {
        return;
    }
    if cur.starts_with("https://translate.google.com/translate") {
        if let Some(q_idx) = cur.find('?') {
            for pair in cur[q_idx + 1..].split('&') {
                if let Some(val) = pair.strip_prefix("u=") {
                    let orig = percent_decode_url_param(val);
                    if orig.starts_with("http://") || orig.starts_with("https://") {
                        ui.invoke_navigate_requested(SharedString::from(orig));
                        return;
                    }
                }
            }
        }
    }
    let lang_raw = c.ss.get().translate_target_lang;
    let lang = if lang_raw.trim().is_empty() {
        "en".to_string()
    } else {
        lang_raw.trim().to_string()
    };
    let target = format!(
        "https://translate.google.com/translate?sl=auto&tl={}&u={}",
        encode_query_component(&lang),
        encode_query_component(cur)
    );
    ui.invoke_navigate_requested(SharedString::from(target));
}

fn open_qr_share_panel(ui: &AppWindow, c: &AppCtx) {
    let Some(tab) = c.tm.active_tab() else {
        return;
    };
    let url = tab.url.trim().to_string();
    let title = tab.title.trim().to_string();
    ui.set_qr_share_url(SharedString::from(url.as_str()));
    ui.set_qr_share_title(SharedString::from(title.as_str()));
    ui.set_qr_share_status(SharedString::from(""));
    if url.is_empty() || is_internal_url(&url) {
        ui.set_qr_share_has_image(false);
        ui.set_qr_share_status(SharedString::from("Open a web page to generate a QR code."));
    } else if let Some((w, h, rgba)) = qr_code::encode_url_to_rgba(&url, 220) {
        let buf = SharedPixelBuffer::clone_from_slice(&rgba, w, h);
        ui.set_qr_share_image(Image::from_rgba8(buf));
        ui.set_qr_share_has_image(true);
    } else {
        ui.set_qr_share_has_image(false);
        ui.set_qr_share_status(SharedString::from("URL is too long for an offline QR code."));
    }
    c.eng.set_ui_holds_focus(true);
    c.eng.focus_parent_window();
    ui.set_active_panel(SharedString::from("qr-share"));
    ui.invoke_panel_changed(SharedString::from("qr-share"));
    sync_cef_viewport_for_active_tab(ui, &c.tm, &c.eng);
}

fn compute_viewport_layout_rects(ui: &AppWindow) -> ((i32, i32, i32, i32), (i32, i32, i32, i32)) {
    let size = ui.window().size();
    compute_viewport_layout_rects_for_size(ui, size.width as i32, size.height as i32)
}

fn compute_inscribed_cutout_rect(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    scale: f32,
) -> Option<(i32, i32, i32, i32, i32)> {
    if w <= 1.0 || h <= 1.0 {
        return None;
    }
    let s = scale.max(1.0);
    let left = (x * s).ceil() as i32;
    let top = (y * s).ceil() as i32;
    let right = ((x + w) * s).floor() as i32;
    let bottom = ((y + h) * s).floor() as i32;
    let iw = right - left;
    let ih = bottom - top;
    if iw <= 1 || ih <= 1 {
        return None;
    }
    let ir = (r.max(0.0) * s).floor() as i32;
    Some((left, top, iw, ih, ir.clamp(0, iw.min(ih) / 2)))
}

fn compute_popup_cutout(ui: &AppWindow) -> Option<(i32, i32, i32, i32, i32)> {
    if ui.get_active_panel().is_empty() {
        return None;
    }
    compute_inscribed_cutout_rect(
        ui.get_popup_rect_x(),
        ui.get_popup_rect_y(),
        ui.get_popup_rect_w(),
        ui.get_popup_rect_h(),
        ui.get_popup_rect_r(),
        ui.window().scale_factor(),
    )
}

#[cfg(target_os = "windows")]
fn is_vk_down(vk: u16) -> bool {
    unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(vk as i32) < 0 }
}

#[cfg(not(target_os = "windows"))]
fn is_vk_down(_vk: u16) -> bool {
    false
}

#[cfg(target_os = "windows")]
fn cursor_client_pos(hwnd: isize) -> Option<(i32, i32)> {
    use windows_sys::Win32::Foundation::{HWND, POINT};
    use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
    if hwnd == 0 {
        return None;
    }
    let mut pt = POINT { x: 0, y: 0 };
    unsafe {
        if GetCursorPos(&mut pt) == 0 {
            return None;
        }
        if ScreenToClient(hwnd as HWND, &mut pt) == 0 {
            return None;
        }
    }
    Some((pt.x, pt.y))
}

#[cfg(not(target_os = "windows"))]
fn cursor_client_pos(_hwnd: isize) -> Option<(i32, i32)> {
    None
}

fn is_dismissible_context_panel(panel: &str) -> bool {
    matches!(
        panel,
        "page-menu"
            | "tab-menu"
            | "tab-group-menu"
            | "tab-groups"
            | "url-menu"
            | "reload-menu"
            | "menu"
            | "site-info"
            | "users"
            | "omnibox"
            | "tab-manager"
            | "extensions"
            | "ext-installed"
            | "ext-popup"
            | "downloads"
            | "media-hub"
            | "reading-list"
            | "passwords"
            | "save-login"
            | "history"
            | "customize"
    )
}

fn is_toolbar_anchored_panel(panel: &str) -> bool {
    matches!(
        panel,
        "tab-menu"
            | "tab-group-menu"
            | "tab-groups"
            | "url-menu"
            | "reload-menu"
            | "menu"
            | "site-info"
            | "users"
            | "omnibox"
            | "tab-manager"
            | "extensions"
            | "ext-installed"
            | "ext-popup"
            | "downloads"
            | "media-hub"
            | "reading-list"
            | "passwords"
            | "save-login"
            | "history"
    )
}

fn compute_dir_size_capped(root: &std::path::Path, max_entries: usize) -> u64 {
    let mut total: u64 = 0;
    let mut seen: usize = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > max_entries {
                return total;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                stack.push(entry.path());
            } else {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

fn format_ext_byte_size(bytes: u64) -> String {
    if bytes == 0 {
        return "—".to_string();
    }
    let kb = bytes as f64 / 1024.0;
    if kb < 1024.0 {
        return format!("{:.0} KB", kb.max(1.0));
    }
    let mb = kb / 1024.0;
    if mb < 1024.0 {
        return format!("{:.1} MB", mb);
    }
    format!("{:.2} GB", mb / 1024.0)
}

fn humanize_extension_permissions(perms: &[String], hosts: &[String]) -> String {
    let mut lines: Vec<String> = Vec::new();
    let has_all_hosts = hosts
        .iter()
        .chain(perms.iter())
        .any(|p| p == "<all_urls>" || p == "*://*/*" || p == "http://*/*" || p == "https://*/*");
    if has_all_hosts {
        lines.push("• Read and change all your data on all websites".to_string());
    }
    for p in perms {
        let desc = match p.as_str() {
            "tabs" => Some("Read your browsing activity and open tabs"),
            "activeTab" => Some("Read and change data on the active tab when you click the icon"),
            "storage" => Some("Store extension settings and local data"),
            "unlimitedStorage" => Some("Store an unlimited amount of local data"),
            "scripting" => Some("Inject scripts and styles into allowed websites"),
            "contextMenus" => Some("Add items to the browser right-click menu"),
            "cookies" => Some("Read and modify cookies on allowed websites"),
            "bookmarks" => Some("Read and change your bookmarks"),
            "history" => Some("Read and change your browsing history"),
            "downloads" => Some("Manage and download files"),
            "notifications" => Some("Display desktop notifications"),
            "clipboardRead" => Some("Read data you copy and paste"),
            "clipboardWrite" => Some("Modify data you copy and paste"),
            "webRequest" | "webRequestBlocking" => Some("Inspect and modify network requests"),
            "declarativeNetRequest" | "declarativeNetRequestWithHostAccess" => {
                Some("Block or filter ads and network requests")
            }
            "alarms" => Some("Schedule background tasks"),
            "management" => Some("Manage other installed extensions"),
            "geolocation" => Some("Access your physical location"),
            _ if p.contains("://") || p == "<all_urls>" => None,
            _ => None,
        };
        if let Some(d) = desc {
            let bullet = format!("• {}", d);
            if !lines.iter().any(|l| l == &bullet) {
                lines.push(bullet);
            }
        }
    }
    if lines.is_empty() {
        if perms.is_empty() && hosts.is_empty() {
            "• No special permissions requested".to_string()
        } else {
            let mut fallback = perms.to_vec();
            fallback.extend(hosts.iter().cloned());
            format!("• {}", fallback.join(", "))
        }
    } else {
        lines.join("\n")
    }
}

#[cfg(target_os = "windows")]
const VK_LEFT_BTN: u16 = windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_LBUTTON;
#[cfg(not(target_os = "windows"))]
const VK_LEFT_BTN: u16 = 0x01;

#[cfg(target_os = "windows")]
const VK_MID_BTN: u16 = windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_MBUTTON;
#[cfg(not(target_os = "windows"))]
const VK_MID_BTN: u16 = 0x04;

#[cfg(target_os = "windows")]
const VK_ESC_KEY: u16 = windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
#[cfg(not(target_os = "windows"))]
const VK_ESC_KEY: u16 = 0x1B;

fn compute_status_cutout(ui: &AppWindow) -> Option<(i32, i32, i32, i32, i32)> {
    if !ui.get_has_visible_status() {
        return None;
    }
    compute_inscribed_cutout_rect(
        ui.get_status_rect_x(),
        ui.get_status_rect_y(),
        ui.get_status_rect_w(),
        ui.get_status_rect_h(),
        ui.get_status_rect_r(),
        ui.window().scale_factor(),
    )
}

fn compute_tooltip_cutout(ui: &AppWindow) -> Option<(i32, i32, i32, i32, i32)> {
    if !ui.get_has_visible_tooltip() {
        return None;
    }
    compute_inscribed_cutout_rect(
        ui.get_tooltip_rect_x(),
        ui.get_tooltip_rect_y(),
        ui.get_tooltip_rect_w(),
        ui.get_tooltip_rect_h(),
        ui.get_tooltip_rect_r(),
        ui.window().scale_factor(),
    )
}

fn destroy_overlay_shadows(
    popup_shadow: &RefCell<PopupShadowWindow>,
    status_shadow: &RefCell<PopupShadowWindow>,
    tooltip_shadow: &RefCell<PopupShadowWindow>,
) {
    popup_shadow.borrow_mut().destroy();
    status_shadow.borrow_mut().destroy();
    tooltip_shadow.borrow_mut().destroy();
}

fn clear_overlays_and_destroy_shadows(
    ui: &AppWindow,
    popup_shadow: &RefCell<PopupShadowWindow>,
    status_shadow: &RefCell<PopupShadowWindow>,
    tooltip_shadow: &RefCell<PopupShadowWindow>,
) {
    ui.set_active_panel(SharedString::from(""));
    ui.set_link_hover_url(SharedString::from(""));
    ui.set_html_tooltip_text(SharedString::from(""));
    destroy_overlay_shadows(popup_shadow, status_shadow, tooltip_shadow);
}

fn sync_popup_shadows(
    ui: &AppWindow,
    popup_shadow: &mut PopupShadowWindow,
    status_shadow: &mut PopupShadowWindow,
    tooltip_shadow: &mut PopupShadowWindow,
) {
    let over_cef = ui.get_active_tab_uses_cef() || ui.get_split_tabs_enabled();
    let Some(hwnd) = resolve_win32_hwnd(ui.window()) else {
        popup_shadow.hide();
        status_shadow.hide();
        tooltip_shadow.hide();
        return;
    };
    if !over_cef {
        popup_shadow.hide();
        status_shadow.hide();
        tooltip_shadow.hide();
        return;
    }
    let dark_mode = ui.global::<Theme>().get_dark_mode();
    let scale = ui.window().scale_factor().max(1.0);
    popup_shadow.sync(
        hwnd,
        ui.get_has_visible_popup(),
        compute_popup_cutout(ui),
        dark_mode,
        scale,
    );
    status_shadow.sync(
        hwnd,
        ui.get_has_visible_status(),
        compute_status_cutout(ui),
        dark_mode,
        scale,
    );
    tooltip_shadow.sync(
        hwnd,
        ui.get_has_visible_tooltip(),
        compute_tooltip_cutout(ui),
        dark_mode,
        scale,
    );
}

fn compute_ext_popup_rect(ui: &AppWindow) -> (bool, (i32, i32, i32, i32)) {
    if !ui.get_has_ext_popup_view() {
        return (false, (0, 0, 200, 160));
    }
    let scale = ui.window().scale_factor().max(1.0);
    let x = (ui.get_ext_popup_view_x() * scale).round() as i32;
    let y = (ui.get_ext_popup_view_y() * scale).round() as i32;
    let w = (ui.get_ext_popup_view_w() * scale).round() as i32;
    let h = (ui.get_ext_popup_view_h() * scale).round() as i32;
    if w <= 20 || h <= 20 {
        (false, (0, 0, 200, 160))
    } else {
        (true, (x, y, w, h))
    }
}

fn compute_ext_popup_fallback_rect(ui: &AppWindow) -> (i32, i32, i32, i32) {
    let sz = ui.window().size();
    let scale = ui.window().scale_factor().max(1.0);
    let wl = (sz.width as f32 / scale).max(680.0);
    let hl = (sz.height as f32 / scale).max(460.0);
    let cw_log = ui
        .get_active_ext_popup_width()
        .clamp(260.0, 800.0)
        .min((wl - 26.0).max(260.0));
    let w_log = cw_log + 2.0;
    let x_log = (wl - w_log - 162.0).min(wl - w_log - 8.0).max(12.0) + 1.0;
    let y_log = chrome_top_inset_logical(ui) + 6.0 + 44.0;
    let ch_log = ui
        .get_active_ext_popup_height()
        .clamp(120.0, 600.0)
        .min((hl - 137.0).max(120.0));
    (
        (x_log * scale).round() as i32,
        (y_log * scale).round() as i32,
        (cw_log * scale).round() as i32,
        (ch_log * scale).round() as i32,
    )
}

fn sync_cef_viewport_for_active_tab_with_size(
    ui: &AppWindow,
    tm: &TabManagerModule,
    eng: &BrowserEngineModule,
    override_size: Option<(i32, i32)>,
) {
    sync_window_corner_radius(ui, override_size);
    if let Some(hwnd) = resolve_win32_hwnd(ui.window()) {
        if let Some(active) = tm.active_tab() {
            let cef_ready = eng.is_cef_ready();
            let is_webui = is_cef_webui_url(&active.url) && cef_ready;
            let main_visible = !is_internal_url(&active.url) || is_webui;
            let split_url = ui.get_split_url().to_string();
            let split_visible = ui.get_split_tabs_enabled()
                && !split_url.trim().is_empty()
                && tab_uses_cef(&split_url, eng);
            let (main_rect, split_rect) = match override_size {
                Some((w, h)) => compute_viewport_layout_rects_for_size(ui, w, h),
                None => compute_viewport_layout_rects(ui),
            };
            if main_visible && !eng.has_tab_browser_or_pending(&active.id) {
                let (mx, my, mw, mh) = main_rect;
                let mount_url = if is_webui {
                    resolve_cef_url_for_internal(&active.url).unwrap_or_else(|| active.url.clone())
                } else {
                    active.url.clone()
                };
                eng.set_pending_zoom_percent(&active.id, active.zoom_percent);
                eng.mount_tab_in_hwnd_with_options(
                    &active.id,
                    hwnd,
                    &mount_url,
                    mx,
                    my,
                    mw,
                    mh,
                    active.is_incognito,
                );
            }
            let popup_cutout = compute_popup_cutout(ui);
            let status_cutout = compute_status_cutout(ui);
            let tooltip_cutout = compute_tooltip_cutout(ui);
            let (ext_popup_visible, ext_popup_rect) = compute_ext_popup_rect(ui);
            let (side_panel_visible, side_panel_rect) = match override_size {
                Some((w, h)) => compute_side_panel_rect_for_size(ui, w, h),
                None => {
                    let size = ui.window().size();
                    compute_side_panel_rect_for_size(ui, size.width as i32, size.height as i32)
                }
            };
            let layout_changed = eng.sync_viewports(&ViewportLayout {
                hwnd,
                active_tab_id: active.id,
                main_visible,
                main_rect,
                split_visible,
                split_rect,
                popup_cutout,
                status_cutout,
                tooltip_cutout,
                ext_popup_visible,
                ext_popup_rect,
                side_panel_visible,
                side_panel_rect,
            });
            if layout_changed {
                ui.window().request_redraw();
            }
        }
    }
}

fn sync_cef_viewport_for_active_tab(
    ui: &AppWindow,
    tm: &TabManagerModule,
    eng: &BrowserEngineModule,
) {
    sync_cef_viewport_for_active_tab_with_size(ui, tm, eng, None);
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
    ds: &DownloadStoreModule,
    eng: &BrowserEngineModule,
    fc: &FaviconCacheModule,
    webui: &WebUiServerModule,
    active_profile_id: &str,
    last_synced_url_tab: &Rc<RefCell<String>>,
    cached_bg_image: &Rc<RefCell<(String, Option<slint::Image>)>>,
    cached_ext_icons: &Rc<RefCell<HashMap<String, Option<slint::Image>>>>,
) {
    if ui.get_active_panel() == "omnibox" {
        ui.set_active_panel(SharedString::from(""));
    }
    if !is_internal_url(url) && !force_remount && eng.has_tab_browser(tab_id) {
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
        ds,
        eng,
        fc,
        webui,
        active_profile_id,
        last_synced_url_tab,
        cached_bg_image,
        cached_ext_icons,
        true,
    );
    let is_webui = is_cef_webui_url(url) && eng.is_cef_ready();
    if is_internal_url(url) && !is_webui {
        eng.focus_parent_window();
    } else if force_remount || !eng.has_tab_browser_or_pending(tab_id) {
        if let Some(hwnd) = resolve_win32_hwnd(ui.window()) {
            let ((mx, my, mw, mh), _) = compute_viewport_layout_rects(ui);
            let tab_meta = tm.get_tab(tab_id);
            let is_incog = tab_meta.as_ref().map(|t| t.is_incognito).unwrap_or(false);
            let saved_zoom = tab_meta.as_ref().map(|t| t.zoom_percent).unwrap_or(100);
            let mount_url = if is_webui {
                resolve_cef_url_for_internal(url).unwrap_or_else(|| url.to_string())
            } else {
                url.to_string()
            };
            eng.set_pending_zoom_percent(tab_id, saved_zoom);
            eng.mount_tab_in_hwnd_with_options(
                tab_id,
                hwnd,
                &mount_url,
                mx,
                my,
                mw,
                mh,
                is_incog,
            );
        }
    }
    sync_cef_viewport_for_active_tab(ui, tm, eng);
}

fn urls_match_for_history(a: &str, b: &str) -> bool {
    a.trim().trim_end_matches('/') == b.trim().trim_end_matches('/')
}

fn active_find_target(
    ui: &AppWindow,
    tm: &TabManagerModule,
    eng: &BrowserEngineModule,
) -> Option<String> {
    if ui.get_find_target_split() && ui.get_split_tabs_enabled() {
        let split_url = ui.get_split_url().to_string();
        if !split_url.trim().is_empty()
            && tab_uses_cef(&split_url, eng)
            && eng.has_tab_browser("__split_pane__")
        {
            return Some("__split_pane__".to_string());
        }
    }
    tm.active_tab()
        .filter(|t| tab_uses_cef(&t.url, eng))
        .map(|t| t.id)
}

fn navigate_active_tab_and_sync(
    ctx: &AppCtx,
    input: &str,
    focus_start_address: bool,
) -> Option<modules::tab_manager::BrowserTab> {
    let prev_url = ctx.tm.active_tab().map(|t| t.url).unwrap_or_default();
    let prev_uses_cef = tab_uses_cef(&prev_url, &ctx.eng);
    let prev_is_webui = is_cef_webui_url(&prev_url) && ctx.eng.is_cef_ready();
    let tab = ctx.tm.navigate_active(input)?;
    if let Some(ui) = ctx.ui() {
        let next_uses_cef = tab_uses_cef(&tab.url, &ctx.eng);
        let next_is_webui = is_cef_webui_url(&tab.url) && ctx.eng.is_cef_ready();
        let switching_cef_boundary =
            prev_is_webui != next_is_webui || (next_uses_cef && !prev_uses_cef);
        if switching_cef_boundary {
            if ctx.eng.has_tab_browser(&tab.id) {
                ctx.eng.close_tab_browser(&tab.id);
            }
            ctx.tm.reset_cef_anchor(&tab.id);
        }
        ctx.nav_and_sync(&ui, &tab.id, &tab.url, true);
        if focus_start_address && tab.url == "aurora://start" {
            ui.invoke_focus_address_bar();
        }
    }
    Some(tab)
}

fn handle_tab_history_step(ctx: &AppCtx, forward: bool) {
    let mut prev_was_webui = false;
    if let Some(active) = ctx.tm.active_tab() {
        prev_was_webui = is_cef_webui_url(&active.url) && ctx.eng.is_cef_ready();
        if !is_internal_url(&active.url) {
            let handled = if forward {
                ctx.eng.go_forward_in_browser(&active.id)
            } else {
                ctx.eng.go_back_in_browser(&active.id)
            };
            if handled {
                if let Some(ui) = ctx.ui() {
                    sync_cef_viewport_for_active_tab(&ui, &ctx.tm, &ctx.eng);
                }
                return;
            }
        }
    }
    let stepped = if forward {
        ctx.tm.go_forward()
    } else {
        ctx.tm.go_back()
    };
    if let Some(tab) = stepped {
        if let Some(ui) = ctx.ui() {
            let is_webui = is_cef_webui_url(&tab.url) && ctx.eng.is_cef_ready();
            let remount = is_webui
                || (!is_internal_url(&tab.url)
                    && ctx
                        .eng
                        .browser_current_url(&tab.id)
                        .map(|u| !urls_match_for_history(&u, &tab.url))
                        .unwrap_or(true));
            if remount || prev_was_webui {
                if ctx.eng.has_tab_browser(&tab.id) {
                    ctx.eng.close_tab_browser(&tab.id);
                }
                ctx.tm.reset_cef_anchor(&tab.id);
            }
            ctx.nav_and_sync(&ui, &tab.id, &tab.url, remount);
        }
    }
}

fn open_folder_in_explorer(path: &PathBuf) {
    let _ = std::fs::create_dir_all(path);
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer").arg(path).spawn();
    }
}

#[cfg(target_os = "windows")]
fn open_downloaded_file(path: &std::path::Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    if !path.exists() {
        return Err("File no longer exists on disk.".to_string());
    }
    let op: Vec<u16> = "open\0".encode_utf16().collect();
    let file: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let res = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if (res as isize) <= 32 {
        Err("Windows could not open this file.".to_string())
    } else {
        Ok(())
    }
}

#[cfg(not(target_os = "windows"))]
fn open_downloaded_file(_path: &std::path::Path) -> Result<(), String> {
    Err("File opening is supported on Windows builds.".to_string())
}

#[cfg(target_os = "windows")]
fn open_external_protocol_uri(owner_hwnd: isize, uri: &str) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let clean = uri.trim();
    if !is_safe_external_protocol_uri(clean) {
        return Err("Blocked unsupported or unsafe external protocol link.".to_string());
    }
    let op: Vec<u16> = "open\0".encode_utf16().collect();
    let target: Vec<u16> = std::ffi::OsStr::new(clean)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let hwnd = if owner_hwnd != 0 {
        owner_hwnd as HWND
    } else {
        std::ptr::null_mut()
    };
    let res = unsafe {
        ShellExecuteW(
            hwnd,
            op.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if (res as isize) <= 32 {
        let scheme = clean.split(':').next().unwrap_or("external");
        Err(format!(
            "No Windows application could open \"{scheme}:\" (ShellExecuteW={}).",
            res as isize
        ))
    } else {
        Ok(())
    }
}

#[cfg(not(target_os = "windows"))]
fn open_external_protocol_uri(_owner_hwnd: isize, uri: &str) -> Result<(), String> {
    if !is_safe_external_protocol_uri(uri.trim()) {
        return Err("Blocked unsupported or unsafe external protocol link.".to_string());
    }
    Err("External protocol apps are supported on Windows builds.".to_string())
}

fn reveal_file_in_explorer(path: &std::path::Path) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        if path.exists() {
            let _ = std::process::Command::new("explorer")
                .raw_arg(format!("/select,\"{}\"", path.display()))
                .spawn();
            return;
        }
    }
    if let Some(parent) = path.parent() {
        open_folder_in_explorer(&parent.to_path_buf());
    }
}

fn normalize_download_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with("aurora://") || trimmed.starts_with("about:") {
        return None;
    }
    if trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("ftp://")
        || trimmed.starts_with("data:")
        || trimmed.starts_with("blob:")
    {
        Some(trimmed.to_string())
    } else if trimmed.starts_with("localhost") {
        Some(format!("http://{}", trimmed))
    } else {
        Some(format!("https://{}", trimmed))
    }
}

fn start_managed_download_url(ctx: &AppCtx, raw_url: &str, requested_connections: Option<u8>) -> bool {
    let Some(url) = normalize_download_url(raw_url) else {
        if let Some(ui) = ctx.ui() {
            ui.set_downloads_status_banner(SharedString::from(
                "Enter a valid HTTP/HTTPS file URL to download.",
            ));
        }
        return false;
    };

    let settings = ctx.ss.get();
    let save_dir = effective_download_dir(&settings);
    let active_tab = ctx.tm.active_tab();
    let is_incog = ctx.is_incognito_window
        || active_tab.as_ref().map(|t| t.is_incognito).unwrap_or(false);
    let req_conns = requested_connections.unwrap_or(settings.download_max_connections);

    spawn_managed_download(
        url.clone(),
        save_dir,
        is_incog,
        settings.download_auto_chunk,
        req_conns,
        settings.download_smart_parallel,
        settings.download_max_parallel_files,
        None,
        ctx.ds.clone(),
        ctx.direct_download_controls.clone(),
    );

    if let Some(ui) = ctx.ui() {
        ui.set_downloads_status_banner(SharedString::from(format!(
            "Download started: {}",
            filename_from_url(&url)
        )));
        ctx.sync(&ui, false);
    }
    true
}

fn trigger_download(ctx: &AppCtx, raw_url: &str) {
    let _ = start_managed_download_url(ctx, raw_url, None);
}

fn pause_download_by_id(ctx: &AppCtx, id: &str) -> bool {
    let mut handled = false;
    if let Some(rec) = ctx.ds.get(id) {
        if let Some(cef_id) = rec.cef_id {
            if ctx.eng.pause_download(cef_id) {
                ctx.ds.set_cef_paused(cef_id, true);
                handled = true;
            }
        } else if let Ok(map) = ctx.direct_download_controls.lock() {
            if let Some(ctrl) = map.get(id) {
                ctrl.paused.store(true, Ordering::Relaxed);
                handled = true;
            }
        }
        if handled {
            notify_download_queue();
        }
    }
    handled
}

fn resume_download_by_id(ctx: &AppCtx, id: &str) -> bool {
    let mut handled = false;
    if let Some(rec) = ctx.ds.get(id) {
        if let Some(cef_id) = rec.cef_id {
            if ctx.eng.resume_download(cef_id) {
                ctx.ds.set_cef_paused(cef_id, false);
                handled = true;
            }
        } else {
            let resumed_live = ctx
                .direct_download_controls
                .lock()
                .ok()
                .and_then(|map| map.get(id).cloned())
                .map(|ctrl| {
                    ctrl.paused.store(false, Ordering::Relaxed);
                    ctrl.bypass_queue.store(true, Ordering::Relaxed);
                    true
                })
                .unwrap_or(false);
            if resumed_live {
                notify_download_queue();
                handled = true;
            } else {
                // Workers exited after pause or browser restart — resume from exact .part offsets.
                let target_url = if !rec.original_url.is_empty() {
                    rec.original_url.clone()
                } else {
                    rec.url.clone()
                };
                if let Some(url) = normalize_download_url(&target_url) {
                    let settings = ctx.ss.get();
                    let save_dir = effective_download_dir(&settings);
                    let req_conns = if rec.max_connections > 0 {
                        rec.max_connections
                    } else {
                        settings.download_max_connections
                    };
                    let is_incog = rec.is_incognito;
                    spawn_managed_download(
                        url,
                        save_dir,
                        is_incog,
                        settings.download_auto_chunk,
                        req_conns,
                        settings.download_smart_parallel,
                        settings.download_max_parallel_files,
                        Some(rec),
                        ctx.ds.clone(),
                        ctx.direct_download_controls.clone(),
                    );
                    handled = true;
                }
            }
        }
    }
    handled
}

fn cancel_download_by_id(ctx: &AppCtx, id: &str) {
    if let Some(rec) = ctx.ds.get(id) {
        if let Some(cef_id) = rec.cef_id {
            let _ = ctx.eng.cancel_download(cef_id);
        } else {
            let signaled_live = ctx
                .direct_download_controls
                .lock()
                .ok()
                .and_then(|map| map.get(id).cloned())
                .map(|ctrl| {
                    ctrl.canceled.store(true, Ordering::Relaxed);
                    true
                })
                .unwrap_or(false);
            if signaled_live {
                notify_download_queue();
            } else {
                cleanup_part_dir(&rec.part_dir);
                ctx.ds.update_direct_download(id, |d| {
                    d.status = "canceled".to_string();
                    d.speed_bps = 0;
                    d.error_message = "Canceled by user".to_string();
                });
            }
        }
    }
}

fn retry_download_by_id(ctx: &AppCtx, id: &str) {
    if let Some(rec) = ctx.ds.get(id) {
        let target_url = if !rec.original_url.is_empty() {
            rec.original_url.clone()
        } else {
            rec.url.clone()
        };
        if !target_url.is_empty() {
            let req_conns = if rec.max_connections > 0 {
                Some(rec.max_connections)
            } else {
                None
            };
            cancel_download_by_id(ctx, id);
            if let Some(removed) = ctx.ds.remove_returning(id) {
                cleanup_part_dir(&removed.part_dir);
            }
            let _ = start_managed_download_url(ctx, &target_url, req_conns);
        }
    }
}

fn remove_download_by_id(ctx: &AppCtx, id: &str, delete_file: bool) {
    if let Some(rec) = ctx.ds.get(id) {
        if rec.status == "in_progress" || rec.status == "paused" || rec.status == "queued" {
            if let Some(cef_id) = rec.cef_id {
                let _ = ctx.eng.cancel_download(cef_id);
            } else if let Ok(map) = ctx.direct_download_controls.lock() {
                if let Some(ctrl) = map.get(id) {
                    ctrl.canceled.store(true, Ordering::Relaxed);
                    notify_download_queue();
                }
            }
        }
    }
    if let Some(removed) = ctx.ds.remove_returning(id) {
        cleanup_part_dir(&removed.part_dir);
        if delete_file && !removed.save_path.trim().is_empty() {
            let _ = std::fs::remove_file(PathBuf::from(&removed.save_path));
        }
    }
}

fn open_download_by_id(ctx: &AppCtx, id: &str) {
    if let Some(rec) = ctx.ds.get(id) {
        let path = PathBuf::from(&rec.save_path);
        if let Err(err) = open_downloaded_file(&path) {
            if let Some(ui) = ctx.ui() {
                ui.set_downloads_status_banner(SharedString::from(err));
            }
        }
    }
}

fn reveal_download_by_id(ctx: &AppCtx, id: &str) {
    if let Some(rec) = ctx.ds.get(id) {
        if !rec.save_path.trim().is_empty() {
            reveal_file_in_explorer(&PathBuf::from(&rec.save_path));
            return;
        }
    }
    open_folder_in_explorer(&effective_download_dir(&ctx.ss.get()));
}

fn queue_download_boost(
    ctx: &AppCtx,
    id: String,
    connections: u8,
    reply: modules::webui_server::WebUiReply<Result<String, String>>,
) {
    let Some(rec) = ctx.ds.get(&id) else {
        send_webui_reply(&reply, Err("Download entry was not found.".to_string()));
        return;
    };
    let target_url = if !rec.original_url.is_empty() {
        rec.original_url.clone()
    } else {
        rec.url.clone()
    };
    let Some(url) = normalize_download_url(&target_url) else {
        send_webui_reply(
            &reply,
            Err("Only HTTP/HTTPS downloads support multi-chunk boost.".to_string()),
        );
        return;
    };
    let is_incog = rec.is_incognito;
    let queue = ctx.pending_download_boosts.clone();
    std::thread::spawn(move || {
        match probe_boost_eligibility(&url) {
            Ok(probe) => {
                if let Ok(mut q) = queue.lock() {
                    q.push(PendingDownloadBoost {
                        id,
                        url: probe.final_url,
                        connections: connections.clamp(2, 16),
                        is_incognito: is_incog,
                        reply,
                    });
                } else {
                    send_webui_reply(&reply, Err("Failed to schedule boost.".to_string()));
                }
            }
            Err(err) => send_webui_reply(&reply, Err(err)),
        }
    });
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
        .or_else(|| url.strip_prefix("aurora://"))
        .unwrap_or(url);
    let host = stripped.split('/').next().unwrap_or(stripped);
    let clean = host.strip_prefix("www.").unwrap_or(host);
    if clean.is_empty() {
        url.to_string()
    } else {
        clean.to_string()
    }
}


fn dynamic_image_to_slint(img: image::DynamicImage) -> Option<slint::Image> {
    let rgba = img.into_rgba8();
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
}

fn load_wallpaper_image_cached(
    preset: &str,
    custom_path: &str,
    cache: &Rc<RefCell<(String, Option<slint::Image>)>>,
) -> Option<slint::Image> {
    let cache_key = if is_builtin_wallpaper_preset(preset) {
        format!("builtin:{}", preset)
    } else if preset == "image" {
        let clean = custom_path.trim();
        if clean.is_empty() {
            String::new()
        } else {
            format!("file:{}", clean)
        }
    } else {
        String::new()
    };

    if cache_key.is_empty() {
        let mut slot = cache.borrow_mut();
        if !slot.0.is_empty() || slot.1.is_some() {
            *slot = (String::new(), None);
        }
        return None;
    }

    {
        let slot = cache.borrow();
        if slot.0 == cache_key {
            return slot.1.clone();
        }
    }

    let decoded = if let Some(builtin_bytes) = builtin_wallpaper_bytes(preset) {
        decode_and_resize_wallpaper_bytes(builtin_bytes).and_then(dynamic_image_to_slint)
    } else {
        let clean = custom_path.trim();
        std::fs::read(clean)
            .ok()
            .filter(|b| (b.len() as u64) <= WALLPAPER_MAX_FILE_BYTES)
            .and_then(|bytes| decode_and_resize_wallpaper_bytes(&bytes))
            .and_then(dynamic_image_to_slint)
    };
    *cache.borrow_mut() = (cache_key, decoded.clone());
    decoded
}

fn load_extension_icon_cached(
    ext_id: &str,
    eh: &ExtensionHostModule,
    cache: &Rc<RefCell<HashMap<String, Option<slint::Image>>>>,
) -> Option<slint::Image> {
    if let Some(existing) = cache.borrow().get(ext_id) {
        return existing.clone();
    }
    let decoded = eh
        .icon_path_for(ext_id)
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|bytes| image::load_from_memory(&bytes).ok())
        .and_then(|img| {
            let resized = if img.width() > 36 || img.height() > 36 {
                img.resize(32, 32, image::imageops::FilterType::Triangle)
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
    cache
        .borrow_mut()
        .insert(ext_id.to_string(), decoded.clone());
    decoded
}

fn decode_data_url_to_slint_image(data_url: &str) -> Option<slint::Image> {
    let trimmed = data_url.trim();
    if !trimmed.starts_with("data:image/") {
        return None;
    }
    let b64 = trimmed.split_once(";base64,")?.1;
    let bytes = modules::favicon_cache::decode_base64(b64)?;
    let img = image::load_from_memory(&bytes).ok()?;
    let resized = if img.width() > 36 || img.height() > 36 {
        img.resize(32, 32, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let rgba = resized.into_rgba8();
    let width = rgba.width();
    let height = rgba.height();
    if width == 0 || height == 0 {
        return None;
    }
    let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
        rgba.as_raw(),
        width,
        height,
    );
    Some(slint::Image::from_rgba8(buf))
}

fn decode_css_color_to_slint(raw: &str, fallback: slint::Color) -> slint::Color {
    let s = raw.trim();
    if s.is_empty() {
        return fallback;
    }
    if let Some(hex) = s.strip_prefix('#') {
        match hex.len() {
            3 => {
                let r = u8::from_str_radix(&hex[0..1], 16).ok().map(|v| v * 17);
                let g = u8::from_str_radix(&hex[1..2], 16).ok().map(|v| v * 17);
                let b = u8::from_str_radix(&hex[2..3], 16).ok().map(|v| v * 17);
                if let (Some(r), Some(g), Some(b)) = (r, g, b) {
                    return slint::Color::from_rgb_u8(r, g, b);
                }
            }
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok();
                let g = u8::from_str_radix(&hex[2..4], 16).ok();
                let b = u8::from_str_radix(&hex[4..6], 16).ok();
                if let (Some(r), Some(g), Some(b)) = (r, g, b) {
                    return slint::Color::from_rgb_u8(r, g, b);
                }
            }
            8 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok();
                let g = u8::from_str_radix(&hex[2..4], 16).ok();
                let b = u8::from_str_radix(&hex[4..6], 16).ok();
                let a = u8::from_str_radix(&hex[6..8], 16).ok();
                if let (Some(r), Some(g), Some(b), Some(a)) = (r, g, b, a) {
                    return slint::Color::from_argb_u8(a, r, g, b);
                }
            }
            _ => {}
        }
        return fallback;
    }
    let lower = s.to_ascii_lowercase();
    if let Some(inner) = lower
        .strip_prefix("rgba(")
        .or_else(|| lower.strip_prefix("rgb("))
        .and_then(|v| v.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() >= 3 {
            let r = parts[0].parse::<f32>().ok().map(|v| v.clamp(0.0, 255.0) as u8);
            let g = parts[1].parse::<f32>().ok().map(|v| v.clamp(0.0, 255.0) as u8);
            let b = parts[2].parse::<f32>().ok().map(|v| v.clamp(0.0, 255.0) as u8);
            let a = if parts.len() >= 4 {
                parts[3]
                    .parse::<f32>()
                    .ok()
                    .map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
                    .unwrap_or(255)
            } else {
                255
            };
            if let (Some(r), Some(g), Some(b)) = (r, g, b) {
                return slint::Color::from_argb_u8(a, r, g, b);
            }
        }
    }
    fallback
}

fn shortcut_matches_key(
    shortcut: &str,
    ctrl: bool,
    shift: bool,
    alt: bool,
    key_text: &str,
) -> bool {
    let trimmed = shortcut.trim();
    if trimmed.is_empty() || key_text.is_empty() {
        return false;
    }
    let mut need_ctrl = false;
    let mut need_shift = false;
    let mut need_alt = false;
    let mut target_key: Option<String> = None;

    for raw_part in trimmed.split('+') {
        let part = raw_part.trim().to_ascii_lowercase();
        match part.as_str() {
            "" => continue,
            "ctrl" | "control" | "command" | "macctrl" | "meta" => need_ctrl = true,
            "shift" => need_shift = true,
            "alt" | "option" => need_alt = true,
            "space" => target_key = Some(" ".to_string()),
            other => target_key = Some(other.to_string()),
        }
    }
    let Some(expected) = target_key else {
        return false;
    };
    if need_ctrl != ctrl || need_shift != shift || need_alt != alt {
        return false;
    }

    let mut actual = key_text.to_ascii_lowercase();
    if actual.len() == 1 {
        let b = actual.as_bytes()[0];
        if (1..=26).contains(&b) {
            actual = ((b'a' + b - 1) as char).to_string();
        }
    }
    if expected == "period" {
        return actual == ".";
    }
    if expected == "comma" {
        return actual == ",";
    }
    actual == expected
}

fn invalidate_extensions_ui_cache() {
    UI_SYNC_CACHE.with(|cell| {
        cell.borrow_mut().extensions_key = (u64::MAX, u64::MAX, String::new());
    });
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


fn sanitize_window_id(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(64)
        .collect()
}

fn spawn_aurora_window_ex(
    flag: Option<&str>,
    url: Option<&str>,
    window_id: Option<&str>,
    allow_internal_url: bool,
) {
    if let Ok(exe) = std::env::current_exe() {
        let mut cmd = std::process::Command::new(exe);
        if modules::browser_engine::is_portable_mode() {
            cmd.arg("--portable");
            if let Some(dir_arg) = modules::browser_engine::portable_data_dir_arg() {
                cmd.arg(dir_arg);
            }
        }
        if let Some(arg) = flag {
            cmd.arg(arg);
        }
        if let Some(wid) = window_id {
            let safe = sanitize_window_id(wid);
            if !safe.is_empty() {
                cmd.arg(format!("--window-id={}", safe));
            }
        }
        if let Some(raw_url) = url {
            let trimmed = raw_url.trim();
            let allowed = if allow_internal_url {
                is_safe_openable_url(trimmed)
            } else {
                is_safe_openable_url(trimmed) && !is_internal_url(trimmed)
            };
            if allowed {
                cmd.arg(format!("--url={}", trimmed));
            }
        }
        let _ = cmd.spawn();
    }
}

fn spawn_aurora_window_with_url(flag: Option<&str>, url: Option<&str>) {
    spawn_aurora_window_ex(flag, url, None, false);
}

fn spawn_aurora_window(flag: Option<&str>) {
    spawn_aurora_window_ex(flag, None, None, false);
}

fn tab_uses_cef(url: &str, eng: &BrowserEngineModule) -> bool {
    !is_internal_url(url) || (is_cef_webui_url(url) && eng.is_cef_ready())
}

fn is_home_page_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed == "aurora://start" || trimmed == internal_url("start") {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://127.0.0.1:") || lower.starts_with("http://localhost:") {
        if let Some(after_host) = lower.split_once("://").map(|(_, rest)| rest) {
            if let Some(path) = after_host.split_once('/').map(|(_, p)| p) {
                let p_clean = path.split(['?', '#']).next().unwrap_or("");
                return p_clean == "start";
            }
        }
    }
    false
}

#[cfg(target_os = "windows")]
fn is_win32_ctrl_down() -> bool {
    unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyState(0x11) < 0 }
}

#[cfg(not(target_os = "windows"))]
fn is_win32_ctrl_down() -> bool {
    false
}

#[cfg(target_os = "windows")]
fn is_win32_lbutton_down() -> bool {
    unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyState(0x01) < 0 }
}

#[cfg(not(target_os = "windows"))]
fn is_win32_lbutton_down() -> bool {
    false
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Handle Chromium child subprocesses before creating any Slint UI window.
    let cli_args: Vec<String> = std::env::args().collect();
    if crash_reporter::handle_cli_show_report(&cli_args, APP_VERSION) {
        return Ok(());
    }
    let incognito_cli = cli_args.iter().any(|a| a == "--incognito");
    let new_window_cli = cli_args.iter().any(|a| a == "--new-window");
    let profile_id_cli = cli_args
        .iter()
        .find_map(|a| a.strip_prefix("--profile="))
        .map(sanitize_profile_id)
        .unwrap_or_else(|| "default".to_string());
    let window_id_cli: Option<String> = cli_args
        .iter()
        .find_map(|a| a.strip_prefix("--window-id="))
        .map(sanitize_window_id)
        .filter(|s| !s.is_empty());
    let initial_url_cli: Option<String> = cli_args
        .iter()
        .find_map(|a| a.strip_prefix("--url="))
        .map(|u| u.trim().to_string())
        .or_else(|| {
            // Accept bare URL or local file path when Windows launches Aurora as Default Browser.
            cli_args
                .iter()
                .skip(1)
                .find(|a| !a.starts_with("--") && !a.trim().is_empty())
                .map(|a| a.trim().to_string())
        })
        .and_then(|u| {
            let clean = u.trim().trim_matches('"');
            if is_safe_openable_url(clean) {
                Some(clean.to_string())
            } else {
                let p = std::path::Path::new(clean);
                if p.exists() {
                    let norm = clean.replace('\\', "/");
                    if norm.starts_with('/') {
                        Some(format!("file://{}", norm))
                    } else {
                        Some(format!("file:///{}", norm))
                    }
                } else {
                    None
                }
            }
        });
    let is_cef_subprocess = cli_args.iter().any(|a| a.starts_with("--type="));
    let cef_cfg = if is_cef_subprocess {
        ChromiumConfig::default()
    } else {
        let mut cfg = ChromiumConfig::for_cli(incognito_cli, new_window_cli, &profile_id_cli);
        let early_settings_path =
            profile_data_dir(&root_aurora_data_dir(), &profile_id_cli).join("settings.json");
        if let Ok(raw) = std::fs::read_to_string(&early_settings_path) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(hw) = val.get("hardware_acceleration").and_then(|v| v.as_bool()) {
                    cfg.hardware_acceleration = hw;
                }
                if let Some(dm) = val.get("doh_mode").and_then(|v| v.as_str()) {
                    if matches!(dm, "off" | "automatic" | "secure") {
                        cfg.doh_mode = dm.to_string();
                    }
                }
                if let Some(dt) = val.get("doh_template").and_then(|v| v.as_str()) {
                    cfg.doh_template = crate::modules::settings_store::sanitize_doh_template(dt);
                }
                if let Some(pm) = val.get("proxy_mode").and_then(|v| v.as_str()) {
                    if matches!(pm, "system" | "direct" | "custom") {
                        cfg.proxy_mode = pm.to_string();
                    }
                }
                if let Some(ps) = val.get("proxy_server").and_then(|v| v.as_str()) {
                    cfg.proxy_server = crate::modules::settings_store::sanitize_proxy_value(ps);
                }
                if let Some(pb) = val.get("proxy_bypass").and_then(|v| v.as_str()) {
                    cfg.proxy_bypass = crate::modules::settings_store::sanitize_proxy_value(pb);
                }
                if let Some(wr) = val.get("webrtc_protection").and_then(|v| v.as_bool()) {
                    cfg.webrtc_protection = wr;
                }
            }
        }
        cfg
    };
    let engine = BrowserEngineModule::new(cef_cfg);
    if let Some(subprocess_exit) = engine.execute_subprocess_if_needed() {
        std::process::exit(subprocess_exit);
    }

    let primary_window = !incognito_cli && !new_window_cli && profile_id_cli == "default";
    crash_reporter::install_handlers(APP_VERSION);
    let previous_crash_report =
        crash_reporter::collect_previous_crash_report(APP_VERSION, primary_window);
    crash_reporter::mark_session_started(APP_VERSION, primary_window);
    reset_trace_log();
    trace_log("main_start");
    if let Some(ref report) = previous_crash_report {
        trace_log(&format!("previous_crash_detected: {}", report.summary));
    }

    tracing_subscriber::fmt()
        .with_env_filter("aurora_browser=info")
        .init();

    tracing::info!(
        version = APP_VERSION,
        profile = profile_id_cli.as_str(),
        "Starting Aurora Browser"
    );

    let registry = ModuleRegistry::new();
    let root_data_dir = root_aurora_data_dir();
    let app_data_dir = profile_data_dir(&root_data_dir, &profile_id_cli);
    let _ = std::fs::create_dir_all(&app_data_dir);

    let command_bus_arc = Arc::new(CommandBusModule::new());
    let tab_manager_arc = Arc::new(TabManagerModule::new());
    let extensions_dir = {
        let is_writable = |dir: &std::path::Path| -> bool {
            if std::fs::create_dir_all(dir).is_err() {
                return false;
            }
            let probe = dir.join(".aurora_write_probe");
            if std::fs::write(&probe, b"").is_ok() {
                let _ = std::fs::remove_file(&probe);
                true
            } else {
                false
            }
        };
        let exe_ext = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("extensions")));
        let cwd_ext = PathBuf::from("extensions");
        let app_ext = app_data_dir.join("extensions");
        match exe_ext {
            Some(ref p) if p.exists() && is_writable(p) => p.clone(),
            _ if cwd_ext.exists() && is_writable(&cwd_ext) => cwd_ext,
            Some(p) if is_writable(&p) => p,
            _ => {
                let _ = std::fs::create_dir_all(&app_ext);
                app_ext
            }
        }
    };
    let extension_host_arc = Arc::new(ExtensionHostModule::new(extensions_dir.clone()));
    let bookmark_store_arc = Arc::new(BookmarkStoreModule::new(
        app_data_dir.join("bookmarks.json"),
    ));
    let history_store_arc = Arc::new(HistoryStoreModule::new(app_data_dir.join("history.json")));
    let password_store_arc = Arc::new(PasswordStoreModule::new(
        app_data_dir.join("passwords.vault"),
    ));
    let autofill_store_arc = Arc::new(AutofillStoreModule::new(
        app_data_dir.join("autofill_vault.json"),
    ));
    let settings_store_arc = Arc::new(SettingsStoreModule::new(
        app_data_dir.join("settings.json"),
    ));
    let download_store_arc = Arc::new(DownloadStoreModule::new(
        app_data_dir.join("downloads.json"),
    ));
    let favicon_cache_arc = Arc::new(FaviconCacheModule::new());
    let ext_storage_dir = app_data_dir.join("ext_storage");
    let webui_server_arc = Arc::new(WebUiServerModule::start(
        history_store_arc.clone(),
        password_store_arc.clone(),
        autofill_store_arc.clone(),
        bookmark_store_arc.clone(),
        tab_manager_arc.clone(),
        download_store_arc.clone(),
        settings_store_arc.clone(),
        extension_host_arc.clone(),
        ext_storage_dir,
        app_data_dir.clone(),
    )?);
    engine.set_password_store(password_store_arc.clone());
    let engine_arc = Arc::new(engine);

    let crash_reporter_arc = Arc::new(CrashReporterModule::new(primary_window));
    registry.register(ArcModuleBridge(crash_reporter_arc))?;
    registry.register(ArcModuleBridge(command_bus_arc.clone()))?;
    registry.register(ArcModuleBridge(tab_manager_arc.clone()))?;
    registry.register(ArcModuleBridge(extension_host_arc.clone()))?;
    registry.register(ArcModuleBridge(bookmark_store_arc.clone()))?;
    registry.register(ArcModuleBridge(history_store_arc.clone()))?;
    registry.register(ArcModuleBridge(password_store_arc.clone()))?;
    registry.register(ArcModuleBridge(autofill_store_arc.clone()))?;
    registry.register(ArcModuleBridge(settings_store_arc.clone()))?;
    registry.register(ArcModuleBridge(download_store_arc.clone()))?;
    registry.register(ArcModuleBridge(favicon_cache_arc.clone()))?;
    let updater_arc = Arc::new(UpdaterModule::new(std::env::temp_dir().join("aurora-updates")));
    registry.register(ArcModuleBridge(updater_arc.clone()))?;
    let reading_list_arc = Arc::new(ReadingListStoreModule::new(app_data_dir.join("reading_list.json")));
    registry.register(ArcModuleBridge(reading_list_arc.clone()))?;
    registry.register(ArcModuleBridge(webui_server_arc.clone()))?;
    registry.register(ArcModuleBridge(engine_arc.clone()))?;

    registry.init_all()?;

    let initial_settings = settings_store_arc.get();
    for disabled_id in &initial_settings.disabled_extensions {
        extension_host_arc.set_enabled(disabled_id, false);
    }
    let ephemeral_session = incognito_cli;
    let is_secondary_window = new_window_cli && !incognito_cli;
    let sessions_dir = app_data_dir.join("sessions");
    let window_session_file = if is_secondary_window {
        let _ = std::fs::create_dir_all(&sessions_dir);
        let wid = window_id_cli
            .clone()
            .unwrap_or_else(|| uuid::Uuid::new_v4().as_simple().to_string());
        sessions_dir.join(format!("{}.json", wid))
    } else {
        app_data_dir.join("session.json")
    };
    tab_manager_arc.set_default_search_engine(&initial_settings.default_search_engine);
    if incognito_cli {
        tab_manager_arc.set_incognito_window(true);
        tab_manager_arc.mark_all_tabs_incognito();
    } else if !is_secondary_window {
        let _ = tab_manager_arc.load_session_from_file(
            &window_session_file,
            initial_settings.restore_tabs_on_startup,
        );
        // Multi-window session restore: reopen persisted secondary windows (capped at 6).
        if initial_settings.restore_tabs_on_startup && initial_url_cli.is_none() {
            if let Ok(entries) = std::fs::read_dir(&sessions_dir) {
                let mut restored_count = 0usize;
                for entry in entries.flatten() {
                    if restored_count >= 6 {
                        break;
                    }
                    let path = entry.path();
                    if path.extension().and_then(|e| e.to_str()) != Some("json") {
                        continue;
                    }
                    let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                        continue;
                    };
                    let wid = sanitize_window_id(stem);
                    if wid.is_empty() {
                        continue;
                    }
                    if let Ok(raw) = std::fs::read_to_string(&path) {
                        if let Ok(snap) =
                            serde_json::from_str::<modules::tab_manager::TabSessionSnapshot>(&raw)
                        {
                            if !snap.tabs.is_empty() {
                                spawn_aurora_window_ex(
                                    Some("--new-window"),
                                    None,
                                    Some(&wid),
                                    false,
                                );
                                restored_count += 1;
                            } else {
                                let _ = std::fs::remove_file(&path);
                            }
                        }
                    }
                }
            }
        }
    } else if window_id_cli.is_some() {
        let _ = tab_manager_arc.load_session_from_file(
            &window_session_file,
            initial_settings.restore_tabs_on_startup,
        );
    }
    if let Some(ref start_url) = initial_url_cli {
        let _ = tab_manager_arc.navigate_active(start_url);
    }
    engine_arc.set_live_scripts(
        extension_host_arc.collect_live_scripts(&initial_settings.extension_prefs),
    );
    modules::browser_engine::set_compiled_dnr_rules(
        extension_host_arc.collect_compiled_dnr_rules(),
    );
    engine_arc.set_installed_extension_ids(
        extension_host_arc
            .list_extensions()
            .into_iter()
            .map(|e| e.id)
            .collect(),
    );
    engine_arc.attach_extension_flags(extension_host_arc.cef_extension_flags());
    engine_arc.set_download_preferences(
        effective_download_dir(&initial_settings),
        initial_settings.ask_where_to_save,
    );
    engine_arc.set_site_permissions(initial_settings.site_permissions.clone());
    engine_arc.set_external_protocol_allowlist(
        initial_settings.external_protocol_allowlist.clone(),
    );
    engine_arc.set_privacy_preferences(
        &initial_settings.tracking_prevention,
        initial_settings.do_not_track,
        initial_settings.block_third_party_cookies,
    );
    engine_arc.set_extended_privacy_preferences(
        initial_settings.https_only_mode,
        initial_settings.block_cookie_banners,
        initial_settings.webrtc_protection,
        initial_settings.fingerprint_protection,
    );
    engine_arc.set_page_ux_preferences(
        initial_settings.force_dark_mode,
        initial_settings.password_generator_enabled,
    );
    engine_arc.set_spellcheck_preferences(
        initial_settings.spellcheck_enabled,
        &initial_settings.spellcheck_language,
    );
    set_updater_snapshot_json(updater_snapshot_to_json(&updater_arc.snapshot()));

    // Initialize Chromium/CEF BEFORE Slint/winit creates the host window or starts
    // its Win32 event loop (required with multi_threaded_message_loop = 1 on Windows
    // to prevent Not Responding hangs and cross-thread initialization crashes).
    trace_log("launch_cef_start");
    let _ = engine_arc.launch_cef();
    crash_reporter::reinstall_unhandled_filter();
    trace_log(&format!("launch_cef_done ready={}", engine_arc.is_cef_ready()));

    trace_log("slint_backend_select_start");
    let selector = slint::BackendSelector::new();
    if std::env::var_os("SLINT_BACKEND").is_some() {
        selector.select()?;
    } else {
        selector.backend_name("winit".into()).select()?;
    }
    trace_log("slint_backend_select_done");

    trace_log("app_window_new_start");
    let app = AppWindow::new()?;
    trace_log("app_window_new_done");
    app.set_app_version(SharedString::from(format!("v{}", APP_VERSION)));
    app.set_is_incognito_window(incognito_cli);
    if let Some(ref report) = previous_crash_report {
        app.set_has_crash_report(report.is_crash);
        app.set_crash_report_title(SharedString::from(report.title.as_str()));
        app.set_crash_report_summary(SharedString::from(report.summary.as_str()));
        app.set_crash_report_body(SharedString::from(report.body.as_str()));
        app.set_crash_report_path(SharedString::from(report.path.display().to_string()));
    }
    apply_appearance_to_ui(&app, &engine_arc, &initial_settings);

    let ctx = AppCtx {
        app_weak: app.as_weak(),
        app_data_dir,
        root_data_dir,
        ephemeral_session,
        is_incognito_window: incognito_cli,
        is_secondary_window,
        window_session_file,
        tm: tab_manager_arc,
        eh: extension_host_arc,
        bs: bookmark_store_arc,
        hs: history_store_arc,
        ps: password_store_arc,
        af: autofill_store_arc,
        ss: settings_store_arc,
        ds: download_store_arc,
        fc: favicon_cache_arc,
        cb: command_bus_arc.clone(),
        eng: engine_arc,
        webui: webui_server_arc,
        updater: updater_arc,
        rl: reading_list_arc,
        last_sleep_sweep: Rc::new(RefCell::new(Instant::now())),
        active_profile_id: Rc::new(RefCell::new(profile_id_cli)),
        direct_download_controls: Arc::new(Mutex::new(HashMap::new())),
        last_synced_url_tab: Rc::new(RefCell::new(String::new())),
        cached_bg_image: Rc::new(RefCell::new((String::new(), None))),
        cached_ext_icons: Rc::new(RefCell::new(HashMap::new())),
        cached_ext_popup_sizes: Rc::new(RefCell::new(HashMap::new())),
        pending_store_installs: Arc::new(Mutex::new(Vec::new())),
        pending_ext_updates: Arc::new(Mutex::new(Vec::new())),
        pending_download_boosts: Arc::new(Mutex::new(Vec::new())),
        pending_save_login: Rc::new(RefCell::new(None)),
        suppress_window_close_until: Rc::new(RefCell::new(None)),
        dom_fs_tab_id: Rc::new(RefCell::new(None)),
        was_win_fs_before_dom: Rc::new(Cell::new(false)),
        ctx_page_target: Rc::new(RefCell::new((String::new(), String::new()))),
        last_bg_signature: Rc::new(RefCell::new(String::new())),
        last_page_menu_event: Rc::new(RefCell::new(None)),
        site_info_target: Rc::new(RefCell::new((String::new(), String::new(), false))),
        site_data_state: Rc::new(RefCell::new(SiteDataState::new())),
        site_media_state: Rc::new(RefCell::new(SiteMediaState::new())),
        site_media_request_id: Arc::new(AtomicU64::new(0)),
        site_media_updates: Arc::new(Mutex::new(Vec::new())),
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
    let last_force_dark_mode = Rc::new(Cell::new(initial_settings.force_dark_mode));
    let tray_rx: Rc<RefCell<Option<std::sync::mpsc::Receiver<TrayCommand>>>> =
        Rc::new(RefCell::new(None));
    if !is_secondary_window && !incognito_cli {
        let (tx, rx) = std::sync::mpsc::channel::<TrayCommand>();
        system_tray::start(tx);
        *tray_rx.borrow_mut() = Some(rx);
    }
    let popup_shadow = Rc::new(RefCell::new(PopupShadowWindow::new(ShadowPreset::Popup)));
    let status_shadow = Rc::new(RefCell::new(PopupShadowWindow::new(ShadowPreset::Tooltip)));
    let tooltip_shadow = Rc::new(RefCell::new(PopupShadowWindow::new(ShadowPreset::Tooltip)));
    {
        let allow_close = allow_window_close.clone();
        let suppress_until = ctx.suppress_window_close_until.clone();
        let ps = popup_shadow.clone();
        let ss = status_shadow.clone();
        let ts = tooltip_shadow.clone();
        let weak_ui = app.as_weak();
        let c_close = ctx.clone();
        app.window().on_close_requested(move || {
            if allow_close.get() {
                destroy_overlay_shadows(&ps, &ss, &ts);
                return slint::CloseRequestResponse::HideWindow;
            }
            if let Some(deadline) = *suppress_until.borrow() {
                if Instant::now() < deadline {
                    return slint::CloseRequestResponse::KeepWindowShown;
                }
            }
            if c_close.is_secondary_window && !c_close.ephemeral_session {
                let tabs = c_close.tm.list_tabs();
                let only_blank = tabs.len() <= 1
                    && tabs
                        .first()
                        .map(|t| t.url == "aurora://start" || t.url.is_empty())
                        .unwrap_or(true);
                if only_blank {
                    let _ = std::fs::remove_file(&c_close.window_session_file);
                } else {
                    c_close.persist_session();
                }
            } else {
                c_close.persist_session();
            }
            if !c_close.is_secondary_window
                && !c_close.is_incognito_window
                && c_close.ss.get().run_in_background
            {
                if let Some(ui) = weak_ui.upgrade() {
                    clear_overlays_and_destroy_shadows(&ui, &ps, &ss, &ts);
                } else {
                    destroy_overlay_shadows(&ps, &ss, &ts);
                }
                return slint::CloseRequestResponse::HideWindow;
            }
            allow_close.set(true);
            if let Some(ui) = weak_ui.upgrade() {
                clear_overlays_and_destroy_shadows(&ui, &ps, &ss, &ts);
            } else {
                destroy_overlay_shadows(&ps, &ss, &ts);
            }
            slint::CloseRequestResponse::HideWindow
        });
    }

    let window_drag_suppress_until: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));

    {
        let c = ctx.clone();
        app.on_minimize_window_requested(move || {
            let c2 = c.clone();
            slint::Timer::single_shot(Duration::from_millis(0), move || {
                if let Some(ui) = c2.ui() {
                    ui.window().with_winit_window(|w| w.set_minimized(true));
                }
            });
        });
    }

    {
        let c = ctx.clone();
        app.on_maximize_window_requested(move || {
            let c2 = c.clone();
            slint::Timer::single_shot(Duration::from_millis(0), move || {
                if let Some(ui) = c2.ui() {
                    let next = ui
                        .window()
                        .with_winit_window(|w| {
                            let target = !w.is_maximized();
                            w.set_maximized(target);
                            target
                        })
                        .unwrap_or_else(|| !ui.get_is_maximized());
                    ui.set_is_maximized(next);
                    sync_cef_viewport_for_active_tab(&ui, &c2.tm, &c2.eng);
                }
            });
        });
    }

    {
        let c = ctx.clone();
        let allow_close = allow_window_close.clone();
        let ps = popup_shadow.clone();
        let ss = status_shadow.clone();
        let ts = tooltip_shadow.clone();
        app.on_close_window_requested(move || {
            if !c.is_secondary_window
                && !c.is_incognito_window
                && c.ss.get().run_in_background
            {
                c.persist_session();
                if let Some(ui) = c.ui() {
                    clear_overlays_and_destroy_shadows(&ui, &ps, &ss, &ts);
                    let _ = ui.hide();
                } else {
                    destroy_overlay_shadows(&ps, &ss, &ts);
                }
                return;
            }
            allow_close.set(true);
            if let Some(ui) = c.ui() {
                clear_overlays_and_destroy_shadows(&ui, &ps, &ss, &ts);
            } else {
                destroy_overlay_shadows(&ps, &ss, &ts);
            }
            let c2 = c.clone();
            let ps2 = ps.clone();
            let ss2 = ss.clone();
            let ts2 = ts.clone();
            slint::Timer::single_shot(Duration::from_millis(0), move || {
                destroy_overlay_shadows(&ps2, &ss2, &ts2);
                if let Some(ui) = c2.ui() {
                    let _ = ui.hide();
                }
                let _ = slint::quit_event_loop();
            });
        });
    }

    {
        let c = ctx.clone();
        let allow_close = allow_window_close.clone();
        let ps = popup_shadow.clone();
        let ss = status_shadow.clone();
        let ts = tooltip_shadow.clone();
        app.on_exit_browser_requested(move || {
            allow_close.set(true);
            if let Some(ui) = c.ui() {
                clear_overlays_and_destroy_shadows(&ui, &ps, &ss, &ts);
            } else {
                destroy_overlay_shadows(&ps, &ss, &ts);
            }
            let c2 = c.clone();
            let ps2 = ps.clone();
            let ss2 = ss.clone();
            let ts2 = ts.clone();
            slint::Timer::single_shot(Duration::from_millis(0), move || {
                destroy_overlay_shadows(&ps2, &ss2, &ts2);
                if let Some(ui) = c2.ui() {
                    let _ = ui.hide();
                }
                let _ = slint::quit_event_loop();
            });
        });
    }

    {
        let c = ctx.clone();
        let drag_suppress = window_drag_suppress_until.clone();
        app.on_start_window_drag(move || {
            drag_suppress.set(Some(Instant::now() + Duration::from_millis(320)));
            let c2 = c.clone();
            slint::Timer::single_shot(Duration::from_millis(0), move || {
                if !is_win32_lbutton_down() {
                    return;
                }
                if let Some(ui) = c2.ui() {
                    if !ui.get_is_maximized() && !ui.get_is_fullscreen() {
                        trace_log("start_window_drag");
                        ui.window().with_winit_window(|w| {
                            let _ = w.drag_window();
                        });
                    }
                }
            });
        });
    }

    {
        let c = ctx.clone();
        let drag_suppress = window_drag_suppress_until.clone();
        app.on_start_window_resize(move |dir_str| {
            use winit::window::ResizeDirection;
            let Some(dir) = (match dir_str.as_str() {
                "north" => Some(ResizeDirection::North),
                "south" => Some(ResizeDirection::South),
                "east" => Some(ResizeDirection::East),
                "west" => Some(ResizeDirection::West),
                "north-east" => Some(ResizeDirection::NorthEast),
                "north-west" => Some(ResizeDirection::NorthWest),
                "south-east" => Some(ResizeDirection::SouthEast),
                "south-west" => Some(ResizeDirection::SouthWest),
                _ => None,
            }) else {
                return;
            };
            drag_suppress.set(Some(Instant::now() + Duration::from_millis(320)));
            let c2 = c.clone();
            let dir_label = dir_str.to_string();
            slint::Timer::single_shot(Duration::from_millis(0), move || {
                if !is_win32_lbutton_down() {
                    return;
                }
                if let Some(ui) = c2.ui() {
                    if !ui.get_is_maximized() && !ui.get_is_fullscreen() {
                        trace_log(&format!("start_window_resize {}", dir_label));
                        ui.window().with_winit_window(|w| {
                            w.set_resizable(true);
                            let _ = w.drag_resize_window(dir);
                        });
                    }
                }
            });
        });
    }

    {
        let c = ctx.clone();
        app.on_resize_window_preset_requested(move |preset| {
            let preset_s = preset.to_string();
            let c2 = c.clone();
            slint::Timer::single_shot(Duration::from_millis(0), move || {
                let Some(ui) = c2.ui() else {
                    return;
                };
                if preset_s == "maximize" {
                    let next = ui
                        .window()
                        .with_winit_window(|w| {
                            if w.fullscreen().is_some() {
                                w.set_fullscreen(None);
                            }
                            let target = !w.is_maximized();
                            w.set_maximized(target);
                            target
                        })
                        .unwrap_or_else(|| !ui.get_is_maximized());
                    if let Some(fs_tid) = c2.dom_fs_tab_id.borrow_mut().take() {
                        c2.eng.exit_dom_fullscreen(&fs_tid);
                    }
                    c2.was_win_fs_before_dom.set(false);
                    ui.set_is_fullscreen(false);
                    ui.set_is_maximized(next);
                    sync_cef_viewport_for_active_tab(&ui, &c2.tm, &c2.eng);
                    return;
                }

                let hwnd_opt = resolve_win32_hwnd(ui.window());
                if let Some(fs_tid) = c2.dom_fs_tab_id.borrow_mut().take() {
                    c2.eng.exit_dom_fullscreen(&fs_tid);
                }
                c2.was_win_fs_before_dom.set(false);
                ui.set_is_fullscreen(false);
                ui.set_is_maximized(false);

                let applied = ui.window().with_winit_window(|w| {
                    w.set_resizable(true);
                    if w.fullscreen().is_some() {
                        w.set_fullscreen(None);
                    }
                    if w.is_maximized() {
                        w.set_maximized(false);
                    }
                    let scale = w.scale_factor().max(1.0) as f32;
                    let (wx, wy, ww, wh) = hwnd_opt
                        .and_then(monitor_work_area_for_hwnd)
                        .or_else(|| {
                            w.current_monitor().map(|m| {
                                let pos = m.position();
                                let sz = m.size();
                                (
                                    pos.x,
                                    pos.y,
                                    sz.width as i32,
                                    (sz.height as i32 - (48.0 * scale).round() as i32).max(460),
                                )
                            })
                        })
                        .unwrap_or((0, 0, 1440, 900));

                    match preset_s.as_str() {
                        "half-left" => {
                            let pw = (ww / 2).max((680.0 * scale).round() as i32).min(ww);
                            let ph = wh.max((460.0 * scale).round() as i32);
                            w.set_outer_position(winit::dpi::PhysicalPosition::new(wx, wy));
                            let _ = w.request_inner_size(winit::dpi::PhysicalSize::new(
                                pw as u32,
                                ph as u32,
                            ));
                        }
                        "half-right" => {
                            let pw = (ww / 2).max((680.0 * scale).round() as i32).min(ww);
                            let ph = wh.max((460.0 * scale).round() as i32);
                            w.set_outer_position(winit::dpi::PhysicalPosition::new(
                                wx + (ww - pw).max(0),
                                wy,
                            ));
                            let _ = w.request_inner_size(winit::dpi::PhysicalSize::new(
                                pw as u32,
                                ph as u32,
                            ));
                        }
                        "compact" => {
                            let lw = 920.0_f32.min((ww as f32 / scale) - 24.0).max(680.0);
                            let lh = 620.0_f32.min((wh as f32 / scale) - 24.0).max(460.0);
                            let pw = (lw * scale).round() as i32;
                            let ph = (lh * scale).round() as i32;
                            let px = wx + ((ww - pw) / 2).max(0);
                            let py = wy + ((wh - ph) / 2).max(0);
                            w.set_outer_position(winit::dpi::PhysicalPosition::new(px, py));
                            let _ = w.request_inner_size(winit::dpi::LogicalSize::new(
                                lw as f64,
                                lh as f64,
                            ));
                        }
                        _ => {
                            let lw = 1320.0_f32.min((ww as f32 / scale) - 24.0).max(680.0);
                            let lh = 840.0_f32.min((wh as f32 / scale) - 24.0).max(460.0);
                            let pw = (lw * scale).round() as i32;
                            let ph = (lh * scale).round() as i32;
                            let px = wx + ((ww - pw) / 2).max(0);
                            let py = wy + ((wh - ph) / 2).max(0);
                            w.set_outer_position(winit::dpi::PhysicalPosition::new(px, py));
                            let _ = w.request_inner_size(winit::dpi::LogicalSize::new(
                                lw as f64,
                                lh as f64,
                            ));
                        }
                    }
                });
                if applied.is_none() {
                    let (lw, lh) = if preset_s == "compact" {
                        (920.0, 620.0)
                    } else {
                        (1320.0, 840.0)
                    };
                    ui.window().set_size(slint::LogicalSize::new(lw, lh));
                }
                sync_cef_viewport_for_active_tab(&ui, &c2.tm, &c2.eng);
            });
        });
    }

    {
        let c = ctx.clone();
        let drag_suppress = window_drag_suppress_until.clone();
        app.on_focus_parent_window_requested(move || {
            c.eng.set_ui_holds_focus(true);
            c.eng.focus_parent_window();
            let eng = c.eng.clone();
            let ds = drag_suppress.clone();
            slint::Timer::single_shot(Duration::from_millis(12), move || {
                let dragging = ds.get().map(|t| Instant::now() < t).unwrap_or(false);
                if !dragging && !is_vk_down(VK_LEFT_BTN) {
                    eng.focus_parent_hwnd_no_attach();
                }
            });
        });
    }

    {
        let c_init = ctx.clone();
        slint::Timer::single_shot(Duration::from_millis(0), move || {
            if let Some(ui) = c_init.ui() {
                ui.window().with_winit_window(|w| w.set_resizable(true));
                sync_window_corner_radius(&ui, None);
            }
        });
    }

    {
        let c = ctx.clone();
        let drag_suppress = window_drag_suppress_until.clone();
        let ctrl_down = Rc::new(Cell::new(false));
        let wheel_accum = Rc::new(Cell::new(0.0f32));
        let pending_resize: Rc<Cell<Option<(i32, i32)>>> = Rc::new(Cell::new(None));
        let pending_scale_sync: Rc<Cell<bool>> = Rc::new(Cell::new(false));
        let resize_scheduled: Rc<Cell<bool>> = Rc::new(Cell::new(false));
        let mouse_focus_scheduled: Rc<Cell<bool>> = Rc::new(Cell::new(false));
        let repaint_scheduled: Rc<Cell<bool>> = Rc::new(Cell::new(false));
        let move_repaint_scheduled: Rc<Cell<bool>> = Rc::new(Cell::new(false));
        app.window().on_winit_window_event(move |_win, event| {
            // Never perform synchronous winit access, Win32 SetFocus/AttachThreadInput,
            // Slint callback invocations, or CEF HWND updates directly inside
            // `on_winit_window_event`. Defer all side effects cleanly onto the next tick.
            match event {
                winit::event::WindowEvent::ModifiersChanged(mods) => {
                    let ctrl = mods.state().control_key();
                    ctrl_down.set(ctrl);
                    if !ctrl {
                        wheel_accum.set(0.0);
                    }
                }
                winit::event::WindowEvent::MouseWheel { delta, .. } => {
                    if ctrl_down.get() || is_win32_ctrl_down() {
                        let step_delta = match delta {
                            winit::event::MouseScrollDelta::LineDelta(_, y) => {
                                if (*y).abs() > 0.01 {
                                    (*y).clamp(-1.0, 1.0) * 120.0
                                } else {
                                    0.0
                                }
                            }
                            winit::event::MouseScrollDelta::PixelDelta(pos) => pos.y as f32,
                        };
                        if step_delta.abs() > 0.01 {
                            let mut acc = wheel_accum.get() + step_delta;
                            let mut zoom_steps: i32 = 0;
                            while acc >= 120.0 && zoom_steps < 2 {
                                zoom_steps += 1;
                                acc -= 120.0;
                            }
                            while acc <= -120.0 && zoom_steps > -2 {
                                zoom_steps -= 1;
                                acc += 120.0;
                            }
                            wheel_accum.set(acc);
                            if zoom_steps != 0 {
                                let c2 = c.clone();
                                slint::Timer::single_shot(Duration::from_millis(0), move || {
                                    if let Some(ui) = c2.ui() {
                                        if ui.get_active_panel().is_empty() {
                                            if let Some(active) = c2.tm.active_tab() {
                                                if tab_uses_cef(&active.url, &c2.eng) {
                                                    if zoom_steps > 0 {
                                                        for _ in 0..zoom_steps {
                                                            ui.invoke_zoom_in_requested();
                                                        }
                                                    } else {
                                                        for _ in 0..(-zoom_steps) {
                                                            ui.invoke_zoom_out_requested();
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                });
                            }
                        }
                    }
                }
                winit::event::WindowEvent::MouseInput {
                    state: winit::event::ElementState::Pressed,
                    button,
                    ..
                } => match button {
                    winit::event::MouseButton::Back => {
                        let c2 = c.clone();
                        slint::Timer::single_shot(Duration::from_millis(0), move || {
                            if let Some(ui) = c2.ui() {
                                if ui.get_active_panel().is_empty() {
                                    handle_tab_history_step(&c2, false);
                                }
                            }
                        });
                    }
                    winit::event::MouseButton::Forward => {
                        let c2 = c.clone();
                        slint::Timer::single_shot(Duration::from_millis(0), move || {
                            if let Some(ui) = c2.ui() {
                                if ui.get_active_panel().is_empty() {
                                    handle_tab_history_step(&c2, true);
                                }
                            }
                        });
                    }
                    _ => {
                        if !mouse_focus_scheduled.replace(true) {
                            let flag = mouse_focus_scheduled.clone();
                            let eng = c.eng.clone();
                            let ds = drag_suppress.clone();
                            let c2 = c.clone();
                            slint::Timer::single_shot(Duration::from_millis(0), move || {
                                flag.set(false);
                                // Never call SetFocus mid-click while a context menu/popup is open
                                // or while the left mouse button is still held down: doing so
                                // triggers WM_KILLFOCUS/WM_CAPTURECHANGED and drops Slint clicks.
                                let panel_open = c2
                                    .ui()
                                    .map(|ui| !ui.get_active_panel().is_empty())
                                    .unwrap_or(false);
                                if panel_open {
                                    return;
                                }
                                if eng.is_child_hwnd_focused() {
                                    eng.focus_parent_window();
                                    let eng2 = eng.clone();
                                    let ds2 = ds.clone();
                                    let c3 = c2.clone();
                                    slint::Timer::single_shot(
                                        Duration::from_millis(12),
                                        move || {
                                            let dragging = ds2
                                                .get()
                                                .map(|t| Instant::now() < t)
                                                .unwrap_or(false);
                                            let still_open = c3
                                                .ui()
                                                .map(|ui| !ui.get_active_panel().is_empty())
                                                .unwrap_or(false);
                                            if !dragging && !still_open && !is_vk_down(VK_LEFT_BTN)
                                            {
                                                eng2.focus_parent_hwnd_no_attach();
                                            }
                                        },
                                    );
                                }
                            });
                        }
                    }
                },
                winit::event::WindowEvent::HoveredFile(path) => {
                    let is_ext_pkg = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.eq_ignore_ascii_case("crx") || e.eq_ignore_ascii_case("zip"))
                        .unwrap_or(false);
                    if is_ext_pkg {
                        let c2 = c.clone();
                        let fname = path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("extension")
                            .to_string();
                        slint::Timer::single_shot(Duration::from_millis(0), move || {
                            if let Some(ui) = c2.ui() {
                                ui.set_ext_status_banner(SharedString::from(format!(
                                    "Drop \"{}\" to install extension package.",
                                    fname
                                )));
                            }
                        });
                    }
                }
                winit::event::WindowEvent::HoveredFileCancelled => {
                    let c2 = c.clone();
                    slint::Timer::single_shot(Duration::from_millis(0), move || {
                        if let Some(ui) = c2.ui() {
                            if ui
                                .get_ext_status_banner()
                                .as_str()
                                .starts_with("Drop \"")
                            {
                                ui.set_ext_status_banner(SharedString::from(""));
                            }
                        }
                    });
                }
                winit::event::WindowEvent::DroppedFile(path) => {
                    let is_ext_pkg = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.eq_ignore_ascii_case("crx") || e.eq_ignore_ascii_case("zip"))
                        .unwrap_or(false);
                    if is_ext_pkg {
                        let dropped = path.clone();
                        let c2 = c.clone();
                        slint::Timer::single_shot(Duration::from_millis(0), move || {
                            if let Some(ui) = c2.ui() {
                                let fname = dropped
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .unwrap_or("extension");
                                ui.set_store_installing(true);
                                ui.set_ext_status_banner(SharedString::from(format!(
                                    "Verifying and installing \"{}\"...",
                                    fname
                                )));
                            }
                            let eh = c2.eh.clone();
                            let queue = c2.pending_store_installs.clone();
                            std::thread::spawn(move || {
                                let res = eh.install_from_archive_file(&dropped);
                                if let Ok(mut q) = queue.lock() {
                                    q.push(res);
                                }
                            });
                        });
                    }
                }
                winit::event::WindowEvent::Resized(new_size) => {
                    pending_resize.set(Some((new_size.width as i32, new_size.height as i32)));
                    if !resize_scheduled.replace(true) {
                        let sched = resize_scheduled.clone();
                        let pr = pending_resize.clone();
                        let ps = pending_scale_sync.clone();
                        let c2 = c.clone();
                        slint::Timer::single_shot(Duration::from_millis(0), move || {
                            sched.set(false);
                            let sz = pr.take();
                            let scale_dirty = ps.replace(false);
                            if let Some(ui) = c2.ui() {
                                let actual_max = ui
                                    .window()
                                    .with_winit_window(|w| w.is_maximized())
                                    .unwrap_or_else(|| ui.window().is_maximized());
                                if ui.get_is_maximized() != actual_max {
                                    ui.set_is_maximized(actual_max);
                                }
                                let override_sz = if scale_dirty {
                                    ui.window()
                                        .with_winit_window(|w| {
                                            let s = w.inner_size();
                                            (s.width as i32, s.height as i32)
                                        })
                                        .or(sz)
                                } else {
                                    sz
                                };
                                sync_cef_viewport_for_active_tab_with_size(
                                    &ui,
                                    &c2.tm,
                                    &c2.eng,
                                    override_sz,
                                );
                            }
                        });
                    }
                }
                winit::event::WindowEvent::ScaleFactorChanged { .. } => {
                    pending_scale_sync.set(true);
                    if !resize_scheduled.replace(true) {
                        let sched = resize_scheduled.clone();
                        let pr = pending_resize.clone();
                        let ps = pending_scale_sync.clone();
                        let c2 = c.clone();
                        slint::Timer::single_shot(Duration::from_millis(0), move || {
                            sched.set(false);
                            let sz = pr.take();
                            let _ = ps.replace(false);
                            if let Some(ui) = c2.ui() {
                                let override_sz = ui
                                    .window()
                                    .with_winit_window(|w| {
                                        let s = w.inner_size();
                                        (s.width as i32, s.height as i32)
                                    })
                                    .or(sz);
                                let actual_max = ui
                                    .window()
                                    .with_winit_window(|w| w.is_maximized())
                                    .unwrap_or_else(|| ui.window().is_maximized());
                                if ui.get_is_maximized() != actual_max {
                                    ui.set_is_maximized(actual_max);
                                }
                                sync_cef_viewport_for_active_tab_with_size(
                                    &ui,
                                    &c2.tm,
                                    &c2.eng,
                                    override_sz,
                                );
                            }
                        });
                    }
                }
                winit::event::WindowEvent::Focused(true)
                | winit::event::WindowEvent::Occluded(false) => {
                    if !repaint_scheduled.replace(true) {
                        let sched = repaint_scheduled.clone();
                        let c2 = c.clone();
                        slint::Timer::single_shot(Duration::from_millis(16), move || {
                            sched.set(false);
                            if let Some(ui) = c2.ui() {
                                sync_cef_viewport_for_active_tab(&ui, &c2.tm, &c2.eng);
                                if let Some(active) = c2.tm.active_tab() {
                                    let split_vis = ui.get_split_tabs_enabled()
                                        && !ui.get_split_url().trim().is_empty()
                                        && tab_uses_cef(ui.get_split_url().as_str(), &c2.eng);
                                    c2.eng.request_active_viewport_repaint(
                                        &active.id,
                                        split_vis,
                                        ui.get_side_panel_open(),
                                        false,
                                    );
                                }
                            }
                        });
                    }
                }
                winit::event::WindowEvent::Moved(_) => {
                    if !move_repaint_scheduled.replace(true) {
                        let sched = move_repaint_scheduled.clone();
                        let c2 = c.clone();
                        slint::Timer::single_shot(Duration::from_millis(80), move || {
                            sched.set(false);
                            if let Some(ui) = c2.ui() {
                                if let Some(active) = c2.tm.active_tab() {
                                    let split_vis = ui.get_split_tabs_enabled()
                                        && !ui.get_split_url().trim().is_empty()
                                        && tab_uses_cef(ui.get_split_url().as_str(), &c2.eng);
                                    c2.eng.request_active_viewport_repaint(
                                        &active.id,
                                        split_vis,
                                        ui.get_side_panel_open(),
                                        true,
                                    );
                                }
                            }
                        });
                    }
                }
                _ => {}
            }
            EventResult::Propagate
        });
    }

    // ========================================================================
    // Navigation & Omnibox Callbacks
    // ========================================================================
    {
        let c = ctx.clone();
        app.on_navigate_requested(move |input| {
            let trimmed_input = input.trim();
            if is_omnibox_external_protocol_input(trimmed_input) {
                if let Some(tab) = c.tm.active_tab() {
                    let inc = c.is_incognito_window || tab.is_incognito;
                    c.eng
                        .queue_external_protocol_from_ui(&tab.id, &tab.url, trimmed_input, inc);
                    if let Some(ui) = c.ui() {
                        c.sync(&ui, true);
                    }
                    return;
                }
            }
            if let Some(tab) = navigate_active_tab_and_sync(&c, input.as_str(), false) {
                let _ = c.cb.dispatch(
                    "navigation",
                    &BrowserCommand::Navigate {
                        tab_id: tab.id,
                        url: tab.url,
                    },
                );
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_open_url_new_tab_requested(move |url| {
            let trimmed = url.trim();
            if !is_safe_openable_url(trimmed) {
                return;
            }
            let use_incog = c.is_incognito_window
                || c.tm
                    .active_tab()
                    .map(|t| t.is_incognito)
                    .unwrap_or(false);
            let tab = if use_incog {
                c.tm.open_incognito_tab(trimmed)
            } else {
                c.tm.open_tab(trimmed, None)
            };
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
            ui.set_omnibox_selected_index(-1);
            let trimmed = query.trim();
            if trimmed.is_empty() {
                ui.set_omnibox_suggestions(ModelRc::default());
                if ui.get_active_panel() == "omnibox" {
                    ui.set_active_panel(SharedString::from(""));
                }
                sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                return;
            }
            let items: Vec<OmniboxSuggestionData> = c.bs.with_entries(|bookmarks| {
                c.hs.with_entries(|history| {
                    c.tm.suggest_omnibox(trimmed, bookmarks, history)
                        .into_iter()
                        .map(|s| OmniboxSuggestionData {
                            title: SharedString::from(s.title),
                            url: SharedString::from(s.url),
                            kind: SharedString::from(s.kind),
                            badge: SharedString::from(s.badge),
                        })
                        .collect()
                })
            });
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
        app.on_start_search_query_edited(move |query| {
            let Some(ui) = c.ui() else {
                return;
            };
            let trimmed = query.trim();
            if trimmed.is_empty() {
                ui.set_start_search_suggestions(ModelRc::default());
                return;
            }
            let items: Vec<OmniboxSuggestionData> = c.bs.with_entries(|bookmarks| {
                c.hs.with_entries(|history| {
                    c.tm.suggest_omnibox(trimmed, bookmarks, history)
                        .into_iter()
                        .map(|s| OmniboxSuggestionData {
                            title: SharedString::from(s.title),
                            url: SharedString::from(s.url),
                            kind: SharedString::from(s.kind),
                            badge: SharedString::from(s.badge),
                        })
                        .collect()
                })
            });
            ui.set_start_search_suggestions(ModelRc::from(Rc::new(VecModel::from(items))));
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
                    let web_or_webui = !is_internal_url(&active.url)
                        || (is_cef_webui_url(&active.url) && c.eng.is_cef_ready());
                    if web_or_webui && c.eng.reload_tab(&active.id) {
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
        app.on_hard_reload_requested(move || {
            if let Some(active) = c.tm.active_tab() {
                let _ = c.cb.dispatch(
                    "navigation",
                    &BrowserCommand::Reload {
                        tab_id: active.id.clone(),
                    },
                );
                if let Some(ui) = c.ui() {
                    let web_or_webui = !is_internal_url(&active.url)
                        || (is_cef_webui_url(&active.url) && c.eng.is_cef_ready());
                    if web_or_webui && c.eng.hard_reload_tab(&active.id) {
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
        app.on_empty_cache_hard_reload_requested(move || {
            if let Some(active) = c.tm.active_tab() {
                let _ = c.cb.dispatch(
                    "navigation",
                    &BrowserCommand::Reload {
                        tab_id: active.id.clone(),
                    },
                );
                if let Some(ui) = c.ui() {
                    let web_or_webui = !is_internal_url(&active.url)
                        || (is_cef_webui_url(&active.url) && c.eng.is_cef_ready());
                    if web_or_webui
                        && c.eng
                            .empty_cache_and_hard_reload_tab(&active.id, &active.url)
                    {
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
                if !active.url.starts_with("aurora://") {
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
                    if !target.url.starts_with("aurora://") && c.eng.reload_tab(&target.id) {
                        c.tm.set_tab_loading(&target.id, true);
                        c.sync(&ui, false);
                        sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                        return;
                    }
                    if c.tm.active_tab().map(|a| a.id == target.id).unwrap_or(false) {
                        c.nav_and_sync(&ui, &target.id, &target.url, true);
                    } else if !target.url.starts_with("aurora://") {
                        if let Some(hwnd) = resolve_win32_hwnd(ui.window()) {
                            let ((mx, my, mw, mh), _) = compute_viewport_layout_rects(&ui);
                            c.eng.mount_tab_in_hwnd_with_options(
                                &target.id,
                                hwnd,
                                &target.url,
                                mx,
                                my,
                                mw,
                                mh,
                                target.is_incognito,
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
                if !active.url.starts_with("aurora://") {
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

    // Password Manager & Autofill callbacks
    {
        let c = ctx.clone();
        app.on_password_fill_requested(move |id| {
            if let Some(active) = c.tm.active_tab() {
                if let Ok(entry) = c.ps.get_entry_secret(id.as_str()) {
                    let totp = if !entry.totp_secret.is_empty() {
                        generate_totp_now(&entry.totp_secret)
                            .map(|t| t.code)
                            .unwrap_or_default()
                    } else {
                        String::new()
                    };
                    let cred = AutofillMatch {
                        id: entry.id.clone(),
                        username: entry.username,
                        password: entry.password,
                        totp,
                    };
                    let filled = c.eng.autofill_tab_credentials(&active.id, &entry.origin, &[cred]);
                    if let Some(ui) = c.ui() {
                        if filled {
                            c.ps.mark_used(&entry.id);
                            ui.set_pm_status_banner(SharedString::from(""));
                            ui.set_active_panel(SharedString::from(""));
                            ui.invoke_panel_changed(SharedString::from(""));
                        } else {
                            ui.set_pm_status_banner(SharedString::from(
                                "Origin mismatch or page not ready — use Copy instead.",
                            ));
                        }
                    }
                }
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_password_copy_user_requested(move |id| {
            if let Ok(entry) = c.ps.get_entry_secret(id.as_str()) {
                copy_string_to_clipboard(&entry.username);
                if let Some(ui) = c.ui() {
                    ui.set_pm_status_banner(SharedString::from("Username copied"));
                }
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_password_copy_pass_requested(move |id| {
            if let Ok(entry) = c.ps.get_entry_secret(id.as_str()) {
                copy_string_to_clipboard(&entry.password);
                c.ps.mark_used(&entry.id);
                if let Some(ui) = c.ui() {
                    ui.set_pm_status_banner(SharedString::from("Password copied"));
                }
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_password_copy_totp_requested(move |id| {
            if let Ok(entry) = c.ps.get_entry_secret(id.as_str()) {
                if let Some(code) = generate_totp_now(&entry.totp_secret) {
                    copy_string_to_clipboard(&code.code);
                    if let Some(ui) = c.ui() {
                        ui.set_pm_status_banner(SharedString::from(format!(
                            "2FA code {} copied ({}s left)",
                            code.code, code.seconds_remaining
                        )));
                    }
                }
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_password_generate_copy_requested(move || {
            let gen = generate_password(&GeneratorOptions::default());
            copy_string_to_clipboard(&gen.value);
            if let Some(ui) = c.ui() {
                ui.set_pm_status_banner(SharedString::from(format!(
                    "Strong password copied ({} bits)",
                    gen.entropy_bits
                )));
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_password_lock_requested(move || {
            c.ps.lock();
            if let Some(ui) = c.ui() {
                sync_site_passwords_popover(&ui, &c);
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_password_unlock_requested(move |pw| {
            if let Some(ui) = c.ui() {
                match c.ps.unlock(pw.as_str()) {
                    Ok(()) => {
                        ui.set_pm_unlock_password(SharedString::from(""));
                        ui.set_pm_unlock_error(SharedString::from(""));
                        ui.set_pm_status_banner(SharedString::from("Vault unlocked"));
                        sync_site_passwords_popover(&ui, &c);
                    }
                    Err(err) => {
                        ui.set_pm_unlock_error(SharedString::from(err));
                    }
                }
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_save_login_accept_requested(move || {
            let cap_opt = c.pending_save_login.borrow_mut().take();
            if let Some(cap) = cap_opt {
                let _ = c.ps.upsert_entry(UpsertPasswordInput {
                    id: cap.existing_id,
                    title: String::new(),
                    origin: cap.origin,
                    username: cap.username,
                    password: cap.password,
                    notes: String::new(),
                    totp_secret: String::new(),
                    category: "login".to_string(),
                    tags: Vec::new(),
                    favorite: false,
                });
            }
            if let Some(ui) = c.ui() {
                if ui.get_active_panel() == "save-login" {
                    ui.set_active_panel(SharedString::from(""));
                    ui.invoke_panel_changed(SharedString::from(""));
                    sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                    ui.window().request_redraw();
                }
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_save_login_never_requested(move || {
            let cap_opt = c.pending_save_login.borrow_mut().take();
            if let Some(cap) = cap_opt {
                let _ = c.ps.add_never_save_origin(&cap.origin);
            }
            if let Some(ui) = c.ui() {
                if ui.get_active_panel() == "save-login" {
                    ui.set_active_panel(SharedString::from(""));
                    ui.invoke_panel_changed(SharedString::from(""));
                    sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                    ui.window().request_redraw();
                }
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_save_login_dismiss_requested(move || {
            c.pending_save_login.borrow_mut().take();
            if let Some(ui) = c.ui() {
                if ui.get_active_panel() == "save-login" {
                    ui.set_active_panel(SharedString::from(""));
                    ui.invoke_panel_changed(SharedString::from(""));
                    sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                    ui.window().request_redraw();
                }
            }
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
                if navigate_active_tab_and_sync(&c, &target, false).is_some() {
                    return;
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
            handle_tab_history_step(&c, false);
        });
    }

    {
        let c = ctx.clone();
        app.on_go_forward_requested(move || {
            handle_tab_history_step(&c, true);
        });
    }

    {
        let c = ctx.clone();
        app.on_go_home_requested(move || {
            let home_url = c.ss.get().startup_url;
            let normalized = if home_url.trim().is_empty() {
                "aurora://start".to_string()
            } else {
                modules::tab_manager::normalize_omnibox_input_with_engine(
                    &home_url,
                    &c.ss.get().default_search_engine,
                )
            };
            let _ = navigate_active_tab_and_sync(&c, &normalized, true);
        });
    }

    // ========================================================================
    // Tab Lifecycle & Tab Right-Click Context Menu Callbacks
    // ========================================================================
    {
        let c = ctx.clone();
        app.on_new_tab_requested(move || {
            let active_group = c.tm.active_group_id().filter(|gid| {
                gid != modules::tab_manager::UNGROUPED_FILTER_ID
            });
            if c.is_incognito_window {
                let tab = c.tm.open_incognito_tab("aurora://start");
                if let Some(gid) = active_group.as_deref() {
                    c.tm.add_tab_to_group(&tab.id, gid);
                }
            } else if let Some(gid) = active_group {
                c.tm.open_tab_with_group("aurora://start", Some("New Tab"), Some(gid));
            } else {
                c.tm.open_tab("aurora://start", Some("New Tab"));
            }
            c.persist_session();
            if let Some(ui) = c.ui() {
                if ui.get_active_panel() == "omnibox" {
                    ui.set_active_panel(SharedString::from(""));
                }
                c.sync(&ui, true);
                sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                ui.invoke_focus_address_bar();
            }
            if let Some(active) = c.tm.active_tab() {
                c.webui.broadcast_all_tab_event(
                    "created",
                    &active.url,
                    &active.title,
                    "complete",
                    active.is_incognito,
                );
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_new_incognito_tab_requested(move || {
            c.tm.open_incognito_tab("aurora://start");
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
        app.on_new_window_requested(move || {
            spawn_aurora_window(Some("--new-window"));
        });
    }

    {
        app.on_new_incognito_window_requested(move || {
            spawn_aurora_window(Some("--incognito"));
        });
    }

    {
        let c = ctx.clone();
        app.on_new_tab_after_requested(move |anchor_id| {
            let title = if c.is_incognito_window {
                Some("Incognito Tab")
            } else {
                Some("New Tab")
            };
            let _created = c.tm.open_tab_after_with_incognito(
                anchor_id.as_str(),
                "aurora://start",
                title,
                c.is_incognito_window,
            );
            c.persist_session();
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
                c.persist_session();
                if let Some(ui) = c.ui() {
                    c.nav_and_sync(&ui, &tab.id, &tab.url, true);
                }
            }
        });
    }

    // ========================================================================
    // Find in Page, Zoom, Fullscreen, Mute, DevTools, Print & View Source
    // ========================================================================
    {
        let c = ctx.clone();
        app.on_open_find_bar_requested(move || {
            let Some(ui) = c.ui() else {
                return;
            };
            ui.set_find_bar_open(true);
            sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
            ui.invoke_focus_find_bar();
            let q = ui.get_find_query().to_string();
            if !q.is_empty() {
                if let Some(target_id) = active_find_target(&ui, &c.tm, &c.eng) {
                    c.eng.find_in_tab(
                        &target_id,
                        &q,
                        true,
                        ui.get_find_match_case(),
                        false,
                    );
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_find_query_edited(move |query| {
            let Some(ui) = c.ui() else {
                return;
            };
            let q = query.to_string();
            ui.set_find_query(query);
            if q.is_empty() {
                ui.set_find_match_label(SharedString::from(""));
                if let Some(target_id) = active_find_target(&ui, &c.tm, &c.eng) {
                    c.eng.stop_finding(&target_id, true);
                }
            } else if let Some(target_id) = active_find_target(&ui, &c.tm, &c.eng) {
                c.eng.find_in_tab(
                    &target_id,
                    &q,
                    true,
                    ui.get_find_match_case(),
                    false,
                );
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_find_next_requested(move || {
            let Some(ui) = c.ui() else {
                return;
            };
            let q = ui.get_find_query().to_string();
            if q.is_empty() {
                return;
            }
            if let Some(target_id) = active_find_target(&ui, &c.tm, &c.eng) {
                c.eng
                    .find_in_tab(&target_id, &q, true, ui.get_find_match_case(), true);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_find_prev_requested(move || {
            let Some(ui) = c.ui() else {
                return;
            };
            let q = ui.get_find_query().to_string();
            if q.is_empty() {
                return;
            }
            if let Some(target_id) = active_find_target(&ui, &c.tm, &c.eng) {
                c.eng
                    .find_in_tab(&target_id, &q, false, ui.get_find_match_case(), true);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_toggle_find_match_case_requested(move || {
            let Some(ui) = c.ui() else {
                return;
            };
            let next = !ui.get_find_match_case();
            ui.set_find_match_case(next);
            let q = ui.get_find_query().to_string();
            if !q.is_empty() {
                if let Some(target_id) = active_find_target(&ui, &c.tm, &c.eng) {
                    c.eng.find_in_tab(&target_id, &q, true, next, false);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_toggle_find_target_requested(move || {
            let Some(ui) = c.ui() else {
                return;
            };
            if let Some(prev_target) = active_find_target(&ui, &c.tm, &c.eng) {
                c.eng.stop_finding(&prev_target, true);
            }
            let next_split = !ui.get_find_target_split() && ui.get_split_tabs_enabled();
            ui.set_find_target_split(next_split);
            ui.set_find_match_label(SharedString::from(""));
            let q = ui.get_find_query().to_string();
            if !q.is_empty() {
                if let Some(next_target) = active_find_target(&ui, &c.tm, &c.eng) {
                    c.eng.find_in_tab(
                        &next_target,
                        &q,
                        true,
                        ui.get_find_match_case(),
                        false,
                    );
                }
            }
            ui.invoke_focus_find_bar();
        });
    }

    {
        let c = ctx.clone();
        app.on_close_find_bar_requested(move || {
            let Some(ui) = c.ui() else {
                return;
            };
            ui.set_find_bar_open(false);
            ui.set_find_match_label(SharedString::from(""));
            if let Some(active) = c.tm.active_tab() {
                if tab_uses_cef(&active.url, &c.eng) {
                    c.eng.stop_finding(&active.id, true);
                }
            }
            if c.eng.has_tab_browser("__split_pane__") {
                c.eng.stop_finding("__split_pane__", true);
            }
            sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
        });
    }

    {
        let c = ctx.clone();
        app.on_zoom_in_requested(move || {
            let Some(ui) = c.ui() else {
                return;
            };
            if let Some(active) = c.tm.active_tab() {
                if tab_uses_cef(&active.url, &c.eng) {
                    let next = step_zoom_percent(active.zoom_percent, 1);
                    if c.eng.set_tab_zoom_percent(&active.id, next) {
                        c.tm.set_tab_zoom_percent(&active.id, next);
                        ui.set_zoom_percent(next);
                    }
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_zoom_out_requested(move || {
            let Some(ui) = c.ui() else {
                return;
            };
            if let Some(active) = c.tm.active_tab() {
                if tab_uses_cef(&active.url, &c.eng) {
                    let next = step_zoom_percent(active.zoom_percent, -1);
                    if c.eng.set_tab_zoom_percent(&active.id, next) {
                        c.tm.set_tab_zoom_percent(&active.id, next);
                        ui.set_zoom_percent(next);
                    }
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_zoom_reset_requested(move || {
            let Some(ui) = c.ui() else {
                return;
            };
            if let Some(active) = c.tm.active_tab() {
                if tab_uses_cef(&active.url, &c.eng) {
                    if c.eng.set_tab_zoom_percent(&active.id, 100) {
                        c.tm.set_tab_zoom_percent(&active.id, 100);
                    }
                }
            }
            ui.set_zoom_percent(100);
        });
    }

    {
        let c = ctx.clone();
        app.on_toggle_fullscreen_requested(move || {
            let c2 = c.clone();
            slint::Timer::single_shot(Duration::from_millis(0), move || {
                let Some(ui) = c2.ui() else {
                    return;
                };
                let next = ui
                    .window()
                    .with_winit_window(|w| {
                        let target = w.fullscreen().is_none();
                        w.set_fullscreen(if target {
                            Some(slint::winit_030::winit::window::Fullscreen::Borderless(
                                w.current_monitor(),
                            ))
                        } else {
                            None
                        });
                        target
                    })
                    .unwrap_or_else(|| !ui.get_is_fullscreen());
                if !next {
                    if let Some(fs_tid) = c2.dom_fs_tab_id.borrow_mut().take() {
                        c2.eng.exit_dom_fullscreen(&fs_tid);
                    }
                    c2.was_win_fs_before_dom.set(false);
                }
                ui.set_is_fullscreen(next);
                sync_cef_viewport_for_active_tab(&ui, &c2.tm, &c2.eng);
            });
        });
    }

    {
        let c = ctx.clone();
        app.on_toggle_mute_active_tab_requested(move || {
            if let Some(active) = c.tm.active_tab() {
                if let Some(muted) = c.tm.toggle_tab_muted(&active.id) {
                    if !active.url.starts_with("aurora://") {
                        let _ = c.eng.set_tab_audio_muted(&active.id, muted);
                    }
                    if let Some(ui) = c.ui() {
                        c.sync(&ui, false);
                    }
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_open_devtools_requested(move || {
            if let Some(active) = c.tm.active_tab() {
                if is_home_page_url(&active.url) {
                    return;
                }
                if tab_uses_cef(&active.url, &c.eng) {
                    let _ = c.eng.open_devtools(&active.id);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_print_page_requested(move || {
            if let Some(active) = c.tm.active_tab() {
                if tab_uses_cef(&active.url, &c.eng) {
                    let _ = c.eng.print_tab(&active.id);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_view_source_requested(move || {
            if let Some(active) = c.tm.active_tab() {
                if tab_uses_cef(&active.url, &c.eng) {
                    let _ = c.eng.exec_frame_edit_cmd(&active.id, "view_source");
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_select_tab_requested(move |tab_id| {
            let was_already_active = c
                .tm
                .active_tab()
                .map(|t| t.id == tab_id.as_str())
                .unwrap_or(false);
            c.tm.set_active(tab_id.as_str());
            if let Some(ui) = c.ui() {
                if let Some(active) = c.tm.active_tab() {
                    c.nav_and_sync(&ui, &active.id, &active.url, false);
                    if was_already_active {
                        let split_vis = ui.get_split_tabs_enabled()
                            && !ui.get_split_url().trim().is_empty()
                            && tab_uses_cef(ui.get_split_url().as_str(), &c.eng);
                        c.eng.request_active_viewport_repaint(
                            &active.id,
                            split_vis,
                            ui.get_side_panel_open(),
                            false,
                        );
                    }
                    c.webui.broadcast_all_tab_event(
                        "activated",
                        &active.url,
                        &active.title,
                        "complete",
                        active.is_incognito,
                    );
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
                    c.webui.broadcast_all_tab_event(
                        "removed",
                        &active.url,
                        &active.title,
                        "complete",
                        active.is_incognito,
                    );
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
                c.persist_session();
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
            c.persist_session();
            if let Some(ui) = c.ui() {
                if let Some(active) = c.tm.active_tab() {
                    c.nav_and_sync(&ui, &active.id, &active.url, false);
                } else {
                    c.sync(&ui, false);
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
            c.persist_session();
            if let Some(ui) = c.ui() {
                if let Some(active) = c.tm.active_tab() {
                    c.nav_and_sync(&ui, &active.id, &active.url, false);
                } else {
                    c.sync(&ui, false);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_toggle_pin_tab_requested(move |tab_id| {
            c.tm.toggle_pin_tab(tab_id.as_str());
            c.persist_session();
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_toggle_pin_active_tab_requested(move || {
            c.tm.toggle_pin_active();
            c.persist_session();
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
                    .map(|t| t.url.is_empty() || t.url.starts_with("aurora://"))
                    .unwrap_or(true);
                let is_bm = target
                    .as_ref()
                    .map(|t| !is_internal && c.bs.is_bookmarked(&t.url))
                    .unwrap_or(false);
                let gid = target
                    .as_ref()
                    .and_then(|t| t.group_id.clone())
                    .unwrap_or_default();
                let gtitle = if gid.is_empty() {
                    String::new()
                } else {
                    c.tm
                        .get_group(&gid)
                        .map(|g| g.title)
                        .unwrap_or_default()
                };
                if let Some(ref t) = target {
                    ui.set_context_tab_title(SharedString::from(t.title.as_str()));
                    ui.set_context_tab_pinned(t.is_pinned);
                }
                ui.set_context_tab_is_start(is_internal);
                ui.set_context_tab_bookmarked(is_bm);
                ui.set_context_has_other_tabs(c.tm.has_other_closable_tabs(tab_id.as_str()));
                ui.set_context_has_tabs_right(c.tm.has_closable_tabs_to_right(tab_id.as_str()));
                ui.set_context_tab_group_id(SharedString::from(gid));
                ui.set_context_tab_group_title(SharedString::from(gtitle));
                ui.set_context_tab_can_move_left(c.tm.can_move_left(tab_id.as_str()));
                ui.set_context_tab_can_move_right(c.tm.can_move_right(tab_id.as_str()));
                ui.set_has_closed_tab(c.tm.has_closed_tabs());
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_restore_closed_tab_at_requested(move |idx| {
            if idx >= 0 {
                if let Some(tab) = c.tm.restore_closed_tab_at(idx as usize) {
                    if let Some(ui) = c.ui() {
                        c.nav_and_sync(&ui, &tab.id, &tab.url, true);
                    }
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_restore_all_closed_tabs_requested(move || {
            let restored = c.tm.restore_all_closed_tabs();
            c.persist_session();
            if let Some(ui) = c.ui() {
                if let Some(last) = restored.last() {
                    c.nav_and_sync(&ui, &last.id, &last.url, true);
                } else {
                    c.sync(&ui, false);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_clear_closed_tabs_requested(move || {
            c.tm.clear_closed_tabs();
            c.persist_session();
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_create_tab_group_requested(move |tab_id| {
            c.tm.create_group_from_tab(tab_id.as_str(), None, None);
            c.persist_session();
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_add_tab_to_group_requested(move |tab_id, group_id| {
            c.tm.add_tab_to_group(tab_id.as_str(), group_id.as_str());
            c.persist_session();
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_remove_tab_from_group_requested(move |tab_id| {
            c.tm.remove_tab_from_group(tab_id.as_str());
            c.persist_session();
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_toggle_group_collapsed_requested(move |group_id| {
            let now_collapsed = c.tm.toggle_group_collapsed(group_id.as_str());
            c.persist_session();
            if let Some(ui) = c.ui() {
                if let Some(col) = now_collapsed {
                    if ui.get_active_group_id().as_str() == group_id.as_str() {
                        ui.set_active_group_collapsed(col);
                    }
                }
                if let Some(active) = c.tm.active_tab() {
                    c.nav_and_sync(&ui, &active.id, &active.url, false);
                } else {
                    c.sync(&ui, false);
                    sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                }
            }
        });
    }

    fn sync_active_group_meta(ui: &AppWindow, tm: &TabManagerModule, group_id: &str) {
        if let Some(grp) = tm.get_group(group_id) {
            let tabs = tm.list_tabs();
            let count = tabs
                .iter()
                .filter(|t| t.group_id.as_deref() == Some(grp.id.as_str()))
                .count() as i32;
            let start = tabs
                .iter()
                .position(|t| t.group_id.as_deref() == Some(grp.id.as_str()));
            let end = tabs
                .iter()
                .rposition(|t| t.group_id.as_deref() == Some(grp.id.as_str()));
            let can_left = start.map(|s| s > 0 && !tabs[s - 1].is_pinned).unwrap_or(false);
            let can_right = end.map(|e| e + 1 < tabs.len()).unwrap_or(false);
            ui.set_active_group_id(SharedString::from(grp.id));
            ui.set_active_group_title(SharedString::from(grp.title));
            ui.set_active_group_color(SharedString::from(grp.color));
            ui.set_active_group_collapsed(grp.collapsed);
            ui.set_active_group_count(count);
            ui.set_active_group_can_move_left(can_left);
            ui.set_active_group_can_move_right(can_right);
        }
    }

    {
        let c = ctx.clone();
        app.on_prepare_tab_group_menu(move |group_id| {
            if let Some(ui) = c.ui() {
                sync_active_group_meta(&ui, &c.tm, group_id.as_str());
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_rename_tab_group_requested(move |group_id, title| {
            c.tm.rename_group(group_id.as_str(), title.as_str());
            c.persist_session();
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_set_tab_group_color_requested(move |group_id, color| {
            c.tm.set_group_color(group_id.as_str(), color.as_str());
            c.persist_session();
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_ungroup_tab_group_requested(move |group_id| {
            c.tm.ungroup(group_id.as_str());
            c.persist_session();
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_close_tab_group_requested(move |group_id| {
            *c.suppress_window_close_until.borrow_mut() =
                Some(Instant::now() + Duration::from_millis(600));
            for closed_id in c.tm.close_group(group_id.as_str()) {
                c.eng.close_tab_browser(&closed_id);
            }
            c.persist_session();
            if let Some(ui) = c.ui() {
                if let Some(active) = c.tm.active_tab() {
                    c.nav_and_sync(&ui, &active.id, &active.url, false);
                } else {
                    c.sync(&ui, false);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_new_tab_in_group_requested(move |group_id| {
            if let Some(tab) = c.tm.open_new_tab_in_group(group_id.as_str(), "aurora://start") {
                c.persist_session();
                if let Some(ui) = c.ui() {
                    c.nav_and_sync(&ui, &tab.id, &tab.url, false);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_auto_group_tabs_requested(move || {
            let (created, grouped) = c.tm.auto_group_by_domain_detailed();
            c.persist_session();
            if let Some(ui) = c.ui() {
                let msg = if grouped == 0 {
                    "All tabs are already organized.".to_string()
                } else if created == 0 {
                    format!("Added {} tab(s) to existing groups.", grouped)
                } else {
                    format!("Grouped {} tab(s) into {} group(s).", grouped, created)
                };
                ui.set_tab_group_status(SharedString::from(msg.as_str()));
                show_status_toast(&ui, &c.app_weak, msg);
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_select_active_group_requested(move |group_id| {
            let gid = group_id.trim();
            let filter = if gid.is_empty() { None } else { Some(gid) };
            let switched_to = c.tm.set_active_group(filter);
            c.persist_session();
            if let Some(ui) = c.ui() {
                ui.set_tab_scroll_offset(0.0);
                if let Some(next_id) = switched_to {
                    if let Some(tab) = c.tm.get_tab(&next_id) {
                        c.nav_and_sync(&ui, &tab.id, &tab.url, false);
                        return;
                    }
                }
                c.sync(&ui, false);
                sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_create_named_group_requested(move |title, color, include_current| {
            let use_tab = if include_current {
                c.tm.active_tab()
                    .filter(|t| !t.is_pinned)
                    .map(|t| t.id)
            } else {
                None
            };
            let color_opt = if color.trim().is_empty() {
                None
            } else {
                Some(color.as_str())
            };
            if let Some(group) =
                c.tm.create_named_group(title.as_str(), color_opt, use_tab.as_deref())
            {
                c.persist_session();
                if let Some(ui) = c.ui() {
                    ui.set_tab_scroll_offset(0.0);
                    show_status_toast(
                        &ui,
                        &c.app_weak,
                        format!("Created group \"{}\".", group.title),
                    );
                    if let Some(active) = c.tm.active_tab() {
                        c.nav_and_sync(&ui, &active.id, &active.url, false);
                    } else {
                        c.sync(&ui, false);
                    }
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_move_active_tab_to_group_requested(move |group_id| {
            let Some(active) = c.tm.active_tab() else {
                return;
            };
            if active.is_pinned {
                if let Some(ui) = c.ui() {
                    show_status_toast(&ui, &c.app_weak, "Unpin tab first to move it into a group.");
                }
                return;
            }
            if c.tm.add_tab_to_group(&active.id, group_id.as_str()) {
                c.persist_session();
                if let Some(ui) = c.ui() {
                    let gname = c
                        .tm
                        .get_group(group_id.as_str())
                        .map(|g| g.title)
                        .unwrap_or_else(|| "Group".to_string());
                    ui.set_tab_group_status(SharedString::from(format!("Moved current tab to \"{}\".", gname)));
                    show_status_toast(&ui, &c.app_weak, format!("Moved tab to \"{}\".", gname));
                    c.sync(&ui, false);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_drag_reorder_visible_tab_requested(move |tab_id, target_visible_index| {
            if target_visible_index >= 0
                && c.tm
                    .reorder_tab_in_visible_strip(tab_id.as_str(), target_visible_index as usize)
            {
                c.persist_session();
                if let Some(ui) = c.ui() {
                    c.sync(&ui, false);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_move_tab_left_requested(move |tab_id| {
            if c.tm.move_tab_left(tab_id.as_str()) {
                c.persist_session();
                if let Some(ui) = c.ui() {
                    c.sync(&ui, false);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_move_tab_right_requested(move |tab_id| {
            if c.tm.move_tab_right(tab_id.as_str()) {
                c.persist_session();
                if let Some(ui) = c.ui() {
                    c.sync(&ui, false);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_drag_move_tab_requested(move |tab_id, delta_slots| {
            if c.tm.move_tab_by_slots(tab_id.as_str(), delta_slots as isize) {
                c.persist_session();
                if let Some(ui) = c.ui() {
                    c.sync(&ui, false);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_move_group_left_requested(move |group_id| {
            if c.tm.move_group_left(group_id.as_str()) {
                c.persist_session();
                if let Some(ui) = c.ui() {
                    if ui.get_active_group_id().as_str() == group_id.as_str() {
                        sync_active_group_meta(&ui, &c.tm, group_id.as_str());
                    }
                    c.sync(&ui, false);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_move_group_right_requested(move |group_id| {
            if c.tm.move_group_right(group_id.as_str()) {
                c.persist_session();
                if let Some(ui) = c.ui() {
                    if ui.get_active_group_id().as_str() == group_id.as_str() {
                        sync_active_group_meta(&ui, &c.tm, group_id.as_str());
                    }
                    c.sync(&ui, false);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_tab_manager_search_edited(move |q| {
            if let Some(ui) = c.ui() {
                ui.set_tab_manager_search(q);
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_toggle_bookmark_tab_requested(move |tab_id| {
            if let Some(target) = c.tm.get_tab(tab_id.as_str()) {
                if !target.url.starts_with("aurora://") {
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
                if !target.url.starts_with("aurora://") {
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
                    if !target.url.is_empty() && !target.url.starts_with("aurora://") {
                        ui.set_split_tabs_enabled(true);
                        ui.set_split_url(SharedString::from(target.url.as_str()));
                        if let Some(hwnd) = resolve_win32_hwnd(ui.window()) {
                            let (_, (sx, sy, sw, sh)) = compute_viewport_layout_rects(&ui);
                            c.eng.mount_tab_in_hwnd_with_options(
                                "__split_pane__",
                                hwnd,
                                &target.url,
                                sx,
                                sy,
                                sw,
                                sh,
                                c.is_incognito_window || target.is_incognito,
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
                let lower = trimmed.to_ascii_lowercase();
                let is_local_host = lower == "localhost"
                    || lower.starts_with("localhost:")
                    || lower.starts_with("localhost/")
                    || lower == "127.0.0.1"
                    || lower.starts_with("127.0.0.1:")
                    || lower.starts_with("127.0.0.1/")
                    || lower == "[::1]"
                    || lower.starts_with("[::1]:")
                    || lower.starts_with("[::1]/");
                let looks_like_domain = lower.contains('.')
                    && !lower.contains(' ')
                    && !lower.contains('\r')
                    && !lower.contains('\n')
                    && !lower.starts_with('.')
                    && !lower.ends_with('.');
                let looks_like_url = lower.starts_with("http://")
                    || lower.starts_with("https://")
                    || lower.starts_with("aurora://")
                    || lower.starts_with("edge://")
                    || lower.starts_with("chrome://")
                    || is_local_host
                    || looks_like_domain;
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
                ui.invoke_focus_address_bar_no_select();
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
                    ui.invoke_focus_address_bar_no_select();
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_url_menu_paste_and_go_requested(move || {
            let clip = read_clipboard_text();
            let normalized = if clip.contains('\r') || clip.contains('\n') {
                let joined = clip.replace(['\r', '\n'], "");
                let jl = joined.trim().to_ascii_lowercase();
                if jl.starts_with("http://")
                    || jl.starts_with("https://")
                    || jl.starts_with("aurora://")
                    || jl.starts_with("edge://")
                    || jl.starts_with("chrome://")
                {
                    joined
                } else {
                    clip.replace(['\r', '\n'], " ")
                }
            } else {
                clip
            };
            let clean = normalized.trim();
            if clean.is_empty() {
                return;
            }
            if is_omnibox_external_protocol_input(clean) {
                if let Some(tab) = c.tm.active_tab() {
                    let inc = c.is_incognito_window || tab.is_incognito;
                    c.eng
                        .queue_external_protocol_from_ui(&tab.id, &tab.url, clean, inc);
                    if let Some(ui) = c.ui() {
                        c.sync(&ui, true);
                    }
                    return;
                }
            }
            if let Some(tab) = navigate_active_tab_and_sync(&c, clean, false) {
                let _ = c.cb.dispatch(
                    "navigation",
                    &BrowserCommand::Navigate {
                        tab_id: tab.id,
                        url: tab.url,
                    },
                );
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_page_menu_edit_cmd_requested(move |cmd| {
            let saved_tid = {
                let target = c.ctx_page_target.borrow();
                if !target.0.is_empty() && c.eng.has_tab_browser(&target.0) {
                    Some(target.0.clone())
                } else {
                    None
                }
            };
            let fallback = saved_tid.or_else(|| {
                c.tm
                    .active_tab()
                    .filter(|t| tab_uses_cef(&t.url, &c.eng))
                    .map(|t| t.id)
            });
            let cmd_str = cmd.as_str();
            if matches!(
                cmd_str,
                "undo" | "redo" | "cut" | "copy" | "paste" | "select_all"
            ) {
                c.eng.set_ui_holds_focus(false);
            }
            if let Some(ref tid) = fallback {
                if c.eng.exec_frame_edit_cmd(tid, cmd_str) {
                    return;
                }
            }
            let _ = c
                .eng
                .exec_context_menu_edit_cmd(fallback.as_deref(), cmd_str);
        });
    }

    {
        let c = ctx.clone();
        app.on_ext_context_menu_clicked(move |ext_id, item_id| {
            let ev_opt = c.last_page_menu_event.borrow().clone();
            let active_tab = c.tm.active_tab();
            let (page_url, page_title, is_incog) = if let Some(ref ev) = ev_opt {
                let url = if !ev.page_url.trim().is_empty() {
                    ev.page_url.clone()
                } else {
                    active_tab.as_ref().map(|t| t.url.clone()).unwrap_or_default()
                };
                let title = active_tab.as_ref().map(|t| t.title.clone()).unwrap_or_default();
                let incog = c.is_incognito_window || active_tab.as_ref().map(|t| t.is_incognito).unwrap_or(false);
                (url, title, incog)
            } else {
                (
                    active_tab.as_ref().map(|t| t.url.clone()).unwrap_or_default(),
                    active_tab.as_ref().map(|t| t.title.clone()).unwrap_or_default(),
                    c.is_incognito_window || active_tab.as_ref().map(|t| t.is_incognito).unwrap_or(false),
                )
            };
            let mut info = serde_json::json!({
                "menuItemId": item_id.as_str(),
                "pageUrl": page_url,
                "editable": ev_opt.as_ref().map(|e| e.is_editable).unwrap_or(false),
            });
            if let Some(ref ev) = ev_opt {
                if !ev.link_url.trim().is_empty() {
                    info["linkUrl"] = serde_json::json!(ev.link_url);
                }
                if !ev.src_url.trim().is_empty() {
                    info["srcUrl"] = serde_json::json!(ev.src_url);
                    if ev.is_image {
                        info["mediaType"] = serde_json::json!("image");
                    }
                }
                if !ev.selection_text.trim().is_empty() {
                    info["selectionText"] = serde_json::json!(ev.selection_text);
                }
            }
            let tab_json = serde_json::json!({
                "id": 1,
                "windowId": 1,
                "index": 0,
                "active": true,
                "highlighted": true,
                "incognito": is_incog,
                "url": page_url,
                "title": page_title,
                "status": "complete",
            });
            c.webui
                .dispatch_context_menu_click(ext_id.as_str(), item_id.as_str(), info, tab_json);
            if let Some(ui) = c.ui() {
                ui.set_active_panel(SharedString::from(""));
                ui.invoke_panel_changed(SharedString::from(""));
                sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                ui.window().request_redraw();
            }
        });
    }

    {
        let c = ctx.clone();
        let copy_reset_timer = Rc::new(slint::Timer::default());
        app.on_page_menu_action_requested(move |action| {
            let Some(ui) = c.ui() else {
                return;
            };
            let (ctx_tid, ctx_url) = c.ctx_page_target.borrow().clone();
            let is_split = ctx_tid == "__split_pane__" && ui.get_split_tabs_enabled();
            let active_tab = c.tm.active_tab();
            let target_url = if !ctx_url.trim().is_empty() {
                ctx_url
            } else if is_split {
                ui.get_split_url().to_string()
            } else {
                active_tab
                    .as_ref()
                    .map(|t| t.url.clone())
                    .unwrap_or_default()
            };
            let is_incog = c.is_incognito_window
                || active_tab
                    .as_ref()
                    .map(|t| t.is_incognito)
                    .unwrap_or(false);

            match action.as_str() {
                "back" => {
                    if is_split {
                        if c.eng.go_back_in_browser("__split_pane__") {
                            sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                        }
                    } else {
                        handle_tab_history_step(&c, false);
                    }
                }
                "forward" => {
                    if is_split {
                        if c.eng.go_forward_in_browser("__split_pane__") {
                            sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                        }
                    } else {
                        handle_tab_history_step(&c, true);
                    }
                }
                "reload" => {
                    if is_split {
                        let _ = c.eng.reload_tab("__split_pane__");
                    } else {
                        ui.invoke_reload_requested();
                    }
                }
                "stop" => {
                    if is_split {
                        let _ = c.eng.stop_tab_load("__split_pane__");
                    } else {
                        ui.invoke_stop_load_requested();
                    }
                }
                "save_page" => {
                    if is_safe_openable_url(&target_url) && !is_internal_url(&target_url) {
                        let low = target_url.trim().to_ascii_lowercase();
                        if low.starts_with("data:")
                            || low.starts_with("blob:")
                            || low.starts_with("ftp:")
                        {
                            let tid = if is_split {
                                "__split_pane__".to_string()
                            } else {
                                active_tab
                                    .as_ref()
                                    .map(|t| t.id.clone())
                                    .unwrap_or_default()
                            };
                            if !tid.is_empty() {
                                let _ = c.eng.start_download(&tid, target_url.trim());
                            }
                        } else {
                            trigger_download(&c, &target_url);
                        }
                    }
                }
                "copy_url" => {
                    if !target_url.is_empty() && !target_url.starts_with("aurora://") {
                        copy_string_to_clipboard(&target_url);
                        if !is_split {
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
                "bookmark" => {
                    if !target_url.is_empty() && !target_url.starts_with("aurora://") {
                        let title = if !is_split {
                            active_tab
                                .as_ref()
                                .map(|t| t.title.clone())
                                .unwrap_or_else(|| modules::tab_manager::derive_tab_title(&target_url))
                        } else {
                            modules::tab_manager::derive_tab_title(&target_url)
                        };
                        c.bs.toggle_bookmark(&target_url, &title);
                        c.sync(&ui, false);
                    }
                }
                "find" => {
                    ui.set_find_target_split(is_split);
                    ui.invoke_open_find_bar_requested();
                }
                "site_info" => {
                    let tid = if is_split {
                        "__split_pane__".to_string()
                    } else {
                        active_tab
                            .as_ref()
                            .map(|t| t.id.clone())
                            .unwrap_or_default()
                    };
                    populate_site_info_ui(&c, &ui, &tid, &target_url, is_incog);
                }
                "open_link_bg_tab" => {
                    let raw = ui.get_ctx_link_url().to_string();
                    let trimmed = raw.trim();
                    if is_safe_openable_url(trimmed) {
                        if let Some(anchor) = active_tab.as_ref() {
                            let _ = c.tm.open_tab_after_with_options(
                                &anchor.id, trimmed, None, is_incog, false,
                            );
                        } else if is_incog {
                            let _ = c.tm.open_incognito_tab(trimmed);
                        } else {
                            let _ = c.tm.open_tab(trimmed, None);
                        }
                        c.sync(&ui, false);
                    }
                }
                "open_link_new_window" => {
                    let raw = ui.get_ctx_link_url().to_string();
                    let trimmed = raw.trim();
                    if is_safe_openable_url(trimmed) && !is_internal_url(trimmed) {
                        spawn_aurora_window_with_url(Some("--new-window"), Some(trimmed));
                    }
                }
                "open_link_incognito_window" => {
                    let raw = ui.get_ctx_link_url().to_string();
                    let trimmed = raw.trim();
                    if is_safe_openable_url(trimmed) && !is_internal_url(trimmed) {
                        spawn_aurora_window_with_url(Some("--incognito"), Some(trimmed));
                    }
                }
                "copy_link_text" => {
                    let text = ui.get_ctx_link_text().to_string();
                    if !text.trim().is_empty() {
                        copy_string_to_clipboard(&text);
                    }
                }
                "open_image_new_window" => {
                    let raw = ui.get_ctx_src_url().to_string();
                    let trimmed = raw.trim();
                    if is_safe_openable_url(trimmed) && !is_internal_url(trimmed) {
                        spawn_aurora_window_with_url(Some("--new-window"), Some(trimmed));
                    }
                }
                "search_image_lens" => {
                    let raw = ui.get_ctx_src_url().to_string();
                    let trimmed = raw.trim();
                    let lower = trimmed.to_ascii_lowercase();
                    if is_safe_openable_url(trimmed)
                        && (lower.starts_with("http://") || lower.starts_with("https://"))
                    {
                        let encoded = modules::tab_manager::encode_query_component(trimmed);
                        let lens_url = format!("https://lens.google.com/uploadbyurl?url={}", encoded);
                        let tab = if is_incog {
                            c.tm.open_incognito_tab(&lens_url)
                        } else {
                            c.tm.open_tab(&lens_url, None)
                        };
                        c.nav_and_sync(&ui, &tab.id, &tab.url, true);
                    }
                }
                "search_selection_new_tab" => {
                    let raw = ui.get_ctx_selection_text().to_string();
                    let sel = raw.trim();
                    if !sel.is_empty() {
                        let engine = c.ss.get().default_search_engine;
                        let search_url =
                            modules::tab_manager::normalize_omnibox_input_with_engine(sel, &engine);
                        let tab = if is_incog {
                            c.tm.open_incognito_tab(&search_url)
                        } else {
                            c.tm.open_tab(&search_url, None)
                        };
                        c.nav_and_sync(&ui, &tab.id, &tab.url, true);
                    }
                }
                "open_page_new_window" => {
                    let trimmed = target_url.trim();
                    if is_safe_openable_url(trimmed) && !is_internal_url(trimmed) {
                        spawn_aurora_window_with_url(Some("--new-window"), Some(trimmed));
                    }
                }
                "open_page_incognito_window" => {
                    let trimmed = target_url.trim();
                    if is_safe_openable_url(trimmed) && !is_internal_url(trimmed) {
                        spawn_aurora_window_with_url(Some("--incognito"), Some(trimmed));
                    }
                }
                "open_link_split" | "open_image_split" | "open_page_split" => {
                    let raw = match action.as_str() {
                        "open_link_split" => ui.get_ctx_link_url().to_string(),
                        "open_image_split" => ui.get_ctx_src_url().to_string(),
                        _ => target_url,
                    };
                    let trimmed = raw.trim();
                    if is_safe_openable_url(trimmed) && !trimmed.starts_with("aurora://") {
                        ui.set_split_tabs_enabled(true);
                        ui.set_split_url(SharedString::from(trimmed));
                        if let Some(hwnd) = resolve_win32_hwnd(ui.window()) {
                            let (_, (sx, sy, sw, sh)) = compute_viewport_layout_rects(&ui);
                            c.eng.mount_tab_in_hwnd_with_options(
                                "__split_pane__",
                                hwnd,
                                trimmed,
                                sx,
                                sy,
                                sw,
                                sh,
                                is_incog,
                            );
                        }
                        sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                    }
                }
                _ => {}
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_inspect_element_requested(move || {
            let saved_tid = c.ctx_page_target.borrow().0.clone();
            let active_opt = c.tm.active_tab();
            let is_split_target = saved_tid == "__split_pane__" && c.eng.has_tab_browser(&saved_tid);
            if !is_split_target
                && active_opt
                    .as_ref()
                    .map(|t| is_home_page_url(&t.url))
                    .unwrap_or(true)
            {
                return;
            }
            let fallback = if is_split_target {
                Some(saved_tid)
            } else {
                active_opt
                    .filter(|t| tab_uses_cef(&t.url, &c.eng))
                    .map(|t| t.id)
            };
            let _ = c.eng.inspect_last_context_element(fallback.as_deref());
        });
    }

    // ========================================================================
    // Bookmarks & History Callbacks
    // ========================================================================
    {
        let c = ctx.clone();
        app.on_toggle_bookmark_requested(move || {
            if let Some(active) = c.tm.active_tab() {
                if !active.url.starts_with("aurora://") {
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
        app.on_history_filter_changed(move |filter| {
            if let Some(ui) = c.ui() {
                ui.set_history_filter(filter);
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_remove_history_item_requested(move |key| {
            c.hs.remove_entry(key.as_str());
            if let Some(ui) = c.ui() {
                ui.set_history_status_banner(SharedString::from("Removed item from browsing history."));
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_clear_history_requested(move || {
            let removed = c.hs.clear_range("all");
            if let Some(ui) = c.ui() {
                ui.set_history_status_banner(SharedString::from(format!(
                    "Cleared {} history entry(s).",
                    removed
                )));
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_clear_history_range_requested(move |range| {
            let removed = c.hs.clear_range(range.as_str());
            if let Some(ui) = c.ui() {
                ui.set_history_status_banner(SharedString::from(format!(
                    "Cleared {} history entry(s) ({}).",
                    removed, range
                )));
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_clear_filtered_history_requested(move || {
            if let Some(ui) = c.ui() {
                let filter = ui.get_history_filter().to_string();
                let query = ui.get_history_search_query().to_string();
                let removed = c.hs.clear_matching(&filter, &query);
                ui.set_history_status_banner(SharedString::from(format!(
                    "Cleared {} filtered history entry(s).",
                    removed
                )));
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_clear_browsing_data_custom_requested(
            move |range, clear_hist, clear_closed, clear_dl, clear_cookies, clear_cache| {
                let removed_hist = if clear_hist {
                    c.hs.clear_range(range.as_str())
                } else {
                    0
                };
                if clear_closed {
                    c.tm.clear_closed_tabs();
                    c.persist_session();
                }
                if clear_dl {
                    c.ds.clear_finished();
                }
                if clear_cookies || clear_cache {
                    c.eng.clear_browsing_data(clear_cookies, clear_cache);
                }
                if let Some(ui) = c.ui() {
                    let mut parts: Vec<String> = Vec::new();
                    if clear_hist {
                        parts.push(format!("{} history item(s)", removed_hist));
                    }
                    if clear_closed {
                        parts.push("closed tabs".to_string());
                    }
                    if clear_dl {
                        parts.push("finished downloads".to_string());
                    }
                    if clear_cookies {
                        parts.push("cookies & site data".to_string());
                    }
                    if clear_cache {
                        parts.push("cache & site storage".to_string());
                    }
                    let summary = if parts.is_empty() {
                        "No browsing data selected.".to_string()
                    } else {
                        format!("Cleared {}.", parts.join(", "))
                    };
                    ui.set_history_status_banner(SharedString::from(summary.clone()));
                    ui.set_settings_status_banner(SharedString::from(summary));
                    c.sync(&ui, false);
                }
            },
        );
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
    // Extensions Manager, Chrome-style Toolbar Pins, Popups & Store Callbacks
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
            c.refresh_live_extensions();
            if enabled {
                if let Some(active) = c.tm.active_tab() {
                    c.eng
                        .apply_extension_now(&active.id, ext_id.as_str(), &active.url);
                }
            } else {
                c.webui.clear_extension_context_menus(ext_id.as_str());
                c.eng.remove_extension_effects_from_all_tabs(ext_id.as_str());
            }
            if let Some(ui) = c.ui() {
                if !enabled
                    && ui.get_active_panel() == "ext-popup"
                    && ui.get_active_ext_popup_id() == ext_id
                {
                    c.eng.close_tab_browser("__ext_popup__");
                    ui.set_active_panel(SharedString::from(""));
                }
                ui.set_ext_status_banner(SharedString::from(if enabled {
                    "Extension enabled and active across browser tabs."
                } else {
                    "Extension disabled."
                }));
                c.sync(&ui, false);
                sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_toggle_pin_extension_requested(move |ext_id| {
            let id = ext_id.to_string();
            let now_pinned = c.ss.update(|s| {
                if let Some(pos) = s.pinned_extensions.iter().position(|p| p == &id) {
                    s.pinned_extensions.remove(pos);
                } else {
                    s.pinned_extensions.push(id.clone());
                }
            });
            let is_pinned = now_pinned.pinned_extensions.iter().any(|p| p == &id);
            if let Some(ui) = c.ui() {
                if ui.get_active_ext_popup_id() == ext_id {
                    ui.set_active_ext_popup_pinned(is_pinned);
                }
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_open_extension_popup_requested(move |ext_id| {
            let id = ext_id.to_string();
            let Some(mut ext) = c.eh.get_extension(&id) else {
                return;
            };
            if !ext.enabled {
                c.eh.set_enabled(&id, true);
                c.ss.update(|s| {
                    s.disabled_extensions.retain(|d| d != &id);
                });
                c.refresh_live_extensions();
                ext.enabled = true;
            }
            if let Some(active) = c.tm.active_tab() {
                c.eng.set_active_tab_snapshot(&active.url, &active.title);
                c.eng.apply_extension_now(&active.id, &id, &active.url);
            }

            let Some(ui) = c.ui() else {
                return;
            };
            // Toggle closed if clicking the same active toolbar extension button again
            if ui.get_active_panel() == "ext-popup" && ui.get_active_ext_popup_id() == ext_id {
                c.eng.close_tab_browser("__ext_popup__");
                ui.set_active_panel(SharedString::from(""));
                sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                return;
            }

            let settings = c.ss.get();
            let is_pinned = settings.pinned_extensions.iter().any(|p| p == &id);
            let popup_url = c
                .eh
                .popup_rel_path_for(&id)
                .and_then(|rel| resolve_cef_url_for_extension(&id, &rel, true))
                .or_else(|| c.eh.popup_url_for(&id));
            let has_options = c.eh.options_rel_path_for(&id).is_some()
                || c.eh.options_url_for(&id).is_some();
            let icon_img = load_extension_icon_cached(&id, &c.eh, &c.cached_ext_icons);
            let monogram = ext
                .manifest
                .name
                .chars()
                .find(|ch| ch.is_alphanumeric())
                .unwrap_or('E')
                .to_uppercase()
                .to_string();
            let perms = {
                let p = ext.manifest.permission_names();
                if p.is_empty() {
                    "Standard extension access".to_string()
                } else {
                    p.join(", ")
                }
            };
            let (init_w, init_h) = c
                .cached_ext_popup_sizes
                .borrow()
                .get(&id)
                .copied()
                .unwrap_or((440.0, 440.0));

            ui.set_active_ext_popup_id(SharedString::from(id.as_str()));
            ui.set_active_ext_popup_title(SharedString::from(ext.manifest.name.as_str()));
            ui.set_active_ext_popup_desc(SharedString::from(
                ext.manifest
                    .description
                    .as_deref()
                    .unwrap_or("Chromium extension active in Aurora."),
            ));
            ui.set_active_ext_popup_perms(SharedString::from(perms));
            ui.set_active_ext_popup_has_html(popup_url.is_some());
            ui.set_active_ext_popup_has_options(has_options);
            ui.set_active_ext_popup_pinned(is_pinned);
            ui.set_active_ext_popup_has_icon(icon_img.is_some());
            ui.set_active_ext_popup_icon(icon_img.unwrap_or_default());
            ui.set_active_ext_popup_monogram(SharedString::from(monogram));
            ui.set_active_ext_popup_width(init_w.clamp(260.0, 800.0));
            ui.set_active_ext_popup_height(init_h.clamp(120.0, 600.0));
            ui.set_active_panel(SharedString::from("ext-popup"));

            if let Some(url) = popup_url {
                c.eng.close_tab_browser("__ext_popup__");
                if let Some(hwnd) = resolve_win32_hwnd(ui.window()) {
                    let (ok, mut rect) = compute_ext_popup_rect(&ui);
                    if !ok {
                        rect = compute_ext_popup_fallback_rect(&ui);
                    }
                    let (epx, epy, epw, eph) = rect;
                    c.eng
                        .mount_tab_in_hwnd("__ext_popup__", hwnd, &url, epx, epy, epw, eph);
                }
            } else {
                c.eng.close_tab_browser("__ext_popup__");
            }
            c.sync(&ui, false);
            sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
        });
    }

    {
        let c = ctx.clone();
        app.on_open_extension_options_requested(move |ext_id| {
            let id = ext_id.to_string();
            c.eng.close_tab_browser("__ext_popup__");
            let opt_url = c
                .eh
                .options_rel_path_for(&id)
                .and_then(|rel| resolve_cef_url_for_extension(&id, &rel, false))
                .or_else(|| c.eh.options_url_for(&id));
            if let Some(url) = opt_url {
                let title = c
                    .eh
                    .get_extension(&id)
                    .map(|e| format!("{} Options", e.manifest.name))
                    .unwrap_or_else(|| "Extension Options".to_string());
                let tab = c.tm.open_tab(&url, Some(&title));
                if let Some(ui) = c.ui() {
                    ui.set_active_panel(SharedString::from(""));
                    c.nav_and_sync(&ui, &tab.id, &tab.url, true);
                }
            } else {
                if let Some(ui) = c.ui() {
                    ui.set_active_panel(SharedString::from(""));
                }
                let _ = navigate_active_tab_and_sync(&c, "aurora://extensions", false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_open_extension_popup_in_tab_requested(move |ext_id| {
            let id = ext_id.to_string();
            c.eng.close_tab_browser("__ext_popup__");
            let tab_popup_url = c
                .eh
                .popup_rel_path_for(&id)
                .and_then(|rel| resolve_cef_url_for_extension(&id, &rel, false))
                .or_else(|| c.eh.popup_url_for(&id));
            if let Some(url) = tab_popup_url {
                let title = c
                    .eh
                    .get_extension(&id)
                    .map(|e| e.manifest.name)
                    .unwrap_or_else(|| "Extension".to_string());
                let tab = c.tm.open_tab(&url, Some(&title));
                if let Some(ui) = c.ui() {
                    ui.set_active_panel(SharedString::from(""));
                    c.nav_and_sync(&ui, &tab.id, &tab.url, true);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_apply_extension_on_tab_requested(move |ext_id| {
            if let Some(active) = c.tm.active_tab() {
                c.eng
                    .apply_extension_now(&active.id, ext_id.as_str(), &active.url);
                if let Some(ui) = c.ui() {
                    ui.set_ext_status_banner(SharedString::from(
                        "Executed extension action on current tab.",
                    ));
                }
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
        app.on_toggle_ext_user_scripts_requested(move |ext_id, val| {
            c.ss.update(|s| {
                let entry = s.extension_prefs.entry(ext_id.to_string()).or_default();
                entry.allow_user_scripts = val;
            });
            c.refresh_live_extensions();
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_open_extension_side_panel_requested(move |ext_id| {
            if let Some(ui) = c.ui() {
                c.open_ext_side_panel(&ui, ext_id.as_str(), None);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_close_ext_side_panel_requested(move || {
            if let Some(ui) = c.ui() {
                c.close_ext_side_panel(&ui);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_resize_ext_side_panel_requested(move |width| {
            if let Some(ui) = c.ui() {
                let clamped = width.clamp(280.0, 620.0);
                if (clamped - ui.get_side_panel_width()).abs() >= 1.0 {
                    ui.set_side_panel_width(clamped);
                    sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_inspect_extension_target_requested(move |_ext_id, target| {
            let tab_id = match target.as_str() {
                "bg" | "service_worker" => "__ext_bg__",
                "popup" => "__ext_popup__",
                "side_panel" => "__ext_side_panel__",
                _ => return,
            };
            if tab_id == "__ext_bg__" && !c.eng.has_tab_browser_or_pending("__ext_bg__") {
                c.sync_background_worker_host();
            }
            let _ = c.eng.open_devtools_keep_open(tab_id);
        });
    }

    {
        let c = ctx.clone();
        app.on_save_ext_command_shortcut_requested(move |ext_id, command_name, shortcut| {
            let trimmed = shortcut.trim().to_string();
            let val = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            };
            c.ss.set_ext_command_shortcut(ext_id.as_str(), command_name.as_str(), val);
            invalidate_extensions_ui_cache();
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_trigger_ext_command_requested(move |ext_id, command_name| {
            if let Some(ui) = c.ui() {
                c.trigger_ext_command(&ui, ext_id.as_str(), command_name.as_str());
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_try_extension_shortcut_requested(move |ctrl, shift, alt, key_text| {
            if !ctrl && !shift && !alt {
                return false;
            }
            let settings = c.ss.get();
            for ext in c.eh.list_extensions() {
                if !ext.enabled {
                    continue;
                }
                for (cmd_name, _desc, default_key) in ext.manifest.commands_list() {
                    let effective_key = settings
                        .extension_command_shortcuts
                        .get(&ext.id)
                        .and_then(|m| m.get(&cmd_name))
                        .cloned()
                        .unwrap_or(default_key);
                    if shortcut_matches_key(&effective_key, ctrl, shift, alt, key_text.as_str()) {
                        if let Some(ui) = c.ui() {
                            c.trigger_ext_command(&ui, &ext.id, &cmd_name);
                        }
                        return true;
                    }
                }
            }
            false
        });
    }

    {
        let c = ctx.clone();
        app.on_try_browser_shortcut_requested(move |ctrl, shift, alt, key_text| {
            if !ctrl && !shift && !alt {
                return false;
            }
            for (id, _label, default_sc) in default_browser_shortcuts() {
                let effective = c.ss.effective_browser_shortcut(id);
                // Only intercept customized shortcuts OR our new defaults (pip-toggle, media-hub)
                // so hardwired native shortcuts in app.slint stay fast and unambiguous.
                let is_custom = !effective.eq_ignore_ascii_case(default_sc);
                let is_new_default = matches!(
                    id,
                    "pip-toggle"
                        | "media-hub"
                        | "toggle-vertical-tabs"
                        | "command-palette"
                        | "task-manager"
                        | "translate-page"
                        | "share-qr"
                );
                if !is_custom && !is_new_default {
                    continue;
                }
                if shortcut_matches_key(&effective, ctrl, shift, alt, key_text.as_str()) {
                    if let Some(ui) = c.ui() {
                        match id {
                            "new-tab" => ui.invoke_new_tab_requested(),
                            "close-tab" => ui.invoke_close_active_tab_requested(),
                            "reopen-tab" => ui.invoke_reopen_closed_tab_requested(),
                            "reload" => ui.invoke_reload_requested(),
                            "find" => ui.invoke_open_find_bar_requested(),
                            "bookmarks" => ui.invoke_navigate_requested(SharedString::from(internal_url("bookmarks"))),
                            "history" => ui.invoke_navigate_requested(SharedString::from(internal_url("history"))),
                            "downloads" => ui.invoke_navigate_requested(SharedString::from(internal_url("downloads"))),
                            "settings" => ui.invoke_navigate_requested(SharedString::from(internal_url("settings"))),
                            "devtools" => ui.invoke_open_devtools_requested(),
                            "split-view" => ui.invoke_toggle_split_tabs_requested(),
                            "mute-tab" => ui.invoke_toggle_mute_active_tab_requested(),
                            "toggle-vertical-tabs" => ui.invoke_toggle_vertical_tabs_requested(),
                            "command-palette" => ui.invoke_open_command_palette_requested(),
                            "task-manager" => ui.invoke_open_task_manager_requested(),
                            "translate-page" => ui.invoke_translate_page_requested(),
                            "share-qr" => ui.invoke_open_qr_share_requested(),
                            "pip-toggle" => {
                                if let Some(tab) = c.tm.active_tab() {
                                    c.eng.toggle_tab_pip(&tab.id);
                                }
                            }
                            "media-hub" => {
                                let next = if ui.get_active_panel() == "media-hub" { "" } else { "media-hub" };
                                ui.set_active_panel(SharedString::from(next));
                                ui.invoke_panel_changed(SharedString::from(next));
                                sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                            }
                            "reader-mode" => ui.invoke_toggle_reader_mode_requested(),
                            "reading-list" => {
                                let next = if ui.get_active_panel() == "reading-list" { "" } else { "reading-list" };
                                ui.set_active_panel(SharedString::from(next));
                                ui.invoke_panel_changed(SharedString::from(next));
                                sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                            }
                            "save-pdf" => ui.invoke_save_page_pdf_requested(),
                            "sleep-tabs" => ui.invoke_sleep_inactive_tabs_requested(),
                            "autofill" => ui.invoke_navigate_requested(SharedString::from(internal_url("autofill"))),
                            "zoom-in" => ui.invoke_zoom_in_requested(),
                            "zoom-out" => ui.invoke_zoom_out_requested(),
                            "zoom-reset" => ui.invoke_zoom_reset_requested(),
                            _ => return false,
                        }
                        return true;
                    }
                }
            }
            false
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
            c.refresh_live_extensions();
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_add_ext_specific_site_requested(move |ext_id, site| {
            let raw = site.trim().to_string();
            if raw.is_empty() {
                return;
            }
            let normalized = if raw.contains("://") {
                raw
            } else {
                format!("https://{}/*", raw.trim_start_matches("*.").trim_end_matches('/'))
            };
            c.ss.update(|s| {
                let entry = s.extension_prefs.entry(ext_id.to_string()).or_default();
                if !entry.specific_sites.iter().any(|x| x.eq_ignore_ascii_case(&normalized)) {
                    entry.specific_sites.push(normalized.clone());
                }
                if !entry.granted_origins.iter().any(|x| x.eq_ignore_ascii_case(&normalized)) {
                    entry.granted_origins.push(normalized);
                }
            });
            c.refresh_live_extensions();
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_remove_ext_specific_site_requested(move |ext_id, site| {
            let target = site.trim().to_string();
            c.ss.update(|s| {
                let entry = s.extension_prefs.entry(ext_id.to_string()).or_default();
                if target == "__all__" {
                    entry.specific_sites.clear();
                    entry.granted_origins.clear();
                } else {
                    entry.specific_sites.retain(|x| !x.eq_ignore_ascii_case(&target));
                    entry.granted_origins.retain(|x| !x.eq_ignore_ascii_case(&target));
                }
            });
            c.refresh_live_extensions();
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_open_extension_folder_requested(move |ext_id| {
            let id_s = ext_id.to_string();
            if let Some(ext) = c.eh.list_extensions().into_iter().find(|e| e.id == id_s) {
                open_folder_in_explorer(&ext.path);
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
                let installed_ext = c.eh.install_store_extension(&sid);
                if let Some(ui) = c.ui() {
                    match installed_ext {
                        Ok(ext) => {
                            c.clear_ext_icon_cache(Some(&ext.id));
                            c.ss.update(|s| {
                                s.disabled_extensions.retain(|id| id != &ext.id);
                                if !s.pinned_extensions.iter().any(|p| p == &ext.id) {
                                    s.pinned_extensions.push(ext.id.clone());
                                }
                            });
                            c.refresh_live_extensions();
                            if let Some(active) = c.tm.active_tab() {
                                c.eng.apply_extension_now(&active.id, &ext.id, &active.url);
                            }
                            let msg = format!(
                                "Installed & pinned \"{}\" (v{}). Click its toolbar icon to use it!",
                                ext.manifest.name, ext.manifest.version
                            );
                            ui.set_ext_status_banner(SharedString::from(msg.as_str()));
                            ui.set_toast_extension_id(SharedString::from(ext.id.as_str()));
                            ui.set_toast_extension_name(SharedString::from(ext.manifest.name.as_str()));
                            ui.set_toast_extension_message(SharedString::from(
                                "Pinned to the toolbar! Click its icon next to the puzzle button anytime.",
                            ));
                            ui.set_active_panel(SharedString::from("ext-installed"));
                        }
                        Err(err) => {
                            ui.set_ext_status_banner(SharedString::from(format!(
                                "Failed to install extension: {}",
                                err
                            )));
                        }
                    }
                    c.sync(&ui, false);
                    sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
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
                match c.eh.install_from_archive_file(&archive_path) {
                    Ok(ext) => {
                        c.clear_ext_icon_cache(Some(&ext.id));
                        c.ss.update(|s| {
                            s.disabled_extensions.retain(|id| id != &ext.id);
                            if !s.pinned_extensions.iter().any(|p| p == &ext.id) {
                                s.pinned_extensions.push(ext.id.clone());
                            }
                        });
                        c.refresh_live_extensions();
                        if let Some(active) = c.tm.active_tab() {
                            c.eng.apply_extension_now(&active.id, &ext.id, &active.url);
                        }
                        let msg = format!(
                            "Installed \"{}\" (v{}) from CRX/ZIP and pinned to toolbar.",
                            ext.manifest.name, ext.manifest.version
                        );
                        ui.set_ext_status_banner(SharedString::from(msg.as_str()));
                        ui.set_toast_extension_id(SharedString::from(ext.id.as_str()));
                        ui.set_toast_extension_name(SharedString::from(ext.manifest.name.as_str()));
                        ui.set_toast_extension_message(SharedString::from(
                            "Installed from local CRX/ZIP and pinned to your toolbar.",
                        ));
                        ui.set_active_panel(SharedString::from("ext-installed"));
                    }
                    Err(err) => {
                        ui.set_ext_status_banner(SharedString::from(format!(
                            "Failed installing package: {}",
                            err
                        )));
                    }
                }
                c.sync(&ui, false);
                sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_uninstall_extension_requested(move |ext_id| {
            let id_str = ext_id.to_string();
            let display_name = c
                .eh
                .get_extension(&id_str)
                .map(|e| e.manifest.name)
                .unwrap_or_else(|| id_str.clone());
            c.webui.clear_extension_context_menus(&id_str);
            c.eng.remove_extension_effects_from_all_tabs(&id_str);
            let msg = match c.eh.uninstall_extension(&id_str) {
                Ok(()) => {
                    c.clear_ext_icon_cache(Some(&id_str));
                    c.ss.update(|s| {
                        s.disabled_extensions.retain(|id| id != &id_str);
                        s.pinned_extensions.retain(|id| id != &id_str);
                        s.extension_prefs.remove(&id_str);
                    });
                    c.refresh_live_extensions();
                    format!("Removed extension \"{}\".", display_name)
                }
                Err(err) => format!("Failed to remove extension: {}", err),
            };
            if let Some(ui) = c.ui() {
                if ui.get_active_panel() == "ext-popup"
                    && ui.get_active_ext_popup_id() == ext_id
                {
                    c.eng.close_tab_browser("__ext_popup__");
                    ui.set_active_panel(SharedString::from(""));
                }
                ui.set_ext_status_banner(SharedString::from(msg.as_str()));
                c.sync(&ui, false);
                sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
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
                match c.eh.install_unpacked_from_dir(&folder) {
                    Ok(ext) => {
                        c.clear_ext_icon_cache(Some(&ext.id));
                        c.ss.update(|s| {
                            s.disabled_extensions.retain(|id| id != &ext.id);
                            if !s.pinned_extensions.iter().any(|p| p == &ext.id) {
                                s.pinned_extensions.push(ext.id.clone());
                            }
                        });
                        c.refresh_live_extensions();
                        if let Some(active) = c.tm.active_tab() {
                            c.eng.apply_extension_now(&active.id, &ext.id, &active.url);
                        }
                        let msg = format!(
                            "Loaded unpacked extension \"{}\" (v{}).",
                            ext.manifest.name, ext.manifest.version
                        );
                        ui.set_ext_status_banner(SharedString::from(msg.as_str()));
                        ui.set_toast_extension_id(SharedString::from(ext.id.as_str()));
                        ui.set_toast_extension_name(SharedString::from(ext.manifest.name.as_str()));
                        ui.set_toast_extension_message(SharedString::from(
                            "Loaded unpacked extension and pinned it to your toolbar.",
                        ));
                        ui.set_active_panel(SharedString::from("ext-installed"));
                    }
                    Err(err) => {
                        ui.set_ext_status_banner(SharedString::from(err.as_str()));
                    }
                }
                c.sync(&ui, false);
                sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_reload_extensions_requested(move || {
            c.clear_ext_icon_cache(None);
            c.eh.scan_workspace_extensions();
            let disabled = c.ss.get().disabled_extensions;
            for id in &disabled {
                c.eh.set_enabled(id, false);
            }
            c.refresh_live_extensions();
            if let Some(ui) = c.ui() {
                ui.set_ext_status_banner(SharedString::from("Reloaded all MV2/MV3 extensions from disk."));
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
                let updated = c.ss.update(|s| {
                    s.dark_mode = next;
                    s.theme_mode = if next {
                        "dark".to_string()
                    } else {
                        "light".to_string()
                    };
                });
                apply_appearance_to_ui(&ui, &c.eng, &updated);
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
        app.on_toggle_bookmarks_bar_requested(move || {
            let next = c
                .ss
                .update(|s| s.show_bookmarks_bar = !s.show_bookmarks_bar)
                .show_bookmarks_bar;
            if let Some(ui) = c.ui() {
                ui.set_show_bookmarks_bar(next);
                c.sync(&ui, false);
                sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_toggle_vertical_tabs_requested(move || {
            let next = c
                .ss
                .update(|s| s.vertical_tabs = !s.vertical_tabs)
                .vertical_tabs;
            if let Some(ui) = c.ui() {
                ui.set_vertical_tabs(next);
                c.sync(&ui, false);
                sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_open_command_palette_requested(move || {
            let Some(ui) = c.ui() else {
                return;
            };
            if ui.get_active_panel() == "command-palette" {
                ui.set_active_panel(SharedString::from(""));
                ui.invoke_panel_changed(SharedString::from(""));
                sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                return;
            }
            c.eng.set_ui_holds_focus(true);
            c.eng.focus_parent_window();
            ui.set_command_palette_query(SharedString::from(""));
            ui.set_command_palette_selected_index(0);
            let items = build_command_palette_items("", &c.tm, &c.bs);
            ui.set_command_palette_items(ModelRc::new(VecModel::from(items)));
            ui.set_active_panel(SharedString::from("command-palette"));
            ui.invoke_panel_changed(SharedString::from("command-palette"));
            ui.invoke_focus_command_palette();
            sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
        });
    }

    {
        let c = ctx.clone();
        app.on_command_palette_query_edited(move |query| {
            let Some(ui) = c.ui() else {
                return;
            };
            let items = build_command_palette_items(query.as_str(), &c.tm, &c.bs);
            ui.set_command_palette_items(ModelRc::new(VecModel::from(items)));
            ui.set_command_palette_selected_index(0);
        });
    }

    {
        let c = ctx.clone();
        let last_dark = last_force_dark_mode.clone();
        app.on_command_palette_execute_requested(move |item_id| {
            let Some(ui) = c.ui() else {
                return;
            };
            let id = item_id.to_string();
            ui.set_active_panel(SharedString::from(""));
            ui.invoke_panel_changed(SharedString::from(""));
            sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);

            if let Some(tab_id) = id.strip_prefix("tab:") {
                ui.invoke_select_tab_requested(SharedString::from(tab_id));
            } else if let Some(url) = id.strip_prefix("bm:").or_else(|| id.strip_prefix("nav:")) {
                ui.invoke_navigate_requested(SharedString::from(url));
            } else if let Some(cmd) = id.strip_prefix("cmd:") {
                match cmd {
                    "new-tab" => ui.invoke_new_tab_requested(),
                    "toggle-vertical-tabs" => ui.invoke_toggle_vertical_tabs_requested(),
                    "toggle-bookmarks-bar" => ui.invoke_toggle_bookmarks_bar_requested(),
                    "task-manager" => ui.invoke_open_task_manager_requested(),
                    "translate-page" => ui.invoke_translate_page_requested(),
                    "share-qr" => ui.invoke_open_qr_share_requested(),
                    "reader-mode" => ui.invoke_toggle_reader_mode_requested(),
                    "toggle-force-dark" => {
                        let s = c.ss.update(|st| st.force_dark_mode = !st.force_dark_mode);
                        last_dark.set(s.force_dark_mode);
                        c.eng.set_page_ux_preferences(s.force_dark_mode, s.password_generator_enabled);
                        c.eng.set_force_dark_mode_live_all(s.force_dark_mode);
                    }
                    "print" => ui.invoke_print_page_requested(),
                    "split-view" => ui.invoke_toggle_split_tabs_requested(),
                    "sleep-tabs" => ui.invoke_sleep_inactive_tabs_requested(),
                    "settings" => ui.invoke_navigate_requested(SharedString::from(internal_url("settings"))),
                    "downloads" => ui.invoke_navigate_requested(SharedString::from(internal_url("downloads"))),
                    "history" => ui.invoke_navigate_requested(SharedString::from(internal_url("history"))),
                    "bookmarks" => ui.invoke_navigate_requested(SharedString::from(internal_url("bookmarks"))),
                    "extensions" => ui.invoke_navigate_requested(SharedString::from(internal_url("extensions"))),
                    "incognito-window" => ui.invoke_new_incognito_window_requested(),
                    _ => {}
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_translate_page_requested(move || {
            if let Some(ui) = c.ui() {
                translate_active_page(&ui, &c);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_open_qr_share_requested(move || {
            if let Some(ui) = c.ui() {
                open_qr_share_panel(&ui, &c);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_save_qr_svg_requested(move || {
            let Some(ui) = c.ui() else {
                return;
            };
            let url = ui.get_qr_share_url().to_string();
            if url.is_empty() || is_internal_url(&url) {
                return;
            }
            let svg = qr_code::encode_url_to_svg(&url);
            if svg.is_empty() {
                ui.set_qr_share_status(SharedString::from("Failed to encode QR SVG."));
                return;
            }
            let dir = effective_download_dir(&c.ss.get());
            let _ = std::fs::create_dir_all(&dir);
            let host = normalize_site_host(&url).unwrap_or_default();
            let base = if host.is_empty() { "page" } else { host.as_str() };
            let filename = sanitize_filename(&format!("aurora-qr-{base}.svg"));
            let path = dir.join(&filename);
            match std::fs::write(&path, svg.as_bytes()) {
                Ok(_) => ui.set_qr_share_status(SharedString::from(format!("Saved {filename} to Downloads"))),
                Err(_) => ui.set_qr_share_status(SharedString::from("Could not save SVG file.")),
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_open_task_manager_requested(move || {
            if let Some(ui) = c.ui() {
                ui.invoke_navigate_requested(SharedString::from(internal_url("tasks")));
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_detach_tab_requested(move |tab_id| {
            let tid = tab_id.to_string();
            let tabs = c.tm.list_tabs();
            if tabs.len() <= 1 {
                return;
            }
            let Some(tab) = tabs.into_iter().find(|t| t.id == tid) else {
                return;
            };
            let flag = if tab.is_incognito {
                "--incognito"
            } else {
                "--new-window"
            };
            spawn_aurora_window_ex(Some(flag), Some(&tab.url), None, true);
            *c.suppress_window_close_until.borrow_mut() =
                Some(Instant::now() + Duration::from_millis(600));
            if c.tm.close_tab(&tid) {
                c.eng.close_tab_browser(&tid);
            }
            c.persist_session();
            if let Some(ui) = c.ui() {
                c.sync(&ui, true);
                sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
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
            let updated = c.ss.update(|s| s.tracking_prevention = mode.to_string());
            c.eng.set_privacy_preferences(
                &updated.tracking_prevention,
                updated.do_not_track,
                updated.block_third_party_cookies,
            );
            if let Some(ui) = c.ui() {
                ui.set_settings_status_banner(SharedString::from(format!(
                    "Tracking prevention set to \"{}\" (enforced on live requests).",
                    mode
                )));
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_toggle_do_not_track_requested(move |val| {
            let updated = c.ss.update(|s| s.do_not_track = val);
            c.eng.set_privacy_preferences(
                &updated.tracking_prevention,
                updated.do_not_track,
                updated.block_third_party_cookies,
            );
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_toggle_block_cookies_requested(move |val| {
            let updated = c.ss.update(|s| s.block_third_party_cookies = val);
            c.eng.set_privacy_preferences(
                &updated.tracking_prevention,
                updated.do_not_track,
                updated.block_third_party_cookies,
            );
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_save_startup_url_requested(move |raw_url| {
            let clean = if raw_url.trim().is_empty() {
                "aurora://start".to_string()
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
        app.on_toggle_restore_tabs_requested(move |val| {
            c.ss.update(|s| s.restore_tabs_on_startup = val);
            if let Some(ui) = c.ui() {
                ui.set_settings_status_banner(SharedString::from(if val {
                    "Session restore enabled: tabs and Tab Islands will reopen on startup."
                } else {
                    "Session restore disabled: browser will open to your Startup Home URL."
                }));
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_clear_browsing_data_requested(move || {
            c.hs.clear_all();
            c.eng.clear_browsing_data(true, true);
            if let Some(ui) = c.ui() {
                ui.set_settings_status_banner(SharedString::from(
                    "Cleared browsing history, cookies, cache, and site storage.",
                ));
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
                let existing = c.ss.get().recent_wallpapers;
                match save_recent_wallpaper_from_path(&src_path, &c.app_data_dir, &existing) {
                    Ok((entry, recent)) => {
                        *c.cached_bg_image.borrow_mut() = (String::new(), None);
                        c.ss.update(|s| {
                            s.newtab_bg_image_path = entry.path;
                            s.newtab_bg_preset = "image".to_string();
                            s.recent_wallpapers = recent;
                        });
                        c.sync(&ui, false);
                    }
                    Err(err) => {
                        trace_log(&format!("wallpaper_resize_failed err={}", err));
                    }
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_clear_newtab_bg_image_requested(move || {
            *c.cached_bg_image.borrow_mut() = (String::new(), None);
            remove_old_wallpaper_files(&c.app_data_dir);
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
        app.on_update_newtab_shortcut_requested(move |id, title, url| {
            c.ss.update_shortcut(id.as_str(), title.as_str(), url.as_str());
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
        let c = ctx.clone();
        app.on_open_downloads_folder_requested(move || {
            let dl_dir = effective_download_dir(&c.ss.get());
            open_folder_in_explorer(&dl_dir);
        });
    }

    {
        let c = ctx.clone();
        app.on_clear_downloads_requested(move || {
            c.ds.clear_finished();
            if let Some(ui) = c.ui() {
                ui.set_downloads_status_banner(SharedString::from("Cleared finished downloads."));
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_downloads_search_edited(move |q| {
            if let Some(ui) = c.ui() {
                ui.set_downloads_search_query(q);
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_downloads_filter_changed(move |filter| {
            if let Some(ui) = c.ui() {
                ui.set_downloads_filter(filter);
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_download_url_requested(move |raw_url| {
            let trimmed = raw_url.trim();
            let low = trimmed.to_ascii_lowercase();
            if low.starts_with("data:") || low.starts_with("blob:") || low.starts_with("ftp:") {
                let target_tid = {
                    let saved = c.ctx_page_target.borrow().0.clone();
                    if !saved.is_empty() && c.eng.has_tab_browser(&saved) {
                        Some(saved)
                    } else {
                        c.tm.active_tab().map(|t| t.id)
                    }
                };
                if let Some(tid) = target_tid {
                    let _ = c.eng.start_download(&tid, trimmed);
                    return;
                }
            }
            trigger_download(&c, trimmed);
        });
    }

    {
        let c = ctx.clone();
        app.on_pause_download_requested(move |id| {
            if pause_download_by_id(&c, id.as_str()) {
                if let Some(ui) = c.ui() {
                    c.sync(&ui, false);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_resume_download_requested(move |id| {
            if resume_download_by_id(&c, id.as_str()) {
                if let Some(ui) = c.ui() {
                    c.sync(&ui, false);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_cancel_download_requested(move |id| {
            cancel_download_by_id(&c, id.as_str());
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_retry_download_requested(move |id| {
            retry_download_by_id(&c, id.as_str());
        });
    }

    {
        let c = ctx.clone();
        app.on_open_download_file_requested(move |id| {
            open_download_by_id(&c, id.as_str());
        });
    }

    {
        let c = ctx.clone();
        app.on_show_download_in_folder_requested(move |id| {
            reveal_download_by_id(&c, id.as_str());
        });
    }

    {
        let c = ctx.clone();
        app.on_remove_download_requested(move |id| {
            remove_download_by_id(&c, id.as_str(), false);
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_copy_download_url_requested(move |url| {
            copy_string_to_clipboard(url.as_str());
            if let Some(ui) = c.ui() {
                ui.set_downloads_status_banner(SharedString::from("Copied download URL to clipboard."));
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_change_download_folder_requested(move || {
            let Some(ui) = c.ui() else {
                return;
            };
            let hwnd = resolve_win32_hwnd(ui.window()).unwrap_or(0);
            if let Some(folder) = pick_download_folder(hwnd) {
                let folder_str = folder.to_string_lossy().to_string();
                c.ss.update(|s| s.download_dir = folder_str.clone());
                c.refresh_download_prefs();
                ui.set_downloads_status_banner(SharedString::from(format!(
                    "Downloads will save to: {}",
                    folder_str
                )));
                ui.set_settings_status_banner(SharedString::from(format!(
                    "Download location set to: {}",
                    folder_str
                )));
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_reset_download_folder_requested(move || {
            c.ss.update(|s| s.download_dir.clear());
            c.refresh_download_prefs();
            if let Some(ui) = c.ui() {
                let eff = effective_download_dir(&c.ss.get());
                ui.set_downloads_status_banner(SharedString::from(format!(
                    "Restored default folder: {}",
                    eff.display()
                )));
                ui.set_settings_status_banner(SharedString::from(format!(
                    "Download location reset to: {}",
                    eff.display()
                )));
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_toggle_ask_where_to_save_requested(move |val| {
            c.ss.update(|s| s.ask_where_to_save = val);
            c.refresh_download_prefs();
            if let Some(ui) = c.ui() {
                ui.set_downloads_status_banner(SharedString::from(if val {
                    "Aurora will ask where to save each download."
                } else {
                    "Downloads save automatically to your default folder."
                }));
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
                    if !cur_split.trim().is_empty() && tab_uses_cef(&cur_split, &c.eng) {
                        if let Some(hwnd) = resolve_win32_hwnd(ui.window()) {
                            let (_, (sx, sy, sw, sh)) = compute_viewport_layout_rects(&ui);
                            let mount_url = if is_cef_webui_url(&cur_split) {
                                resolve_cef_url_for_internal(&cur_split)
                                    .unwrap_or_else(|| cur_split.clone())
                            } else {
                                cur_split
                            };
                            let is_incog = c.is_incognito_window
                                || c.tm
                                    .active_tab()
                                    .map(|t| t.is_incognito)
                                    .unwrap_or(false);
                            c.eng.mount_tab_in_hwnd_with_options(
                                "__split_pane__",
                                hwnd,
                                &mount_url,
                                sx,
                                sy,
                                sw,
                                sh,
                                is_incog,
                            );
                        }
                    }
                } else {
                    c.eng.close_tab_browser("__split_pane__");
                    ui.set_split_can_go_back(false);
                    ui.set_split_can_go_forward(false);
                    ui.set_split_is_loading(false);
                    if ui.get_find_target_split() {
                        ui.set_find_target_split(false);
                        ui.set_find_match_label(SharedString::from(""));
                    }
                }
                sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                ui.window().request_redraw();
                let c_deferred = c.clone();
                slint::Timer::single_shot(Duration::from_millis(16), move || {
                    if let Some(ui2) = c_deferred.ui() {
                        sync_cef_viewport_for_active_tab(&ui2, &c_deferred.tm, &c_deferred.eng);
                        ui2.window().request_redraw();
                    }
                });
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
                if normalized == "aurora://start" {
                    c.eng.close_tab_browser("__split_pane__");
                    ui.set_split_url(SharedString::from(""));
                    ui.set_split_can_go_back(false);
                    ui.set_split_can_go_forward(false);
                    ui.set_split_is_loading(false);
                    if ui.get_find_target_split() {
                        ui.set_find_target_split(false);
                        ui.set_find_match_label(SharedString::from(""));
                    }
                } else {
                    ui.set_split_url(SharedString::from(normalized.as_str()));
                    if !tab_uses_cef(&normalized, &c.eng) {
                        c.eng.close_tab_browser("__split_pane__");
                        ui.set_split_can_go_back(false);
                        ui.set_split_can_go_forward(false);
                        ui.set_split_is_loading(false);
                        if ui.get_find_target_split() {
                            ui.set_find_target_split(false);
                            ui.set_find_match_label(SharedString::from(""));
                        }
                    } else if ui.get_split_tabs_enabled() {
                        if let Some(hwnd) = resolve_win32_hwnd(ui.window()) {
                            let (_, (sx, sy, sw, sh)) = compute_viewport_layout_rects(&ui);
                            let mount_url = if is_cef_webui_url(&normalized) {
                                resolve_cef_url_for_internal(&normalized)
                                    .unwrap_or_else(|| normalized.clone())
                            } else {
                                normalized
                            };
                            let is_incog = c.is_incognito_window
                                || c.tm
                                    .active_tab()
                                    .map(|t| t.is_incognito)
                                    .unwrap_or(false);
                            c.eng.mount_tab_in_hwnd_with_options(
                                "__split_pane__",
                                hwnd,
                                &mount_url,
                                sx,
                                sy,
                                sw,
                                sh,
                                is_incog,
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
        app.on_split_go_back_requested(move || {
            if c.eng.go_back_in_browser("__split_pane__") {
                if let Some(ui) = c.ui() {
                    sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_split_go_forward_requested(move || {
            if c.eng.go_forward_in_browser("__split_pane__") {
                if let Some(ui) = c.ui() {
                    sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_split_reload_requested(move || {
            let _ = c.eng.reload_tab("__split_pane__");
        });
    }

    {
        let c = ctx.clone();
        app.on_split_stop_load_requested(move || {
            let _ = c.eng.stop_tab_load("__split_pane__");
        });
    }

    {
        let c = ctx.clone();
        app.on_open_split_in_main_requested(move || {
            if let Some(ui) = c.ui() {
                let raw = ui.get_split_url().to_string();
                let target = if raw.trim().is_empty() {
                    "aurora://start".to_string()
                } else {
                    raw
                };
                let _ = navigate_active_tab_and_sync(&c, &target, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_select_profile_requested(move |profile_id| {
            let target = sanitize_profile_id(profile_id.as_str());
            let current = c.active_profile_id.borrow().clone();
            if let Some(ui) = c.ui() {
                ui.set_active_panel(SharedString::from(""));
                sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
            }
            if target != current || c.is_incognito_window {
                let flag = format!("--profile={}", target);
                spawn_aurora_window(Some(&flag));
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_create_profile_requested(move |name, role| {
            let clean_name = name.trim();
            if clean_name.is_empty() {
                return;
            }
            let mut list = load_profiles_registry(&c.root_data_dir);
            let base_id = sanitize_profile_id(clean_name);
            let mut id = base_id.clone();
            let mut suffix = 2u32;
            while list.iter().any(|p| p.id == id) {
                id = format!("{}-{}", base_id, suffix);
                suffix += 1;
            }
            let palette = [(37, 99, 235), (16, 185, 129), (245, 158, 11), (168, 85, 247), (236, 72, 153)];
            let accent_rgb = palette[list.len() % palette.len()];
            list.push(ProfileRecord {
                id: id.clone(),
                name: clean_name.to_string(),
                role: if role.trim().is_empty() {
                    "Isolated Profile".to_string()
                } else {
                    role.trim().to_string()
                },
                accent_rgb,
            });
            let _ = save_profiles_registry(&c.root_data_dir, &list);
            let _ = std::fs::create_dir_all(profile_data_dir(&c.root_data_dir, &id));
            UI_SYNC_CACHE.with(|cell| {
                cell.borrow_mut().active_profile_id = "__force_reload__".to_string();
            });
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
            let flag = format!("--profile={}", id);
            spawn_aurora_window(Some(&flag));
        });
    }

    {
        let c = ctx.clone();
        app.on_delete_profile_requested(move |profile_id| {
            let target = sanitize_profile_id(profile_id.as_str());
            if target == "default" || target == *c.active_profile_id.borrow() {
                return;
            }
            let mut list = load_profiles_registry(&c.root_data_dir);
            list.retain(|p| p.id != target);
            let _ = save_profiles_registry(&c.root_data_dir, &list);
            let dir = profile_data_dir(&c.root_data_dir, &target);
            if dir != c.root_data_dir && dir.exists() {
                let _ = std::fs::remove_dir_all(&dir);
            }
            UI_SYNC_CACHE.with(|cell| {
                cell.borrow_mut().active_profile_id = "__force_reload__".to_string();
            });
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_toggle_media_play_pause_requested(move |tab_id| {
            let tid = if tab_id.is_empty() {
                c.tm.active_tab().map(|t| t.id).unwrap_or_default()
            } else {
                tab_id.to_string()
            };
            if !tid.is_empty() {
                c.eng.toggle_tab_media_play_pause(&tid);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_toggle_tab_pip_requested(move |tab_id| {
            let tid = if tab_id.is_empty() {
                c.tm.active_tab().map(|t| t.id).unwrap_or_default()
            } else {
                tab_id.to_string()
            };
            if !tid.is_empty() {
                c.eng.toggle_tab_pip(&tid);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_toggle_tab_mute_by_id_requested(move |tab_id| {
            if let Some(muted) = c.tm.toggle_tab_muted(tab_id.as_str()) {
                c.eng.set_tab_audio_muted(tab_id.as_str(), muted);
                if let Some(ui) = c.ui() {
                    c.sync(&ui, false);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_toggle_reader_mode_requested(move || {
            if let Some(tab) = c.tm.active_tab() {
                if !is_internal_url(&tab.url) {
                    c.eng.toggle_reader_mode(&tab.id);
                }
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_save_page_pdf_requested(move || {
            if let Some(ui) = c.ui() {
                trigger_page_pdf_export(&c, &ui);
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_capture_screenshot_requested(move || {
            if let Some(ui) = c.ui() {
                trigger_page_screenshot_export(&c, &ui);
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_sleep_tab_requested(move |tab_id| {
            let tid = tab_id.as_str();
            if c.tm.set_tab_sleeping(tid, true) {
                c.eng.sleep_tab_browser(tid);
                if let Some(ui) = c.ui() {
                    show_status_toast(&ui, &c.app_weak, "Tab put to sleep to free memory.");
                    c.sync(&ui, false);
                }
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_sleep_inactive_tabs_requested(move || {
            let count = sleep_inactive_tabs_now(&c, 0);
            if let Some(ui) = c.ui() {
                let msg = if count == 0 {
                    "No eligible background tabs to sleep.".to_string()
                } else {
                    format!("Put {} inactive tab(s) to sleep.", count)
                };
                show_status_toast(&ui, &c.app_weak, msg);
                c.sync(&ui, false);
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_add_to_reading_list_requested(move || {
            if let Some(tab) = c.tm.active_tab() {
                if let Some(_entry) = c.rl.add_or_update(&tab.url, &tab.title) {
                    if let Some(ui) = c.ui() {
                        ui.set_data_transfer_status(SharedString::from("Saved to Reading List."));
                        c.sync_reading_list(&ui);
                    }
                }
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_toggle_reading_list_read_requested(move |id| {
            if c.rl.toggle_read(id.as_str()).is_some() {
                if let Some(ui) = c.ui() {
                    c.sync_reading_list(&ui);
                }
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_remove_reading_list_item_requested(move |id| {
            if c.rl.remove(id.as_str()) {
                if let Some(ui) = c.ui() {
                    c.sync_reading_list(&ui);
                }
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_toggle_memory_saver_requested(move |enabled| {
            c.ss.update(|s| {
                s.memory_saver_enabled = enabled;
            });
            if let Some(ui) = c.ui() {
                ui.set_memory_saver_enabled(enabled);
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_set_memory_saver_timeout_requested(move |minutes| {
            let clamped = match minutes {
                5 | 15 | 30 | 60 => minutes as u16,
                _ => 15,
            };
            c.ss.update(|s| {
                s.memory_saver_timeout_minutes = clamped;
            });
            if let Some(ui) = c.ui() {
                ui.set_memory_saver_timeout_minutes(clamped as i32);
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_toggle_hardware_acceleration_requested(move |enabled| {
            c.ss.update(|s| {
                s.hardware_acceleration = enabled;
            });
            if let Some(ui) = c.ui() {
                ui.set_hardware_acceleration(enabled);
                ui.set_data_transfer_status(SharedString::from(
                    "Hardware acceleration changed. Restart to apply.",
                ));
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_import_bookmarks_requested(move || {
            if let Some(ui) = c.ui() {
                perform_data_transfer(&c, &ui, "import_bookmarks");
                c.sync(&ui, false);
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_export_bookmarks_html_requested(move || {
            if let Some(ui) = c.ui() {
                perform_data_transfer(&c, &ui, "export_bookmarks_html");
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_export_bookmarks_json_requested(move || {
            if let Some(ui) = c.ui() {
                perform_data_transfer(&c, &ui, "export_bookmarks_json");
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_export_history_json_requested(move || {
            if let Some(ui) = c.ui() {
                perform_data_transfer(&c, &ui, "export_history_json");
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_export_history_csv_requested(move || {
            if let Some(ui) = c.ui() {
                perform_data_transfer(&c, &ui, "export_history_csv");
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_import_history_json_requested(move || {
            if let Some(ui) = c.ui() {
                perform_data_transfer(&c, &ui, "import_history_json");
                c.sync(&ui, false);
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_import_passwords_csv_requested(move || {
            if let Some(ui) = c.ui() {
                perform_data_transfer(&c, &ui, "import_passwords_csv");
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_export_passwords_csv_requested(move || {
            if let Some(ui) = c.ui() {
                perform_data_transfer(&c, &ui, "export_passwords_csv");
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_toggle_spellcheck_requested(move |enabled| {
            let s = c.ss.update(|st| st.spellcheck_enabled = enabled);
            c.eng.set_spellcheck_preferences(s.spellcheck_enabled, &s.spellcheck_language);
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_set_spellcheck_language_requested(move |lang| {
            let s = c.ss.update(|st| st.spellcheck_language = lang.to_string());
            c.eng.set_spellcheck_preferences(s.spellcheck_enabled, &s.spellcheck_language);
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_save_browser_shortcut_requested(move |id, shortcut| {
            let val = shortcut.trim().to_string();
            c.ss.set_browser_shortcut(
                id.as_str(),
                if val.is_empty() { None } else { Some(val) },
            );
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_save_update_repo_requested(move |repo| {
            c.ss.update(|st| st.update_repo = repo.trim().trim_matches('/').to_string());
            if let Some(ui) = c.ui() {
                c.sync(&ui, false);
            }
        });
    }
    {
        let c = ctx.clone();
        app.on_check_updates_requested(move || {
            let repo = c.ss.get().update_repo;
            c.updater.check_for_updates(&repo);
            set_updater_snapshot_json(updater_snapshot_to_json(&c.updater.snapshot()));
        });
    }
    {
        let c = ctx.clone();
        app.on_download_update_requested(move || {
            c.updater.download_update();
            set_updater_snapshot_json(updater_snapshot_to_json(&c.updater.snapshot()));
        });
    }
    {
        let c = ctx.clone();
        app.on_install_update_requested(move || {
            match c.updater.launch_downloaded_installer() {
                Ok(true) => {
                    c.persist_session();
                    let c_quit = c.clone();
                    slint::Timer::single_shot(Duration::from_millis(150), move || {
                        if let Some(ui) = c_quit.ui() {
                            let _ = ui.hide();
                        }
                        let _ = slint::quit_event_loop();
                    });
                }
                Ok(false) => {}
                Err(err) => {
                    if let Some(ui) = c.ui() {
                        ui.set_update_status_message(SharedString::from(err));
                    }
                }
            }
        });
    }

    {
        let c = ctx.clone();
        let ps = popup_shadow.clone();
        app.on_panel_changed(move |panel_name| {
            let name = panel_name.to_string();
            trace_log(&format!("panel_changed: {}", name));
            let c2 = c.clone();
            if name.is_empty() {
                ps.borrow_mut().hide();
                if let Some(ui) = c.ui() {
                    ui.set_page_menu_more_open(false);
                    sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                    ui.window().request_redraw();
                }
            }
            slint::Timer::single_shot(Duration::from_millis(0), move || {
                if name.as_str() != "ext-popup" {
                    c2.eng.close_tab_browser("__ext_popup__");
                }
                if name.as_str() != "site-info" {
                    c2.site_media_request_id.fetch_add(1, Ordering::Relaxed);
                }
                if let Some(ui) = c2.ui() {
                    if name.as_str() == "passwords" {
                        ui.set_pm_status_banner(SharedString::from(""));
                        ui.set_pm_unlock_error(SharedString::from(""));
                        sync_site_passwords_popover(&ui, &c2);
                    }
                    sync_cef_viewport_for_active_tab(&ui, &c2.tm, &c2.eng);
                    ui.window().request_redraw();
                }
            });
        });
    }

    {
        let c = ctx.clone();
        app.on_open_crash_report_panel_requested(move || {
            let report = crash_reporter::load_latest_or_live_report(APP_VERSION);
            if let Some(ui) = c.ui() {
                c.eng.set_ui_holds_focus(true);
                c.eng.focus_parent_window();
                ui.set_has_crash_report(report.is_crash);
                ui.set_crash_report_copied(false);
                ui.set_crash_report_title(SharedString::from(report.title.as_str()));
                ui.set_crash_report_summary(SharedString::from(report.summary.as_str()));
                ui.set_crash_report_body(SharedString::from(report.body.as_str()));
                ui.set_crash_report_path(SharedString::from(report.path.display().to_string()));
                ui.set_active_panel(SharedString::from("crash-report"));
                ui.invoke_panel_changed(SharedString::from("crash-report"));
                sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_copy_crash_report_requested(move || {
            if let Some(ui) = c.ui() {
                let text = ui.get_crash_report_body();
                crash_reporter::copy_report_text(text.as_str());
                ui.set_crash_report_copied(true);
                let weak = c.app_weak.clone();
                slint::Timer::single_shot(Duration::from_millis(1600), move || {
                    if let Some(u) = weak.upgrade() {
                        u.set_crash_report_copied(false);
                    }
                });
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_open_crash_reports_folder_requested(move || {
            if let Some(ui) = c.ui() {
                let path_str = ui.get_crash_report_path();
                crash_reporter::open_report_location(std::path::Path::new(path_str.as_str()));
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_dismiss_crash_report_requested(move || {
            if let Some(ui) = c.ui() {
                ui.set_crash_report_copied(false);
                if ui.get_active_panel() == "crash-report" {
                    ui.set_active_panel(SharedString::from(""));
                    ui.invoke_panel_changed(SharedString::from(""));
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_allow_cert_error_requested(move |prompt_id| {
            let pid = prompt_id.as_str().trim().parse::<u64>().unwrap_or(0);
            if let Some(ui) = c.ui() {
                ui.set_ssl_warning_prompt_id(SharedString::from(""));
                if ui.get_active_panel() == "cert-warning" {
                    ui.set_active_panel(SharedString::from(""));
                    ui.invoke_panel_changed(SharedString::from(""));
                }
            }
            if pid != 0 {
                if let Some(tab_id) = c.eng.resolve_cert_prompt(pid, true) {
                    c.eng.focus_tab_browser(&tab_id);
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_cancel_cert_error_requested(move |prompt_id| {
            let pid = prompt_id.as_str().trim().parse::<u64>().unwrap_or(0);
            if let Some(ui) = c.ui() {
                ui.set_ssl_warning_prompt_id(SharedString::from(""));
                if ui.get_active_panel() == "cert-warning" {
                    ui.set_active_panel(SharedString::from(""));
                    ui.invoke_panel_changed(SharedString::from(""));
                }
            }
            if pid != 0 {
                let _ = c.eng.resolve_cert_prompt(pid, false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_accept_js_dialog_requested(move |prompt_id, user_input, suppress| {
            let pid = prompt_id.as_str().trim().parse::<u64>().unwrap_or(0);
            if let Some(ui) = c.ui() {
                ui.set_js_dialog_id(SharedString::from(""));
                ui.set_js_dialog_suppress_checked(false);
                if ui.get_active_panel() == "js-dialog" {
                    ui.set_active_panel(SharedString::from(""));
                    ui.invoke_panel_changed(SharedString::from(""));
                }
            }
            if pid != 0 {
                if let Some(tab_id) =
                    c.eng
                        .resolve_js_dialog(pid, true, user_input.as_str(), suppress)
                {
                    if tab_id != "popup" {
                        c.eng.focus_tab_browser(&tab_id);
                    }
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_cancel_js_dialog_requested(move |prompt_id, suppress| {
            let pid = prompt_id.as_str().trim().parse::<u64>().unwrap_or(0);
            if let Some(ui) = c.ui() {
                ui.set_js_dialog_id(SharedString::from(""));
                ui.set_js_dialog_suppress_checked(false);
                if ui.get_active_panel() == "js-dialog" {
                    ui.set_active_panel(SharedString::from(""));
                    ui.invoke_panel_changed(SharedString::from(""));
                }
            }
            if pid != 0 {
                if let Some(tab_id) = c.eng.resolve_js_dialog(pid, false, "", suppress) {
                    if tab_id != "popup" {
                        c.eng.focus_tab_browser(&tab_id);
                    }
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_respond_site_permission_requested(move |prompt_id, action, remember| {
            let pid = prompt_id.as_str().trim().parse::<u64>().unwrap_or(0);
            if let Some(ui) = c.ui() {
                ui.set_perm_prompt_id(SharedString::from(""));
                if ui.get_active_panel() == "site-permission" {
                    ui.set_active_panel(SharedString::from(""));
                    ui.invoke_panel_changed(SharedString::from(""));
                }
            }
            if pid != 0 {
                if let Some((tab_id, persistent_update)) =
                    c.eng
                        .resolve_permission_prompt(pid, action.as_str(), remember)
                {
                    if let Some((origin, perm_keys, decision)) = persistent_update {
                        c.ss.update(|s| {
                            let entry = s.site_permissions.entry(origin).or_default();
                            for k in perm_keys {
                                entry.insert(k, decision.clone());
                            }
                        });
                        if let Some(ui) = c.ui() {
                            c.sync(&ui, false);
                        }
                    }
                    if tab_id != "popup" {
                        c.eng.focus_tab_browser(&tab_id);
                    }
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_reset_site_permissions_requested(move || {
            c.ss.clear_site_permissions();
            c.eng.set_site_permissions(HashMap::new());
            if let Some(ui) = c.ui() {
                ui.set_settings_status_banner(SharedString::from(
                    "Reset all saved site permissions for camera, mic, location, notifications & clipboard.",
                ));
                c.sync(&ui, false);
            }
        });
    }

    // Site Management ("site-info") popover opened via Address Bar lock/info icon or context menus
    {
        let c = ctx.clone();
        app.on_open_site_info_requested(move || {
            let Some(ui) = c.ui() else {
                return;
            };
            if ui.get_active_panel() == "site-info" {
                ui.set_active_panel(SharedString::from(""));
                ui.invoke_panel_changed(SharedString::from(""));
                return;
            }
            if let Some(active) = c.tm.active_tab() {
                populate_site_info_ui(&c, &ui, &active.id, &active.url, active.is_incognito);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_open_site_info_for_tab_requested(move |tab_id| {
            let Some(ui) = c.ui() else {
                return;
            };
            let tid = tab_id.to_string();
            if let Some(tab) = c.tm.get_tab(&tid) {
                let is_already_active = c
                    .tm
                    .active_tab()
                    .map(|a| a.id == tab.id)
                    .unwrap_or(false);
                if !is_already_active {
                    c.tm.set_active(&tid);
                    c.sync(&ui, true);
                }
                populate_site_info_ui(&c, &ui, &tab.id, &tab.url, tab.is_incognito);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_refresh_site_info_media_requested(move || {
            let Some(ui) = c.ui() else {
                return;
            };
            let (tid, url, _incog) = c.site_info_target.borrow().clone();
            if !tid.is_empty() && !url.is_empty() {
                let is_internal = !tab_uses_cef(&url, &c.eng);
                trigger_site_details_scan(&c, &ui, &tid, &url, is_internal);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_set_site_info_media_filter_requested(move |filter| {
            let Some(ui) = c.ui() else {
                return;
            };
            let norm = match filter.as_str() {
                "image" => "image",
                "file" => "file",
                _ => "all",
            };
            ui.set_site_info_media_filter(SharedString::from(norm));
            let mut st = c.site_media_state.borrow_mut();
            st.filter = norm.to_string();
            sync_site_media_ui(&ui, &st);
        });
    }

    {
        let c = ctx.clone();
        app.on_download_all_site_media_requested(move || {
            let Some(ui) = c.ui() else {
                return;
            };
            let urls: Vec<String> = {
                let st = c.site_media_state.borrow();
                let filter = st.filter.as_str();
                st.items
                    .iter()
                    .filter(|it| match filter {
                        "image" => it.kind == "image",
                        "file" => it.kind != "image",
                        _ => true,
                    })
                    .filter(|it| it.url.starts_with("http://") || it.url.starts_with("https://"))
                    .take(20)
                    .map(|it| it.url.clone())
                    .collect()
            };
            let mut queued = 0usize;
            for u in urls {
                if start_managed_download_url(&c, &u, None) {
                    queued += 1;
                }
            }
            ui.set_site_info_status_note(SharedString::from(if queued > 0 {
                format!("Queued {} download{}", queued, if queued == 1 { "" } else { "s" })
            } else {
                "No direct HTTP downloads in this view".to_string()
            }));
            ui.set_site_info_needs_reload(false);
        });
    }

    {
        let c = ctx.clone();
        app.on_set_site_info_permission_requested(move |perm_key, decision| {
            let Some(ui) = c.ui() else {
                return;
            };
            let (target_url, is_incognito) = {
                let saved = c.site_info_target.borrow();
                if !saved.1.is_empty() {
                    (saved.1.clone(), saved.2)
                } else if let Some(active) = c.tm.active_tab() {
                    (active.url, active.is_incognito)
                } else {
                    return;
                }
            };
            let origin = BrowserEngineModule::origin_key_from_url(&target_url);
            if !is_http_origin(&origin) {
                return;
            }
            let pk = perm_key.as_str();
            let val = normalize_perm_decision(decision.as_str());
            c.eng.set_origin_permission(is_incognito, &origin, pk, val);
            if !is_incognito {
                let origin_clone = origin.clone();
                let pk_clone = pk.to_string();
                let val_clone = val.to_string();
                c.ss.update(|s| {
                    if val_clone == "allow" || val_clone == "block" {
                        s.site_permissions
                            .entry(origin_clone)
                            .or_default()
                            .insert(pk_clone, val_clone);
                    } else if let Some(map) = s.site_permissions.get_mut(&origin_clone) {
                        map.remove(&pk_clone);
                        if map.is_empty() {
                            s.site_permissions.remove(&origin_clone);
                        }
                    }
                });
            }
            set_site_info_perm_ui(&ui, pk, val);
            ui.set_site_info_status_note(SharedString::from(if is_incognito {
                "Updated for session · Reload to apply"
            } else {
                "Saved · Reload to apply"
            }));
            ui.set_site_info_needs_reload(true);
            c.sync(&ui, false);
        });
    }

    {
        let c = ctx.clone();
        app.on_reset_current_site_permissions_requested(move || {
            let Some(ui) = c.ui() else {
                return;
            };
            let (target_url, is_incognito) = {
                let saved = c.site_info_target.borrow();
                if !saved.1.is_empty() {
                    (saved.1.clone(), saved.2)
                } else if let Some(active) = c.tm.active_tab() {
                    (active.url, active.is_incognito)
                } else {
                    return;
                }
            };
            let origin = BrowserEngineModule::origin_key_from_url(&target_url);
            if !is_http_origin(&origin) {
                return;
            }
            c.eng.reset_origin_permissions(is_incognito, &origin);
            if !is_incognito {
                let origin_clone = origin.clone();
                c.ss.update(|s| {
                    s.site_permissions.remove(&origin_clone);
                });
            }
            sync_site_info_perms_ui(&ui, &HashMap::new());
            ui.set_site_info_status_note(SharedString::from("Permissions reset · Reload to apply"));
            ui.set_site_info_needs_reload(true);
            c.sync(&ui, false);
        });
    }

    {
        let c = ctx.clone();
        app.on_clear_current_site_data_requested(move || {
            let Some(ui) = c.ui() else {
                return;
            };
            let (target_tid, target_url) = {
                let saved = c.site_info_target.borrow();
                if !saved.0.is_empty() && !saved.1.is_empty() {
                    (saved.0.clone(), saved.1.clone())
                } else if let Some(active) = c.tm.active_tab() {
                    (active.id, active.url)
                } else {
                    return;
                }
            };
            let origin = BrowserEngineModule::origin_key_from_url(&target_url);
            if !is_http_origin(&origin) {
                return;
            }
            c.eng.clear_site_data(&target_tid, &origin);
            ui.set_site_info_status_note(SharedString::from(format!(
                "Cleared cookies & data for {}",
                origin_display_host(&origin)
            )));
            ui.set_site_info_needs_reload(true);
        });
    }

    // ========================================================================
    // Advanced Site Data Manager (`aurora://site-data`)
    // ========================================================================
    {
        let c = ctx.clone();
        app.on_site_data_search_edited(move |q| {
            let Some(ui) = c.ui() else { return; };
            ui.set_site_data_search_query(q);
            c.sync_site_data(&ui);
        });
    }
    {
        let c = ctx.clone();
        app.on_site_data_filter_changed(move |f| {
            let Some(ui) = c.ui() else { return; };
            ui.set_site_data_filter(f);
            c.sync_site_data(&ui);
        });
    }
    {
        let c = ctx.clone();
        app.on_site_data_sort_changed(move |s| {
            let Some(ui) = c.ui() else { return; };
            ui.set_site_data_sort(s);
            c.sync_site_data(&ui);
        });
    }
    {
        let c = ctx.clone();
        app.on_site_data_toggle_select(move |host| {
            let Some(ui) = c.ui() else { return; };
            if let Some(norm) = normalize_site_host(host.as_str()) {
                let mut st = c.site_data_state.borrow_mut();
                if !st.selected.remove(&norm) {
                    st.selected.insert(norm);
                }
            }
            c.sync_site_data(&ui);
        });
    }
    {
        let c = ctx.clone();
        app.on_site_data_select_all_requested(move || {
            let Some(ui) = c.ui() else { return; };
            let items = ui.get_site_data_items();
            {
                let mut st = c.site_data_state.borrow_mut();
                for i in 0..items.row_count() {
                    if let Some(row) = items.row_data(i) {
                        st.selected.insert(row.host.to_string());
                    }
                }
            }
            c.sync_site_data(&ui);
        });
    }
    {
        let c = ctx.clone();
        app.on_site_data_clear_selection_requested(move || {
            let Some(ui) = c.ui() else { return; };
            c.site_data_state.borrow_mut().selected.clear();
            c.sync_site_data(&ui);
        });
    }
    {
        let c = ctx.clone();
        app.on_site_data_toggle_expand(move |host| {
            let Some(ui) = c.ui() else { return; };
            if let Some(norm) = normalize_site_host(host.as_str()) {
                let mut st = c.site_data_state.borrow_mut();
                if !st.expanded.remove(&norm) {
                    st.expanded.insert(norm);
                }
            }
            c.sync_site_data(&ui);
        });
    }
    {
        let c = ctx.clone();
        app.on_site_data_toggle_opt(move |key| {
            let Some(ui) = c.ui() else { return; };
            {
                let mut st = c.site_data_state.borrow_mut();
                match key.as_str() {
                    "cookies" => st.opt_cookies = !st.opt_cookies,
                    "storage" => st.opt_storage = !st.opt_storage,
                    "history" => st.opt_history = !st.opt_history,
                    "permissions" => st.opt_permissions = !st.opt_permissions,
                    "downloads" => st.opt_downloads = !st.opt_downloads,
                    "passwords" => st.opt_passwords = !st.opt_passwords,
                    "bookmarks" => st.opt_bookmarks = !st.opt_bookmarks,
                    _ => {}
                }
            }
            c.sync_site_data(&ui);
        });
    }
    {
        let c = ctx.clone();
        app.on_site_data_delete_site_requested(move |host| {
            let Some(ui) = c.ui() else { return; };
            let target = host.to_string();
            // One-click remove clears cookies, storage, history, permissions & app rules; preserves passwords & bookmarks.
            let msg = c.delete_site_data_for_hosts(
                &[target.clone()],
                true,
                true,
                true,
                true,
                true,
                false,
                false,
                false,
            );
            if let Some(norm) = normalize_site_host(&target) {
                let mut st = c.site_data_state.borrow_mut();
                st.selected.remove(&norm);
                st.expanded.remove(&norm);
            }
            ui.set_site_data_status_banner(SharedString::from(msg));
            c.sync(&ui, false);
        });
    }
    {
        let c = ctx.clone();
        app.on_site_data_delete_category_requested(move |host, category| {
            let Some(ui) = c.ui() else { return; };
            let target = vec![host.to_string()];
            let msg = match category.as_str() {
                "cookies" => c.delete_site_data_for_hosts(&target, true, false, false, false, false, false, false, false),
                "storage" => c.delete_site_data_for_hosts(&target, false, true, false, false, false, false, false, false),
                "history" => c.delete_site_data_for_hosts(&target, false, false, true, false, false, false, false, false),
                "permissions" => c.delete_site_data_for_hosts(&target, false, false, false, true, false, false, false, false),
                "protocols" => c.delete_site_data_for_hosts(&target, false, false, false, false, true, false, false, false),
                "downloads" => c.delete_site_data_for_hosts(&target, false, false, false, false, false, true, false, false),
                "passwords" => c.delete_site_data_for_hosts(&target, false, false, false, false, false, false, true, false),
                "bookmarks" => c.delete_site_data_for_hosts(&target, false, false, false, false, false, false, false, true),
                _ => return,
            };
            ui.set_site_data_status_banner(SharedString::from(msg));
            c.sync(&ui, false);
        });
    }
    {
        let c = ctx.clone();
        app.on_site_data_delete_selected_requested(move || {
            let Some(ui) = c.ui() else { return; };
            let (hosts, opts) = {
                let st = c.site_data_state.borrow();
                (
                    st.selected.iter().cloned().collect::<Vec<_>>(),
                    (
                        st.opt_cookies,
                        st.opt_storage,
                        st.opt_history,
                        st.opt_permissions,
                        st.opt_downloads,
                        st.opt_passwords,
                        st.opt_bookmarks,
                    ),
                )
            };
            if hosts.is_empty() {
                return;
            }
            let msg = c.delete_site_data_for_hosts(
                &hosts, opts.0, opts.1, opts.2, opts.3, opts.3, opts.4, opts.5, opts.6,
            );
            c.site_data_state.borrow_mut().selected.clear();
            ui.set_site_data_status_banner(SharedString::from(msg));
            c.sync(&ui, false);
        });
    }
    {
        let c = ctx.clone();
        app.on_site_data_clear_custom_domain_requested(move |raw_domain| {
            let Some(ui) = c.ui() else { return; };
            let Some(host) = normalize_site_host(raw_domain.as_str()) else {
                ui.set_site_data_status_banner(SharedString::from(
                    "Invalid domain. Enter a host like example.com without wildcards.",
                ));
                return;
            };
            let msg = c.delete_site_data_for_hosts(
                &[host],
                true,
                true,
                false,
                false,
                false,
                false,
                false,
                false,
            );
            ui.set_site_data_status_banner(SharedString::from(msg));
            c.sync(&ui, false);
        });
    }
    {
        let c = ctx.clone();
        app.on_open_site_data_manager_for_host(move |raw_host| {
            let Some(ui) = c.ui() else { return; };
            let norm = normalize_site_host(raw_host.as_str()).unwrap_or_default();
            ui.set_site_data_search_query(SharedString::from(norm.as_str()));
            ui.set_site_data_filter(SharedString::from("all"));
            ui.set_site_data_status_banner(SharedString::from(""));
            if !norm.is_empty() {
                c.site_data_state.borrow_mut().expanded.insert(norm);
            }
            if let Some(active) = c.tm.active_tab() {
                c.nav_and_sync(&ui, &active.id, "aurora://site-data", false);
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_respond_external_protocol_requested(move |prompt_id, allow, remember| {
            let pid = prompt_id.as_str().trim().parse::<u64>().unwrap_or(0);
            let owner_hwnd = if let Some(ui) = c.ui() {
                if ui.get_active_panel() == "external-protocol" {
                    ui.set_ext_proto_prompt_id(SharedString::from(""));
                    ui.set_active_panel(SharedString::from(""));
                    ui.invoke_panel_changed(SharedString::from(""));
                }
                resolve_win32_hwnd(ui.window()).unwrap_or(0)
            } else {
                0
            };
            if pid != 0 {
                if let Some((tab_id, launch_url, new_allowlist_entry)) =
                    c.eng.resolve_external_prompt(pid, allow, remember)
                {
                    if let Some(entry) = new_allowlist_entry {
                        c.ss.update(|s| {
                            if !s.external_protocol_allowlist.iter().any(|x| x == &entry) {
                                s.external_protocol_allowlist.push(entry);
                            }
                        });
                        if let Some(ui) = c.ui() {
                            c.sync(&ui, false);
                        }
                    }
                    if let Some(uri) = launch_url {
                        if let Err(err) = open_external_protocol_uri(owner_hwnd, &uri) {
                            tracing::warn!(error = %err, "Failed to launch external protocol URI");
                        }
                    }
                    if tab_id != "popup" {
                        c.eng.focus_tab_browser(&tab_id);
                    }
                }
            }
        });
    }

    {
        let c = ctx.clone();
        app.on_reset_external_protocols_requested(move || {
            c.ss.clear_external_protocols();
            c.eng.set_external_protocol_allowlist(Vec::new());
            if let Some(ui) = c.ui() {
                ui.set_settings_status_banner(SharedString::from(
                    "Reset all remembered external application permissions.",
                ));
                c.sync(&ui, false);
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
        let last_popup = Rc::new(RefCell::new((String::new(), 0i32, 0i32, 0i32, 0i32, 0i32)));
        let last_status_cutout = Rc::new(RefCell::new((0i32, 0i32, 0i32, 0i32, 0i32)));
        let last_tooltip_cutout = Rc::new(RefCell::new((0i32, 0i32, 0i32, 0i32, 0i32)));
        let last_ext_popup = Rc::new(RefCell::new((false, 0i32, 0i32, 0i32, 0i32)));
        let last_child_focused = Cell::new(false);
        let last_lbtn_down = Cell::new(false);
        let last_mbtn_down = Cell::new(false);
        let last_esc_down = Cell::new(false);
        let page_menu_opened_at: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));
        let last_page_menu_tab = Rc::new(RefCell::new(String::new()));
        let last_page_menu_url = Rc::new(RefCell::new(String::new()));
        let last_dl_epoch = Cell::new(c.ds.change_epoch());
        let zoom_poll_tick = Cell::new(0u8);
        let popup_shadow = popup_shadow.clone();
        let status_shadow = status_shadow.clone();
        let tooltip_shadow = tooltip_shadow.clone();
        let allow_close = allow_window_close.clone();
        let tray_rx = tray_rx.clone();
        let last_force_dark_mode = last_force_dark_mode.clone();
        let last_any_shadow = Cell::new(false);

        sync_timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(40),
            move || {
                if allow_close.get() {
                    destroy_overlay_shadows(&popup_shadow, &status_shadow, &tooltip_shadow);
                    return;
                }
                let Some(ui) = c.ui() else {
                    destroy_overlay_shadows(&popup_shadow, &status_shadow, &tooltip_shadow);
                    return;
                };
                if let Some(ref rx) = *tray_rx.borrow() {
                    while let Ok(cmd) = rx.try_recv() {
                        match cmd {
                            TrayCommand::ShowWindow => {
                                let _ = ui.show();
                                ui.window().with_winit_window(|w| {
                                    w.set_minimized(false);
                                    w.focus_window();
                                });
                                sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                            }
                            TrayCommand::NewTab => {
                                let _ = ui.show();
                                ui.window().with_winit_window(|w| {
                                    w.set_minimized(false);
                                    w.focus_window();
                                });
                                ui.invoke_new_tab_requested();
                            }
                            TrayCommand::TaskManager => {
                                let _ = ui.show();
                                ui.window().with_winit_window(|w| {
                                    w.set_minimized(false);
                                    w.focus_window();
                                });
                                ui.invoke_open_task_manager_requested();
                            }
                            TrayCommand::ExitApp => {
                                c.persist_session();
                                allow_close.set(true);
                                clear_overlays_and_destroy_shadows(
                                    &ui,
                                    &popup_shadow,
                                    &status_shadow,
                                    &tooltip_shadow,
                                );
                                let _ = ui.hide();
                                let _ = slint::quit_event_loop();
                                return;
                            }
                        }
                    }
                }
                let lbtn_down = is_vk_down(VK_LEFT_BTN);
                let mbtn_down = is_vk_down(VK_MID_BTN);
                let esc_down = is_vk_down(VK_ESC_KEY);
                let lbtn_pressed = lbtn_down && !last_lbtn_down.get();
                let mbtn_pressed = mbtn_down && !last_mbtn_down.get();
                let esc_pressed = esc_down && !last_esc_down.get();
                last_lbtn_down.set(lbtn_down);
                last_mbtn_down.set(mbtn_down);
                last_esc_down.set(esc_down);

                let active_panel_now = ui.get_active_panel();
                let is_cursor_inside_popup = |ui_ref: &AppWindow| -> bool {
                    let Some(hwnd) = resolve_win32_hwnd(ui_ref.window()) else {
                        return false;
                    };
                    let Some((cx, cy)) = cursor_client_pos(hwnd) else {
                        return false;
                    };
                    match compute_popup_cutout(ui_ref) {
                        Some((px, py, pw, ph, _)) => {
                            cx >= px - 6
                                && cx <= px + pw + 6
                                && cy >= py - 6
                                && cy <= py + ph + 6
                        }
                        None => false,
                    }
                };
                if is_dismissible_context_panel(active_panel_now.as_str()) {
                    let opened_grace_ok = if active_panel_now == "page-menu" {
                        page_menu_opened_at
                            .get()
                            .map(|t| t.elapsed() >= Duration::from_millis(120))
                            .unwrap_or(true)
                    } else {
                        true
                    };
                    let mut should_dismiss = esc_pressed;
                    if !should_dismiss && active_panel_now == "page-menu" {
                        if let Some(active_tab_now) = c.tm.active_tab() {
                            let saved_tid = last_page_menu_tab.borrow();
                            let saved_url = last_page_menu_url.borrow();
                            let saved_base = saved_url.split('#').next().unwrap_or("");
                            let cur_base = active_tab_now.url.split('#').next().unwrap_or("");
                            if !saved_tid.is_empty()
                                && saved_tid.as_str() != "__split_pane__"
                                && (saved_tid.as_str() != active_tab_now.id.as_str()
                                    || (!saved_base.is_empty() && saved_base != cur_base))
                            {
                                should_dismiss = true;
                            }
                        }
                    }
                    // Safari-style Save Password card stays visible across post-login redirects and page clicks;
                    // only Escape, explicit buttons (Save/Update/Not Now/Never/Close), or opening another panel dismisses it.
                    if !should_dismiss
                        && active_panel_now != "save-login"
                        && opened_grace_ok
                        && (lbtn_pressed || mbtn_pressed)
                    {
                        if let Some(hwnd) = resolve_win32_hwnd(ui.window()) {
                            let scale = ui.window().scale_factor().max(1.0);
                            let chrome_bottom_px = if ui.get_is_fullscreen() {
                                0
                            } else {
                                ((if active_panel_now == "tab-menu"
                                    || active_panel_now == "tab-group-menu"
                                    || active_panel_now == "tab-groups"
                                    || active_panel_now == "tab-manager"
                                {
                                    38.0
                                } else {
                                    76.0
                                }) * scale)
                                    .round() as i32
                            };
                            if let Some((cx, cy)) = cursor_client_pos(hwnd) {
                                let in_chrome_bar = is_toolbar_anchored_panel(active_panel_now.as_str())
                                    && cy < chrome_bottom_px;
                                if !in_chrome_bar {
                                    // If layout hasn't populated popup bounds yet, let Slint's scrim
                                    // handle outside clicks rather than killing a freshly opened menu.
                                    if let Some((px, py, pw, ph, _)) = compute_popup_cutout(&ui) {
                                        let inside = cx >= px - 6
                                            && cx <= px + pw + 6
                                            && cy >= py - 6
                                            && cy <= py + ph + 6;
                                        if !inside {
                                            should_dismiss = true;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if should_dismiss {
                        popup_shadow.borrow_mut().hide();
                        ui.set_active_panel(SharedString::from(""));
                        ui.invoke_panel_changed(SharedString::from(""));
                        page_menu_opened_at.set(None);
                        sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                        ui.window().request_redraw();
                    }
                } else {
                    page_menu_opened_at.set(None);
                }

                let cef_got_focus = c.eng.take_cef_got_focus();
                let child_focused = c.eng.is_child_hwnd_focused();
                let grace_active = c.eng.is_parent_focus_grace_active();
                if !grace_active
                    && ui.get_active_panel() != "ext-popup"
                    && ui.get_active_panel() != "save-login"
                    && (cef_got_focus || (child_focused && !last_child_focused.get()))
                {
                    let cur_panel = ui.get_active_panel();
                    let keep_menu_for_hover =
                        is_dismissible_context_panel(cur_panel.as_str())
                            && is_cursor_inside_popup(&ui);
                    if !keep_menu_for_hover {
                        ui.invoke_clear_text_focus();
                        if cur_panel != "save-login"
                            && is_dismissible_context_panel(cur_panel.as_str())
                        {
                            popup_shadow.borrow_mut().hide();
                            ui.set_active_panel(SharedString::from(""));
                            ui.invoke_panel_changed(SharedString::from(""));
                            page_menu_opened_at.set(None);
                            sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                            ui.window().request_redraw();
                        }
                    }
                }
                last_child_focused.set(child_focused);

                let ui_holds_focus = ui.get_url_bar_focused()
                    || ui.get_find_bar_open()
                    || (!ui.get_active_panel().is_empty() && ui.get_active_panel() != "ext-popup");
                c.eng.set_ui_holds_focus(ui_holds_focus);

                let in_dom_fs = c.dom_fs_tab_id.borrow().is_some();
                c.eng.set_intercept_escape_shortcut(
                    !ui.get_active_panel().is_empty()
                        || ui.get_find_bar_open()
                        || (ui.get_is_fullscreen() && !in_dom_fs),
                );

                for shortcut in c.eng.drain_shortcut_events() {
                    match shortcut.as_str() {
                        "focus-address" => {
                            c.eng.set_ui_holds_focus(true);
                            c.eng.focus_parent_window();
                            ui.invoke_focus_address_bar();
                        }
                        "find" => {
                            c.eng.set_ui_holds_focus(true);
                            c.eng.focus_parent_window();
                            ui.invoke_open_find_bar_requested();
                        }
                        "tab-manager" => {
                            c.eng.set_ui_holds_focus(true);
                            c.eng.focus_parent_window();
                            let next = if ui.get_active_panel() == "tab-manager" {
                                ""
                            } else {
                                "tab-manager"
                            };
                            ui.set_active_panel(SharedString::from(next));
                            ui.invoke_panel_changed(SharedString::from(next));
                        }
                        "new-tab" => ui.invoke_new_tab_requested(),
                        "close-tab" => ui.invoke_close_active_tab_requested(),
                        "reopen-closed" => ui.invoke_reopen_closed_tab_requested(),
                        "cycle-tab" => ui.invoke_cycle_next_tab_requested(),
                        "bookmarks" => {
                            ui.invoke_navigate_requested(SharedString::from("aurora://bookmarks"))
                        }
                        "autofill-login" => {
                            if let Some(active) = c.tm.active_tab() {
                                let creds = c.ps.matches_for_autofill(&active.url);
                                if !c.ps.is_locked() && creds.len() == 1 {
                                    if c.eng.autofill_tab_credentials(&active.id, &active.url, &creds) {
                                        c.ps.mark_used(&creds[0].id);
                                        continue;
                                    }
                                }
                            }
                            c.eng.set_ui_holds_focus(true);
                            c.eng.focus_parent_window();
                            ui.set_pm_status_banner(SharedString::from(""));
                            ui.set_active_panel(SharedString::from("passwords"));
                            ui.invoke_panel_changed(SharedString::from("passwords"));
                        }
                        "extensions" => {
                            ui.invoke_navigate_requested(SharedString::from("aurora://extensions"))
                        }
                        "history" => {
                            ui.invoke_navigate_requested(SharedString::from("aurora://history"))
                        }
                        "downloads" => {
                            ui.invoke_navigate_requested(SharedString::from("aurora://downloads"))
                        }
                        "settings" => {
                            ui.invoke_navigate_requested(SharedString::from("aurora://settings"))
                        }
                        "incognito-tab" => ui.invoke_new_incognito_tab_requested(),
                        "incognito-window" => ui.invoke_new_incognito_window_requested(),
                        "new-window" => ui.invoke_new_window_requested(),
                        "toggle-bookmarks-bar" => ui.invoke_toggle_bookmarks_bar_requested(),
                        "toggle-vertical-tabs" => ui.invoke_toggle_vertical_tabs_requested(),
                        "command-palette" => ui.invoke_open_command_palette_requested(),
                        "task-manager" => ui.invoke_open_task_manager_requested(),
                        "translate-page" => ui.invoke_translate_page_requested(),
                        "share-qr" => ui.invoke_open_qr_share_requested(),
                        "reload" => ui.invoke_reload_requested(),
                        "back" => ui.invoke_go_back_requested(),
                        "forward" => ui.invoke_go_forward_requested(),
                        "zoom-in" => ui.invoke_zoom_in_requested(),
                        "zoom-out" => ui.invoke_zoom_out_requested(),
                        "zoom-reset" => ui.invoke_zoom_reset_requested(),
                        "fullscreen" => ui.invoke_toggle_fullscreen_requested(),
                        "devtools" => ui.invoke_open_devtools_requested(),
                        "print" => ui.invoke_print_page_requested(),
                        "view-source" => ui.invoke_view_source_requested(),
                        "escape" => {
                            if !ui.get_active_panel().is_empty() {
                                if ui.get_active_panel() == "cert-warning" {
                                    let pid = ui.get_ssl_warning_prompt_id();
                                    ui.invoke_cancel_cert_error_requested(pid);
                                } else if ui.get_active_panel() == "js-dialog" {
                                    let pid = ui.get_js_dialog_id();
                                    let suppress = ui.get_js_dialog_suppress_checked();
                                    ui.invoke_cancel_js_dialog_requested(pid, suppress);
                                } else if ui.get_active_panel() == "site-permission" {
                                    let pid = ui.get_perm_prompt_id();
                                    ui.invoke_respond_site_permission_requested(
                                        pid,
                                        SharedString::from("dismiss"),
                                        false,
                                    );
                                } else if ui.get_active_panel() == "external-protocol" {
                                    let pid = ui.get_ext_proto_prompt_id();
                                    ui.invoke_respond_external_protocol_requested(pid, false, false);
                                } else {
                                    ui.set_active_panel(SharedString::from(""));
                                    ui.invoke_panel_changed(SharedString::from(""));
                                }
                                if let Some(active) = c.tm.active_tab() {
                                    if !active.url.starts_with("aurora://") {
                                        c.eng.focus_tab_browser(&active.id);
                                    }
                                }
                            } else if ui.get_find_bar_open() {
                                ui.invoke_close_find_bar_requested();
                                if let Some(active) = c.tm.active_tab() {
                                    if !active.url.starts_with("aurora://") {
                                        c.eng.focus_tab_browser(&active.id);
                                    }
                                }
                            } else if ui.get_is_fullscreen() {
                                ui.invoke_toggle_fullscreen_requested();
                            }
                        }
                        _ => {}
                    }
                }

                let (updates, popups) = c.eng.drain_tab_updates();
                let ctx_menus = c.eng.drain_context_menu_events();
                let fs_events = c.eng.drain_fullscreen_events();
                let cancelled_js_dialogs = c.eng.drain_cancelled_js_dialogs();
                let cancelled_perm_prompts = c.eng.drain_cancelled_permission_prompts();
                let cancelled_ext_prompts = c.eng.drain_cancelled_external_prompts();
                let ext_launches = c.eng.drain_external_launches();
                let find_results = c.eng.drain_find_results();
                let dl_events = c.eng.drain_download_events();
                let mut ui_dirty = false;

                if !ext_launches.is_empty() {
                    let owner_hwnd = resolve_win32_hwnd(ui.window()).unwrap_or(0);
                    for uri in ext_launches {
                        if let Err(err) = open_external_protocol_uri(owner_hwnd, &uri) {
                            tracing::warn!(error = %err, "Failed to auto-launch external protocol URI");
                        }
                    }
                }

                if ui.get_active_panel() == "js-dialog" {
                    let cur_js_id = ui
                        .get_js_dialog_id()
                        .as_str()
                        .trim()
                        .parse::<u64>()
                        .unwrap_or(0);
                    if cur_js_id != 0 && cancelled_js_dialogs.contains(&cur_js_id) {
                        ui.set_js_dialog_id(SharedString::from(""));
                        ui.set_js_dialog_suppress_checked(false);
                        ui.set_active_panel(SharedString::from(""));
                        ui.invoke_panel_changed(SharedString::from(""));
                        ui_dirty = true;
                    }
                }

                if ui.get_active_panel() == "site-permission" {
                    let cur_perm_id = ui
                        .get_perm_prompt_id()
                        .as_str()
                        .trim()
                        .parse::<u64>()
                        .unwrap_or(0);
                    if cur_perm_id != 0 && cancelled_perm_prompts.contains(&cur_perm_id) {
                        ui.set_perm_prompt_id(SharedString::from(""));
                        ui.set_active_panel(SharedString::from(""));
                        ui.invoke_panel_changed(SharedString::from(""));
                        ui_dirty = true;
                    }
                }

                if ui.get_active_panel() == "external-protocol" {
                    let cur_ext_id = ui
                        .get_ext_proto_prompt_id()
                        .as_str()
                        .trim()
                        .parse::<u64>()
                        .unwrap_or(0);
                    if cur_ext_id != 0 && cancelled_ext_prompts.contains(&cur_ext_id) {
                        ui.set_ext_proto_prompt_id(SharedString::from(""));
                        ui.set_active_panel(SharedString::from(""));
                        ui.invoke_panel_changed(SharedString::from(""));
                        ui_dirty = true;
                    }
                }

                if ui.get_active_panel() != "cert-warning"
                    && ui.get_active_panel() != "js-dialog"
                    && ui.get_active_panel() != "site-permission"
                    && ui.get_active_panel() != "external-protocol"
                {
                    if let Some(prompt) = c.eng.pop_next_cert_prompt() {
                        ui.set_ssl_warning_prompt_id(SharedString::from(prompt.id.to_string()));
                        ui.set_ssl_warning_host(SharedString::from(prompt.host));
                        ui.set_ssl_warning_url(SharedString::from(prompt.url));
                        ui.set_ssl_warning_error(SharedString::from(prompt.error_label));
                        c.eng.set_ui_holds_focus(true);
                        c.eng.focus_parent_window();
                        ui.set_active_panel(SharedString::from("cert-warning"));
                        ui.invoke_panel_changed(SharedString::from("cert-warning"));
                        ui_dirty = true;
                    } else if let Some(dlg) = c.eng.pop_next_js_dialog() {
                        if dlg.tab_id != "popup"
                            && dlg.tab_id != "__split_pane__"
                            && dlg.tab_id != "__ext_popup__"
                            && dlg.tab_id != "__ext_side_panel__"
                            && dlg.tab_id != "__ext_bg__"
                            && c.tm.active_tab().map(|t| t.id != dlg.tab_id).unwrap_or(false)
                        {
                            c.tm.set_active(&dlg.tab_id);
                        }
                        ui.set_js_dialog_id(SharedString::from(dlg.id.to_string()));
                        ui.set_js_dialog_kind(SharedString::from(dlg.kind));
                        ui.set_js_dialog_title(SharedString::from(dlg.title));
                        ui.set_js_dialog_origin(SharedString::from(dlg.origin));
                        ui.set_js_dialog_message(SharedString::from(dlg.message));
                        ui.set_js_dialog_input(SharedString::from(dlg.default_text));
                        ui.set_js_dialog_can_suppress(dlg.can_suppress);
                        ui.set_js_dialog_suppress_checked(false);
                        c.eng.set_ui_holds_focus(true);
                        c.eng.focus_parent_window();
                        ui.set_active_panel(SharedString::from("js-dialog"));
                        ui.invoke_panel_changed(SharedString::from("js-dialog"));
                        ui_dirty = true;
                    } else if let Some(perm) = c.eng.pop_next_permission_prompt() {
                        if perm.tab_id != "popup"
                            && perm.tab_id != "__split_pane__"
                            && perm.tab_id != "__ext_popup__"
                            && perm.tab_id != "__ext_side_panel__"
                            && perm.tab_id != "__ext_bg__"
                            && c.tm.active_tab().map(|t| t.id != perm.tab_id).unwrap_or(false)
                        {
                            c.tm.set_active(&perm.tab_id);
                        }
                        ui.set_perm_prompt_id(SharedString::from(perm.id.to_string()));
                        ui.set_perm_prompt_origin(SharedString::from(perm.origin));
                        ui.set_perm_prompt_summary(SharedString::from(perm.summary));
                        ui.set_perm_prompt_detail(SharedString::from(perm.detail));
                        ui.set_perm_prompt_category(SharedString::from(perm.category));
                        ui.set_perm_prompt_is_incognito(perm.is_incognito);
                        ui.set_perm_prompt_remember(perm.can_remember_default);
                        c.eng.set_ui_holds_focus(true);
                        c.eng.focus_parent_window();
                        ui.set_active_panel(SharedString::from("site-permission"));
                        ui.invoke_panel_changed(SharedString::from("site-permission"));
                        ui_dirty = true;
                    } else if let Some(ext_prompt) = c.eng.pop_next_external_prompt() {
                        if ext_prompt.tab_id != "popup"
                            && ext_prompt.tab_id != "__split_pane__"
                            && ext_prompt.tab_id != "__ext_popup__"
                            && ext_prompt.tab_id != "__ext_side_panel__"
                            && ext_prompt.tab_id != "__ext_bg__"
                            && c.tm.active_tab().map(|t| t.id != ext_prompt.tab_id).unwrap_or(false)
                        {
                            c.tm.set_active(&ext_prompt.tab_id);
                        }
                        ui.set_ext_proto_prompt_id(SharedString::from(ext_prompt.id.to_string()));
                        ui.set_ext_proto_scheme(SharedString::from(ext_prompt.scheme));
                        ui.set_ext_proto_app_label(SharedString::from(ext_prompt.app_label));
                        ui.set_ext_proto_origin(SharedString::from(ext_prompt.origin));
                        ui.set_ext_proto_url(SharedString::from(ext_prompt.url));
                        ui.set_ext_proto_is_incognito(ext_prompt.is_incognito);
                        ui.set_ext_proto_can_remember(ext_prompt.can_remember);
                        ui.set_ext_proto_remember(false);
                        c.eng.set_ui_holds_focus(true);
                        c.eng.focus_parent_window();
                        ui.set_active_panel(SharedString::from("external-protocol"));
                        ui.invoke_panel_changed(SharedString::from("external-protocol"));
                        ui_dirty = true;
                    }
                }

                for (fs_tid, enter) in fs_events {
                    let is_relevant = (fs_tid == "__split_pane__" && ui.get_split_tabs_enabled())
                        || c.tm.active_tab().map(|t| t.id == fs_tid).unwrap_or(false);
                    if !is_relevant {
                        if enter {
                            c.eng.exit_dom_fullscreen(&fs_tid);
                        }
                        continue;
                    }
                    if enter {
                        let already_win_fs = ui.get_is_fullscreen();
                        if c.dom_fs_tab_id.borrow().is_none() {
                            c.was_win_fs_before_dom.set(already_win_fs);
                        }
                        *c.dom_fs_tab_id.borrow_mut() = Some(fs_tid.clone());
                        if !already_win_fs {
                            ui.window().with_winit_window(|w| {
                                w.set_fullscreen(Some(
                                    slint::winit_030::winit::window::Fullscreen::Borderless(
                                        w.current_monitor(),
                                    ),
                                ));
                            });
                            ui.set_is_fullscreen(true);
                        }
                        if !ui.get_active_panel().is_empty() {
                            if ui.get_active_panel() == "cert-warning" {
                                let pid = ui.get_ssl_warning_prompt_id();
                                ui.invoke_cancel_cert_error_requested(pid);
                            } else if ui.get_active_panel() == "js-dialog" {
                                let pid = ui.get_js_dialog_id();
                                let suppress = ui.get_js_dialog_suppress_checked();
                                ui.invoke_cancel_js_dialog_requested(pid, suppress);
                            } else if ui.get_active_panel() == "site-permission" {
                                let pid = ui.get_perm_prompt_id();
                                ui.invoke_respond_site_permission_requested(
                                    pid,
                                    SharedString::from("dismiss"),
                                    false,
                                );
                            } else if ui.get_active_panel() == "external-protocol" {
                                let pid = ui.get_ext_proto_prompt_id();
                                ui.invoke_respond_external_protocol_requested(pid, false, false);
                            } else {
                                ui.set_active_panel(SharedString::from(""));
                                ui.invoke_panel_changed(SharedString::from(""));
                            }
                        }
                        ui.invoke_clear_text_focus();
                        c.eng.set_ui_holds_focus(false);
                        c.eng.focus_tab_browser(&fs_tid);
                        ui_dirty = true;
                    } else if c.dom_fs_tab_id.borrow().as_deref() == Some(fs_tid.as_str()) {
                        *c.dom_fs_tab_id.borrow_mut() = None;
                        let was_win_fs = c.was_win_fs_before_dom.replace(false);
                        if !was_win_fs && ui.get_is_fullscreen() {
                            ui.window().with_winit_window(|w| {
                                w.set_fullscreen(None);
                            });
                            ui.set_is_fullscreen(false);
                        }
                        ui_dirty = true;
                    }
                }

                if let Some(fs_tid) = c.dom_fs_tab_id.borrow().clone() {
                    let still_active = (fs_tid == "__split_pane__" && ui.get_split_tabs_enabled())
                        || c.tm.active_tab().map(|t| t.id == fs_tid).unwrap_or(false);
                    if !still_active {
                        c.eng.exit_dom_fullscreen(&fs_tid);
                        *c.dom_fs_tab_id.borrow_mut() = None;
                        let was_win_fs = c.was_win_fs_before_dom.replace(false);
                        if !was_win_fs && ui.get_is_fullscreen() {
                            ui.window().with_winit_window(|w| {
                                w.set_fullscreen(None);
                            });
                            ui.set_is_fullscreen(false);
                        }
                        ui_dirty = true;
                    }
                }

                for snap in dl_events {
                    c.ds.upsert_from_cef(snap);
                }
                let cur_dl_epoch = c.ds.change_epoch();
                if cur_dl_epoch != last_dl_epoch.get() {
                    last_dl_epoch.set(cur_dl_epoch);
                    ui_dirty = true;
                }

                for upd in updates {
                    if upd.tab_id == "__ext_popup__"
                        || upd.tab_id == "__ext_side_panel__"
                        || upd.tab_id == "__ext_bg__"
                    {
                        continue;
                    }
                    if upd.tab_id == "__split_pane__" {
                        if let Some(ref u) = upd.url {
                            let trimmed = u.trim();
                            if !trimmed.is_empty()
                                && !trimmed.starts_with("about:")
                                && !trimmed.starts_with("http://127.0.0.1:")
                                && ui.get_split_url().as_str() != trimmed
                            {
                                ui.set_split_url(SharedString::from(trimmed));
                            }
                        }
                        if let Some(loading) = upd.is_loading {
                            if ui.get_split_is_loading() != loading {
                                ui.set_split_is_loading(loading);
                            }
                        }
                        if ui.get_split_can_go_back() != upd.can_go_back {
                            ui.set_split_can_go_back(upd.can_go_back);
                        }
                        if ui.get_split_can_go_forward() != upd.can_go_forward {
                            ui.set_split_can_go_forward(upd.can_go_forward);
                        }
                        continue;
                    }
                    let prev_tab_url = c.tm.get_tab(&upd.tab_id).map(|t| t.url);
                    let had_explicit_url = upd.url.is_some();
                    let new_url_opt = upd.url.clone().or_else(|| {
                        upd.nav_history
                            .as_ref()
                            .and_then(|(entries, idx)| entries.get(*idx).cloned())
                    });
                    let new_title_opt = upd.title.clone();
                    let new_favicon_opt = upd.favicon_url.clone();
                    if let Some(z) = upd.zoom_percent {
                        if c.tm.set_tab_zoom_percent(&upd.tab_id, z) {
                            ui_dirty = true;
                        }
                    }
                    if let Some(ref fav_u) = new_favicon_opt {
                        if let Some(page_u) = new_url_opt.as_deref().or(prev_tab_url.as_deref()) {
                            modules::favicon_cache::record_page_icon_hint(page_u, fav_u);
                        }
                    }
                    if c.tm.update_tab_metadata(
                        &upd.tab_id,
                        upd.title,
                        upd.url,
                        upd.favicon_url,
                        upd.is_loading,
                        upd.loading_progress,
                        upd.can_go_back,
                        upd.can_go_forward,
                        upd.nav_history,
                    ) {
                        if let Some(ref u) = new_url_opt {
                            let url_changed = prev_tab_url.as_deref() != Some(u.as_str());
                            let has_title_update = new_title_opt.is_some();
                            if (url_changed || (had_explicit_url && has_title_update))
                                && modules::history_store::is_recordable_history_url(u)
                            {
                                let resolved_title = new_title_opt
                                    .or_else(|| c.tm.get_tab(&upd.tab_id).map(|t| t.title))
                                    .unwrap_or_default();
                                c.record_visit_if_allowed(&upd.tab_id, u, &resolved_title);
                            }
                        }
                        ui_dirty = true;
                    }
                }

                // Check vault auto-lock & drain captured login submissions (never in Incognito)
                if c.ps.check_auto_lock() && ui.get_active_panel() == "passwords" {
                    sync_site_passwords_popover(&ui, &c);
                }
                let _ = c.af.check_auto_lock();
                for cap in c.eng.drain_password_captures() {
                    if c.is_incognito_window {
                        continue;
                    }
                    let is_tab_incog = c
                        .tm
                        .get_tab(&cap.tab_id)
                        .map(|t| t.is_incognito)
                        .unwrap_or(false);
                    if is_tab_incog {
                        continue;
                    }
                    if let Some(prompt) =
                        c.ps
                            .evaluate_login_capture(&cap.tab_id, &cap.origin, &cap.username, &cap.password)
                    {
                        ui.set_save_login_origin(SharedString::from(prompt.origin.clone()));
                        ui.set_save_login_username(SharedString::from(prompt.username.clone()));
                        ui.set_save_login_is_update(prompt.is_update);
                        *c.pending_save_login.borrow_mut() = Some(prompt);
                        let cur_panel = ui.get_active_panel();
                        if cur_panel.is_empty() || cur_panel == "omnibox" || cur_panel == "save-login" {
                            ui.set_active_panel(SharedString::from("save-login"));
                            ui.invoke_panel_changed(SharedString::from("save-login"));
                            sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                            ui.window().request_redraw();
                        }
                    }
                }

                for (eid, delta) in modules::browser_engine::drain_dnr_blocked_deltas() {
                    c.eh.increment_blocked_count(&eid, delta);
                }
                for ev in modules::browser_engine::drain_web_request_events() {
                    c.webui.broadcast_web_request_event(
                        &ev.url,
                        &ev.method,
                        &ev.resource_type,
                        &ev.initiator_host,
                        ev.blocked,
                        ev.phase,
                    );
                }

                for (tab_id, has_media, is_playing, is_pip) in c.eng.pop_media_events() {
                    if c.tm.set_tab_media_state(&tab_id, has_media, is_playing, is_pip) {
                        ui_dirty = true;
                    }
                }
                for raw_details in c.eng.pop_site_details() {
                    apply_site_details_raw(&c, &ui, raw_details);
                }
                {
                    let updates: Vec<SiteMediaUpdate> = c
                        .site_media_updates
                        .lock()
                        .map(|mut q| std::mem::take(&mut *q))
                        .unwrap_or_default();
                    if !updates.is_empty() && ui.get_active_panel() == "site-info" {
                        let current_req = c.site_media_request_id.load(Ordering::Relaxed);
                        let mut media_dirty = false;
                        {
                            let mut st = c.site_media_state.borrow_mut();
                            for upd in updates {
                                if upd.request_id != current_req {
                                    continue;
                                }
                                if upd.is_hero {
                                    if let Some(rgba) = upd.image {
                                        if let Some(img) = decoded_rgba_to_slint(rgba) {
                                            ui.set_site_info_preview_image(img);
                                            ui.set_site_info_has_preview(true);
                                        }
                                    }
                                } else if let Some(item) = st.items.get_mut(upd.item_index) {
                                    if let Some(rgba) = upd.image {
                                        item.thumb = decoded_rgba_to_slint(rgba);
                                    }
                                    if upd.content_length.is_some() {
                                        item.size_bytes = upd.content_length;
                                    }
                                    if item.width == 0 && upd.natural_w > 0 {
                                        item.width = upd.natural_w;
                                    }
                                    if item.height == 0 && upd.natural_h > 0 {
                                        item.height = upd.natural_h;
                                    }
                                    if item.format.is_empty() && !upd.format.is_empty() {
                                        item.format = upd.format;
                                    }
                                    media_dirty = true;
                                }
                            }
                            if media_dirty {
                                sync_site_media_ui(&ui, &st);
                            }
                        }
                    }
                }
                for (_ok, msg) in c.eng.pop_export_results() {
                    ui.set_data_transfer_status(SharedString::from(msg));
                }
                let do_sleep_sweep = {
                    let mut last = c.last_sleep_sweep.borrow_mut();
                    if last.elapsed() >= Duration::from_secs(30) {
                        *last = Instant::now();
                        true
                    } else {
                        false
                    }
                };
                if do_sleep_sweep {
                    let cfg = c.ss.get();
                    if cfg.memory_saver_enabled {
                        let timeout_secs = (cfg.memory_saver_timeout_minutes.max(1) as u64) * 60;
                        if sleep_inactive_tabs_now(&c, timeout_secs) > 0 {
                            ui_dirty = true;
                        }
                    }
                }
                {
                    let snap = c.updater.snapshot();
                    let snap_json = updater_snapshot_to_json(&snap);
                    set_updater_snapshot_json(snap_json);
                    let phase_str = match snap.phase {
                        UpdatePhase::Idle => "idle",
                        UpdatePhase::Checking => "checking",
                        UpdatePhase::UpToDate => "up_to_date",
                        UpdatePhase::Available => "available",
                        UpdatePhase::Downloading => "downloading",
                        UpdatePhase::ReadyToInstall => "downloaded",
                        UpdatePhase::Error => "error",
                    };
                    ui.set_update_phase(SharedString::from(phase_str));
                    ui.set_update_latest_version(SharedString::from(snap.latest_version.as_str()));
                    ui.set_update_progress(snap.progress_percent as i32);
                    ui.set_update_status_message(SharedString::from(snap.status_message.as_str()));
                }

                for act in c.webui.drain_actions() {
                    match act {
                        WebUiAction::UiDirty { persist_session } => {
                            if persist_session {
                                c.persist_session();
                            }
                            ui_dirty = true;
                        }
                        WebUiAction::OpenUrl { url, new_tab } => {
                            if ui.get_active_panel() == "ext-popup" {
                                c.eng.close_tab_browser("__ext_popup__");
                                ui.set_active_panel(SharedString::from(""));
                            }
                            if new_tab {
                                ui.invoke_open_url_new_tab_requested(SharedString::from(url));
                            } else {
                                ui.invoke_navigate_requested(SharedString::from(url));
                            }
                            ui_dirty = true;
                        }
                        WebUiAction::ResizeExtPopup {
                            ext_id,
                            width,
                            height,
                        } => {
                            let w = width.clamp(260.0, 800.0);
                            let h = height.clamp(120.0, 600.0);
                            if !ext_id.is_empty() {
                                c.cached_ext_popup_sizes
                                    .borrow_mut()
                                    .insert(ext_id.clone(), (w, h));
                            }
                            if ui.get_active_panel() == "ext-popup"
                                && (ext_id.is_empty()
                                    || ui.get_active_ext_popup_id().as_str() == ext_id)
                            {
                                let cur_w = ui.get_active_ext_popup_width();
                                let cur_h = ui.get_active_ext_popup_height();
                                if (w - cur_w).abs() >= 2.0 || (h - cur_h).abs() >= 2.0 {
                                    ui.set_active_ext_popup_width(w);
                                    ui.set_active_ext_popup_height(h);
                                    sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                                    ui_dirty = true;
                                }
                            }
                        }
                        WebUiAction::CloseExtPopup => {
                            if ui.get_active_panel() == "ext-popup" {
                                c.eng.close_tab_browser("__ext_popup__");
                                ui.set_active_panel(SharedString::from(""));
                                sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                                ui_dirty = true;
                            }
                        }
                        WebUiAction::ExtPermissionsChanged { ext_id, added } => {
                            c.refresh_live_extensions();
                            if added {
                                if let Some(active) = c.tm.active_tab() {
                                    c.eng.apply_extension_now(&active.id, &ext_id, &active.url);
                                }
                            }
                            ui_dirty = true;
                        }
                        WebUiAction::ExtTabsAction { ext_id: _, op, active: _ } => {
                            match op.as_str() {
                                "create" => {
                                    ui.invoke_new_tab_requested();
                                    ui_dirty = true;
                                }
                                "reload" => {
                                    ui.invoke_reload_requested();
                                }
                                "remove" => {
                                    if let Some(t) = c.tm.active_tab() {
                                        ui.invoke_close_tab_requested(SharedString::from(t.id));
                                        ui_dirty = true;
                                    }
                                }
                                _ => {}
                            }
                        }
                        WebUiAction::ExtScripting {
                            ext_id,
                            op,
                            code,
                            files,
                            css,
                            all_frames: _,
                        } => {
                            if let Some(active) = c.tm.active_tab() {
                                match op.as_str() {
                                    "executeScript" => {
                                        for rel in files {
                                            if let Some(p) = c.eh.resolve_extension_asset(&ext_id, &rel) {
                                                if let Ok(src) = std::fs::read_to_string(p) {
                                                    c.eng.execute_extension_js_on_tab(&active.id, &ext_id, &src);
                                                }
                                            }
                                        }
                                        if let Some(js) = code {
                                            c.eng.execute_extension_js_on_tab(&active.id, &ext_id, &js);
                                        }
                                    }
                                    "insertCSS" => {
                                        for rel in files {
                                            if let Some(p) = c.eh.resolve_extension_asset(&ext_id, &rel) {
                                                if let Ok(src) = std::fs::read_to_string(p) {
                                                    c.eng.insert_extension_css_on_tab(&active.id, &ext_id, &src);
                                                }
                                            }
                                        }
                                        if let Some(style) = css {
                                            c.eng.insert_extension_css_on_tab(&active.id, &ext_id, &style);
                                        }
                                    }
                                    "removeCSS" => {
                                        for rel in files {
                                            if let Some(p) = c.eh.resolve_extension_asset(&ext_id, &rel) {
                                                if let Ok(src) = std::fs::read_to_string(p) {
                                                    c.eng.remove_extension_css_on_tab(&active.id, &ext_id, &src);
                                                }
                                            }
                                        }
                                        if let Some(style) = css {
                                            c.eng.remove_extension_css_on_tab(&active.id, &ext_id, &style);
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        WebUiAction::ExtBadgeChanged { ext_id: _ } => {
                            invalidate_extensions_ui_cache();
                            ui_dirty = true;
                        }
                        WebUiAction::OpenExtSidePanel { ext_id, path } => {
                            c.open_ext_side_panel(
                                &ui,
                                &ext_id,
                                if path.is_empty() {
                                    None
                                } else {
                                    Some(path.as_str())
                                },
                            );
                            ui_dirty = true;
                        }
                        WebUiAction::CloseExtSidePanel => {
                            c.close_ext_side_panel(&ui);
                            ui_dirty = true;
                        }
                        WebUiAction::DnrRulesUpdated => {
                            modules::browser_engine::set_compiled_dnr_rules(
                                c.eh.collect_compiled_dnr_rules(),
                            );
                        }
                        WebUiAction::UserScriptsUpdated => {
                            c.refresh_live_extensions();
                        }
                        WebUiAction::ExtCommandTriggered { ext_id, command } => {
                            c.trigger_ext_command(&ui, &ext_id, &command);
                        }
                        WebUiAction::ClearSiteData {
                            hosts,
                            clear_cookies,
                            clear_storage,
                            clear_history,
                            clear_permissions,
                            clear_protocols,
                            clear_downloads,
                            clear_passwords,
                            clear_bookmarks,
                            reply,
                        } => {
                            let msg = c.delete_site_data_for_hosts(
                                &hosts,
                                clear_cookies,
                                clear_storage,
                                clear_history,
                                clear_permissions,
                                clear_protocols,
                                clear_downloads,
                                clear_passwords,
                                clear_bookmarks,
                            );
                            ui.set_site_data_status_banner(SharedString::from(msg.as_str()));
                            send_webui_reply(&reply, msg);
                            ui_dirty = true;
                        }
                        WebUiAction::ClearCacheOnly { hosts, reply } => {
                            let msg = if hosts.is_empty() {
                                c.eng.clear_cache_only();
                                "Cleared HTTP cache and Cache Storage globally (cookies & logins preserved).".to_string()
                            } else {
                                let count = c.eng.clear_site_cache_only(&hosts);
                                format!(
                                    "Cleared cache for {} selected {}.",
                                    count,
                                    if count == 1 { "site" } else { "sites" }
                                )
                            };
                            ui.set_site_data_status_banner(SharedString::from(msg.as_str()));
                            send_webui_reply(&reply, msg);
                            ui_dirty = true;
                        }
                        WebUiAction::ClearCookiesOnly { reply } => {
                            c.eng.clear_browsing_data(true, false);
                            let msg = "Cleared all browser cookies (cache & saved data preserved).".to_string();
                            ui.set_site_data_status_banner(SharedString::from(msg.as_str()));
                            send_webui_reply(&reply, msg);
                            ui_dirty = true;
                        }
                        WebUiAction::SettingsUpdated {
                            dark_mode_changed,
                            privacy_changed,
                            engine_changed,
                            download_changed,
                        } => {
                            let s = c.ss.get();
                            if dark_mode_changed {
                                apply_appearance_to_ui(&ui, &c.eng, &s);
                            }
                            if privacy_changed {
                                c.eng.set_privacy_preferences(
                                    &s.tracking_prevention,
                                    s.do_not_track,
                                    s.block_third_party_cookies,
                                );
                                c.eng.set_extended_privacy_preferences(
                                    s.https_only_mode,
                                    s.block_cookie_banners,
                                    s.webrtc_protection,
                                    s.fingerprint_protection,
                                );
                            }
                            if engine_changed {
                                c.tm.set_default_search_engine(&s.default_search_engine);
                                c.eng.set_spellcheck_preferences(
                                    s.spellcheck_enabled,
                                    &s.spellcheck_language,
                                );
                            }
                            if download_changed {
                                c.refresh_download_prefs();
                            }
                            c.eng.set_page_ux_preferences(
                                s.force_dark_mode,
                                s.password_generator_enabled,
                            );
                            if last_force_dark_mode.get() != s.force_dark_mode {
                                last_force_dark_mode.set(s.force_dark_mode);
                                c.eng.set_force_dark_mode_live_all(s.force_dark_mode);
                            }
                            ui.set_show_bookmarks_bar(s.show_bookmarks_bar);
                            ui.set_vertical_tabs(s.vertical_tabs);
                            sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                            ui_dirty = true;
                        }
                        WebUiAction::FocusTabById { tab_id } => {
                            ui.invoke_select_tab_requested(SharedString::from(tab_id));
                            ui_dirty = true;
                        }
                        WebUiAction::CloseTabById { tab_id } => {
                            if c.tm.close_tab(&tab_id) {
                                c.eng.close_tab_browser(&tab_id);
                                c.persist_session();
                            }
                            ui_dirty = true;
                        }
                        WebUiAction::ResetSitePermissions => {
                            c.ss.clear_site_permissions();
                            c.eng.set_site_permissions(HashMap::new());
                            ui.set_settings_status_banner(SharedString::from(
                                "Reset all saved site permissions for camera, mic, location, notifications & clipboard.",
                            ));
                            ui_dirty = true;
                        }
                        WebUiAction::ResetExternalProtocols => {
                            c.ss.clear_external_protocols();
                            c.eng.set_external_protocol_allowlist(Vec::new());
                            ui.set_settings_status_banner(SharedString::from(
                                "Reset all remembered external application permissions.",
                            ));
                            ui_dirty = true;
                        }
                        WebUiAction::OpenClearBrowsingData => {
                            if ui.get_active_panel() == "ext-popup" {
                                c.eng.close_tab_browser("__ext_popup__");
                            }
                            ui.set_active_panel(SharedString::from("clear-history"));
                            ui.invoke_panel_changed(SharedString::from("clear-history"));
                            sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                            ui_dirty = true;
                        }
                        WebUiAction::ClearBrowsingDataAll => {
                            c.hs.clear_all();
                            c.eng.clear_browsing_data(true, true);
                            ui_dirty = true;
                        }
                        WebUiAction::PickDownloadDir { reply } => {
                            let hwnd = resolve_win32_hwnd(ui.window()).unwrap_or(0);
                            let picked = if let Some(folder) = pick_download_folder(hwnd) {
                                let folder_str = folder.to_string_lossy().to_string();
                                c.ss.update(|s| s.download_dir = folder_str.clone());
                                c.refresh_download_prefs();
                                ui_dirty = true;
                                Some(folder_str)
                            } else {
                                None
                            };
                            send_webui_reply(&reply, picked);
                        }
                        WebUiAction::OpenDownloadsFolder => {
                            let dir = effective_download_dir(&c.ss.get());
                            open_folder_in_explorer(&dir);
                        }
                        WebUiAction::StartManagedDownload { url, connections } => {
                            if start_managed_download_url(&c, &url, Some(connections)) {
                                ui_dirty = true;
                            }
                        }
                        WebUiAction::PauseDownload { id } => {
                            if pause_download_by_id(&c, &id) {
                                ui_dirty = true;
                            }
                        }
                        WebUiAction::ResumeDownload { id } => {
                            if resume_download_by_id(&c, &id) {
                                ui_dirty = true;
                            }
                        }
                        WebUiAction::CancelDownload { id } => {
                            cancel_download_by_id(&c, &id);
                            ui_dirty = true;
                        }
                        WebUiAction::RetryDownload { id } => {
                            retry_download_by_id(&c, &id);
                            ui_dirty = true;
                        }
                        WebUiAction::BoostDownload {
                            id,
                            connections,
                            reply,
                        } => {
                            queue_download_boost(&c, id, connections, reply);
                        }
                        WebUiAction::RemoveDownload { id, delete_file } => {
                            remove_download_by_id(&c, &id, delete_file);
                            ui_dirty = true;
                        }
                        WebUiAction::OpenDownloadFile { id } => {
                            open_download_by_id(&c, &id);
                        }
                        WebUiAction::RevealDownloadFile { id } => {
                            reveal_download_by_id(&c, &id);
                        }
                        WebUiAction::ImportBookmarks => {
                            perform_data_transfer(&c, &ui, "import_bookmarks");
                            ui_dirty = true;
                        }
                        WebUiAction::ExportBookmarksHtml => {
                            perform_data_transfer(&c, &ui, "export_bookmarks_html");
                        }
                        WebUiAction::ExportBookmarksJson => {
                            perform_data_transfer(&c, &ui, "export_bookmarks_json");
                        }
                        WebUiAction::ExportHistoryJson => {
                            perform_data_transfer(&c, &ui, "export_history_json");
                        }
                        WebUiAction::ExportHistoryCsv => {
                            perform_data_transfer(&c, &ui, "export_history_csv");
                        }
                        WebUiAction::ImportHistoryJson => {
                            perform_data_transfer(&c, &ui, "import_history_json");
                            ui_dirty = true;
                        }
                        WebUiAction::ImportPasswordsCsv => {
                            perform_data_transfer(&c, &ui, "import_passwords_csv");
                        }
                        WebUiAction::ExportPasswordsCsv => {
                            perform_data_transfer(&c, &ui, "export_passwords_csv");
                        }
                        WebUiAction::CheckUpdates => {
                            let repo = c.ss.get().update_repo;
                            c.updater.check_for_updates(&repo);
                            set_updater_snapshot_json(updater_snapshot_to_json(&c.updater.snapshot()));
                        }
                        WebUiAction::DownloadUpdate => {
                            c.updater.download_update();
                            set_updater_snapshot_json(updater_snapshot_to_json(&c.updater.snapshot()));
                        }
                        WebUiAction::InstallUpdate => {
                            match c.updater.launch_downloaded_installer() {
                                Ok(true) => {
                                    c.persist_session();
                                    let c_quit = c.clone();
                                    slint::Timer::single_shot(Duration::from_millis(150), move || {
                                        if let Some(ui) = c_quit.ui() {
                                            let _ = ui.hide();
                                        }
                                        let _ = slint::quit_event_loop();
                                    });
                                }
                                Ok(false) => {}
                                Err(err) => {
                                    ui.set_update_status_message(SharedString::from(err));
                                }
                            }
                        }
                        WebUiAction::SaveBrowserShortcut { .. }
                        | WebUiAction::ResetBrowserShortcut { .. } => {
                            ui_dirty = true;
                        }
                        WebUiAction::SleepInactiveTabs => {
                            let count = sleep_inactive_tabs_now(&c, 0);
                            let msg = if count == 0 {
                                "No eligible background tabs to sleep.".to_string()
                            } else {
                                format!("Put {} inactive tab(s) to sleep.", count)
                            };
                            ui.set_data_transfer_status(SharedString::from(msg));
                            ui_dirty = true;
                        }
                        WebUiAction::SavePagePdf => {
                            trigger_page_pdf_export(&c, &ui);
                        }
                        WebUiAction::CaptureScreenshot => {
                            trigger_page_screenshot_export(&c, &ui);
                        }
                        WebUiAction::ToggleReaderMode => {
                            if let Some(tab) = c.tm.active_tab() {
                                if !is_internal_url(&tab.url) {
                                    c.eng.toggle_reader_mode(&tab.id);
                                }
                            }
                        }
                        WebUiAction::AddToReadingList => {
                            if let Some(tab) = c.tm.active_tab() {
                                if c.rl.add_or_update(&tab.url, &tab.title).is_some() {
                                    ui.set_data_transfer_status(SharedString::from(
                                        "Saved to Reading List.",
                                    ));
                                    c.sync_reading_list(&ui);
                                }
                            }
                        }
                        WebUiAction::ToggleReadingListRead { id } => {
                            if c.rl.toggle_read(&id).is_some() {
                                c.sync_reading_list(&ui);
                            }
                        }
                        WebUiAction::RemoveReadingListItem { id } => {
                            if c.rl.remove(&id) {
                                c.sync_reading_list(&ui);
                            }
                        }
                        WebUiAction::FillAddress { id } => {
                            if !c.ss.get().autofill_addresses_enabled {
                                ui.set_data_transfer_status(SharedString::from(
                                    "Address autofill is disabled.",
                                ));
                            } else if let Ok(payload) = c.af.address_fill_payload(&id) {
                                let target = c
                                    .tm
                                    .active_tab()
                                    .filter(|t| !is_internal_url(&t.url))
                                    .or_else(|| {
                                        c.tm.list_tabs()
                                            .into_iter()
                                            .filter(|t| !is_internal_url(&t.url))
                                            .max_by_key(|t| t.last_active_unix)
                                    });
                                if let Some(tab) = target {
                                    c.tm.set_active(&tab.id);
                                    c.eng.fill_address_on_tab(&tab.id, &payload);
                                    ui_dirty = true;
                                } else {
                                    ui.set_data_transfer_status(SharedString::from(
                                        "Open a web page tab to fill this address.",
                                    ));
                                }
                            }
                        }
                        WebUiAction::FillCard { id } => {
                            if !c.ss.get().autofill_cards_enabled {
                                ui.set_data_transfer_status(SharedString::from(
                                    "Payment card autofill is disabled.",
                                ));
                            } else if let Ok(payload) = c.af.card_fill_payload(&id) {
                                let target = c
                                    .tm
                                    .active_tab()
                                    .filter(|t| !is_internal_url(&t.url))
                                    .or_else(|| {
                                        c.tm.list_tabs()
                                            .into_iter()
                                            .filter(|t| !is_internal_url(&t.url))
                                            .max_by_key(|t| t.last_active_unix)
                                    });
                                if let Some(tab) = target {
                                    c.tm.set_active(&tab.id);
                                    c.eng.fill_card_on_tab(&tab.id, &payload);
                                    ui_dirty = true;
                                } else {
                                    ui.set_data_transfer_status(SharedString::from(
                                        "Open a web page tab to fill this payment card.",
                                    ));
                                }
                            }
                        }
                        WebUiAction::PickWallpaperImage { reply } => {
                            let hwnd = resolve_win32_hwnd(ui.window()).unwrap_or(0);
                            let res = if let Some(src_path) =
                                modules::settings_store::pick_wallpaper_image_file(hwnd)
                            {
                                let existing = c.ss.get().recent_wallpapers;
                                match save_recent_wallpaper_from_path(
                                    &src_path,
                                    &c.app_data_dir,
                                    &existing,
                                ) {
                                    Ok((entry, recent)) => {
                                        *c.cached_bg_image.borrow_mut() = (String::new(), None);
                                        let dest_str = entry.path.clone();
                                        c.ss.update(|s| {
                                            s.newtab_bg_image_path = entry.path;
                                            s.newtab_bg_preset = "image".to_string();
                                            s.recent_wallpapers = recent;
                                        });
                                        ui_dirty = true;
                                        Ok(dest_str)
                                    }
                                    Err(err) => {
                                        trace_log(&format!("wallpaper_resize_failed err={}", err));
                                        Err(err)
                                    }
                                }
                            } else {
                                Ok(String::new())
                            };
                            send_webui_reply(&reply, res);
                        }
                        WebUiAction::WallpaperChanged => {
                            *c.cached_bg_image.borrow_mut() = (String::new(), None);
                            ui_dirty = true;
                        }
                    }
                }

                if ui.get_find_bar_open() && !ui.get_find_query().is_empty() {
                    if let Some(target_id) = active_find_target(&ui, &c.tm, &c.eng) {
                        if let Some((count, active_match)) = find_results.get(&target_id) {
                            let label = if *count <= 0 {
                                "No matches".to_string()
                            } else {
                                format!("{} / {}", (*active_match).max(1), count)
                            };
                            ui.set_find_match_label(SharedString::from(label));
                        }
                    }
                }

                if c.fc.take_dirty() {
                    ui_dirty = true;
                }

                for ws_req in c.eng.drain_webstore_install_requests() {
                    if ws_req.starts_with("manage:") {
                        ui.invoke_navigate_requested(SharedString::from("aurora://extensions"));
                        ui_dirty = true;
                    } else if modules::extension_host::parse_chromium_store_target(&ws_req).is_some()
                        && !ui.get_store_installing()
                    {
                        ui.invoke_install_chromium_extension_requested(SharedString::from(ws_req));
                        ui_dirty = true;
                    }
                }

                let ready_boosts: Vec<PendingDownloadBoost> = c
                    .pending_download_boosts
                    .lock()
                    .map(|mut q| q.drain(..).collect())
                    .unwrap_or_default();
                for boost in ready_boosts {
                    if let Some(rec) = c.ds.get(&boost.id) {
                        if let Some(cef_id) = rec.cef_id {
                            let _ = c.eng.cancel_download(cef_id);
                        } else if let Ok(map) = c.direct_download_controls.lock() {
                            if let Some(ctrl) = map.get(&boost.id) {
                                ctrl.canceled.store(true, Ordering::Relaxed);
                            }
                        }
                        if let Some(removed) = c.ds.remove_returning(&boost.id) {
                            cleanup_part_dir(&removed.part_dir);
                        }
                        let settings = c.ss.get();
                        let save_dir = effective_download_dir(&settings);
                        spawn_managed_download(
                            boost.url,
                            save_dir,
                            boost.is_incognito,
                            true,
                            boost.connections,
                            settings.download_smart_parallel,
                            settings.download_max_parallel_files,
                            None,
                            c.ds.clone(),
                            c.direct_download_controls.clone(),
                        );
                        send_webui_reply(
                            &boost.reply,
                            Ok(format!(
                                "Switched to {}x parallel multi-chunk download.",
                                boost.connections
                            )),
                        );
                        ui_dirty = true;
                    } else {
                        send_webui_reply(
                            &boost.reply,
                            Err("Download was already removed.".to_string()),
                        );
                    }
                }

                for (crx_src_url, crx_temp_path) in c.eng.drain_crx_install_paths() {
                    ui.set_store_installing(true);
                    ui.set_ext_status_banner(SharedString::from(
                        "Installing downloaded Chromium extension (.crx)...",
                    ));
                    let eh = c.eh.clone();
                    let queue = c.pending_store_installs.clone();
                    std::thread::spawn(move || {
                        let res = eh.install_from_downloaded_crx(&crx_temp_path, &crx_src_url);
                        let _ = std::fs::remove_file(&crx_temp_path);
                        if let Ok(mut q) = queue.lock() {
                            q.push(res);
                        }
                    });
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
                                c.clear_ext_icon_cache(Some(&ext.id));
                                c.ss.update(|s| {
                                    s.disabled_extensions.retain(|id| id != &ext.id);
                                    if !s.pinned_extensions.iter().any(|p| p == &ext.id) {
                                        s.pinned_extensions.push(ext.id.clone());
                                    }
                                });
                                c.refresh_live_extensions();
                                for tab in c.tm.list_tabs() {
                                    c.eng.apply_extension_now(&tab.id, &ext.id, &tab.url);
                                }
                                ui.set_store_import_input(SharedString::from(""));
                                ui.set_ext_status_banner(SharedString::from(format!(
                                    "Installed \"{}\" (v{}) from {} and pinned to toolbar.",
                                    ext.manifest.name, ext.manifest.version, ext.source_label
                                )));
                                ui.set_toast_extension_id(SharedString::from(ext.id.as_str()));
                                ui.set_toast_extension_name(SharedString::from(ext.manifest.name.as_str()));
                                ui.set_toast_extension_message(SharedString::from(
                                    "Added to Aurora and pinned to the toolbar! Click its icon anytime to open or use it.",
                                ));
                                ui.set_active_panel(SharedString::from("ext-installed"));
                            }
                            Err(err) => {
                                c.eng.notify_webstore_tabs_installed();
                                ui.set_ext_status_banner(SharedString::from(format!(
                                    "Store install failed: {}",
                                    err
                                )));
                                ui.set_active_panel(SharedString::from("extensions"));
                            }
                        }
                    }
                    ui_dirty = true;
                }

                let finished_updates: Vec<modules::extension_host::ExtensionUpdateResult> =
                    c.pending_ext_updates
                        .lock()
                        .map(|mut q| q.drain(..).collect())
                        .unwrap_or_default();
                if !finished_updates.is_empty() {
                    let mut updated_names = Vec::new();
                    for upd in finished_updates {
                        if upd.updated {
                            c.clear_ext_icon_cache(Some(&upd.ext_id));
                            updated_names.push(format!(
                                "{} v{}",
                                upd.name,
                                upd.new_version.unwrap_or_default()
                            ));
                        } else {
                            tracing::debug!(ext = %upd.ext_id, msg = %upd.message, "Extension update skipped");
                        }
                    }
                    if !updated_names.is_empty() {
                        c.refresh_live_extensions();
                        ui.set_ext_status_banner(SharedString::from(format!(
                            "Auto-updated extensions: {}",
                            updated_names.join(", ")
                        )));
                        ui_dirty = true;
                    }
                }

                for popup in popups {
                    let low_pop = popup.url.trim().to_ascii_lowercase();
                    if low_pop.starts_with("chrome://")
                        || low_pop.starts_with("chrome-extension://")
                        || low_pop.starts_with("devtools://")
                    {
                        continue;
                    }
                    let active_snap = c.tm.active_tab();
                    let use_incog = c.is_incognito_window
                        || active_snap
                            .as_ref()
                            .map(|t| t.is_incognito)
                            .unwrap_or(false);
                    let tab = if let Some(ref anchor) = active_snap {
                        c.tm.open_tab_after_with_options(
                            &anchor.id,
                            &popup.url,
                            None,
                            use_incog,
                            !popup.background,
                        )
                    } else if use_incog {
                        c.tm.open_incognito_tab(&popup.url)
                    } else {
                        c.tm.open_tab(&popup.url, None)
                    };
                    c.record_visit_if_allowed(&tab.id, &tab.url, &tab.title);
                    if let Some(hwnd) = resolve_win32_hwnd(ui.window()) {
                        let ((mx, my, mw, mh), _) = compute_viewport_layout_rects(&ui);
                        c.eng.mount_tab_in_hwnd_full(
                            &tab.id,
                            hwnd,
                            &tab.url,
                            mx,
                            my,
                            mw,
                            mh,
                            tab.is_incognito,
                            !popup.background,
                        );
                    }
                    ui_dirty = true;
                }

                if let Some(ev) = ctx_menus.into_iter().last() {
                    let scale = ui.window().scale_factor().max(1.0);
                    let header_logical = chrome_top_inset_logical(&ui);
                    let (px, py) = if ev.tab_id == "__split_pane__" && ui.get_split_tabs_enabled()
                    {
                        let (_, (sx, sy, _, _)) = compute_viewport_layout_rects(&ui);
                        (
                            ev.x as f32 + (sx as f32 / scale),
                            ev.y as f32 + (sy as f32 / scale),
                        )
                    } else {
                        let border_logical = if ui.get_is_maximized() || ui.get_is_fullscreen() {
                            0.0
                        } else {
                            5.0
                        };
                        (ev.x as f32 + border_logical, ev.y as f32 + header_logical)
                    };
                    let is_split_ctx = ev.tab_id == "__split_pane__" && ui.get_split_tabs_enabled();
                    let active_tab = c.tm.active_tab();
                    let active_tab_url = active_tab
                        .as_ref()
                        .map(|t| t.url.clone())
                        .unwrap_or_default();
                    let resolved_url = if !ev.page_url.trim().is_empty() {
                        ev.page_url.clone()
                    } else if is_split_ctx {
                        ui.get_split_url().to_string()
                    } else {
                        active_tab_url.clone()
                    };
                    let suppress_home_menu = (is_home_page_url(&resolved_url)
                        || (!is_split_ctx && is_home_page_url(&active_tab_url)))
                        && !ev.is_editable;
                    if !suppress_home_menu {
                    let ctx_internal = resolved_url.is_empty()
                        || resolved_url.starts_with("aurora://")
                        || resolved_url.starts_with("about:");
                    let (ctx_back, ctx_fwd, ctx_loading) = if is_split_ctx {
                        (
                            ui.get_split_can_go_back(),
                            ui.get_split_can_go_forward(),
                            ui.get_split_is_loading(),
                        )
                    } else {
                        (
                            ui.get_can_go_back(),
                            ui.get_can_go_forward(),
                            ui.get_is_page_loading(),
                        )
                    };
                    let ctx_bm = !ctx_internal && c.bs.is_bookmarked(&resolved_url);
                    *c.ctx_page_target.borrow_mut() = (ev.tab_id.clone(), resolved_url.clone());

                    let link_text_owned = {
                        let t = ev.title_text.trim();
                        if !t.is_empty() {
                            t.to_string()
                        } else if !ev.link_url.trim().is_empty() {
                            ev.selection_text.trim().to_string()
                        } else {
                            String::new()
                        }
                    };
                    let selection_preview_owned = {
                        let collapsed = ev
                            .selection_text
                            .split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" ");
                        if collapsed.chars().count() > 24 {
                            let head: String = collapsed.chars().take(24).collect();
                            format!("{}…", head)
                        } else {
                            collapsed
                        }
                    };
                    let ef = ev.edit_state_flags;
                    // CEF CM_EDITFLAG_* bits from the true `get_edit_state_flags` vtable slot:
                    // 0=UNDO, 1=REDO, 2=CUT, 3=COPY, 4=PASTE, 5=DELETE, 6=SELECT_ALL.
                    let can_copy =
                        (ef & (1 << 3)) != 0 || (!ev.is_editable && !ev.selection_text.is_empty());
                    let can_paste = (ef & (1 << 4)) != 0;

                    let ctx_ext_rows: Vec<ExtContextMenuItemData> = {
                        let q = modules::webui_server::ContextMenuQuery {
                            page_url: &resolved_url,
                            link_url: &ev.link_url,
                            src_url: &ev.src_url,
                            selection_text: &ev.selection_text,
                            is_editable: ev.is_editable,
                            is_image: ev.is_image,
                        };
                        c.webui
                            .matching_context_menu_items(&q)
                            .into_iter()
                            .map(|m| {
                                let icon_opt = load_extension_icon_cached(&m.ext_id, &c.eh, &c.cached_ext_icons);
                                let monogram = m
                                    .ext_name
                                    .chars()
                                    .find(|ch| ch.is_alphanumeric())
                                    .map(|ch| ch.to_uppercase().to_string())
                                    .unwrap_or_else(|| "E".to_string());
                                ExtContextMenuItemData {
                                    ext_id: SharedString::from(m.ext_id),
                                    item_id: SharedString::from(m.item_id),
                                    ext_name: SharedString::from(m.ext_name),
                                    title: SharedString::from(m.title),
                                    item_type: SharedString::from(m.item_type),
                                    checked: m.checked,
                                    enabled: m.enabled,
                                    has_icon: icon_opt.is_some(),
                                    icon: icon_opt.unwrap_or_default(),
                                    monogram: SharedString::from(monogram),
                                }
                            })
                            .collect()
                    };
                    ui.set_ctx_ext_menu_items(ModelRc::new(VecModel::from(ctx_ext_rows)));
                    *c.last_page_menu_event.borrow_mut() = Some(ev.clone());
                    ui.set_ctx_page_x(px);
                    ui.set_ctx_page_y(py);
                    ui.set_ctx_link_url(SharedString::from(ev.link_url));
                    ui.set_ctx_link_text(SharedString::from(link_text_owned));
                    ui.set_ctx_src_url(SharedString::from(ev.src_url));
                    ui.set_ctx_page_url(SharedString::from(resolved_url));
                    ui.set_ctx_selection_text(SharedString::from(ev.selection_text));
                    ui.set_ctx_selection_preview(SharedString::from(selection_preview_owned));
                    ui.set_ctx_page_editable(ev.is_editable);
                    ui.set_ctx_can_undo((ef & (1 << 0)) != 0);
                    ui.set_ctx_can_redo((ef & (1 << 1)) != 0);
                    ui.set_ctx_can_cut((ef & (1 << 2)) != 0);
                    ui.set_ctx_can_copy(can_copy);
                    ui.set_ctx_can_paste(can_paste);
                    ui.set_ctx_can_select_all((ef & (1 << 6)) != 0 || !ev.is_editable);
                    ui.set_ctx_page_is_image(ev.is_image);
                    ui.set_ctx_page_is_split(is_split_ctx);
                    ui.set_ctx_page_is_internal(ctx_internal);
                    ui.set_ctx_page_can_back(ctx_back);
                    ui.set_ctx_page_can_forward(ctx_fwd);
                    ui.set_ctx_page_is_loading(ctx_loading);
                    ui.set_ctx_page_bookmarked(ctx_bm);
                    ui.set_page_menu_more_open(false);
                    page_menu_opened_at.set(Some(Instant::now()));
                    *last_page_menu_tab.borrow_mut() = c.ctx_page_target.borrow().0.clone();
                    *last_page_menu_url.borrow_mut() = if is_split_ctx {
                        ui.get_split_url().to_string()
                    } else {
                        c.tm.active_tab().map(|t| t.url).unwrap_or_default()
                    };
                    last_lbtn_down.set(is_vk_down(VK_LEFT_BTN));
                    last_mbtn_down.set(is_vk_down(VK_MID_BTN));
                    last_esc_down.set(is_vk_down(VK_ESC_KEY));
                    last_child_focused.set(c.eng.is_child_hwnd_focused());
                    c.eng.set_ui_holds_focus(true);
                    c.eng.focus_parent_window();
                    {
                        let eng_pm = c.eng.clone();
                        let weak_pm = c.app_weak.clone();
                        let ds_pm = window_drag_suppress_until.clone();
                        slint::Timer::single_shot(Duration::from_millis(12), move || {
                            let dragging = ds_pm
                                .get()
                                .map(|t| Instant::now() < t)
                                .unwrap_or(false);
                            if dragging || is_vk_down(VK_LEFT_BTN) {
                                return;
                            }
                            if let Some(ui_pm) = weak_pm.upgrade() {
                                if ui_pm.get_active_panel() == "page-menu" {
                                    eng_pm.focus_parent_hwnd_no_attach();
                                }
                            }
                        });
                    }
                    ui.set_active_panel(SharedString::from("page-menu"));
                    ui.invoke_panel_changed(SharedString::from("page-menu"));
                    sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                    ui.window().request_redraw();
                    }
                }

                // Apply asynchronously extracted anchor text for "Copy link text"
                let probed_link_texts = c.eng.drain_ctx_link_texts();
                if !probed_link_texts.is_empty() && ui.get_active_panel() == "page-menu" {
                    let cur_tid = c.ctx_page_target.borrow().0.clone();
                    let cur_link = ui.get_ctx_link_url().to_string();
                    for (tid, url, text) in probed_link_texts {
                        if tid == cur_tid && url == cur_link && !text.trim().is_empty() {
                            ui.set_ctx_link_text(SharedString::from(text));
                        }
                    }
                }

                if let Some(actual_max) = ui.window().with_winit_window(|w| w.is_maximized()) {
                    if ui.get_is_maximized() != actual_max {
                        ui.set_is_maximized(actual_max);
                        sync_window_corner_radius(&ui, None);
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

                let panel_ss = ui.get_active_panel();
                let panel_str = panel_ss.as_str();
                let (px, py, pw, ph, pr) = if panel_str.is_empty() {
                    (0, 0, 0, 0, 0)
                } else {
                    compute_popup_cutout(&ui).unwrap_or((0, 0, 0, 0, 0))
                };
                let popup_changed = {
                    let mut prev = last_popup.borrow_mut();
                    if prev.0.as_str() != panel_str
                        || prev.1 != px
                        || prev.2 != py
                        || prev.3 != pw
                        || prev.4 != ph
                        || prev.5 != pr
                    {
                        if prev.0.as_str() != panel_str {
                            prev.0.clear();
                            prev.0.push_str(panel_str);
                        }
                        prev.1 = px;
                        prev.2 = py;
                        prev.3 = pw;
                        prev.4 = ph;
                        prev.5 = pr;
                        true
                    } else {
                        false
                    }
                };

                let cur_ext_tuple = if panel_str == "ext-popup" {
                    let (ev, (ex, ey, ew, eh)) = compute_ext_popup_rect(&ui);
                    (ev, ex, ey, ew, eh)
                } else {
                    (false, 0, 0, 0, 0)
                };
                let ext_popup_changed = {
                    let mut prev = last_ext_popup.borrow_mut();
                    if *prev != cur_ext_tuple {
                        *prev = cur_ext_tuple;
                        true
                    } else {
                        false
                    }
                };

                let scale = ui.window().scale_factor().max(1.0);
                let next_zoom_tick = (zoom_poll_tick.get() + 1) % 4;
                zoom_poll_tick.set(next_zoom_tick);
                if let Some(active) = c.tm.active_tab() {
                    if next_zoom_tick == 0
                        && tab_uses_cef(&active.url, &c.eng)
                        && c.eng.has_tab_browser(&active.id)
                    {
                        c.eng.request_zoom_sync(&active.id);
                    }
                    let is_webui = is_cef_webui_url(&active.url) && c.eng.is_cef_ready();
                    let main_web = !is_internal_url(&active.url) || is_webui;
                    let split_web = if ui.get_split_tabs_enabled() {
                        let split_ss = ui.get_split_url();
                        let split_s = split_ss.as_str();
                        !split_s.trim().is_empty() && tab_uses_cef(split_s, &c.eng)
                    } else {
                        false
                    };
                    if main_web || split_web {
                        let (hover_url, hover_in_split, tip_text, tip_x_px, tip_y_px) =
                            c.eng.active_display_overlays(&active.id, main_web, split_web);
                        if ui.get_link_hover_url().as_str() != hover_url {
                            ui.set_link_hover_url(SharedString::from(hover_url));
                        }
                        if ui.get_link_hover_in_split() != hover_in_split {
                            ui.set_link_hover_in_split(hover_in_split);
                        }
                        if ui.get_html_tooltip_text().as_str() != tip_text {
                            ui.set_html_tooltip_text(SharedString::from(tip_text.as_str()));
                        }
                        if !tip_text.is_empty() {
                            let tip_x_log = (tip_x_px as f32) / scale;
                            let tip_y_log = (tip_y_px as f32) / scale;
                            if (ui.get_html_tooltip_x() - tip_x_log).abs() > 0.5 {
                                ui.set_html_tooltip_x(tip_x_log);
                            }
                            if (ui.get_html_tooltip_y() - tip_y_log).abs() > 0.5 {
                                ui.set_html_tooltip_y(tip_y_log);
                            }
                        }
                    } else {
                        if !ui.get_link_hover_url().is_empty() {
                            ui.set_link_hover_url(SharedString::from(""));
                        }
                        if ui.get_link_hover_in_split() {
                            ui.set_link_hover_in_split(false);
                        }
                        if !ui.get_html_tooltip_text().is_empty() {
                            ui.set_html_tooltip_text(SharedString::from(""));
                        }
                    }
                } else {
                    if !ui.get_link_hover_url().is_empty() {
                        ui.set_link_hover_url(SharedString::from(""));
                    }
                    if !ui.get_html_tooltip_text().is_empty() {
                        ui.set_html_tooltip_text(SharedString::from(""));
                    }
                }

                let cur_status_tuple = if ui.get_link_hover_url().is_empty() {
                    (0, 0, 0, 0, 0)
                } else {
                    compute_status_cutout(&ui).unwrap_or((0, 0, 0, 0, 0))
                };
                let status_cutout_changed = {
                    let mut prev = last_status_cutout.borrow_mut();
                    if *prev != cur_status_tuple {
                        *prev = cur_status_tuple;
                        true
                    } else {
                        false
                    }
                };

                let cur_tooltip_tuple = if ui.get_html_tooltip_text().is_empty() {
                    (0, 0, 0, 0, 0)
                } else {
                    compute_tooltip_cutout(&ui).unwrap_or((0, 0, 0, 0, 0))
                };
                let tooltip_cutout_changed = {
                    let mut prev = last_tooltip_cutout.borrow_mut();
                    if *prev != cur_tooltip_tuple {
                        *prev = cur_tooltip_tuple;
                        true
                    } else {
                        false
                    }
                };

                if ui_dirty {
                    c.sync(&ui, false);
                }
                if ui_dirty
                    || size_changed
                    || popup_changed
                    || status_cutout_changed
                    || tooltip_cutout_changed
                    || ext_popup_changed
                    || c.eng.has_pending_browsers()
                {
                    sync_cef_viewport_for_active_tab(&ui, &c.tm, &c.eng);
                }

                let any_overlay_visible = (ui.get_active_tab_uses_cef()
                    || ui.get_split_tabs_enabled())
                    && (ui.get_has_visible_popup()
                        || ui.get_has_visible_status()
                        || ui.get_has_visible_tooltip());
                if any_overlay_visible || last_any_shadow.get() {
                    sync_popup_shadows(
                        &ui,
                        &mut popup_shadow.borrow_mut(),
                        &mut status_shadow.borrow_mut(),
                        &mut tooltip_shadow.borrow_mut(),
                    );
                    last_any_shadow.set(any_overlay_visible);
                }
            },
        );
    }

    if previous_crash_report.is_some() {
        let weak = app.as_weak();
        slint::Timer::single_shot(Duration::from_millis(120), move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_active_panel(SharedString::from("crash-report"));
                ui.invoke_panel_changed(SharedString::from("crash-report"));
            }
        });
    }

    if initial_url_cli.is_some() {
        let c = ctx.clone();
        slint::Timer::single_shot(Duration::from_millis(80), move || {
            if let Some(ui) = c.ui() {
                if let Some(tab) = c.tm.active_tab() {
                    c.nav_and_sync(&ui, &tab.id, &tab.url, true);
                }
            }
        });
    }

    // Schedule non-blocking background extension auto-update check and start background workers.
    {
        let c_bg = ctx.clone();
        slint::Timer::single_shot(Duration::from_millis(1200), move || {
            c_bg.sync_background_worker_host();
        });
        let eh_upd = ctx.eh.clone();
        let upd_queue = ctx.pending_ext_updates.clone();
        slint::Timer::single_shot(Duration::from_secs(15), move || {
            std::thread::spawn(move || {
                let results = eh_upd.check_and_apply_updates();
                if !results.is_empty() {
                    if let Ok(mut q) = upd_queue.lock() {
                        q.extend(results);
                    }
                }
            });
        });
    }

    trace_log("app_run_enter");
    app.run()?;
    trace_log("app_run_exit");
    destroy_overlay_shadows(&popup_shadow, &status_shadow, &tooltip_shadow);
    ctx.persist_session();
    // Mark clean exit once the UI event loop exits and session state is saved.
    // Real SEH/VEH/panic crashes during teardown still write `crash-unseen.flag`,
    // so only false-positive "Unclean Shutdown" flags from slow/OS-reaped CEF teardown are avoided.
    crash_reporter::mark_clean_exit(primary_window);
    system_tray::shutdown();
    trace_log("registry_shutdown_start");
    registry.shutdown_all()?;
    trace_log("shutdown_done");
    Ok(())
}

#[derive(Default)]
struct UiSyncCache {
    settings_epoch: u64,
    history_key: (u64, String, String, u64),
    downloads_key: (u64, String, String, bool),
    bookmarks_epoch: u64,
    bookmarks_query: String,
    active_profile_id: String,
    manager_tabs_key: (u64, String),
    tab_groups_epoch: u64,
    closed_tabs_epoch: u64,
    extensions_key: (u64, u64, String),
    store_key: (u64, String, String),
}

thread_local! {
    static UI_SYNC_CACHE: RefCell<UiSyncCache> = RefCell::new(UiSyncCache::default());
}

fn sync_site_passwords_popover(ui: &AppWindow, ctx: &AppCtx) {
    let st = ctx.ps.status();
    ui.set_pm_vault_locked(st.locked);
    ui.set_pm_has_master_password(st.has_master_password);
    if st.locked {
        ui.set_site_passwords_count(0);
        ui.set_site_passwords(ModelRc::from(Rc::new(VecModel::<PasswordSiteItemData>::default())));
        return;
    }
    let active_url = ctx.tm.active_tab().map(|t| t.url).unwrap_or_default();
    let list = ctx.ps.matches_for_site_popover(&active_url);
    let items: Vec<PasswordSiteItemData> = list
        .into_iter()
        .map(|e| PasswordSiteItemData {
            id: SharedString::from(e.id),
            title: SharedString::from(e.title),
            exact_match: origin_matches_for_autofill(&e.origin, &active_url),
            origin: SharedString::from(e.origin),
            username: SharedString::from(e.username),
            has_totp: e.has_totp,
            totp_code: SharedString::from(e.totp.map(|t| t.code).unwrap_or_default()),
            strength_label: SharedString::from(e.strength_label),
            is_weak: e.is_weak,
        })
        .collect();
    ui.set_site_passwords_count(items.len() as i32);
    ui.set_site_passwords(ModelRc::from(Rc::new(VecModel::from(items))));
}

#[allow(clippy::too_many_arguments)]
fn sync_ui_from_state(
    ui: &AppWindow,
    tm: &TabManagerModule,
    eh: &ExtensionHostModule,
    bs: &BookmarkStoreModule,
    hs: &HistoryStoreModule,
    ss: &SettingsStoreModule,
    ds: &DownloadStoreModule,
    eng: &BrowserEngineModule,
    fc: &FaviconCacheModule,
    webui: &WebUiServerModule,
    active_profile_id: &str,
    last_synced_url_tab: &Rc<RefCell<String>>,
    cached_bg_image: &Rc<RefCell<(String, Option<slint::Image>)>>,
    cached_ext_icons: &Rc<RefCell<HashMap<String, Option<slint::Image>>>>,
    force_url_sync: bool,
) {
    let settings = ss.get();
    ui.set_developer_mode(settings.developer_mode);
    ui.set_show_home_button(settings.show_home_button);
    ui.set_show_bookmarks_bar(settings.show_bookmarks_bar);
    ui.set_vertical_tabs(settings.vertical_tabs);
    ui.set_default_search_engine(SharedString::from(settings.default_search_engine.clone()));
    ui.set_tracking_prevention(SharedString::from(settings.tracking_prevention.clone()));
    ui.set_do_not_track(settings.do_not_track);
    ui.set_block_third_party_cookies(settings.block_third_party_cookies);
    ui.set_restore_tabs_on_startup(settings.restore_tabs_on_startup);
    ui.set_download_dir(SharedString::from(
        effective_download_dir(&settings).to_string_lossy().to_string(),
    ));
    ui.set_ask_where_to_save(settings.ask_where_to_save);
    ui.set_site_permissions_count(settings.site_permissions.len() as i32);
    ui.set_external_protocols_count(settings.external_protocol_allowlist.len() as i32);
    if force_url_sync {
        ui.set_startup_url(SharedString::from(settings.startup_url.clone()));
    }

    let bg_img = load_wallpaper_image_cached(
        &settings.newtab_bg_preset,
        &settings.newtab_bg_image_path,
        cached_bg_image,
    );
    let effective_preset = if (settings.newtab_bg_preset == "image"
        || is_builtin_wallpaper_preset(&settings.newtab_bg_preset))
        && bg_img.is_none()
    {
        "default".to_string()
    } else {
        settings.newtab_bg_preset.clone()
    };
    ui.set_newtab_bg_preset(SharedString::from(effective_preset));
    ui.set_newtab_bg_overlay(settings.newtab_bg_overlay);
    ui.set_newtab_has_bg_image(bg_img.is_some());
    ui.set_newtab_bg_image(bg_img.unwrap_or_default());

    let active = tm.active_tab();
    let active_id = active.as_ref().map(|t| t.id.clone()).unwrap_or_default();

    let raw_tabs = tm.list_tabs();
    let raw_groups = tm.list_groups();
    let groups_by_id: HashMap<String, modules::tab_manager::TabGroup> = raw_groups
        .iter()
        .cloned()
        .map(|g| (g.id.clone(), g))
        .collect();
    let mut group_counts: HashMap<String, i32> = HashMap::new();
    for t in &raw_tabs {
        if let Some(gid) = t.group_id.as_ref() {
            *group_counts.entry(gid.clone()).or_insert(0) += 1;
        }
    }

    let mut tab_items: Vec<TabItemData> = Vec::with_capacity(raw_tabs.len());
    for (idx, t) in raw_tabs.iter().enumerate() {
        let monogram = t
            .title
            .chars()
            .find(|c| c.is_alphanumeric())
            .unwrap_or('K')
            .to_uppercase()
            .to_string();
        let fav_img = if !t.url.starts_with("aurora://") {
            fc.get_or_fetch_slint_image(t.favicon_url.as_deref(), &t.url)
        } else {
            None
        };
        let gid = t.group_id.clone().unwrap_or_default();
        let gmeta = if gid.is_empty() {
            None
        } else {
            groups_by_id.get(&gid)
        };
        let prev_gid = if idx > 0 {
            raw_tabs[idx - 1].group_id.as_deref()
        } else {
            None
        };
        let next_gid = if idx + 1 < raw_tabs.len() {
            raw_tabs[idx + 1].group_id.as_deref()
        } else {
            None
        };
        let is_group_start = !gid.is_empty() && prev_gid != Some(gid.as_str());
        let is_group_end = !gid.is_empty() && next_gid != Some(gid.as_str());
        let gcount = group_counts.get(&gid).copied().unwrap_or(0);

        tab_items.push(TabItemData {
            id: SharedString::from(t.id.clone()),
            title: SharedString::from(t.title.clone()),
            monogram: SharedString::from(monogram),
            url: SharedString::from(t.url.clone()),
            active: t.id == active_id,
            pinned: t.is_pinned,
            is_loading: t.is_loading,
            has_favicon: fav_img.is_some(),
            favicon: fav_img.unwrap_or_default(),
            group_id: SharedString::from(gid),
            group_title: SharedString::from(gmeta.map(|g| g.title.clone()).unwrap_or_default()),
            group_color: SharedString::from(
                gmeta.map(|g| g.color.clone()).unwrap_or_else(|| "blue".to_string()),
            ),
            group_collapsed: gmeta.map(|g| g.collapsed).unwrap_or(false),
            is_group_start,
            is_group_end,
            group_count: gcount,
            incognito: t.is_incognito,
            muted: t.is_muted,
            is_sleeping: t.is_sleeping,
        });
    }

    let all_tab_items = tab_items;
    let selected_filter = tm.active_group_id();
    let ungrouped_cnt = tm.ungrouped_tab_count() as i32;
    let (filter_id_s, filter_title_s, filter_color_s) = match selected_filter.as_deref() {
        None => ("".to_string(), "Tabs".to_string(), "blue".to_string()),
        Some(modules::tab_manager::UNGROUPED_FILTER_ID) => (
            modules::tab_manager::UNGROUPED_FILTER_ID.to_string(),
            "Ungrouped".to_string(),
            "slate".to_string(),
        ),
        Some(gid) => {
            if let Some(g) = groups_by_id.get(gid) {
                (g.id.clone(), g.title.clone(), g.color.clone())
            } else {
                ("".to_string(), "Tabs".to_string(), "blue".to_string())
            }
        }
    };
    let tab_items: Vec<TabItemData> = all_tab_items
        .iter()
        .filter(|t| {
            if t.pinned {
                return true;
            }
            match filter_id_s.as_str() {
                "" => true,
                modules::tab_manager::UNGROUPED_FILTER_ID => t.group_id.is_empty(),
                gid => t.group_id.as_str() == gid,
            }
        })
        .cloned()
        .collect();

    ui.set_all_tab_count(all_tab_items.len() as i32);
    ui.set_ungrouped_tab_count(ungrouped_cnt);
    ui.set_selected_group_filter_id(SharedString::from(filter_id_s));
    ui.set_selected_group_filter_title(SharedString::from(filter_title_s));
    ui.set_selected_group_filter_color(SharedString::from(filter_color_s));
    ui.set_active_tab_can_group(
        active.as_ref().map(|t| !t.is_pinned).unwrap_or(false),
    );

    let tm_epoch = tm.change_epoch();
    let mgr_q = ui.get_tab_manager_search().to_string().to_ascii_lowercase();
    let (need_mgr_tabs, need_tab_groups, need_closed_tabs) = UI_SYNC_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        let mgr_key = (tm_epoch, mgr_q.clone());
        let nm = if cache.manager_tabs_key != mgr_key {
            cache.manager_tabs_key = mgr_key;
            true
        } else {
            false
        };
        let ng = if cache.tab_groups_epoch != tm_epoch {
            cache.tab_groups_epoch = tm_epoch;
            true
        } else {
            false
        };
        let nc = if cache.closed_tabs_epoch != tm_epoch {
            cache.closed_tabs_epoch = tm_epoch;
            true
        } else {
            false
        };
        (nm, ng, nc)
    });

    ui.set_pinned_tab_count(raw_tabs.iter().filter(|t| t.is_pinned).count() as i32);
    // Update the existing VecModel in-place so Slint keeps BrowserTabItem instances alive
    // and smoothly animates tab island collapse/expand transitions.
    let mut prev_tab_count = 0usize;
    let mut prev_active_id: Option<String> = None;
    let existing_tabs_model = ui.get_tabs();
    if let Some(vm) = existing_tabs_model
        .as_any()
        .downcast_ref::<VecModel<TabItemData>>()
    {
        prev_tab_count = vm.row_count();
        for i in 0..prev_tab_count {
            if let Some(cur) = vm.row_data(i) {
                if cur.active {
                    prev_active_id = Some(cur.id.to_string());
                    break;
                }
            }
        }
        let common = prev_tab_count.min(tab_items.len());
        for i in 0..common {
            let next = &tab_items[i];
            let changed = vm
                .row_data(i)
                .map(|cur| {
                    cur.id != next.id
                        || cur.title != next.title
                        || cur.monogram != next.monogram
                        || cur.url != next.url
                        || cur.active != next.active
                        || cur.pinned != next.pinned
                        || cur.is_loading != next.is_loading
                        || cur.has_favicon != next.has_favicon
                        || cur.group_id != next.group_id
                        || cur.group_title != next.group_title
                        || cur.group_color != next.group_color
                        || cur.group_collapsed != next.group_collapsed
                        || cur.is_group_start != next.is_group_start
                        || cur.is_group_end != next.is_group_end
                        || cur.group_count != next.group_count
                        || cur.incognito != next.incognito
                        || cur.muted != next.muted
                })
                .unwrap_or(true);
            if changed {
                vm.set_row_data(i, next.clone());
            }
        }
        while vm.row_count() < tab_items.len() {
            let idx = vm.row_count();
            vm.push(tab_items[idx].clone());
        }
        while vm.row_count() > tab_items.len() {
            vm.remove(vm.row_count() - 1);
        }
    } else {
        ui.set_tabs(ModelRc::from(Rc::new(VecModel::from(tab_items.clone()))));
    }

    // Keep newly opened or newly activated tabs scrolled cleanly into view (never clipped behind `+`).
    let next_active_pos = tab_items.iter().position(|t| t.active);
    let next_active_id = next_active_pos.map(|i| tab_items[i].id.to_string());
    let tab_added = tab_items.len() > prev_tab_count && prev_tab_count > 0;
    let active_changed = next_active_id.is_some() && next_active_id != prev_active_id;
    if let Some(active_idx) = next_active_pos {
        if tab_added && active_idx + 1 >= tab_items.len() {
            ui.set_tab_scroll_offset(-100_000.0);
        } else if active_changed || tab_added {
            let win_w = ui.window().size().width as f32 / ui.window().scale_factor().max(0.5);
            let reserved = if ui.get_is_incognito_window() {
                416.0
            } else {
                320.0
            };
            let strip_max = (win_w - reserved).max(180.0);
            let pinned_cnt = raw_tabs.iter().filter(|t| t.is_pinned).count();
            let unpinned_cnt = tab_items.len().saturating_sub(pinned_cnt).max(1);
            let est_unpinned_w = ((strip_max - 44.0 - (pinned_cnt as f32 * 50.0)).max(80.0)
                / unpinned_cnt as f32)
                .clamp(80.0, 184.0);
            let mut left_x = 0.0f32;
            let mut active_w = est_unpinned_w;
            for (i, t) in tab_items.iter().enumerate() {
                let is_visible = t.group_id.is_empty() || !t.group_collapsed || t.active;
                let w = if !is_visible {
                    0.0
                } else if t.pinned {
                    50.0
                } else {
                    let chip_w = if !t.group_id.is_empty() && t.is_group_start {
                        84.0
                    } else {
                        0.0
                    };
                    chip_w + if t.active { est_unpinned_w.max(122.0) } else { est_unpinned_w } + 4.0
                };
                if i == active_idx {
                    active_w = w;
                    break;
                }
                left_x += w;
            }
            let right_x = left_x + active_w;
            let view_w = (strip_max - 86.0).max(100.0);
            let cur_off = ui.get_tab_scroll_offset().min(0.0);
            let vis_left = -cur_off;
            let vis_right = vis_left + view_w;
            if left_x < vis_left {
                ui.set_tab_scroll_offset(-left_x);
            } else if right_x > vis_right {
                ui.set_tab_scroll_offset(-(right_x - view_w));
            }
        }
    }
    if need_mgr_tabs {
        let manager_tab_items: Vec<TabItemData> = all_tab_items
            .iter()
            .filter(|t| {
                mgr_q.is_empty()
                    || t.title.to_string().to_ascii_lowercase().contains(&mgr_q)
                    || t.url.to_string().to_ascii_lowercase().contains(&mgr_q)
                    || t.group_title.to_string().to_ascii_lowercase().contains(&mgr_q)
            })
            .cloned()
            .collect();
        ui.set_manager_tabs(ModelRc::from(Rc::new(VecModel::from(manager_tab_items))));
    }
    if need_tab_groups {
        let tab_group_items: Vec<TabGroupData> = raw_groups
            .into_iter()
            .map(|g| TabGroupData {
                count: group_counts.get(&g.id).copied().unwrap_or(0),
                id: SharedString::from(g.id),
                title: SharedString::from(g.title),
                color: SharedString::from(g.color),
                collapsed: g.collapsed,
            })
            .collect();
        ui.set_tab_groups(ModelRc::from(Rc::new(VecModel::from(tab_group_items))));
    }
    if need_closed_tabs {
        let closed_tab_items: Vec<ClosedTabData> = tm
            .list_closed_tabs()
            .into_iter()
            .enumerate()
            .map(|(idx, ct)| ClosedTabData {
                index: idx as i32,
                title: SharedString::from(ct.title),
                url: SharedString::from(extract_display_domain(&ct.url)),
                group_title: SharedString::from(ct.group_title.unwrap_or_default()),
                group_color: SharedString::from(
                    ct.group_color.unwrap_or_else(|| "blue".to_string()),
                ),
            })
            .collect();
        ui.set_closed_tabs(ModelRc::from(Rc::new(VecModel::from(closed_tab_items))));
    }

    if let Some(tab) = active {
        let is_internal = tab.url.starts_with("aurora://") || tab.url.is_empty();
        let is_start = tab.url == "aurora://start" || tab.url.is_empty();
        let prev_tab_id = last_synced_url_tab.borrow().clone();
        let tab_changed = {
            let mut prev = last_synced_url_tab.borrow_mut();
            if *prev != tab.id {
                *prev = tab.id.clone();
                true
            } else {
                false
            }
        };
        if tab_changed && !prev_tab_id.is_empty() {
            let find_was_active =
                ui.get_find_bar_open() || !ui.get_find_query().is_empty();
            if find_was_active {
                eng.stop_finding(&prev_tab_id, true);
                if !ui.get_find_target_split() {
                    eng.stop_finding(&tab.id, true);
                    ui.set_find_match_label(SharedString::from(""));
                    if ui.get_find_bar_open() {
                        ui.set_find_bar_open(false);
                        ui.set_find_query(SharedString::from(""));
                    }
                }
            }
        }
        ui.set_active_page_url(SharedString::from(tab.url.clone()));
        ui.set_is_internal_page(is_internal);
        ui.set_is_secure_https(tab.url.starts_with("https://"));
        ui.set_is_page_loading(tab.is_loading);
        ui.set_page_load_progress(tab.loading_progress);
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
        ui.set_active_tab_incognito(tab.is_incognito);
        ui.set_active_tab_muted(tab.is_muted);
        let uses_cef = tab_uses_cef(&tab.url, eng);
        let target_zoom = if uses_cef { tab.zoom_percent } else { 100 };
        if ui.get_zoom_percent() != target_zoom {
            ui.set_zoom_percent(target_zoom);
        }
        if tab_changed && uses_cef && eng.has_tab_browser(&tab.id) {
            eng.request_zoom_sync(&tab.id);
        }
        let cws_id = modules::extension_host::extract_store_id_from_browsing_url(&tab.url)
            .map(|(_, id)| id)
            .unwrap_or_default();
        let cws_installed = !cws_id.is_empty() && eh.is_installed(&cws_id);
        ui.set_active_cws_extension_id(SharedString::from(cws_id));
        ui.set_active_cws_installed(cws_installed);
    }
    ui.set_cef_runtime_ready(eng.is_cef_ready());
    ui.set_cef_error_message(SharedString::from(eng.last_error().unwrap_or_default()));

    // Extensions + Pinned Toolbar Extensions + Filtered Extensions + Store (epoch-gated)
    let ext_epoch = eh.change_epoch();
    let ss_epoch_for_ext = ss.change_epoch();
    let ext_q = ui.get_ext_search_query().to_string().to_ascii_lowercase();
    let store_q = ui.get_store_search_query().to_string().to_ascii_lowercase();
    let store_cat = ui.get_store_category().to_string();
    let (need_ext_rebuild, need_store_rebuild) = UI_SYNC_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        let ek = (ext_epoch, ss_epoch_for_ext, ext_q.clone());
        let ne = if cache.extensions_key != ek {
            cache.extensions_key = ek;
            true
        } else {
            false
        };
        let sk = (ext_epoch, store_q.clone(), store_cat.clone());
        let ns = if cache.store_key != sk {
            cache.store_key = sk;
            true
        } else {
            false
        };
        (ne, ns)
    });

    if need_ext_rebuild || need_store_rebuild {
        let ext_list = eh.list_extensions();
        if need_ext_rebuild {
            let active_ext_count = ext_list.iter().filter(|e| e.enabled).count() as i32;
            let all_ext_items: Vec<ExtensionItemData> = ext_list
                .iter()
                .map(|ext| {
                    let perm_list = ext.manifest.permission_names();
                    let host_list = ext.manifest.host_permissions.clone().unwrap_or_default();
                    let opt_list: Vec<String> = ext
                        .manifest
                        .optional_permissions
                        .as_ref()
                        .map(|v| {
                            v.iter()
                                .filter_map(|x| x.as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default();
                    let perms = if perm_list.is_empty() {
                        "None requested".to_string()
                    } else {
                        perm_list.join(", ")
                    };
                    let perms_readable = humanize_extension_permissions(&perm_list, &host_list);
                    let host_perms_str = if host_list.is_empty() {
                        "None declared".to_string()
                    } else {
                        host_list.join(", ")
                    };
                    let opt_perms_str = opt_list.join(", ");
                    let bg_info = match ext.manifest.background.as_ref() {
                        Some(bg) => {
                            if let Some(ref sw) = bg.service_worker {
                                format!("Service worker ({})", sw)
                            } else if let Some(ref scripts) = bg.scripts {
                                if scripts.is_empty() {
                                    "None".to_string()
                                } else {
                                    format!("Event scripts ({})", scripts.join(", "))
                                }
                            } else {
                                "None".to_string()
                            }
                        }
                        None => "None".to_string(),
                    };
                    let cs_info = match ext.manifest.content_scripts.as_ref() {
                        Some(rules) if !rules.is_empty() => {
                            let match_count: usize = rules.iter().map(|r| r.matches.len()).sum();
                            format!("{} rule(s), {} match pattern(s)", rules.len(), match_count)
                        }
                        _ => "None".to_string(),
                    };
                    let size_label = format_ext_byte_size(compute_dir_size_capped(&ext.path, 4000));
                    let prefs = ss.ext_prefs(&ext.id);
                    let specific_sites_str = prefs.specific_sites.join(", ");
                    let is_pinned = settings.pinned_extensions.iter().any(|p| p == &ext.id);
                    let badge_state = webui.extension_badge_state(&ext.id);
                    let dynamic_icon = if !badge_state.icon_data_url.is_empty() {
                        decode_data_url_to_slint_image(&badge_state.icon_data_url)
                    } else {
                        None
                    };
                    let icon_img = dynamic_icon
                        .or_else(|| load_extension_icon_cached(&ext.id, eh, cached_ext_icons));
                    let badge_color = decode_css_color_to_slint(
                        &badge_state.badge_color,
                        slint::Color::from_rgb_u8(217, 48, 37),
                    );
                    let badge_text_color = decode_css_color_to_slint(
                        &badge_state.badge_text_color,
                        slint::Color::from_rgb_u8(255, 255, 255),
                    );
                    let sp_path = ext
                        .manifest
                        .side_panel_rel_path()
                        .unwrap_or("")
                        .to_string();
                    let monogram = ext
                        .manifest
                        .name
                        .chars()
                        .find(|c| c.is_alphanumeric())
                        .unwrap_or('E')
                        .to_uppercase()
                        .to_string();
                    ExtensionItemData {
                        id: SharedString::from(ext.id.clone()),
                        name: SharedString::from(ext.manifest.name.clone()),
                        version: SharedString::from(ext.manifest.version.clone()),
                        description: SharedString::from(ext.manifest.description.clone().unwrap_or_else(
                            || "Chromium Manifest extension installed in extensions/".to_string(),
                        )),
                        permissions: SharedString::from(perms),
                        permissions_readable: SharedString::from(perms_readable),
                        host_permissions: SharedString::from(host_perms_str),
                        optional_permissions: SharedString::from(opt_perms_str),
                        source_kind: SharedString::from(ext.source_label.clone()),
                        enabled: ext.enabled,
                        pinned: is_pinned,
                        manifest_version: ext.manifest.manifest_version as i32,
                        allow_incognito: prefs.allow_incognito,
                        allow_file_urls: prefs.allow_file_urls,
                        allow_user_scripts: prefs.allow_user_scripts,
                        site_access: SharedString::from(prefs.site_access),
                        specific_sites: SharedString::from(specific_sites_str),
                        size_label: SharedString::from(size_label),
                        background_info: SharedString::from(bg_info),
                        content_scripts_info: SharedString::from(cs_info),
                        install_path: SharedString::from(ext.path.display().to_string()),
                        update_url: SharedString::from(ext.manifest.update_url.clone().unwrap_or_default()),
                        has_popup: ext.manifest.popup_rel_path().is_some(),
                        has_options: ext.manifest.options_rel_path().is_some(),
                        has_side_panel: !sp_path.is_empty(),
                        side_panel_path: SharedString::from(sp_path),
                        has_icon: icon_img.is_some(),
                        icon: icon_img.unwrap_or_default(),
                        monogram: SharedString::from(monogram),
                        badge_text: SharedString::from(badge_state.badge_text),
                        badge_color,
                        badge_text_color,
                        action_title: SharedString::from(badge_state.title),
                    }
                })
                .collect();

            let mut command_items: Vec<ExtensionCommandItemData> = Vec::new();
            for ext in &ext_list {
                if !ext.enabled {
                    continue;
                }
                for (cmd_name, desc, default_sc) in ext.manifest.commands_list() {
                    let custom_sc = settings
                        .extension_command_shortcuts
                        .get(&ext.id)
                        .and_then(|m| m.get(&cmd_name))
                        .cloned();
                    let active_sc = custom_sc.unwrap_or_else(|| default_sc.clone());
                    command_items.push(ExtensionCommandItemData {
                        ext_id: SharedString::from(ext.id.clone()),
                        ext_name: SharedString::from(ext.manifest.name.clone()),
                        command_name: SharedString::from(cmd_name),
                        description: SharedString::from(desc),
                        shortcut: SharedString::from(active_sc),
                        default_shortcut: SharedString::from(default_sc),
                    });
                }
            }

            if !ui.get_side_panel_open() && ui.get_side_panel_ext_id().is_empty() {
                if let Some(sp_ext) = all_ext_items.iter().find(|e| e.enabled && e.has_side_panel) {
                    ui.set_side_panel_ext_id(sp_ext.id.clone());
                    ui.set_side_panel_ext_name(sp_ext.name.clone());
                    ui.set_side_panel_has_icon(sp_ext.has_icon);
                    ui.set_side_panel_icon(sp_ext.icon.clone());
                    ui.set_side_panel_monogram(sp_ext.monogram.clone());
                }
            }

            let pinned_ext_items: Vec<ExtensionItemData> = settings
                .pinned_extensions
                .iter()
                .filter_map(|pid| {
                    all_ext_items
                        .iter()
                        .find(|e| e.enabled && e.id.as_str() == pid.as_str())
                        .cloned()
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
            ui.set_pinned_extensions(ModelRc::from(Rc::new(VecModel::from(pinned_ext_items))));
            ui.set_extensions(ModelRc::from(Rc::new(VecModel::from(all_ext_items))));
            ui.set_filtered_extensions(ModelRc::from(Rc::new(VecModel::from(filtered_ext_items))));
            ui.set_extension_commands(ModelRc::from(Rc::new(VecModel::from(command_items))));
        }

        if need_store_rebuild {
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
        }
    }

    let popup_id = ui.get_active_ext_popup_id();
    if !popup_id.is_empty() {
        let now_pinned = settings
            .pinned_extensions
            .iter()
            .any(|p| p == popup_id.as_str());
        if ui.get_active_ext_popup_pinned() != now_pinned {
            ui.set_active_ext_popup_pinned(now_pinned);
        }
    }

    // History List (filtered & sorted) — skip rebuilding when epoch/filter/query/day-bucket unchanged
    let now_ts = now_unix();
    let hist_q = ui.get_history_search_query().to_string();
    let hist_filter = ui.get_history_filter().to_string();
    let hist_epoch = hs.change_epoch();
    let hist_key = (hist_epoch, hist_filter.clone(), hist_q.clone(), now_ts / 60);
    let need_history_rebuild = UI_SYNC_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if cache.history_key != hist_key {
            cache.history_key = hist_key;
            true
        } else {
            false
        }
    });
    if need_history_rebuild {
        let all_history = hs.list();
        ui.set_history_total_count(all_history.len() as i32);
        let mut filtered_history: Vec<_> = all_history
            .into_iter()
            .filter(|h| matches_history_filter(h, &hist_filter, &hist_q, now_ts))
            .collect();
        if hist_filter == "frequent" {
            filtered_history.sort_by(|a, b| {
                b.visit_count
                    .cmp(&a.visit_count)
                    .then_with(|| b.visited_at_unix.cmp(&a.visited_at_unix))
            });
        }
        let history_items: Vec<HistoryItemData> = filtered_history
            .into_iter()
            .map(|h| {
                let domain = derive_tab_title(&h.url);
                HistoryItemData {
                    id: SharedString::from(h.id),
                    title: SharedString::from(h.title),
                    url: SharedString::from(h.url),
                    domain: SharedString::from(domain),
                    time_label: SharedString::from(format_relative_time(h.visited_at_unix)),
                    visit_count: h.visit_count as i32,
                }
            })
            .collect();
        ui.set_history_items(ModelRc::from(Rc::new(VecModel::from(history_items))));
    }

    // Downloads List — avoid running Path::exists() syscalls on every sync when unchanged
    let dl_q = ui.get_downloads_search_query().to_string().to_ascii_lowercase();
    let dl_filter = ui.get_downloads_filter().to_string();
    let dl_epoch = ds.change_epoch();
    let downloads_visible = ui.get_active_panel().as_str() == "downloads"
        || ui.get_active_page_url().as_str() == "aurora://downloads";
    let dl_key = (dl_epoch, dl_filter.clone(), dl_q.clone(), downloads_visible);
    let need_downloads_rebuild = UI_SYNC_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if cache.downloads_key != dl_key {
            cache.downloads_key = dl_key;
            true
        } else {
            false
        }
    });
    if need_downloads_rebuild {
        let active_downloads = ds.active_count() as i32;
        let dl_items: Vec<DownloadItemData> = ds
            .list()
            .into_iter()
            .filter(|d| {
                let filter_ok = match dl_filter.as_str() {
                    "active" => {
                        d.status == "in_progress" || d.status == "paused" || d.status == "queued"
                    }
                    "completed" => d.status == "completed",
                    "interrupted" => d.status == "interrupted" || d.status == "canceled",
                    _ => true,
                };
                let q_ok = dl_q.is_empty()
                    || d.filename.to_ascii_lowercase().contains(&dl_q)
                    || d.url.to_ascii_lowercase().contains(&dl_q);
                filter_ok && q_ok
            })
            .map(|d| {
                let is_active = d.status == "in_progress";
                let is_paused = d.status == "paused" || d.status == "queued";
                let is_completed = d.status == "completed";
                let can_retry = d.status == "interrupted" || d.status == "canceled";
                // Only hit the filesystem when the Downloads UI is actually open.
                let file_exists = downloads_visible
                    && is_completed
                    && !d.save_path.trim().is_empty()
                    && std::path::Path::new(&d.save_path).exists();
                let size_label = if is_active || is_paused {
                    if d.total_bytes > 0 {
                        format!(
                            "{} / {}",
                            format_bytes(d.received_bytes),
                            format_bytes(d.total_bytes)
                        )
                    } else {
                        format_bytes(d.received_bytes)
                    }
                } else if d.total_bytes > 0 {
                    format_bytes(d.total_bytes)
                } else if d.received_bytes > 0 {
                    format_bytes(d.received_bytes)
                } else {
                    "Unknown size".to_string()
                };
                let speed_label = if is_active {
                    let spd = format_speed(d.speed_bps);
                    let eta = format_eta(d.received_bytes, d.total_bytes, d.speed_bps);
                    match (spd.is_empty(), eta.is_empty()) {
                        (false, false) => format!("{} · {}", spd, eta),
                        (false, true) => spd,
                        (true, false) => eta,
                        (true, true) => String::new(),
                    }
                } else if is_paused {
                    "Paused".to_string()
                } else {
                    String::new()
                };
                let status_label = match d.status.as_str() {
                    "in_progress" => {
                        if d.percent >= 0 {
                            format!("Downloading {}%", d.percent)
                        } else {
                            "Downloading".to_string()
                        }
                    }
                    "queued" => "Queued".to_string(),
                    "paused" => "Paused".to_string(),
                    "completed" => "Completed".to_string(),
                    "canceled" => "Canceled".to_string(),
                    "interrupted" => {
                        if d.error_message.is_empty() {
                            "Failed".to_string()
                        } else {
                            d.error_message.clone()
                        }
                    }
                    other => other.to_string(),
                };
                let stamp = d.completed_at_unix.unwrap_or(d.started_at_unix);
                DownloadItemData {
                    id: SharedString::from(d.id),
                    filename: SharedString::from(d.filename),
                    url: SharedString::from(d.url),
                    save_path: SharedString::from(d.save_path),
                    size_label: SharedString::from(size_label),
                    speed_label: SharedString::from(speed_label),
                    status: SharedString::from(d.status),
                    status_label: SharedString::from(status_label),
                    percent: d.percent,
                    is_active,
                    is_paused,
                    is_completed,
                    can_retry,
                    file_exists,
                    time_label: SharedString::from(format_relative_time(stamp)),
                    incognito: d.is_incognito,
                }
            })
            .collect();
        ui.set_active_downloads_count(active_downloads);
        ui.set_downloads(ModelRc::from(Rc::new(VecModel::from(dl_items))));
    }

    let settings_epoch = ss.change_epoch();
    let need_speed_dials_rebuild = UI_SYNC_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if cache.settings_epoch != settings_epoch {
            cache.settings_epoch = settings_epoch;
            true
        } else {
            false
        }
    });
    if need_speed_dials_rebuild {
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
    }

    let bm_epoch = bs.change_epoch();
    let bm_q = ui.get_bookmarks_search_query().to_string().to_ascii_lowercase();
    let (need_bm_dials, need_bm_list) = UI_SYNC_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        let epoch_changed = cache.bookmarks_epoch != bm_epoch;
        let query_changed = cache.bookmarks_query != bm_q;
        if epoch_changed {
            cache.bookmarks_epoch = bm_epoch;
        }
        if query_changed {
            cache.bookmarks_query = bm_q.clone();
        }
        (epoch_changed, epoch_changed || query_changed)
    });
    if need_bm_dials || need_bm_list {
        let all_bookmarks = bs.list();
        if need_bm_dials {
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
        }
        if need_bm_list {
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
        }
    }

    ui.set_active_profile_id(SharedString::from(active_profile_id));
    ui.set_spellcheck_enabled(settings.spellcheck_enabled);
    ui.set_spellcheck_language(SharedString::from(settings.spellcheck_language.as_str()));
    ui.set_memory_saver_enabled(settings.memory_saver_enabled);
    ui.set_memory_saver_timeout_minutes(settings.memory_saver_timeout_minutes as i32);
    ui.set_hardware_acceleration(settings.hardware_acceleration);
    ui.set_update_repo(SharedString::from(settings.update_repo.as_str()));
    let shortcut_models: Vec<BrowserShortcutItemData> = default_browser_shortcuts()
        .into_iter()
        .map(|(id, label, default_sc)| {
            let effective = ss.effective_browser_shortcut(id);
            BrowserShortcutItemData {
                id: SharedString::from(id),
                label: SharedString::from(label),
                shortcut: SharedString::from(effective),
                default_shortcut: SharedString::from(default_sc),
            }
        })
        .collect();
    ui.set_browser_shortcuts(ModelRc::from(Rc::new(VecModel::from(shortcut_models))));

    let media_models: Vec<MediaTabItemData> = tm
        .list_tabs()
        .into_iter()
        .filter(|t| t.has_media || t.is_media_playing || t.is_pip || t.is_muted)
        .map(|t| MediaTabItemData {
            id: SharedString::from(t.id),
            title: SharedString::from(if t.title.is_empty() { t.url.clone() } else { t.title }),
            url: SharedString::from(t.url),
            is_playing: t.is_media_playing,
            is_muted: t.is_muted,
            is_pip: t.is_pip,
            has_media: t.has_media,
        })
        .collect();
    let has_playing = media_models.iter().any(|m| m.is_playing);
    ui.set_active_media_count(media_models.len() as i32);
    ui.set_has_playing_media(has_playing);
    ui.set_media_tabs(ModelRc::from(Rc::new(VecModel::from(media_models))));

    let need_profiles_rebuild = UI_SYNC_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if cache.active_profile_id != active_profile_id {
            cache.active_profile_id = active_profile_id.to_string();
            true
        } else {
            false
        }
    });
    if need_profiles_rebuild {
        let root_dir = root_aurora_data_dir();
        let profiles: Vec<UserProfileData> = load_profiles_registry(&root_dir)
            .into_iter()
            .map(|p| UserProfileData {
                id: SharedString::from(p.id.as_str()),
                name: SharedString::from(p.name),
                role: SharedString::from(p.role),
                active: p.id == active_profile_id,
            })
            .collect();
        let active_label = profiles
            .iter()
            .find(|p| p.active)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| SharedString::from("Default"));
        ui.set_active_profile_name(active_label);
        ui.set_profiles(ModelRc::from(Rc::new(VecModel::from(profiles))));
    }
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
