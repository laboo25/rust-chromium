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

    pub fn export_netscape_html(&self) -> String {
        let entries = self.list();
        let mut out = String::from(
            "<!DOCTYPE NETSCAPE-Bookmark-file-1>\n\
             <!-- This is an automatically generated file.\n\
                  It will be read and overwritten.\n\
                  DO NOT EDIT! -->\n\
             <META HTTP-EQUIV=\"Content-Type\" CONTENT=\"text/html; charset=UTF-8\">\n\
             <TITLE>Bookmarks</TITLE>\n\
             <H1>Bookmarks</H1>\n\
             <DL><p>\n",
        );
        for b in entries {
            let href = escape_html_attr(&b.url);
            let title = escape_html_text(if b.title.trim().is_empty() {
                &b.url
            } else {
                &b.title
            });
            out.push_str(&format!(
                "    <DT><A HREF=\"{}\" ADD_DATE=\"{}\">{}</A>\n",
                href, b.created_at_unix, title
            ));
        }
        out.push_str("</DL><p>\n");
        out
    }

    pub fn import_netscape_html(&self, html: &str) -> usize {
        let mut parsed: Vec<(String, String, u64)> = Vec::new();
        let lower = html.to_ascii_lowercase();
        let mut pos = 0usize;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        while let Some(rel) = lower[pos..].find("<a ") {
            let a_start = pos + rel;
            let Some(gt_rel) = html[a_start..].find('>') else {
                break;
            };
            let tag_end = a_start + gt_rel;
            let attrs = &html[a_start + 3..tag_end];
            let attrs_lower = &lower[a_start + 3..tag_end];

            let href = attrs_lower
                .find("href=")
                .and_then(|idx| extract_html_attr(&attrs[idx + 5..]))
                .map(|v| unescape_html(&v));

            let add_date = attrs_lower
                .find("add_date=")
                .and_then(|idx| extract_html_attr(&attrs[idx + 9..]))
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(now);

            let body_start = tag_end + 1;
            let close_rel = lower[body_start..].find("</a>");
            let title = match close_rel {
                Some(cr) => unescape_html(html[body_start..body_start + cr].trim()),
                None => String::new(),
            };
            if let Some(url) = href {
                let u = url.trim().to_string();
                if u.starts_with("http://") || u.starts_with("https://") {
                    let final_title = if title.is_empty() { u.clone() } else { title };
                    parsed.push((u, final_title, add_date));
                }
            }
            pos = body_start;
        }

        self.merge_entries(parsed)
    }

    pub fn export_json(&self) -> Result<String, String> {
        let entries = self.list();
        serde_json::to_string_pretty(&entries).map_err(|e| e.to_string())
    }

    pub fn import_json(&self, raw: &str) -> Result<usize, String> {
        let entries: Vec<BookmarkEntry> =
            serde_json::from_str(raw).map_err(|e| format!("Invalid bookmark JSON: {}", e))?;
        let tuples = entries
            .into_iter()
            .filter(|b| b.url.starts_with("http://") || b.url.starts_with("https://"))
            .map(|b| (b.url, b.title, b.created_at_unix))
            .collect();
        Ok(self.merge_entries(tuples))
    }

    fn merge_entries(&self, incoming: Vec<(String, String, u64)>) -> usize {
        if incoming.is_empty() {
            return 0;
        }
        let mut added = 0usize;
        if let Ok(mut list) = self.bookmarks.write() {
            let mut existing: std::collections::HashSet<String> = list
                .iter()
                .map(|b| b.url.trim_end_matches('/').to_ascii_lowercase())
                .collect();
            for (url, title, ts) in incoming {
                let key = url.trim_end_matches('/').to_ascii_lowercase();
                if existing.insert(key) {
                    list.push(BookmarkEntry {
                        url,
                        title,
                        created_at_unix: ts,
                    });
                    added += 1;
                }
            }
        }
        if added > 0 {
            self.change_epoch.fetch_add(1, Ordering::Relaxed);
            let _ = self.persist();
        }
        added
    }

    fn persist(&self) -> Result<(), String> {
        let list = self.bookmarks.read().map_err(|_| "Bookmark lock poisoned")?;
        atomic_write_json_file(&self.storage_file, &*list)
    }
}

fn escape_html_attr(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn escape_html_text(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn unescape_html(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn extract_html_attr(rest: &str) -> Option<String> {
    let trimmed = rest.trim_start();
    if let Some(after) = trimmed.strip_prefix('"') {
        let end = after.find('"')?;
        Some(after[..end].to_string())
    } else if let Some(after) = trimmed.strip_prefix('\'') {
        let end = after.find('\'')?;
        Some(after[..end].to_string())
    } else {
        let end = trimmed
            .find(|c: char| c.is_whitespace() || c == '>')
            .unwrap_or(trimmed.len());
        Some(trimmed[..end].to_string())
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
