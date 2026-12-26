use serde::{Deserialize, Serialize};
use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLock;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::registry::{
    atomic_write_json_file, normalize_site_host, site_host_matches, BrowserModule,
    ModuleDescriptor, ModulePhase, ModuleRegistry, APP_VERSION,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DownloadChunk {
    pub index: u8,
    pub start: i64,
    pub end: i64,
    pub downloaded: i64,
    pub state: String, // "pending" | "active" | "paused" | "done" | "error"
}

impl Default for DownloadChunk {
    fn default() -> Self {
        Self {
            index: 0,
            start: 0,
            end: 0,
            downloaded: 0,
            state: "pending".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DownloadRecord {
    pub id: String,
    pub cef_id: Option<u32>,
    pub filename: String,
    pub url: String,
    pub original_url: String,
    pub save_path: String,
    pub mime_type: String,
    pub total_bytes: i64,
    pub received_bytes: i64,
    pub percent: i32,
    pub speed_bps: i64,
    pub status: String, // "queued" | "in_progress" | "paused" | "completed" | "canceled" | "interrupted"
    pub error_message: String,
    pub started_at_unix: u64,
    pub completed_at_unix: Option<u64>,
    #[serde(skip)]
    pub is_incognito: bool,
    pub mode: String, // "chunked" | "stream" | "cef" | "probing"
    pub connections: u8,
    pub max_connections: u8, // 0 = Auto, 1..=16
    pub supports_range: bool,
    pub chunks: Vec<DownloadChunk>,
    pub part_dir: String,
    pub etag: String,
    pub smart_reason: String,
}

impl Default for DownloadRecord {
    fn default() -> Self {
        Self {
            id: String::new(),
            cef_id: None,
            filename: String::new(),
            url: String::new(),
            original_url: String::new(),
            save_path: String::new(),
            mime_type: String::new(),
            total_bytes: -1,
            received_bytes: 0,
            percent: -1,
            speed_bps: 0,
            status: "in_progress".to_string(),
            error_message: String::new(),
            started_at_unix: now_unix(),
            completed_at_unix: None,
            is_incognito: false,
            mode: String::new(),
            connections: 1,
            max_connections: 0,
            supports_range: false,
            chunks: Vec::new(),
            part_dir: String::new(),
            etag: String::new(),
            smart_reason: String::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct CefDownloadSnapshot {
    pub cef_id: u32,
    pub url: String,
    pub original_url: String,
    pub suggested_name: String,
    pub full_path: String,
    pub mime_type: String,
    pub total_bytes: i64,
    pub received_bytes: i64,
    pub percent: i32,
    pub speed_bps: i64,
    pub is_in_progress: bool,
    pub is_complete: bool,
    pub is_canceled: bool,
    pub is_interrupted: bool,
    pub interrupt_reason: i32,
    pub is_incognito: bool,
}

pub struct DownloadStoreModule {
    storage_file: PathBuf,
    records: RwLock<Vec<DownloadRecord>>,
    cef_id_to_record_id: RwLock<HashMap<u32, String>>,
    paused_cef_ids: RwLock<HashSet<u32>>,
    suppressed_cef_ids: RwLock<HashSet<u32>>,
    last_progress_persist_unix: RwLock<u64>,
    change_epoch: AtomicU64,
}

impl DownloadStoreModule {
    pub fn new(storage_file: PathBuf) -> Self {
        Self {
            storage_file,
            records: RwLock::new(Vec::new()),
            cef_id_to_record_id: RwLock::new(HashMap::new()),
            paused_cef_ids: RwLock::new(HashSet::new()),
            suppressed_cef_ids: RwLock::new(HashSet::new()),
            last_progress_persist_unix: RwLock::new(0),
            change_epoch: AtomicU64::new(1),
        }
    }

    pub fn change_epoch(&self) -> u64 {
        self.change_epoch.load(Ordering::Relaxed)
    }

    fn bump_epoch(&self) {
        self.change_epoch.fetch_add(1, Ordering::Relaxed);
    }

    pub fn list(&self) -> Vec<DownloadRecord> {
        self.records.read().map(|r| r.clone()).unwrap_or_default()
    }

    pub fn get(&self, id: &str) -> Option<DownloadRecord> {
        self.records
            .read()
            .ok()
            .and_then(|r| r.iter().find(|d| d.id == id).cloned())
    }

    pub fn active_count(&self) -> usize {
        self.records
            .read()
            .map(|r| {
                r.iter()
                    .filter(|d| {
                        d.status == "in_progress" || d.status == "paused" || d.status == "queued"
                    })
                    .count()
            })
            .unwrap_or(0)
    }

    pub fn set_cef_paused(&self, cef_id: u32, paused: bool) -> Option<String> {
        if let Ok(mut pset) = self.paused_cef_ids.write() {
            if paused {
                pset.insert(cef_id);
            } else {
                pset.remove(&cef_id);
            }
        }
        let rec_id = self
            .cef_id_to_record_id
            .read()
            .ok()
            .and_then(|m| m.get(&cef_id).cloned())?;
        if let Ok(mut list) = self.records.write() {
            if let Some(rec) = list.iter_mut().find(|d| d.id == rec_id) {
                if rec.status == "in_progress" || rec.status == "paused" {
                    rec.status = if paused {
                        "paused".to_string()
                    } else {
                        "in_progress".to_string()
                    };
                    if paused {
                        rec.speed_bps = 0;
                    }
                }
            }
        }
        self.bump_epoch();
        Some(rec_id)
    }

    pub fn upsert_from_cef(&self, snap: CefDownloadSnapshot) {
        if self
            .suppressed_cef_ids
            .read()
            .map(|s| s.contains(&snap.cef_id))
            .unwrap_or(false)
        {
            return;
        }
        let now = now_unix();
        let rec_id = {
            let mut map = match self.cef_id_to_record_id.write() {
                Ok(m) => m,
                Err(_) => return,
            };
            map.entry(snap.cef_id)
                .or_insert_with(|| uuid::Uuid::new_v4().to_string())
                .clone()
        };

        let is_user_paused = self
            .paused_cef_ids
            .read()
            .map(|p| p.contains(&snap.cef_id))
            .unwrap_or(false);

        let next_status = if snap.is_complete {
            "completed"
        } else if snap.is_canceled {
            "canceled"
        } else if snap.is_interrupted {
            "interrupted"
        } else if is_user_paused {
            "paused"
        } else if snap.is_in_progress {
            "in_progress"
        } else {
            "in_progress"
        };

        if matches!(next_status, "completed" | "canceled" | "interrupted") {
            if let Ok(mut pset) = self.paused_cef_ids.write() {
                pset.remove(&snap.cef_id);
            }
            if let Ok(mut map) = self.cef_id_to_record_id.write() {
                map.remove(&snap.cef_id);
                if map.capacity() > map.len().saturating_mul(2).max(64) {
                    map.shrink_to_fit();
                }
            }
        }

        let resolved_filename = derive_filename(
            &snap.full_path,
            &snap.suggested_name,
            &snap.url,
            &snap.original_url,
        );

        let mut should_persist_now = false;
        let mut is_incog = snap.is_incognito;

        if let Ok(mut list) = self.records.write() {
            if let Some(existing) = list.iter_mut().find(|d| d.id == rec_id) {
                is_incog = existing.is_incognito || snap.is_incognito;
                existing.is_incognito = is_incog;
                existing.cef_id = Some(snap.cef_id);
                if !resolved_filename.is_empty() {
                    existing.filename = resolved_filename;
                }
                if !snap.url.is_empty() {
                    existing.url = snap.url;
                }
                if !snap.original_url.is_empty() {
                    existing.original_url = snap.original_url;
                }
                if !snap.full_path.is_empty() {
                    existing.save_path = snap.full_path;
                }
                if !snap.mime_type.is_empty() {
                    existing.mime_type = snap.mime_type;
                }
                if snap.total_bytes > 0 {
                    existing.total_bytes = snap.total_bytes;
                }
                if snap.received_bytes >= existing.received_bytes || snap.is_complete {
                    existing.received_bytes = snap.received_bytes.max(0);
                }
                if snap.is_complete {
                    existing.percent = 100;
                    if existing.total_bytes <= 0 && existing.received_bytes > 0 {
                        existing.total_bytes = existing.received_bytes;
                    }
                    existing.speed_bps = 0;
                    if existing.completed_at_unix.is_none() {
                        existing.completed_at_unix = Some(now);
                    }
                } else {
                    if snap.percent >= 0 {
                        existing.percent = snap.percent.clamp(0, 100);
                    } else if existing.total_bytes > 0 {
                        existing.percent = ((existing.received_bytes * 100) / existing.total_bytes)
                            .clamp(0, 100) as i32;
                    }
                    existing.speed_bps = if next_status == "in_progress" {
                        snap.speed_bps.max(0)
                    } else {
                        0
                    };
                }
                let prev_status = existing.status.clone();
                existing.status = next_status.to_string();
                if next_status == "interrupted" {
                    existing.error_message = describe_interrupt_reason(snap.interrupt_reason);
                } else if next_status == "completed" || next_status == "in_progress" {
                    existing.error_message.clear();
                }
                if prev_status != existing.status {
                    should_persist_now = true;
                }
            } else {
                let pct = if snap.is_complete {
                    100
                } else if snap.percent >= 0 {
                    snap.percent.clamp(0, 100)
                } else if snap.total_bytes > 0 {
                    ((snap.received_bytes.max(0) * 100) / snap.total_bytes).clamp(0, 100) as i32
                } else {
                    -1
                };
                let rec = DownloadRecord {
                    id: rec_id,
                    cef_id: Some(snap.cef_id),
                    filename: if resolved_filename.is_empty() {
                        "download".to_string()
                    } else {
                        resolved_filename
                    },
                    url: snap.url,
                    original_url: snap.original_url,
                    save_path: snap.full_path,
                    mime_type: snap.mime_type,
                    total_bytes: snap.total_bytes,
                    received_bytes: snap.received_bytes.max(0),
                    percent: pct,
                    speed_bps: if next_status == "in_progress" {
                        snap.speed_bps.max(0)
                    } else {
                        0
                    },
                    status: next_status.to_string(),
                    error_message: if next_status == "interrupted" {
                        describe_interrupt_reason(snap.interrupt_reason)
                    } else {
                        String::new()
                    },
                    started_at_unix: now,
                    completed_at_unix: if snap.is_complete { Some(now) } else { None },
                    is_incognito: snap.is_incognito,
                    mode: "cef".to_string(),
                    connections: 1,
                    max_connections: 1,
                    supports_range: false,
                    chunks: Vec::new(),
                    part_dir: String::new(),
                    etag: String::new(),
                    smart_reason: String::new(),
                };
                list.insert(0, rec);
                if list.len() > 250 {
                    list.truncate(250);
                }
                should_persist_now = true;
            }
        }

        self.bump_epoch();
        if !is_incog {
            if should_persist_now {
                let _ = self.persist();
            } else {
                self.persist_throttled(now);
            }
        }
    }

    pub fn insert_direct_download(&self, rec: DownloadRecord) {
        let is_incog = rec.is_incognito;
        if let Ok(mut list) = self.records.write() {
            list.insert(0, rec);
            if list.len() > 250 {
                list.truncate(250);
            }
        }
        self.bump_epoch();
        if !is_incog {
            let _ = self.persist();
        }
    }

    pub fn update_direct_download<F: FnOnce(&mut DownloadRecord)>(&self, id: &str, updater: F) {
        let mut persist_now = false;
        let mut is_incog = false;
        if let Ok(mut list) = self.records.write() {
            if let Some(rec) = list.iter_mut().find(|d| d.id == id) {
                let prev = rec.status.clone();
                updater(rec);
                is_incog = rec.is_incognito;
                if prev != rec.status {
                    persist_now = true;
                }
            }
        }
        self.bump_epoch();
        if !is_incog {
            if persist_now {
                let _ = self.persist();
            } else {
                self.persist_throttled(now_unix());
            }
        }
    }

    pub fn remove(&self, id: &str) {
        let _ = self.remove_returning(id);
    }

    pub fn remove_returning(&self, id: &str) -> Option<DownloadRecord> {
        let mut removed = None;
        if let Ok(mut list) = self.records.write() {
            if let Some(pos) = list.iter().position(|d| d.id == id) {
                removed = Some(list.remove(pos));
            }
        }
        if let Some(ref rec) = removed {
            if let Some(cef_id) = rec.cef_id {
                if let Ok(mut s) = self.suppressed_cef_ids.write() {
                    if s.len() >= 256 {
                        s.clear();
                        s.shrink_to_fit();
                    }
                    s.insert(cef_id);
                }
                if let Ok(mut p) = self.paused_cef_ids.write() {
                    p.remove(&cef_id);
                }
                if let Ok(mut m) = self.cef_id_to_record_id.write() {
                    m.remove(&cef_id);
                }
            }
            self.bump_epoch();
            let _ = self.persist();
        }
        removed
    }

    pub fn clear_finished(&self) {
        let active_cef_ids: HashSet<u32> = if let Ok(mut list) = self.records.write() {
            list.retain(|d| {
                d.status == "in_progress" || d.status == "paused" || d.status == "queued"
            });
            if list.capacity() > list.len().saturating_mul(2).max(64) {
                list.shrink_to_fit();
            }
            list.iter().filter_map(|d| d.cef_id).collect()
        } else {
            return;
        };
        if let Ok(mut m) = self.cef_id_to_record_id.write() {
            m.retain(|cid, _| active_cef_ids.contains(cid));
            if m.capacity() > m.len().saturating_mul(2).max(64) {
                m.shrink_to_fit();
            }
        }
        if let Ok(mut p) = self.paused_cef_ids.write() {
            p.retain(|cid| active_cef_ids.contains(cid));
        }
        self.bump_epoch();
        let _ = self.persist();
    }

    /// Removes download history records matching the given exact hosts (keeps files on disk).
    pub fn remove_by_hosts(&self, hosts: &[String]) -> usize {
        let targets: HashSet<String> = hosts
            .iter()
            .filter_map(|h| normalize_site_host(h))
            .collect();
        if targets.is_empty() {
            return 0;
        }
        let mut removed = 0usize;
        if let Ok(mut list) = self.records.write() {
            let before = list.len();
            list.retain(|d| {
                d.is_incognito
                    || (!site_host_matches(&d.url, &targets)
                        && !site_host_matches(&d.original_url, &targets))
            });
            removed = before.saturating_sub(list.len());
        }
        if removed > 0 {
            self.bump_epoch();
            let _ = self.persist();
        }
        removed
    }

    fn persist_throttled(&self, now: u64) {
        if let Ok(mut last) = self.last_progress_persist_unix.write() {
            if now.saturating_sub(*last) < 2 {
                return;
            }
            *last = now;
        }
        let _ = self.persist();
    }

    fn persist(&self) -> Result<(), String> {
        let guard = self.records.read().map_err(|_| "Download lock poisoned")?;
        let filtered: Vec<&DownloadRecord> =
            guard.iter().filter(|d| !d.is_incognito).collect();
        atomic_write_json_file(&self.storage_file, &filtered)
    }
}

impl BrowserModule for DownloadStoreModule {
    fn descriptor(&self) -> ModuleDescriptor {
        ModuleDescriptor {
            id: "browser.download_store",
            name: "Download Manager & History Store",
            version: APP_VERSION,
            dependencies: &["core.command_bus"],
            phase: ModulePhase::Initialized,
        }
    }

    fn on_init(&self, _registry: &ModuleRegistry) -> Result<(), String> {
        if self.storage_file.exists() {
            if let Ok(raw) = fs::read_to_string(&self.storage_file) {
                if let Ok(mut parsed) = serde_json::from_str::<Vec<DownloadRecord>>(&raw) {
                    let mut changed = false;
                    for rec in &mut parsed {
                        rec.cef_id = None;
                        rec.speed_bps = 0;
                        if rec.status == "in_progress" || rec.status == "paused" || rec.status == "queued" {
                            if rec.status == "queued" {
                                rec.status = "paused".to_string();
                                rec.error_message = "Queued across browser restart — click Resume to continue.".to_string();
                            } else if rec.mode == "chunked" && rec.supports_range && !rec.part_dir.is_empty() {
                                // Preserve exact chunk progress across restarts so Resume picks up where it left off.
                                rec.status = "paused".to_string();
                                for ch in &mut rec.chunks {
                                    if ch.state == "active" {
                                        ch.state = "paused".to_string();
                                    }
                                }
                                rec.error_message = "Paused across browser restart — click Resume to continue.".to_string();
                            } else {
                                rec.status = "interrupted".to_string();
                                if rec.error_message.is_empty() {
                                    rec.error_message = "Interrupted by browser restart".to_string();
                                }
                            }
                            changed = true;
                        }
                    }
                    if let Ok(mut list) = self.records.write() {
                        *list = parsed;
                    }
                    if changed {
                        let _ = self.persist();
                    }
                }
            }
        }
        Ok(())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn sanitize_filename(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('.');
    let cleaned: String = trimmed
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let final_name = cleaned.trim().to_string();
    if final_name.is_empty() {
        "download".to_string()
    } else {
        final_name
    }
}

pub fn unique_download_path(dir: &Path, suggested_name: &str) -> PathBuf {
    let _ = fs::create_dir_all(dir);
    let safe_name = sanitize_filename(suggested_name);
    let candidate = dir.join(&safe_name);
    if !candidate.exists() {
        return candidate;
    }

    let path_obj = Path::new(&safe_name);
    let stem = path_obj
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("download");
    let ext = path_obj.extension().and_then(|e| e.to_str());

    for n in 1..10_000 {
        let numbered = match ext {
            Some(e) if !e.is_empty() => format!("{} ({}).{}", stem, n, e),
            _ => format!("{} ({})", stem, n),
        };
        let p = dir.join(numbered);
        if !p.exists() {
            return p;
        }
    }
    dir.join(format!(
        "{}_{}",
        stem,
        uuid::Uuid::new_v4().simple()
    ))
}

pub fn filename_from_url(url: &str) -> String {
    let no_frag = url.split('#').next().unwrap_or(url);
    let no_query = no_frag.split('?').next().unwrap_or(no_frag);
    let seg = no_query.rsplit('/').next().unwrap_or("").trim();
    if seg.is_empty() || seg.contains(':') {
        "download".to_string()
    } else {
        sanitize_filename(seg)
    }
}

fn derive_filename(full_path: &str, suggested: &str, url: &str, original_url: &str) -> String {
    if !full_path.trim().is_empty() {
        if let Some(name) = Path::new(full_path)
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.trim().is_empty())
        {
            return name.to_string();
        }
    }
    if !suggested.trim().is_empty() {
        return sanitize_filename(suggested);
    }
    if !url.trim().is_empty() {
        let from_u = filename_from_url(url);
        if from_u != "download" {
            return from_u;
        }
    }
    if !original_url.trim().is_empty() {
        return filename_from_url(original_url);
    }
    "download".to_string()
}

pub fn format_bytes(bytes: i64) -> String {
    if bytes <= 0 {
        return "0 B".to_string();
    }
    let b = bytes as f64;
    if b < 1024.0 {
        format!("{} B", bytes)
    } else if b < 1024.0 * 1024.0 {
        format!("{:.1} KB", b / 1024.0)
    } else if b < 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} MB", b / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", b / (1024.0 * 1024.0 * 1024.0))
    }
}

pub fn format_speed(bps: i64) -> String {
    if bps <= 0 {
        return String::new();
    }
    format!("{}/s", format_bytes(bps))
}

pub fn format_eta(received: i64, total: i64, speed_bps: i64) -> String {
    if speed_bps <= 0 || total <= 0 || received >= total {
        return String::new();
    }
    let secs = (total - received) / speed_bps;
    if secs < 60 {
        format!("{}s left", secs.max(1))
    } else if secs < 3600 {
        format!("{}m {}s left", secs / 60, secs % 60)
    } else {
        format!("{}h {}m left", secs / 3600, (secs % 3600) / 60)
    }
}

pub fn describe_interrupt_reason(code: i32) -> String {
    match code {
        0 => "Download interrupted".to_string(),
        1..=7 => "File save error or insufficient disk space".to_string(),
        20..=27 => "Network connection error".to_string(),
        30..=39 => "Server error or file unavailable".to_string(),
        40 => "Canceled by user".to_string(),
        41 => "Browser closed during download".to_string(),
        50 => "Blocked by download policy".to_string(),
        _ => format!("Interrupted (code {})", code),
    }
}
