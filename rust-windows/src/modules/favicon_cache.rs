use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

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
    dirty: Arc<AtomicBool>,
}

impl FaviconCacheModule {
    pub fn new() -> Self {
        Self {
            cache: Arc::new(RwLock::new(HashMap::new())),
            in_flight: Arc::new(Mutex::new(HashSet::new())),
            dirty: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::AcqRel)
    }

    /// Returns a cached Slint `Image` if already decoded; otherwise queues a background fetch.
    pub fn get_or_fetch_slint_image(&self, icon_url: Option<&str>, page_url: &str) -> Option<Image> {
        let resolved_url = icon_url
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| fallback_favicon_url(page_url))?;

        if let Ok(map) = self.cache.read() {
            match map.get(&resolved_url) {
                Some(CacheSlot::Ready(icon)) => {
                    let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                        &icon.rgba,
                        icon.width,
                        icon.height,
                    );
                    return Some(Image::from_rgba8(buf));
                }
                Some(CacheSlot::Failed) => return None,
                None => {}
            }
        }

        self.spawn_fetch(resolved_url);
        None
    }

    fn spawn_fetch(&self, icon_url: String) {
        {
            let Ok(mut flight) = self.in_flight.lock() else {
                return;
            };
            if flight.contains(&icon_url) {
                return;
            }
            flight.insert(icon_url.clone());
        }

        let cache = self.cache.clone();
        let in_flight = self.in_flight.clone();
        let dirty = self.dirty.clone();

        std::thread::spawn(move || {
            let decoded = fetch_and_decode_favicon(&icon_url);
            let slot = match decoded {
                Some(icon) => CacheSlot::Ready(icon),
                None => CacheSlot::Failed,
            };
            if let Ok(mut map) = cache.write() {
                if map.len() > 256 {
                    map.clear();
                }
                map.insert(icon_url.clone(), slot);
            }
            if let Ok(mut flight) = in_flight.lock() {
                flight.remove(&icon_url);
            }
            if matches!(cache.read().ok().and_then(|m| m.get(&icon_url).cloned()), Some(CacheSlot::Ready(_))) {
                dirty.store(true, Ordering::Release);
            }
        });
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
    if host.is_empty() || host.contains(' ') {
        return None;
    }
    Some(format!("{}{}/favicon.ico", scheme, host))
}

fn fetch_and_decode_favicon(url: &str) -> Option<CachedFavicon> {
    let raw_bytes = if let Some(rest) = url.strip_prefix("data:") {
        decode_data_url_bytes(rest)?
    } else if url.starts_with("http://") || url.starts_with("https://") {
        let resp = ureq::get(url)
            .set("User-Agent", "Mozilla/5.0 KestrelBrowser")
            .timeout(Duration::from_secs(5))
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
