use serde::{Deserialize, Serialize};
use std::any::Any;
use std::collections::HashMap;
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::time::Duration;

use crate::registry::{BrowserModule, ModuleDescriptor, ModulePhase, ModuleRegistry, APP_VERSION};

const MAX_CRX_DOWNLOAD_BYTES: usize = 32 * 1024 * 1024;
const MAX_ZIP_UNCOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ZIP_ENTRY_COUNT: usize = 2000;
const CHROMIUM_CRX_PROD_VERSION: &str = "131.0.6778.0";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteStoreKind {
    ChromeWebStore,
    EdgeAddons,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtensionAction {
    pub default_popup: Option<String>,
    pub default_title: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContentScriptRule {
    pub matches: Vec<String>,
    pub js: Option<Vec<String>>,
    pub css: Option<Vec<String>>,
    pub run_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtensionManifest {
    pub manifest_version: u8,
    pub name: String,
    pub version: String,
    pub description: Option<String>,
    pub permissions: Option<Vec<String>>,
    pub host_permissions: Option<Vec<String>>,
    pub action: Option<ExtensionAction>,
    pub content_scripts: Option<Vec<ContentScriptRule>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoadedExtension {
    pub id: String,
    pub path: PathBuf,
    pub enabled: bool,
    pub manifest: ExtensionManifest,
    pub blocked_count: u64,
    pub from_store: bool,
    pub source_label: String,
}

#[derive(Debug, Clone)]
pub struct StoreExtensionPackage {
    pub id: &'static str,
    pub cws_id: Option<&'static str>,
    pub source_badge: &'static str,
    pub name: &'static str,
    pub author: &'static str,
    pub version: &'static str,
    pub category: &'static str,
    pub rating: &'static str,
    pub users_label: &'static str,
    pub accent_rgb: (u8, u8, u8),
    pub description: &'static str,
    pub permissions: &'static [&'static str],
    pub files: &'static [(&'static str, &'static str)],
}

const STORE_CATALOG: &[StoreExtensionPackage] = &[
    // Featured Live Chrome Web Store Extensions (fetched & unpacked via real CRX3)
    StoreExtensionPackage {
        id: "ddkjiahejlhfcafbddmgiahcphecmpfh",
        cws_id: Some("ddkjiahejlhfcafbddmgiahcphecmpfh"),
        source_badge: "Chrome Web Store",
        name: "uBlock Origin Lite",
        author: "Raymond Hill",
        version: "Web Store",
        category: "Privacy & Security",
        rating: "4.8",
        users_label: "4M+ users",
        accent_rgb: (185, 28, 28),
        description: "Official Manifest V3 permissionless content blocker from the Chrome Web Store blocking ads, trackers, and miners.",
        permissions: &["declarativeNetRequest", "scripting", "storage"],
        files: &[],
    },
    StoreExtensionPackage {
        id: "eimadpbcbfnmbkopoojfekhnkhdbieeh",
        cws_id: Some("eimadpbcbfnmbkopoojfekhnkhdbieeh"),
        source_badge: "Chrome Web Store",
        name: "Dark Reader",
        author: "Dark Reader Ltd",
        version: "Web Store",
        category: "Appearance",
        rating: "4.7",
        users_label: "6M+ users",
        accent_rgb: (30, 41, 59),
        description: "Eye-care dark theme for every website from Chrome Web Store with brightness, contrast, and sepia controls.",
        permissions: &["storage", "tabs", "contextMenus"],
        files: &[],
    },
    StoreExtensionPackage {
        id: "nngceckbapebfimnlniiiahkandclblb",
        cws_id: Some("nngceckbapebfimnlniiiahkandclblb"),
        source_badge: "Chrome Web Store",
        name: "Bitwarden Password Manager",
        author: "Bitwarden Inc.",
        version: "Web Store",
        category: "Privacy & Security",
        rating: "4.7",
        users_label: "4M+ users",
        accent_rgb: (23, 93, 220),
        description: "Open-source password & passkey manager downloaded directly from Chrome Web Store.",
        permissions: &["storage", "tabs", "contextMenus", "alarms"],
        files: &[],
    },
    StoreExtensionPackage {
        id: "fmkadmapgofadopljbjfkapdkoienihi",
        cws_id: Some("fmkadmapgofadopljbjfkapdkoienihi"),
        source_badge: "Chrome Web Store",
        name: "React Developer Tools",
        author: "Meta Open Source",
        version: "Web Store",
        category: "Developer Tools",
        rating: "4.3",
        users_label: "4M+ users",
        accent_rgb: (8, 145, 178),
        description: "Inspect React component hierarchies, props, hooks, and render performance inside Chromium DevTools.",
        permissions: &["scripting", "storage", "file://*/*"],
        files: &[],
    },
    StoreExtensionPackage {
        id: "mnjggcdmjocbbbhaepdhchncahnbgone",
        cws_id: Some("mnjggcdmjocbbbhaepdhchncahnbgone"),
        source_badge: "Chrome Web Store",
        name: "SponsorBlock for YouTube",
        author: "Ajay Ramachandran",
        version: "Web Store",
        category: "Productivity",
        rating: "4.9",
        users_label: "1M+ users",
        accent_rgb: (220, 38, 38),
        description: "Open-source crowdsourced Chrome Web Store extension that skips sponsors, intros, and reminders on YouTube.",
        permissions: &["storage", "scripting"],
        files: &[],
    },
    StoreExtensionPackage {
        id: "chklaanhfefbnpoihckbnefhakgolnmc",
        cws_id: Some("chklaanhfefbnpoihckbnefhakgolnmc"),
        source_badge: "Chrome Web Store",
        name: "JSONVue",
        author: "gildas",
        version: "Web Store",
        category: "Developer Tools",
        rating: "4.6",
        users_label: "1M+ users",
        accent_rgb: (14, 116, 144),
        description: "Formats and highlights JSON documents directly inside browser tabs with collapsible object trees.",
        permissions: &["clipboardWrite", "storage"],
        files: &[],
    },
    StoreExtensionPackage {
        id: "clngdbkpkpeebahjckkjfobafhncgmne",
        cws_id: Some("clngdbkpkpeebahjckkjfobafhncgmne"),
        source_badge: "Chrome Web Store",
        name: "Stylus",
        author: "add0n.com",
        version: "Web Store",
        category: "Appearance",
        rating: "4.7",
        users_label: "700K+ users",
        accent_rgb: (15, 118, 110),
        description: "Open-source user-styles manager from Chrome Web Store to restyle websites with custom CSS themes.",
        permissions: &["tabs", "webNavigation", "storage"],
        files: &[],
    },
    StoreExtensionPackage {
        id: "jinjaccalgkegednnccohejagnlnfdag",
        cws_id: Some("jinjaccalgkegednnccohejagnlnfdag"),
        source_badge: "Chrome Web Store",
        name: "Violentmonkey",
        author: "Gerald",
        version: "Web Store",
        category: "Developer Tools",
        rating: "4.7",
        users_label: "1M+ users",
        accent_rgb: (124, 58, 237),
        description: "Open-source userscript manager compatible with GreasyFork scripts, installed live from Chrome Web Store.",
        permissions: &["tabs", "storage", "webRequest", "scripting"],
        files: &[],
    },
    // Instant Built-in Kestrel MV3 Add-ons (offline zero-latency)
    StoreExtensionPackage {
        id: "sample-adblock-alpha",
        cws_id: None,
        source_badge: "Built-in MV3",
        name: "Kestrel Shield AdBlocker",
        author: "Kestrel Labs",
        version: "1.2.0",
        category: "Privacy & Security",
        rating: "4.9",
        users_label: "120K+ users",
        accent_rgb: (37, 99, 235),
        description: "Instant offline MV3 declarativeNetRequest shield that blocks ad networks and intrusive analytics trackers natively.",
        permissions: &["declarativeNetRequest", "storage", "activeTab"],
        files: &[
            (
                "manifest.json",
                r#"{
  "manifest_version": 3,
  "name": "Kestrel Shield AdBlocker",
  "version": "1.2.0",
  "description": "MV3 declarativeNetRequest shield that blocks ad networks and intrusive analytics trackers natively.",
  "permissions": ["declarativeNetRequest", "storage", "activeTab"],
  "declarative_net_request": {
    "rule_resources": [
      { "id": "ruleset_ads", "enabled": true, "path": "rules.json" }
    ]
  },
  "action": {
    "default_popup": "popup.html",
    "default_title": "Kestrel Shield"
  }
}"#,
            ),
            (
                "rules.json",
                r#"[
  {
    "id": 1,
    "priority": 1,
    "action": { "type": "block" },
    "condition": { "urlFilter": "||doubleclick.net^", "resourceTypes": ["script", "xmlhttprequest", "image", "sub_frame"] }
  },
  {
    "id": 2,
    "priority": 1,
    "action": { "type": "block" },
    "condition": { "urlFilter": "||googlesyndication.com^", "resourceTypes": ["script", "sub_frame"] }
  }
]"#,
            ),
            (
                "popup.html",
                "<!doctype html><html><body style='font-family:sans-serif;padding:12px;'><h3>Kestrel Shield</h3><p>Active MV3 tracker rules enabled.</p></body></html>",
            ),
        ],
    },
    StoreExtensionPackage {
        id: "kestrel-dark-reader",
        cws_id: None,
        source_badge: "Built-in MV3",
        name: "Nightfall Dark Mode",
        author: "OpenWeb Tools",
        version: "2.1.4",
        category: "Appearance",
        rating: "4.8",
        users_label: "85K+ users",
        accent_rgb: (79, 70, 229),
        description: "Lightweight instant dark stylesheet injection for bright websites without breaking images.",
        permissions: &["activeTab", "storage"],
        files: &[
            (
                "manifest.json",
                r#"{
  "manifest_version": 3,
  "name": "Nightfall Dark Mode",
  "version": "2.1.4",
  "description": "Smart contrast-preserving dark stylesheet injection for bright websites without breaking images.",
  "permissions": ["activeTab", "storage"],
  "content_scripts": [
    {
      "matches": ["https://*/*", "http://*/*"],
      "css": ["dark.css"],
      "run_at": "document_start"
    }
  ],
  "action": { "default_popup": "popup.html", "default_title": "Nightfall Dark Mode" }
}"#,
            ),
            (
                "dark.css",
                "html { filter: invert(0.92) hue-rotate(180deg); } img, video, picture, canvas { filter: invert(1) hue-rotate(180deg); }",
            ),
            (
                "popup.html",
                "<!doctype html><html><body style='font-family:sans-serif;padding:12px;'><h3>Nightfall Dark Mode</h3><p>Adaptive dark CSS active on web pages.</p></body></html>",
            ),
        ],
    },
    StoreExtensionPackage {
        id: "kestrel-utm-cleaner",
        cws_id: None,
        source_badge: "Built-in MV3",
        name: "Link Hygiene & Tracker Stripper",
        author: "Privacy First Collective",
        version: "1.1.0",
        category: "Privacy & Security",
        rating: "4.7",
        users_label: "42K+ users",
        accent_rgb: (22, 163, 74),
        description: "Automatically strips utm_source, fbclid, and gclid tracking parameters from outbound navigations.",
        permissions: &["declarativeNetRequest"],
        files: &[
            (
                "manifest.json",
                r#"{
  "manifest_version": 3,
  "name": "Link Hygiene & Tracker Stripper",
  "version": "1.1.0",
  "description": "Automatically strips utm_source, fbclid, and gclid tracking parameters from outbound navigations.",
  "permissions": ["declarativeNetRequest"],
  "declarative_net_request": {
    "rule_resources": [
      { "id": "strip_params", "enabled": true, "path": "rules.json" }
    ]
  }
}"#,
            ),
            (
                "rules.json",
                r#"[
  {
    "id": 1,
    "priority": 1,
    "action": {
      "type": "redirect",
      "redirect": {
        "transform": {
          "queryTransform": {
            "removeParams": ["utm_source", "utm_medium", "utm_campaign", "fbclid", "gclid"]
          }
        }
      }
    },
    "condition": { "urlFilter": "*", "resourceTypes": ["main_frame"] }
  }
]"#,
            ),
        ],
    },
    StoreExtensionPackage {
        id: "kestrel-reader-focus",
        cws_id: None,
        source_badge: "Built-in MV3",
        name: "Calm Reader Focus",
        author: "Editorial UI",
        version: "1.3.2",
        category: "Productivity",
        rating: "4.8",
        users_label: "51K+ users",
        accent_rgb: (217, 119, 6),
        description: "Improves typography contrast, smooth selection, and article line-height across documentation & blogs.",
        permissions: &["activeTab", "scripting"],
        files: &[
            (
                "manifest.json",
                r#"{
  "manifest_version": 3,
  "name": "Calm Reader Focus",
  "version": "1.3.2",
  "description": "Improves typography contrast, smooth selection, and article line-height across documentation & blogs.",
  "permissions": ["activeTab", "scripting"],
  "content_scripts": [
    {
      "matches": ["https://*/*"],
      "css": ["reader.css"],
      "run_at": "document_idle"
    }
  ]
}"#,
            ),
            (
                "reader.css",
                "article, main { text-rendering: optimizeLegibility; } ::selection { background: #2563EB; color: #FFFFFF; }",
            ),
        ],
    },
];

/// Manages Chromium-compatible Manifest V2/V3 unpacked, built-in Store, and live Chrome Web Store / CRX extensions.
pub struct ExtensionHostModule {
    extensions_dir: PathBuf,
    loaded: RwLock<Vec<LoadedExtension>>,
    source_labels: RwLock<HashMap<String, String>>,
}

impl ExtensionHostModule {
    pub fn new(extensions_dir: PathBuf) -> Self {
        Self {
            extensions_dir,
            loaded: RwLock::new(Vec::new()),
            source_labels: RwLock::new(HashMap::new()),
        }
    }

    pub fn store_catalog(&self) -> &'static [StoreExtensionPackage] {
        STORE_CATALOG
    }

    fn sources_manifest_path(&self) -> PathBuf {
        self.extensions_dir.join(".kestrel_sources.json")
    }

    fn load_source_labels_from_disk(&self) {
        let path = self.sources_manifest_path();
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(map) = serde_json::from_str::<HashMap<String, String>>(&raw) {
                if let Ok(mut guard) = self.source_labels.write() {
                    *guard = map;
                }
            }
        }
    }

    fn record_source_label(&self, ext_id: &str, label: &str) {
        if let Ok(mut guard) = self.source_labels.write() {
            guard.insert(ext_id.to_string(), label.to_string());
            let _ = fs::create_dir_all(&self.extensions_dir);
            if let Ok(json) = serde_json::to_string_pretty(&*guard) {
                let _ = fs::write(self.sources_manifest_path(), json);
            }
        }
    }

    fn remove_source_label(&self, ext_id: &str) {
        if let Ok(mut guard) = self.source_labels.write() {
            if guard.remove(ext_id).is_some() {
                if let Ok(json) = serde_json::to_string_pretty(&*guard) {
                    let _ = fs::write(self.sources_manifest_path(), json);
                }
            }
        }
    }

    fn resolve_source_label(&self, id: &str) -> (bool, String) {
        if let Ok(guard) = self.source_labels.read() {
            if let Some(lbl) = guard.get(id) {
                return (true, lbl.clone());
            }
        }
        if let Some(pkg) = STORE_CATALOG.iter().find(|s| s.id == id) {
            return (true, pkg.source_badge.to_string());
        }
        if is_chromium_extension_id(id) {
            return (true, "Chrome Web Store".to_string());
        }
        (false, "Unpacked".to_string())
    }

    pub fn load_unpacked_dir(&self, dir: &Path) -> Result<LoadedExtension, String> {
        let manifest_path = dir.join("manifest.json");
        let raw = fs::read_to_string(&manifest_path)
            .map_err(|e| format!("Failed reading {}: {}", manifest_path.display(), e))?;
        let manifest: ExtensionManifest = serde_json::from_str(&raw)
            .map_err(|e| format!("Invalid manifest.json in {}: {}", dir.display(), e))?;

        if manifest.manifest_version != 2 && manifest.manifest_version != 3 {
            return Err(format!(
                "Unsupported manifest_version {} in {}",
                manifest.manifest_version,
                dir.display()
            ));
        }

        let id = dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("unpacked-ext")
            .to_string();

        let (from_store, source_label) = self.resolve_source_label(&id);

        let entry = LoadedExtension {
            id,
            path: dir.to_path_buf(),
            enabled: true,
            manifest,
            blocked_count: 0,
            from_store,
            source_label,
        };

        if let Ok(mut list) = self.loaded.write() {
            list.retain(|e| e.id != entry.id);
            list.push(entry.clone());
        }
        Ok(entry)
    }

    pub fn install_store_extension(&self, store_id: &str) -> Result<LoadedExtension, String> {
        let Some(pkg) = STORE_CATALOG.iter().find(|p| p.id == store_id) else {
            if parse_chromium_store_target(store_id).is_some() {
                return self.install_from_chromium_store(store_id);
            }
            return Err(format!("Unknown store extension: {}", store_id));
        };
        if let Some(cws_id) = pkg.cws_id {
            return self.install_from_chromium_store(cws_id);
        }

        let target_dir = self.extensions_dir.join(pkg.id);
        fs::create_dir_all(&target_dir)
            .map_err(|e| format!("Failed creating extension directory: {}", e))?;

        for (rel_path, contents) in pkg.files {
            let file_path = target_dir.join(rel_path);
            if let Some(parent) = file_path.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            fs::write(&file_path, contents)
                .map_err(|e| format!("Failed writing {}: {}", file_path.display(), e))?;
        }
        self.record_source_label(pkg.id, "Kestrel Store");
        self.load_unpacked_dir(&target_dir)
    }

    /// Downloads and unpacks a real `.crx` extension directly from the Chrome Web Store or Microsoft Edge Add-ons.
    pub fn install_from_chromium_store(&self, raw_input: &str) -> Result<LoadedExtension, String> {
        let (store_kind, ext_id) = parse_chromium_store_target(raw_input).ok_or_else(|| {
            "Enter a valid Chrome Web Store URL, Edge Add-ons URL, or 32-character Extension ID."
                .to_string()
        })?;

        let (download_url, source_label) = match store_kind {
            RemoteStoreKind::ChromeWebStore => (
                format!(
                    "https://clients2.google.com/service/update2/crx?response=redirect&prodversion={}&acceptformat=crx2,crx3&x=id%3D{}%26uc",
                    CHROMIUM_CRX_PROD_VERSION, ext_id
                ),
                "Chrome Web Store",
            ),
            RemoteStoreKind::EdgeAddons => (
                format!(
                    "https://edge.microsoft.com/extensionwebstorebase/v1/crx?response=redirect&prod=chromiumcrx&prodchannel=&x=id%3D{}%26installsource%3Dondemand%26uc",
                    ext_id
                ),
                "Edge Add-ons",
            ),
        };

        tracing::info!(ext_id = %ext_id, source = %source_label, "Downloading Chromium extension CRX");

        let resp = ureq::get(&download_url)
            .set(
                "User-Agent",
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.6778.0 Safari/537.36",
            )
            .timeout(Duration::from_secs(25))
            .call()
            .map_err(|e| format!("{} download failed: {}", source_label, e))?;

        let status = resp.status();
        if status >= 400 {
            return Err(format!("{} returned HTTP {}", source_label, status));
        }

        let mut bytes = Vec::with_capacity(64 * 1024);
        resp.into_reader()
            .take((MAX_CRX_DOWNLOAD_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("Failed reading CRX stream: {}", e))?;

        if bytes.len() > MAX_CRX_DOWNLOAD_BYTES {
            return Err("Extension package exceeds 32 MB safety limit.".to_string());
        }
        if bytes.is_empty() {
            return Err(format!(
                "{} returned an empty response (check extension ID \"{}\").",
                source_label, ext_id
            ));
        }

        let target_dir = self.extensions_dir.join(&ext_id);
        extract_crx_or_zip_to_dir(&bytes, &target_dir)?;
        self.record_source_label(&ext_id, source_label);
        self.load_unpacked_dir(&target_dir)
    }

    /// Installs a local `.crx` (CRX2/CRX3) or `.zip` Chromium extension package from disk.
    pub fn install_from_archive_file(&self, archive_path: &Path) -> Result<LoadedExtension, String> {
        let meta = fs::metadata(archive_path)
            .map_err(|e| format!("Cannot inspect {}: {}", archive_path.display(), e))?;
        if meta.len() > MAX_CRX_DOWNLOAD_BYTES as u64 {
            return Err("Archive file exceeds 32 MB safety limit.".to_string());
        }
        let bytes = fs::read(archive_path)
            .map_err(|e| format!("Failed reading {}: {}", archive_path.display(), e))?;

        let raw_stem = archive_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("packaged-ext");
        let safe_id: String = raw_stem
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        let ext_id = if safe_id.trim_matches('-').is_empty() {
            "packaged-extension".to_string()
        } else {
            safe_id
        };

        let target_dir = self.extensions_dir.join(&ext_id);
        extract_crx_or_zip_to_dir(&bytes, &target_dir)?;
        self.record_source_label(&ext_id, "CRX / ZIP");
        self.load_unpacked_dir(&target_dir)
    }

    pub fn install_unpacked_from_dir(&self, src_dir: &Path) -> Result<LoadedExtension, String> {
        let manifest_path = src_dir.join("manifest.json");
        if !manifest_path.exists() {
            return Err("Selected folder does not contain a valid manifest.json".to_string());
        }
        let folder_name = src_dir
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("custom-extension");
        let dest_dir = self.extensions_dir.join(folder_name);
        if src_dir != dest_dir {
            copy_dir_recursive(src_dir, &dest_dir)
                .map_err(|e| format!("Failed importing extension folder: {}", e))?;
        }
        self.record_source_label(folder_name, "Unpacked");
        self.load_unpacked_dir(&dest_dir)
    }

    pub fn uninstall_extension(&self, ext_id: &str) -> Result<(), String> {
        let ext_path = {
            let list = self.loaded.read().map_err(|e| e.to_string())?;
            list.iter()
                .find(|e| e.id == ext_id)
                .map(|e| e.path.clone())
        };
        if let Some(path) = ext_path {
            if path.exists() {
                fs::remove_dir_all(&path)
                    .map_err(|e| format!("Failed removing {}: {}", path.display(), e))?;
            }
        } else {
            let fallback = self.extensions_dir.join(ext_id);
            if fallback.exists() {
                fs::remove_dir_all(&fallback).map_err(|e| e.to_string())?;
            }
        }
        self.remove_source_label(ext_id);
        if let Ok(mut list) = self.loaded.write() {
            list.retain(|e| e.id != ext_id);
        }
        Ok(())
    }

    pub fn is_installed(&self, ext_id: &str) -> bool {
        self.loaded
            .read()
            .map(|l| l.iter().any(|e| e.id == ext_id))
            .unwrap_or(false)
    }

    pub fn scan_workspace_extensions(&self) -> Vec<LoadedExtension> {
        self.load_source_labels_from_disk();
        let prev_enabled: HashMap<String, bool> = self
            .loaded
            .read()
            .map(|l| l.iter().map(|e| (e.id.clone(), e.enabled)).collect())
            .unwrap_or_default();

        if !self.extensions_dir.exists() {
            if let Ok(mut list) = self.loaded.write() {
                list.clear();
            }
            return Vec::new();
        }

        let mut scanned_ids = std::collections::HashSet::new();
        if let Ok(entries) = fs::read_dir(&self.extensions_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() && path.join("manifest.json").exists() {
                    match self.load_unpacked_dir(&path) {
                        Ok(ext) => {
                            if let Some(&was_enabled) = prev_enabled.get(&ext.id) {
                                self.set_enabled(&ext.id, was_enabled);
                            }
                            scanned_ids.insert(ext.id);
                        }
                        Err(err) => {
                            tracing::warn!(path = %path.display(), error = %err, "Skipped extension");
                        }
                    }
                }
            }
        }
        if let Ok(mut list) = self.loaded.write() {
            list.retain(|e| scanned_ids.contains(&e.id));
            list.sort_by(|a, b| a.manifest.name.cmp(&b.manifest.name));
        }
        self.list_extensions()
    }

    pub fn set_enabled(&self, ext_id: &str, enabled: bool) -> bool {
        if let Ok(mut list) = self.loaded.write() {
            if let Some(ext) = list.iter_mut().find(|e| e.id == ext_id) {
                ext.enabled = enabled;
                return true;
            }
        }
        false
    }

    pub fn list_extensions(&self) -> Vec<LoadedExtension> {
        self.loaded.read().map(|l| l.clone()).unwrap_or_default()
    }

    /// Generates CEF command-line flags required to load unpacked & unpacked-CRX Chromium extensions.
    pub fn cef_extension_flags(&self) -> Vec<String> {
        let paths: Vec<String> = self
            .list_extensions()
            .into_iter()
            .filter(|ext| ext.enabled)
            .map(|ext| ext.path.to_string_lossy().to_string())
            .collect();

        if paths.is_empty() {
            return vec!["--enable-extensions".to_string()];
        }

        vec![
            "--enable-extensions".to_string(),
            format!("--load-extension={}", paths.join(",")),
        ]
    }
}

pub fn is_chromium_extension_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| matches!(b, b'a'..=b'p'))
}

/// Extracts `(RemoteStoreKind, 32-char ID)` from Chrome Web Store URLs, Edge Add-ons URLs, or raw Extension IDs.
pub fn parse_chromium_store_target(raw: &str) -> Option<(RemoteStoreKind, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let lowered = trimmed.to_ascii_lowercase();
    if is_chromium_extension_id(&lowered) {
        return Some((RemoteStoreKind::ChromeWebStore, lowered));
    }

    let without_query = lowered.split(&['?', '#'][..]).next().unwrap_or(&lowered);
    let kind = if without_query.contains("microsoftedge.microsoft.com/addons") {
        RemoteStoreKind::EdgeAddons
    } else if without_query.contains("chromewebstore.google.com")
        || without_query.contains("chrome.google.com/webstore")
    {
        RemoteStoreKind::ChromeWebStore
    } else {
        RemoteStoreKind::ChromeWebStore
    };

    for seg in without_query.split('/').rev() {
        let clean = seg.trim();
        if is_chromium_extension_id(clean) {
            return Some((kind, clean.to_string()));
        }
    }
    None
}

/// Detects whether an active browser tab URL is a Chrome Web Store or Edge Add-ons detail page.
pub fn extract_store_id_from_browsing_url(url: &str) -> Option<(RemoteStoreKind, String)> {
    let lowered = url.trim().to_ascii_lowercase();
    let is_cws = lowered.contains("chromewebstore.google.com/detail/")
        || lowered.contains("chrome.google.com/webstore/detail/");
    let is_edge = lowered.contains("microsoftedge.microsoft.com/addons/detail/");
    if !is_cws && !is_edge {
        return None;
    }
    parse_chromium_store_target(url)
}

fn locate_zip_payload(bytes: &[u8]) -> Result<&[u8], String> {
    if bytes.starts_with(b"PK\x03\x04") {
        return Ok(bytes);
    }
    if bytes.len() >= 12 && bytes.starts_with(b"Cr24") {
        let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        let offset = match version {
            2 if bytes.len() >= 16 => {
                let pubkey_len =
                    u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
                let sig_len =
                    u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as usize;
                16usize.saturating_add(pubkey_len).saturating_add(sig_len)
            }
            3 => {
                let header_len =
                    u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
                12usize.saturating_add(header_len)
            }
            other => {
                return Err(format!("Unsupported CRX container version: {}", other));
            }
        };
        if offset < bytes.len() && bytes[offset..].starts_with(b"PK\x03\x04") {
            return Ok(&bytes[offset..]);
        }
        // Fallback scan inside first 256 KB for local ZIP header signature
        let search_limit = bytes.len().min(256 * 1024);
        if let Some(pos) = bytes[12..search_limit]
            .windows(4)
            .position(|w| w == b"PK\x03\x04")
        {
            return Ok(&bytes[12 + pos..]);
        }
        return Err("CRX container does not contain an embedded ZIP payload.".to_string());
    }
    Err("File is neither a valid .crx nor a .zip Chromium extension archive.".to_string())
}

fn extract_crx_or_zip_to_dir(bytes: &[u8], dest_dir: &Path) -> Result<(), String> {
    let zip_bytes = locate_zip_payload(bytes)?;
    let mut archive = zip::ZipArchive::new(Cursor::new(zip_bytes))
        .map_err(|e| format!("Failed opening extension archive: {}", e))?;

    if archive.len() > MAX_ZIP_ENTRY_COUNT {
        return Err("Extension archive has too many files.".to_string());
    }

    // Detect if manifest.json lives inside a single common wrapper folder (common in GitHub ZIP exports)
    let mut has_root_manifest = false;
    let mut single_prefix: Option<String> = None;
    let mut multiple_roots = false;
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| format!("Invalid ZIP entry: {}", e))?;
        let Some(enclosed) = entry.enclosed_name() else {
            continue;
        };
        let comps: Vec<String> = enclosed
            .components()
            .filter_map(|c| match c {
                std::path::Component::Normal(os) => Some(os.to_string_lossy().to_string()),
                _ => None,
            })
            .collect();
        if comps.is_empty() {
            continue;
        }
        if comps.len() == 1 && comps[0].eq_ignore_ascii_case("manifest.json") {
            has_root_manifest = true;
            break;
        }
        match &single_prefix {
            None => single_prefix = Some(comps[0].clone()),
            Some(prev) if prev != &comps[0] => multiple_roots = true,
            _ => {}
        }
    }
    let strip_first_component = !has_root_manifest && !multiple_roots && single_prefix.is_some();

    let staging_dir = dest_dir.with_extension("kestrel_staging");
    if staging_dir.exists() {
        let _ = fs::remove_dir_all(&staging_dir);
    }
    fs::create_dir_all(&staging_dir)
        .map_err(|e| format!("Failed creating staging directory: {}", e))?;

    let mut total_bytes: u64 = 0;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("ZIP entry error: {}", e))?;
        let Some(enclosed) = entry.enclosed_name() else {
            continue;
        };
        let rel_path = if strip_first_component {
            let mut comps = enclosed.components();
            comps.next();
            comps.as_path().to_path_buf()
        } else {
            enclosed
        };
        if rel_path.as_os_str().is_empty() {
            continue;
        }

        let out_path = staging_dir.join(&rel_path);
        if entry.is_dir() {
            fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
            continue;
        }

        total_bytes = total_bytes.saturating_add(entry.size());
        if total_bytes > MAX_ZIP_UNCOMPRESSED_BYTES {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err("Unpacked extension exceeds 64 MB limit.".to_string());
        }

        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut out_file = fs::File::create(&out_path)
            .map_err(|e| format!("Failed writing {}: {}", out_path.display(), e))?;
        let mut limited = (&mut entry).take(MAX_ZIP_UNCOMPRESSED_BYTES + 1);
        let copied = std::io::copy(&mut limited, &mut out_file)
            .map_err(|e| format!("Failed extracting {}: {}", rel_path.display(), e))?;
        if copied > MAX_ZIP_UNCOMPRESSED_BYTES {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err("Unpacked extension entry exceeds size limit.".to_string());
        }
    }

    let manifest_raw = fs::read_to_string(staging_dir.join("manifest.json")).map_err(|_| {
        let _ = fs::remove_dir_all(&staging_dir);
        "Extracted package does not contain a valid root manifest.json.".to_string()
    })?;
    let manifest: ExtensionManifest = serde_json::from_str(&manifest_raw).map_err(|e| {
        let _ = fs::remove_dir_all(&staging_dir);
        format!("Invalid manifest.json in package: {}", e)
    })?;
    if manifest.manifest_version != 2 && manifest.manifest_version != 3 {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(format!(
            "Unsupported Chromium manifest_version {}",
            manifest.manifest_version
        ));
    }

    if dest_dir.exists() {
        let _ = fs::remove_dir_all(dest_dir);
    }
    if let Some(parent) = dest_dir.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    if fs::rename(&staging_dir, dest_dir).is_err() {
        copy_dir_recursive(&staging_dir, dest_dir).map_err(|e| e.to_string())?;
        let _ = fs::remove_dir_all(&staging_dir);
    }
    Ok(())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let target = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

#[cfg(target_os = "windows")]
pub fn pick_unpacked_extension_folder(owner_hwnd: isize) -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Com::{
        CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED,
    };
    use windows_sys::Win32::UI::Shell::{
        SHBrowseForFolderW, SHGetPathFromIDListW, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS,
        BROWSEINFOW,
    };

    unsafe {
        let hr = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let title: Vec<u16> = "Select Unpacked Extension Folder (containing manifest.json)\0"
            .encode_utf16()
            .collect();
        let mut display_buf = [0u16; 260];
        let mut bi = BROWSEINFOW {
            hwndOwner: owner_hwnd as windows_sys::Win32::Foundation::HWND,
            pidlRoot: std::ptr::null_mut(),
            pszDisplayName: display_buf.as_mut_ptr(),
            lpszTitle: title.as_ptr(),
            ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
            lpfn: None,
            lParam: 0,
            iImage: 0,
        };
        let pidl = SHBrowseForFolderW(&mut bi);
        let mut result = None;
        if !pidl.is_null() {
            let mut path_buf = [0u16; 520];
            if SHGetPathFromIDListW(pidl, path_buf.as_mut_ptr()) != 0 {
                let len = path_buf
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(path_buf.len());
                let path_str = OsString::from_wide(&path_buf[..len]);
                result = Some(PathBuf::from(path_str));
            }
            CoTaskMemFree(pidl as *const _);
        }
        if hr >= 0 {
            CoUninitialize();
        }
        result
    }
}

#[cfg(not(target_os = "windows"))]
pub fn pick_unpacked_extension_folder(_owner_hwnd: isize) -> Option<PathBuf> {
    None
}

#[cfg(target_os = "windows")]
pub fn pick_extension_archive_file(owner_hwnd: isize) -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };

    let mut file_buf = vec![0u16; 1024];
    let filter: Vec<u16> =
        "Chromium Extensions (*.crx;*.zip)\0*.crx;*.zip\0All Files (*.*)\0*.*\0\0"
            .encode_utf16()
            .collect();
    let title: Vec<u16> = "Select Chromium Extension Package (.crx or .zip)\0"
        .encode_utf16()
        .collect();

    unsafe {
        let mut ofn: OPENFILENAMEW = std::mem::zeroed();
        ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
        ofn.hwndOwner = owner_hwnd as HWND;
        ofn.lpstrFilter = filter.as_ptr();
        ofn.lpstrFile = file_buf.as_mut_ptr();
        ofn.nMaxFile = file_buf.len() as u32;
        ofn.lpstrTitle = title.as_ptr();
        ofn.Flags = OFN_PATHMUSTEXIST | OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR;

        if GetOpenFileNameW(&mut ofn) != 0 {
            let len = file_buf
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(file_buf.len());
            if len > 0 {
                return Some(PathBuf::from(OsString::from_wide(&file_buf[..len])));
            }
        }
    }
    None
}

#[cfg(not(target_os = "windows"))]
pub fn pick_extension_archive_file(_owner_hwnd: isize) -> Option<PathBuf> {
    None
}

impl BrowserModule for ExtensionHostModule {
    fn descriptor(&self) -> ModuleDescriptor {
        ModuleDescriptor {
            id: "chromium.extension_host",
            name: "Chromium Extension Host (MV2/MV3 + Chrome Web Store)",
            version: APP_VERSION,
            dependencies: &["core.command_bus"],
            phase: ModulePhase::Initialized,
        }
    }

    fn on_init(&self, _registry: &ModuleRegistry) -> Result<(), String> {
        let loaded = self.scan_workspace_extensions();
        tracing::info!(count = loaded.len(), "Loaded Chromium extensions");
        Ok(())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
