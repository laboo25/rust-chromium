use serde::{Deserialize, Serialize};
use std::any::Any;
use std::fs;
use std::path::PathBuf;
use std::sync::RwLock;

use crate::registry::{BrowserModule, ModuleDescriptor, ModulePhase, ModuleRegistry, APP_VERSION};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BookmarkEntry {
    pub url: String,
    pub title: String,
    pub created_at_unix: u64,
}

pub struct BookmarkStoreModule {
    storage_file: PathBuf,
    bookmarks: RwLock<Vec<BookmarkEntry>>,
}

impl BookmarkStoreModule {
    pub fn new(storage_file: PathBuf) -> Self {
        Self {
            storage_file,
            bookmarks: RwLock::new(Vec::new()),
        }
    }

    pub fn toggle_bookmark(&self, url: &str, title: &str) -> bool {
        let mut added = false;
        if let Ok(mut list) = self.bookmarks.write() {
            if let Some(idx) = list.iter().position(|b| b.url == url) {
                list.remove(idx);
            } else {
                list.push(BookmarkEntry {
                    url: url.to_string(),
                    title: title.to_string(),
                    created_at_unix: 0,
                });
                added = true;
            }
        }
        let _ = self.persist();
        added
    }

    pub fn remove_bookmark_by_url(&self, url: &str) {
        if let Ok(mut list) = self.bookmarks.write() {
            list.retain(|b| b.url != url);
        }
        let _ = self.persist();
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

    fn persist(&self) -> Result<(), String> {
        if let Some(parent) = self.storage_file.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let list = self.list();
        let json = serde_json::to_string_pretty(&list).map_err(|e| e.to_string())?;
        fs::write(&self.storage_file, json).map_err(|e| e.to_string())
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
