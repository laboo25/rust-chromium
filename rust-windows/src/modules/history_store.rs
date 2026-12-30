use serde::{Deserialize, Serialize};
use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLock;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::modules::webui_server::is_webui_http_url;
use crate::registry::{
    atomic_write_json_file, is_internal_url, normalize_site_host, site_host_matches, BrowserModule,
    ModuleDescriptor, ModulePhase, ModuleRegistry, APP_VERSION,
};

pub const MAX_HISTORY_ENTRIES: usize = 250;
pub const MAX_HISTORY_URL_LEN: usize = 2048;
pub const MAX_HISTORY_TITLE_LEN: usize = 240;
const VISIT_DEBOUNCE_SECS: u64 = 4;

fn shrink_vec_if_sparse<T>(list: &mut Vec<T>) {
    let min_cap = list.len().saturating_mul(2).max(64);
    if list.capacity() > min_cap {
        list.shrink_to_fit();
    }
}

/// Returns true only for real, user-facing http/https URLs (excludes internal, WebUI loopback,
/// about:, data:, blob:, javascript:, extension pages, empty or overlong garbage URLs).
pub fn is_recordable_history_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_HISTORY_URL_LEN {
        return false;
    }
    if is_internal_url(trimmed) || is_webui_http_url(trimmed) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    let rest = if let Some(r) = lower.strip_prefix("https://") {
        r
    } else if let Some(r) = lower.strip_prefix("http://") {
        r
    } else {
        return false;
    };
    let host_end = rest.find(&['/', '?', '#'][..]).unwrap_or(rest.len());
    let host = rest[..host_end].trim();
    !host.is_empty()
}

/// Canonical URL key used for deduplication in both HistoryStore and Omnibox suggestions.
/// Strips fragments, lowercases scheme/host, removes default ports (:80/:443), and normalizes
/// trailing slashes so `https://github.com` and `https://github.com/` collapse into one entry.
pub fn canonical_history_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let no_frag = trimmed.split('#').next().unwrap_or(trimmed).trim();
    let (scheme, after_scheme) = if let Some((s, rest)) = no_frag.split_once("://") {
        (s.to_ascii_lowercase(), rest)
    } else {
        return no_frag.trim_end_matches('/').to_ascii_lowercase();
    };
    let auth_end = after_scheme
        .find(&['/', '?'][..])
        .unwrap_or(after_scheme.len());
    let authority = after_scheme[..auth_end].to_ascii_lowercase();
    let authority_norm = if scheme == "https" {
        authority.strip_suffix(":443").unwrap_or(&authority)
    } else if scheme == "http" {
        authority.strip_suffix(":80").unwrap_or(&authority)
    } else {
        authority.as_str()
    };
    let remainder = &after_scheme[auth_end..];
    let (path, query) = match remainder.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (remainder, None),
    };
    let path_norm = if path.is_empty() || path == "/" {
        ""
    } else if path.len() > 1 {
        path.trim_end_matches('/')
    } else {
        path
    };
    match query {
        Some(q) if !q.is_empty() => format!("{}://{}{}?{}", scheme, authority_norm, path_norm, q),
        _ => format!("{}://{}{}", scheme, authority_norm, path_norm),
    }
}

/// Cleans whitespace/control chars, deduplicates consecutive repeated `" · "` title segments,
/// and caps title length safely on UTF-8 char boundaries.
pub fn clean_history_title(raw_title: &str, fallback_url: &str) -> String {
    let mut normalized = String::with_capacity(raw_title.len().min(MAX_HISTORY_TITLE_LEN));
    let mut prev_space = true;
    for ch in raw_title.chars() {
        if ch.is_control() || ch.is_whitespace() {
            if !prev_space {
                normalized.push(' ');
                prev_space = true;
            }
        } else {
            normalized.push(ch);
            prev_space = false;
        }
    }
    let trimmed = normalized.trim();
    let base = if trimmed.is_empty() {
        fallback_url.trim()
    } else {
        trimmed
    };

    // Collapse repeated trailing separators like "GitHub · ... · GitHub · GitHub"
    let mut segments: Vec<&str> = Vec::new();
    for seg in base.split(" · ") {
        let s = seg.trim();
        if s.is_empty() {
            continue;
        }
        if segments.last().map(|p| p.eq_ignore_ascii_case(s)).unwrap_or(false) {
            continue;
        }
        segments.push(s);
    }
    let deduped = if segments.len() >= 2 && segments.len() < base.split(" · ").count() {
        segments.join(" · ")
    } else {
        base.to_string()
    };

    if deduped.chars().count() <= MAX_HISTORY_TITLE_LEN {
        deduped
    } else {
        let mut out: String = deduped.chars().take(MAX_HISTORY_TITLE_LEN - 1).collect();
        out.push('…');
        out
    }
}

fn sanitize_and_dedup_entries(raw: Vec<HistoryEntry>) -> (Vec<HistoryEntry>, bool) {
    let original_len = raw.len();
    let mut changed = false;
    let mut by_key: HashMap<String, HistoryEntry> = HashMap::new();

    for mut entry in raw {
        if !is_recordable_history_url(&entry.url) {
            changed = true;
            continue;
        }
        let clean_url = entry.url.trim().split('#').next().unwrap_or(&entry.url).trim().to_string();
        if clean_url != entry.url {
            entry.url = clean_url;
            changed = true;
        }
        let cleaned_title = clean_history_title(&entry.title, &entry.url);
        if cleaned_title != entry.title {
            entry.title = cleaned_title;
            changed = true;
        }
        if entry.id.trim().is_empty() {
            entry.id = uuid::Uuid::new_v4().to_string();
            changed = true;
        }
        if entry.visit_count == 0 {
            entry.visit_count = 1;
            changed = true;
        }

        let key = canonical_history_url(&entry.url);
        if let Some(existing) = by_key.get_mut(&key) {
            changed = true;
            existing.visit_count = existing.visit_count.saturating_add(entry.visit_count);
            if entry.visited_at_unix >= existing.visited_at_unix {
                existing.visited_at_unix = entry.visited_at_unix;
                existing.url = entry.url;
                if entry.title != existing.url || existing.title.is_empty() {
                    existing.title = entry.title;
                }
            } else if existing.title == existing.url && entry.title != entry.url {
                existing.title = entry.title;
            }
        } else {
            by_key.insert(key, entry);
        }
    }

    let mut cleaned: Vec<HistoryEntry> = by_key.into_values().collect();
    cleaned.sort_by(|a, b| b.visited_at_unix.cmp(&a.visited_at_unix));
    if cleaned.len() > MAX_HISTORY_ENTRIES {
        cleaned.truncate(MAX_HISTORY_ENTRIES);
        changed = true;
    }
    if cleaned.len() != original_len {
        changed = true;
    }
    cleaned.shrink_to_fit();
    (cleaned, changed)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: String,
    pub url: String,
    pub title: String,
    pub visited_at_unix: u64,
    pub visit_count: u32,
}

pub struct HistoryStoreModule {
    storage_file: PathBuf,
    entries: RwLock<Vec<HistoryEntry>>,
    change_epoch: AtomicU64,
}

impl HistoryStoreModule {
    pub fn new(storage_file: PathBuf) -> Self {
        Self {
            storage_file,
            entries: RwLock::new(Vec::new()),
            change_epoch: AtomicU64::new(1),
        }
    }

    pub fn change_epoch(&self) -> u64 {
        self.change_epoch.load(Ordering::Relaxed)
    }

    pub fn record_visit(&self, url: &str, title: &str) {
        if !is_recordable_history_url(url) {
            return;
        }
        let clean_url = url.trim().split('#').next().unwrap_or(url).trim();
        let canonical = canonical_history_url(clean_url);
        if canonical.is_empty() {
            return;
        }
        let clean_title = clean_history_title(title, clean_url);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let mut should_persist = false;
        if let Ok(mut list) = self.entries.write() {
            if let Some(pos) = list
                .iter()
                .position(|e| canonical_history_url(&e.url) == canonical)
            {
                let mut existing = list.remove(pos);
                let within_debounce =
                    now.saturating_sub(existing.visited_at_unix) < VISIT_DEBOUNCE_SECS;
                let title_is_better = !title.trim().is_empty()
                    && clean_title != clean_url
                    && clean_title != existing.title;
                let was_placeholder_title =
                    existing.title.is_empty() || canonical_history_url(&existing.title) == canonical;

                if title_is_better || (was_placeholder_title && clean_title != existing.title) {
                    existing.title = clean_title;
                    should_persist = true;
                }
                if existing.url != clean_url && !clean_url.ends_with('/') {
                    // Prefer keeping clean URL without gratuitous churn
                } else if existing.url != clean_url && clean_url.len() <= existing.url.len() + 1 {
                    existing.url = clean_url.to_string();
                }
                if !within_debounce {
                    existing.visited_at_unix = now;
                    existing.visit_count = existing.visit_count.saturating_add(1);
                    should_persist = true;
                }
                list.insert(0, existing);
            } else {
                list.insert(
                    0,
                    HistoryEntry {
                        id: uuid::Uuid::new_v4().to_string(),
                        url: clean_url.to_string(),
                        title: clean_title,
                        visited_at_unix: now,
                        visit_count: 1,
                    },
                );
                should_persist = true;
            }
            if list.len() > MAX_HISTORY_ENTRIES {
                list.truncate(MAX_HISTORY_ENTRIES);
                should_persist = true;
            }
        }
        if should_persist {
            self.change_epoch.fetch_add(1, Ordering::Relaxed);
            let _ = self.persist();
        }
    }

    pub fn list(&self) -> Vec<HistoryEntry> {
        self.entries.read().map(|l| l.clone()).unwrap_or_default()
    }

    /// Zero-clone read access for high-frequency omnibox lookups.
    pub fn with_entries<R>(&self, f: impl FnOnce(&[HistoryEntry]) -> R) -> R {
        match self.entries.read() {
            Ok(l) => f(&l),
            Err(_) => f(&[]),
        }
    }

    pub fn remove_by_url(&self, url: &str) {
        let _ = self.remove_entry(url);
    }

    pub fn remove_entry(&self, key: &str) -> bool {
        let mut removed = false;
        let key_canon = canonical_history_url(key);
        if let Ok(mut list) = self.entries.write() {
            let before = list.len();
            list.retain(|e| {
                e.id != key && e.url != key && (key_canon.is_empty() || canonical_history_url(&e.url) != key_canon)
            });
            removed = list.len() != before;
            if removed {
                shrink_vec_if_sparse(&mut list);
            }
        }
        if removed {
            self.change_epoch.fetch_add(1, Ordering::Relaxed);
            let _ = self.persist();
        }
        removed
    }

    pub fn clear_all(&self) {
        if let Ok(mut list) = self.entries.write() {
            list.clear();
            list.shrink_to_fit();
        }
        self.change_epoch.fetch_add(1, Ordering::Relaxed);
        let _ = self.persist();
    }

    pub fn remove_by_hosts(&self, hosts: &[String]) -> usize {
        let targets: HashSet<String> = hosts
            .iter()
            .filter_map(|h| normalize_site_host(h))
            .collect();
        if targets.is_empty() {
            return 0;
        }
        let mut removed = 0usize;
        if let Ok(mut list) = self.entries.write() {
            let before = list.len();
            list.retain(|e| !site_host_matches(&e.url, &targets));
            removed = before.saturating_sub(list.len());
            if removed > 0 {
                shrink_vec_if_sparse(&mut list);
            }
        }
        if removed > 0 {
            self.change_epoch.fetch_add(1, Ordering::Relaxed);
            let _ = self.persist();
        }
        removed
    }

    pub fn clear_range(&self, range: &str) -> usize {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let cutoff = match range {
            "hour" => Some(now.saturating_sub(3_600)),
            "24h" => Some(now.saturating_sub(86_400)),
            "today" => Some(now.saturating_sub(now % 86_400)),
            "7d" => Some(now.saturating_sub(7 * 86_400)),
            "all" => None,
            _ => Some(now.saturating_sub(86_400)),
        };

        let mut removed = 0usize;
        if let Ok(mut list) = self.entries.write() {
            let before = list.len();
            match cutoff {
                None => list.clear(),
                Some(cut) => list.retain(|e| e.visited_at_unix < cut),
            }
            removed = before.saturating_sub(list.len());
            if removed > 0 {
                shrink_vec_if_sparse(&mut list);
            }
        }
        if removed > 0 {
            self.change_epoch.fetch_add(1, Ordering::Relaxed);
            let _ = self.persist();
        }
        removed
    }

    pub fn clear_matching(&self, time_filter: &str, query: &str) -> usize {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let mut removed = 0usize;
        if let Ok(mut list) = self.entries.write() {
            let before = list.len();
            list.retain(|e| !matches_history_filter(e, time_filter, query, now));
            removed = before.saturating_sub(list.len());
            if removed > 0 {
                shrink_vec_if_sparse(&mut list);
            }
        }
        if removed > 0 {
            self.change_epoch.fetch_add(1, Ordering::Relaxed);
            let _ = self.persist();
        }
        removed
    }

    pub fn export_json(&self) -> Result<String, String> {
        let list = self.entries.read().map_err(|_| "History lock poisoned")?;
        serde_json::to_string_pretty(&*list).map_err(|e| e.to_string())
    }

    pub fn export_csv(&self) -> String {
        let esc = |s: &str| {
            if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r') {
                format!("\"{}\"", s.replace('"', "\"\""))
            } else {
                s.to_string()
            }
        };
        let mut out = String::from("url,title,visited_at_unix,visit_count\n");
        if let Ok(list) = self.entries.read() {
            for e in list.iter() {
                out.push_str(&format!(
                    "{},{},{},{}\n",
                    esc(&e.url),
                    esc(&e.title),
                    e.visited_at_unix,
                    e.visit_count
                ));
            }
        }
        out
    }

    pub fn import_json(&self, raw: &str) -> Result<usize, String> {
        let incoming: Vec<HistoryEntry> =
            serde_json::from_str(raw).map_err(|e| format!("Invalid history JSON: {}", e))?;
        let mut added = 0usize;
        if let Ok(mut list) = self.entries.write() {
            let before = list.len();
            let mut combined = list.clone();
            combined.extend(incoming);
            let (cleaned, _) = sanitize_and_dedup_entries(combined);
            added = cleaned.len().saturating_sub(before);
            *list = cleaned;
        }
        self.change_epoch.fetch_add(1, Ordering::Relaxed);
        let _ = self.persist();
        Ok(added)
    }

    fn persist(&self) -> Result<(), String> {
        let list = self.entries.read().map_err(|_| "History lock poisoned")?;
        atomic_write_json_file(&self.storage_file, &*list)
    }
}

pub fn matches_history_filter(
    entry: &HistoryEntry,
    time_filter: &str,
    query: &str,
    now_unix: u64,
) -> bool {
    let time_ok = match time_filter {
        "today" => entry.visited_at_unix >= now_unix.saturating_sub(now_unix % 86_400),
        "24h" => entry.visited_at_unix >= now_unix.saturating_sub(86_400),
        "7d" => entry.visited_at_unix >= now_unix.saturating_sub(7 * 86_400),
        "frequent" => entry.visit_count >= 2,
        _ => true,
    };
    if !time_ok {
        return false;
    }
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return true;
    }
    entry.title.to_ascii_lowercase().contains(&q) || entry.url.to_ascii_lowercase().contains(&q)
}

impl BrowserModule for HistoryStoreModule {
    fn descriptor(&self) -> ModuleDescriptor {
        ModuleDescriptor {
            id: "browser.history_store",
            name: "Browsing History Store",
            version: APP_VERSION,
            dependencies: &["core.command_bus"],
            phase: ModulePhase::Initialized,
        }
    }

    fn on_init(&self, _registry: &ModuleRegistry) -> Result<(), String> {
        let mut dirty = false;
        if self.storage_file.exists() {
            if let Ok(raw) = fs::read_to_string(&self.storage_file) {
                if let Ok(parsed) = serde_json::from_str::<Vec<HistoryEntry>>(&raw) {
                    let (cleaned, changed) = sanitize_and_dedup_entries(parsed);
                    dirty = changed;
                    if let Ok(mut list) = self.entries.write() {
                        *list = cleaned;
                    }
                }
            }
        }
        if dirty {
            let _ = self.persist();
        }
        Ok(())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
