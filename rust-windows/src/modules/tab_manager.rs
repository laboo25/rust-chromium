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
    #[allow(dead_code)]
    pub is_loading: bool,
    pub is_pinned: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    #[allow(dead_code)]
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
            title: "New Tab".to_string(),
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
        let derived_title = title
            .map(|t| t.to_string())
            .unwrap_or_else(|| derive_tab_title(&normalized));
        let tab = BrowserTab {
            id: id.clone(),
            title: derived_title,
            url: normalized.clone(),
            is_loading: !normalized.starts_with("kestrel://"),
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

    pub fn duplicate_active_tab(&self) -> Option<BrowserTab> {
        let current = self.active_tab()?;
        Some(self.open_tab(&current.url, Some(&current.title)))
    }

    pub fn close_tab(&self, tab_id: &str) -> bool {
        if let Ok(mut list) = self.tabs.write() {
            if list.len() <= 1 {
                if let Some(only) = list.first_mut() {
                    if only.id == tab_id && !only.is_pinned {
                        only.title = "New Tab".to_string();
                        only.url = "kestrel://start".to_string();
                        only.is_loading = false;
                        only.can_go_back = false;
                        only.can_go_forward = false;
                        only.history = vec!["kestrel://start".to_string()];
                        only.history_index = 0;
                        return true;
                    }
                }
                return false;
            }
            if let Some(pos) = list.iter().position(|t| t.id == tab_id) {
                if list[pos].is_pinned {
                    return false;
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
                return true;
            }
        }
        false
    }

    pub fn close_active_tab(&self) -> Option<String> {
        let id = self.active_tab_id.read().ok()?.clone()?;
        if self.close_tab(&id) {
            Some(id)
        } else {
            None
        }
    }

    pub fn close_other_tabs(&self) -> Vec<String> {
        let mut closed_ids = Vec::new();
        let active_id = match self.active_tab_id.read().ok().and_then(|a| a.clone()) {
            Some(id) => id,
            None => return closed_ids,
        };
        if let Ok(mut list) = self.tabs.write() {
            list.retain(|t| {
                if t.id == active_id || t.is_pinned {
                    true
                } else {
                    closed_ids.push(t.id.clone());
                    false
                }
            });
        }
        closed_ids
    }

    pub fn toggle_pin_tab(&self, tab_id: &str) -> Option<bool> {
        let mut list = self.tabs.write().ok()?;
        let pos = list.iter().position(|t| t.id == tab_id)?;
        list[pos].is_pinned = !list[pos].is_pinned;
        let pinned_now = list[pos].is_pinned;
        list.sort_by_key(|t| !t.is_pinned);
        Some(pinned_now)
    }

    pub fn toggle_pin_active(&self) -> Option<bool> {
        let active_id = self.active_tab_id.read().ok()?.clone()?;
        self.toggle_pin_tab(&active_id)
    }

    pub fn cycle_next_tab(&self) -> Option<BrowserTab> {
        let active_id = self.active_tab_id.read().ok()?.clone()?;
        let list = self.tabs.read().ok()?;
        if list.len() <= 1 {
            return list.first().cloned();
        }
        let idx = list.iter().position(|t| t.id == active_id).unwrap_or(0);
        let next = &list[(idx + 1) % list.len()];
        let next_id = next.id.clone();
        let next_clone = next.clone();
        drop(list);
        if let Ok(mut active) = self.active_tab_id.write() {
            *active = Some(next_id);
        }
        Some(next_clone)
    }

    pub fn navigate_active(&self, raw_input: &str) -> Option<BrowserTab> {
        let target = normalize_omnibox_input(raw_input);
        let active_id = self.active_tab_id.read().ok()?.clone()?;
        let mut list = self.tabs.write().ok()?;
        let tab = list.iter_mut().find(|t| t.id == active_id)?;
        if tab.url != target {
            tab.history.truncate(tab.history_index + 1);
            tab.history.push(target.clone());
            tab.history_index = tab.history.len() - 1;
        }
        tab.url = target.clone();
        tab.title = derive_tab_title(&target);
        tab.is_loading = !target.starts_with("kestrel://");
        tab.can_go_back = tab.history_index > 0;
        tab.can_go_forward = tab.history_index + 1 < tab.history.len();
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
        if let Ok(list) = self.tabs.read() {
            if !list.iter().any(|t| t.id == tab_id) {
                return;
            }
        }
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
        tab.title = derive_tab_title(&url);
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
        tab.title = derive_tab_title(&url);
        tab.can_go_back = tab.history_index > 0;
        tab.can_go_forward = tab.history_index + 1 < tab.history.len();
        Some(tab.clone())
    }

    pub fn sync_nav_caps(&self, tab_id: &str, cef_back: bool, cef_fwd: bool) {
        if let Ok(mut list) = self.tabs.write() {
            if let Some(tab) = list.iter_mut().find(|t| t.id == tab_id) {
                tab.can_go_back = cef_back || tab.history_index > 0;
                tab.can_go_forward = cef_fwd || (tab.history_index + 1 < tab.history.len());
            }
        }
    }

    pub fn update_tab_metadata(
        &self,
        tab_id: &str,
        title: Option<String>,
        url: Option<String>,
        cef_can_go_back: bool,
        cef_can_go_forward: bool,
    ) -> bool {
        let Ok(mut list) = self.tabs.write() else {
            return false;
        };
        let Some(tab) = list.iter_mut().find(|t| t.id == tab_id) else {
            return false;
        };
        if tab.url == "kestrel://start" {
            return false;
        }
        let mut changed = false;
        if let Some(new_title) = title {
            let trimmed = new_title.trim();
            if !trimmed.is_empty() && tab.title != trimmed {
                tab.title = trimmed.to_string();
                changed = true;
            }
        }
        if let Some(new_url) = url {
            let trimmed = new_url.trim();
            if !trimmed.is_empty() && !trimmed.starts_with("about:") && tab.url != trimmed {
                tab.url = trimmed.to_string();
                if let Some(last) = tab.history.get_mut(tab.history_index) {
                    *last = trimmed.to_string();
                }
                changed = true;
            }
        }
        let next_back = cef_can_go_back || tab.history_index > 0;
        let next_fwd = cef_can_go_forward || (tab.history_index + 1 < tab.history.len());
        if tab.can_go_back != next_back {
            tab.can_go_back = next_back;
            changed = true;
        }
        if tab.can_go_forward != next_fwd {
            tab.can_go_forward = next_fwd;
            changed = true;
        }
        changed
    }
}

pub fn normalize_omnibox_input(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("kestrel://start") {
        return "kestrel://start".to_string();
    }
    if trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("kestrel://")
        || trimmed.starts_with("chrome://")
    {
        return trimmed.to_string();
    }
    if trimmed.starts_with("localhost:") || trimmed == "localhost" {
        return format!("http://{}", trimmed);
    }
    if trimmed.contains('.') && !trimmed.contains(' ') {
        return format!("https://{}", trimmed);
    }
    format!("https://duckduckgo.com/?q={}", trimmed.replace(' ', "+"))
}

pub fn derive_tab_title(url: &str) -> String {
    if url == "kestrel://start" {
        return "New Tab".to_string();
    }
    if let Some(stripped) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    {
        let host = stripped.split('/').next().unwrap_or(stripped);
        let clean_host = host.strip_prefix("www.").unwrap_or(host);
        if clean_host.is_empty() {
            return url.to_string();
        }
        return clean_host.to_string();
    }
    url.to_string()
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
