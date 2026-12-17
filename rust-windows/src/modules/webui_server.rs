use serde::{Deserialize, Serialize};
use std::any::Any;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::modules::download_store::DownloadStoreModule;
use crate::modules::history_store::{matches_history_filter, HistoryStoreModule};
use crate::modules::settings_store::SettingsStoreModule;
use crate::modules::tab_manager::{derive_tab_title, TabManagerModule};
use crate::registry::{
    internal_url, APP_DISPLAY_NAME, APP_NAME, APP_VERSION, BrowserModule, INTERNAL_SCHEME,
    ModuleDescriptor, ModulePhase, ModuleRegistry,
};

const HISTORY_HTML_TEMPLATE: &str = include_str!("../../assets/webui/history.html");
const GLOBAL_WEBUI_CSS: &str = include_str!("../../assets/webui/theme.css");

#[derive(Debug, Clone)]
pub enum WebUiAction {
    OpenUrl { url: String, new_tab: bool },
    UiDirty { persist_session: bool },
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

static WEBUI_BASE_URL: OnceLock<String> = OnceLock::new();

pub fn is_cef_webui_url(url: &str) -> bool {
    url == internal_url("history")
}

pub fn resolve_cef_url_for_internal(url: &str) -> Option<String> {
    if url == internal_url("history") {
        WEBUI_BASE_URL.get().map(|base| format!("{}/history", base))
    } else {
        None
    }
}

pub struct WebUiServerModule {
    listener_addr: String,
    shutdown: Arc<AtomicBool>,
    actions: Arc<Mutex<Vec<WebUiAction>>>,
    hs: Arc<HistoryStoreModule>,
    tm: Arc<TabManagerModule>,
    ds: Arc<DownloadStoreModule>,
    ss: Arc<SettingsStoreModule>,
}

impl WebUiServerModule {
    pub fn start(
        hs: Arc<HistoryStoreModule>,
        tm: Arc<TabManagerModule>,
        ds: Arc<DownloadStoreModule>,
        ss: Arc<SettingsStoreModule>,
    ) -> Result<Self, String> {
        let listener =
            TcpListener::bind("127.0.0.1:0").map_err(|e| format!("WebUI bind failed: {}", e))?;
        let addr = listener
            .local_addr()
            .map_err(|e| format!("WebUI addr failed: {}", e))?;
        let listener_addr = addr.to_string();
        let base_url = format!("http://{}", listener_addr);
        let _ = WEBUI_BASE_URL.set(base_url);
        let shutdown = Arc::new(AtomicBool::new(false));
        let actions = Arc::new(Mutex::new(Vec::new()));

        let sd = shutdown.clone();
        let act = actions.clone();
        let hs_c = hs.clone();
        let tm_c = tm.clone();
        let ds_c = ds.clone();
        let ss_c = ss.clone();

        std::thread::Builder::new()
            .name("kestrel-webui".to_string())
            .spawn(move || {
                for stream_res in listener.incoming() {
                    if sd.load(Ordering::Relaxed) {
                        break;
                    }
                    if let Ok(stream) = stream_res {
                        let act2 = act.clone();
                        let hs2 = hs_c.clone();
                        let tm2 = tm_c.clone();
                        let ds2 = ds_c.clone();
                        let ss2 = ss_c.clone();
                        std::thread::spawn(move || {
                            handle_connection(stream, &act2, &hs2, &tm2, &ds2, &ss2);
                        });
                    }
                }
            })
            .map_err(|e| format!("WebUI thread failed: {}", e))?;

        Ok(Self {
            listener_addr,
            shutdown,
            actions,
            hs,
            tm,
            ds,
            ss,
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
            name: "Hybrid Local WebUI Server",
            version: APP_VERSION,
            dependencies: &[
                "browser.history_store",
                "browser.tab_manager",
                "browser.download_store",
                "browser.settings_store",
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
        let _ = (&self.hs, &self.tm, &self.ds, &self.ss);
        Ok(())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn handle_connection(
    mut stream: TcpStream,
    actions: &Mutex<Vec<WebUiAction>>,
    hs: &HistoryStoreModule,
    tm: &TabManagerModule,
    ds: &DownloadStoreModule,
    ss: &SettingsStoreModule,
) {
    let mut buf = [0u8; 4096];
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
        .min(512 * 1024);
    while raw.len() < header_end + content_len {
        let mut extra = [0u8; 2048];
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
        _ => {
            write_response(&mut stream, "404 Not Found", "text/plain", b"Not Found");
        }
    }
}

fn write_response(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) {
    let header = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        status,
        content_type,
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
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
