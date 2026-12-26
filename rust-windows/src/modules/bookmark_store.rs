use serde::{Deserialize, Serialize};
use std::any::Any;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLock;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::registry::{
    atomic_write_json_file, normalize_site_host, site_host_matches, BrowserModule,
    ModuleDescriptor, ModulePhase, ModuleRegistry, APP_VERSION,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BookmarkEntry {
    pub url: String,
    pub title: String,
    pub created_at_unix: u64,
}

pub struct BookmarkStoreModule {
    storage_file: PathBuf,
    bookmarks: RwLock<Vec<BookmarkEntry>>,
    change_epoch: AtomicU64,
}

impl BookmarkStoreModule {
    pub fn new(storage_file: PathBuf) -> Self {
        Self {
            storage_file,
            bookmarks: RwLock::new(Vec::new()),
            change_epoch: AtomicU64::new(1),
        }
    }

    pub fn change_epoch(&self) -> u64 {
        self.change_epoch.load(Ordering::Relaxed)
    }

    pub fn toggle_bookmark(&self, url: &str, title: &str) -> bool {
        let mut added = false;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        if let Ok(mut list) = self.bookmarks.write() {
            if let Some(idx) = list.iter().position(|b| b.url == url) {
                list.remove(idx);
            } else {
                list.push(BookmarkEntry {
                    url: url.to_string(),
                    title: title.to_string(),
                    created_at_unix: now,
                });
                added = true;
            }
        }
        self.change_epoch.fetch_add(1, Ordering::Relaxed);
        let _ = self.persist();
        added
    }

    pub fn remove_bookmark_by_url(&self, url: &str) {
        let mut changed = false;
        if let Ok(mut list) = self.bookmarks.write() {
            let before = list.len();
            list.retain(|b| b.url != url);
            changed = list.len() != before;
        }
        if changed {
            self.change_epoch.fetch_add(1, Ordering::Relaxed);
            let _ = self.persist();
        }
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
        if let Ok(mut list) = self.bookmarks.write() {
            let before = list.len();
            list.retain(|b| !site_host_matches(&b.url, &targets));
            removed = before.saturating_sub(list.len());
        }
        if removed > 0 {
            self.change_epoch.fetch_add(1, Ordering::Relaxed);
            let _ = self.persist();
        }
        removed
    }

    pub fn is_bookmarked(&self, url: &str) -> bool {
        self.bookmarks
            .read()
            .map(|l| l.iter().any(|b| b.url == url))
            .unwrap_or(false)
    }

    pub fn list(&self) -> Vec<BookmarkEntry> {
        self.bookmarks.read().map(|l| l.clone()).unwrap_or_default()
    }

    /// Zero-clone read access for high-frequency omnibox lookups.
    pub fn with_entries<R>(&self, f: impl FnOnce(&[BookmarkEntry]) -> R) -> R {
        match self.bookmarks.read() {
            Ok(l) => f(&l),
            Err(_) => f(&[]),
        }
    }

    fn persist(&self) -> Result<(), String> {
        let list = self.bookmarks.read().map_err(|_| "Bookmark lock poisoned")?;
        atomic_write_json_file(&self.storage_file, &*list)
    }
}

impl BrowserModule for BookmarkStoreModule {
    fn descriptor(&self) -> ModuleDescriptor {
        ModuleDescriptor {
            id: "browser.bookmark_store",
            name: "Bookmark & Profile Store",
            version: APP_VERSION,
            dependencies: &["core.command_bus"],
            phase: ModulePhase::Initialized,
        }
    }

    fn on_init(&self, _registry: &ModuleRegistry) -> Result<(), String> {
        if self.storage_file.exists() {
            if let Ok(raw) = fs::read_to_string(&self.storage_file) {
                if let Ok(entries) = serde_json::from_str::<Vec<BookmarkEntry>>(&raw) {
                    if let Ok(mut list) = self.bookmarks.write() {
                        *list = entries;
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
