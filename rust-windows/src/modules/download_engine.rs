// Multi-connection IDM-style chunked download engine for Kestrel Browser.
// Uses only existing free/open-source crates (`ureq` + `std::thread` + `std::fs`).
// Automatically probes HTTP Range support and seamlessly falls back to single-stream
// downloading when a server does not support partial content (206) or Content-Length.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::modules::download_store::{
    filename_from_url, format_bytes, format_speed, now_unix, sanitize_filename,
    unique_download_path, DownloadChunk, DownloadRecord, DownloadStoreModule,
};

pub const MIN_CHUNK_BYTES: i64 = 128 * 1024; // Avoid tiny chunks (< 128 KB)
pub const MIN_SPLIT_BYTES: i64 = 1024 * 1024; // Only split chunks with >= 1 MB left
const SPLIT_MARGIN_BYTES: i64 = 256 * 1024; // Safety buffer ahead of live writer cursor
const SMALL_FILE_FAST_TRACK_BYTES: i64 = 4 * 1024 * 1024; // Small files (< 4 MB) bypass busy queues
const MAX_FAST_TRACK_SLOTS: usize = 6;
pub const IO_BUFFER_BYTES: usize = 64 * 1024; // 64 KB buffer per worker thread
pub const MAX_CHUNK_RETRIES: u32 = 4;
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) KestrelBrowser/0.1";

pub const CHUNK_STATE_PENDING: &str = "pending";
pub const CHUNK_STATE_ACTIVE: &str = "active";
pub const CHUNK_STATE_PAUSED: &str = "paused";
pub const CHUNK_STATE_DONE: &str = "done";
pub const CHUNK_STATE_ERROR: &str = "error";

#[derive(Clone)]
pub struct DownloadControl {
    pub paused: Arc<AtomicBool>,
    pub canceled: Arc<AtomicBool>,
    pub bypass_queue: Arc<AtomicBool>,
}

impl DownloadControl {
    pub fn new() -> Self {
        Self {
            paused: Arc::new(AtomicBool::new(false)),
            canceled: Arc::new(AtomicBool::new(false)),
            bypass_queue: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl Default for DownloadControl {
    fn default() -> Self {
        Self::new()
    }
}

pub type DownloadControlMap = Arc<Mutex<HashMap<String, DownloadControl>>>;

#[derive(Debug, Clone)]
pub struct NetworkSnapshot {
    pub speed_bps: i64,
    pub speed_label: String,
    pub rtt_ms: u64,
    pub tier_id: &'static str,
    pub tier_label: &'static str,
    pub active_files: usize,
    pub parallel_limit: usize,
}

#[derive(Default)]
struct SpeedState {
    active_samples: HashMap<String, i64>,
    ewma_speed_bps: f64,
    last_rtt_ms: u64,
    active_file_slots: usize,
}

pub struct NetworkSpeedEstimator {
    state: Mutex<SpeedState>,
    slot_cv: Condvar,
}

impl NetworkSpeedEstimator {
    fn new() -> Self {
        Self {
            state: Mutex::new(SpeedState::default()),
            slot_cv: Condvar::new(),
        }
    }

    fn effective_speed_locked(st: &SpeedState) -> i64 {
        let live_sum: i64 = st.active_samples.values().copied().sum();
        if live_sum > 0 {
            live_sum.max(st.ewma_speed_bps.round() as i64)
        } else {
            st.ewma_speed_bps.round().max(0.0) as i64
        }
    }

    pub fn record_download_speed(&self, dl_id: &str, speed_bps: i64) {
        if speed_bps < 0 {
            return;
        }
        if let Ok(mut st) = self.state.lock() {
            if speed_bps > 0 {
                st.active_samples.insert(dl_id.to_string(), speed_bps);
                let live_sum: i64 = st.active_samples.values().copied().sum();
                let sample = live_sum as f64;
                if st.ewma_speed_bps <= 1.0 {
                    st.ewma_speed_bps = sample;
                } else {
                    st.ewma_speed_bps = st.ewma_speed_bps * 0.7 + sample * 0.3;
                }
            }
        }
    }

    pub fn clear_download_speed(&self, dl_id: &str) {
        if let Ok(mut st) = self.state.lock() {
            st.active_samples.remove(dl_id);
        }
    }

    pub fn record_probe_rtt(&self, rtt_ms: u64) {
        let clamped = rtt_ms.clamp(1, 15_000);
        if let Ok(mut st) = self.state.lock() {
            if st.last_rtt_ms == 0 {
                st.last_rtt_ms = clamped;
            } else {
                st.last_rtt_ms = ((st.last_rtt_ms as f64) * 0.65 + (clamped as f64) * 0.35).round() as u64;
            }
        }
    }

    pub fn notify(&self) {
        self.slot_cv.notify_all();
    }

    pub fn snapshot(&self, max_parallel_override: u8, smart_enabled: bool) -> NetworkSnapshot {
        let (speed_bps, rtt_ms, active_files) = self
            .state
            .lock()
            .map(|st| (Self::effective_speed_locked(&st), st.last_rtt_ms, st.active_file_slots))
            .unwrap_or((0, 0, 0));
        let (tier_id, tier_label) = classify_network_tier(speed_bps, rtt_ms);
        let parallel_limit =
            resolve_parallel_file_limit(max_parallel_override, smart_enabled, speed_bps, rtt_ms);
        let speed_label = if speed_bps > 0 {
            format_speed(speed_bps)
        } else {
            "Auto".to_string()
        };
        NetworkSnapshot {
            speed_bps,
            speed_label,
            rtt_ms,
            tier_id,
            tier_label,
            active_files,
            parallel_limit,
        }
    }

    fn release_slot(&self) {
        if let Ok(mut st) = self.state.lock() {
            st.active_file_slots = st.active_file_slots.saturating_sub(1);
        }
        self.slot_cv.notify_all();
    }
}

struct DownloadSlotGuard;

impl Drop for DownloadSlotGuard {
    fn drop(&mut self) {
        network_estimator().release_slot();
    }
}

pub fn network_estimator() -> &'static NetworkSpeedEstimator {
    static ESTIMATOR: OnceLock<NetworkSpeedEstimator> = OnceLock::new();
    ESTIMATOR.get_or_init(NetworkSpeedEstimator::new)
}

pub fn notify_download_queue() {
    network_estimator().notify();
}

pub fn network_snapshot(max_parallel_override: u8, smart_enabled: bool) -> NetworkSnapshot {
    network_estimator().snapshot(max_parallel_override, smart_enabled)
}

pub fn classify_network_tier(speed_bps: i64, rtt_ms: u64) -> (&'static str, &'static str) {
    if speed_bps <= 0 {
        if rtt_ms >= 900 {
            return ("slow", "High Latency");
        }
        return ("unknown", "Measuring");
    }
    if speed_bps < 512 * 1024 {
        ("slow", "Slow")
    } else if speed_bps < 3 * 1024 * 1024 {
        ("moderate", "Standard")
    } else if speed_bps < 15 * 1024 * 1024 {
        ("fast", "Fast")
    } else {
        ("gigabit", "Ultra")
    }
}

pub fn resolve_parallel_file_limit(
    user_override: u8,
    smart_enabled: bool,
    speed_bps: i64,
    rtt_ms: u64,
) -> usize {
    if user_override > 0 {
        return (user_override as usize).clamp(1, 6);
    }
    if !smart_enabled {
        return 3;
    }
    match classify_network_tier(speed_bps, rtt_ms).0 {
        "slow" => 1,
        "moderate" => 2,
        "fast" => 3,
        "gigabit" => 5,
        _ => 2, // Balanced default until first throughput sample arrives
    }
}

fn acquire_download_slot(
    dl_id: &str,
    total_bytes: i64,
    smart_enabled: bool,
    max_parallel_files: u8,
    ctrl: &DownloadControl,
    ds: &Arc<DownloadStoreModule>,
) -> Option<DownloadSlotGuard> {
    let est = network_estimator();
    let is_small_fast_track = total_bytes > 0 && total_bytes <= SMALL_FILE_FAST_TRACK_BYTES;
    let mut marked_queued = false;
    let mut last_queued_msg = String::new();

    let mut st = est.state.lock().ok()?;
    loop {
        if ctrl.canceled.load(Ordering::Relaxed) || ctrl.paused.load(Ordering::Relaxed) {
            return None;
        }
        let speed_bps = NetworkSpeedEstimator::effective_speed_locked(&st);
        let rtt_ms = st.last_rtt_ms;
        let base_limit =
            resolve_parallel_file_limit(max_parallel_files, smart_enabled, speed_bps, rtt_ms);
        let effective_limit = if smart_enabled && is_small_fast_track && max_parallel_files == 0 {
            (base_limit + 1).min(MAX_FAST_TRACK_SLOTS)
        } else {
            base_limit
        };

        if ctrl.bypass_queue.load(Ordering::Relaxed) || st.active_file_slots < effective_limit {
            st.active_file_slots += 1;
            return Some(DownloadSlotGuard);
        }

        let (_, tier_label) = classify_network_tier(speed_bps, rtt_ms);
        let reason = format!(
            "Queued · {}/{} active ({} link)",
            st.active_file_slots, effective_limit, tier_label
        );
        let active_now = st.active_file_slots;
        drop(st);

        if !marked_queued || reason != last_queued_msg {
            marked_queued = true;
            last_queued_msg = reason.clone();
            ds.update_direct_download(dl_id, |rec| {
                rec.status = "queued".to_string();
                rec.speed_bps = 0;
                rec.smart_reason = reason.clone();
            });
            let _ = active_now;
        }

        let guard = est.state.lock().ok()?;
        let (waited, _) = est
            .slot_cv
            .wait_timeout(guard, Duration::from_millis(600))
            .ok()?;
        st = waited;
    }
}

#[derive(Debug, Clone)]
pub struct ProbeResult {
    pub final_url: String,
    pub status: u16,
    pub supports_range: bool,
    pub total_bytes: i64,
    pub mime_type: String,
    pub suggested_name: String,
    pub etag: String,
}

fn build_http_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(12))
        .timeout_read(Duration::from_secs(30))
        .redirects(10)
        .build()
}

pub fn parse_content_disposition_filename(header: &str) -> Option<String> {
    for part in header.split(';') {
        let trimmed = part.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("filename*=") {
            if let Some(rest) = trimmed.split_once("''").map(|(_, r)| r) {
                let clean = rest.trim().trim_matches('"');
                if !clean.is_empty() {
                    return Some(sanitize_filename(clean));
                }
            }
        } else if lower.starts_with("filename=") {
            let raw_val = trimmed[9..].trim().trim_matches('"').trim_matches('\'');
            if !raw_val.is_empty() {
                return Some(sanitize_filename(raw_val));
            }
        }
    }
    None
}

fn parse_content_range_total(header: &str) -> Option<i64> {
    // Expected format: "bytes 0-0/123456" or "bytes 0-0/*"
    let trimmed = header.trim();
    let (_, total_part) = trimmed.rsplit_once('/')?;
    let total_str = total_part.trim();
    if total_str == "*" {
        return None;
    }
    total_str.parse::<i64>().ok().filter(|&n| n > 0)
}

pub fn clamp_requested_connections(requested: u8) -> u8 {
    match requested {
        0 => 0, // Auto
        1 => 1,
        2..=16 => requested,
        _ => 16,
    }
}

/// Smart adaptive connection count based on file size, Range support, measured link speed, and RTT.
pub fn resolve_smart_connections(
    total_bytes: i64,
    supports_range: bool,
    auto_chunk: bool,
    requested: u8,
    speed_bps: i64,
    rtt_ms: u64,
) -> (u8, String) {
    let req = clamp_requested_connections(requested);
    if !supports_range || total_bytes <= 0 {
        return (1, "1x stream (server lacks Range)".to_string());
    }
    if req == 1 {
        return (1, "1x stream (manual)".to_string());
    }
    let max_by_size = (total_bytes / MIN_CHUNK_BYTES).max(1).min(16) as u8;
    let size_lbl = format_bytes(total_bytes);
    if req > 1 {
        let chosen = req.min(max_by_size).max(1);
        return (chosen, format!("{}x chunks (manual · {})", chosen, size_lbl));
    }
    if !auto_chunk {
        return (1, "1x stream (Auto Chunk off)".to_string());
    }

    let (tier_id, tier_label) = classify_network_tier(speed_bps, rtt_ms);
    let mut target: u8 = if total_bytes < 256 * 1024 {
        1
    } else if total_bytes < 1024 * 1024 {
        if tier_id == "slow" { 1 } else { 2 }
    } else if total_bytes < 8 * 1024 * 1024 {
        match tier_id {
            "slow" => 2,
            "moderate" => 3,
            _ => 4,
        }
    } else if total_bytes < 64 * 1024 * 1024 {
        match tier_id {
            "slow" => 2,
            "moderate" => 4,
            "unknown" => 6,
            _ => 8,
        }
    } else if total_bytes < 512 * 1024 * 1024 {
        match tier_id {
            "slow" => 3,
            "moderate" => 6,
            "unknown" => 8,
            "fast" => 10,
            _ => 12,
        }
    } else {
        match tier_id {
            "slow" => 4,
            "moderate" => 8,
            "unknown" => 10,
            "fast" => 12,
            _ => 16,
        }
    };

    // High-latency links benefit from one extra stream on larger files to fill BDP.
    if rtt_ms >= 500 && total_bytes >= 8 * 1024 * 1024 && target < 12 {
        target += 1;
    }

    let chosen = target.min(max_by_size).max(1);
    let reason = if speed_bps > 0 {
        format!(
            "Smart {}x · {} ({} · {})",
            chosen,
            tier_label,
            format_speed(speed_bps),
            size_lbl
        )
    } else {
        format!("Smart {}x · {} (auto-scaling)", chosen, size_lbl)
    };
    (chosen, reason)
}

pub fn resolve_optimal_connections(
    total_bytes: i64,
    supports_range: bool,
    auto_chunk: bool,
    requested: u8,
) -> u8 {
    let snap = network_snapshot(0, true);
    resolve_smart_connections(
        total_bytes,
        supports_range,
        auto_chunk,
        requested,
        snap.speed_bps,
        snap.rtt_ms,
    )
    .0
}

pub fn build_chunks(total_bytes: i64, connections: u8) -> Vec<DownloadChunk> {
    let n = (connections as i64).max(1).min(16);
    if total_bytes <= 0 || n <= 1 {
        return vec![DownloadChunk {
            index: 0,
            start: 0,
            end: (total_bytes - 1).max(0),
            downloaded: 0,
            state: CHUNK_STATE_PENDING.to_string(),
        }];
    }
    let base = total_bytes / n;
    let rem = total_bytes % n;
    let mut chunks = Vec::with_capacity(n as usize);
    let mut offset = 0i64;
    for i in 0..n {
        let len = base + if i < rem { 1 } else { 0 };
        let end = offset + len - 1;
        chunks.push(DownloadChunk {
            index: i as u8,
            start: offset,
            end,
            downloaded: 0,
            state: CHUNK_STATE_PENDING.to_string(),
        });
        offset = end + 1;
    }
    chunks
}

pub fn part_dir_for_download(save_dir: &Path, dl_id: &str) -> PathBuf {
    save_dir.join(".kestrel-parts").join(dl_id)
}

fn chunk_file_path(part_dir: &Path, index: u8) -> PathBuf {
    part_dir.join(format!("chunk_{:02}.part", index))
}

fn stream_file_path(part_dir: &Path) -> PathBuf {
    part_dir.join("stream.part")
}

pub fn cleanup_part_dir(part_dir_str: &str) {
    let trimmed = part_dir_str.trim();
    if trimmed.is_empty() {
        return;
    }
    let p = Path::new(trimmed);
    if p.exists() {
        let _ = fs::remove_dir_all(p);
    }
    // Remove parent `.kestrel-parts` folder silently when empty.
    if let Some(parent) = p.parent() {
        if parent.file_name().and_then(|n| n.to_str()) == Some(".kestrel-parts") {
            let _ = fs::remove_dir(parent);
        }
    }
}

/// Probes the remote URL using `Range: bytes=0-0` to accurately detect HTTP 206 support,
/// exact total size, final redirect URL, ETag, and suggested filename.
pub fn probe_url(agent: &ureq::Agent, url: &str) -> Result<ProbeResult, String> {
    let started = Instant::now();
    let resp = agent
        .get(url)
        .set("User-Agent", USER_AGENT)
        .set("Range", "bytes=0-0")
        .set("Accept-Encoding", "identity")
        .call();

    match resp {
        Ok(r) => {
            network_estimator().record_probe_rtt(started.elapsed().as_millis() as u64);
            let status = r.status();
            let final_url = r.get_url().to_string();
            let mime_type = r
                .header("content-type")
                .map(|s| s.split(';').next().unwrap_or("").trim().to_string())
                .unwrap_or_default();
            let suggested_name = r
                .header("content-disposition")
                .and_then(parse_content_disposition_filename)
                .unwrap_or_else(|| filename_from_url(&final_url));
            let etag = r
                .header("etag")
                .or_else(|| r.header("last-modified"))
                .map(|s| s.trim().to_string())
                .unwrap_or_default();

            let (supports_range, total_bytes) = if status == 206 {
                let total = r
                    .header("content-range")
                    .and_then(parse_content_range_total)
                    .unwrap_or(-1);
                (total > 0, total)
            } else {
                let total = r
                    .header("content-length")
                    .and_then(|v| v.trim().parse::<i64>().ok())
                    .filter(|&n| n > 0)
                    .unwrap_or(-1);
                (false, total)
            };
            // Drop reader promptly so probe connection closes immediately.
            drop(r.into_reader());
            Ok(ProbeResult {
                final_url,
                status,
                supports_range,
                total_bytes,
                mime_type,
                suggested_name,
                etag,
            })
        }
        Err(ureq::Error::Status(416, _)) | Err(ureq::Error::Status(405, _)) => {
            // Some servers reject Range: bytes=0-0; fall back to normal GET metadata check.
            let r = agent
                .get(url)
                .set("User-Agent", USER_AGENT)
                .set("Accept-Encoding", "identity")
                .call()
                .map_err(|e| format!("Network error: {}", e))?;
            let status = r.status();
            let final_url = r.get_url().to_string();
            let mime_type = r
                .header("content-type")
                .map(|s| s.split(';').next().unwrap_or("").trim().to_string())
                .unwrap_or_default();
            let suggested_name = r
                .header("content-disposition")
                .and_then(parse_content_disposition_filename)
                .unwrap_or_else(|| filename_from_url(&final_url));
            let total_bytes = r
                .header("content-length")
                .and_then(|v| v.trim().parse::<i64>().ok())
                .filter(|&n| n > 0)
                .unwrap_or(-1);
            let etag = r
                .header("etag")
                .or_else(|| r.header("last-modified"))
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            drop(r.into_reader());
            Ok(ProbeResult {
                final_url,
                status,
                supports_range: false,
                total_bytes,
                mime_type,
                suggested_name,
                etag,
            })
        }
        Err(ureq::Error::Status(code, _)) => Err(format!("Server returned HTTP {}", code)),
        Err(e) => Err(format!("Network error: {}", e)),
    }
}

/// Starts or resumes a smart multi-connection chunked download (auto-adjusting parallelism
/// according to measured internet speed and file size, and falling back to single-stream
/// if the server does not support Range requests or omits Content-Length).
#[allow(clippy::too_many_arguments)]
pub fn spawn_managed_download(
    url: String,
    save_dir: PathBuf,
    is_incognito: bool,
    auto_chunk: bool,
    requested_connections: u8,
    smart_parallel: bool,
    max_parallel_files: u8,
    resume_record: Option<DownloadRecord>,
    ds: Arc<DownloadStoreModule>,
    controls: DownloadControlMap,
) -> String {
    let req_conns = clamp_requested_connections(requested_connections);
    let is_resume = resume_record.is_some();
    let dl_id = resume_record
        .as_ref()
        .map(|r| r.id.clone())
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let part_dir = resume_record
        .as_ref()
        .filter(|r| !r.part_dir.trim().is_empty())
        .map(|r| PathBuf::from(&r.part_dir))
        .unwrap_or_else(|| part_dir_for_download(&save_dir, &dl_id));

    let ctrl = DownloadControl::new();
    if let Ok(mut map) = controls.lock() {
        map.insert(dl_id.clone(), ctrl.clone());
    }

    if let Some(prev) = resume_record.as_ref() {
        ds.update_direct_download(&dl_id, |rec| {
            rec.status = "in_progress".to_string();
            rec.speed_bps = 0;
            rec.error_message.clear();
            rec.max_connections = req_conns;
            rec.part_dir = part_dir.to_string_lossy().to_string();
            let _ = prev;
        });
    } else {
        ds.insert_direct_download(DownloadRecord {
            id: dl_id.clone(),
            cef_id: None,
            filename: filename_from_url(&url),
            url: url.clone(),
            original_url: url.clone(),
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
            is_incognito,
            mode: "probing".to_string(),
            connections: 1,
            max_connections: req_conns,
            supports_range: false,
            chunks: Vec::new(),
            part_dir: part_dir.to_string_lossy().to_string(),
            etag: String::new(),
            smart_reason: "Probing server & link speed...".to_string(),
        });
    }

    let dl_id_thread = dl_id.clone();
    std::thread::spawn(move || {
        let agent = build_http_agent();
        let outcome = run_managed_download(
            &agent,
            &dl_id_thread,
            &url,
            &save_dir,
            &part_dir,
            auto_chunk,
            req_conns,
            smart_parallel,
            max_parallel_files,
            is_resume,
            resume_record,
            &ctrl,
            &ds,
        );

        network_estimator().clear_download_speed(&dl_id_thread);

        match outcome {
            Ok(final_state) => {
                if final_state == "canceled" {
                    cleanup_part_dir(&part_dir.to_string_lossy());
                    ds.update_direct_download(&dl_id_thread, |rec| {
                        rec.status = "canceled".to_string();
                        rec.speed_bps = 0;
                        rec.error_message = "Canceled by user".to_string();
                    });
                }
            }
            Err(err_msg) => {
                ds.update_direct_download(&dl_id_thread, |rec| {
                    rec.status = "interrupted".to_string();
                    rec.speed_bps = 0;
                    rec.error_message = err_msg;
                });
            }
        }

        if let Ok(mut map) = controls.lock() {
            map.remove(&dl_id_thread);
        }
        network_estimator().notify();
    });

    dl_id
}

#[allow(clippy::too_many_arguments)]
fn run_managed_download(
    agent: &ureq::Agent,
    dl_id: &str,
    url: &str,
    save_dir: &Path,
    part_dir: &Path,
    auto_chunk: bool,
    req_conns: u8,
    smart_parallel: bool,
    max_parallel_files: u8,
    is_resume: bool,
    resume_record: Option<DownloadRecord>,
    ctrl: &DownloadControl,
    ds: &Arc<DownloadStoreModule>,
) -> Result<&'static str, String> {
    if ctrl.canceled.load(Ordering::Relaxed) {
        return Ok("canceled");
    }

    fs::create_dir_all(save_dir).map_err(|e| format!("Cannot create folder: {}", e))?;
    fs::create_dir_all(part_dir).map_err(|e| format!("Cannot create temp folder: {}", e))?;

    let probe = probe_url(agent, url)?;
    if ctrl.canceled.load(Ordering::Relaxed) {
        return Ok("canceled");
    }

    let save_path = resume_record
        .as_ref()
        .filter(|r| !r.save_path.trim().is_empty())
        .map(|r| PathBuf::from(&r.save_path))
        .unwrap_or_else(|| unique_download_path(save_dir, &probe.suggested_name));
    let display_name = save_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&probe.suggested_name)
        .to_string();

    // Wait for a parallel download slot based on measured internet speed & file size.
    ds.update_direct_download(dl_id, |rec| {
        rec.filename = display_name.clone();
        rec.url = probe.final_url.clone();
        rec.save_path = save_path.to_string_lossy().to_string();
        rec.mime_type = probe.mime_type.clone();
        rec.total_bytes = probe.total_bytes;
        rec.supports_range = probe.supports_range;
        rec.etag = probe.etag.clone();
    });

    let Some(_slot_guard) = acquire_download_slot(
        dl_id,
        probe.total_bytes,
        smart_parallel,
        max_parallel_files,
        ctrl,
        ds,
    ) else {
        if ctrl.canceled.load(Ordering::Relaxed) {
            return Ok("canceled");
        }
        ds.update_direct_download(dl_id, |rec| {
            rec.status = "paused".to_string();
            rec.speed_bps = 0;
        });
        return Ok("paused");
    };

    // Verify if existing chunks can be resumed safely (ETag & total size must match).
    let can_resume_chunks = is_resume
        && probe.supports_range
        && resume_record
            .as_ref()
            .map(|r| {
                r.mode == "chunked"
                    && !r.chunks.is_empty()
                    && r.total_bytes == probe.total_bytes
                    && (r.etag.is_empty() || probe.etag.is_empty() || r.etag == probe.etag)
            })
            .unwrap_or(false);

    let net_snap = network_snapshot(max_parallel_files, smart_parallel);
    let (use_chunked, connections, mut chunks, smart_reason) = if can_resume_chunks {
        let mut prev_chunks = resume_record
            .as_ref()
            .map(|r| r.chunks.clone())
            .unwrap_or_default();
        prev_chunks.sort_by_key(|c| c.start);
        // Clamp downloaded offsets to actual `.part` file sizes on disk and truncate any overshoot.
        for ch in &mut prev_chunks {
            let p = chunk_file_path(part_dir, ch.index);
            let expected_len = (ch.end - ch.start + 1).max(0);
            let actual = fs::metadata(&p).map(|m| m.len() as i64).unwrap_or(0);
            if actual > expected_len {
                if let Ok(f) = OpenOptions::new().write(true).open(&p) {
                    let _ = f.set_len(expected_len as u64);
                }
            }
            ch.downloaded = actual.clamp(0, expected_len);
            ch.state = if ch.downloaded >= expected_len {
                CHUNK_STATE_DONE.to_string()
            } else {
                CHUNK_STATE_PENDING.to_string()
            };
        }
        let n = prev_chunks.len().max(1).min(16) as u8;
        let reason = format!(
            "Resumed {}x chunks ({})",
            n,
            format_bytes(probe.total_bytes)
        );
        (n > 1, n, prev_chunks, reason)
    } else {
        let (conns, reason) = resolve_smart_connections(
            probe.total_bytes,
            probe.supports_range,
            auto_chunk,
            req_conns,
            if smart_parallel { net_snap.speed_bps } else { 0 },
            if smart_parallel { net_snap.rtt_ms } else { 0 },
        );
        if conns > 1 {
            // Fresh multi-chunk layout — clear any stale part files.
            if let Ok(entries) = fs::read_dir(part_dir) {
                for entry in entries.flatten() {
                    let _ = fs::remove_file(entry.path());
                }
            }
            (true, conns, build_chunks(probe.total_bytes, conns), reason)
        } else {
            (false, 1, Vec::new(), reason)
        }
    };

    let mode_label = if use_chunked { "chunked" } else { "stream" };
    let initial_received: i64 = if use_chunked {
        chunks.iter().map(|c| c.downloaded).sum()
    } else if is_resume && probe.supports_range {
        fs::metadata(stream_file_path(part_dir))
            .map(|m| m.len() as i64)
            .unwrap_or(0)
    } else {
        0
    };
    let initial_pct = if probe.total_bytes > 0 {
        ((initial_received * 100) / probe.total_bytes).clamp(0, 100) as i32
    } else {
        -1
    };

    ds.update_direct_download(dl_id, |rec| {
        rec.filename = display_name.clone();
        rec.url = probe.final_url.clone();
        rec.save_path = save_path.to_string_lossy().to_string();
        rec.mime_type = probe.mime_type.clone();
        rec.total_bytes = probe.total_bytes;
        rec.received_bytes = initial_received;
        rec.percent = initial_pct;
        rec.mode = mode_label.to_string();
        rec.connections = connections;
        rec.supports_range = probe.supports_range;
        rec.chunks = chunks.clone();
        rec.part_dir = part_dir.to_string_lossy().to_string();
        rec.etag = probe.etag.clone();
        rec.status = "in_progress".to_string();
        rec.smart_reason = smart_reason.clone();
        rec.error_message.clear();
    });

    let smart_scale = smart_parallel && auto_chunk && req_conns == 0;

    if use_chunked {
        let chunk_res = run_parallel_chunks(
            agent,
            dl_id,
            &probe.final_url,
            &save_path,
            part_dir,
            probe.total_bytes,
            &mut chunks,
            smart_scale,
            ctrl,
            ds,
        );
        match chunk_res {
            Ok("fallback_stream") => {
                // Server refused parallel 206 mid-flight — auto-adjust seamlessly to single stream!
                ds.update_direct_download(dl_id, |rec| {
                    rec.mode = "stream".to_string();
                    rec.connections = 1;
                    rec.chunks.clear();
                    rec.smart_reason = "Auto fallback to 1x stream (server limited Range)".to_string();
                });
                run_single_stream(
                    agent,
                    dl_id,
                    &probe.final_url,
                    &save_path,
                    part_dir,
                    probe.total_bytes,
                    false,
                    false,
                    ctrl,
                    ds,
                )
            }
            other => other,
        }
    } else {
        run_single_stream(
            agent,
            dl_id,
            &probe.final_url,
            &save_path,
            part_dir,
            probe.total_bytes,
            probe.supports_range,
            is_resume && probe.supports_range,
            ctrl,
            ds,
        )
    }
}

struct SharedChunkProgress {
    start: i64,
    end: AtomicI64,
    downloaded: AtomicI64,
    state: AtomicU8, // 0=pending, 1=active, 2=paused, 3=done, 4=error
}

#[allow(clippy::too_many_arguments)]
fn spawn_chunk_worker(
    agent: ureq::Agent,
    url: String,
    part_path: PathBuf,
    chunk_num: usize,
    slot: Arc<SharedChunkProgress>,
    ctrl: DownloadControl,
    reject_flag: Arc<AtomicBool>,
    err_slot: Arc<Mutex<Option<String>>>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let start = slot.start;
        let mut offset = slot.downloaded.load(Ordering::Relaxed);
        let mut retries = 0u32;
        let mut buf = vec![0u8; IO_BUFFER_BYTES];

        loop {
            let cur_end = slot.end.load(Ordering::Acquire);
            let expected_len = (cur_end - start + 1).max(0);
            if offset >= expected_len {
                slot.downloaded.store(expected_len, Ordering::Relaxed);
                slot.state.store(3, Ordering::Relaxed);
                return;
            }
            if ctrl.canceled.load(Ordering::Relaxed)
                || reject_flag.load(Ordering::Relaxed)
                || ctrl.paused.load(Ordering::Relaxed)
            {
                slot.state.store(2, Ordering::Relaxed);
                return;
            }

            slot.state.store(1, Ordering::Relaxed);
            let range_header = format!("bytes={}-{}", start + offset, cur_end);
            let resp = agent
                .get(&url)
                .set("User-Agent", USER_AGENT)
                .set("Range", &range_header)
                .set("Accept-Encoding", "identity")
                .call();

            let reader = match resp {
                Ok(r) if r.status() == 206 => r.into_reader(),
                Ok(_) => {
                    // Server stopped honoring Range requests on concurrent connections.
                    if offset == 0 {
                        reject_flag.store(true, Ordering::Relaxed);
                        slot.state.store(4, Ordering::Relaxed);
                        return;
                    }
                    retries += 1;
                    if retries > MAX_CHUNK_RETRIES {
                        reject_flag.store(true, Ordering::Relaxed);
                        slot.state.store(4, Ordering::Relaxed);
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(350 * u64::from(retries)));
                    continue;
                }
                Err(e) => {
                    retries += 1;
                    if retries > MAX_CHUNK_RETRIES {
                        slot.state.store(4, Ordering::Relaxed);
                        if let Ok(mut g) = err_slot.lock() {
                            if g.is_none() {
                                *g = Some(format!("Chunk {} failed: {}", chunk_num, e));
                            }
                        }
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(450 * u64::from(retries)));
                    continue;
                }
            };

            let open_res = if offset > 0 && part_path.exists() {
                OpenOptions::new().append(true).open(&part_path)
            } else {
                File::create(&part_path)
            };
            let mut writer = match open_res {
                Ok(f) => BufWriter::with_capacity(IO_BUFFER_BYTES, f),
                Err(e) => {
                    slot.state.store(4, Ordering::Relaxed);
                    if let Ok(mut g) = err_slot.lock() {
                        if g.is_none() {
                            *g = Some(format!("Disk write error: {}", e));
                        }
                    }
                    return;
                }
            };

            let mut rdr = reader;
            let mut stream_err = None;
            let mut chunk_read_failed = false;

            loop {
                let target_len = (slot.end.load(Ordering::Acquire) - start + 1).max(0);
                if offset >= target_len {
                    break;
                }
                if ctrl.canceled.load(Ordering::Relaxed)
                    || ctrl.paused.load(Ordering::Relaxed)
                    || reject_flag.load(Ordering::Relaxed)
                {
                    break;
                }
                let remaining = (target_len - offset) as usize;
                let want = buf.len().min(remaining);
                match rdr.read(&mut buf[..want]) {
                    Ok(0) => {
                        let check_len = (slot.end.load(Ordering::Acquire) - start + 1).max(0);
                        if offset < check_len {
                            chunk_read_failed = true;
                        }
                        break;
                    }
                    Ok(n) => {
                        let latest_len = (slot.end.load(Ordering::Acquire) - start + 1).max(0);
                        let keep = (n as i64).min((latest_len - offset).max(0)) as usize;
                        if keep > 0 {
                            if let Err(e) = writer.write_all(&buf[..keep]) {
                                stream_err = Some(format!("Disk write failed: {}", e));
                                break;
                            }
                            offset += keep as i64;
                            slot.downloaded.store(offset, Ordering::Relaxed);
                            retries = 0; // Reset retry budget after forward progress.
                        }
                        if offset >= latest_len {
                            break;
                        }
                    }
                    Err(e) => {
                        retries += 1;
                        if retries > MAX_CHUNK_RETRIES {
                            stream_err = Some(format!("Network read failed: {}", e));
                        } else {
                            chunk_read_failed = true;
                        }
                        break;
                    }
                }
            }
            let _ = writer.flush();

            if let Some(msg) = stream_err {
                slot.state.store(4, Ordering::Relaxed);
                if let Ok(mut g) = err_slot.lock() {
                    if g.is_none() {
                        *g = Some(msg);
                    }
                }
                return;
            }
            if chunk_read_failed {
                std::thread::sleep(Duration::from_millis(300 * u64::from(retries.max(1))));
                continue;
            }
            let final_len = (slot.end.load(Ordering::Acquire) - start + 1).max(0);
            if offset >= final_len {
                slot.downloaded.store(final_len, Ordering::Relaxed);
                slot.state.store(3, Ordering::Relaxed);
                return;
            }
            if ctrl.paused.load(Ordering::Relaxed) || ctrl.canceled.load(Ordering::Relaxed) {
                slot.state.store(2, Ordering::Relaxed);
                return;
            }
        }
    })
}

#[allow(clippy::too_many_arguments)]
fn run_parallel_chunks(
    agent: &ureq::Agent,
    dl_id: &str,
    url: &str,
    save_path: &Path,
    part_dir: &Path,
    total_bytes: i64,
    chunks: &mut Vec<DownloadChunk>,
    smart_scale: bool,
    ctrl: &DownloadControl,
    ds: &Arc<DownloadStoreModule>,
) -> Result<&'static str, String> {
    let mut progress_slots: Vec<Arc<SharedChunkProgress>> = chunks
        .iter()
        .map(|c| {
            let expected = (c.end - c.start + 1).max(0);
            Arc::new(SharedChunkProgress {
                start: c.start,
                end: AtomicI64::new(c.end),
                downloaded: AtomicI64::new(c.downloaded),
                state: AtomicU8::new(if c.downloaded >= expected { 3 } else { 0 }),
            })
        })
        .collect();

    let range_rejected = Arc::new(AtomicBool::new(false));
    let first_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let mut handles = Vec::with_capacity(16);

    for (pos, ch) in chunks.iter().enumerate() {
        let expected_len = (ch.end - ch.start + 1).max(0);
        if ch.downloaded >= expected_len {
            continue;
        }
        let h = spawn_chunk_worker(
            agent.clone(),
            url.to_string(),
            chunk_file_path(part_dir, ch.index),
            pos + 1,
            progress_slots[pos].clone(),
            ctrl.clone(),
            range_rejected.clone(),
            first_error.clone(),
        );
        handles.push(h);
    }

    // Monitor workers every 250ms to emit live speed, ETA & per-chunk progress bars,
    // and dynamically split large remaining chunks when measured bandwidth supports scaling up.
    let mut prev_received: i64 = chunks.iter().map(|c| c.downloaded).sum();
    let mut smoothed_speed: f64 = 0.0;
    let mut last_tick = Instant::now();
    let mut last_scale_at = Instant::now();
    let mut last_scale_speed: i64 = 0;

    loop {
        let any_alive = handles.iter().any(|h| !h.is_finished());
        let elapsed_ms = last_tick.elapsed().as_millis();
        if elapsed_ms >= 250 || !any_alive {
            let mut total_rx = 0i64;
            for (pos, ch) in chunks.iter_mut().enumerate() {
                let cur_end = progress_slots[pos].end.load(Ordering::Acquire);
                let expected = (cur_end - ch.start + 1).max(0);
                let d = progress_slots[pos]
                    .downloaded
                    .load(Ordering::Relaxed)
                    .clamp(0, expected);
                ch.end = cur_end;
                ch.downloaded = d;
                ch.state = match progress_slots[pos].state.load(Ordering::Relaxed) {
                    1 => CHUNK_STATE_ACTIVE,
                    2 => CHUNK_STATE_PAUSED,
                    3 => CHUNK_STATE_DONE,
                    4 => CHUNK_STATE_ERROR,
                    _ => CHUNK_STATE_PENDING,
                }
                .to_string();
                total_rx += d;
            }
            let delta = (total_rx - prev_received).max(0);
            let instant_speed = ((delta * 1000) / (elapsed_ms as i64).max(1)).max(0);
            if smoothed_speed <= 1.0 {
                smoothed_speed = instant_speed as f64;
            } else if instant_speed > 0 {
                smoothed_speed = smoothed_speed * 0.65 + (instant_speed as f64) * 0.35;
            }
            let speed = smoothed_speed.round().max(0.0) as i64;
            prev_received = total_rx;
            last_tick = Instant::now();

            if !ctrl.paused.load(Ordering::Relaxed) && !ctrl.canceled.load(Ordering::Relaxed) {
                network_estimator().record_download_speed(dl_id, speed);
            }

            // Dynamic work-stealing scale-up every 3s when internet speed warrants more chunks.
            let mut updated_reason: Option<String> = None;
            let mut updated_conns: Option<u8> = None;
            if smart_scale
                && any_alive
                && !ctrl.paused.load(Ordering::Relaxed)
                && !ctrl.canceled.load(Ordering::Relaxed)
                && !range_rejected.load(Ordering::Relaxed)
                && chunks.len() < 16
                && last_scale_at.elapsed() >= Duration::from_secs(3)
                && speed > 0
            {
                let net_snap = network_snapshot(0, true);
                let (desired, reason) = resolve_smart_connections(
                    total_bytes,
                    true,
                    true,
                    0,
                    speed.max(net_snap.speed_bps),
                    net_snap.rtt_ms,
                );
                let active_slots = chunks.iter().filter(|c| c.state == CHUNK_STATE_ACTIVE).count();
                let gained = last_scale_speed == 0
                    || (speed as f64) >= (last_scale_speed as f64) * 1.08;
                if active_slots < (desired as usize) && gained {
                    // Pick the active chunk with the largest remaining byte span.
                    let candidate = chunks
                        .iter()
                        .enumerate()
                        .filter(|(_, c)| c.state == CHUNK_STATE_ACTIVE)
                        .map(|(i, c)| {
                            let rem = (c.end - (c.start + c.downloaded) + 1).max(0);
                            (i, rem)
                        })
                        .max_by_key(|&(_, rem)| rem)
                        .filter(|&(_, rem)| rem >= MIN_SPLIT_BYTES);

                    if let Some((idx, _)) = candidate {
                        let parent_start = chunks[idx].start;
                        let parent_end = chunks[idx].end;
                        let parent_dl = chunks[idx].downloaded;
                        let safe_cursor = parent_start + parent_dl + SPLIT_MARGIN_BYTES;
                        let mid = safe_cursor + (parent_end - safe_cursor) / 2;
                        if mid >= safe_cursor
                            && mid < parent_end
                            && (parent_end - mid) >= MIN_CHUNK_BYTES
                        {
                            let new_index = chunks.len() as u8;
                            let new_start = mid + 1;
                            progress_slots[idx].end.store(mid, Ordering::Release);
                            chunks[idx].end = mid;
                            chunks.push(DownloadChunk {
                                index: new_index,
                                start: new_start,
                                end: parent_end,
                                downloaded: 0,
                                state: CHUNK_STATE_PENDING.to_string(),
                            });
                            let new_slot = Arc::new(SharedChunkProgress {
                                start: new_start,
                                end: AtomicI64::new(parent_end),
                                downloaded: AtomicI64::new(0),
                                state: AtomicU8::new(0),
                            });
                            progress_slots.push(new_slot.clone());
                            let h = spawn_chunk_worker(
                                agent.clone(),
                                url.to_string(),
                                chunk_file_path(part_dir, new_index),
                                (new_index as usize) + 1,
                                new_slot,
                                ctrl.clone(),
                                range_rejected.clone(),
                                first_error.clone(),
                            );
                            handles.push(h);
                            last_scale_speed = speed;
                            updated_conns = Some(chunks.len() as u8);
                            updated_reason = Some(format!(
                                "{} · scaled to {}x",
                                reason,
                                chunks.len()
                            ));
                        }
                    }
                }
                last_scale_at = Instant::now();
            }

            let pct = if total_bytes > 0 {
                ((total_rx * 100) / total_bytes).clamp(0, 100) as i32
            } else {
                -1
            };
            let mut snapshot_chunks = chunks.clone();
            snapshot_chunks.sort_by_key(|c| c.start);
            let status_now = if ctrl.paused.load(Ordering::Relaxed) {
                "paused"
            } else {
                "in_progress"
            };
            ds.update_direct_download(dl_id, |rec| {
                rec.received_bytes = total_rx;
                rec.percent = pct;
                rec.speed_bps = if status_now == "in_progress" { speed } else { 0 };
                rec.chunks = snapshot_chunks;
                rec.status = status_now.to_string();
                if let Some(c) = updated_conns {
                    rec.connections = c;
                }
                if let Some(r) = updated_reason {
                    rec.smart_reason = r;
                }
            });
        }
        if !any_alive {
            break;
        }
        std::thread::sleep(Duration::from_millis(80));
    }

    for h in handles {
        let _ = h.join();
    }

    // Final sync of chunk offsets & truncate any overshoot bytes for byte-exact Resume/merge.
    for (pos, ch) in chunks.iter_mut().enumerate() {
        let cur_end = progress_slots[pos].end.load(Ordering::Acquire);
        let expected_len = (cur_end - ch.start + 1).max(0);
        ch.end = cur_end;
        let p = chunk_file_path(part_dir, ch.index);
        if let Ok(meta) = fs::metadata(&p) {
            if (meta.len() as i64) > expected_len {
                if let Ok(f) = OpenOptions::new().write(true).open(&p) {
                    let _ = f.set_len(expected_len as u64);
                }
            }
        }
        ch.downloaded = progress_slots[pos]
            .downloaded
            .load(Ordering::Relaxed)
            .clamp(0, expected_len);
    }

    // Keep chunks strictly sorted by byte range start for ordered merge & resume.
    chunks.sort_by_key(|c| c.start);

    if ctrl.canceled.load(Ordering::Relaxed) {
        return Ok("canceled");
    }
    if range_rejected.load(Ordering::Relaxed) {
        return Ok("fallback_stream");
    }
    if ctrl.paused.load(Ordering::Relaxed) {
        let total_rx: i64 = chunks.iter().map(|c| c.downloaded).sum();
        let pct = if total_bytes > 0 {
            ((total_rx * 100) / total_bytes).clamp(0, 100) as i32
        } else {
            -1
        };
        let snapshot_chunks = chunks.clone();
        ds.update_direct_download(dl_id, |rec| {
            rec.received_bytes = total_rx;
            rec.percent = pct;
            rec.speed_bps = 0;
            rec.status = "paused".to_string();
            rec.chunks = snapshot_chunks;
        });
        return Ok("paused");
    }

    if let Some(err_msg) = first_error.lock().ok().and_then(|mut g| g.take()) {
        return Err(err_msg);
    }

    let all_done = chunks.iter().all(|c| c.downloaded >= (c.end - c.start + 1).max(0));
    if !all_done {
        return Err("Some chunks did not finish; click Resume to continue.".to_string());
    }

    // Merge chunks strictly in byte-range order using `take(expected_len)` for zero-overshoot safety.
    ds.update_direct_download(dl_id, |rec| {
        rec.speed_bps = 0;
        rec.percent = 100;
        rec.status = "in_progress".to_string();
    });
    let out_file =
        File::create(save_path).map_err(|e| format!("Cannot create final file: {}", e))?;
    let mut out = BufWriter::with_capacity(IO_BUFFER_BYTES * 2, out_file);
    let mut merged_bytes = 0i64;
    for ch in chunks.iter() {
        let expected_len = (ch.end - ch.start + 1).max(0) as u64;
        let p = chunk_file_path(part_dir, ch.index);
        let inp = File::open(&p).map_err(|e| format!("Missing chunk {}: {}", ch.index, e))?;
        let mut rdr = BufReader::with_capacity(IO_BUFFER_BYTES * 2, inp).take(expected_len);
        let copied = io::copy(&mut rdr, &mut out)
            .map_err(|e| format!("Merge chunk {} failed: {}", ch.index, e))?;
        merged_bytes += copied as i64;
    }
    out.flush()
        .map_err(|e| format!("Finalize file failed: {}", e))?;
    drop(out);

    cleanup_part_dir(&part_dir.to_string_lossy());
    let done_chunks: Vec<DownloadChunk> = chunks
        .iter()
        .map(|c| {
            let mut copy = c.clone();
            copy.state = CHUNK_STATE_DONE.to_string();
            copy
        })
        .collect();
    ds.update_direct_download(dl_id, |rec| {
        rec.received_bytes = merged_bytes;
        rec.total_bytes = merged_bytes.max(total_bytes);
        rec.percent = 100;
        rec.speed_bps = 0;
        rec.status = "completed".to_string();
        rec.completed_at_unix = Some(now_unix());
        rec.error_message.clear();
        rec.chunks = done_chunks;
        rec.part_dir.clear();
    });
    Ok("completed")
}

#[allow(clippy::too_many_arguments)]
fn run_single_stream(
    agent: &ureq::Agent,
    dl_id: &str,
    url: &str,
    save_path: &Path,
    part_dir: &Path,
    total_bytes: i64,
    supports_range: bool,
    try_resume: bool,
    ctrl: &DownloadControl,
    ds: &Arc<DownloadStoreModule>,
) -> Result<&'static str, String> {
    let temp_path = stream_file_path(part_dir);
    let mut existing_bytes = if try_resume && supports_range && temp_path.exists() {
        fs::metadata(&temp_path).map(|m| m.len() as i64).unwrap_or(0)
    } else {
        0
    };

    let mut req = agent
        .get(url)
        .set("User-Agent", USER_AGENT)
        .set("Accept-Encoding", "identity");
    if existing_bytes > 0 {
        req = req.set("Range", &format!("bytes={}-", existing_bytes));
    }

    let resp = req.call().map_err(|e| format!("Network error: {}", e))?;
    let status = resp.status();
    let appending = existing_bytes > 0 && status == 206;
    if !appending {
        existing_bytes = 0;
    }

    let detected_total = if appending {
        total_bytes
    } else {
        resp.header("content-length")
            .and_then(|v| v.trim().parse::<i64>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(total_bytes)
    };

    let file = if appending {
        OpenOptions::new()
            .append(true)
            .open(&temp_path)
            .map_err(|e| format!("Cannot resume temp file: {}", e))?
    } else {
        File::create(&temp_path).map_err(|e| format!("Cannot create temp file: {}", e))?
    };

    let mut writer = BufWriter::with_capacity(IO_BUFFER_BYTES, file);
    let mut reader = resp.into_reader();
    let mut buf = vec![0u8; IO_BUFFER_BYTES];
    let mut received = existing_bytes;
    let mut window_bytes = 0i64;
    let mut window_started = Instant::now();

    loop {
        if ctrl.canceled.load(Ordering::Relaxed) {
            drop(writer);
            return Ok("canceled");
        }
        if ctrl.paused.load(Ordering::Relaxed) {
            let _ = writer.flush();
            let pct = if detected_total > 0 {
                ((received * 100) / detected_total).clamp(0, 100) as i32
            } else {
                -1
            };
            ds.update_direct_download(dl_id, |rec| {
                rec.received_bytes = received;
                rec.total_bytes = detected_total;
                rec.percent = pct;
                rec.speed_bps = 0;
                rec.status = "paused".to_string();
                rec.error_message = if supports_range {
                    String::new()
                } else {
                    "Server does not support Range resume — Resume restarts from 0%.".to_string()
                };
            });
            return Ok("paused");
        }

        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("Read failed: {}", e))?;
        if n == 0 {
            break;
        }
        writer
            .write_all(&buf[..n])
            .map_err(|e| format!("Write failed: {}", e))?;
        received += n as i64;
        window_bytes += n as i64;

        let elapsed_ms = window_started.elapsed().as_millis();
        if elapsed_ms >= 250 {
            let speed = ((window_bytes * 1000) / (elapsed_ms as i64).max(1)).max(0);
            network_estimator().record_download_speed(dl_id, speed);
            let pct = if detected_total > 0 {
                ((received * 100) / detected_total).clamp(0, 100) as i32
            } else {
                -1
            };
            ds.update_direct_download(dl_id, |rec| {
                rec.received_bytes = received;
                rec.total_bytes = detected_total;
                rec.percent = pct;
                rec.speed_bps = speed;
                rec.status = "in_progress".to_string();
            });
            window_bytes = 0;
            window_started = Instant::now();
        }
    }

    writer
        .flush()
        .map_err(|e| format!("Flush failed: {}", e))?;
    drop(writer);

    // Move temp file atomically to final destination (copy fallback across volumes).
    if save_path.exists() {
        let _ = fs::remove_file(save_path);
    }
    if fs::rename(&temp_path, save_path).is_err() {
        fs::copy(&temp_path, save_path).map_err(|e| format!("Finalize file failed: {}", e))?;
        let _ = fs::remove_file(&temp_path);
    }
    cleanup_part_dir(&part_dir.to_string_lossy());

    ds.update_direct_download(dl_id, |rec| {
        rec.received_bytes = received;
        rec.total_bytes = received.max(detected_total);
        rec.percent = 100;
        rec.speed_bps = 0;
        rec.status = "completed".to_string();
        rec.completed_at_unix = Some(now_unix());
        rec.error_message.clear();
        rec.part_dir.clear();
    });
    Ok("completed")
}

/// Checks if a URL is eligible for multi-chunk acceleration (used by Turbo Boost).
pub fn probe_boost_eligibility(url: &str) -> Result<ProbeResult, String> {
    let lower = url.trim().to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err("Only HTTP/HTTPS downloads support multi-chunk boost.".to_string());
    }
    let agent = build_http_agent();
    let probe = probe_url(&agent, url)?;
    if probe.status == 401 || probe.status == 403 {
        return Err("This link requires browser cookies or sign-in.".to_string());
    }
    if !probe.supports_range {
        return Err("Server does not support byte-range chunking — staying on standard stream.".to_string());
    }
    Ok(probe)
}
