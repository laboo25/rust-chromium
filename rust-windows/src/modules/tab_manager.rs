use serde::{Deserialize, Serialize};
use std::any::Any;
use std::sync::RwLock;
use uuid::Uuid;

use crate::registry::{BrowserModule, ModuleDescriptor, ModulePhase, ModuleRegistry, APP_VERSION};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserTab {
    pub id: String,
    pub title: String,
    pub url: String,
    pub is_loading: bool,
    pub is_pinned: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub blocked_requests: u32,
    pub history: Vec<String>,
    pub history_index: usize,
}

pub struct TabManagerModule {
    tabs: RwLock<Vec<BrowserTab>>,
    active_tab_id: RwLock<Option<String>>,
}

impl TabManagerModule {
    pub fn new() -> Self {
        let initial_id = Uuid::new_v4().to_string();
        let initial_tab = BrowserTab {
            id: initial_id.clone(),
            title: "Kestrel Start".to_string(),
            url: "kestrel://start".to_string(),
            is_loading: false,
            is_pinned: false,
            can_go_back: false,
            can_go_forward: false,
            blocked_requests: 0,
            history: vec!["kestrel://start".to_string()],
            history_index: 0,
        };
        Self {
            tabs: RwLock::new(vec![initial_tab]),
            active_tab_id: RwLock::new(Some(initial_id)),
        }
    }

    pub fn open_tab(&self, url: &str, title: Option<&str>) -> BrowserTab {
        let id = Uuid::new_v4().to_string();
        let normalized = normalize_omnibox_input(url);
        let tab = BrowserTab {
            id: id.clone(),
            title: title.unwrap_or(&normalized).to_string(),
            url: normalized.clone(),
            is_loading: true,
            is_pinned: false,
            can_go_back: false,
            can_go_forward: false,
            blocked_requests: 0,
            history: vec![normalized],
            history_index: 0,
        };
        if let Ok(mut list) = self.tabs.write() {
            list.push(tab.clone());
        }
        if let Ok(mut active) = self.active_tab_id.write() {
            *active = Some(id);
        }
        tab
    }

    pub fn close_tab(&self, tab_id: &str) {
        if let Ok(mut list) = self.tabs.write() {
            if list.len() <= 1 {
                if let Some(only) = list.first_mut() {
                    if only.id == tab_id && !only.is_pinned {
                        only.title = "Kestrel Start".to_string();
                        only.url = "kestrel://start".to_string();
                        only.is_loading = false;
                        only.can_go_back = false;
                        only.can_go_forward = false;
                        only.history = vec!["kestrel://start".to_string()];
                        only.history_index = 0;
                    }
                }
                return;
            }
            if let Some(pos) = list.iter().position(|t| t.id == tab_id) {
                if list[pos].is_pinned {
                    return;
                }
                list.remove(pos);
                let next_id = list
                    .get(pos.min(list.len().saturating_sub(1)))
                    .map(|t| t.id.clone());
                if let Ok(mut active) = self.active_tab_id.write() {
                    if active.as_deref() == Some(tab_id) {
                        *active = next_id;
                    }
                }
            }
        }
    }

    pub fn close_active_tab(&self) {
        if let Ok(active) = self.active_tab_id.read() {
            if let Some(id) = active.clone() {
                drop(active);
                self.close_tab(&id);
            }
        }
    }

    pub fn toggle_pin_active(&self) -> Option<bool> {
        let active_id = self.active_tab_id.read().ok()?.clone()?;
        let mut list = self.tabs.write().ok()?;
        let tab = list.iter_mut().find(|t| t.id == active_id)?;
        tab.is_pinned = !tab.is_pinned;
        Some(tab.is_pinned)
    }

    pub fn navigate_active(&self, raw_input: &str) -> Option<BrowserTab> {
        let target = normalize_omnibox_input(raw_input);
        let active_id = self.active_tab_id.read().ok()?.clone()?;
        let mut list = self.tabs.write().ok()?;
        let tab = list.iter_mut().find(|t| t.id == active_id)?;
        tab.history.truncate(tab.history_index + 1);
        tab.history.push(target.clone());
        tab.history_index = tab.history.len() - 1;
        tab.url = target.clone();
        tab.title = target;
        tab.is_loading = true;
        tab.can_go_back = tab.history_index > 0;
        tab.can_go_forward = false;
        Some(tab.clone())
    }

    pub fn list_tabs(&self) -> Vec<BrowserTab> {
        self.tabs.read().map(|t| t.clone()).unwrap_or_default()
    }

    pub fn active_tab(&self) -> Option<BrowserTab> {
        let active_id = self.active_tab_id.read().ok()?.clone()?;
        let list = self.tabs.read().ok()?;
        list.iter().find(|t| t.id == active_id).cloned()
    }

    pub fn set_active(&self, tab_id: &str) {
        if let Ok(mut active) = self.active_tab_id.write() {
            *active = Some(tab_id.to_string());
        }
    }

    pub fn go_back(&self) -> Option<BrowserTab> {
        let active_id = self.active_tab_id.read().ok()?.clone()?;
        let mut list = self.tabs.write().ok()?;
        let tab = list.iter_mut().find(|t| t.id == active_id)?;
        if tab.history_index == 0 {
            return Some(tab.clone());
        }
        tab.history_index -= 1;
        let url = tab.history[tab.history_index].clone();
        tab.url = url.clone();
        tab.title = url;
        tab.can_go_back = tab.history_index > 0;
        tab.can_go_forward = tab.history_index + 1 < tab.history.len();
        Some(tab.clone())
    }

    pub fn go_forward(&self) -> Option<BrowserTab> {
        let active_id = self.active_tab_id.read().ok()?.clone()?;
        let mut list = self.tabs.write().ok()?;
        let tab = list.iter_mut().find(|t| t.id == active_id)?;
        if tab.history_index + 1 >= tab.history.len() {
            return Some(tab.clone());
        }
        tab.history_index += 1;
        let url = tab.history[tab.history_index].clone();
        tab.url = url.clone();
        tab.title = url;
        tab.can_go_back = tab.history_index > 0;
        tab.can_go_forward = tab.history_index + 1 < tab.history.len();
        Some(tab.clone())
    }
}

pub fn normalize_omnibox_input(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return "kestrel://start".to_string();
    }
    if trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("kestrel://")
        || trimmed.starts_with("chrome://")
    {
        return trimmed.to_string();
    }
    if trimmed.contains('.') && !trimmed.contains(' ') {
        return format!("https://{}", trimmed);
    }
    format!("https://duckduckgo.com/?q={}", trimmed.replace(' ', "+"))
}

impl BrowserModule for TabManagerModule {
    fn descriptor(&self) -> ModuleDescriptor {
        ModuleDescriptor {
            id: "browser.tab_manager",
            name: "Tab & Navigation Manager",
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
