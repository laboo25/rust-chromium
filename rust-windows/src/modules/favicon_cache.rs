use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Duration;

const MAX_CONCURRENT_FAVICON_FETCHES: usize = 6;
const MAX_FAVICON_CACHE_ENTRIES: usize = 256;

thread_local! {
    static UI_FAVICON_IMAGE_CACHE: RefCell<(u64, HashMap<String, Image>)> =
        RefCell::new((0, HashMap::new()));
}

fn shared_favicon_agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(3))
            .timeout_read(Duration::from_secs(5))
            .build()
    })
}

use image::imageops::FilterType;
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

use crate::registry::{BrowserModule, ModuleDescriptor, ModulePhase, ModuleRegistry, APP_VERSION};

#[derive(Clone)]
pub struct CachedFavicon {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone)]
enum CacheSlot {
    Ready(CachedFavicon),
    Failed,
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
    let trimmed = page_url.trim();
    let (scheme, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        ("https://", r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        ("http://", r)
    } else {
        return None;
    };
    let host = rest.split('/').next()?.trim();
    if host.is_empty()
        || host.contains(' ')
        || host.starts_with("127.0.0.1")
        || host.eq_ignore_ascii_case("localhost")
        || host.starts_with("localhost:")
    {
        return None;
    }
    Some(format!("{}{}/favicon.ico", scheme, host))
}

fn fetch_and_decode_favicon(url: &str) -> Option<CachedFavicon> {
    let raw_bytes = if let Some(rest) = url.strip_prefix("data:") {
        decode_data_url_bytes(rest)?
    } else if url.starts_with("http://") || url.starts_with("https://") {
        let resp = shared_favicon_agent()
            .get(url)
            .set("User-Agent", "Mozilla/5.0 KestrelBrowser")
            .call()
            .ok()?;
        let mut buf = Vec::with_capacity(8192);
        resp.into_reader()
            .take(512 * 1024)
            .read_to_end(&mut buf)
            .ok()?;
        buf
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

fn decode_data_url_bytes(rest: &str) -> Option<Vec<u8>> {
    let (meta, payload) = rest.split_once(',')?;
    if !meta.contains(";base64") {
        return None;
    }
    decode_base64(payload)
}

fn decode_base64(input: &str) -> Option<Vec<u8>> {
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
