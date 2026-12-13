use serde::{Deserialize, Serialize};
use std::any::Any;
use std::sync::RwLock;
use uuid::Uuid;

use crate::modules::bookmark_store::BookmarkEntry;
use crate::registry::{BrowserModule, ModuleDescriptor, ModulePhase, ModuleRegistry, APP_VERSION};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserTab {
    pub id: String,
    pub title: String,
    pub url: String,
    pub favicon_url: Option<String>,
    pub is_loading: bool,
    pub is_pinned: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    #[allow(dead_code)]
    pub blocked_requests: u32,
    pub history: Vec<String>,
    pub history_index: usize,
}

#[derive(Debug, Clone)]
pub struct OmniboxSuggestion {
    pub title: String,
    pub url: String,
    pub kind: &'static str,
}

pub struct TabManagerModule {
    tabs: RwLock<Vec<BrowserTab>>,
    active_tab_id: RwLock<Option<String>>,
    closed_tabs: RwLock<Vec<(String, String)>>,
    default_search_engine: RwLock<String>,
}

impl TabManagerModule {
    pub fn new() -> Self {
        let initial_id = Uuid::new_v4().to_string();
        let initial_tab = BrowserTab {
            id: initial_id.clone(),
            title: "New Tab".to_string(),
            url: "kestrel://start".to_string(),
            favicon_url: None,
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
            closed_tabs: RwLock::new(Vec::new()),
            default_search_engine: RwLock::new("duckduckgo".to_string()),
        }
    }

    pub fn set_default_search_engine(&self, engine: &str) {
        if let Ok(mut e) = self.default_search_engine.write() {
            *e = engine.to_string();
        }
    }

    pub fn get_default_search_engine(&self) -> String {
        self.default_search_engine
            .read()
            .map(|e| e.clone())
            .unwrap_or_else(|_| "duckduckgo".to_string())
    }

    pub fn open_tab(&self, url: &str, title: Option<&str>) -> BrowserTab {
        let id = Uuid::new_v4().to_string();
        let engine = self.get_default_search_engine();
        let normalized = normalize_omnibox_input_with_engine(url, &engine);
        let derived_title = title
            .map(|t| t.to_string())
            .unwrap_or_else(|| derive_tab_title(&normalized));
        let tab = BrowserTab {
            id: id.clone(),
            title: derived_title,
            url: normalized.clone(),
            favicon_url: None,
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

    pub fn open_tab_after(&self, anchor_id: &str, url: &str, title: Option<&str>) -> BrowserTab {
        let id = Uuid::new_v4().to_string();
        let engine = self.get_default_search_engine();
        let normalized = normalize_omnibox_input_with_engine(url, &engine);
        let derived_title = title
            .map(|t| t.to_string())
            .unwrap_or_else(|| derive_tab_title(&normalized));
        let tab = BrowserTab {
            id: id.clone(),
            title: derived_title,
            url: normalized.clone(),
            favicon_url: None,
            is_loading: !normalized.starts_with("kestrel://"),
            is_pinned: false,
            can_go_back: false,
            can_go_forward: false,
            blocked_requests: 0,
            history: vec![normalized],
            history_index: 0,
        };
        if let Ok(mut list) = self.tabs.write() {
            let first_unpinned = list.iter().position(|t| !t.is_pinned).unwrap_or(list.len());
            let insert_idx = list
                .iter()
                .position(|t| t.id == anchor_id)
                .map(|pos| (pos + 1).max(first_unpinned))
                .unwrap_or(list.len())
                .min(list.len());
            list.insert(insert_idx, tab.clone());
        }
        if let Ok(mut active) = self.active_tab_id.write() {
            *active = Some(id);
        }
        tab
    }

    pub fn get_tab(&self, tab_id: &str) -> Option<BrowserTab> {
        let list = self.tabs.read().ok()?;
        list.iter().find(|t| t.id == tab_id).cloned()
    }

    pub fn duplicate_tab(&self, tab_id: &str) -> Option<BrowserTab> {
        let target = self.get_tab(tab_id)?;
        Some(self.open_tab_after(tab_id, &target.url, Some(&target.title)))
    }

    pub fn duplicate_active_tab(&self) -> Option<BrowserTab> {
        let current = self.active_tab()?;
        Some(self.open_tab_after(&current.id, &current.url, Some(&current.title)))
    }

    fn push_closed_history(&self, url: &str, title: &str) {
        if url.is_empty() || url == "kestrel://start" {
            return;
        }
        if let Ok(mut closed) = self.closed_tabs.write() {
            closed.push((url.to_string(), title.to_string()));
            if closed.len() > 15 {
                let overflow = closed.len() - 15;
                closed.drain(0..overflow);
            }
        }
    }

    pub fn has_closed_tabs(&self) -> bool {
        self.closed_tabs
            .read()
            .map(|c| !c.is_empty())
            .unwrap_or(false)
    }

    pub fn reopen_last_closed_tab(&self) -> Option<BrowserTab> {
        let (url, title) = {
            let mut closed = self.closed_tabs.write().ok()?;
            closed.pop()?
        };
        Some(self.open_tab(&url, Some(&title)))
    }

    pub fn close_tab(&self, tab_id: &str) -> bool {
        let mut closed_record: Option<(String, String)> = None;
        let mut closed_ok = false;
        if let Ok(mut list) = self.tabs.write() {
            if list.len() <= 1 {
                if let Some(only) = list.first_mut() {
                    if only.id == tab_id {
                        closed_record = Some((only.url.clone(), only.title.clone()));
                        let fresh_id = Uuid::new_v4().to_string();
                        only.id = fresh_id.clone();
                        only.title = "New Tab".to_string();
                        only.url = "kestrel://start".to_string();
                        only.favicon_url = None;
                        only.is_loading = false;
                        only.is_pinned = false;
                        only.can_go_back = false;
                        only.can_go_forward = false;
                        only.history = vec!["kestrel://start".to_string()];
                        only.history_index = 0;
                        if let Ok(mut active) = self.active_tab_id.write() {
                            *active = Some(fresh_id);
                        }
                        closed_ok = true;
                    }
                }
            } else if let Some(pos) = list.iter().position(|t| t.id == tab_id) {
                let removed = list.remove(pos);
                closed_record = Some((removed.url, removed.title));
                let next_id = list
                    .get(pos.min(list.len().saturating_sub(1)))
                    .map(|t| t.id.clone());
                if let Ok(mut active) = self.active_tab_id.write() {
                    if active.as_deref() == Some(tab_id) {
                        *active = next_id;
                    }
                }
                closed_ok = true;
            }
        }
        if let Some((url, title)) = closed_record {
            self.push_closed_history(&url, &title);
        }
        closed_ok
    }

    pub fn close_active_tab(&self) -> Option<String> {
        let id = self.active_tab_id.read().ok()?.clone()?;
        if self.close_tab(&id) {
            Some(id)
        } else {
            None
        }
    }

    pub fn close_other_tabs_except(&self, keep_id: &str) -> Vec<String> {
        let mut closed_ids = Vec::new();
        let mut closed_records = Vec::new();
        let mut keep_exists = false;
        if let Ok(mut list) = self.tabs.write() {
            keep_exists = list.iter().any(|t| t.id == keep_id);
            if !keep_exists {
                return closed_ids;
            }
            list.retain(|t| {
                if t.id == keep_id || t.is_pinned {
                    true
                } else {
                    closed_ids.push(t.id.clone());
                    closed_records.push((t.url.clone(), t.title.clone()));
                    false
                }
            });
        }
        for (url, title) in closed_records {
            self.push_closed_history(&url, &title);
        }
        if keep_exists {
            if let Ok(mut active) = self.active_tab_id.write() {
                if let Some(cur) = active.as_ref() {
                    if closed_ids.iter().any(|c| c == cur) {
                        *active = Some(keep_id.to_string());
                    }
                }
            }
        }
        closed_ids
    }

    pub fn close_other_tabs(&self) -> Vec<String> {
        let active_id = match self.active_tab_id.read().ok().and_then(|a| a.clone()) {
            Some(id) => id,
            None => return Vec::new(),
        };
        self.close_other_tabs_except(&active_id)
    }

    pub fn has_other_closable_tabs(&self, keep_id: &str) -> bool {
        self.tabs
            .read()
            .map(|list| list.iter().any(|t| t.id != keep_id && !t.is_pinned))
            .unwrap_or(false)
    }

    pub fn has_closable_tabs_to_right(&self, anchor_id: &str) -> bool {
        let Ok(list) = self.tabs.read() else {
            return false;
        };
        let Some(pos) = list.iter().position(|t| t.id == anchor_id) else {
            return false;
        };
        list.iter()
            .skip(pos + 1)
            .any(|t| !t.is_pinned)
    }

    pub fn close_tabs_to_right(&self, anchor_id: &str) -> Vec<String> {
        let mut closed_ids = Vec::new();
        let mut closed_records = Vec::new();
        let mut anchor_exists = false;
        if let Ok(mut list) = self.tabs.write() {
            if let Some(pos) = list.iter().position(|t| t.id == anchor_id) {
                anchor_exists = true;
                let mut idx = 0usize;
                list.retain(|t| {
                    let keep = idx <= pos || t.is_pinned;
                    idx += 1;
                    if !keep {
                        closed_ids.push(t.id.clone());
                        closed_records.push((t.url.clone(), t.title.clone()));
                    }
                    keep
                });
            }
        }
        for (url, title) in closed_records {
            self.push_closed_history(&url, &title);
        }
        if anchor_exists {
            if let Ok(mut active) = self.active_tab_id.write() {
                if let Some(cur) = active.as_ref() {
                    if closed_ids.iter().any(|c| c == cur) {
                        *active = Some(anchor_id.to_string());
                    }
                }
            }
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
        let engine = self.get_default_search_engine();
        let target = normalize_omnibox_input_with_engine(raw_input, &engine);
        let active_id = self.active_tab_id.read().ok()?.clone()?;
        let mut list = self.tabs.write().ok()?;
        let tab = list.iter_mut().find(|t| t.id == active_id)?;
        let prev_host = derive_tab_title(&tab.url);
        let next_host = derive_tab_title(&target);
        if tab.url != target {
            tab.history.truncate(tab.history_index + 1);
            tab.history.push(target.clone());
            tab.history_index = tab.history.len() - 1;
        }
        if target == "kestrel://start" || prev_host != next_host {
            tab.favicon_url = None;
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

    pub fn set_tab_loading(&self, tab_id: &str, loading: bool) {
        if let Ok(mut list) = self.tabs.write() {
            if let Some(tab) = list.iter_mut().find(|t| t.id == tab_id) {
                tab.is_loading = loading;
            }
        }
    }

    pub fn update_tab_metadata(
        &self,
        tab_id: &str,
        title: Option<String>,
        url: Option<String>,
        favicon_url: Option<String>,
        is_loading: Option<bool>,
        cef_can_go_back: bool,
        cef_can_go_forward: bool,
    ) -> bool {
        let Ok(mut list) = self.tabs.write() else {
            return false;
        };
        let Some(tab) = list.iter_mut().find(|t| t.id == tab_id) else {
            return false;
        };
        if tab.url.starts_with("kestrel://") {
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
                if derive_tab_title(&tab.url) != derive_tab_title(trimmed) {
                    tab.favicon_url = None;
                }
                tab.url = trimmed.to_string();
                if let Some(last) = tab.history.get_mut(tab.history_index) {
                    *last = trimmed.to_string();
                }
                changed = true;
            }
        }
        if let Some(new_fav) = favicon_url {
            let trimmed = new_fav.trim();
            if !trimmed.is_empty() && tab.favicon_url.as_deref() != Some(trimmed) {
                tab.favicon_url = Some(trimmed.to_string());
                changed = true;
            }
        }
        if let Some(loading) = is_loading {
            if tab.is_loading != loading {
                tab.is_loading = loading;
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

    pub fn suggest_omnibox(
        &self,
        raw_query: &str,
        bookmarks: &[BookmarkEntry],
    ) -> Vec<OmniboxSuggestion> {
        let q = raw_query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return Vec::new();
        }
        let mut out: Vec<OmniboxSuggestion> = Vec::new();
        let mut seen_urls = std::collections::HashSet::new();

        for bm in bookmarks {
            if bm.title.to_ascii_lowercase().contains(&q)
                || bm.url.to_ascii_lowercase().contains(&q)
            {
                if seen_urls.insert(bm.url.clone()) {
                    out.push(OmniboxSuggestion {
                        title: bm.title.clone(),
                        url: bm.url.clone(),
                        kind: "bookmark",
                    });
                }
            }
            if out.len() >= 4 {
                break;
            }
        }

        if let Ok(list) = self.tabs.read() {
            for tab in list.iter() {
                if tab.url == "kestrel://start" {
                    continue;
                }
                if tab.title.to_ascii_lowercase().contains(&q)
                    || tab.url.to_ascii_lowercase().contains(&q)
                {
                    if seen_urls.insert(tab.url.clone()) {
                        out.push(OmniboxSuggestion {
                            title: tab.title.clone(),
                            url: tab.url.clone(),
                            kind: "tab",
                        });
                    }
                }
                if out.len() >= 6 {
                    break;
                }
            }
        }

        let builtin_pages = [
            ("Kestrel Extension Store", "kestrel://store"),
            ("Extensions Manager (edge://extensions)", "kestrel://extensions"),
            ("Browser Settings (edge://settings)", "kestrel://settings"),
            ("Browsing History (edge://history)", "kestrel://history"),
            ("Bookmarks Manager (edge://favorites)", "kestrel://bookmarks"),
            ("Downloads Manager (edge://downloads)", "kestrel://downloads"),
        ];
        for (ptitle, purl) in builtin_pages {
            if ptitle.to_ascii_lowercase().contains(&q) || purl.contains(&q) {
                if seen_urls.insert(purl.to_string()) {
                    out.push(OmniboxSuggestion {
                        title: ptitle.to_string(),
                        url: purl.to_string(),
                        kind: "page",
                    });
                }
            }
            if out.len() >= 5 {
                break;
            }
        }

        let engine = self.get_default_search_engine();
        let normalized = normalize_omnibox_input_with_engine(raw_query, &engine);
        if normalized != "kestrel://start" && seen_urls.insert(normalized.clone()) {
            let engine_label = match engine.as_str() {
                "google" => "Google",
                "github" => "GitHub",
                _ => "DuckDuckGo",
            };
            let label = if raw_query.contains('.') && !raw_query.contains(' ') {
                format!("Open {}", normalized)
            } else {
                format!("Search {} for \"{}\"", engine_label, raw_query.trim())
            };
            out.push(OmniboxSuggestion {
                title: label,
                url: normalized,
                kind: "search",
            });
        }
        out.truncate(6);
        out
    }
}

pub fn encode_query_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char);
            }
            b' ' => out.push('+'),
            b => {
                out.push('%');
                let hi = (b >> 4) & 0xF;
                let lo = b & 0xF;
                out.push(char::from_digit(hi as u32, 16).unwrap_or('0').to_ascii_uppercase());
                out.push(char::from_digit(lo as u32, 16).unwrap_or('0').to_ascii_uppercase());
            }
        }
    }
    out
}

pub fn normalize_omnibox_input_with_engine(input: &str, engine: &str) -> String {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("kestrel://start") {
        return "kestrel://start".to_string();
    }
    let lowered = trimmed.trim_end_matches('/').to_ascii_lowercase();
    match lowered.as_str() {
        "kestrel://extensions" | "edge://extensions" | "chrome://extensions" => {
            return "kestrel://extensions".to_string();
        }
        "kestrel://store" | "kestrel://extensions/store" | "edge://extensions/store" => {
            return "kestrel://store".to_string();
        }
        "kestrel://settings" | "edge://settings" | "chrome://settings" => {
            return "kestrel://settings".to_string();
        }
        "kestrel://history" | "edge://history" | "chrome://history" => {
            return "kestrel://history".to_string();
        }
        "kestrel://bookmarks" | "edge://favorites" | "chrome://bookmarks" => {
            return "kestrel://bookmarks".to_string();
        }
        "kestrel://downloads" | "edge://downloads" | "chrome://downloads" => {
            return "kestrel://downloads".to_string();
        }
        "edge://newtab" | "chrome://newtab" => {
            return "kestrel://start".to_string();
        }
        _ => {}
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
    let encoded = encode_query_component(trimmed);
    match engine {
        "google" => format!("https://www.google.com/search?q={}", encoded),
        "github" => format!("https://github.com/search?q={}", encoded),
        _ => format!("https://duckduckgo.com/?q={}", encoded),
    }
}

pub fn normalize_omnibox_input(input: &str) -> String {
    normalize_omnibox_input_with_engine(input, "duckduckgo")
}

pub fn derive_tab_title(url: &str) -> String {
    match url {
        "kestrel://start" => return "New Tab".to_string(),
        "kestrel://extensions" => return "Extensions".to_string(),
        "kestrel://store" => return "Extension Store".to_string(),
        "kestrel://settings" => return "Settings".to_string(),
        "kestrel://history" => return "History".to_string(),
        "kestrel://bookmarks" => return "Bookmarks".to_string(),
        "kestrel://downloads" => return "Downloads".to_string(),
        _ => {}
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
