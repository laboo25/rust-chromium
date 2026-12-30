use std::any::Any;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use image::imageops::FilterType;
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

use crate::registry::{BrowserModule, ModuleDescriptor, ModulePhase, ModuleRegistry, APP_VERSION};

const MAX_CONCURRENT_FAVICON_FETCHES: usize = 6;
const MAX_CONCURRENT_SITE_ICON_RESOLVES: usize = 6;
const MAX_FAVICON_CACHE_ENTRIES: usize = 256;
const MAX_ICON_HINT_ENTRIES: usize = 512;
const MAX_DISK_ICON_FILES: usize = 256;
const DISK_ICON_MAX_AGE_SECS: u64 = 14 * 24 * 60 * 60;
const NEGATIVE_CACHE_TTL: Duration = Duration::from_secs(2 * 60 * 60);
const MAX_HTML_READ_BYTES: u64 = 256 * 1024;
const MAX_MANIFEST_READ_BYTES: u64 = 128 * 1024;
const MAX_ICON_READ_BYTES: u64 = 512 * 1024;
const MAX_SVG_READ_BYTES: usize = 256 * 1024;
const MAX_REDIRECTS: usize = 5;
const BROWSER_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 KestrelBrowser";

thread_local! {
    static UI_FAVICON_IMAGE_CACHE: RefCell<(u64, HashMap<String, Image>)> =
        RefCell::new((0, HashMap::new()));
}

fn shared_favicon_agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::AgentBuilder::new()
            .redirects(0)
            .timeout_connect(Duration::from_secs(4))
            .timeout_read(Duration::from_secs(6))
            .build()
    })
}

fn page_icon_hints() -> &'static RwLock<HashMap<String, String>> {
    static HINTS: OnceLock<RwLock<HashMap<String, String>>> = OnceLock::new();
    HINTS.get_or_init(|| RwLock::new(HashMap::new()))
}

fn negative_icon_cache() -> &'static Mutex<HashMap<String, Instant>> {
    static NEG: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    NEG.get_or_init(|| Mutex::new(HashMap::new()))
}

type InFlightSlot = Arc<(Mutex<Option<Option<ResolvedSiteIcon>>>, Condvar)>;

fn site_icon_in_flight() -> &'static Mutex<HashMap<String, InFlightSlot>> {
    static FLIGHT: OnceLock<Mutex<HashMap<String, InFlightSlot>>> = OnceLock::new();
    FLIGHT.get_or_init(|| Mutex::new(HashMap::new()))
}

fn active_site_icon_resolves() -> &'static AtomicUsize {
    static ACTIVE: OnceLock<AtomicUsize> = OnceLock::new();
    ACTIVE.get_or_init(|| AtomicUsize::new(0))
}

#[derive(Clone)]
pub struct CachedFavicon {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone)]
pub struct ResolvedSiteIcon {
    pub bytes: Vec<u8>,
    pub content_type: &'static str,
    pub ext: &'static str,
}

#[derive(Clone)]
enum CacheSlot {
    Ready(CachedFavicon),
    Failed,
}

struct ResolvePermit;

impl ResolvePermit {
    fn try_acquire() -> Option<Self> {
        let counter = active_site_icon_resolves();
        loop {
            let cur = counter.load(Ordering::Acquire);
            if cur >= MAX_CONCURRENT_SITE_ICON_RESOLVES {
                return None;
            }
            if counter
                .compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return Some(Self);
            }
        }
    }
}

impl Drop for ResolvePermit {
    fn drop(&mut self) {
        active_site_icon_resolves().fetch_sub(1, Ordering::AcqRel);
    }
}

/// Records a browser-captured favicon URL (from CEF) for the page's origin so shortcut
/// icon resolution can immediately use icons discovered after JS execution, SPA routing,
/// or authenticated sessions.
pub fn record_page_icon_hint(page_url: &str, icon_url: &str) {
    let icon = icon_url.trim();
    if icon.is_empty() {
        return;
    }
    let valid_scheme = icon.starts_with("http://")
        || icon.starts_with("https://")
        || icon.starts_with("data:image/");
    if !valid_scheme {
        return;
    }
    if (icon.starts_with("http://") || icon.starts_with("https://"))
        && !is_safe_public_http_url(icon)
    {
        return;
    }
    let Some(parsed_page) = parse_http_url(page_url) else {
        return;
    };
    let origin = parsed_page.origin();
    if !is_safe_public_http_url(&origin) {
        return;
    }
    if let Ok(mut hints) = page_icon_hints().write() {
        if hints.len() >= MAX_ICON_HINT_ENTRIES && !hints.contains_key(&origin) {
            let drop_count = hints.len() / 4;
            let keys: Vec<String> = hints.keys().take(drop_count).cloned().collect();
            for k in keys {
                hints.remove(&k);
            }
        }
        hints.insert(origin.clone(), icon.to_string());
    }
    if let Ok(mut neg) = negative_icon_cache().lock() {
        neg.remove(&origin);
    }
}

fn get_page_icon_hint(page_url: &str) -> Option<String> {
    let origin = parse_http_url(page_url)?.origin();
    page_icon_hints().read().ok()?.get(&origin).cloned()
}

/// Asynchronous, non-blocking site favicon downloader & RGBA decoder with in-memory caching.
/// Never blocks the Slint/winit UI thread; tabs render a grey fallback icon until Ready.
pub struct FaviconCacheModule {
    cache: Arc<RwLock<HashMap<String, CacheSlot>>>,
    in_flight: Arc<Mutex<HashSet<String>>>,
    active_fetches: Arc<AtomicUsize>,
    dirty: Arc<AtomicBool>,
    eviction_epoch: Arc<AtomicU64>,
}

impl FaviconCacheModule {
    pub fn new() -> Self {
        Self {
            cache: Arc::new(RwLock::new(HashMap::new())),
            in_flight: Arc::new(Mutex::new(HashSet::new())),
            active_fetches: Arc::new(AtomicUsize::new(0)),
            dirty: Arc::new(AtomicBool::new(false)),
            eviction_epoch: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::AcqRel)
    }

    /// Returns a cached Slint `Image` if already decoded; otherwise queues a background fetch.
    /// Reuses a UI-thread `slint::Image` handle per URL to avoid copying RGBA buffers each sync.
    pub fn get_or_fetch_slint_image(&self, icon_url: Option<&str>, page_url: &str) -> Option<Image> {
        let resolved_url = icon_url
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| get_page_icon_hint(page_url))
            .or_else(|| fallback_favicon_url(page_url))?;

        let cur_epoch = self.eviction_epoch.load(Ordering::Acquire);
        if let Some(cached_img) = UI_FAVICON_IMAGE_CACHE.with(|cell| {
            let mut cache = cell.borrow_mut();
            if cache.0 != cur_epoch {
                cache.1.clear();
                cache.0 = cur_epoch;
            }
            cache.1.get(&resolved_url).cloned()
        }) {
            return Some(cached_img);
        }

        if let Ok(map) = self.cache.read() {
            match map.get(&resolved_url) {
                Some(CacheSlot::Ready(icon)) => {
                    let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                        &icon.rgba,
                        icon.width,
                        icon.height,
                    );
                    let img = Image::from_rgba8(buf);
                    UI_FAVICON_IMAGE_CACHE.with(|cell| {
                        let mut cache = cell.borrow_mut();
                        if cache.0 != cur_epoch {
                            cache.1.clear();
                            cache.0 = cur_epoch;
                        }
                        if cache.1.len() >= MAX_FAVICON_CACHE_ENTRIES {
                            let drop_count = cache.1.len() / 4;
                            let keys: Vec<String> =
                                cache.1.keys().take(drop_count).cloned().collect();
                            for k in keys {
                                cache.1.remove(&k);
                            }
                        }
                        cache.1.insert(resolved_url, img.clone());
                    });
                    return Some(img);
                }
                Some(CacheSlot::Failed) => return None,
                None => {}
            }
        }

        self.spawn_fetch(resolved_url);
        None
    }

    fn spawn_fetch(&self, icon_url: String) {
        if self.active_fetches.load(Ordering::Relaxed) >= MAX_CONCURRENT_FAVICON_FETCHES {
            return;
        }
        {
            let Ok(mut flight) = self.in_flight.lock() else {
                return;
            };
            if flight.contains(&icon_url) {
                return;
            }
            flight.insert(icon_url.clone());
        }

        self.active_fetches.fetch_add(1, Ordering::Relaxed);
        let cache = self.cache.clone();
        let in_flight = self.in_flight.clone();
        let active_fetches = self.active_fetches.clone();
        let dirty = self.dirty.clone();
        let eviction_epoch = self.eviction_epoch.clone();

        let thread_url = icon_url.clone();
        let spawn_res = std::thread::Builder::new()
            .name("kestrel-favicon".to_string())
            .spawn(move || {
                let decoded = fetch_and_decode_favicon(&thread_url);
                let is_ready = decoded.is_some();
                let slot = match decoded {
                    Some(icon) => CacheSlot::Ready(icon),
                    None => CacheSlot::Failed,
                };
                if let Ok(mut map) = cache.write() {
                    if map.len() >= MAX_FAVICON_CACHE_ENTRIES {
                        // Drop failed negative entries first before evicting ready favicons.
                        map.retain(|_, v| matches!(v, CacheSlot::Ready(_)));
                        if map.len() >= MAX_FAVICON_CACHE_ENTRIES {
                            let drop_count = map.len() / 4;
                            let keys: Vec<String> = map.keys().take(drop_count).cloned().collect();
                            for k in keys {
                                map.remove(&k);
                            }
                            eviction_epoch.fetch_add(1, Ordering::AcqRel);
                        }
                    }
                    map.insert(thread_url.clone(), slot);
                }
                if let Ok(mut flight) = in_flight.lock() {
                    flight.remove(&thread_url);
                }
                active_fetches.fetch_sub(1, Ordering::Relaxed);
                if is_ready {
                    dirty.store(true, Ordering::Release);
                }
            });
        if spawn_res.is_err() {
            if let Ok(mut flight) = self.in_flight.lock() {
                flight.remove(&icon_url);
            }
            self.active_fetches.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

pub fn fallback_favicon_url(page_url: &str) -> Option<String> {
    let parsed = parse_http_url(page_url)?;
    if !is_safe_public_http_url(&parsed.origin()) {
        return None;
    }
    Some(format!("{}/favicon.ico", parsed.origin()))
}

/// Resolves a website icon for a shortcut using 7 mechanisms in order:
/// 1. Persistent disk cache (`app_data_dir/icon-cache/`).
/// 2. Live CEF-captured favicon hint for the site's origin.
/// 3. Full HTML `<head>` discovery (`<link rel=...>`, `<base>`, `og:logo`, `msapplication-TileImage`,
///    JSON-LD `logo`, `og:image`/`twitter:image`, inline `data:` PNG/SVG).
/// 4. Web App Manifest (`<link rel="manifest">`, `/manifest.json`, `/site.webmanifest`).
/// 5. Windows `browserconfig.xml` (`msapplication-config` / `/browserconfig.xml`).
/// 6. Well-known root paths across both the origin and `www.` ↔ apex swap.
/// 7. Public favicon aggregator fallbacks (DuckDuckGo / Google S2) with strict image validation.
pub fn resolve_site_icon_for_shortcut(
    page_url: &str,
    app_data_dir: &Path,
) -> Option<ResolvedSiteIcon> {
    let parsed = parse_http_url(page_url)?;
    let origin = parsed.origin();
    if !is_safe_public_http_url(&origin) {
        return None;
    }

    let cache_dir = app_data_dir.join("icon-cache");
    if let Some(hit) = read_disk_icon_cache(&cache_dir, &origin) {
        return Some(hit);
    }

    // Check negative cache (unless CEF provided a fresh hint, which clears the entry).
    if let Ok(mut neg) = negative_icon_cache().lock() {
        if let Some(ts) = neg.get(&origin) {
            if ts.elapsed() < NEGATIVE_CACHE_TTL {
                return None;
            }
            neg.remove(&origin);
        }
    }

    // Per-origin in-flight deduplication so parallel <img> loads share one lookup.
    let (slot, is_owner) = {
        let Ok(mut flight) = site_icon_in_flight().lock() else {
            return None;
        };
        if let Some(existing) = flight.get(&origin) {
            (existing.clone(), false)
        } else {
            let created: InFlightSlot = Arc::new((Mutex::new(None), Condvar::new()));
            flight.insert(origin.clone(), created.clone());
            (created, true)
        }
    };

    if !is_owner {
        let Ok(guard) = slot.0.lock() else {
            return None;
        };
        let (guard, _) = slot
            .1
            .wait_timeout_while(guard, Duration::from_secs(12), |v| v.is_none())
            .ok()?;
        return guard.clone().flatten();
    }

    let _permit = ResolvePermit::try_acquire();
    let result = if _permit.is_some() {
        resolve_site_icon_uncached(&parsed, &origin)
    } else {
        None
    };

    if let Some(ref icon) = result {
        write_disk_icon_cache(&cache_dir, &origin, icon);
    } else if _permit.is_some() {
        if let Ok(mut neg) = negative_icon_cache().lock() {
            if neg.len() >= MAX_ICON_HINT_ENTRIES {
                neg.retain(|_, ts| ts.elapsed() < NEGATIVE_CACHE_TTL);
            }
            neg.insert(origin.clone(), Instant::now());
        }
    }

    if let Ok(mut flight) = site_icon_in_flight().lock() {
        flight.remove(&origin);
    }
    if let Ok(mut guard) = slot.0.lock() {
        *guard = Some(result.clone());
        slot.1.notify_all();
    }
    result
}

#[derive(Clone)]
struct IconCandidate {
    url: String,
    score: i32,
    is_meta_banner: bool,
}

fn resolve_site_icon_uncached(parsed: &ParsedUrl, origin: &str) -> Option<ResolvedSiteIcon> {
    let mut tried_urls: HashSet<String> = HashSet::new();

    // Mechanism 2: Live CEF-captured favicon hint for this origin.
    if let Some(hint) = get_page_icon_hint(origin) {
        if let Some(icon) = fetch_icon_candidate(&hint, false, &mut tried_urls) {
            return Some(icon);
        }
    }

    // Mechanism 3: Fetch HTML document (original URL, then origin root, then www/apex swap).
    let mut candidates: Vec<IconCandidate> = Vec::new();
    let mut manifest_urls: Vec<String> = Vec::new();
    let mut browserconfig_urls: Vec<String> = Vec::new();

    let mut page_probes = vec![parsed.full_url()];
    let root_url = format!("{}/", origin);
    if !page_probes.contains(&root_url) {
        page_probes.push(root_url);
    }
    if let Some(alt_origin) = alternate_www_origin(parsed) {
        page_probes.push(format!("{}/", alt_origin));
    }

    let mut html_found = false;
    for probe in &page_probes {
        if let Some((final_url, body_bytes, content_type)) =
            http_get_safe(probe, MAX_HTML_READ_BYTES, "text/html,application/xhtml+xml;q=0.9,*/*;q=0.5")
        {
            if looks_like_html(&content_type, &body_bytes) {
                html_found = true;
                let html = String::from_utf8_lossy(&body_bytes);
                let extracted = parse_html_icon_metadata(&html, &final_url);
                candidates.extend(extracted.icons);
                for m in extracted.manifests {
                    if !manifest_urls.contains(&m) {
                        manifest_urls.push(m);
                    }
                }
                for bc in extracted.browserconfigs {
                    if !browserconfig_urls.contains(&bc) {
                        browserconfig_urls.push(bc);
                    }
                }
                break;
            }
        }
    }

    // Try high-confidence HTML candidates first (score >= 50 skips slow manifest fetches on hit).
    candidates.sort_by(|a, b| b.score.cmp(&a.score));
    for cand in candidates.iter().filter(|c| c.score >= 50) {
        if let Some(icon) = fetch_icon_candidate(&cand.url, cand.is_meta_banner, &mut tried_urls) {
            return Some(icon);
        }
    }

    // Mechanism 4: Web App Manifest (<link rel="manifest"> + well-known paths).
    let default_manifests = [
        format!("{}/manifest.json", origin),
        format!("{}/site.webmanifest", origin),
    ];
    for dm in default_manifests {
        if !manifest_urls.contains(&dm) {
            manifest_urls.push(dm);
        }
    }
    let mut manifest_candidates: Vec<IconCandidate> = Vec::new();
    for m_url in manifest_urls.iter().take(4) {
        if let Some((final_url, body_bytes, ct)) =
            http_get_safe(m_url, MAX_MANIFEST_READ_BYTES, "application/manifest+json,application/json;q=0.9,*/*;q=0.5")
        {
            let ct_low = ct.to_ascii_lowercase();
            if ct_low.contains("html") {
                continue;
            }
            let text = String::from_utf8_lossy(&body_bytes);
            manifest_candidates.extend(parse_web_manifest_icons(&text, &final_url));
            if !manifest_candidates.is_empty() {
                break;
            }
        }
    }
    manifest_candidates.sort_by(|a, b| b.score.cmp(&a.score));
    for cand in &manifest_candidates {
        if let Some(icon) = fetch_icon_candidate(&cand.url, false, &mut tried_urls) {
            return Some(icon);
        }
    }

    // Mechanism 5: Windows browserconfig.xml (Tile images).
    let default_bc = format!("{}/browserconfig.xml", origin);
    if !browserconfig_urls.contains(&default_bc) {
        browserconfig_urls.push(default_bc);
    }
    for bc_url in browserconfig_urls.iter().take(2) {
        if let Some((final_url, body_bytes, ct)) =
            http_get_safe(bc_url, MAX_MANIFEST_READ_BYTES, "application/xml,text/xml;q=0.9,*/*;q=0.5")
        {
            if ct.to_ascii_lowercase().contains("html") {
                continue;
            }
            let xml = String::from_utf8_lossy(&body_bytes);
            let mut bc_icons = parse_browserconfig_icons(&xml, &final_url);
            bc_icons.sort_by(|a, b| b.score.cmp(&a.score));
            for cand in bc_icons {
                if let Some(icon) = fetch_icon_candidate(&cand.url, false, &mut tried_urls) {
                    return Some(icon);
                }
            }
        }
    }

    // Mechanism 6: Well-known root paths on origin + www/apex swap.
    let well_known_paths = [
        "/apple-touch-icon.png",
        "/apple-touch-icon-precomposed.png",
        "/apple-touch-icon-180x180.png",
        "/favicon.svg",
        "/favicon-96x96.png",
        "/favicon-32x32.png",
        "/icon.svg",
        "/icon.png",
        "/favicon.ico",
    ];
    let mut probe_origins = vec![origin.to_string()];
    if let Some(alt_origin) = alternate_www_origin(parsed) {
        probe_origins.push(alt_origin);
    }
    for probe_origin in &probe_origins {
        for rel in well_known_paths {
            let url = format!("{}{}", probe_origin, rel);
            if let Some(icon) = fetch_icon_candidate(&url, false, &mut tried_urls) {
                return Some(icon);
            }
        }
        // Only try second origin well-known paths if first HTML didn't already load fine.
        if html_found && probe_origin.as_str() == origin {
            break;
        }
    }

    // Try remaining lower-priority HTML candidates (mask-icon, og:image, twitter:image, JSON-LD).
    for cand in candidates.iter().filter(|c| c.score < 50) {
        if let Some(icon) = fetch_icon_candidate(&cand.url, cand.is_meta_banner, &mut tried_urls) {
            return Some(icon);
        }
    }

    // Mechanism 7: Free public favicon aggregator fallbacks (for JS-challenge / 403 / Cloudflare sites).
    let encoded_host = percent_encode_component(&parsed.host_only);
    let aggregators = [
        format!("https://icons.duckduckgo.com/ip3/{}.ico", encoded_host),
        format!(
            "https://www.google.com/s2/favicons?domain={}&sz=128",
            encoded_host
        ),
    ];
    for agg_url in aggregators {
        if let Some(icon) = fetch_icon_candidate(&agg_url, false, &mut tried_urls) {
            return Some(icon);
        }
    }

    None
}

fn fetch_icon_candidate(
    raw_url: &str,
    reject_wide_banner: bool,
    tried_urls: &mut HashSet<String>,
) -> Option<ResolvedSiteIcon> {
    let url = raw_url.trim();
    if url.is_empty() || !tried_urls.insert(url.to_string()) {
        return None;
    }

    let bytes = if let Some(rest) = url.strip_prefix("data:") {
        decode_data_url_any(rest)?
    } else if url.starts_with("http://") || url.starts_with("https://") {
        let (_final_url, body, _ct) = http_get_safe(
            url,
            MAX_ICON_READ_BYTES,
            "image/avif,image/webp,image/png,image/svg+xml,image/x-icon,image/*;q=0.8,*/*;q=0.2",
        )?;
        body
    } else {
        return None;
    };

    sniff_and_validate_icon(&bytes, reject_wide_banner)
}

fn sniff_and_validate_icon(raw: &[u8], reject_wide_banner: bool) -> Option<ResolvedSiteIcon> {
    if raw.len() < 16 {
        return None;
    }

    let (content_type, ext, is_svg) = if raw.starts_with(b"\x89PNG\r\n\x1a\n") {
        ("image/png", "png", false)
    } else if raw.starts_with(b"\x00\x00\x01\x00") || raw.starts_with(b"\x00\x00\x02\x00") {
        ("image/x-icon", "ico", false)
    } else if raw.starts_with(b"\xff\xd8\xff") {
        ("image/jpeg", "jpg", false)
    } else if raw.len() >= 12 && &raw[0..4] == b"RIFF" && &raw[8..12] == b"WEBP" {
        ("image/webp", "webp", false)
    } else if raw.starts_with(b"GIF87a") || raw.starts_with(b"GIF89a") {
        ("image/gif", "gif", false)
    } else if raw.starts_with(b"BM") {
        ("image/bmp", "bmp", false)
    } else if is_safe_svg_bytes(raw) {
        ("image/svg+xml", "svg", true)
    } else {
        return None;
    };

    if !is_svg {
        if let Ok(img) = image::load_from_memory(raw) {
            let w = img.width();
            let h = img.height();
            // Reject 1x1 tracking spacers / empty images.
            if w < 8 || h < 8 {
                return None;
            }
            if reject_wide_banner {
                let ratio = (w.max(h) as f32) / (w.min(h) as f32);
                if ratio > 1.85 {
                    return None;
                }
            }
        } else if ext == "ico" || ext == "bmp" || ext == "png" || ext == "jpg" || ext == "webp" || ext == "gif" {
            // Some valid multi-frame ICOs or progressive JPEGs can still decode fine in Chromium;
            // keep ICOs larger than 64 bytes, reject tiny/corrupt non-ICO payloads.
            if ext != "ico" || raw.len() < 64 {
                return None;
            }
        }
    }

    Some(ResolvedSiteIcon {
        bytes: raw.to_vec(),
        content_type,
        ext,
    })
}

fn is_safe_svg_bytes(raw: &[u8]) -> bool {
    if raw.len() > MAX_SVG_READ_BYTES || raw.len() < 24 {
        return false;
    }
    let Ok(text) = std::str::from_utf8(raw) else {
        return false;
    };
    let lower = text.trim_start_matches('\u{feff}').trim_start().to_ascii_lowercase();
    let looks_svg = (lower.starts_with("<svg")
        || lower.starts_with("<?xml")
        || lower.starts_with("<!--"))
        && lower.contains("<svg")
        && lower.contains("</svg>");
    if !looks_svg {
        return false;
    }
    // Defense-in-depth: block active scripts, inline handlers, and foreignObject embeds.
    let blocked = [
        "<script",
        "javascript:",
        "<foreignobject",
        "onload=",
        "onerror=",
        "onclick=",
        "onmouseover=",
        "onanimationstart=",
    ];
    !blocked.iter().any(|pat| lower.contains(pat))
}

fn looks_like_html(content_type: &str, bytes: &[u8]) -> bool {
    let ct = content_type.to_ascii_lowercase();
    if ct.contains("text/html") || ct.contains("application/xhtml") {
        return true;
    }
    let prefix = String::from_utf8_lossy(&bytes[..bytes.len().min(512)]).to_ascii_lowercase();
    prefix.contains("<!doctype html") || prefix.contains("<html") || prefix.contains("<head")
}

struct HtmlIconMetadata {
    icons: Vec<IconCandidate>,
    manifests: Vec<String>,
    browserconfigs: Vec<String>,
}

fn parse_html_icon_metadata(html: &str, page_url: &str) -> HtmlIconMetadata {
    let cleaned = strip_html_comments(html);
    let mut base_url = page_url.to_string();
    let mut icons = Vec::new();
    let mut manifests = Vec::new();
    let mut browserconfigs = Vec::new();

    // First pass: look for <base href="..."> inside <head> (or before tags).
    for (tag_name, attrs) in iter_html_tags(&cleaned) {
        if tag_name == "base" {
            if let Some(href) = attrs.get("href") {
                if let Some(resolved) = resolve_url(&base_url, href) {
                    base_url = resolved;
                    break;
                }
            }
        }
        if tag_name == "body" {
            break;
        }
    }

    for (tag_name, attrs) in iter_html_tags(&cleaned) {
        match tag_name.as_str() {
            "link" => {
                let Some(rel_raw) = attrs.get("rel") else {
                    continue;
                };
                let Some(href_raw) = attrs.get("href") else {
                    continue;
                };
                let rel = rel_raw.to_ascii_lowercase();
                let tokens: Vec<&str> = rel.split_whitespace().collect();
                let Some(resolved) = resolve_url(&base_url, href_raw) else {
                    continue;
                };
                let is_manifest = tokens.contains(&"manifest");
                if is_manifest {
                    if !manifests.contains(&resolved) {
                        manifests.push(resolved);
                    }
                    continue;
                }

                let is_apple_touch = tokens.contains(&"apple-touch-icon")
                    || tokens.contains(&"apple-touch-icon-precomposed");
                let is_fluid = tokens.contains(&"fluid-icon");
                let is_mask = tokens.contains(&"mask-icon");
                let is_icon = tokens.contains(&"icon")
                    || (tokens.contains(&"shortcut") && tokens.contains(&"icon"));

                if !is_apple_touch && !is_fluid && !is_mask && !is_icon {
                    continue;
                }

                let type_low = attrs
                    .get("type")
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_default();
                let sizes_low = attrs
                    .get("sizes")
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_default();
                let max_dim = parse_max_icon_size(&sizes_low);
                let is_svg = type_low.contains("svg")
                    || resolved.to_ascii_lowercase().contains(".svg")
                    || resolved.starts_with("data:image/svg+xml");

                let mut score = if is_apple_touch {
                    85
                } else if is_fluid {
                    78
                } else if is_icon && is_svg {
                    95
                } else if is_icon {
                    70
                } else if is_mask {
                    35
                } else {
                    0
                };

                if sizes_low == "any" && is_svg {
                    score += 20;
                } else if max_dim >= 180 {
                    score += 28;
                } else if max_dim >= 120 {
                    score += 24;
                } else if max_dim >= 64 {
                    score += 18;
                } else if max_dim >= 32 {
                    score += 10;
                } else if max_dim == 16 {
                    score -= 10;
                }
                if type_low.contains("png") || type_low.contains("webp") {
                    score += 6;
                }

                icons.push(IconCandidate {
                    url: resolved,
                    score,
                    is_meta_banner: false,
                });
            }
            "meta" => {
                let key = attrs
                    .get("property")
                    .or_else(|| attrs.get("name"))
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_default();
                let Some(content) = attrs.get("content") else {
                    continue;
                };
                if key == "msapplication-config" {
                    let trimmed = content.trim();
                    if !trimmed.eq_ignore_ascii_case("none") {
                        if let Some(resolved) = resolve_url(&base_url, trimmed) {
                            if !browserconfigs.contains(&resolved) {
                                browserconfigs.push(resolved);
                            }
                        }
                    }
                    continue;
                }
                let (score, is_banner) = match key.as_str() {
                    "og:logo" => (82, false),
                    "msapplication-tileimage" => (72, false),
                    "og:image" | "og:image:secure_url" => (30, true),
                    "twitter:image" | "twitter:image:src" => (26, true),
                    _ => continue,
                };
                if let Some(resolved) = resolve_url(&base_url, content) {
                    icons.push(IconCandidate {
                        url: resolved,
                        score,
                        is_meta_banner: is_banner,
                    });
                }
            }
            _ => {}
        }
    }

    // Lightweight JSON-LD "logo" extraction (common on news/brand/enterprise sites).
    for logo in extract_json_ld_logos(&cleaned, &base_url) {
        icons.push(IconCandidate {
            url: logo,
            score: 40,
            is_meta_banner: true,
        });
    }

    HtmlIconMetadata {
        icons,
        manifests,
        browserconfigs,
    }
}

fn parse_web_manifest_icons(json_text: &str, manifest_url: &str) -> Vec<IconCandidate> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(json_text) else {
        return Vec::new();
    };
    let Some(arr) = val.get("icons").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in arr {
        let Some(src) = entry.get("src").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(resolved) = resolve_url(manifest_url, src) else {
            continue;
        };
        let sizes = entry
            .get("sizes")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let mime = entry
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let purpose = entry
            .get("purpose")
            .and_then(|v| v.as_str())
            .unwrap_or("any")
            .to_ascii_lowercase();

        let dim = parse_max_icon_size(&sizes);
        let is_svg = mime.contains("svg") || resolved.to_ascii_lowercase().contains(".svg");
        let mut score = if is_svg { 92 } else { 72 };
        if dim >= 192 && dim <= 512 {
            score += 24;
        } else if dim >= 128 {
            score += 20;
        } else if dim >= 64 {
            score += 12;
        } else if dim > 512 {
            // Very large icons are slower to download than 192/256px.
            score += 10;
        }
        if mime.contains("png") || mime.contains("webp") {
            score += 6;
        }
        if purpose.contains("monochrome") && !purpose.contains("any") {
            score -= 30;
        }
        if purpose.contains("maskable") && !purpose.contains("any") {
            score -= 5;
        }

        out.push(IconCandidate {
            url: resolved,
            score,
            is_meta_banner: false,
        });
    }
    out
}

fn parse_browserconfig_icons(xml: &str, xml_url: &str) -> Vec<IconCandidate> {
    let mut out = Vec::new();
    for (tag_name, attrs) in iter_html_tags(xml) {
        let score = match tag_name.as_str() {
            "square150x150logo" => 80,
            "square310x310logo" => 76,
            "square70x70logo" => 70,
            _ => continue,
        };
        if let Some(src) = attrs.get("src") {
            if let Some(resolved) = resolve_url(xml_url, src) {
                out.push(IconCandidate {
                    url: resolved,
                    score,
                    is_meta_banner: false,
                });
            }
        }
    }
    out
}

fn extract_json_ld_logos(html: &str, base_url: &str) -> Vec<String> {
    let lower = html.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut cursor = 0;
    while let Some(rel_start) = lower[cursor..].find("<script") {
        let start = cursor + rel_start;
        let Some(rel_gt) = lower[start..].find('>') else {
            break;
        };
        let open_end = start + rel_gt + 1;
        let open_tag = &lower[start..open_end];
        let Some(rel_close) = lower[open_end..].find("</script") else {
            break;
        };
        let close_start = open_end + rel_close;
        cursor = close_start + 8;

        if !open_tag.contains("ld+json") {
            continue;
        }
        let body = html[open_end..close_start].trim();
        let Ok(val) = serde_json::from_str::<serde_json::Value>(body) else {
            continue;
        };
        collect_json_ld_logo_values(&val, base_url, &mut out);
        if out.len() >= 2 {
            break;
        }
    }
    out
}

fn collect_json_ld_logo_values(val: &serde_json::Value, base_url: &str, out: &mut Vec<String>) {
    match val {
        serde_json::Value::Object(map) => {
            if let Some(logo) = map.get("logo") {
                let raw = match logo {
                    serde_json::Value::String(s) => Some(s.as_str()),
                    serde_json::Value::Object(obj) => obj.get("url").and_then(|v| v.as_str()),
                    _ => None,
                };
                if let Some(r) = raw {
                    if let Some(resolved) = resolve_url(base_url, r) {
                        if !out.contains(&resolved) {
                            out.push(resolved);
                        }
                    }
                }
            }
            if let Some(graph) = map.get("@graph") {
                collect_json_ld_logo_values(graph, base_url, out);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items.iter().take(8) {
                collect_json_ld_logo_values(item, base_url, out);
                if out.len() >= 2 {
                    break;
                }
            }
        }
        _ => {}
    }
}

fn strip_html_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        if let Some(end) = rest[start + 4..].find("-->") {
            rest = &rest[start + 4 + end + 3..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn iter_html_tags(html: &str) -> Vec<(String, HashMap<String, String>)> {
    let mut tags = Vec::new();
    let bytes = html.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        i += 1;
        if i >= bytes.len() || bytes[i] == b'/' || bytes[i] == b'!' || bytes[i] == b'?' {
            continue;
        }
        let name_start = i;
        while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b'_') {
            i += 1;
        }
        if i == name_start {
            continue;
        }
        let tag_name = html[name_start..i].to_ascii_lowercase();
        let interested = matches!(
            tag_name.as_str(),
            "link"
                | "meta"
                | "base"
                | "body"
                | "square150x150logo"
                | "square310x310logo"
                | "square70x70logo"
        );

        let mut attrs = HashMap::new();
        while i < bytes.len() {
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            if bytes[i] == b'>' {
                i += 1;
                break;
            }
            if bytes[i] == b'/' {
                i += 1;
                if i < bytes.len() && bytes[i] == b'>' {
                    i += 1;
                    break;
                }
                continue;
            }
            let attr_start = i;
            while i < bytes.len()
                && !bytes[i].is_ascii_whitespace()
                && bytes[i] != b'='
                && bytes[i] != b'>'
                && bytes[i] != b'/'
            {
                i += 1;
            }
            if i == attr_start {
                i += 1;
                continue;
            }
            let key = html[attr_start..i].to_ascii_lowercase();
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let value = if i < bytes.len() && bytes[i] == b'=' {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                    let quote = bytes[i];
                    i += 1;
                    let val_start = i;
                    while i < bytes.len() && bytes[i] != quote {
                        i += 1;
                    }
                    let val = &html[val_start..i];
                    if i < bytes.len() {
                        i += 1;
                    }
                    decode_html_entities(val)
                } else {
                    let val_start = i;
                    while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                        i += 1;
                    }
                    decode_html_entities(&html[val_start..i])
                }
            } else {
                String::new()
            };
            if interested {
                attrs.insert(key, value);
            }
        }
        if interested {
            tags.push((tag_name, attrs));
        }
    }
    tags
}

fn decode_html_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

fn parse_max_icon_size(sizes: &str) -> u32 {
    let mut best = 0u32;
    for part in sizes.split_whitespace() {
        let lower = part.to_ascii_lowercase();
        if let Some((w, h)) = lower.split_once('x') {
            if let (Ok(wn), Ok(hn)) = (w.parse::<u32>(), h.parse::<u32>()) {
                best = best.max(wn.min(hn));
            }
        }
    }
    best
}

fn http_get_safe(url: &str, max_bytes: u64, accept: &str) -> Option<(String, Vec<u8>, String)> {
    let mut current = url.to_string();
    for _ in 0..=MAX_REDIRECTS {
        if !is_safe_public_http_url(&current) {
            return None;
        }
        let resp = match shared_favicon_agent()
            .get(&current)
            .set("User-Agent", BROWSER_USER_AGENT)
            .set("Accept", accept)
            .call()
        {
            Ok(r) => r,
            Err(ureq::Error::Status(code, r)) if matches!(code, 301 | 302 | 303 | 307 | 308) => {
                let loc = r.header("location")?;
                let next = resolve_url(&current, loc)?;
                current = next;
                continue;
            }
            Err(_) => return None,
        };
        let status = resp.status();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let loc = resp.header("location")?;
            let next = resolve_url(&current, loc)?;
            current = next;
            continue;
        }
        if !(200..300).contains(&status) {
            return None;
        }
        let content_type = resp.header("content-type").unwrap_or("").to_string();
        let mut buf = Vec::with_capacity(8192);
        resp.into_reader()
            .take(max_bytes)
            .read_to_end(&mut buf)
            .ok()?;
        return Some((current, buf, content_type));
    }
    None
}

struct ParsedUrl {
    scheme: String,
    host_port: String,
    host_only: String,
    path_query: String,
}

impl ParsedUrl {
    fn origin(&self) -> String {
        format!("{}://{}", self.scheme, self.host_port)
    }

    fn full_url(&self) -> String {
        format!("{}://{}{}", self.scheme, self.host_port, self.path_query)
    }
}

fn parse_http_url(raw: &str) -> Option<ParsedUrl> {
    let trimmed = raw.trim();
    let (scheme, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        ("https", r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        ("http", r)
    } else if trimmed.len() >= 8 && trimmed[..8].eq_ignore_ascii_case("https://") {
        ("https", &trimmed[8..])
    } else if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("http://") {
        ("http", &trimmed[7..])
    } else {
        return None;
    };

    let no_frag = rest.split('#').next().unwrap_or(rest);
    let authority_end = no_frag.find(['/', '?']).unwrap_or(no_frag.len());
    let authority = &no_frag[..authority_end];
    let path_query_raw = &no_frag[authority_end..];
    if authority.is_empty() || authority.contains([' ', '\t', '\r', '\n']) {
        return None;
    }

    // Strip optional userinfo@ to avoid host confusion.
    let host_port = authority
        .rsplit_once('@')
        .map(|(_, hp)| hp)
        .unwrap_or(authority);
    if host_port.is_empty() {
        return None;
    }

    let host_only = if host_port.starts_with('[') {
        let end = host_port.find(']')?;
        host_port[1..end].to_string()
    } else {
        host_port
            .split_once(':')
            .map(|(h, _)| h)
            .unwrap_or(host_port)
            .to_string()
    };
    if host_only.is_empty() {
        return None;
    }

    let path_query = if path_query_raw.is_empty() {
        "/".to_string()
    } else if path_query_raw.starts_with('?') {
        format!("/{}", path_query_raw)
    } else {
        path_query_raw.to_string()
    };

    Some(ParsedUrl {
        scheme: scheme.to_string(),
        host_port: host_port.to_string(),
        host_only,
        path_query,
    })
}

fn alternate_www_origin(parsed: &ParsedUrl) -> Option<String> {
    let lower = parsed.host_only.to_ascii_lowercase();
    if lower.parse::<Ipv4Addr>().is_ok() || lower.parse::<Ipv6Addr>().is_ok() {
        return None;
    }
    let alt_host = if let Some(stripped) = lower.strip_prefix("www.") {
        if stripped.contains('.') {
            stripped.to_string()
        } else {
            return None;
        }
    } else if lower.split('.').count() == 2 {
        format!("www.{}", lower)
    } else {
        return None;
    };
    Some(format!("{}://{}", parsed.scheme, alt_host))
}

fn resolve_url(base_url: &str, raw_ref: &str) -> Option<String> {
    let r = raw_ref.trim();
    if r.is_empty() || r.starts_with('#') {
        return None;
    }
    let low = r.to_ascii_lowercase();
    if low.starts_with("data:image/") {
        return Some(r.to_string());
    }
    if low.starts_with("javascript:")
        || low.starts_with("vbscript:")
        || low.starts_with("file:")
        || low.starts_with("blob:")
        || low.starts_with("data:")
    {
        return None;
    }
    if low.starts_with("http://") || low.starts_with("https://") {
        return is_safe_public_http_url(r).then(|| r.to_string());
    }
    let base = parse_http_url(base_url)?;
    if let Some(proto_rel) = r.strip_prefix("//") {
        let candidate = format!("{}://{}", base.scheme, proto_rel);
        return is_safe_public_http_url(&candidate).then_some(candidate);
    }
    if r.starts_with('/') {
        let candidate = format!("{}{}", base.origin(), r);
        return is_safe_public_http_url(&candidate).then_some(candidate);
    }
    let base_path = base.path_query.split('?').next().unwrap_or("/");
    let dir = match base_path.rfind('/') {
        Some(idx) => &base_path[..=idx],
        None => "/",
    };
    let joined = normalize_url_path(&format!("{}{}", dir, r));
    let candidate = format!("{}{}", base.origin(), joined);
    is_safe_public_http_url(&candidate).then_some(candidate)
}

fn normalize_url_path(path: &str) -> String {
    let (p, q) = match path.split_once('?') {
        Some((a, b)) => (a, Some(b)),
        None => (path, None),
    };
    let mut segs: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                segs.pop();
            }
            s => segs.push(s),
        }
    }
    let mut out = format!("/{}", segs.join("/"));
    if p.ends_with('/') && !out.ends_with('/') {
        out.push('/');
    }
    if let Some(qs) = q {
        out.push('?');
        out.push_str(qs);
    }
    out
}

pub fn is_safe_public_http_url(raw: &str) -> bool {
    let Some(parsed) = parse_http_url(raw) else {
        return false;
    };
    let host_low = parsed.host_only.trim_end_matches('.').to_ascii_lowercase();
    if host_low.is_empty()
        || host_low == "localhost"
        || host_low.ends_with(".localhost")
        || host_low.ends_with(".local")
        || host_low.contains([' ', '\t', '\r', '\n', '\\'])
    {
        return false;
    }
    if let Ok(ip4) = host_low.parse::<Ipv4Addr>() {
        return is_public_ipv4(ip4);
    }
    if let Ok(ip6) = host_low.parse::<Ipv6Addr>() {
        return is_public_ipv6(ip6);
    }
    true
}

fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    // Block unspecified, private, CGNAT, loopback, link-local, multicast, reserved.
    !(o[0] == 0
        || o[0] == 10
        || o[0] == 127
        || (o[0] == 100 && (64..=127).contains(&o[1]))
        || (o[0] == 169 && o[1] == 254)
        || (o[0] == 172 && (16..=31).contains(&o[1]))
        || (o[0] == 192 && o[1] == 168)
        || o[0] >= 224)
}

fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
        return false;
    }
    if let Some(ip4) = ip.to_ipv4_mapped() {
        return is_public_ipv4(ip4);
    }
    let seg0 = ip.segments()[0];
    // Block fc00::/7 (unique local) and fe80::/10 (link-local).
    !((seg0 & 0xfe00) == 0xfc00 || (seg0 & 0xffc0) == 0xfe80)
}

pub fn percent_encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn fnv1a_64(input: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in input.bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn disk_cache_prefix(origin: &str) -> String {
    format!("ic_{:016x}.", fnv1a_64(origin))
}

fn read_disk_icon_cache(cache_dir: &Path, origin: &str) -> Option<ResolvedSiteIcon> {
    let prefix = disk_cache_prefix(origin);
    let known: &[(&str, &'static str, &'static str)] = &[
        ("svg", "image/svg+xml", "svg"),
        ("png", "image/png", "png"),
        ("ico", "image/x-icon", "ico"),
        ("webp", "image/webp", "webp"),
        ("jpg", "image/jpeg", "jpg"),
        ("gif", "image/gif", "gif"),
        ("bmp", "image/bmp", "bmp"),
    ];
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    for (ext_name, ct, ext_static) in known {
        let p = cache_dir.join(format!("{}{}", prefix, ext_name));
        let Ok(meta) = fs::metadata(&p) else {
            continue;
        };
        let modified_secs = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        if now_secs > modified_secs && now_secs - modified_secs > DISK_ICON_MAX_AGE_SECS {
            let _ = fs::remove_file(&p);
            continue;
        }
        if let Ok(bytes) = fs::read(&p) {
            if let Some(valid) = sniff_and_validate_icon(&bytes, false) {
                return Some(ResolvedSiteIcon {
                    bytes: valid.bytes,
                    content_type: ct,
                    ext: ext_static,
                });
            }
        }
    }
    None
}

fn write_disk_icon_cache(cache_dir: &Path, origin: &str, icon: &ResolvedSiteIcon) {
    if fs::create_dir_all(cache_dir).is_err() {
        return;
    }
    prune_disk_icon_cache(cache_dir);
    let prefix = disk_cache_prefix(origin);
    // Remove any previous format file for this origin so stale icons never collide.
    for ext in ["svg", "png", "ico", "webp", "jpg", "gif", "bmp"] {
        let old = cache_dir.join(format!("{}{}", prefix, ext));
        if old.exists() && ext != icon.ext {
            let _ = fs::remove_file(old);
        }
    }
    let path: PathBuf = cache_dir.join(format!("{}{}", prefix, icon.ext));
    let _ = fs::write(path, &icon.bytes);
}

fn prune_disk_icon_cache(cache_dir: &Path) {
    let Ok(rd) = fs::read_dir(cache_dir) else {
        return;
    };
    let mut files: Vec<(u64, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if !p.is_file() {
                return None;
            }
            let modified = e
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            Some((modified, p))
        })
        .collect();
    if files.len() < MAX_DISK_ICON_FILES {
        return;
    }
    files.sort_by_key(|(t, _)| *t);
    let remove_count = files.len().saturating_sub(MAX_DISK_ICON_FILES - 32);
    for (_, path) in files.into_iter().take(remove_count) {
        let _ = fs::remove_file(path);
    }
}

fn fetch_and_decode_favicon(url: &str) -> Option<CachedFavicon> {
    let raw_bytes = if let Some(rest) = url.strip_prefix("data:") {
        decode_data_url_any(rest)?
    } else if url.starts_with("http://") || url.starts_with("https://") {
        let (_final_url, body, _ct) = http_get_safe(
            url,
            MAX_ICON_READ_BYTES,
            "image/png,image/webp,image/x-icon,image/*;q=0.8,*/*;q=0.2",
        )?;
        body
    } else {
        return None;
    };

    if raw_bytes.is_empty() {
        return None;
    }

    let img = image::load_from_memory(&raw_bytes).ok()?;
    let resized = if img.width() > 32 || img.height() > 32 {
        img.resize(24, 24, FilterType::Triangle)
    } else {
        img
    };
    let rgba = resized.into_rgba8();
    let width = rgba.width();
    let height = rgba.height();
    if width == 0 || height == 0 {
        return None;
    }
    Some(CachedFavicon {
        width,
        height,
        rgba: rgba.into_raw(),
    })
}

fn decode_data_url_any(rest: &str) -> Option<Vec<u8>> {
    let (meta, payload) = rest.split_once(',')?;
    let meta_low = meta.to_ascii_lowercase();
    if !meta_low.starts_with("image/") {
        return None;
    }
    if meta_low.contains(";base64") {
        decode_base64(payload)
    } else if meta_low.contains("image/svg+xml") {
        Some(percent_decode_bytes(payload))
    } else {
        None
    }
}

fn percent_decode_bytes(s: &str) -> Vec<u8> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(b) = u8::from_str_radix(hex, 16) {
                    out.push(b);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

pub fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    for b in input.bytes() {
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return None,
        };
        buf = (buf << 6) | (val as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Some(out)
}

impl BrowserModule for FaviconCacheModule {
    fn descriptor(&self) -> ModuleDescriptor {
        ModuleDescriptor {
            id: "browser.favicon_cache",
            name: "Site Favicon Cache",
            version: APP_VERSION,
            dependencies: &["core.command_bus"],
            phase: ModulePhase::Initialized,
        }
    }

    fn on_init(&self, _registry: &ModuleRegistry) -> Result<(), String> {
        Ok(())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
