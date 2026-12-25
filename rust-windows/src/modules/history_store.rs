use serde::{Deserialize, Serialize};
use std::any::Any;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLock;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::registry::{
    atomic_write_json_file, is_internal_url, normalize_site_host, site_host_matches, BrowserModule,
    ModuleDescriptor, ModulePhase, ModuleRegistry, APP_VERSION,
};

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
        let trimmed_url = url.trim();
        if trimmed_url.is_empty()
            || is_internal_url(trimmed_url)
            || trimmed_url.starts_with("about:")
        {
            return;
        }
        let clean_title = if title.trim().is_empty() {
            trimmed_url.to_string()
        } else {
            title.trim().to_string()
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        if let Ok(mut list) = self.entries.write() {
            if let Some(pos) = list.iter().position(|e| e.url == trimmed_url) {
                let mut existing = list.remove(pos);
                if clean_title != trimmed_url || existing.title.is_empty() {
                    existing.title = clean_title;
                }
                existing.visited_at_unix = now;
                existing.visit_count = existing.visit_count.saturating_add(1);
                list.insert(0, existing);
            } else {
                list.insert(
                    0,
                    HistoryEntry {
                        id: uuid::Uuid::new_v4().to_string(),
                        url: trimmed_url.to_string(),
                        title: clean_title,
                        visited_at_unix: now,
                        visit_count: 1,
                    },
                );
            }
            if list.len() > 250 {
                list.truncate(250);
            }
        }
        self.change_epoch.fetch_add(1, Ordering::Relaxed);
        let _ = self.persist();
    }

    pub fn list(&self) -> Vec<HistoryEntry> {
        self.entries.read().map(|l| l.clone()).unwrap_or_default()
    }

    pub fn remove_by_url(&self, url: &str) {
        let _ = self.remove_entry(url);
    }

    pub fn remove_entry(&self, key: &str) -> bool {
        let mut removed = false;
        if let Ok(mut list) = self.entries.write() {
            let before = list.len();
            list.retain(|e| e.id != key && e.url != key);
            removed = list.len() != before;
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
        }
        self.change_epoch.fetch_add(1, Ordering::Relaxed);
        let _ = self.persist();
    }

    pub fn remove_by_hosts(&self, hosts: &[String]) -> usize {
        let targets: std::collections::HashSet<String> = hosts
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
        }
        if removed > 0 {
            self.change_epoch.fetch_add(1, Ordering::Relaxed);
            let _ = self.persist();
        }
        removed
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
        if self.storage_file.exists() {
            if let Ok(raw) = fs::read_to_string(&self.storage_file) {
                if let Ok(parsed) = serde_json::from_str::<Vec<HistoryEntry>>(&raw) {
                    if let Ok(mut list) = self.entries.write() {
                        *list = parsed;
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
