use serde::{Deserialize, Serialize};
use std::any::Any;
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::modules::download_store::DownloadStoreModule;
use crate::modules::extension_host::{
    build_extension_polyfill_js, replace_msg_tokens, BackgroundSpec, ExtensionHostModule,
    ExtensionPolyfillContext,
};
use crate::modules::history_store::{matches_history_filter, HistoryStoreModule};
use crate::modules::password_store::{
    generate_password, generate_totp_now, GeneratorOptions, PasswordStoreModule,
    UpsertPasswordInput, VaultSettings,
};
use crate::modules::settings_store::SettingsStoreModule;
use crate::modules::tab_manager::{derive_tab_title, TabManagerModule};
use crate::registry::{
    internal_url, APP_DISPLAY_NAME, APP_NAME, APP_VERSION, BrowserModule, INTERNAL_SCHEME,
    ModuleDescriptor, ModulePhase, ModuleRegistry,
};

const HISTORY_HTML_TEMPLATE: &str = include_str!("../../assets/webui/history.html");
const PASSWORDS_HTML_TEMPLATE: &str = include_str!("../../assets/webui/passwords.html");
const GLOBAL_WEBUI_CSS: &str = include_str!("../../assets/webui/theme.css");

#[derive(Debug, Clone)]
pub enum WebUiAction {
    OpenUrl { url: String, new_tab: bool },
    UiDirty { persist_session: bool },
    ResizeExtPopup { ext_id: String, width: f32, height: f32 },
    CloseExtPopup,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HistoryApiEntry {
    id: String,
    title: String,
    url: String,
    domain: String,
    time_label: String,
    visit_count: u32,
    visited_at_unix: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HistoryApiResponse {
    dark_mode: bool,
    total_count: usize,
    closed_tabs_count: usize,
    finished_downloads_count: usize,
    entries: Vec<HistoryApiEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoveHistoryReq {
    key: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClearHistoryReq {
    #[serde(default)]
    mode: String,
    #[serde(default)]
    range: String,
    #[serde(default)]
    filter: String,
    #[serde(default)]
    query: String,
    #[serde(default)]
    clear_history: bool,
    #[serde(default)]
    clear_closed_tabs: bool,
    #[serde(default)]
    clear_downloads: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ClearHistoryResp {
    removed_history: usize,
    cleared_closed_tabs: bool,
    cleared_downloads: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenUrlReq {
    url: String,
    #[serde(default)]
    new_tab: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExtResizeReq {
    #[serde(default)]
    ext_id: String,
    width: f32,
    height: f32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExtStorageUpdateReq {
    #[serde(default)]
    area: String,
    #[serde(default)]
    set: Option<serde_json::Map<String, serde_json::Value>>,
    #[serde(default)]
    remove: Option<Vec<String>>,
    #[serde(default)]
    clear: bool,
    #[serde(default)]
    broadcast: bool,
    #[serde(default)]
    from_client: String,
}

struct ExtBusEvent {
    seq: u64,
    from_client: String,
    to_client: String,
    kind: String,
    target: String,
    payload: serde_json::Value,
    created_ms: u64,
}

struct ExtMessageHub {
    next_seq: u64,
    by_ext: HashMap<String, VecDeque<ExtBusEvent>>,
}

impl ExtMessageHub {
    fn new() -> Self {
        Self {
            next_seq: 0,
            by_ext: HashMap::new(),
        }
    }

    fn now_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }

    fn publish(&mut self, ext_id: &str, payload: serde_json::Value) -> u64 {
        const MAX_EVENTS_PER_EXT: usize = 256;
        const EVENT_TTL_MS: u64 = 15_000;
        let now = Self::now_ms();
        self.next_seq = self.next_seq.saturating_add(1);
        let seq = self.next_seq;
        let from_client = payload
            .get("fromClient")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let to_client = payload
            .get("toClient")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let kind = payload
            .get("kind")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let target = payload
            .get("target")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let q = self.by_ext.entry(ext_id.to_string()).or_default();
        while let Some(front) = q.front() {
            if q.len() >= MAX_EVENTS_PER_EXT || now.saturating_sub(front.created_ms) > EVENT_TTL_MS {
                q.pop_front();
            } else {
                break;
            }
        }
        q.push_back(ExtBusEvent {
            seq,
            from_client,
            to_client,
            kind,
            target,
            payload,
            created_ms: now,
        });
        seq
    }

    fn poll(
        &mut self,
        ext_id: &str,
        client: &str,
        role: &str,
        since_seq: u64,
    ) -> (u64, Vec<serde_json::Value>) {
        const EVENT_TTL_MS: u64 = 15_000;
        let now = Self::now_ms();
        let latest = self.next_seq;
        let Some(q) = self.by_ext.get_mut(ext_id) else {
            return (latest, Vec::new());
        };
        while let Some(front) = q.front() {
            if now.saturating_sub(front.created_ms) > EVENT_TTL_MS {
                q.pop_front();
            } else {
                break;
            }
        }
        let mut out = Vec::new();
        for ev in q.iter() {
            if ev.seq <= since_seq {
                continue;
            }
            if !client.is_empty() && ev.from_client == client {
                continue;
            }
            if !ev.to_client.is_empty() && !client.is_empty() && ev.to_client != client {
                continue;
            }
            if (ev.kind == "msg" || ev.kind == "port_open") && !role.is_empty() {
                if ev.target == "bg" && role != "bg" {
                    continue;
                }
                if ev.target == "content" && role != "content" {
                    continue;
                }
            }
            out.push(ev.payload.clone());
        }
        (latest, out)
    }
}

static WEBUI_BASE_URL: OnceLock<String> = OnceLock::new();

pub fn is_cef_webui_url(url: &str) -> bool {
    url == internal_url("history") || url == internal_url("passwords")
}

pub fn resolve_cef_url_for_internal(url: &str) -> Option<String> {
    if url == internal_url("history") {
        WEBUI_BASE_URL.get().map(|base| format!("{}/history", base))
    } else if url == internal_url("passwords") {
        WEBUI_BASE_URL.get().map(|base| format!("{}/passwords", base))
    } else {
        None
    }
}

pub fn resolve_cef_url_for_extension(ext_id: &str, rel_path: &str, is_popup: bool) -> Option<String> {
    let base = WEBUI_BASE_URL.get()?;
    let encoded_id = encode_path_segment(ext_id);
    let encoded_rel = rel_path
        .trim()
        .replace('\\', "/")
        .trim_start_matches("./")
        .trim_start_matches('/')
        .split('/')
        .filter(|seg| !seg.is_empty())
        .map(encode_path_segment)
        .collect::<Vec<_>>()
        .join("/");
    if encoded_rel.is_empty() {
        return None;
    }
    if is_popup {
        Some(format!("{}/ext/{}/{}?_kpopup=1", base, encoded_id, encoded_rel))
    } else {
        Some(format!("{}/ext/{}/{}", base, encoded_id, encoded_rel))
    }
}

pub fn is_extension_http_url(url: &str) -> bool {
    WEBUI_BASE_URL
        .get()
        .map(|base| url.starts_with(&format!("{}/ext/", base)))
        .unwrap_or(false)
}

pub fn is_webui_http_url(url: &str) -> bool {
    WEBUI_BASE_URL
        .get()
        .map(|base| url.starts_with(base.as_str()))
        .unwrap_or(false)
}

pub fn ext_bg_host_url() -> Option<String> {
    WEBUI_BASE_URL
        .get()
        .map(|base| format!("{}/ext-bg-host", base))
}

pub fn webui_base_url() -> Option<String> {
    WEBUI_BASE_URL.get().cloned()
}

pub struct WebUiServerModule {
    listener_addr: String,
    shutdown: Arc<AtomicBool>,
    actions: Arc<Mutex<Vec<WebUiAction>>>,
    hs: Arc<HistoryStoreModule>,
    ps: Arc<PasswordStoreModule>,
    tm: Arc<TabManagerModule>,
    ds: Arc<DownloadStoreModule>,
    ss: Arc<SettingsStoreModule>,
    eh: Arc<ExtensionHostModule>,
    ext_storage_dir: PathBuf,
}

impl WebUiServerModule {
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        hs: Arc<HistoryStoreModule>,
        ps: Arc<PasswordStoreModule>,
        tm: Arc<TabManagerModule>,
        ds: Arc<DownloadStoreModule>,
        ss: Arc<SettingsStoreModule>,
        eh: Arc<ExtensionHostModule>,
        ext_storage_dir: PathBuf,
    ) -> Result<Self, String> {
        let listener =
            TcpListener::bind("127.0.0.1:0").map_err(|e| format!("WebUI bind failed: {}", e))?;
        let addr = listener
            .local_addr()
            .map_err(|e| format!("WebUI addr failed: {}", e))?;
        let listener_addr = addr.to_string();
        let base_url = format!("http://{}", listener_addr);
        let _ = WEBUI_BASE_URL.set(base_url);
        let _ = fs::create_dir_all(&ext_storage_dir);
        let shutdown = Arc::new(AtomicBool::new(false));
        let actions = Arc::new(Mutex::new(Vec::new()));
        let storage_lock = Arc::new(Mutex::new(()));
        let ext_bus = Arc::new(Mutex::new(ExtMessageHub::new()));

        const WEBUI_WORKER_THREADS: usize = 6;
        let queue: Arc<(Mutex<VecDeque<TcpStream>>, Condvar)> =
            Arc::new((Mutex::new(VecDeque::new()), Condvar::new()));

        for idx in 0..WEBUI_WORKER_THREADS {
            let sd_w = shutdown.clone();
            let q_w = queue.clone();
            let act_w = actions.clone();
            let hs_w = hs.clone();
            let ps_w = ps.clone();
            let tm_w = tm.clone();
            let ds_w = ds.clone();
            let ss_w = ss.clone();
            let eh_w = eh.clone();
            let st_dir_w = ext_storage_dir.clone();
            let st_lock_w = storage_lock.clone();
            let bus_w = ext_bus.clone();
            std::thread::Builder::new()
                .name(format!("kestrel-webui-{}", idx))
                .spawn(move || loop {
                    let stream = {
                        let (lock, cvar) = &*q_w;
                        let Ok(mut pending) = lock.lock() else {
                            break;
                        };
                        while pending.is_empty() && !sd_w.load(Ordering::Relaxed) {
                            let Ok(guard) = cvar.wait(pending) else {
                                return;
                            };
                            pending = guard;
                        }
                        if sd_w.load(Ordering::Relaxed) && pending.is_empty() {
                            break;
                        }
                        pending.pop_front()
                    };
                    if let Some(stream) = stream {
                        handle_connection(
                            stream, &act_w, &hs_w, &ps_w, &tm_w, &ds_w, &ss_w, &eh_w, &st_dir_w,
                            &st_lock_w, &bus_w,
                        );
                    }
                })
                .map_err(|e| format!("WebUI worker spawn failed: {}", e))?;
        }

        let sd = shutdown.clone();
        let q_accept = queue.clone();
        std::thread::Builder::new()
            .name("kestrel-webui".to_string())
            .spawn(move || {
                for stream_res in listener.incoming() {
                    if sd.load(Ordering::Relaxed) {
                        q_accept.1.notify_all();
                        break;
                    }
                    if let Ok(stream) = stream_res {
                        if let Ok(mut pending) = q_accept.0.lock() {
                            pending.push_back(stream);
                            q_accept.1.notify_one();
                        }
                    }
                }
                q_accept.1.notify_all();
            })
            .map_err(|e| format!("WebUI thread failed: {}", e))?;

        Ok(Self {
            listener_addr,
            shutdown,
            actions,
            hs,
            ps,
            tm,
            ds,
            ss,
            eh,
            ext_storage_dir,
        })
    }

    pub fn drain_actions(&self) -> Vec<WebUiAction> {
        self.actions
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default()
    }
}

impl BrowserModule for WebUiServerModule {
    fn descriptor(&self) -> ModuleDescriptor {
        ModuleDescriptor {
            id: "browser.webui_server",
            name: "Hybrid Local WebUI & Extension Server",
            version: APP_VERSION,
            dependencies: &[
                "browser.history_store",
                "browser.password_store",
                "browser.tab_manager",
                "browser.download_store",
                "browser.settings_store",
                "chromium.extension_host",
            ],
            phase: ModulePhase::Initialized,
        }
    }

    fn on_init(&self, _registry: &ModuleRegistry) -> Result<(), String> {
        Ok(())
    }

    fn on_shutdown(&self) -> Result<(), String> {
        self.shutdown.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(&self.listener_addr);
        let _ = (&self.hs, &self.tm, &self.ds, &self.ss, &self.eh, &self.ext_storage_dir);
        Ok(())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_connection(
    mut stream: TcpStream,
    actions: &Mutex<Vec<WebUiAction>>,
    hs: &HistoryStoreModule,
    ps: &PasswordStoreModule,
    tm: &TabManagerModule,
    ds: &DownloadStoreModule,
    ss: &SettingsStoreModule,
    eh: &ExtensionHostModule,
    ext_storage_dir: &Path,
    storage_lock: &Mutex<()>,
    ext_bus: &Mutex<ExtMessageHub>,
) {
    let mut buf = [0u8; 8192];
    let n = match stream.read(&mut buf) {
        Ok(n) if n > 0 => n,
        _ => return,
    };
    let mut raw = buf[..n].to_vec();
    let header_end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|p| p + 4)
        .unwrap_or(raw.len());
    let header_str = String::from_utf8_lossy(&raw[..header_end]).to_string();
    let content_len: usize = header_str
        .lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            if k.eq_ignore_ascii_case("content-length") {
                v.trim().parse::<usize>().ok()
            } else {
                None
            }
        })
        .unwrap_or(0)
        .min(8 * 1024 * 1024);
    while raw.len() < header_end + content_len {
        let mut extra = [0u8; 4096];
        match stream.read(&mut extra) {
            Ok(0) | Err(_) => break,
            Ok(m) => raw.extend_from_slice(&extra[..m]),
        }
    }
    let body = &raw[header_end..raw.len().min(header_end + content_len)];
    let first_line = header_str.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let target = parts.next().unwrap_or("/");
    let (path, query_str) = target.split_once('?').unwrap_or((target, ""));

    // Handle CORS preflight cleanly for extension fetch/POST requests
    if method == "OPTIONS" {
        write_response(&mut stream, "204 No Content", "text/plain", b"");
        return;
    }

    // Serve unpacked extension files over http://127.0.0.1:<port>/ext/<ext_id>/<rel_path>
    if method == "GET" {
        if path == "/ext-bg-host" {
            let html = build_ext_bg_host_html(eh);
            write_response(&mut stream, "200 OK", "text/html; charset=utf-8", html.as_bytes());
            return;
        }
        if let Some(raw_ext_id) = path.strip_prefix("/ext-bg/") {
            let ext_id = url_decode(raw_ext_id.trim_end_matches('/'));
            if let Some(html) = build_ext_bg_page_html(eh, tm, ext_storage_dir, storage_lock, &ext_id) {
                write_response(&mut stream, "200 OK", "text/html; charset=utf-8", html.as_bytes());
                return;
            }
            write_response(&mut stream, "404 Not Found", "text/plain", b"No background worker for extension");
            return;
        }
        if path == "/api/ext/bg-status" {
            let entries: Vec<serde_json::Value> = eh
                .list_background_extensions()
                .into_iter()
                .map(|(id, name, spec)| {
                    let (kind, entry) = match spec {
                        BackgroundSpec::ServiceWorker { path, is_module } => {
                            (if is_module { "module_sw" } else { "service_worker" }, path)
                        }
                        BackgroundSpec::Scripts { paths } => ("mv2_scripts", paths.join(",")),
                    };
                    serde_json::json!({ "id": id, "name": name, "kind": kind, "entry": entry })
                })
                .collect();
            let json = serde_json::to_vec(&entries).unwrap_or_else(|_| b"[]".to_vec());
            write_response(&mut stream, "200 OK", "application/json", &json);
            return;
        }
        if let Some(rest) = path.strip_prefix("/ext/") {
            if let Some((raw_ext_id, raw_rel)) = rest.split_once('/') {
                let ext_id = url_decode(raw_ext_id);
                let rel_path = url_decode(raw_rel);
                if serve_extension_file(
                    &mut stream,
                    eh,
                    tm,
                    ext_storage_dir,
                    storage_lock,
                    &ext_id,
                    &rel_path,
                    query_str,
                ) {
                    return;
                }
            }
            write_response(&mut stream, "404 Not Found", "text/plain", b"Extension asset not found");
            return;
        }
    }

    // Persistent per-extension chrome.storage API (GET & POST)
    if method == "GET" && path.starts_with("/api/ext/") && path.ends_with("/storage") {
        let mid = path
            .trim_start_matches("/api/ext/")
            .trim_end_matches("/storage");
        let ext_id = url_decode(mid);
        let (local, sync) = read_ext_storage_file(ext_storage_dir, storage_lock, &ext_id);
        let json = serde_json::to_vec(&serde_json::json!({ "local": local, "sync": sync }))
            .unwrap_or_else(|_| br#"{"local":{},"sync":{}}"#.to_vec());
        write_response(&mut stream, "200 OK", "application/json", &json);
        return;
    }
    if method == "POST" && path.starts_with("/api/ext/") && path.ends_with("/storage") {
        let mid = path
            .trim_start_matches("/api/ext/")
            .trim_end_matches("/storage");
        let ext_id = url_decode(mid);
        if let Ok(req) = serde_json::from_slice::<ExtStorageUpdateReq>(body) {
            if let Some((area_key, changes)) =
                update_ext_storage_file(ext_storage_dir, storage_lock, &ext_id, &req)
            {
                if req.broadcast && !changes.is_empty() {
                    if let Ok(mut hub) = ext_bus.lock() {
                        hub.publish(
                            &ext_id,
                            serde_json::json!({
                                "kind": "storage_change",
                                "area": area_key,
                                "changes": changes,
                                "fromClient": req.from_client,
                            }),
                        );
                    }
                }
            }
        }
        write_response(&mut stream, "200 OK", "application/json", br#"{"ok":true}"#);
        return;
    }

    // Cross-context extension message bus relay (send / reply / poll)
    if method == "POST"
        && path.starts_with("/api/ext/")
        && (path.ends_with("/bus/send") || path.ends_with("/bus/reply"))
    {
        let suffix = if path.ends_with("/bus/reply") {
            "/bus/reply"
        } else {
            "/bus/send"
        };
        let mid = path
            .trim_start_matches("/api/ext/")
            .trim_end_matches(suffix);
        let ext_id = url_decode(mid);
        if ext_id.is_empty() || ext_id.len() > 128 || body.len() > 262_144 {
            write_response(&mut stream, "400 Bad Request", "application/json", br#"{"ok":false}"#);
            return;
        }
        let mut seq = 0u64;
        if let Ok(payload) = serde_json::from_slice::<serde_json::Value>(body) {
            if payload.is_object() {
                if let Ok(mut hub) = ext_bus.lock() {
                    seq = hub.publish(&ext_id, payload);
                }
            }
        }
        let json = serde_json::to_vec(&serde_json::json!({ "ok": true, "seq": seq }))
            .unwrap_or_else(|_| br#"{"ok":true,"seq":0}"#.to_vec());
        write_response(&mut stream, "200 OK", "application/json", &json);
        return;
    }
    if method == "GET" && path.starts_with("/api/ext/") && path.ends_with("/bus/poll") {
        let mid = path
            .trim_start_matches("/api/ext/")
            .trim_end_matches("/bus/poll");
        let ext_id = url_decode(mid);
        let client = query_param(query_str, "client").unwrap_or_default();
        let role = query_param(query_str, "role").unwrap_or_default();
        let since = query_param(query_str, "since")
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        let (seq, events) = if let Ok(mut hub) = ext_bus.lock() {
            hub.poll(&ext_id, &client, &role, since)
        } else {
            (since, Vec::new())
        };
        let json = serde_json::to_vec(&serde_json::json!({ "seq": seq, "events": events }))
            .unwrap_or_else(|_| br#"{"seq":0,"events":[]}"#.to_vec());
        write_response(&mut stream, "200 OK", "application/json", &json);
        return;
    }

    match (method, path) {
        ("GET", "/styles/theme.css") => {
            write_response(&mut stream, "200 OK", "text/css; charset=utf-8", GLOBAL_WEBUI_CSS.as_bytes());
        }
        ("GET", "/" | "/history") => {
            let rendered = HISTORY_HTML_TEMPLATE
                .replace("{{BRAND_NAME}}", APP_NAME)
                .replace("{{BRAND_DISPLAY_NAME}}", APP_DISPLAY_NAME)
                .replace("{{BRAND_SCHEME}}", INTERNAL_SCHEME);
            write_response(&mut stream, "200 OK", "text/html; charset=utf-8", rendered.as_bytes());
        }
        ("GET", "/passwords") => {
            let rendered = PASSWORDS_HTML_TEMPLATE
                .replace("{{BRAND_NAME}}", APP_NAME)
                .replace("{{BRAND_DISPLAY_NAME}}", APP_DISPLAY_NAME)
                .replace("{{BRAND_SCHEME}}", INTERNAL_SCHEME)
                .replace("{{PM_CSRF_TOKEN}}", ps.csrf_token());
            write_private_response(&mut stream, "200 OK", "text/html; charset=utf-8", rendered.as_bytes());
        }
        _ if path.starts_with("/api/passwords") => {
            handle_passwords_api(&mut stream, method, path, query_str, &header_str, body, ps, ss, actions);
        }
        ("GET", "/api/history") => {
            let filter = query_param(query_str, "filter").unwrap_or_else(|| "all".to_string());
            let q = query_param(query_str, "q").unwrap_or_default();
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let all = hs.list();
            let total_count = all.len();
            let mut filtered: Vec<_> = all
                .into_iter()
                .filter(|h| matches_history_filter(h, &filter, &q, now))
                .collect();
            if filter == "frequent" {
                filtered.sort_by(|a, b| {
                    b.visit_count
                        .cmp(&a.visit_count)
                        .then_with(|| b.visited_at_unix.cmp(&a.visited_at_unix))
                });
            }
            let entries = filtered
                .into_iter()
                .map(|h| {
                    let domain = derive_tab_title(&h.url);
                    HistoryApiEntry {
                        id: h.id,
                        title: h.title,
                        url: h.url,
                        domain,
                        time_label: format_rel(h.visited_at_unix, now),
                        visit_count: h.visit_count,
                        visited_at_unix: h.visited_at_unix,
                    }
                })
                .collect();
            let finished_downloads_count = ds
                .list()
                .iter()
                .filter(|d| d.status != "in_progress" && d.status != "paused")
                .count();
            let resp = HistoryApiResponse {
                dark_mode: ss.get().dark_mode,
                total_count,
                closed_tabs_count: tm.list_closed_tabs().len(),
                finished_downloads_count,
                entries,
            };
            let json = serde_json::to_vec(&resp).unwrap_or_else(|_| b"{}".to_vec());
            write_response(&mut stream, "200 OK", "application/json", &json);
        }
        ("POST", "/api/history/remove") => {
            if let Ok(req) = serde_json::from_slice::<RemoveHistoryReq>(body) {
                hs.remove_entry(&req.key);
                if let Ok(mut q) = actions.lock() {
                    q.push(WebUiAction::UiDirty {
                        persist_session: false,
                    });
                }
            }
            write_response(&mut stream, "200 OK", "application/json", br#"{"ok":true}"#);
        }
        ("POST", "/api/history/clear") => {
            let resp = if let Ok(req) = serde_json::from_slice::<ClearHistoryReq>(body) {
                let removed_history = if req.clear_history {
                    if req.mode == "filtered" {
                        hs.clear_matching(&req.filter, &req.query)
                    } else {
                        hs.clear_range(if req.range.is_empty() { "all" } else { &req.range })
                    }
                } else {
                    0
                };
                if req.clear_closed_tabs {
                    tm.clear_closed_tabs();
                }
                if req.clear_downloads {
                    ds.clear_finished();
                }
                if let Ok(mut q) = actions.lock() {
                    q.push(WebUiAction::UiDirty {
                        persist_session: req.clear_closed_tabs,
                    });
                }
                ClearHistoryResp {
                    removed_history,
                    cleared_closed_tabs: req.clear_closed_tabs,
                    cleared_downloads: req.clear_downloads,
                }
            } else {
                ClearHistoryResp {
                    removed_history: 0,
                    cleared_closed_tabs: false,
                    cleared_downloads: false,
                }
            };
            let json = serde_json::to_vec(&resp).unwrap_or_else(|_| b"{}".to_vec());
            write_response(&mut stream, "200 OK", "application/json", &json);
        }
        ("POST", "/api/open") => {
            if let Ok(req) = serde_json::from_slice::<OpenUrlReq>(body) {
                if !req.url.trim().is_empty() {
                    if let Ok(mut q) = actions.lock() {
                        q.push(WebUiAction::OpenUrl {
                            url: req.url,
                            new_tab: req.new_tab,
                        });
                    }
                }
            }
            write_response(&mut stream, "200 OK", "application/json", br#"{"ok":true}"#);
        }
        ("POST", "/api/ext/resize") => {
            if let Ok(req) = serde_json::from_slice::<ExtResizeReq>(body) {
                let w = req.width.clamp(260.0, 800.0);
                let h = req.height.clamp(120.0, 600.0);
                if let Ok(mut q) = actions.lock() {
                    q.push(WebUiAction::ResizeExtPopup {
                        ext_id: req.ext_id,
                        width: w,
                        height: h,
                    });
                }
            }
            write_response(&mut stream, "200 OK", "application/json", br#"{"ok":true}"#);
        }
        ("POST", "/api/ext/close") => {
            if let Ok(mut q) = actions.lock() {
                q.push(WebUiAction::CloseExtPopup);
            }
            write_response(&mut stream, "200 OK", "application/json", br#"{"ok":true}"#);
        }
        _ => {
            // Referer fallback for extension root-absolute asset paths like `/images/icon.png`
            if method == "GET" {
                if let Some(ext_id) = extract_ext_id_from_referer(&header_str) {
                    let rel_path = url_decode(path.trim_start_matches('/'));
                    if !rel_path.is_empty()
                        && serve_extension_file(
                            &mut stream,
                            eh,
                            tm,
                            ext_storage_dir,
                            storage_lock,
                            &ext_id,
                            &rel_path,
                            query_str,
                        )
                    {
                        return;
                    }
                }
            }
            write_response(&mut stream, "404 Not Found", "text/plain", b"Not Found");
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn serve_extension_file(
    stream: &mut TcpStream,
    eh: &ExtensionHostModule,
    tm: &TabManagerModule,
    ext_storage_dir: &Path,
    storage_lock: &Mutex<()>,
    ext_id: &str,
    rel_path: &str,
    query_str: &str,
) -> bool {
    let Some(file_path) = eh.resolve_extension_asset(ext_id, rel_path) else {
        return false;
    };
    let Ok(bytes) = fs::read(&file_path) else {
        return false;
    };
    let ext_lower = file_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let mime = mime_for_ext(&ext_lower);

    if ext_lower == "html" || ext_lower == "htm" {
        let raw_html = String::from_utf8_lossy(&bytes)
            .trim_start_matches('\u{feff}')
            .to_string();
        let html = if raw_html.contains("__MSG_") {
            let msgs = eh.load_string_messages_for_extension(ext_id);
            if msgs.is_empty() {
                raw_html
            } else {
                replace_msg_tokens(&raw_html, &msgs)
            }
        } else {
            raw_html
        };
        let api_base = WEBUI_BASE_URL.get().map(|s| s.as_str()).unwrap_or("");
        let ext_base = format!("{}/ext/{}/", api_base, encode_path_segment(ext_id));
        let manifest = eh.load_manifest_json_for_extension(ext_id);
        let messages = eh.load_messages_for_extension(ext_id);
        let (storage_local, storage_sync) =
            read_ext_storage_file(ext_storage_dir, storage_lock, ext_id);
        let active_tab = tm.active_tab();
        let active_url = active_tab
            .as_ref()
            .map(|t| t.url.as_str())
            .unwrap_or("");
        let active_title = active_tab
            .as_ref()
            .map(|t| t.title.as_str())
            .unwrap_or("");
        let active_incog = active_tab
            .as_ref()
            .map(|t| t.is_incognito)
            .unwrap_or(false);
        let options_url = eh
            .options_rel_path_for(ext_id)
            .and_then(|r| resolve_cef_url_for_extension(ext_id, &r, false));
        let popup_url = eh
            .popup_rel_path_for(ext_id)
            .and_then(|r| resolve_cef_url_for_extension(ext_id, &r, true));
        let is_popup = query_param(query_str, "_kpopup")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);

        let polyfill = build_extension_polyfill_js(&ExtensionPolyfillContext {
            ext_id,
            ext_base_url: &ext_base,
            manifest: &manifest,
            messages: &messages,
            storage_local: &storage_local,
            storage_sync: &storage_sync,
            active_tab_url: active_url,
            active_tab_title: active_title,
            active_tab_incognito: active_incog,
            options_url: options_url.as_deref(),
            popup_url: popup_url.as_deref(),
            api_base_url: if api_base.is_empty() {
                None
            } else {
                Some(api_base)
            },
            is_popup,
            is_background: false,
        });
        let injected = inject_script_into_html_head(&html, &polyfill);
        write_response(stream, "200 OK", mime, injected.as_bytes());
        return true;
    }

    if ext_lower == "css" {
        let css = String::from_utf8_lossy(&bytes);
        if css.contains("__MSG_") {
            let msgs = eh.load_string_messages_for_extension(ext_id);
            let localized = if msgs.is_empty() {
                css.into_owned()
            } else {
                replace_msg_tokens(&css, &msgs)
            };
            write_response(stream, "200 OK", mime, localized.as_bytes());
            return true;
        }
    }

    write_response(stream, "200 OK", mime, &bytes);
    true
}

fn build_ext_bg_host_html(eh: &ExtensionHostModule) -> String {
    let workers = eh.list_background_extensions();
    let mut frames = String::new();
    for (ext_id, _name, _spec) in workers {
        let enc_id = encode_path_segment(&ext_id);
        frames.push_str(&format!(
            "<iframe src=\"/ext-bg/{}\" sandbox=\"allow-scripts allow-same-origin\" style=\"width:1px;height:1px;border:0;\"></iframe>\n",
            enc_id
        ));
    }
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>Kestrel Background Host</title></head><body>{}</body></html>",
        frames
    )
}

fn build_ext_bg_page_html(
    eh: &ExtensionHostModule,
    tm: &TabManagerModule,
    ext_storage_dir: &Path,
    storage_lock: &Mutex<()>,
    ext_id: &str,
) -> Option<String> {
    let spec = eh.background_spec_for(ext_id)?;
    let api_base = WEBUI_BASE_URL.get().map(|s| s.as_str()).unwrap_or("");
    let enc_id = encode_path_segment(ext_id);
    let ext_base = format!("{}/ext/{}/", api_base, enc_id);
    let manifest = eh.load_manifest_json_for_extension(ext_id);
    let messages = eh.load_messages_for_extension(ext_id);
    let (storage_local, storage_sync) =
        read_ext_storage_file(ext_storage_dir, storage_lock, ext_id);
    let active_tab = tm.active_tab();
    let active_url = active_tab.as_ref().map(|t| t.url.as_str()).unwrap_or("");
    let active_title = active_tab.as_ref().map(|t| t.title.as_str()).unwrap_or("");
    let active_incog = active_tab.as_ref().map(|t| t.is_incognito).unwrap_or(false);
    let options_url = eh
        .options_rel_path_for(ext_id)
        .and_then(|r| resolve_cef_url_for_extension(ext_id, &r, false));
    let popup_url = eh
        .popup_rel_path_for(ext_id)
        .and_then(|r| resolve_cef_url_for_extension(ext_id, &r, true));

    let polyfill = build_extension_polyfill_js(&ExtensionPolyfillContext {
        ext_id,
        ext_base_url: &ext_base,
        manifest: &manifest,
        messages: &messages,
        storage_local: &storage_local,
        storage_sync: &storage_sync,
        active_tab_url: active_url,
        active_tab_title: active_title,
        active_tab_incognito: active_incog,
        options_url: options_url.as_deref(),
        popup_url: popup_url.as_deref(),
        api_base_url: if api_base.is_empty() { None } else { Some(api_base) },
        is_popup: false,
        is_background: true,
    });

    let bg_dir = match &spec {
        BackgroundSpec::ServiceWorker { path, .. } => {
            path.rsplit_once('/').map(|(d, _)| format!("{}/", d)).unwrap_or_default()
        }
        BackgroundSpec::Scripts { paths } => paths
            .first()
            .and_then(|p| p.rsplit_once('/').map(|(d, _)| format!("{}/", d)))
            .unwrap_or_default(),
    };
    let bg_dir_json = serde_json::to_string(&bg_dir).unwrap_or_else(|_| "\"\"".to_string());

    let mut scripts_html = String::new();
    match spec {
        BackgroundSpec::ServiceWorker { path, is_module } => {
            let enc_rel = path
                .split('/')
                .filter(|s| !s.is_empty())
                .map(encode_path_segment)
                .collect::<Vec<_>>()
                .join("/");
            let script_type = if is_module { " type=\"module\"" } else { "" };
            scripts_html.push_str(&format!(
                "<script{} src=\"/ext/{}/{}\"></script>",
                script_type, enc_id, enc_rel
            ));
        }
        BackgroundSpec::Scripts { paths } => {
            for p in paths {
                let enc_rel = p
                    .split('/')
                    .filter(|s| !s.is_empty())
                    .map(encode_path_segment)
                    .collect::<Vec<_>>()
                    .join("/");
                scripts_html.push_str(&format!("<script src=\"/ext/{}/{}\"></script>", enc_id, enc_rel));
            }
        }
    }

    Some(format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><script>window.__kestrelBgDir={};</script><script data-kestrel-polyfill=\"1\">{}</script></head><body>{}</body></html>",
        bg_dir_json, polyfill, scripts_html
    ))
}

fn inject_script_into_html_head(html: &str, script_js: &str) -> String {
    let tag = format!("<script data-kestrel-polyfill=\"1\">{}</script>", script_js);
    let low = html.to_ascii_lowercase();
    if let Some(head_idx) = low.find("<head") {
        if let Some(gt_rel) = low[head_idx..].find('>') {
            let insert_at = head_idx + gt_rel + 1;
            let mut out = String::with_capacity(html.len() + tag.len());
            out.push_str(&html[..insert_at]);
            out.push_str(&tag);
            out.push_str(&html[insert_at..]);
            return out;
        }
    }
    if let Some(html_idx) = low.find("<html") {
        if let Some(gt_rel) = low[html_idx..].find('>') {
            let insert_at = html_idx + gt_rel + 1;
            let mut out = String::with_capacity(html.len() + tag.len() + 13);
            out.push_str(&html[..insert_at]);
            out.push_str("<head>");
            out.push_str(&tag);
            out.push_str("</head>");
            out.push_str(&html[insert_at..]);
            return out;
        }
    }
    if let Some(dt_idx) = low.find("<!doctype") {
        if let Some(gt_rel) = low[dt_idx..].find('>') {
            let insert_at = dt_idx + gt_rel + 1;
            let mut out = String::with_capacity(html.len() + tag.len());
            out.push_str(&html[..insert_at]);
            out.push_str(&tag);
            out.push_str(&html[insert_at..]);
            return out;
        }
    }
    format!("{}{}", tag, html)
}

fn sanitize_storage_id(ext_id: &str) -> String {
    let clean: String = ext_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(96)
        .collect();
    if clean.is_empty() {
        "default".to_string()
    } else {
        clean
    }
}

fn read_ext_storage_file(
    ext_storage_dir: &Path,
    storage_lock: &Mutex<()>,
    ext_id: &str,
) -> (serde_json::Value, serde_json::Value) {
    let _guard = storage_lock.lock().ok();
    let path = ext_storage_dir.join(format!("{}.json", sanitize_storage_id(ext_id)));
    let parsed = fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
    if let Some(serde_json::Value::Object(mut obj)) = parsed {
        let local = obj
            .remove("local")
            .filter(|v| v.is_object())
            .unwrap_or_else(|| serde_json::Value::Object(serde_json::Map::new()));
        let sync = obj
            .remove("sync")
            .filter(|v| v.is_object())
            .unwrap_or_else(|| serde_json::Value::Object(serde_json::Map::new()));
        (local, sync)
    } else {
        (
            serde_json::Value::Object(serde_json::Map::new()),
            serde_json::Value::Object(serde_json::Map::new()),
        )
    }
}

fn update_ext_storage_file(
    ext_storage_dir: &Path,
    storage_lock: &Mutex<()>,
    ext_id: &str,
    req: &ExtStorageUpdateReq,
) -> Option<(&'static str, serde_json::Map<String, serde_json::Value>)> {
    let area_key = match req.area.as_str() {
        "sync" => "sync",
        "local" => "local",
        _ => return None,
    };
    let _guard = storage_lock.lock().ok();
    let _ = fs::create_dir_all(ext_storage_dir);
    let path = ext_storage_dir.join(format!("{}.json", sanitize_storage_id(ext_id)));
    let mut root = fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| match v {
            serde_json::Value::Object(m) => Some(m),
            _ => None,
        })
        .unwrap_or_default();

    let entry = root
        .entry(area_key.to_string())
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    if !entry.is_object() {
        *entry = serde_json::Value::Object(serde_json::Map::new());
    }
    let mut changes = serde_json::Map::new();
    if let serde_json::Value::Object(map) = entry {
        if req.clear {
            for (k, old_v) in map.iter() {
                let mut ch = serde_json::Map::new();
                ch.insert("oldValue".to_string(), old_v.clone());
                changes.insert(k.clone(), serde_json::Value::Object(ch));
            }
            map.clear();
        }
        if let Some(ref rem) = req.remove {
            for k in rem {
                if let Some(old_v) = map.remove(k) {
                    let mut ch = serde_json::Map::new();
                    ch.insert("oldValue".to_string(), old_v);
                    changes.insert(k.clone(), serde_json::Value::Object(ch));
                }
            }
        }
        if let Some(ref set_map) = req.set {
            for (k, v) in set_map {
                let old_opt = map.insert(k.clone(), v.clone());
                let mut ch = serde_json::Map::new();
                if let Some(old_v) = old_opt {
                    ch.insert("oldValue".to_string(), old_v);
                }
                ch.insert("newValue".to_string(), v.clone());
                changes.insert(k.clone(), serde_json::Value::Object(ch));
            }
        }
    }
    if let Ok(json) = serde_json::to_string(&serde_json::Value::Object(root)) {
        let tmp = path.with_extension("json.tmp");
        if fs::write(&tmp, json.as_bytes()).is_ok() {
            let _ = fs::rename(&tmp, &path);
        }
    }
    Some((area_key, changes))
}

fn extract_ext_id_from_referer(header_str: &str) -> Option<String> {
    let referer = header_str.lines().find_map(|line| {
        let (k, v) = line.split_once(':')?;
        if k.eq_ignore_ascii_case("referer") {
            Some(v.trim())
        } else {
            None
        }
    })?;
    let base = WEBUI_BASE_URL.get()?;
    let rest = referer.strip_prefix(&format!("{}/ext/", base))?;
    let raw_id = rest.split('/').next()?;
    let clean = url_decode(raw_id);
    if clean.is_empty() { None } else { Some(clean) }
}

fn mime_for_ext(ext: &str) -> &'static str {
    match ext {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" | "cjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "ico" => "image/x-icon",
        "bmp" => "image/bmp",
        "avif" => "image/avif",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "wasm" => "application/wasm",
        "xml" => "application/xml; charset=utf-8",
        "txt" | "md" => "text/plain; charset=utf-8",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "webm" => "video/webm",
        "mp4" => "video/mp4",
        _ => "application/octet-stream",
    }
}

fn encode_path_segment(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for b in seg.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn write_response(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) {
    let header = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        status,
        content_type,
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn write_private_response(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) {
    let header = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        status,
        content_type,
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn write_json_err(stream: &mut TcpStream, status: &str, msg: &str) {
    let body = serde_json::to_vec(&serde_json::json!({ "error": msg }))
        .unwrap_or_else(|_| br#"{"error":"Request failed"}"#.to_vec());
    write_private_response(stream, status, "application/json", &body);
}

fn header_value<'a>(header_str: &'a str, name: &str) -> Option<&'a str> {
    for line in header_str.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case(name) {
                return Some(v.trim());
            }
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn handle_passwords_api(
    stream: &mut TcpStream,
    method: &str,
    path: &str,
    query_str: &str,
    header_str: &str,
    body: &[u8],
    ps: &PasswordStoreModule,
    ss: &SettingsStoreModule,
    actions: &Mutex<Vec<WebUiAction>>,
) {
    // Reject DNS rebinding & cross-origin requests strictly
    let expected_base = WEBUI_BASE_URL.get().map(|s| s.as_str()).unwrap_or("");
    let expected_host = expected_base.strip_prefix("http://").unwrap_or("127.0.0.1");
    let host_ok = header_value(header_str, "Host")
        .map(|h| h.eq_ignore_ascii_case(expected_host))
        .unwrap_or(false);
    let origin_ok = match header_value(header_str, "Origin") {
        Some(o) => o.eq_ignore_ascii_case(expected_base),
        None => true,
    };
    if !host_ok || !origin_ok {
        write_json_err(stream, "403 Forbidden", "Cross-origin access denied");
        return;
    }
    let token = header_value(header_str, "X-Kestrel-PM-Token").unwrap_or("");
    if !ps.verify_csrf(token) {
        write_json_err(stream, "403 Forbidden", "Invalid vault session token");
        return;
    }

    let mark_dirty = || {
        if let Ok(mut q) = actions.lock() {
            q.push(WebUiAction::UiDirty {
                persist_session: false,
            });
        }
    };

    match (method, path) {
        ("GET", "/api/passwords") => {
            ps.check_auto_lock();
            let status = ps.status();
            let dark_mode = ss.get().dark_mode;
            if status.locked {
                let json = serde_json::to_vec(&serde_json::json!({
                    "darkMode": dark_mode,
                    "status": status,
                    "entries": [],
                    "audit": serde_json::Value::Null
                }))
                .unwrap_or_else(|_| b"{}".to_vec());
                write_private_response(stream, "200 OK", "application/json", &json);
                return;
            }
            let filter = query_param(query_str, "filter").unwrap_or_else(|| "all".to_string());
            let q = query_param(query_str, "q").unwrap_or_default();
            match ps.list_views(false, &q, &filter, None) {
                Ok((entries, audit)) => {
                    let json = serde_json::to_vec(&serde_json::json!({
                        "darkMode": dark_mode,
                        "status": status,
                        "entries": entries,
                        "audit": audit
                    }))
                    .unwrap_or_else(|_| b"{}".to_vec());
                    write_private_response(stream, "200 OK", "application/json", &json);
                }
                Err(e) => write_json_err(stream, "423 Locked", &e),
            }
        }
        ("POST", "/api/passwords/secret") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid request body");
                return;
            };
            let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("");
            match ps.get_entry_secret(id) {
                Ok(e) => {
                    let totp = if !e.totp_secret.is_empty() {
                        generate_totp_now(&e.totp_secret)
                    } else {
                        None
                    };
                    let json = serde_json::to_vec(&serde_json::json!({
                        "id": e.id,
                        "title": e.title,
                        "origin": e.origin,
                        "username": e.username,
                        "password": e.password,
                        "notes": e.notes,
                        "totpSecret": e.totp_secret,
                        "totp": totp,
                        "category": e.category,
                        "tags": e.tags,
                        "favorite": e.favorite,
                        "passwordHistory": e.password_history,
                    }))
                    .unwrap_or_else(|_| b"{}".to_vec());
                    ps.touch_activity();
                    write_private_response(stream, "200 OK", "application/json", &json);
                }
                Err(e) => write_json_err(stream, "404 Not Found", &e),
            }
        }
        ("POST", "/api/passwords/upsert") => {
            let Ok(req) = serde_json::from_slice::<UpsertPasswordInput>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid login payload");
                return;
            };
            match ps.upsert_entry(req) {
                Ok(saved) => {
                    mark_dirty();
                    let json = serde_json::to_vec(&serde_json::json!({ "ok": true, "id": saved.id }))
                        .unwrap_or_else(|_| br#"{"ok":true}"#.to_vec());
                    write_private_response(stream, "200 OK", "application/json", &json);
                }
                Err(e) => write_json_err(stream, "400 Bad Request", &e),
            }
        }
        ("POST", "/api/passwords/delete") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid request body");
                return;
            };
            let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("");
            match ps.delete_entry(id) {
                Ok(_) => {
                    mark_dirty();
                    write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
                }
                Err(e) => write_json_err(stream, "400 Bad Request", &e),
            }
        }
        ("POST", "/api/passwords/generate") => {
            let opts = serde_json::from_slice::<GeneratorOptions>(body).unwrap_or_default();
            let gen = generate_password(&opts);
            let json = serde_json::to_vec(&gen).unwrap_or_else(|_| b"{}".to_vec());
            write_private_response(stream, "200 OK", "application/json", &json);
        }
        ("POST", "/api/passwords/import-csv") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid request body");
                return;
            };
            let csv = v.get("csv").and_then(|x| x.as_str()).unwrap_or("");
            match ps.import_csv(csv) {
                Ok(r) => {
                    mark_dirty();
                    let json = serde_json::to_vec(&r).unwrap_or_else(|_| b"{}".to_vec());
                    write_private_response(stream, "200 OK", "application/json", &json);
                }
                Err(e) => write_json_err(stream, "400 Bad Request", &e),
            }
        }
        ("GET", "/api/passwords/export-csv") => match ps.export_csv() {
            Ok(csv) => {
                let json = serde_json::to_vec(&serde_json::json!({ "csv": csv }))
                    .unwrap_or_else(|_| b"{}".to_vec());
                write_private_response(stream, "200 OK", "application/json", &json);
            }
            Err(e) => write_json_err(stream, "423 Locked", &e),
        },
        ("POST", "/api/passwords/settings") => {
            let Ok(next) = serde_json::from_slice::<VaultSettings>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid settings payload");
                return;
            };
            match ps.update_settings(next) {
                Ok(saved) => {
                    mark_dirty();
                    let json = serde_json::to_vec(&saved).unwrap_or_else(|_| b"{}".to_vec());
                    write_private_response(stream, "200 OK", "application/json", &json);
                }
                Err(e) => write_json_err(stream, "400 Bad Request", &e),
            }
        }
        ("POST", "/api/passwords/never-save") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid request body");
                return;
            };
            let origin = v.get("origin").and_then(|x| x.as_str()).unwrap_or("");
            let add = v.get("add").and_then(|x| x.as_bool()).unwrap_or(true);
            let res = if add {
                ps.add_never_save_origin(origin)
            } else {
                ps.remove_never_save_origin(origin)
            };
            match res {
                Ok(()) => {
                    mark_dirty();
                    write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
                }
                Err(e) => write_json_err(stream, "400 Bad Request", &e),
            }
        }
        ("POST", "/api/passwords/master-password") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid request body");
                return;
            };
            let action = v.get("action").and_then(|x| x.as_str()).unwrap_or("set");
            let cur = v.get("currentPassword").and_then(|x| x.as_str());
            let new_pw = v.get("newPassword").and_then(|x| x.as_str()).unwrap_or("");
            let res = if action == "remove" {
                ps.remove_master_password(cur.unwrap_or(""))
            } else {
                ps.set_master_password(cur, new_pw)
            };
            match res {
                Ok(()) => {
                    mark_dirty();
                    write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
                }
                Err(e) => write_json_err(stream, "400 Bad Request", &e),
            }
        }
        ("POST", "/api/passwords/lock") => {
            ps.lock();
            mark_dirty();
            write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
        }
        ("POST", "/api/passwords/unlock") => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                write_json_err(stream, "400 Bad Request", "Invalid request body");
                return;
            };
            let pw = v.get("masterPassword").and_then(|x| x.as_str()).unwrap_or("");
            match ps.unlock(pw) {
                Ok(()) => {
                    mark_dirty();
                    write_private_response(stream, "200 OK", "application/json", br#"{"ok":true}"#);
                }
                Err(e) => write_json_err(stream, "401 Unauthorized", &e),
            }
        }
        _ => write_json_err(stream, "404 Not Found", "Unknown passwords endpoint"),
    }
}

fn query_param(qs: &str, key: &str) -> Option<String> {
    for pair in qs.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(url_decode(v));
            }
        }
    }
    None
}

fn url_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(b) = u8::from_str_radix(hex, 16) {
                out.push(b);
                i += 3;
                continue;
            }
            out.push(bytes[i]);
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

fn format_rel(unix_secs: u64, now: u64) -> String {
    if unix_secs == 0 || now <= unix_secs {
        return "Just now".to_string();
    }
    let diff = now - unix_secs;
    if diff < 60 {
        "Just now".to_string()
    } else if diff < 3600 {
        format!("{}m ago", diff / 60)
    } else if diff < 86_400 {
        format!("{}h ago", diff / 3600)
    } else {
        format!("{}d ago", diff / 86_400)
    }
}
