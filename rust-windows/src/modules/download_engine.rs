// Multi-connection IDM-style chunked download engine for Kestrel Browser.
// Uses only existing free/open-source crates (`ureq` + `std::thread` + `std::fs`).
// Automatically probes HTTP Range support and seamlessly falls back to single-stream
// downloading when a server does not support partial content (206) or Content-Length.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::modules::download_store::{
    filename_from_url, now_unix, sanitize_filename, unique_download_path, DownloadChunk,
    DownloadRecord, DownloadStoreModule,
};

pub const MIN_CHUNK_BYTES: i64 = 128 * 1024; // Avoid tiny chunks (< 128 KB)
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
}

impl DownloadControl {
    pub fn new() -> Self {
        Self {
            paused: Arc::new(AtomicBool::new(false)),
            canceled: Arc::new(AtomicBool::new(false)),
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

pub fn resolve_optimal_connections(
    total_bytes: i64,
    supports_range: bool,
    auto_chunk: bool,
    requested: u8,
) -> u8 {
    let req = clamp_requested_connections(requested);
    if !supports_range || total_bytes <= 0 || req == 1 || (!auto_chunk && req == 0) {
        return 1;
    }
    let max_by_size = (total_bytes / MIN_CHUNK_BYTES).max(1).min(16) as u8;
    let target = if req == 0 {
        if total_bytes < 256 * 1024 {
            1
        } else if total_bytes < 1024 * 1024 {
            2
        } else if total_bytes < 8 * 1024 * 1024 {
            4
        } else if total_bytes < 64 * 1024 * 1024 {
            8
        } else {
            12
        }
    } else {
        req
    };
    target.min(max_by_size).max(1)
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
    let resp = agent
        .get(url)
        .set("User-Agent", USER_AGENT)
        .set("Range", "bytes=0-0")
        .set("Accept-Encoding", "identity")
        .call();

    match resp {
        Ok(r) => {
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

/// Starts or resumes a multi-connection chunked download (auto-adjusting to single-stream
/// if the server does not support Range requests or omits Content-Length).
#[allow(clippy::too_many_arguments)]
pub fn spawn_managed_download(
    url: String,
    save_dir: PathBuf,
    is_incognito: bool,
    auto_chunk: bool,
    requested_connections: u8,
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
            is_resume,
            resume_record,
            &ctrl,
            &ds,
        );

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

    let (use_chunked, connections, mut chunks) = if can_resume_chunks {
        let mut prev_chunks = resume_record
            .as_ref()
            .map(|r| r.chunks.clone())
            .unwrap_or_default();
        // Clamp downloaded offsets to actual `.part` file sizes on disk.
        for ch in &mut prev_chunks {
            let p = chunk_file_path(part_dir, ch.index);
            let actual = fs::metadata(&p).map(|m| m.len() as i64).unwrap_or(0);
            let expected_len = (ch.end - ch.start + 1).max(0);
            ch.downloaded = actual.clamp(0, expected_len);
            ch.state = if ch.downloaded >= expected_len {
                CHUNK_STATE_DONE.to_string()
            } else {
                CHUNK_STATE_PENDING.to_string()
            };
        }
        let n = prev_chunks.len().max(1).min(16) as u8;
        (n > 1, n, prev_chunks)
    } else {
        let conns = resolve_optimal_connections(
            probe.total_bytes,
            probe.supports_range,
            auto_chunk,
            req_conns,
        );
        if conns > 1 {
            // Fresh multi-chunk layout — clear any stale part files.
            if let Ok(entries) = fs::read_dir(part_dir) {
                for entry in entries.flatten() {
                    let _ = fs::remove_file(entry.path());
                }
            }
            (true, conns, build_chunks(probe.total_bytes, conns))
        } else {
            (false, 1, Vec::new())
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
        rec.error_message.clear();
    });

    if use_chunked {
        let chunk_res = run_parallel_chunks(
            agent,
            dl_id,
            &probe.final_url,
            &save_path,
            part_dir,
            probe.total_bytes,
            &mut chunks,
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

#[allow(clippy::too_many_arguments)]
fn run_parallel_chunks(
    agent: &ureq::Agent,
    dl_id: &str,
    url: &str,
    save_path: &Path,
    part_dir: &Path,
    total_bytes: i64,
    chunks: &mut [DownloadChunk],
    ctrl: &DownloadControl,
    ds: &Arc<DownloadStoreModule>,
) -> Result<&'static str, String> {
    struct SharedChunkProgress {
        downloaded: AtomicI64,
        state: AtomicU8, // 0=pending, 1=active, 2=paused, 3=done, 4=error
    }

    let progress_slots: Vec<Arc<SharedChunkProgress>> = chunks
        .iter()
        .map(|c| {
            let expected = (c.end - c.start + 1).max(0);
            Arc::new(SharedChunkProgress {
                downloaded: AtomicI64::new(c.downloaded),
                state: AtomicU8::new(if c.downloaded >= expected { 3 } else { 0 }),
            })
        })
        .collect();

    let range_rejected = Arc::new(AtomicBool::new(false));
    let first_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let mut handles = Vec::with_capacity(chunks.len());

    for (pos, ch) in chunks.iter().enumerate() {
        let expected_len = (ch.end - ch.start + 1).max(0);
        if ch.downloaded >= expected_len {
            continue;
        }
        let agent_w = agent.clone();
        let url_w = url.to_string();
        let part_path = chunk_file_path(part_dir, ch.index);
        let start = ch.start;
        let end = ch.end;
        let slot = progress_slots[pos].clone();
        let ctrl_w = ctrl.clone();
        let reject_flag = range_rejected.clone();
        let err_slot = first_error.clone();

        let h = std::thread::spawn(move || {
            let mut offset = slot.downloaded.load(Ordering::Relaxed);
            let mut retries = 0u32;
            let mut buf = vec![0u8; IO_BUFFER_BYTES];

            while offset < expected_len {
                if ctrl_w.canceled.load(Ordering::Relaxed) || reject_flag.load(Ordering::Relaxed) {
                    slot.state.store(2, Ordering::Relaxed);
                    return;
                }
                if ctrl_w.paused.load(Ordering::Relaxed) {
                    slot.state.store(2, Ordering::Relaxed);
                    return;
                }

                slot.state.store(1, Ordering::Relaxed);
                let range_header = format!("bytes={}-{}", start + offset, end);
                let resp = agent_w
                    .get(&url_w)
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
                                    *g = Some(format!("Chunk {} failed: {}", pos + 1, e));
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

                while offset < expected_len {
                    if ctrl_w.canceled.load(Ordering::Relaxed)
                        || ctrl_w.paused.load(Ordering::Relaxed)
                        || reject_flag.load(Ordering::Relaxed)
                    {
                        break;
                    }
                    let remaining = (expected_len - offset) as usize;
                    let want = buf.len().min(remaining);
                    match rdr.read(&mut buf[..want]) {
                        Ok(0) => {
                            if offset < expected_len {
                                chunk_read_failed = true;
                            }
                            break;
                        }
                        Ok(n) => {
                            if let Err(e) = writer.write_all(&buf[..n]) {
                                stream_err = Some(format!("Disk write failed: {}", e));
                                break;
                            }
                            offset += n as i64;
                            slot.downloaded.store(offset, Ordering::Relaxed);
                            retries = 0; // Reset retry budget after forward progress.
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
                if offset >= expected_len {
                    slot.state.store(3, Ordering::Relaxed);
                    return;
                }
                if ctrl_w.paused.load(Ordering::Relaxed) || ctrl_w.canceled.load(Ordering::Relaxed) {
                    slot.state.store(2, Ordering::Relaxed);
                    return;
                }
            }
            if offset >= expected_len {
                slot.state.store(3, Ordering::Relaxed);
            }
        });
        handles.push(h);
    }

    // Monitor workers every 250ms to emit live speed, ETA & per-chunk progress bars.
    let mut prev_received: i64 = chunks.iter().map(|c| c.downloaded).sum();
    let mut last_tick = Instant::now();
    loop {
        let any_alive = handles.iter().any(|h| !h.is_finished());
        let elapsed_ms = last_tick.elapsed().as_millis();
        if elapsed_ms >= 250 || !any_alive {
            let mut total_rx = 0i64;
            for (pos, ch) in chunks.iter_mut().enumerate() {
                let d = progress_slots[pos].downloaded.load(Ordering::Relaxed);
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
            let speed = ((delta * 1000) / (elapsed_ms as i64).max(1)).max(0);
            prev_received = total_rx;
            last_tick = Instant::now();

            let pct = if total_bytes > 0 {
                ((total_rx * 100) / total_bytes).clamp(0, 100) as i32
            } else {
                -1
            };
            let snapshot_chunks = chunks.to_vec();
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

    // Final sync of chunk offsets.
    for (pos, ch) in chunks.iter_mut().enumerate() {
        ch.downloaded = progress_slots[pos].downloaded.load(Ordering::Relaxed);
    }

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
        let snapshot_chunks = chunks.to_vec();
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

    // Merge chunk_00.part .. chunk_NN.part cleanly into final save_path.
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
        let p = chunk_file_path(part_dir, ch.index);
        let inp = File::open(&p).map_err(|e| format!("Missing chunk {}: {}", ch.index, e))?;
        let mut rdr = BufReader::with_capacity(IO_BUFFER_BYTES * 2, inp);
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
