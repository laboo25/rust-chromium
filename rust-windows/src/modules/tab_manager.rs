use serde::{Deserialize, Serialize};
use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLock;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

use crate::modules::bookmark_store::BookmarkEntry;
use crate::modules::history_store::{
    canonical_history_url, clean_history_title, is_recordable_history_url, HistoryEntry,
};
use crate::registry::{
    atomic_write_json_file, internal_url, is_internal_url, APP_VERSION, BrowserModule,
    INTERNAL_SCHEME, INTERNAL_SCHEME_PREFIX, ModuleDescriptor, ModulePhase, ModuleRegistry,
};

pub const ISLAND_COLORS: &[&str] = &[
    "blue", "purple", "green", "amber", "rose", "teal", "slate",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TabGroup {
    pub id: String,
    pub title: String,
    pub color: String,
    pub collapsed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClosedTabEntry {
    pub title: String,
    pub url: String,
    pub favicon_url: Option<String>,
    #[serde(default)]
    pub group_id: Option<String>,
    #[serde(default)]
    pub group_title: Option<String>,
    #[serde(default)]
    pub group_color: Option<String>,
    #[serde(default)]
    pub closed_at_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TabSessionSnapshot {
    pub tabs: Vec<BrowserTab>,
    pub groups: Vec<TabGroup>,
    pub active_tab_id: Option<String>,
    #[serde(default)]
    pub active_group_id: Option<String>,
    #[serde(default)]
    pub closed_tabs: Vec<ClosedTabEntry>,
}

fn default_zoom_percent() -> i32 {
    100
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserTab {
    pub id: String,
    pub title: String,
    pub url: String,
    pub favicon_url: Option<String>,
    pub is_loading: bool,
    #[serde(default)]
    pub loading_progress: f32,
    pub is_pinned: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    #[allow(dead_code)]
    pub blocked_requests: u32,
    pub history: Vec<String>,
    pub history_index: usize,
    #[serde(default)]
    pub group_id: Option<String>,
    #[serde(default)]
    pub is_incognito: bool,
    #[serde(default)]
    pub is_muted: bool,
    #[serde(skip)]
    pub has_media: bool,
    #[serde(skip)]
    pub is_media_playing: bool,
    #[serde(skip)]
    pub is_pip: bool,
    #[serde(default = "default_zoom_percent")]
    pub zoom_percent: i32,
    #[serde(skip)]
    pub cef_history_anchor: Option<usize>,
    #[serde(skip)]
    pub cef_history_len: usize,
    #[serde(skip)]
    pub is_sleeping: bool,
    #[serde(skip)]
    pub last_active_unix: u64,
}

#[derive(Debug, Clone)]
pub struct OmniboxSuggestion {
    pub title: String,
    pub url: String,
    pub kind: &'static str,
    pub badge: String,
}

pub struct TabManagerModule {
    tabs: RwLock<Vec<BrowserTab>>,
    groups: RwLock<Vec<TabGroup>>,
    active_tab_id: RwLock<Option<String>>,
    active_group_id: RwLock<Option<String>>,
    per_group_last_tab: RwLock<HashMap<String, String>>,
    closed_tabs: RwLock<Vec<ClosedTabEntry>>,
    default_search_engine: RwLock<String>,
    next_color_idx: RwLock<usize>,
    is_incognito_window: RwLock<bool>,
    change_epoch: AtomicU64,
}

pub const UNGROUPED_FILTER_ID: &str = "__ungrouped__";

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn normalize_island_layout(tabs: &mut Vec<BrowserTab>, groups: &mut Vec<TabGroup>) {
    // Pinned tabs cannot belong to a Tab Island and always come first.
    for tab in tabs.iter_mut() {
        if tab.is_pinned {
            tab.group_id = None;
        }
    }

    let valid_group_ids: HashSet<String> = groups.iter().map(|g| g.id.clone()).collect();
    for tab in tabs.iter_mut() {
        if let Some(gid) = tab.group_id.as_ref() {
            if !valid_group_ids.contains(gid) {
                tab.group_id = None;
            }
        }
    }

    let mut pinned = Vec::new();
    let mut unpinned = Vec::new();
    for tab in tabs.drain(..) {
        if tab.is_pinned {
            pinned.push(tab);
        } else {
            unpinned.push(tab);
        }
    }

    // Ensure tabs with the same group_id sit contiguously in an island.
    let mut ordered_unpinned = Vec::with_capacity(unpinned.len());
    let mut placed_groups: HashSet<String> = HashSet::new();
    for i in 0..unpinned.len() {
        let gid_opt = unpinned[i].group_id.clone();
        match gid_opt {
            None => ordered_unpinned.push(unpinned[i].clone()),
            Some(gid) => {
                if placed_groups.insert(gid.clone()) {
                    for candidate in &unpinned {
                        if candidate.group_id.as_deref() == Some(gid.as_str()) {
                            ordered_unpinned.push(candidate.clone());
                        }
                    }
                }
            }
        }
    }

    tabs.extend(pinned);
    tabs.extend(ordered_unpinned);

    // Prune empty groups.
    let active_groups: HashSet<String> = tabs
        .iter()
        .filter_map(|t| t.group_id.clone())
        .collect();
    groups.retain(|g| active_groups.contains(&g.id));
}

fn extract_host_for_grouping(url: &str) -> Option<String> {
    let stripped = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let host = stripped.split('/').next().unwrap_or("").split(':').next().unwrap_or("");
    let clean = host.strip_prefix("www.").unwrap_or(host).to_ascii_lowercase();
    if clean.is_empty() {
        None
    } else {
        Some(clean)
    }
}

impl TabManagerModule {
    pub fn new() -> Self {
        let initial_id = Uuid::new_v4().to_string();
        let initial_tab = BrowserTab {
            id: initial_id.clone(),
            title: "New Tab".to_string(),
            url: "aurora://start".to_string(),
            favicon_url: None,
            is_loading: false,
            loading_progress: 0.0,
            is_pinned: false,
            can_go_back: false,
            can_go_forward: false,
            blocked_requests: 0,
            history: vec!["aurora://start".to_string()],
            history_index: 0,
            group_id: None,
            is_incognito: false,
            is_muted: false,
            has_media: false,
            is_media_playing: false,
            is_pip: false,
            zoom_percent: 100,
            cef_history_anchor: None,
            cef_history_len: 0,
            is_sleeping: false,
            last_active_unix: unix_now_secs(),
        };
        Self {
            tabs: RwLock::new(vec![initial_tab]),
            groups: RwLock::new(Vec::new()),
            active_tab_id: RwLock::new(Some(initial_id)),
            active_group_id: RwLock::new(None),
            per_group_last_tab: RwLock::new(HashMap::new()),
            closed_tabs: RwLock::new(Vec::new()),
            default_search_engine: RwLock::new("duckduckgo".to_string()),
            next_color_idx: RwLock::new(0),
            is_incognito_window: RwLock::new(false),
            change_epoch: AtomicU64::new(1),
        }
    }

    pub fn change_epoch(&self) -> u64 {
        self.change_epoch.load(Ordering::Acquire)
    }

    #[inline]
    fn bump_epoch(&self) {
        self.change_epoch.fetch_add(1, Ordering::AcqRel);
    }

    pub fn set_incognito_window(&self, incognito: bool) {
        if let Ok(mut w) = self.is_incognito_window.write() {
            *w = incognito;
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

    pub fn export_session_snapshot(&self) -> TabSessionSnapshot {
        let tabs: Vec<BrowserTab> = self
            .tabs
            .read()
            .map(|t| t.iter().filter(|tab| !tab.is_incognito).cloned().collect())
            .unwrap_or_default();
        let active_group_ids: HashSet<String> =
            tabs.iter().filter_map(|t| t.group_id.clone()).collect();
        let groups: Vec<TabGroup> = self
            .groups
            .read()
            .map(|g| {
                g.iter()
                    .filter(|grp| active_group_ids.contains(&grp.id))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let active_tab_id = self
            .active_tab_id
            .read()
            .ok()
            .and_then(|a| a.clone())
            .filter(|aid| tabs.iter().any(|t| &t.id == aid))
            .or_else(|| tabs.first().map(|t| t.id.clone()));
        let active_group_id = self
            .active_group_id
            .read()
            .ok()
            .and_then(|g| g.clone())
            .filter(|gid| {
                gid == UNGROUPED_FILTER_ID || groups.iter().any(|g| &g.id == gid)
            });
        let closed_tabs = self.closed_tabs.read().map(|c| c.clone()).unwrap_or_default();
        TabSessionSnapshot {
            tabs,
            groups,
            active_tab_id,
            active_group_id,
            closed_tabs,
        }
    }

    pub fn save_session_to_file(&self, path: &Path) -> Result<(), String> {
        let snap = self.export_session_snapshot();
        atomic_write_json_file(path, &snap)
    }

    pub fn load_session_from_file(&self, path: &Path, restore_open_tabs: bool) -> bool {
        let Ok(raw) = fs::read_to_string(path) else {
            return false;
        };
        let Ok(mut snap) = serde_json::from_str::<TabSessionSnapshot>(&raw) else {
            return false;
        };

        if let Ok(mut closed) = self.closed_tabs.write() {
            *closed = snap.closed_tabs;
            self.bump_epoch();
        }

        if !restore_open_tabs || snap.tabs.is_empty() {
            return false;
        }

        for tab in &mut snap.tabs {
            if tab.id.trim().is_empty() {
                tab.id = Uuid::new_v4().to_string();
            }
            if tab.history.is_empty() {
                tab.history.push(tab.url.clone());
                tab.history_index = 0;
            } else if tab.history_index >= tab.history.len() {
                tab.history_index = tab.history.len() - 1;
            }
            tab.can_go_back = tab.history_index > 0;
            tab.can_go_forward = tab.history_index + 1 < tab.history.len();
            tab.cef_history_anchor = None;
            tab.cef_history_len = 0;
            tab.is_sleeping = false;
            tab.last_active_unix = unix_now_secs();
            tab.is_loading = !tab.url.starts_with("aurora://");
            tab.loading_progress = if tab.is_loading { 0.08 } else { 0.0 };
        }
        normalize_island_layout(&mut snap.tabs, &mut snap.groups);

        let fallback_active = snap.tabs.first().map(|t| t.id.clone());
        let next_active = snap
            .active_tab_id
            .filter(|aid| snap.tabs.iter().any(|t| &t.id == aid))
            .or(fallback_active);

        let valid_active_group = snap.active_group_id.filter(|gid| {
            gid == UNGROUPED_FILTER_ID || snap.groups.iter().any(|g| &g.id == gid)
        });
        if let (Ok(mut t), Ok(mut g)) = (self.tabs.write(), self.groups.write()) {
            *t = snap.tabs;
            *g = snap.groups;
        }
        if let Ok(mut a) = self.active_tab_id.write() {
            *a = next_active;
        }
        if let Ok(mut ag) = self.active_group_id.write() {
            *ag = valid_active_group;
        }
        self.bump_epoch();
        true
    }

    pub fn open_tab(&self, url: &str, title: Option<&str>) -> BrowserTab {
        self.open_tab_with_group(url, title, None)
    }

    pub fn open_tab_with_group(
        &self,
        url: &str,
        title: Option<&str>,
        group_id: Option<String>,
    ) -> BrowserTab {
        self.open_tab_internal(url, title, group_id, false)
    }

    pub fn open_incognito_tab(&self, url: &str) -> BrowserTab {
        self.open_tab_internal(url, Some("Incognito Tab"), None, true)
    }

    pub fn mark_all_tabs_incognito(&self) {
        if let Ok(mut list) = self.tabs.write() {
            for tab in list.iter_mut() {
                tab.is_incognito = true;
                if tab.url == "aurora://start" {
                    tab.title = "Incognito Tab".to_string();
                }
            }
            self.bump_epoch();
        }
    }

    fn open_tab_internal(
        &self,
        url: &str,
        title: Option<&str>,
        group_id: Option<String>,
        is_incognito: bool,
    ) -> BrowserTab {
        let eff_incognito = is_incognito
            || self.is_incognito_window.read().map(|v| *v).unwrap_or(false);
        let id = Uuid::new_v4().to_string();
        let engine = self.get_default_search_engine();
        let normalized = normalize_omnibox_input_with_engine(url, &engine);
        let derived_title = title
            .map(|t| t.to_string())
            .unwrap_or_else(|| {
                if eff_incognito && normalized == "aurora://start" {
                    "Incognito Tab".to_string()
                } else {
                    derive_tab_title(&normalized)
                }
            });
        let is_web = !normalized.starts_with("aurora://");
        let tab = BrowserTab {
            id: id.clone(),
            title: derived_title,
            url: normalized.clone(),
            favicon_url: None,
            is_loading: is_web,
            loading_progress: if is_web { 0.08 } else { 0.0 },
            is_pinned: false,
            can_go_back: false,
            can_go_forward: false,
            blocked_requests: 0,
            history: vec![normalized],
            history_index: 0,
            group_id: group_id.clone(),
            is_incognito: eff_incognito,
            is_muted: false,
            has_media: false,
            is_media_playing: false,
            is_pip: false,
            zoom_percent: 100,
            cef_history_anchor: if is_web { Some(0) } else { None },
            cef_history_len: if is_web { 1 } else { 0 },
            is_sleeping: false,
            last_active_unix: unix_now_secs(),
        };
        if let (Ok(mut list), Ok(mut groups)) = (self.tabs.write(), self.groups.write()) {
            if let Some(gid) = group_id.as_deref() {
                if let Some(g) = groups.iter_mut().find(|g| g.id == gid) {
                    g.collapsed = false;
                }
                if let Some(last_pos) = list
                    .iter()
                    .rposition(|t| t.group_id.as_deref() == Some(gid))
                {
                    let insert_idx = (last_pos + 1).min(list.len());
                    list.insert(insert_idx, tab.clone());
                } else {
                    list.push(tab.clone());
                }
            } else {
                list.push(tab.clone());
            }
            normalize_island_layout(&mut list, &mut groups);
        }
        if let Ok(mut active) = self.active_tab_id.write() {
            *active = Some(id);
        }
        self.bump_epoch();
        tab
    }

    pub fn open_tab_after(&self, anchor_id: &str, url: &str, title: Option<&str>) -> BrowserTab {
        self.open_tab_after_with_incognito(anchor_id, url, title, false)
    }

    pub fn open_tab_after_with_incognito(
        &self,
        anchor_id: &str,
        url: &str,
        title: Option<&str>,
        force_incognito: bool,
    ) -> BrowserTab {
        self.open_tab_after_with_options(anchor_id, url, title, force_incognito, true)
    }

    pub fn open_tab_after_with_options(
        &self,
        anchor_id: &str,
        url: &str,
        title: Option<&str>,
        force_incognito: bool,
        activate: bool,
    ) -> BrowserTab {
        let id = Uuid::new_v4().to_string();
        let engine = self.get_default_search_engine();
        let normalized = normalize_omnibox_input_with_engine(url, &engine);
        let derived_title = title
            .map(|t| t.to_string())
            .unwrap_or_else(|| derive_tab_title(&normalized));
        let anchor_meta = self.get_tab(anchor_id);
        let anchor_group = anchor_meta.as_ref().and_then(|t| t.group_id.clone());
        let anchor_incognito = anchor_meta.as_ref().map(|t| t.is_incognito).unwrap_or(false)
            || force_incognito
            || self.is_incognito_window.read().map(|v| *v).unwrap_or(false);
        let is_web = !normalized.starts_with("aurora://");
        let tab = BrowserTab {
            id: id.clone(),
            title: derived_title,
            url: normalized.clone(),
            favicon_url: None,
            is_loading: is_web,
            loading_progress: if is_web { 0.08 } else { 0.0 },
            is_pinned: false,
            can_go_back: false,
            can_go_forward: false,
            blocked_requests: 0,
            history: vec![normalized],
            history_index: 0,
            group_id: anchor_group,
            is_incognito: anchor_incognito,
            is_muted: false,
            has_media: false,
            is_media_playing: false,
            is_pip: false,
            zoom_percent: 100,
            cef_history_anchor: if is_web { Some(0) } else { None },
            cef_history_len: if is_web { 1 } else { 0 },
            is_sleeping: false,
            last_active_unix: unix_now_secs(),
        };
        if let (Ok(mut list), Ok(mut groups)) = (self.tabs.write(), self.groups.write()) {
            let first_unpinned = list.iter().position(|t| !t.is_pinned).unwrap_or(list.len());
            let insert_idx = list
                .iter()
                .position(|t| t.id == anchor_id)
                .map(|pos| (pos + 1).max(first_unpinned))
                .unwrap_or(list.len())
                .min(list.len());
            list.insert(insert_idx, tab.clone());
            normalize_island_layout(&mut list, &mut groups);
        }
        if activate {
            if let Ok(mut active) = self.active_tab_id.write() {
                *active = Some(id);
            }
        }
        self.bump_epoch();
        tab
    }

    pub fn get_tab(&self, tab_id: &str) -> Option<BrowserTab> {
        let list = self.tabs.read().ok()?;
        list.iter().find(|t| t.id == tab_id).cloned()
    }

    pub fn toggle_tab_muted(&self, tab_id: &str) -> Option<bool> {
        let mut list = self.tabs.write().ok()?;
        let tab = list.iter_mut().find(|t| t.id == tab_id)?;
        tab.is_muted = !tab.is_muted;
        self.bump_epoch();
        Some(tab.is_muted)
    }

    pub fn set_tab_media_state(
        &self,
        tab_id: &str,
        has_media: bool,
        is_playing: bool,
        is_pip: bool,
    ) -> bool {
        let mut changed = false;
        if let Ok(mut list) = self.tabs.write() {
            if let Some(tab) = list.iter_mut().find(|t| t.id == tab_id) {
                if tab.has_media != has_media
                    || tab.is_media_playing != is_playing
                    || tab.is_pip != is_pip
                {
                    tab.has_media = has_media;
                    tab.is_media_playing = is_playing;
                    tab.is_pip = is_pip;
                    changed = true;
                }
            }
        }
        if changed {
            self.bump_epoch();
        }
        changed
    }

    pub fn set_tab_sleeping(&self, tab_id: &str, sleeping: bool) -> bool {
        let mut changed = false;
        let active_id = self.active_tab_id.read().ok().and_then(|a| a.clone());
        if let Ok(mut list) = self.tabs.write() {
            if let Some(tab) = list.iter_mut().find(|t| t.id == tab_id) {
                if sleeping
                    && (active_id.as_deref() == Some(tab_id)
                        || tab.is_pinned
                        || tab.is_incognito
                        || tab.is_media_playing
                        || tab.is_pip
                        || is_internal_url(&tab.url))
                {
                    return false;
                }
                if tab.is_sleeping != sleeping {
                    tab.is_sleeping = sleeping;
                    if sleeping {
                        tab.is_loading = false;
                        tab.loading_progress = 0.0;
                    } else {
                        tab.last_active_unix = unix_now_secs();
                    }
                    changed = true;
                }
            }
        }
        if changed {
            self.bump_epoch();
        }
        changed
    }

    pub fn list_sleepable_tabs(
        &self,
        timeout_secs: u64,
        protected_ids: &HashSet<String>,
    ) -> Vec<String> {
        let active_id = self.active_tab_id.read().ok().and_then(|a| a.clone());
        let now = unix_now_secs();
        self.tabs
            .read()
            .map(|list| {
                list.iter()
                    .filter(|t| {
                        !t.is_sleeping
                            && !t.is_pinned
                            && !t.is_incognito
                            && !t.is_media_playing
                            && !t.is_pip
                            && !is_internal_url(&t.url)
                            && active_id.as_deref() != Some(t.id.as_str())
                            && !protected_ids.contains(&t.id)
                            && now.saturating_sub(t.last_active_unix) >= timeout_secs
                    })
                    .map(|t| t.id.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn duplicate_tab(&self, tab_id: &str) -> Option<BrowserTab> {
        let target = self.get_tab(tab_id)?;
        Some(self.open_tab_after(tab_id, &target.url, Some(&target.title)))
    }

    pub fn duplicate_active_tab(&self) -> Option<BrowserTab> {
        let current = self.active_tab()?;
        Some(self.open_tab_after(&current.id, &current.url, Some(&current.title)))
    }

    fn record_closed_tab(&self, tab: &BrowserTab, groups: &[TabGroup]) {
        if tab.is_incognito || tab.url.is_empty() || tab.url == "aurora://start" {
            return;
        }
        let group_meta = tab
            .group_id
            .as_deref()
            .and_then(|gid| groups.iter().find(|g| g.id == gid));
        let entry = ClosedTabEntry {
            title: tab.title.clone(),
            url: tab.url.clone(),
            favicon_url: tab.favicon_url.clone(),
            group_id: group_meta.map(|g| g.id.clone()),
            group_title: group_meta.map(|g| g.title.clone()),
            group_color: group_meta.map(|g| g.color.clone()),
            closed_at_secs: unix_now_secs(),
        };
        if let Ok(mut closed) = self.closed_tabs.write() {
            closed.push(entry);
            if closed.len() > 25 {
                let overflow = closed.len() - 25;
                closed.drain(0..overflow);
            }
            self.bump_epoch();
        }
    }

    pub fn has_closed_tabs(&self) -> bool {
        self.closed_tabs
            .read()
            .map(|c| !c.is_empty())
            .unwrap_or(false)
    }

    pub fn list_closed_tabs(&self) -> Vec<ClosedTabEntry> {
        self.closed_tabs
            .read()
            .map(|c| c.iter().rev().cloned().collect())
            .unwrap_or_default()
    }

    pub fn clear_closed_tabs(&self) {
        if let Ok(mut closed) = self.closed_tabs.write() {
            if !closed.is_empty() {
                closed.clear();
                self.bump_epoch();
            }
        }
    }

    fn restore_entry(&self, entry: ClosedTabEntry) -> BrowserTab {
        let target_group_id = if let Some(orig_gid) = entry.group_id.clone() {
            let group_exists = self
                .groups
                .read()
                .map(|gs| gs.iter().any(|g| g.id == orig_gid))
                .unwrap_or(false);
            if group_exists {
                Some(orig_gid)
            } else if let Some(gtitle) = entry.group_title.clone() {
                if let Ok(mut gs) = self.groups.write() {
                    let color = entry
                        .group_color
                        .clone()
                        .unwrap_or_else(|| "blue".to_string());
                    gs.push(TabGroup {
                        id: orig_gid.clone(),
                        title: gtitle,
                        color,
                        collapsed: false,
                    });
                    Some(orig_gid)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        let mut tab = self.open_tab_with_group(&entry.url, Some(&entry.title), target_group_id);
        if entry.favicon_url.is_some() {
            if let Ok(mut list) = self.tabs.write() {
                if let Some(t) = list.iter_mut().find(|x| x.id == tab.id) {
                    t.favicon_url = entry.favicon_url.clone();
                    tab.favicon_url = entry.favicon_url;
                }
            }
        }
        tab
    }

    pub fn reopen_last_closed_tab(&self) -> Option<BrowserTab> {
        let entry = {
            let mut closed = self.closed_tabs.write().ok()?;
            closed.pop()?
        };
        Some(self.restore_entry(entry))
    }

    pub fn restore_closed_tab_at(&self, index_from_latest: usize) -> Option<BrowserTab> {
        let entry = {
            let mut closed = self.closed_tabs.write().ok()?;
            if index_from_latest >= closed.len() {
                return None;
            }
            let real_idx = closed.len() - 1 - index_from_latest;
            closed.remove(real_idx)
        };
        Some(self.restore_entry(entry))
    }

    pub fn restore_all_closed_tabs(&self) -> Vec<BrowserTab> {
        let entries: Vec<ClosedTabEntry> = {
            let Ok(mut closed) = self.closed_tabs.write() else {
                return Vec::new();
            };
            closed.drain(..).collect()
        };
        let mut restored = Vec::with_capacity(entries.len());
        for entry in entries {
            restored.push(self.restore_entry(entry));
        }
        restored
    }

    pub fn close_tab(&self, tab_id: &str) -> bool {
        let is_incog_win = self.is_incognito_window.read().map(|v| *v).unwrap_or(false);
        let mut closed_tab_snap: Option<(BrowserTab, Vec<TabGroup>)> = None;
        let mut closed_ok = false;
        if let (Ok(mut list), Ok(mut groups)) = (self.tabs.write(), self.groups.write()) {
            let groups_snap = groups.clone();
            if list.len() <= 1 {
                if let Some(only) = list.first_mut() {
                    if only.id == tab_id {
                        closed_tab_snap = Some((only.clone(), groups_snap));
                        let fresh_id = Uuid::new_v4().to_string();
                        only.id = fresh_id.clone();
                        only.title = if is_incog_win { "Incognito Tab" } else { "New Tab" }.to_string();
                        only.url = "aurora://start".to_string();
                        only.favicon_url = None;
                        only.is_loading = false;
                        only.loading_progress = 0.0;
                        only.is_pinned = false;
                        only.can_go_back = false;
                        only.can_go_forward = false;
                        only.history = vec!["aurora://start".to_string()];
                        only.history_index = 0;
                        only.cef_history_anchor = None;
                        only.cef_history_len = 0;
                        only.group_id = None;
                        only.is_incognito = is_incog_win;
                        only.is_muted = false;
                        only.has_media = false;
                        only.is_media_playing = false;
                        only.is_pip = false;
                        only.zoom_percent = 100;
                        only.is_sleeping = false;
                        only.last_active_unix = unix_now_secs();
                        groups.clear();
                        if let Ok(mut active) = self.active_tab_id.write() {
                            *active = Some(fresh_id);
                        }
                        closed_ok = true;
                    }
                }
            } else if let Some(pos) = list.iter().position(|t| t.id == tab_id) {
                let removed = list.remove(pos);
                closed_tab_snap = Some((removed, groups_snap));
                normalize_island_layout(&mut list, &mut groups);
                let active_filter = self.active_group_id.read().ok().and_then(|g| g.clone());
                let next_id = list
                    .get(pos.min(list.len().saturating_sub(1)))
                    .filter(|t| Self::tab_matches_group_filter(t, active_filter.as_deref()))
                    .or_else(|| {
                        list.iter()
                            .rev()
                            .find(|t| !t.is_pinned && Self::tab_matches_group_filter(t, active_filter.as_deref()))
                    })
                    .or_else(|| list.get(pos.min(list.len().saturating_sub(1))))
                    .map(|t| t.id.clone());
                if let Ok(mut active) = self.active_tab_id.write() {
                    if active.as_deref() == Some(tab_id) {
                        *active = next_id;
                    }
                }
                closed_ok = true;
            }
        }
        if let Some((tab, groups_snap)) = closed_tab_snap {
            self.record_closed_tab(&tab, &groups_snap);
        }
        if closed_ok {
            self.normalize_active_group();
            self.bump_epoch();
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
        let mut closed_snaps = Vec::new();
        let mut keep_exists = false;
        let groups_snap = self.groups.read().map(|g| g.clone()).unwrap_or_default();
        if let (Ok(mut list), Ok(mut groups)) = (self.tabs.write(), self.groups.write()) {
            keep_exists = list.iter().any(|t| t.id == keep_id);
            if !keep_exists {
                return closed_ids;
            }
            list.retain(|t| {
                if t.id == keep_id || t.is_pinned {
                    true
                } else {
                    closed_ids.push(t.id.clone());
                    closed_snaps.push(t.clone());
                    false
                }
            });
            normalize_island_layout(&mut list, &mut groups);
        }
        for t in closed_snaps {
            self.record_closed_tab(&t, &groups_snap);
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
        if !closed_ids.is_empty() {
            self.bump_epoch();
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
        list.iter().skip(pos + 1).any(|t| !t.is_pinned)
    }

    pub fn close_tabs_to_right(&self, anchor_id: &str) -> Vec<String> {
        let mut closed_ids = Vec::new();
        let mut closed_snaps = Vec::new();
        let mut anchor_exists = false;
        let groups_snap = self.groups.read().map(|g| g.clone()).unwrap_or_default();
        if let (Ok(mut list), Ok(mut groups)) = (self.tabs.write(), self.groups.write()) {
            if let Some(pos) = list.iter().position(|t| t.id == anchor_id) {
                anchor_exists = true;
                let mut idx = 0usize;
                list.retain(|t| {
                    let keep = idx <= pos || t.is_pinned;
                    idx += 1;
                    if !keep {
                        closed_ids.push(t.id.clone());
                        closed_snaps.push(t.clone());
                    }
                    keep
                });
                normalize_island_layout(&mut list, &mut groups);
            }
        }
        for t in closed_snaps {
            self.record_closed_tab(&t, &groups_snap);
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
        if !closed_ids.is_empty() {
            self.bump_epoch();
        }
        closed_ids
    }

    pub fn toggle_pin_tab(&self, tab_id: &str) -> Option<bool> {
        let mut list = self.tabs.write().ok()?;
        let mut groups = self.groups.write().ok()?;
        let pos = list.iter().position(|t| t.id == tab_id)?;
        list[pos].is_pinned = !list[pos].is_pinned;
        let pinned_now = list[pos].is_pinned;
        if pinned_now {
            list[pos].group_id = None;
        }
        normalize_island_layout(&mut list, &mut groups);
        self.bump_epoch();
        Some(pinned_now)
    }

    pub fn toggle_pin_active(&self) -> Option<bool> {
        let active_id = self.active_tab_id.read().ok()?.clone()?;
        self.toggle_pin_tab(&active_id)
    }

    // =========================================================================
    // TAB ISLANDS / GROUPS + TAB MOVING
    // =========================================================================

    pub fn list_groups(&self) -> Vec<TabGroup> {
        self.groups.read().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn get_group(&self, group_id: &str) -> Option<TabGroup> {
        self.groups
            .read()
            .ok()?
            .iter()
            .find(|g| g.id == group_id)
            .cloned()
    }

    fn pick_next_island_color(&self) -> String {
        if let Ok(mut idx) = self.next_color_idx.write() {
            let color = ISLAND_COLORS[*idx % ISLAND_COLORS.len()];
            *idx += 1;
            color.to_string()
        } else {
            "blue".to_string()
        }
    }

    pub fn create_group_from_tab(
        &self,
        tab_id: &str,
        title: Option<&str>,
        color: Option<&str>,
    ) -> Option<TabGroup> {
        let mut list = self.tabs.write().ok()?;
        let mut groups = self.groups.write().ok()?;
        let pos = list.iter().position(|t| t.id == tab_id)?;
        let gid = Uuid::new_v4().to_string();
        let default_title = title
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| {
                extract_host_for_grouping(&list[pos].url)
                    .map(|h| {
                        let base = h.split('.').next().unwrap_or(&h);
                        let mut chars = base.chars();
                        match chars.next() {
                            Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                            None => "Island".to_string(),
                        }
                    })
                    .unwrap_or_else(|| format!("Island {}", groups.len() + 1))
            });
        let chosen_color = color
            .filter(|c| ISLAND_COLORS.contains(c))
            .map(|c| c.to_string())
            .unwrap_or_else(|| self.pick_next_island_color());
        let group = TabGroup {
            id: gid.clone(),
            title: default_title,
            color: chosen_color,
            collapsed: false,
        };
        list[pos].is_pinned = false;
        list[pos].group_id = Some(gid);
        groups.push(group.clone());
        normalize_island_layout(&mut list, &mut groups);
        self.bump_epoch();
        Some(group)
    }

    // =========================================================================
    // SAFARI-STYLE ACTIVE GROUP FILTER & ATOMIC VISIBLE STRIP REORDER
    // =========================================================================

    pub fn active_group_id(&self) -> Option<String> {
        let ag = self.active_group_id.read().ok()?.clone()?;
        if ag == UNGROUPED_FILTER_ID {
            return Some(ag);
        }
        let exists = self
            .groups
            .read()
            .map(|gs| gs.iter().any(|g| g.id == ag))
            .unwrap_or(false);
        if exists { Some(ag) } else { None }
    }

    pub fn ungrouped_tab_count(&self) -> usize {
        self.tabs
            .read()
            .map(|list| {
                list.iter()
                    .filter(|t| !t.is_pinned && t.group_id.is_none())
                    .count()
            })
            .unwrap_or(0)
    }

    fn normalize_active_group(&self) {
        let maybe_reset = {
            let Ok(ag_guard) = self.active_group_id.read() else {
                return;
            };
            let Some(ref ag) = *ag_guard else {
                return;
            };
            if ag == UNGROUPED_FILTER_ID {
                self.tabs
                    .read()
                    .map(|list| !list.iter().any(|t| !t.is_pinned && t.group_id.is_none()))
                    .unwrap_or(false)
            } else {
                self.groups
                    .read()
                    .map(|gs| !gs.iter().any(|g| g.id == *ag))
                    .unwrap_or(false)
            }
        };
        if maybe_reset {
            if let Ok(mut ag) = self.active_group_id.write() {
                *ag = None;
            }
        }
    }

    fn tab_matches_group_filter(tab: &BrowserTab, filter: Option<&str>) -> bool {
        if tab.is_pinned {
            return true;
        }
        match filter {
            None | Some("") => true,
            Some(UNGROUPED_FILTER_ID) => tab.group_id.is_none(),
            Some(gid) => tab.group_id.as_deref() == Some(gid),
        }
    }

    pub fn list_visible_tabs(&self) -> Vec<BrowserTab> {
        let filter = self.active_group_id();
        self.tabs
            .read()
            .map(|list| {
                list.iter()
                    .filter(|t| Self::tab_matches_group_filter(t, filter.as_deref()))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Switches the focused Safari-style Tab Group without closing, sleeping, or reloading
    /// any hidden tab (warm instant switching). Returns the newly active tab id, if changed.
    pub fn set_active_group(&self, group_id: Option<&str>) -> Option<String> {
        let next_filter: Option<String> = match group_id.map(|s| s.trim()) {
            None | Some("") => None,
            Some(UNGROUPED_FILTER_ID) => {
                if self.ungrouped_tab_count() == 0 {
                    None
                } else {
                    Some(UNGROUPED_FILTER_ID.to_string())
                }
            }
            Some(gid) => {
                let exists = self
                    .groups
                    .read()
                    .map(|gs| gs.iter().any(|g| g.id == gid))
                    .unwrap_or(false);
                if exists {
                    if let Ok(mut groups) = self.groups.write() {
                        if let Some(g) = groups.iter_mut().find(|g| g.id == gid) {
                            g.collapsed = false;
                        }
                    }
                    Some(gid.to_string())
                } else {
                    None
                }
            }
        };

        // Remember current tab for its own group before switching away.
        if let Some(cur_id) = self.active_tab_id.read().ok().and_then(|a| a.clone()) {
            if let Ok(list) = self.tabs.read() {
                if let Some(cur) = list.iter().find(|t| t.id == cur_id) {
                    let key = cur
                        .group_id
                        .clone()
                        .unwrap_or_else(|| UNGROUPED_FILTER_ID.to_string());
                    if let Ok(mut map) = self.per_group_last_tab.write() {
                        map.insert(key, cur_id);
                    }
                }
            }
        }

        if let Ok(mut ag) = self.active_group_id.write() {
            *ag = next_filter.clone();
        }

        // If the current active tab is hidden by the new filter, focus the last-used tab in the target group.
        let cur_active = self.active_tab_id.read().ok().and_then(|a| a.clone());
        let mut chosen_active: Option<String> = None;
        if let Ok(list) = self.tabs.read() {
            let cur_visible = cur_active
                .as_deref()
                .and_then(|aid| list.iter().find(|t| t.id == aid))
                .map(|t| Self::tab_matches_group_filter(t, next_filter.as_deref()))
                .unwrap_or(false);
            if !cur_visible {
                let remembered = next_filter.as_deref().and_then(|f| {
                    self.per_group_last_tab
                        .read()
                        .ok()
                        .and_then(|m| m.get(f).cloned())
                });
                let picked = remembered
                    .filter(|rid| {
                        list.iter()
                            .any(|t| &t.id == rid && !t.is_pinned && Self::tab_matches_group_filter(t, next_filter.as_deref()))
                    })
                    .or_else(|| {
                        list.iter()
                            .find(|t| !t.is_pinned && Self::tab_matches_group_filter(t, next_filter.as_deref()))
                            .map(|t| t.id.clone())
                    })
                    .or_else(|| {
                        list.iter()
                            .find(|t| Self::tab_matches_group_filter(t, next_filter.as_deref()))
                            .map(|t| t.id.clone())
                    });
                chosen_active = picked;
            }
        }

        if let Some(ref next_id) = chosen_active {
            if let Ok(mut active) = self.active_tab_id.write() {
                *active = Some(next_id.clone());
            }
            if let Ok(mut list) = self.tabs.write() {
                if let Some(t) = list.iter_mut().find(|t| &t.id == next_id) {
                    t.last_active_unix = unix_now_secs();
                }
            }
        }

        self.bump_epoch();
        chosen_active
    }

    /// Creates a named Safari-style Tab Group. Either promotes an existing tab (or active tab)
    /// into the group, or opens a fresh starter New Tab inside it so no dead empty group exists.
    pub fn create_named_group(
        &self,
        title: &str,
        color: Option<&str>,
        use_tab_id: Option<&str>,
    ) -> Option<TabGroup> {
        let trimmed = title.trim();
        let chosen_color = color
            .filter(|c| ISLAND_COLORS.contains(c))
            .map(|c| c.to_string())
            .unwrap_or_else(|| self.pick_next_island_color());
        let label = if trimmed.is_empty() {
            let count = self.groups.read().map(|gs| gs.len()).unwrap_or(0);
            format!("Group {}", count + 1)
        } else {
            trimmed.to_string()
        };

        if let Some(tid) = use_tab_id {
            let created = self.create_group_from_tab(tid, Some(&label), Some(&chosen_color))?;
            if let Ok(mut ag) = self.active_group_id.write() {
                *ag = Some(created.id.clone());
            }
            if let Ok(mut active) = self.active_tab_id.write() {
                *active = Some(tid.to_string());
            }
            self.bump_epoch();
            return Some(created);
        }

        let is_incog_win = self.is_incognito_window.read().map(|v| *v).unwrap_or(false);
        let gid = Uuid::new_v4().to_string();
        let tab_id = Uuid::new_v4().to_string();
        let group = TabGroup {
            id: gid.clone(),
            title: label,
            color: chosen_color,
            collapsed: false,
        };
        let starter_tab = BrowserTab {
            id: tab_id.clone(),
            title: if is_incog_win { "Incognito Tab" } else { "New Tab" }.to_string(),
            url: "aurora://start".to_string(),
            favicon_url: None,
            is_loading: false,
            loading_progress: 0.0,
            is_pinned: false,
            can_go_back: false,
            can_go_forward: false,
            blocked_requests: 0,
            history: vec!["aurora://start".to_string()],
            history_index: 0,
            group_id: Some(gid.clone()),
            is_incognito: is_incog_win,
            is_muted: false,
            has_media: false,
            is_media_playing: false,
            is_pip: false,
            zoom_percent: 100,
            cef_history_anchor: None,
            cef_history_len: 0,
            is_sleeping: false,
            last_active_unix: unix_now_secs(),
        };
        if let (Ok(mut list), Ok(mut groups)) = (self.tabs.write(), self.groups.write()) {
            groups.push(group.clone());
            list.push(starter_tab);
            normalize_island_layout(&mut list, &mut groups);
        }
        if let Ok(mut active) = self.active_tab_id.write() {
            *active = Some(tab_id);
        }
        if let Ok(mut ag) = self.active_group_id.write() {
            *ag = Some(gid);
        }
        self.bump_epoch();
        Some(group)
    }

    /// Atomically reorders `tab_id` to `target_visible_index` inside the currently visible
    /// tab strip without leaking into hidden groups or misbehaving across collapsed islands.
    pub fn reorder_tab_in_visible_strip(&self, tab_id: &str, target_visible_index: usize) -> bool {
        let filter = self.active_group_id();
        let (Ok(mut list), Ok(mut groups)) = (self.tabs.write(), self.groups.write()) else {
            return false;
        };
        let visible_indices: Vec<usize> = list
            .iter()
            .enumerate()
            .filter(|(_, t)| Self::tab_matches_group_filter(t, filter.as_deref()))
            .map(|(i, _)| i)
            .collect();
        if visible_indices.len() <= 1 {
            return false;
        }
        let Some(src_vis_pos) = visible_indices.iter().position(|&i| list[i].id == tab_id) else {
            return false;
        };
        let src_real_idx = visible_indices[src_vis_pos];
        let is_pinned = list[src_real_idx].is_pinned;

        let pinned_vis_count = visible_indices.iter().filter(|&&i| list[i].is_pinned).count();
        let clamped_vis_target = if is_pinned {
            target_visible_index.min(pinned_vis_count.saturating_sub(1))
        } else {
            target_visible_index
                .max(pinned_vis_count)
                .min(visible_indices.len().saturating_sub(1))
        };
        if clamped_vis_target == src_vis_pos {
            return false;
        }

        // In All Tabs view, dropping an unpinned tab onto a tab belonging to a group inherits
        // that target group seamlessly; in focused group view, keep the group unchanged.
        let target_real_idx = visible_indices[clamped_vis_target];
        let mut item = list.remove(src_real_idx);
        let adjusted_target = if src_real_idx < target_real_idx {
            target_real_idx - 1
        } else {
            target_real_idx
        };
        if !is_pinned && filter.is_none() {
            let neighbor_gid = list
                .get(adjusted_target)
                .and_then(|t| t.group_id.clone());
            item.group_id = neighbor_gid;
        }
        let insert_idx = if src_real_idx < target_real_idx {
            (adjusted_target + 1).min(list.len())
        } else {
            adjusted_target.min(list.len())
        };
        list.insert(insert_idx, item);
        normalize_island_layout(&mut list, &mut groups);
        self.bump_epoch();
        true
    }

    pub fn add_tab_to_group(&self, tab_id: &str, group_id: &str) -> bool {
        let (Ok(mut list), Ok(mut groups)) = (self.tabs.write(), self.groups.write()) else {
            return false;
        };
        if !groups.iter().any(|g| g.id == group_id) {
            return false;
        }
        let Some(pos) = list.iter().position(|t| t.id == tab_id) else {
            return false;
        };
        list[pos].is_pinned = false;
        list[pos].group_id = Some(group_id.to_string());
        if let Some(g) = groups.iter_mut().find(|g| g.id == group_id) {
            g.collapsed = false;
        }
        normalize_island_layout(&mut list, &mut groups);
        self.bump_epoch();
        true
    }

    pub fn remove_tab_from_group(&self, tab_id: &str) -> bool {
        let (Ok(mut list), Ok(mut groups)) = (self.tabs.write(), self.groups.write()) else {
            return false;
        };
        let Some(pos) = list.iter().position(|t| t.id == tab_id) else {
            return false;
        };
        let Some(old_gid) = list[pos].group_id.take() else {
            return false;
        };
        // Place detached tab immediately after the end of its former island.
        let mut tab = list.remove(pos);
        tab.group_id = None;
        let after_island = list
            .iter()
            .rposition(|t| t.group_id.as_deref() == Some(old_gid.as_str()))
            .map(|p| p + 1)
            .unwrap_or(pos)
            .min(list.len());
        list.insert(after_island, tab);
        normalize_island_layout(&mut list, &mut groups);
        drop(list);
        drop(groups);
        self.normalize_active_group();
        self.bump_epoch();
        true
    }

    pub fn rename_group(&self, group_id: &str, new_title: &str) -> bool {
        let Ok(mut groups) = self.groups.write() else {
            return false;
        };
        let Some(group) = groups.iter_mut().find(|g| g.id == group_id) else {
            return false;
        };
        let trimmed = new_title.trim();
        group.title = if trimmed.is_empty() {
            "Island".to_string()
        } else {
            trimmed.to_string()
        };
        self.bump_epoch();
        true
    }

    pub fn set_group_color(&self, group_id: &str, color: &str) -> bool {
        if !ISLAND_COLORS.contains(&color) {
            return false;
        }
        let Ok(mut groups) = self.groups.write() else {
            return false;
        };
        let Some(group) = groups.iter_mut().find(|g| g.id == group_id) else {
            return false;
        };
        group.color = color.to_string();
        self.bump_epoch();
        true
    }

    pub fn toggle_group_collapsed(&self, group_id: &str) -> Option<bool> {
        let (now_collapsed, collapsed_ids) = {
            let mut groups = self.groups.write().ok()?;
            let group = groups.iter_mut().find(|g| g.id == group_id)?;
            group.collapsed = !group.collapsed;
            let now_collapsed = group.collapsed;
            let collapsed_ids: HashSet<String> = groups
                .iter()
                .filter(|g| g.collapsed)
                .map(|g| g.id.clone())
                .collect();
            (now_collapsed, collapsed_ids)
        };

        let list = self.tabs.read().ok()?;
        // If collapsing the island that owns the active tab, switch active to another visible (non-collapsed) tab if available.
        if now_collapsed {
            let active_id = self.active_tab_id.read().ok().and_then(|a| a.clone());
            let active_in_group = active_id
                .as_deref()
                .map(|aid| {
                    list.iter()
                        .any(|t| t.id == aid && t.group_id.as_deref() == Some(group_id))
                })
                .unwrap_or(false);
            if active_in_group {
                if let Some(other) = list.iter().find(|t| {
                    t.group_id.as_deref() != Some(group_id)
                        && !t
                            .group_id
                            .as_deref()
                            .map(|gid| collapsed_ids.contains(gid))
                            .unwrap_or(false)
                }) {
                    if let Ok(mut active) = self.active_tab_id.write() {
                        *active = Some(other.id.clone());
                    }
                }
            }
        } else if self.active_tab_id.read().ok().and_then(|a| a.clone()).is_none() {
            if let Some(first_in_group) = list.iter().find(|t| t.group_id.as_deref() == Some(group_id)) {
                if let Ok(mut active) = self.active_tab_id.write() {
                    *active = Some(first_in_group.id.clone());
                }
            }
        }
        self.bump_epoch();
        Some(now_collapsed)
    }

    pub fn ungroup(&self, group_id: &str) -> bool {
        let (Ok(mut list), Ok(mut groups)) = (self.tabs.write(), self.groups.write()) else {
            return false;
        };
        let mut changed = false;
        for t in list.iter_mut() {
            if t.group_id.as_deref() == Some(group_id) {
                t.group_id = None;
                changed = true;
            }
        }
        groups.retain(|g| g.id != group_id);
        normalize_island_layout(&mut list, &mut groups);
        drop(list);
        drop(groups);
        self.normalize_active_group();
        if changed {
            self.bump_epoch();
        }
        changed
    }

    pub fn close_group(&self, group_id: &str) -> Vec<String> {
        let is_incog_win = self.is_incognito_window.read().map(|v| *v).unwrap_or(false);
        let mut closed_ids = Vec::new();
        let mut closed_snaps = Vec::new();
        let groups_snap = self.groups.read().map(|g| g.clone()).unwrap_or_default();
        if let (Ok(mut list), Ok(mut groups)) = (self.tabs.write(), self.groups.write()) {
            let mut remaining = Vec::new();
            for t in list.drain(..) {
                if t.group_id.as_deref() == Some(group_id) {
                    closed_ids.push(t.id.clone());
                    closed_snaps.push(t);
                } else {
                    remaining.push(t);
                }
            }
            if remaining.is_empty() {
                // Keep at least one New Tab so the window never exits on closing last group.
                let fresh_id = Uuid::new_v4().to_string();
                remaining.push(BrowserTab {
                    id: fresh_id.clone(),
                    title: if is_incog_win { "Incognito Tab" } else { "New Tab" }.to_string(),
                    url: "aurora://start".to_string(),
                    favicon_url: None,
                    is_loading: false,
                    loading_progress: 0.0,
                    is_pinned: false,
                    can_go_back: false,
                    can_go_forward: false,
                    blocked_requests: 0,
                    history: vec!["aurora://start".to_string()],
                    history_index: 0,
                    group_id: None,
                    is_incognito: is_incog_win,
                    is_muted: false,
                    has_media: false,
                    is_media_playing: false,
                    is_pip: false,
                    zoom_percent: 100,
                    cef_history_anchor: None,
                    cef_history_len: 0,
                    is_sleeping: false,
                    last_active_unix: unix_now_secs(),
                });
                if let Ok(mut active) = self.active_tab_id.write() {
                    *active = Some(fresh_id);
                }
            } else if let Ok(mut active) = self.active_tab_id.write() {
                if active
                    .as_ref()
                    .map(|aid| closed_ids.iter().any(|c| c == aid))
                    .unwrap_or(true)
                {
                    let collapsed_ids: HashSet<String> = groups
                        .iter()
                        .filter(|g| g.id != group_id && g.collapsed)
                        .map(|g| g.id.clone())
                        .collect();
                    *active = remaining
                        .iter()
                        .find(|t| {
                            !t.group_id
                                .as_deref()
                                .map(|gid| collapsed_ids.contains(gid))
                                .unwrap_or(false)
                        })
                        .or_else(|| remaining.first())
                        .map(|t| t.id.clone());
                }
            }
            *list = remaining;
            groups.retain(|g| g.id != group_id);
            normalize_island_layout(&mut list, &mut groups);
        }
        for t in closed_snaps {
            self.record_closed_tab(&t, &groups_snap);
        }
        self.normalize_active_group();
        if !closed_ids.is_empty() {
            self.bump_epoch();
        }
        closed_ids
    }

    pub fn open_new_tab_in_group(&self, group_id: &str, url: &str) -> Option<BrowserTab> {
        let exists = self
            .groups
            .read()
            .map(|gs| gs.iter().any(|g| g.id == group_id))
            .unwrap_or(false);
        if !exists {
            return None;
        }
        Some(self.open_tab_with_group(url, None, Some(group_id.to_string())))
    }

    pub fn auto_group_by_domain(&self) -> usize {
        self.auto_group_by_domain_detailed().0
    }

    pub fn auto_group_by_domain_detailed(&self) -> (usize, usize) {
        let (Ok(mut list), Ok(mut groups)) = (self.tabs.write(), self.groups.write()) else {
            return (0, 0);
        };
        let mut by_host: HashMap<String, Vec<usize>> = HashMap::new();
        for (idx, t) in list.iter().enumerate() {
            if t.is_pinned || t.group_id.is_some() {
                continue;
            }
            if let Some(host) = extract_host_for_grouping(&t.url) {
                by_host.entry(host).or_default().push(idx);
            }
        }
        let mut created_groups = 0usize;
        let mut grouped_tabs = 0usize;
        for (host, indices) in by_host {
            let label = {
                let base = host.split('.').next().unwrap_or(&host);
                let mut chars = base.chars();
                match chars.next() {
                    Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                    None => host.clone(),
                }
            };
            let existing_gid = groups
                .iter()
                .find(|g| g.title.eq_ignore_ascii_case(&label))
                .map(|g| g.id.clone());
            let gid = if let Some(eid) = existing_gid {
                eid
            } else {
                if indices.len() < 2 {
                    continue;
                }
                let new_gid = Uuid::new_v4().to_string();
                let color = self.pick_next_island_color();
                groups.push(TabGroup {
                    id: new_gid.clone(),
                    title: label,
                    color,
                    collapsed: false,
                });
                created_groups += 1;
                new_gid
            };
            for idx in indices {
                list[idx].group_id = Some(gid.clone());
                grouped_tabs += 1;
            }
        }
        if created_groups > 0 || grouped_tabs > 0 {
            normalize_island_layout(&mut list, &mut groups);
            self.bump_epoch();
        }
        (created_groups, grouped_tabs)
    }

    pub fn can_move_left(&self, tab_id: &str) -> bool {
        let Ok(list) = self.tabs.read() else {
            return false;
        };
        let Some(pos) = list.iter().position(|t| t.id == tab_id) else {
            return false;
        };
        if pos == 0 {
            return false;
        }
        let cur = &list[pos];
        let prev = &list[pos - 1];
        cur.is_pinned == prev.is_pinned
    }

    pub fn can_move_right(&self, tab_id: &str) -> bool {
        let Ok(list) = self.tabs.read() else {
            return false;
        };
        let Some(pos) = list.iter().position(|t| t.id == tab_id) else {
            return false;
        };
        if pos + 1 >= list.len() {
            return false;
        }
        let cur = &list[pos];
        let next = &list[pos + 1];
        cur.is_pinned == next.is_pinned
    }

    pub fn move_tab_left(&self, tab_id: &str) -> bool {
        let (Ok(mut list), Ok(mut groups)) = (self.tabs.write(), self.groups.write()) else {
            return false;
        };
        let Some(pos) = list.iter().position(|t| t.id == tab_id) else {
            return false;
        };
        if pos == 0 || list[pos].is_pinned != list[pos - 1].is_pinned {
            return false;
        }
        let cur_gid = list[pos].group_id.clone();
        let prev_gid = list[pos - 1].group_id.clone();
        if cur_gid == prev_gid {
            list.swap(pos, pos - 1);
            self.bump_epoch();
            return true;
        }
        let collapsed_groups: HashSet<String> = groups
            .iter()
            .filter(|g| g.collapsed)
            .map(|g| g.id.clone())
            .collect();
        // Moving into an expanded island or cleanly jumping over a collapsed island:
        if let (None, Some(pgid)) = (&cur_gid, &prev_gid) {
            if collapsed_groups.contains(pgid) {
                let prev_start = list
                    .iter()
                    .position(|t| t.group_id.as_deref() == Some(pgid.as_str()))
                    .unwrap_or(pos - 1);
                let item = list.remove(pos);
                let insert_idx = prev_start.min(list.len());
                list.insert(insert_idx, item);
            } else {
                list[pos].group_id = Some(pgid.clone());
            }
            normalize_island_layout(&mut list, &mut groups);
            self.bump_epoch();
            return true;
        }
        // Moving out of the current island at its left boundary (even when adjacent to another island):
        if let Some(gid) = cur_gid {
            let island_start = list
                .iter()
                .position(|t| t.group_id.as_deref() == Some(gid.as_str()))
                .unwrap_or(pos);
            if pos == island_start {
                let mut item = list.remove(pos);
                item.group_id = None;
                let insert_idx = island_start.min(list.len());
                list.insert(insert_idx, item);
                normalize_island_layout(&mut list, &mut groups);
                self.bump_epoch();
                return true;
            }
        }
        list.swap(pos, pos - 1);
        normalize_island_layout(&mut list, &mut groups);
        self.bump_epoch();
        true
    }

    pub fn move_tab_right(&self, tab_id: &str) -> bool {
        let (Ok(mut list), Ok(mut groups)) = (self.tabs.write(), self.groups.write()) else {
            return false;
        };
        let Some(pos) = list.iter().position(|t| t.id == tab_id) else {
            return false;
        };
        if pos + 1 >= list.len() || list[pos].is_pinned != list[pos + 1].is_pinned {
            return false;
        }
        let cur_gid = list[pos].group_id.clone();
        let next_gid = list[pos + 1].group_id.clone();
        if cur_gid == next_gid {
            list.swap(pos, pos + 1);
            self.bump_epoch();
            return true;
        }
        let collapsed_groups: HashSet<String> = groups
            .iter()
            .filter(|g| g.collapsed)
            .map(|g| g.id.clone())
            .collect();
        // Moving into an expanded island or cleanly jumping over a collapsed island:
        if let (None, Some(ngid)) = (&cur_gid, &next_gid) {
            if collapsed_groups.contains(ngid) {
                let item = list.remove(pos);
                let next_end = list
                    .iter()
                    .rposition(|t| t.group_id.as_deref() == Some(ngid.as_str()))
                    .map(|p| p + 1)
                    .unwrap_or(pos);
                let insert_idx = next_end.min(list.len());
                list.insert(insert_idx, item);
            } else {
                list[pos].group_id = Some(ngid.clone());
            }
            normalize_island_layout(&mut list, &mut groups);
            self.bump_epoch();
            return true;
        }
        // Moving out of the current island at its right boundary (even when adjacent to another island):
        if let Some(gid) = cur_gid {
            let island_end = list
                .iter()
                .rposition(|t| t.group_id.as_deref() == Some(gid.as_str()))
                .unwrap_or(pos);
            if pos == island_end {
                let mut item = list.remove(pos);
                item.group_id = None;
                let insert_idx = island_end.min(list.len());
                list.insert(insert_idx, item);
                normalize_island_layout(&mut list, &mut groups);
                self.bump_epoch();
                return true;
            }
        }
        list.swap(pos, pos + 1);
        normalize_island_layout(&mut list, &mut groups);
        self.bump_epoch();
        true
    }

    pub fn move_tab_by_slots(&self, tab_id: &str, delta_slots: isize) -> bool {
        if delta_slots == 0 {
            return false;
        }
        let mut moved = false;
        let steps = delta_slots.unsigned_abs().min(32);
        for _ in 0..steps {
            let ok = if delta_slots < 0 {
                self.move_tab_left(tab_id)
            } else {
                self.move_tab_right(tab_id)
            };
            if ok {
                moved = true;
            } else {
                break;
            }
        }
        moved
    }

    pub fn move_group_left(&self, group_id: &str) -> bool {
        let (Ok(mut list), Ok(mut groups)) = (self.tabs.write(), self.groups.write()) else {
            return false;
        };
        let Some(start) = list
            .iter()
            .position(|t| t.group_id.as_deref() == Some(group_id))
        else {
            return false;
        };
        let Some(end) = list
            .iter()
            .rposition(|t| t.group_id.as_deref() == Some(group_id))
        else {
            return false;
        };
        if start == 0 || list[start - 1].is_pinned {
            return false;
        }
        let block: Vec<BrowserTab> = list.drain(start..=end).collect();
        let insert_at = if let Some(prev_gid) = list[start - 1].group_id.clone() {
            list.iter()
                .position(|t| t.group_id.as_deref() == Some(prev_gid.as_str()))
                .unwrap_or(start - 1)
        } else {
            start - 1
        };
        for (offset, tab) in block.into_iter().enumerate() {
            list.insert(insert_at + offset, tab);
        }
        normalize_island_layout(&mut list, &mut groups);
        self.bump_epoch();
        true
    }

    pub fn move_group_right(&self, group_id: &str) -> bool {
        let (Ok(mut list), Ok(mut groups)) = (self.tabs.write(), self.groups.write()) else {
            return false;
        };
        let Some(start) = list
            .iter()
            .position(|t| t.group_id.as_deref() == Some(group_id))
        else {
            return false;
        };
        let Some(end) = list
            .iter()
            .rposition(|t| t.group_id.as_deref() == Some(group_id))
        else {
            return false;
        };
        if end + 1 >= list.len() {
            return false;
        }
        let block: Vec<BrowserTab> = list.drain(start..=end).collect();
        // After draining start..=end, the next item sits at `start`.
        let insert_at = if let Some(next_gid) = list[start].group_id.clone() {
            list.iter()
                .rposition(|t| t.group_id.as_deref() == Some(next_gid.as_str()))
                .map(|p| p + 1)
                .unwrap_or(start + 1)
        } else {
            start + 1
        };
        for (offset, tab) in block.into_iter().enumerate() {
            let idx = (insert_at + offset).min(list.len());
            list.insert(idx, tab);
        }
        normalize_island_layout(&mut list, &mut groups);
        self.bump_epoch();
        true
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
        let next_gid = next.group_id.clone();
        let next_clone = next.clone();
        drop(list);
        if let Some(gid) = next_gid {
            if let Ok(mut groups) = self.groups.write() {
                if let Some(g) = groups.iter_mut().find(|g| g.id == gid) {
                    g.collapsed = false;
                }
            }
        }
        if let Ok(mut list) = self.tabs.write() {
            if let Some(t) = list.iter_mut().find(|t| t.id == next_id) {
                t.last_active_unix = unix_now_secs();
                if t.is_sleeping {
                    t.is_sleeping = false;
                    t.is_loading = !t.url.starts_with("aurora://");
                    t.loading_progress = if t.is_loading { 0.08 } else { 0.0 };
                }
            }
        }
        if let Ok(mut active) = self.active_tab_id.write() {
            *active = Some(next_id);
        }
        self.bump_epoch();
        Some(next_clone)
    }

    pub fn navigate_active(&self, raw_input: &str) -> Option<BrowserTab> {
        let engine = self.get_default_search_engine();
        let target = normalize_omnibox_input_with_engine(raw_input, &engine);
        let active_id = self.active_tab_id.read().ok()?.clone()?;
        let mut list = self.tabs.write().ok()?;
        let tab = list.iter_mut().find(|t| t.id == active_id)?;
        let prev_url = tab.url.clone();
        let prev_host = derive_tab_title(&prev_url);
        let next_host = derive_tab_title(&target);
        if tab.url != target {
            tab.history.truncate(tab.history_index + 1);
            tab.history.push(target.clone());
            tab.history_index = tab.history.len() - 1;
        }
        if target.starts_with("aurora://") {
            tab.cef_history_anchor = None;
            tab.cef_history_len = 0;
        } else if prev_url.starts_with("aurora://") || tab.cef_history_anchor.is_none() {
            tab.cef_history_anchor = Some(tab.history_index);
            tab.cef_history_len = 1;
        } else {
            let anchor = tab.cef_history_anchor.unwrap_or(tab.history_index).min(tab.history_index);
            tab.cef_history_anchor = Some(anchor);
            tab.cef_history_len = tab.history_index.saturating_sub(anchor) + 1;
        }
        if target == "aurora://start" || prev_host != next_host {
            tab.favicon_url = None;
        }
        tab.url = target.clone();
        tab.title = derive_tab_title(&target);
        tab.is_sleeping = false;
        tab.last_active_unix = unix_now_secs();
        tab.is_loading = !target.starts_with("aurora://");
        tab.loading_progress = if tab.is_loading { 0.08 } else { 0.0 };
        tab.can_go_back = tab.history_index > 0;
        tab.can_go_forward = tab.history_index + 1 < tab.history.len();
        self.bump_epoch();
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
        let mut target_gid: Option<String> = None;
        if let Ok(list) = self.tabs.read() {
            if let Some(t) = list.iter().find(|t| t.id == tab_id) {
                target_gid = t.group_id.clone();
            } else {
                return;
            }
        }
        if let Some(ref gid) = target_gid {
            if let Ok(mut groups) = self.groups.write() {
                if let Some(g) = groups.iter_mut().find(|g| g.id == *gid) {
                    g.collapsed = false;
                }
            }
        }
        if let Ok(mut map) = self.per_group_last_tab.write() {
            let key = target_gid
                .clone()
                .unwrap_or_else(|| UNGROUPED_FILTER_ID.to_string());
            map.insert(key, tab_id.to_string());
        }
        if let Ok(mut list) = self.tabs.write() {
            if let Some(t) = list.iter_mut().find(|t| t.id == tab_id) {
                t.last_active_unix = unix_now_secs();
                if t.is_sleeping {
                    t.is_sleeping = false;
                    t.is_loading = !t.url.starts_with("aurora://");
                    t.loading_progress = if t.is_loading { 0.08 } else { 0.0 };
                    self.bump_epoch();
                }
            }
        }
        if let Ok(mut active) = self.active_tab_id.write() {
            if active.as_deref() != Some(tab_id) {
                *active = Some(tab_id.to_string());
                self.bump_epoch();
            }
        }
    }

    pub fn go_back(&self) -> Option<BrowserTab> {
        let active_id = self.active_tab_id.read().ok()?.clone()?;
        let mut list = self.tabs.write().ok()?;
        let tab = list.iter_mut().find(|t| t.id == active_id)?;
        if tab.history_index == 0 || tab.history.is_empty() {
            return Some(tab.clone());
        }
        let old_url = tab.url.clone();
        tab.history_index = (tab.history_index - 1).min(tab.history.len() - 1);
        let url = tab.history[tab.history_index].clone();
        if url == "aurora://start" || derive_tab_title(&old_url) != derive_tab_title(&url) {
            tab.favicon_url = None;
        }
        tab.url = url.clone();
        tab.title = derive_tab_title(&url);
        tab.is_loading = !url.starts_with("aurora://");
        tab.loading_progress = if tab.is_loading { 0.08 } else { 0.0 };
        tab.can_go_back = tab.history_index > 0;
        tab.can_go_forward = tab.history_index + 1 < tab.history.len();
        self.bump_epoch();
        Some(tab.clone())
    }

    pub fn go_forward(&self) -> Option<BrowserTab> {
        let active_id = self.active_tab_id.read().ok()?.clone()?;
        let mut list = self.tabs.write().ok()?;
        let tab = list.iter_mut().find(|t| t.id == active_id)?;
        if tab.history_index + 1 >= tab.history.len() {
            return Some(tab.clone());
        }
        let old_url = tab.url.clone();
        tab.history_index += 1;
        let url = tab.history[tab.history_index].clone();
        if url == "aurora://start" || derive_tab_title(&old_url) != derive_tab_title(&url) {
            tab.favicon_url = None;
        }
        tab.url = url.clone();
        tab.title = derive_tab_title(&url);
        tab.is_loading = !url.starts_with("aurora://");
        tab.loading_progress = if tab.is_loading { 0.08 } else { 0.0 };
        tab.can_go_back = tab.history_index > 0;
        tab.can_go_forward = tab.history_index + 1 < tab.history.len();
        self.bump_epoch();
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
                tab.loading_progress = if loading { 0.08 } else { 0.0 };
                self.bump_epoch();
            }
        }
    }

    pub fn set_tab_zoom_percent(&self, tab_id: &str, zoom_percent: i32) -> bool {
        let clamped = zoom_percent.clamp(25, 500);
        let Ok(mut list) = self.tabs.write() else {
            return false;
        };
        let Some(tab) = list.iter_mut().find(|t| t.id == tab_id) else {
            return false;
        };
        if tab.zoom_percent != clamped {
            tab.zoom_percent = clamped;
            true
        } else {
            false
        }
    }

    pub fn reset_cef_anchor(&self, tab_id: &str) {
        if let Ok(mut list) = self.tabs.write() {
            if let Some(tab) = list.iter_mut().find(|t| t.id == tab_id) {
                if tab.url.starts_with("aurora://") {
                    tab.cef_history_anchor = None;
                    tab.cef_history_len = 0;
                } else {
                    tab.cef_history_anchor = Some(tab.history_index);
                    tab.cef_history_len = 1;
                }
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
        loading_progress: Option<f32>,
        cef_can_go_back: bool,
        cef_can_go_forward: bool,
        nav_history: Option<(Vec<String>, usize)>,
    ) -> bool {
        let Ok(mut list) = self.tabs.write() else {
            return false;
        };
        let Some(tab) = list.iter_mut().find(|t| t.id == tab_id) else {
            return false;
        };
        if tab.url.starts_with("aurora://") {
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
        if let Some((entries, cur_idx)) = nav_history {
            if !entries.is_empty() && cur_idx < entries.len() {
                let anchor = tab
                    .cef_history_anchor
                    .unwrap_or(tab.history_index)
                    .min(tab.history_index)
                    .min(tab.history.len());
                let old_len = tab.cef_history_len.max(1);
                let old_end = anchor.saturating_add(old_len).min(tab.history.len());
                let same_len = old_end.saturating_sub(anchor) == entries.len();
                let same_slice =
                    same_len && anchor <= old_end && tab.history[anchor..old_end] == entries[..];
                if !same_slice {
                    if same_len
                        && entries.len() == 1
                        && tab.history_index == anchor
                        && anchor < tab.history.len()
                    {
                        tab.history[anchor] = entries[0].clone();
                    } else if entries.len() > old_len {
                        tab.history.truncate(anchor);
                        tab.history.extend(entries.iter().cloned());
                    } else if anchor <= old_end {
                        tab.history.splice(anchor..old_end, entries.iter().cloned());
                    }
                    changed = true;
                }
                tab.cef_history_anchor = Some(anchor);
                tab.cef_history_len = entries.len();
                let next_idx = (anchor + cur_idx).min(tab.history.len().saturating_sub(1));
                if tab.history_index != next_idx {
                    tab.history_index = next_idx;
                    changed = true;
                }
                if let Some(cur_u) = tab.history.get(tab.history_index).cloned() {
                    let trimmed = cur_u.trim();
                    if !trimmed.is_empty() && !trimmed.starts_with("about:") && tab.url != trimmed {
                        if derive_tab_title(&tab.url) != derive_tab_title(trimmed) {
                            tab.favicon_url = None;
                        }
                        tab.url = trimmed.to_string();
                        changed = true;
                    }
                }
            }
        } else if let Some(new_url) = url {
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
                if loading && tab.loading_progress < 0.05 {
                    tab.loading_progress = 0.08;
                } else if !loading {
                    tab.loading_progress = 1.0;
                }
                changed = true;
            }
        }
        if let Some(prog) = loading_progress {
            let clamped = prog.clamp(0.0, 1.0);
            if (tab.loading_progress - clamped).abs() > 0.015 {
                tab.loading_progress = clamped;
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
        if changed {
            self.bump_epoch();
        }
        changed
    }

    pub fn suggest_omnibox(
        &self,
        raw_query: &str,
        bookmarks: &[BookmarkEntry],
        history: &[HistoryEntry],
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
                let key = canonical_history_url(&bm.url);
                if !key.is_empty() && seen_urls.insert(key) {
                    out.push(OmniboxSuggestion {
                        title: clean_history_title(&bm.title, &bm.url),
                        url: bm.url.clone(),
                        kind: "bookmark",
                        badge: String::new(),
                    });
                }
            }
            if out.len() >= 3 {
                break;
            }
        }

        let mut tab_hits = 0usize;
        if let Ok(list) = self.tabs.read() {
            for tab in list.iter() {
                if is_internal_url(&tab.url) || !is_recordable_history_url(&tab.url) {
                    continue;
                }
                if tab.title.to_ascii_lowercase().contains(&q)
                    || tab.url.to_ascii_lowercase().contains(&q)
                {
                    let key = canonical_history_url(&tab.url);
                    if !key.is_empty() && seen_urls.insert(key) {
                        out.push(OmniboxSuggestion {
                            title: clean_history_title(&tab.title, &tab.url),
                            url: tab.url.clone(),
                            kind: "tab",
                            badge: String::new(),
                        });
                        tab_hits += 1;
                    }
                }
                if tab_hits >= 2 {
                    break;
                }
            }
        }

        let mut history_matches: Vec<&HistoryEntry> = history
            .iter()
            .filter(|h| {
                is_recordable_history_url(&h.url)
                    && (h.title.to_ascii_lowercase().contains(&q)
                        || h.url.to_ascii_lowercase().contains(&q))
            })
            .collect();
        history_matches.sort_by(|a, b| {
            let a_prefix = a.title.to_ascii_lowercase().starts_with(&q)
                || a.url
                    .trim_start_matches("https://")
                    .trim_start_matches("http://")
                    .trim_start_matches("www.")
                    .to_ascii_lowercase()
                    .starts_with(&q);
            let b_prefix = b.title.to_ascii_lowercase().starts_with(&q)
                || b.url
                    .trim_start_matches("https://")
                    .trim_start_matches("http://")
                    .trim_start_matches("www.")
                    .to_ascii_lowercase()
                    .starts_with(&q);
            b_prefix
                .cmp(&a_prefix)
                .then_with(|| b.visit_count.cmp(&a.visit_count))
                .then_with(|| b.visited_at_unix.cmp(&a.visited_at_unix))
        });
        let mut hist_hits = 0usize;
        for h in history_matches {
            let key = canonical_history_url(&h.url);
            if !key.is_empty() && seen_urls.insert(key) {
                out.push(OmniboxSuggestion {
                    title: clean_history_title(&h.title, &h.url),
                    url: h.url.clone(),
                    kind: "history",
                    badge: String::new(),
                });
                hist_hits += 1;
            }
            if hist_hits >= 6 || out.len() >= 8 {
                break;
            }
        }

        let engine = self.get_default_search_engine();
        let trimmed_raw = raw_query.trim();
        let normalized = normalize_omnibox_input_with_engine(trimmed_raw, &engine);
        let dedup_key = canonical_history_url(&normalized);
        let already_seen = !dedup_key.is_empty() && seen_urls.contains(&dedup_key);
        if normalized != internal_url("start") && !already_seen {
            let lower_raw = trimmed_raw.to_ascii_lowercase();
            let is_direct_url = lower_raw.starts_with("http://")
                || lower_raw.starts_with("https://")
                || lower_raw.starts_with(INTERNAL_SCHEME_PREFIX)
                || lower_raw.starts_with("localhost")
                || lower_raw.starts_with("127.0.0.1")
                || lower_raw.starts_with("[::1]")
                || (trimmed_raw.contains('.') && !trimmed_raw.contains(' ') && !trimmed_raw.ends_with('.'));
            out.push(OmniboxSuggestion {
                title: trimmed_raw.to_string(),
                url: normalized,
                kind: if is_direct_url { "page" } else { "search" },
                badge: String::new(),
            });
        }
        out.truncate(8);
        out
    }

    pub fn recent_history_suggestions(&self, history: &[HistoryEntry], limit: usize) -> Vec<OmniboxSuggestion> {
        let mut out = Vec::new();
        for h in history.iter().take(limit) {
            out.push(OmniboxSuggestion {
                title: h.title.clone(),
                url: h.url.clone(),
                kind: "history",
                badge: String::new(),
            });
        }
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
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(&internal_url("start")) {
        return internal_url("start");
    }
    let lowered = trimmed.trim_end_matches('/').to_ascii_lowercase();
    if let Some(slug) = lowered.strip_prefix(INTERNAL_SCHEME_PREFIX) {
        return match slug {
            "extensions/store" | "store" => internal_url("store"),
            "extensions" => internal_url("extensions"),
            "passwords" | "password-manager" => internal_url("passwords"),
            "autofill" | "wallet" | "cards" | "addresses" => internal_url("autofill"),
            "settings" => internal_url("settings"),
            "site-data" | "sitedata" | "cookies" | "settings/content/all" => internal_url("site-data"),
            "history" => internal_url("history"),
            "bookmarks" | "favorites" => internal_url("bookmarks"),
            "downloads" => internal_url("downloads"),
            "tasks" | "task-manager" => internal_url("tasks"),
            "customize" => internal_url("customize"),
            "start" | "newtab" => internal_url("start"),
            _ => internal_url(slug),
        };
    }
    if let Some(slug) = lowered
        .strip_prefix("edge://")
        .or_else(|| lowered.strip_prefix("chrome://"))
    {
        match slug {
            "extensions" => return internal_url("extensions"),
            "extensions/store" => return internal_url("store"),
            "passwords" | "password-manager" => return internal_url("passwords"),
            "autofill" | "wallet" | "cards" | "addresses" => return internal_url("autofill"),
            "settings" => return internal_url("settings"),
            "site-data" | "sitedata" | "cookies" | "settings/content/all" => {
                return internal_url("site-data")
            }
            "history" => return internal_url("history"),
            "favorites" | "bookmarks" => return internal_url("bookmarks"),
            "downloads" => return internal_url("downloads"),
            "tasks" | "task-manager" => return internal_url("tasks"),
            "customize" => return internal_url("customize"),
            "newtab" => return internal_url("start"),
            _ => {}
        }
    }
    let trimmed_lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = trimmed_lower
        .strip_prefix("http://")
        .map(|_| &trimmed[7..])
    {
        return format!("http://{}", rest);
    }
    if let Some(rest) = trimmed_lower
        .strip_prefix("https://")
        .map(|_| &trimmed[8..])
    {
        return format!("https://{}", rest);
    }
    if is_internal_url(&trimmed_lower) {
        return trimmed_lower;
    }
    if trimmed_lower.starts_with("chrome://") {
        return trimmed.to_string();
    }
    if trimmed_lower == "localhost"
        || trimmed_lower.starts_with("localhost:")
        || trimmed_lower.starts_with("localhost/")
        || trimmed_lower == "127.0.0.1"
        || trimmed_lower.starts_with("127.0.0.1:")
        || trimmed_lower.starts_with("127.0.0.1/")
        || trimmed_lower == "[::1]"
        || trimmed_lower.starts_with("[::1]:")
        || trimmed_lower.starts_with("[::1]/")
    {
        return format!("http://{}", trimmed);
    }
    if trimmed.contains('.') && !trimmed.contains(' ') && !trimmed.ends_with('.') && !trimmed.starts_with('.') {
        return format!("https://{}", trimmed);
    }
    let encoded = encode_query_component(trimmed);
    match engine {
        "google" => format!("https://www.google.com/search?q={}", encoded),
        "bing" => format!("https://www.bing.com/search?q={}", encoded),
        "brave" => format!("https://search.brave.com/search?q={}", encoded),
        "ecosia" => format!("https://www.ecosia.org/search?q={}", encoded),
        "startpage" => format!("https://www.startpage.com/do/search?query={}", encoded),
        "kagi" => format!("https://kagi.com/search?q={}", encoded),
        "github" => format!("https://github.com/search?q={}", encoded),
        _ => format!("https://duckduckgo.com/?q={}", encoded),
    }
}

pub fn normalize_omnibox_input(input: &str) -> String {
    normalize_omnibox_input_with_engine(input, "duckduckgo")
}

pub fn derive_tab_title(url: &str) -> String {
    if let Some(slug) = url.strip_prefix(INTERNAL_SCHEME_PREFIX) {
        match slug {
            "start" => return "New Tab".to_string(),
            "extensions" => return "Extensions".to_string(),
            "store" => return "Extension Store".to_string(),
            "passwords" => return "Passwords".to_string(),
            "autofill" => return "Autofill Vault".to_string(),
            "settings" => return "Settings".to_string(),
            "site-data" => return "Site Data & Cookies".to_string(),
            "history" => return "History".to_string(),
            "bookmarks" => return "Bookmarks".to_string(),
            "downloads" => return "Downloads".to_string(),
            "tasks" => return "Task Manager".to_string(),
            "customize" => return "Customize Home".to_string(),
            _ => {}
        }
    }
    let _ = INTERNAL_SCHEME;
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
