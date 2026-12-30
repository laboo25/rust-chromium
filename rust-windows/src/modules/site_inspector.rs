use std::io::Read;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, ImageReader, Limits};
use serde::{Deserialize, Serialize};

pub const MAX_MEDIA_ITEMS: usize = 40;
pub const MAX_THUMB_FETCH_ITEMS: usize = 24;
const MAX_HERO_BYTES: usize = 3 * 1024 * 1024;
const MAX_THUMB_BYTES: usize = 2 * 1024 * 1024;
const MAX_DATA_URI_BYTES: usize = 512 * 1024;
const THUMB_SIZE: u32 = 112;
const HERO_MAX_W: u32 = 640;
const HERO_MAX_H: u32 = 256;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SiteMediaRawItem {
    /// "image" | "video" | "audio" | "file"
    pub kind: String,
    pub url: String,
    pub alt: String,
    pub filename: String,
    pub width: u32,
    pub height: u32,
    pub rendered_w: u32,
    pub rendered_h: u32,
    pub format: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SiteDetailsRaw {
    pub tab_id: String,
    pub page_url: String,
    pub title: String,
    pub description: String,
    pub preview_url: String,
    pub image_count: usize,
    pub file_count: usize,
    pub items: Vec<SiteMediaRawItem>,
}

#[derive(Debug, Clone)]
pub struct DecodedRgba {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct SiteMediaUpdate {
    pub request_id: u64,
    pub is_hero: bool,
    pub item_index: usize,
    pub image: Option<DecodedRgba>,
    pub content_length: Option<u64>,
    pub natural_w: u32,
    pub natural_h: u32,
    pub format: String,
}

/// Checks if a URL is strictly allowed for background HTTP(S) thumbnail fetching.
/// Rejects non-HTTP(S) schemes and private/loopback/link-local hosts to prevent SSRF.
pub fn is_safe_fetch_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 {
        return false;
    }
    let rest = if let Some(r) = trimmed.strip_prefix("https://") {
        r
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        r
    } else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(after_bracket) = host_port.strip_prefix('[') {
        after_bracket.split(']').next().unwrap_or("")
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    let host_lc = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if host_lc.is_empty()
        || host_lc == "localhost"
        || host_lc.ends_with(".localhost")
        || host_lc.ends_with(".local")
    {
        return false;
    }
    if let Ok(ip) = host_lc.parse::<IpAddr>() {
        return !is_blocked_ip(ip);
    }
    true
}

fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            let is_cgnat = o[0] == 100 && (64..=127).contains(&o[1]);
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast()
                || is_cgnat
        }
        IpAddr::V6(v6) => {
            let seg = v6.segments();
            if seg[0] == 0 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0 && seg[4] == 0 && seg[5] == 0xffff {
                let mapped = std::net::Ipv4Addr::new(
                    (seg[6] >> 8) as u8,
                    (seg[6] & 0xff) as u8,
                    (seg[7] >> 8) as u8,
                    (seg[7] & 0xff) as u8,
                );
                return is_blocked_ip(IpAddr::V4(mapped));
            }
            let seg0 = seg[0];
            let is_ula = (seg0 & 0xfe00) == 0xfc00;
            let is_ll = (seg0 & 0xffc0) == 0xfe80;
            v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() || is_ula || is_ll
        }
    }
}

pub fn is_displayable_media_url(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    lower.starts_with("https://")
        || lower.starts_with("http://")
        || lower.starts_with("data:image/")
}

pub fn format_dimensions(w: u32, h: u32) -> String {
    if w > 0 && h > 0 {
        format!("{} × {}", w, h)
    } else {
        String::new()
    }
}

pub fn format_compact_bytes(bytes: u64) -> String {
    if bytes == 0 {
        return String::new();
    }
    if bytes < 1024 {
        format!("{} B", bytes)
    } else if bytes < 1024 * 1024 {
        format!("{:.0} KB", (bytes as f64) / 1024.0)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.1} MB", (bytes as f64) / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", (bytes as f64) / (1024.0 * 1024.0 * 1024.0))
    }
}

pub fn infer_media_format(url: &str, explicit: &str, content_type: Option<&str>) -> String {
    let exp = explicit.trim().to_ascii_uppercase();
    if !exp.is_empty() && exp.len() <= 6 {
        return exp;
    }
    if let Some(ct) = content_type {
        let ct_lc = ct.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
        let mapped = match ct_lc.as_str() {
            "image/jpeg" | "image/jpg" => "JPG",
            "image/png" => "PNG",
            "image/webp" => "WEBP",
            "image/gif" => "GIF",
            "image/svg+xml" => "SVG",
            "image/bmp" => "BMP",
            "image/x-icon" | "image/vnd.microsoft.icon" => "ICO",
            "image/avif" => "AVIF",
            "video/mp4" => "MP4",
            "video/webm" => "WEBM",
            "audio/mpeg" => "MP3",
            "audio/ogg" => "OGG",
            "audio/wav" => "WAV",
            "application/pdf" => "PDF",
            "application/zip" => "ZIP",
            _ => "",
        };
        if !mapped.is_empty() {
            return mapped.to_string();
        }
    }
    let clean = url.trim().split(['?', '#']).next().unwrap_or("");
    if let Some(ext) = clean.rsplit('/').next().and_then(|s| s.rsplit_once('.')).map(|(_, e)| e) {
        let e = ext.to_ascii_uppercase();
        if matches!(
            e.as_str(),
            "PNG"
                | "JPG"
                | "JPEG"
                | "WEBP"
                | "GIF"
                | "SVG"
                | "AVIF"
                | "BMP"
                | "ICO"
                | "MP4"
                | "WEBM"
                | "MOV"
                | "MKV"
                | "MP3"
                | "WAV"
                | "OGG"
                | "M4A"
                | "FLAC"
                | "PDF"
                | "ZIP"
                | "RAR"
                | "7Z"
                | "TAR"
                | "GZ"
                | "EXE"
                | "MSI"
                | "DMG"
                | "DOCX"
                | "XLSX"
                | "PPTX"
                | "CSV"
                | "JSON"
        ) {
            return if e == "JPEG" { "JPG".to_string() } else { e };
        }
    }
    String::new()
}

pub fn derive_media_title(item: &SiteMediaRawItem) -> String {
    let alt = item.alt.trim();
    if !alt.is_empty() {
        return truncate_chars(alt, 64);
    }
    let fname = item.filename.trim();
    if !fname.is_empty() {
        return truncate_chars(fname, 64);
    }
    if let Some(last) = item
        .url
        .split(['?', '#'])
        .next()
        .and_then(|s| s.rsplit('/').next())
    {
        let clean = last.trim();
        if !clean.is_empty() && !clean.starts_with("data:") {
            return truncate_chars(clean, 64);
        }
    }
    match item.kind.as_str() {
        "video" => "Video media".to_string(),
        "audio" => "Audio track".to_string(),
        "file" => "Downloadable file".to_string(),
        _ => "Embedded image".to_string(),
    }
}

pub fn short_display_source(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with("data:") {
        return "Inline data image".to_string();
    }
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let clean = without_scheme.split('#').next().unwrap_or(without_scheme);
    truncate_chars(clean, 58)
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// Minimal RFC-4648 base64 decoder for bounded inline `data:image/...;base64,...` URIs.
fn decode_base64_bounded(input: &str, max_out: usize) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity((input.len() * 3 / 4).min(max_out));
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            break;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        buf = (buf << 6) | (val as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
            if out.len() > max_out {
                return None;
            }
        }
    }
    Some(out)
}

fn decode_data_image_uri(uri: &str) -> Option<(Vec<u8>, Option<String>)> {
    let rest = uri.trim().strip_prefix("data:")?;
    let (meta, payload) = rest.split_once(',')?;
    if !meta.to_ascii_lowercase().starts_with("image/") {
        return None;
    }
    if meta.to_ascii_lowercase().contains("svg") {
        return None;
    }
    let mime = meta.split(';').next().map(|s| s.to_string());
    if meta.to_ascii_lowercase().ends_with(";base64") {
        let bytes = decode_base64_bounded(payload, MAX_DATA_URI_BYTES)?;
        Some((bytes, mime))
    } else {
        None
    }
}

fn decode_bounded_image(bytes: &[u8]) -> Option<(DynamicImage, u32, u32)> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(32 * 1024 * 1024);

    let mut reader = ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    reader.limits(limits);
    let img = reader.decode().ok()?;
    let (nw, nh) = img.dimensions();
    if nw == 0 || nh == 0 {
        return None;
    }
    Some((img, nw, nh))
}

fn to_cover_thumbnail(img: DynamicImage, target_w: u32, target_h: u32) -> Option<DecodedRgba> {
    let rgba_src = img.resize_to_fill(target_w, target_h, FilterType::Triangle).into_rgba8();
    let w = rgba_src.width();
    let h = rgba_src.height();
    if w == 0 || h == 0 {
        return None;
    }
    Some(DecodedRgba {
        width: w,
        height: h,
        pixels: rgba_src.into_raw(),
    })
}

fn to_hero_preview(img: DynamicImage) -> Option<DecodedRgba> {
    let rgba_src = img
        .resize_to_fill(HERO_MAX_W, HERO_MAX_H, FilterType::Triangle)
        .into_rgba8();
    let w = rgba_src.width();
    let h = rgba_src.height();
    if w == 0 || h == 0 {
        return None;
    }
    Some(DecodedRgba {
        width: w,
        height: h,
        pixels: rgba_src.into_raw(),
    })
}

fn resolve_redirect_url(base: &str, loc: &str) -> Option<String> {
    let trimmed = loc.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return Some(trimmed.to_string());
    }
    if let Some(rest) = trimmed.strip_prefix("//") {
        let scheme = if base.starts_with("http://") { "http" } else { "https" };
        return Some(format!("{}://{}", scheme, rest));
    }
    if trimmed.starts_with('/') {
        let scheme_end = base.find("://")? + 3;
        let path_start = base[scheme_end..].find('/').map(|i| scheme_end + i).unwrap_or(base.len());
        return Some(format!("{}{}", &base[..path_start], trimmed));
    }
    None
}

fn call_with_safe_redirects(
    agent: &ureq::Agent,
    method: &str,
    url: &str,
    referer: &str,
    accept: Option<&str>,
) -> Option<ureq::Response> {
    let mut current = url.to_string();
    for _ in 0..=3 {
        if !is_safe_fetch_url(&current) {
            return None;
        }
        let mut req = if method == "HEAD" {
            agent.head(&current)
        } else {
            agent.get(&current)
        };
        req = req.set(
            "User-Agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
        );
        if let Some(acc) = accept {
            req = req.set("Accept", acc);
        }
        if is_safe_fetch_url(referer) {
            req = req.set("Referer", referer);
        }
        match req.call() {
            Ok(resp) => {
                let code = resp.status();
                if matches!(code, 301 | 302 | 303 | 307 | 308) {
                    let loc = resp.header("location")?;
                    current = resolve_redirect_url(&current, loc)?;
                    continue;
                }
                if (200..300).contains(&code) {
                    return Some(resp);
                }
                return None;
            }
            Err(ureq::Error::Status(code, resp)) if matches!(code, 301 | 302 | 303 | 307 | 308) => {
                let loc = resp.header("location")?;
                current = resolve_redirect_url(&current, loc)?;
                continue;
            }
            Err(_) => return None,
        }
    }
    None
}

fn fetch_url_bytes(
    agent: &ureq::Agent,
    url: &str,
    referer: &str,
    max_bytes: usize,
) -> Option<(Vec<u8>, Option<u64>, Option<String>)> {
    if url.trim().to_ascii_lowercase().starts_with("data:") {
        let (bytes, mime) = decode_data_image_uri(url)?;
        let len = bytes.len() as u64;
        return Some((bytes, Some(len), mime));
    }
    let resp = call_with_safe_redirects(
        agent,
        "GET",
        url,
        referer,
        Some("image/avif,image/webp,image/png,image/jpeg,image/*,*/*;q=0.8"),
    )?;
    let content_length = resp
        .header("content-length")
        .and_then(|v| v.trim().parse::<u64>().ok());
    let content_type = resp.header("content-type").map(|v| v.to_string());
    if let Some(cl) = content_length {
        if cl as usize > max_bytes {
            return None;
        }
    }
    let mut buf = Vec::new();
    resp.into_reader()
        .take((max_bytes + 1) as u64)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.is_empty() || buf.len() > max_bytes {
        return None;
    }
    let final_len = content_length.or(Some(buf.len() as u64));
    Some((buf, final_len, content_type))
}

fn head_file_size(agent: &ureq::Agent, url: &str, referer: &str) -> Option<(u64, Option<String>)> {
    let resp = call_with_safe_redirects(agent, "HEAD", url, referer, None)?;
    let len = resp
        .header("content-length")
        .and_then(|v| v.trim().parse::<u64>().ok())?;
    let ct = resp.header("content-type").map(|v| v.to_string());
    Some((len, ct))
}

/// Spawns a bounded background worker to download & decode the hero preview banner
/// plus image thumbnails and file sizes for the Site Details popover.
/// Stale requests automatically abort as soon as `latest_request_id` advances.
pub fn spawn_site_media_worker(
    request_id: u64,
    latest_request_id: Arc<AtomicU64>,
    updates: Arc<Mutex<Vec<SiteMediaUpdate>>>,
    referer: String,
    preview_url: String,
    items: Vec<SiteMediaRawItem>,
) {
    std::thread::spawn(move || {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(3))
            .timeout_read(Duration::from_secs(4))
            .redirects(0)
            .build();

        // 1. Fetch hero preview image first for instant perceived speed.
        if !preview_url.trim().is_empty() && latest_request_id.load(Ordering::Relaxed) == request_id {
            if let Some((bytes, _len, ct)) =
                fetch_url_bytes(&agent, &preview_url, &referer, MAX_HERO_BYTES)
            {
                let is_svg = ct
                    .as_deref()
                    .map(|s| s.to_ascii_lowercase().contains("svg"))
                    .unwrap_or(false)
                    || preview_url.to_ascii_lowercase().contains(".svg");
                if !is_svg {
                    if let Some((img, nw, nh)) = decode_bounded_image(&bytes) {
                        let hero = to_hero_preview(img);
                        let fmt = infer_media_format(&preview_url, "", ct.as_deref());
                        if latest_request_id.load(Ordering::Relaxed) == request_id {
                            if let Ok(mut q) = updates.lock() {
                                q.push(SiteMediaUpdate {
                                    request_id,
                                    is_hero: true,
                                    item_index: 0,
                                    image: hero,
                                    content_length: Some(bytes.len() as u64),
                                    natural_w: nw,
                                    natural_h: nh,
                                    format: fmt,
                                });
                            }
                        }
                    }
                }
            }
        }

        // 2. Fetch thumbnails for images and Content-Length for downloadable files.
        let mut fetched_thumbs = 0usize;
        for (idx, item) in items.iter().enumerate() {
            if latest_request_id.load(Ordering::Relaxed) != request_id {
                break;
            }
            if item.kind == "image" {
                if fetched_thumbs >= MAX_THUMB_FETCH_ITEMS {
                    continue;
                }
                let url_lc = item.url.to_ascii_lowercase();
                if url_lc.split(['?', '#']).next().unwrap_or("").ends_with(".svg")
                    || url_lc.starts_with("data:image/svg")
                {
                    continue;
                }
                fetched_thumbs += 1;
                if let Some((bytes, content_length, ct)) =
                    fetch_url_bytes(&agent, &item.url, &referer, MAX_THUMB_BYTES)
                {
                    let fmt = infer_media_format(&item.url, &item.format, ct.as_deref());
                    let decoded = decode_bounded_image(&bytes);
                    let (thumb, nw, nh) = match decoded {
                        Some((img, w, h)) => (to_cover_thumbnail(img, THUMB_SIZE, THUMB_SIZE), w, h),
                        None => (None, item.width, item.height),
                    };
                    if latest_request_id.load(Ordering::Relaxed) != request_id {
                        break;
                    }
                    if let Ok(mut q) = updates.lock() {
                        q.push(SiteMediaUpdate {
                            request_id,
                            is_hero: false,
                            item_index: idx,
                            image: thumb,
                            content_length,
                            natural_w: if item.width > 0 { item.width } else { nw },
                            natural_h: if item.height > 0 { item.height } else { nh },
                            format: fmt,
                        });
                    }
                }
            } else if is_safe_fetch_url(&item.url) && idx < MAX_THUMB_FETCH_ITEMS {
                if let Some((len, ct)) = head_file_size(&agent, &item.url, &referer) {
                    let fmt = infer_media_format(&item.url, &item.format, ct.as_deref());
                    if latest_request_id.load(Ordering::Relaxed) != request_id {
                        break;
                    }
                    if let Ok(mut q) = updates.lock() {
                        q.push(SiteMediaUpdate {
                            request_id,
                            is_hero: false,
                            item_index: idx,
                            image: None,
                            content_length: Some(len),
                            natural_w: item.width,
                            natural_h: item.height,
                            format: fmt,
                        });
                    }
                }
            }
        }
    });
}
