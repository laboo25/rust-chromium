use serde::{Deserialize, Serialize};
use std::any::Any;
use std::fs;
use std::path::PathBuf;
use std::sync::RwLock;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::registry::{BrowserModule, ModuleDescriptor, ModulePhase, ModuleRegistry, APP_VERSION};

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
}

impl HistoryStoreModule {
    pub fn new(storage_file: PathBuf) -> Self {
        Self {
            storage_file,
            entries: RwLock::new(Vec::new()),
        }
    }

    pub fn record_visit(&self, url: &str, title: &str) {
        let trimmed_url = url.trim();
        if trimmed_url.is_empty()
            || trimmed_url.starts_with("kestrel://")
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
        let _ = self.persist();
    }

    pub fn list(&self) -> Vec<HistoryEntry> {
        self.entries.read().map(|l| l.clone()).unwrap_or_default()
    }

    pub fn remove_by_url(&self, url: &str) {
        if let Ok(mut list) = self.entries.write() {
            list.retain(|e| e.url != url);
        }
        let _ = self.persist();
    }

    pub fn clear_all(&self) {
        if let Ok(mut list) = self.entries.write() {
            list.clear();
        }
        let _ = self.persist();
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
