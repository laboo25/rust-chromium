use serde::{Deserialize, Serialize};
use std::any::Any;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLock;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

use crate::registry::{
    atomic_write_json_file, is_internal_url, BrowserModule, ModuleDescriptor, ModulePhase,
    ModuleRegistry, APP_VERSION,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReadingListEntry {
    pub id: String,
    pub url: String,
    pub title: String,
    #[serde(default)]
    pub read: bool,
    #[serde(default)]
    pub added_at_unix: u64,
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn clean_title(raw_title: &str, url: &str) -> String {
    let trimmed = raw_title.trim();
    if !trimmed.is_empty() {
        return trimmed.chars().take(140).collect();
    }
    let stripped = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    let host = stripped.split('/').next().unwrap_or(stripped);
    let clean = host.strip_prefix("www.").unwrap_or(host);
    if clean.is_empty() {
        url.to_string()
    } else {
        clean.to_string()
    }
}

pub fn reading_list_domain(url: &str) -> String {
    let stripped = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    let host = stripped
        .split('/')
        .next()
        .unwrap_or(stripped)
        .split(':')
        .next()
        .unwrap_or(stripped);
    host.strip_prefix("www.").unwrap_or(host).to_string()
}

pub struct ReadingListStoreModule {
    storage_file: PathBuf,
    items: RwLock<Vec<ReadingListEntry>>,
    change_epoch: AtomicU64,
}

impl ReadingListStoreModule {
    pub fn new(storage_file: PathBuf) -> Self {
        Self {
            storage_file,
            items: RwLock::new(Vec::new()),
            change_epoch: AtomicU64::new(1),
        }
    }

    pub fn change_epoch(&self) -> u64 {
        self.change_epoch.load(Ordering::Relaxed)
    }

    pub fn list(&self) -> Vec<ReadingListEntry> {
        self.items
            .read()
            .map(|list| list.clone())
            .unwrap_or_default()
    }

    pub fn unread_count(&self) -> usize {
        self.items
            .read()
            .map(|list| list.iter().filter(|e| !e.read).count())
            .unwrap_or(0)
    }

    pub fn contains_url(&self, url: &str) -> bool {
        let needle = url.trim();
        if needle.is_empty() {
            return false;
        }
        self.items
            .read()
            .map(|list| list.iter().any(|e| e.url.eq_ignore_ascii_case(needle)))
            .unwrap_or(false)
    }

    pub fn add_or_update(&self, url: &str, title: &str) -> Option<ReadingListEntry> {
        let trimmed_url = url.trim();
        if trimmed_url.is_empty() || is_internal_url(trimmed_url) {
            return None;
        }
        if !trimmed_url.starts_with("http://") && !trimmed_url.starts_with("https://") {
            return None;
        }
        let safe_title = clean_title(title, trimmed_url);
        let (entry, snapshot) = {
            let Ok(mut list) = self.items.write() else {
                return None;
            };
            let result = if let Some(existing) = list
                .iter_mut()
                .find(|e| e.url.eq_ignore_ascii_case(trimmed_url))
            {
                existing.title = safe_title;
                existing.read = false;
                existing.added_at_unix = unix_now_secs();
                existing.clone()
            } else {
                let item = ReadingListEntry {
                    id: Uuid::new_v4().to_string(),
                    url: trimmed_url.to_string(),
                    title: safe_title,
                    read: false,
                    added_at_unix: unix_now_secs(),
                };
                list.insert(0, item.clone());
                if list.len() > 250 {
                    list.truncate(250);
                }
                item
            };
            list.sort_by(|a, b| a.read.cmp(&b.read).then_with(|| b.added_at_unix.cmp(&a.added_at_unix)));
            (result, list.clone())
        };
        self.change_epoch.fetch_add(1, Ordering::Relaxed);
        let _ = atomic_write_json_file(&self.storage_file, &snapshot);
        Some(entry)
    }

    pub fn toggle_read(&self, id_or_url: &str) -> Option<bool> {
        let key = id_or_url.trim();
        if key.is_empty() {
            return None;
        }
        let (next_state, snapshot) = {
            let Ok(mut list) = self.items.write() else {
                return None;
            };
            let item = list
                .iter_mut()
                .find(|e| e.id == key || e.url.eq_ignore_ascii_case(key))?;
            item.read = !item.read;
            let state = item.read;
            list.sort_by(|a, b| a.read.cmp(&b.read).then_with(|| b.added_at_unix.cmp(&a.added_at_unix)));
            (state, list.clone())
        };
        self.change_epoch.fetch_add(1, Ordering::Relaxed);
        let _ = atomic_write_json_file(&self.storage_file, &snapshot);
        Some(next_state)
    }

    pub fn remove(&self, id_or_url: &str) -> bool {
        let key = id_or_url.trim();
        if key.is_empty() {
            return false;
        }
        let snapshot = {
            let Ok(mut list) = self.items.write() else {
                return false;
            };
            let before = list.len();
            list.retain(|e| e.id != key && !e.url.eq_ignore_ascii_case(key));
            if list.len() == before {
                return false;
            }
            list.clone()
        };
        self.change_epoch.fetch_add(1, Ordering::Relaxed);
        let _ = atomic_write_json_file(&self.storage_file, &snapshot);
        true
    }

    pub fn clear_read(&self) -> usize {
        let (removed, snapshot) = {
            let Ok(mut list) = self.items.write() else {
                return 0;
            };
            let before = list.len();
            list.retain(|e| !e.read);
            let diff = before.saturating_sub(list.len());
            if diff == 0 {
                return 0;
            }
            (diff, list.clone())
        };
        self.change_epoch.fetch_add(1, Ordering::Relaxed);
        let _ = atomic_write_json_file(&self.storage_file, &snapshot);
        removed
    }
}

impl BrowserModule for ReadingListStoreModule {
    fn descriptor(&self) -> ModuleDescriptor {
        ModuleDescriptor {
            id: "storage.reading_list",
            name: "Reading List Store",
            version: APP_VERSION,
            dependencies: &["core.command_bus"],
            phase: ModulePhase::Initialized,
        }
    }

    fn on_init(&self, _registry: &ModuleRegistry) -> Result<(), String> {
        if self.storage_file.exists() {
            if let Ok(raw) = fs::read_to_string(&self.storage_file) {
                if let Ok(mut parsed) = serde_json::from_str::<Vec<ReadingListEntry>>(&raw) {
                    parsed.sort_by(|a, b| {
                        a.read
                            .cmp(&b.read)
                            .then_with(|| b.added_at_unix.cmp(&a.added_at_unix))
                    });
                    if let Ok(mut items) = self.items.write() {
                        *items = parsed;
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
