use serde::{Deserialize, Serialize};
use std::any::Any;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use crate::registry::{BrowserModule, ModuleDescriptor, ModulePhase, ModuleRegistry, APP_VERSION};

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
}

#[derive(Debug, Clone)]
pub struct StoreExtensionPackage {
    pub id: &'static str,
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
    StoreExtensionPackage {
        id: "sample-adblock-alpha",
        name: "Kestrel Shield AdBlocker",
        author: "Kestrel Labs",
        version: "1.2.0",
        category: "Privacy & Security",
        rating: "4.9",
        users_label: "120K+ users",
        accent_rgb: (37, 99, 235),
        description: "MV3 declarativeNetRequest shield that blocks ad networks and intrusive analytics trackers natively.",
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
        name: "Nightfall Dark Mode",
        author: "OpenWeb Tools",
        version: "2.1.4",
        category: "Appearance",
        rating: "4.8",
        users_label: "85K+ users",
        accent_rgb: (79, 70, 229),
        description: "Smart contrast-preserving dark stylesheet injection for bright websites without breaking images.",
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
        id: "kestrel-json-viewer",
        name: "JSON Lens & Formatter",
        author: "DevCraft OpenSource",
        version: "1.4.0",
        category: "Developer Tools",
        rating: "4.9",
        users_label: "64K+ users",
        accent_rgb: (14, 116, 144),
        description: "Automatically detects raw JSON API responses and formats them with clean monospace indentation.",
        permissions: &["activeTab"],
        files: &[
            (
                "manifest.json",
                r#"{
  "manifest_version": 3,
  "name": "JSON Lens & Formatter",
  "version": "1.4.0",
  "description": "Automatically detects raw JSON API responses and formats them with clean monospace indentation.",
  "permissions": ["activeTab"],
  "content_scripts": [
    {
      "matches": ["https://*/*", "http://*/*"],
      "js": ["content.js"],
      "run_at": "document_idle"
    }
  ]
}"#,
            ),
            (
                "content.js",
                r#"(function() {
  if (document.contentType === 'application/json') {
    try {
      const pre = document.querySelector('pre') || document.body;
      const parsed = JSON.parse(pre.textContent || '');
      pre.style.fontFamily = 'Consolas, monospace';
      pre.style.padding = '16px';
      pre.style.lineHeight = '1.5';
      pre.textContent = JSON.stringify(parsed, null, 2);
    } catch (_) {}
  }
})();"#,
            ),
        ],
    },
    StoreExtensionPackage {
        id: "kestrel-utm-cleaner",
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
    StoreExtensionPackage {
        id: "kestrel-scrollbar-clean",
        name: "Minimal Scrollbar Polish",
        author: "DesignCraft",
        version: "1.0.5",
        category: "Appearance",
        rating: "4.6",
        users_label: "29K+ users",
        accent_rgb: (100, 116, 139),
        description: "Applies sleek 8px rounded Chromium scrollbars to every webpage for a clean desktop look.",
        permissions: &["activeTab"],
        files: &[
            (
                "manifest.json",
                r#"{
  "manifest_version": 3,
  "name": "Minimal Scrollbar Polish",
  "version": "1.0.5",
  "description": "Applies sleek 8px rounded Chromium scrollbars to every webpage for a clean desktop look.",
  "permissions": ["activeTab"],
  "content_scripts": [
    {
      "matches": ["<all_urls>"],
      "css": ["scrollbars.css"],
      "run_at": "document_start"
    }
  ]
}"#,
            ),
            (
                "scrollbars.css",
                "::-webkit-scrollbar { width: 8px; height: 8px; } ::-webkit-scrollbar-thumb { border-radius: 999px; background: rgba(100,116,139,0.45); }",
            ),
        ],
    },
    StoreExtensionPackage {
        id: "kestrel-dev-inspector",
        name: "Page Metrics & DOM Badges",
        author: "Kestrel DevTools",
        version: "1.0.2",
        category: "Developer Tools",
        rating: "4.7",
        users_label: "19K+ users",
        accent_rgb: (185, 28, 28),
        description: "Quick popup showing page DOM node count, script tags, stylesheets, and load timing.",
        permissions: &["activeTab", "storage"],
        files: &[
            (
                "manifest.json",
                r#"{
  "manifest_version": 3,
  "name": "Page Metrics & DOM Badges",
  "version": "1.0.2",
  "description": "Quick popup showing page DOM node count, script tags, stylesheets, and load timing.",
  "permissions": ["activeTab", "storage"],
  "action": { "default_popup": "popup.html", "default_title": "DOM Inspector" }
}"#,
            ),
            (
                "popup.html",
                "<!doctype html><html><body style='font-family:sans-serif;padding:12px;'><h3>DOM Metrics</h3><p>Ready to inspect active page nodes.</p></body></html>",
            ),
        ],
    },
    StoreExtensionPackage {
        id: "kestrel-tab-notes",
        name: "Quick Scratchpad Note",
        author: "Focus Suite",
        version: "1.1.3",
        category: "Productivity",
        rating: "4.8",
        users_label: "33K+ users",
        accent_rgb: (13, 148, 136),
        description: "Lightweight local-only popup scratchpad stored safely in extension local storage.",
        permissions: &["storage"],
        files: &[
            (
                "manifest.json",
                r#"{
  "manifest_version": 3,
  "name": "Quick Scratchpad Note",
  "version": "1.1.3",
  "description": "Lightweight local-only popup scratchpad stored safely in extension local storage.",
  "permissions": ["storage"],
  "action": { "default_popup": "popup.html", "default_title": "Scratchpad" }
}"#,
            ),
            (
                "popup.html",
                "<!doctype html><html><body style='font-family:sans-serif;padding:12px;'><h3>Scratchpad</h3><textarea rows='6' cols='28' placeholder='Quick notes...'></textarea></body></html>",
            ),
        ],
    },
];

/// Manages Chromium-compatible Manifest V2/V3 unpacked and Store-installed extensions.
pub struct ExtensionHostModule {
    extensions_dir: PathBuf,
    loaded: RwLock<Vec<LoadedExtension>>,
}

impl ExtensionHostModule {
    pub fn new(extensions_dir: PathBuf) -> Self {
        Self {
            extensions_dir,
            loaded: RwLock::new(Vec::new()),
        }
    }

    pub fn store_catalog(&self) -> &'static [StoreExtensionPackage] {
        STORE_CATALOG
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

        let from_store = STORE_CATALOG.iter().any(|s| s.id == id);

        let entry = LoadedExtension {
            id,
            path: dir.to_path_buf(),
            enabled: true,
            manifest,
            blocked_count: 0,
            from_store,
        };

        if let Ok(mut list) = self.loaded.write() {
            list.retain(|e| e.id != entry.id);
            list.push(entry.clone());
        }
        Ok(entry)
    }

    pub fn install_store_extension(&self, store_id: &str) -> Result<LoadedExtension, String> {
        let Some(pkg) = STORE_CATALOG.iter().find(|p| p.id == store_id) else {
            return Err(format!("Unknown store extension: {}", store_id));
        };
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
        let prev_enabled: std::collections::HashMap<String, bool> = self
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

    /// Generates CEF command-line flags required to load unpacked Chromium extensions.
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
            pidlRoot: std::ptr::null(),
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

impl BrowserModule for ExtensionHostModule {
    fn descriptor(&self) -> ModuleDescriptor {
        ModuleDescriptor {
            id: "chromium.extension_host",
            name: "Chromium Extension Host (MV2/MV3)",
            version: APP_VERSION,
            dependencies: &["core.command_bus"],
            phase: ModulePhase::Initialized,
        }
    }

    fn on_init(&self, _registry: &ModuleRegistry) -> Result<(), String> {
        let loaded = self.scan_workspace_extensions();
        tracing::info!(count = loaded.len(), "Loaded unpacked Chromium extensions");
        Ok(())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
