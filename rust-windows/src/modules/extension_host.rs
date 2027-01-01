use serde::{Deserialize, Serialize};
use std::any::Any;
use std::collections::HashMap;
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLock;
use std::time::Duration;

use crate::registry::{BrowserModule, ModuleDescriptor, ModulePhase, ModuleRegistry, APP_VERSION};

const MAX_CRX_DOWNLOAD_BYTES: usize = 128 * 1024 * 1024;
const MAX_ZIP_UNCOMPRESSED_BYTES: u64 = 512 * 1024 * 1024;
const MAX_ZIP_ENTRY_COUNT: usize = 25_000;
const CHROMIUM_CRX_PROD_VERSION: &str = "131.0.6778.0";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteStoreKind {
    ChromeWebStore,
    EdgeAddons,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExtensionAction {
    #[serde(default)]
    pub default_popup: Option<String>,
    #[serde(default)]
    pub default_title: Option<String>,
    #[serde(default)]
    pub default_icon: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExtensionOptionsUi {
    #[serde(default)]
    pub page: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContentScriptRule {
    #[serde(default)]
    pub matches: Vec<String>,
    #[serde(default)]
    pub exclude_matches: Option<Vec<String>>,
    #[serde(default)]
    pub js: Option<Vec<String>>,
    #[serde(default)]
    pub css: Option<Vec<String>>,
    #[serde(default)]
    pub run_at: Option<String>,
    #[serde(default)]
    pub all_frames: Option<bool>,
    #[serde(default)]
    pub match_about_blank: Option<bool>,
    #[serde(default)]
    pub world: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExtensionBackground {
    #[serde(default)]
    pub service_worker: Option<String>,
    #[serde(default)]
    pub scripts: Option<Vec<String>>,
    #[serde(default, rename = "type")]
    pub worker_type: Option<String>,
    #[serde(default)]
    pub persistent: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackgroundSpec {
    ServiceWorker { path: String, is_module: bool },
    Scripts { paths: Vec<String> },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExtensionSidePanel {
    #[serde(default)]
    pub default_path: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExtensionCommandSuggestedKey {
    #[serde(default)]
    pub default: Option<String>,
    #[serde(default)]
    pub windows: Option<String>,
    #[serde(default)]
    pub mac: Option<String>,
    #[serde(default)]
    pub linux: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExtensionCommandDef {
    #[serde(default)]
    pub suggested_key: Option<ExtensionCommandSuggestedKey>,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExtensionDnrResource {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub path: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExtensionDnrConfig {
    #[serde(default)]
    pub rule_resources: Vec<ExtensionDnrResource>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DnrActionKind {
    Block,
    Allow,
    Redirect { url: String },
    ModifyHeaders { request_headers: Vec<(String, String, String)> },
}

#[derive(Debug, Clone)]
pub struct CompiledDnrRule {
    pub ext_id: String,
    pub id: i64,
    pub priority: i64,
    pub url_filter: Option<String>,
    pub is_url_filter_case_sensitive: bool,
    pub initiator_domains: Vec<String>,
    pub excluded_initiator_domains: Vec<String>,
    pub request_domains: Vec<String>,
    pub excluded_request_domains: Vec<String>,
    pub resource_types: Vec<String>,
    pub excluded_resource_types: Vec<String>,
    pub action: DnrActionKind,
    pub is_static: bool,
    pub is_session: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DnrRuleMatch {
    Block { ext_id: String },
    Allow,
    Redirect { ext_id: String, url: String },
    ModifyHeaders { ext_id: String, headers: Vec<(String, String, String)> },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserScriptRecord {
    pub id: String,
    #[serde(default)]
    pub matches: Vec<String>,
    #[serde(default)]
    pub exclude_matches: Vec<String>,
    #[serde(default)]
    pub js_code: Vec<String>,
    #[serde(default)]
    pub run_at: String,
    #[serde(default)]
    pub world: String,
    #[serde(default)]
    pub all_frames: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtensionManifest {
    pub manifest_version: u8,
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub default_locale: Option<String>,
    #[serde(default)]
    pub icons: Option<HashMap<String, serde_json::Value>>,
    #[serde(default)]
    pub permissions: Option<Vec<serde_json::Value>>,
    #[serde(default)]
    pub host_permissions: Option<Vec<String>>,
    #[serde(default)]
    pub optional_permissions: Option<Vec<serde_json::Value>>,
    #[serde(default)]
    pub optional_host_permissions: Option<Vec<String>>,
    #[serde(default)]
    pub action: Option<ExtensionAction>,
    #[serde(default)]
    pub browser_action: Option<ExtensionAction>,
    #[serde(default)]
    pub page_action: Option<ExtensionAction>,
    #[serde(default)]
    pub options_page: Option<String>,
    #[serde(default)]
    pub options_ui: Option<ExtensionOptionsUi>,
    #[serde(default)]
    pub side_panel: Option<ExtensionSidePanel>,
    #[serde(default)]
    pub commands: Option<HashMap<String, ExtensionCommandDef>>,
    #[serde(default)]
    pub declarative_net_request: Option<ExtensionDnrConfig>,
    #[serde(default)]
    pub content_scripts: Option<Vec<ContentScriptRule>>,
    #[serde(default)]
    pub background: Option<ExtensionBackground>,
    #[serde(default)]
    pub update_url: Option<String>,
}

impl ExtensionManifest {
    pub fn effective_action(&self) -> Option<&ExtensionAction> {
        self.action
            .as_ref()
            .or(self.browser_action.as_ref())
            .or(self.page_action.as_ref())
    }

    pub fn popup_rel_path(&self) -> Option<&str> {
        self.effective_action()
            .and_then(|a| a.default_popup.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    pub fn options_rel_path(&self) -> Option<&str> {
        self.options_ui
            .as_ref()
            .and_then(|o| o.page.as_deref())
            .or(self.options_page.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    pub fn side_panel_rel_path(&self) -> Option<&str> {
        self.side_panel
            .as_ref()
            .and_then(|sp| sp.default_path.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    pub fn has_side_panel(&self) -> bool {
        self.side_panel_rel_path().is_some()
    }

    pub fn commands_list(&self) -> Vec<(String, String, String)> {
        let mut out = Vec::new();
        let Some(ref map) = self.commands else {
            return out;
        };
        let mut keys: Vec<&String> = map.keys().collect();
        keys.sort();
        for name in keys {
            let def = &map[name];
            let desc = def
                .description
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| {
                    if name == "_execute_action" || name == "_execute_browser_action" {
                        "Activate the extension".to_string()
                    } else {
                        name.replace(['_', '-'], " ")
                    }
                });
            let default_key = def
                .suggested_key
                .as_ref()
                .and_then(|sk| {
                    sk.windows
                        .as_deref()
                        .or(sk.default.as_deref())
                        .or(sk.linux.as_deref())
                        .or(sk.mac.as_deref())
                })
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            out.push((name.clone(), desc, default_key));
        }
        out
    }

    pub fn permission_names(&self) -> Vec<String> {
        self.permissions
            .as_ref()
            .map(|list| {
                list.iter()
                    .filter_map(|v| match v {
                        serde_json::Value::String(s) => Some(s.clone()),
                        other => Some(other.to_string()),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn best_icon_rel_path(&self) -> Option<String> {
        const PREFERRED: &[&str] = &["32", "48", "24", "64", "16", "128"];
        if let Some(ref map) = self.icons {
            for key in PREFERRED {
                if let Some(serde_json::Value::String(p)) = map.get(*key) {
                    if !p.trim().is_empty() {
                        return Some(p.trim().to_string());
                    }
                }
            }
            if let Some(first) = map
                .values()
                .filter_map(|v| v.as_str())
                .find(|v| !v.trim().is_empty())
            {
                return Some(first.trim().to_string());
            }
        }
        if let Some(act) = self.effective_action() {
            if let Some(ref di) = act.default_icon {
                match di {
                    serde_json::Value::String(s) if !s.trim().is_empty() => {
                        return Some(s.trim().to_string());
                    }
                    serde_json::Value::Object(obj) => {
                        for key in PREFERRED {
                            if let Some(serde_json::Value::String(s)) = obj.get(*key) {
                                if !s.trim().is_empty() {
                                    return Some(s.trim().to_string());
                                }
                            }
                        }
                        for v in obj.values() {
                            if let serde_json::Value::String(s) = v {
                                if !s.trim().is_empty() {
                                    return Some(s.trim().to_string());
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        None
    }
}

#[derive(Debug, Clone)]
pub struct LiveExtensionScript {
    pub ext_id: String,
    pub matches: Vec<String>,
    pub exclude_matches: Vec<String>,
    pub css_contents: Vec<String>,
    pub js_contents: Vec<String>,
    pub site_access: String,
    pub allow_incognito: bool,
    pub allow_file_urls: bool,
    pub granted_permissions: Vec<String>,
    pub granted_origins: Vec<String>,
    pub run_at: String,
    pub all_frames: bool,
    pub match_about_blank: bool,
    pub world: String,
    pub manifest_name: String,
    pub manifest_version_str: String,
    pub manifest_raw_json: String,
    pub messages_raw_json: String,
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
    #[serde(default)]
    pub crx_verified: bool,
    #[serde(default)]
    pub crx_signer: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CrxVerificationInfo {
    pub format: String,
    pub extension_id: Option<String>,
    pub verified: bool,
    pub signer_fingerprint: Option<String>,
    pub note: String,
}

#[derive(Debug, Clone)]
pub struct ExtensionUpdateResult {
    pub ext_id: String,
    pub name: String,
    pub old_version: String,
    pub new_version: Option<String>,
    pub updated: bool,
    pub message: String,
}

#[derive(Clone, Default)]
struct CachedExtensionMessages {
    raw: serde_json::Map<String, serde_json::Value>,
    strings: HashMap<String, String>,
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
    // Instant Built-in Aurora MV3 Add-ons (offline zero-latency)
    StoreExtensionPackage {
        id: "sample-adblock-alpha",
        cws_id: None,
        source_badge: "Built-in MV3",
        name: "Aurora Shield AdBlocker",
        author: "Aurora Labs",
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
  "name": "Aurora Shield AdBlocker",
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
    "default_title": "Aurora Shield"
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
                r#"<!doctype html><html><body style="margin:0;padding:16px;font-family:system-ui,-apple-system,sans-serif;background:#0F172A;color:#F8FAFC;">
<div style="display:flex;align-items:center;gap:10px;margin-bottom:12px;">
  <div style="width:32px;height:32px;border-radius:8px;background:#2563EB;display:flex;align-items:center;justify-content:center;font-weight:700;">AS</div>
  <div><div style="font-size:15px;font-weight:700;">Aurora Shield</div><div style="font-size:11px;color:#94A3B8;">Tracker & Ad Blocker · v1.2.0</div></div>
</div>
<div style="background:#1E293B;border:1px solid #334155;border-radius:10px;padding:12px;margin-bottom:12px;">
  <div style="font-size:12px;color:#94A3B8;">Current Site</div>
  <div id="host" style="font-size:13px;font-weight:600;margin-top:2px;word-break:break-all;">Active Tab</div>
  <div style="margin-top:8px;font-size:12px;color:#4ADE80;font-weight:600;">Protection Active (MV3 Ruleset)</div>
</div>
<button id="toggle" style="width:100%;padding:9px 12px;border:none;border-radius:8px;background:#2563EB;color:#fff;font-weight:600;cursor:pointer;">Shield Enabled on This Site</button>
<script>
if (window.chrome && chrome.tabs) {
  chrome.tabs.query({active:true,currentWindow:true}, function(tabs){
    if(tabs && tabs[0] && tabs[0].url){ try{ document.getElementById('host').textContent = new URL(tabs[0].url).hostname || tabs[0].url; }catch(e){ document.getElementById('host').textContent = tabs[0].url; } }
  });
}
var btn = document.getElementById('toggle');
var paused = localStorage.getItem('aurora_shield_paused') === '1';
function render(){ btn.textContent = paused ? 'Resume Protection' : 'Shield Enabled on This Site'; btn.style.background = paused ? '#475569' : '#2563EB'; }
render();
btn.onclick = function(){ paused = !paused; localStorage.setItem('aurora_shield_paused', paused ? '1' : '0'); render(); };
</script></body></html>"#,
            ),
        ],
    },
    StoreExtensionPackage {
        id: "aurora-dark-reader",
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
                r#"<!doctype html><html><body style="margin:0;padding:16px;font-family:system-ui,-apple-system,sans-serif;background:#0F172A;color:#F8FAFC;">
<div style="font-size:15px;font-weight:700;margin-bottom:4px;">Nightfall Dark Mode</div>
<div style="font-size:11.5px;color:#94A3B8;margin-bottom:12px;">Adaptive contrast-preserving dark stylesheet active on web pages.</div>
<div style="background:#1E293B;border:1px solid #334155;border-radius:10px;padding:12px;margin-bottom:10px;">
  <label style="display:flex;justify-content:space-between;align-items:center;font-size:12.5px;cursor:pointer;">
    <span>Preserve Images & Video</span>
    <input type="checkbox" checked />
  </label>
</div>
<div id="tab" style="font-size:11px;color:#CBD5E1;">Active across HTTP/HTTPS tabs.</div>
<script>
if (window.chrome && chrome.tabs) {
  chrome.tabs.query({active:true,currentWindow:true}, function(tabs){
    if(tabs && tabs[0] && tabs[0].title){ document.getElementById('tab').textContent = 'Running on: ' + tabs[0].title; }
  });
}
</script></body></html>"#,
            ),
        ],
    },
    StoreExtensionPackage {
        id: "aurora-utm-cleaner",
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
  },
  "action": { "default_popup": "popup.html", "default_title": "Link Hygiene" }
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
            (
                "popup.html",
                r#"<!doctype html><html><body style="margin:0;padding:16px;font-family:system-ui,-apple-system,sans-serif;background:#0F172A;color:#F8FAFC;">
<div style="font-size:15px;font-weight:700;margin-bottom:4px;">Link Hygiene & Tracker Stripper</div>
<div style="font-size:11.5px;color:#94A3B8;margin-bottom:12px;">Stripping utm_*, fbclid, and gclid parameters automatically.</div>
<div style="background:#1E293B;border:1px solid #334155;border-radius:10px;padding:10px;font-size:12px;color:#4ADE80;">Status: Active</div>
</body></html>"#,
            ),
        ],
    },
    StoreExtensionPackage {
        id: "aurora-reader-focus",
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
      "matches": ["https://*/*", "http://*/*"],
      "css": ["reader.css"],
      "run_at": "document_idle"
    }
  ],
  "action": { "default_popup": "popup.html", "default_title": "Calm Reader Focus" }
}"#,
            ),
            (
                "reader.css",
                "article, main { text-rendering: optimizeLegibility; line-height: 1.65; } ::selection { background: #2563EB; color: #FFFFFF; }",
            ),
            (
                "popup.html",
                r#"<!doctype html><html><body style="margin:0;padding:16px;font-family:system-ui,-apple-system,sans-serif;background:#0F172A;color:#F8FAFC;">
<div style="font-size:15px;font-weight:700;margin-bottom:4px;">Calm Reader Focus</div>
<div style="font-size:11.5px;color:#94A3B8;margin-bottom:12px;">Clean article typography & crisp text selection enabled on web pages.</div>
<div style="background:#1E293B;border:1px solid #334155;border-radius:10px;padding:10px;font-size:12px;color:#FBBF24;">Typography Preset: Editorial</div>
</body></html>"#,
            ),
        ],
    },
];

/// Manages Chromium-compatible Manifest V2/V3 unpacked, built-in Store, and live Chrome Web Store / CRX extensions.
pub struct ExtensionHostModule {
    extensions_dir: PathBuf,
    loaded: RwLock<Vec<LoadedExtension>>,
    source_labels: RwLock<HashMap<String, String>>,
    manifest_json_cache: RwLock<HashMap<String, serde_json::Value>>,
    messages_cache: RwLock<HashMap<String, CachedExtensionMessages>>,
    verifications: RwLock<HashMap<String, (bool, Option<String>)>>,
    dnr_dynamic_rules: RwLock<HashMap<String, Vec<serde_json::Value>>>,
    dnr_session_rules: RwLock<HashMap<String, Vec<serde_json::Value>>>,
    dnr_enabled_rulesets: RwLock<HashMap<String, Vec<String>>>,
    user_scripts: RwLock<HashMap<String, Vec<UserScriptRecord>>>,
    blocked_counts: RwLock<HashMap<String, u64>>,
    change_epoch: AtomicU64,
}

impl ExtensionHostModule {
    pub fn new(extensions_dir: PathBuf) -> Self {
        Self {
            extensions_dir,
            loaded: RwLock::new(Vec::new()),
            source_labels: RwLock::new(HashMap::new()),
            manifest_json_cache: RwLock::new(HashMap::new()),
            messages_cache: RwLock::new(HashMap::new()),
            verifications: RwLock::new(HashMap::new()),
            dnr_dynamic_rules: RwLock::new(HashMap::new()),
            dnr_session_rules: RwLock::new(HashMap::new()),
            dnr_enabled_rulesets: RwLock::new(HashMap::new()),
            user_scripts: RwLock::new(HashMap::new()),
            blocked_counts: RwLock::new(HashMap::new()),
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

    pub fn invalidate_extension_cache(&self, ext_id: &str) {
        if let Ok(mut mc) = self.manifest_json_cache.write() {
            mc.remove(ext_id);
        }
        if let Ok(mut lc) = self.messages_cache.write() {
            lc.remove(ext_id);
        }
    }

    pub fn clear_extension_caches(&self) {
        if let Ok(mut mc) = self.manifest_json_cache.write() {
            mc.clear();
        }
        if let Ok(mut lc) = self.messages_cache.write() {
            lc.clear();
        }
    }

    fn record_verification(&self, ext_id: &str, verified: bool, signer: Option<String>) {
        if let Ok(mut guard) = self.verifications.write() {
            guard.insert(ext_id.to_string(), (verified, signer));
        }
    }

    pub fn store_catalog(&self) -> &'static [StoreExtensionPackage] {
        STORE_CATALOG
    }

    fn sources_manifest_path(&self) -> PathBuf {
        self.extensions_dir.join(".aurora_sources.json")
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
        let mut manifest = parse_manifest_json(&raw)
            .map_err(|e| format!("Invalid manifest.json in {}: {}", dir.display(), e))?;

        if manifest.manifest_version != 2 && manifest.manifest_version != 3 {
            return Err(format!(
                "Unsupported manifest_version {} in {}",
                manifest.manifest_version,
                dir.display()
            ));
        }

        // Resolve __MSG_*__ placeholders from Chrome extension _locales/<locale>/messages.json
        resolve_manifest_localization(dir, &mut manifest);

        let id = dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("unpacked-ext")
            .to_string();

        let (from_store, source_label) = self.resolve_source_label(&id);
        let (crx_verified, crx_signer) = self
            .verifications
            .read()
            .ok()
            .and_then(|m| m.get(&id).cloned())
            .unwrap_or((false, None));

        // Invalidate cached raw manifest.json & _locales messages on reload/install.
        self.invalidate_extension_cache(&id);

        let entry = LoadedExtension {
            id,
            path: dir.to_path_buf(),
            enabled: true,
            manifest,
            blocked_count: 0,
            from_store,
            source_label,
            crx_verified,
            crx_signer,
        };

        if let Ok(mut list) = self.loaded.write() {
            list.retain(|e| e.id != entry.id);
            list.push(entry.clone());
        }
        self.bump_epoch();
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
        self.record_source_label(pkg.id, "Aurora Store");
        self.load_unpacked_dir(&target_dir)
    }

    /// Downloads and unpacks a real `.crx` extension directly from the Chrome Web Store or Microsoft Edge Add-ons.
    pub fn install_from_chromium_store(&self, raw_input: &str) -> Result<LoadedExtension, String> {
        let (store_kind, ext_id) = parse_chromium_store_target(raw_input).ok_or_else(|| {
            "Enter a valid Chrome Web Store URL, Edge Add-ons URL, or 32-character Extension ID."
                .to_string()
        })?;

        let (candidate_urls, source_label): (Vec<String>, &str) = match store_kind {
            RemoteStoreKind::ChromeWebStore => (
                vec![
                    format!(
                        "https://clients2.google.com/service/update2/crx?response=redirect&os=win&arch=x64&os_arch=x86_64&nacl_arch=x86-64&prod=chromecrx&prodchannel=unknown&prodversion={}&lang=en-US&acceptformat=crx2,crx3&x=id%3D{}%26installsource%3Dondemand%26uc",
                        CHROMIUM_CRX_PROD_VERSION, ext_id
                    ),
                    format!(
                        "https://clients2.google.com/service/update2/crx?response=redirect&prod=chromiumcrx&prodchannel=unknown&prodversion=130.0.0.0&acceptformat=crx2,crx3&x=id%3D{}%26uc",
                        ext_id
                    ),
                    format!(
                        "https://clients2.google.com/service/update2/crx?response=redirect&prodversion=128.0.0.0&acceptformat=crx2,crx3&x=id%3D{}%26uc",
                        ext_id
                    ),
                ],
                "Chrome Web Store",
            ),
            RemoteStoreKind::EdgeAddons => (
                vec![
                    format!(
                        "https://edge.microsoft.com/extensionwebstorebase/v1/crx?response=redirect&prod=chromiumcrx&prodchannel=&prodversion={}&acceptformat=crx2,crx3&x=id%3D{}%26installsource%3Dondemand%26uc",
                        CHROMIUM_CRX_PROD_VERSION, ext_id
                    ),
                    format!(
                        "https://edge.microsoft.com/extensionwebstorebase/v1/crx?response=redirect&prod=chromiumcrx&prodchannel=&x=id%3D{}%26installsource%3Dondemand%26uc",
                        ext_id
                    ),
                ],
                "Edge Add-ons",
            ),
        };

        tracing::info!(ext_id = %ext_id, source = %source_label, "Downloading Chromium extension CRX");

        let mut downloaded_bytes: Option<Vec<u8>> = None;
        let mut last_err = String::new();
        let agent = ureq::AgentBuilder::new()
            .redirects(10)
            .timeout_connect(Duration::from_secs(20))
            .timeout_read(Duration::from_secs(60))
            .build();

        for download_url in &candidate_urls {
            match agent
                .get(download_url)
                .set(
                    "User-Agent",
                    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.6778.0 Safari/537.36",
                )
                .set("Accept", "application/x-chrome-extension,application/octet-stream,*/*")
                .call()
            {
                Ok(resp) => {
                    let status = resp.status();
                    if status == 204 || status >= 400 {
                        last_err = format!("{} returned HTTP {}", source_label, status);
                        continue;
                    }
                    let mut bytes = Vec::with_capacity(64 * 1024);
                    if let Err(e) = resp
                        .into_reader()
                        .take((MAX_CRX_DOWNLOAD_BYTES + 1) as u64)
                        .read_to_end(&mut bytes)
                    {
                        last_err = format!("Failed reading CRX stream: {}", e);
                        continue;
                    }
                    if bytes.len() > MAX_CRX_DOWNLOAD_BYTES {
                        return Err("Extension package exceeds 128 MB safety limit.".to_string());
                    }
                    if bytes.is_empty() {
                        last_err = format!(
                            "{} returned an empty response (check extension ID \"{}\").",
                            source_label, ext_id
                        );
                        continue;
                    }
                    let trimmed = bytes.iter().position(|b| !b.is_ascii_whitespace()).map(|i| &bytes[i..]).unwrap_or(&bytes);
                    if trimmed.starts_with(b"<") {
                        last_err = format!(
                            "{} returned an XML/HTML response instead of a CRX package for \"{}\".",
                            source_label, ext_id
                        );
                        continue;
                    }
                    if let Err(err) = locate_zip_payload(&bytes) {
                        last_err = err;
                        continue;
                    }
                    downloaded_bytes = Some(bytes);
                    break;
                }
                Err(e) => {
                    last_err = format!("{} download failed: {}", source_label, e);
                }
            }
        }

        let bytes = downloaded_bytes.ok_or_else(|| {
            if last_err.is_empty() {
                format!("{} could not download extension \"{}\".", source_label, ext_id)
            } else {
                last_err
            }
        })?;

        let verify = verify_crx_package(&bytes, Some(&ext_id))
            .map_err(|e| format!("{} signature verification failed: {}", source_label, e))?;
        tracing::info!(
            ext_id = %ext_id,
            format = %verify.format,
            verified = verify.verified,
            note = %verify.note,
            "Verified Chromium extension CRX"
        );
        let target_dir = self.extensions_dir.join(&ext_id);
        extract_crx_or_zip_to_dir(&bytes, &target_dir)?;
        self.record_source_label(&ext_id, source_label);
        self.record_verification(&ext_id, verify.verified, verify.signer_fingerprint);
        self.load_unpacked_dir(&target_dir)
    }

    /// Installs a `.crx` file intercepted directly from Chromium downloads, preserving Store ID & badge if known.
    pub fn install_from_downloaded_crx(
        &self,
        archive_path: &Path,
        source_url: &str,
    ) -> Result<LoadedExtension, String> {
        let meta = fs::metadata(archive_path)
            .map_err(|e| format!("Cannot inspect {}: {}", archive_path.display(), e))?;
        if meta.len() > MAX_CRX_DOWNLOAD_BYTES as u64 {
            return Err("Extension package exceeds 128 MB safety limit.".to_string());
        }
        let bytes = fs::read(archive_path)
            .map_err(|e| format!("Failed reading {}: {}", archive_path.display(), e))?;

        let (ext_id, source_label) = if let Some((kind, id)) = parse_chromium_store_target(source_url) {
            let lbl = match kind {
                RemoteStoreKind::ChromeWebStore => "Chrome Web Store",
                RemoteStoreKind::EdgeAddons => "Edge Add-ons",
            };
            (id, lbl)
        } else if let Some(id) = extract_crx_id_from_url(source_url) {
            let lbl = if source_url.to_ascii_lowercase().contains("microsoft.com") {
                "Edge Add-ons"
            } else {
                "Chrome Web Store"
            };
            (id, lbl)
        } else {
            return self.install_from_archive_file(archive_path);
        };

        let verify = verify_crx_package(&bytes, Some(&ext_id))
            .map_err(|e| format!("Downloaded CRX signature verification failed: {}", e))?;
        let target_dir = self.extensions_dir.join(&ext_id);
        extract_crx_or_zip_to_dir(&bytes, &target_dir)?;
        self.record_source_label(&ext_id, source_label);
        self.record_verification(&ext_id, verify.verified, verify.signer_fingerprint);
        self.load_unpacked_dir(&target_dir)
    }

    /// Installs a local `.crx` (CRX2/CRX3) or `.zip` Chromium extension package from disk.
    /// When a CRX3 container carries a verified publisher ID, installs under that real 32-char ID.
    pub fn install_from_archive_file(&self, archive_path: &Path) -> Result<LoadedExtension, String> {
        let meta = fs::metadata(archive_path)
            .map_err(|e| format!("Cannot inspect {}: {}", archive_path.display(), e))?;
        if meta.len() > MAX_CRX_DOWNLOAD_BYTES as u64 {
            return Err("Archive file exceeds 128 MB safety limit.".to_string());
        }
        let bytes = fs::read(archive_path)
            .map_err(|e| format!("Failed reading {}: {}", archive_path.display(), e))?;

        let verify = verify_crx_package(&bytes, None)?;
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
        let ext_id = if let Some(ref crx_id) = verify.extension_id {
            if is_chromium_extension_id(crx_id) {
                crx_id.clone()
            } else if safe_id.trim_matches('-').is_empty() {
                "packaged-extension".to_string()
            } else {
                safe_id
            }
        } else if safe_id.trim_matches('-').is_empty() {
            "packaged-extension".to_string()
        } else {
            safe_id
        };

        let source_label = match verify.format.as_str() {
            "CRX3" if verify.verified => "CRX3 Verified",
            "CRX3" => "CRX3",
            "CRX2" => "CRX2",
            _ => "ZIP Archive",
        };

        let target_dir = self.extensions_dir.join(&ext_id);
        extract_crx_or_zip_to_dir(&bytes, &target_dir)?;
        self.record_source_label(&ext_id, source_label);
        self.record_verification(&ext_id, verify.verified, verify.signer_fingerprint);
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
        self.invalidate_extension_cache(ext_id);
        if let Ok(mut v) = self.verifications.write() {
            v.remove(ext_id);
        }
        if let Ok(mut list) = self.loaded.write() {
            list.retain(|e| e.id != ext_id);
        }
        self.bump_epoch();
        Ok(())
    }

    pub fn is_installed(&self, ext_id: &str) -> bool {
        self.loaded
            .read()
            .map(|l| l.iter().any(|e| e.id == ext_id))
            .unwrap_or(false)
    }

    pub fn scan_workspace_extensions(&self) -> Vec<LoadedExtension> {
        self.clear_extension_caches();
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
            self.bump_epoch();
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
        self.bump_epoch();
        self.list_extensions()
    }

    pub fn set_enabled(&self, ext_id: &str, enabled: bool) -> bool {
        if let Ok(mut list) = self.loaded.write() {
            if let Some(ext) = list.iter_mut().find(|e| e.id == ext_id) {
                if ext.enabled != enabled {
                    ext.enabled = enabled;
                    self.bump_epoch();
                }
                return true;
            }
        }
        false
    }

    pub fn list_extensions(&self) -> Vec<LoadedExtension> {
        self.loaded.read().map(|l| l.clone()).unwrap_or_default()
    }

    pub fn get_extension(&self, ext_id: &str) -> Option<LoadedExtension> {
        self.loaded
            .read()
            .ok()
            .and_then(|l| l.iter().find(|e| e.id == ext_id).cloned())
    }

    /// Safely resolves an asset relative path strictly confined inside an extension's root directory.
    pub fn resolve_extension_asset(&self, ext_id: &str, rel_path: &str) -> Option<PathBuf> {
        let ext = self.get_extension(ext_id)?;
        resolve_safe_asset_in_dir(&ext.path, rel_path)
    }

    pub fn popup_rel_path_for(&self, ext_id: &str) -> Option<String> {
        let ext = self.get_extension(ext_id)?;
        let rel = ext.manifest.popup_rel_path()?;
        let _ = resolve_safe_asset_in_dir(&ext.path, rel)?;
        Some(normalize_rel_url_path(rel))
    }

    pub fn options_rel_path_for(&self, ext_id: &str) -> Option<String> {
        let ext = self.get_extension(ext_id)?;
        let rel = ext.manifest.options_rel_path()?;
        let _ = resolve_safe_asset_in_dir(&ext.path, rel)?;
        Some(normalize_rel_url_path(rel))
    }

    pub fn popup_url_for(&self, ext_id: &str) -> Option<String> {
        let ext = self.get_extension(ext_id)?;
        let rel = ext.manifest.popup_rel_path()?;
        let resolved = resolve_safe_asset_in_dir(&ext.path, rel)?;
        Some(path_to_file_url(&resolved))
    }

    pub fn options_url_for(&self, ext_id: &str) -> Option<String> {
        let ext = self.get_extension(ext_id)?;
        let rel = ext.manifest.options_rel_path()?;
        let resolved = resolve_safe_asset_in_dir(&ext.path, rel)?;
        Some(path_to_file_url(&resolved))
    }

    fn load_cached_messages(&self, ext_id: &str) -> CachedExtensionMessages {
        if let Ok(cache) = self.messages_cache.read() {
            if let Some(hit) = cache.get(ext_id) {
                return hit.clone();
            }
        }
        let Some(ext) = self.get_extension(ext_id) else {
            return CachedExtensionMessages::default();
        };
        let raw = load_extension_messages_raw(&ext.path, ext.manifest.default_locale.as_deref());
        let mut strings = HashMap::with_capacity(raw.len());
        for (k, v) in &raw {
            if let Some(msg) = v.get("message").and_then(|m| m.as_str()) {
                strings.insert(k.to_ascii_lowercase(), msg.to_string());
            }
        }
        let built = CachedExtensionMessages { raw, strings };
        if let Ok(mut cache) = self.messages_cache.write() {
            cache.insert(ext_id.to_string(), built.clone());
        }
        built
    }

    pub fn load_messages_for_extension(
        &self,
        ext_id: &str,
    ) -> serde_json::Map<String, serde_json::Value> {
        self.load_cached_messages(ext_id).raw
    }

    pub fn load_string_messages_for_extension(&self, ext_id: &str) -> HashMap<String, String> {
        self.load_cached_messages(ext_id).strings
    }

    pub fn load_manifest_json_for_extension(&self, ext_id: &str) -> serde_json::Value {
        if let Ok(cache) = self.manifest_json_cache.read() {
            if let Some(hit) = cache.get(ext_id) {
                return hit.clone();
            }
        }
        let Some(ext) = self.get_extension(ext_id) else {
            return serde_json::json!({
                "manifest_version": 3,
                "name": "Aurora Extension",
                "version": "1.0"
            });
        };
        let manifest_path = ext.path.join("manifest.json");
        let parsed = fs::read_to_string(&manifest_path)
            .ok()
            .and_then(|raw| {
                let clean = raw.trim_start_matches('\u{feff}');
                serde_json::from_str::<serde_json::Value>(clean).ok()
            });
        let mut val = parsed.unwrap_or_else(|| {
            serde_json::to_value(&ext.manifest).unwrap_or_else(|_| serde_json::json!({}))
        });
        let string_msgs = self.load_string_messages_for_extension(ext_id);
        if !string_msgs.is_empty() {
            localize_manifest_json_value(&mut val, &string_msgs);
        }
        if let Ok(mut cache) = self.manifest_json_cache.write() {
            cache.insert(ext_id.to_string(), val.clone());
        }
        val
    }

    /// Returns the background service worker (MV3) or background scripts (MV2) declared by an extension.
    pub fn background_spec_for(&self, ext_id: &str) -> Option<BackgroundSpec> {
        let ext = self.get_extension(ext_id)?;
        let bg = ext.manifest.background.as_ref()?;
        if let Some(sw) = bg.service_worker.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let _ = resolve_safe_asset_in_dir(&ext.path, sw)?;
            let is_module = bg
                .worker_type
                .as_deref()
                .map(|t| t.eq_ignore_ascii_case("module"))
                .unwrap_or(false);
            return Some(BackgroundSpec::ServiceWorker {
                path: normalize_rel_url_path(sw),
                is_module,
            });
        }
        if let Some(scripts) = bg.scripts.as_ref() {
            let valid: Vec<String> = scripts
                .iter()
                .filter_map(|s| {
                    let trimmed = s.trim();
                    if trimmed.is_empty() {
                        return None;
                    }
                    resolve_safe_asset_in_dir(&ext.path, trimmed)?;
                    Some(normalize_rel_url_path(trimmed))
                })
                .collect();
            if !valid.is_empty() {
                return Some(BackgroundSpec::Scripts { paths: valid });
            }
        }
        None
    }

    /// Lists all enabled extensions that declare an MV3 service worker or MV2 background scripts.
    pub fn list_background_extensions(&self) -> Vec<(String, String, BackgroundSpec)> {
        let mut out = Vec::new();
        for ext in self.list_extensions() {
            if !ext.enabled {
                continue;
            }
            if let Some(spec) = self.background_spec_for(&ext.id) {
                out.push((ext.id, ext.manifest.name, spec));
            }
        }
        out
    }

    /// Checks installed Chromium / custom update_url extensions for newer versions, verifies CRX3 signatures,
    /// and atomically updates them while preserving enabled state.
    pub fn check_and_apply_updates(&self) -> Vec<ExtensionUpdateResult> {
        let extensions = self.list_extensions();
        let agent = ureq::AgentBuilder::new()
            .redirects(8)
            .timeout_connect(Duration::from_secs(15))
            .timeout_read(Duration::from_secs(45))
            .build();
        let mut results = Vec::new();

        for ext in extensions {
            let update_endpoint = ext
                .manifest
                .update_url
                .as_deref()
                .map(str::trim)
                .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
                .map(str::to_string)
                .or_else(|| {
                    if is_chromium_extension_id(&ext.id) {
                        if ext.source_label.contains("Edge") {
                            Some("https://edge.microsoft.com/extensionwebstorebase/v1/crx".to_string())
                        } else {
                            Some("https://clients2.google.com/service/update2/crx".to_string())
                        }
                    } else {
                        None
                    }
                });

            let Some(endpoint) = update_endpoint else {
                continue;
            };
            let local_ver = ext.manifest.version.trim().to_string();
            let sep = if endpoint.contains('?') { '&' } else { '?' };
            let check_url = format!(
                "{}{}os=win&arch=x64&prodversion={}&x=id%3D{}%26v%3D{}%26uc",
                endpoint,
                sep,
                CHROMIUM_CRX_PROD_VERSION,
                ext.id,
                if local_ver.is_empty() { "0.0.0" } else { local_ver.as_str() }
            );

            let xml_resp = match agent
                .get(&check_url)
                .set("User-Agent", "Mozilla/5.0 AuroraBrowser/131.0")
                .call()
            {
                Ok(r) => r,
                Err(e) => {
                    results.push(ExtensionUpdateResult {
                        ext_id: ext.id,
                        name: ext.manifest.name,
                        old_version: local_ver,
                        new_version: None,
                        updated: false,
                        message: format!("Update check failed: {}", e),
                    });
                    continue;
                }
            };
            let mut xml_buf = String::new();
            if xml_resp
                .into_reader()
                .take(512 * 1024)
                .read_to_string(&mut xml_buf)
                .is_err()
            {
                continue;
            }
            let Some((remote_ver, codebase_url)) = parse_omaha_update_xml(&xml_buf) else {
                continue;
            };
            if compare_ext_versions(&remote_ver, &local_ver) != std::cmp::Ordering::Greater {
                continue;
            }
            let crx_resp = match agent
                .get(&codebase_url)
                .set("User-Agent", "Mozilla/5.0 AuroraBrowser/131.0")
                .call()
            {
                Ok(r) => r,
                Err(e) => {
                    results.push(ExtensionUpdateResult {
                        ext_id: ext.id,
                        name: ext.manifest.name,
                        old_version: local_ver,
                        new_version: Some(remote_ver),
                        updated: false,
                        message: format!("Download failed: {}", e),
                    });
                    continue;
                }
            };
            let mut bytes = Vec::with_capacity(64 * 1024);
            if crx_resp
                .into_reader()
                .take((MAX_CRX_DOWNLOAD_BYTES + 1) as u64)
                .read_to_end(&mut bytes)
                .is_err()
                || bytes.len() > MAX_CRX_DOWNLOAD_BYTES
            {
                continue;
            }
            let expected_id = if is_chromium_extension_id(&ext.id) {
                Some(ext.id.as_str())
            } else {
                None
            };
            let verify = match verify_crx_package(&bytes, expected_id) {
                Ok(v) => v,
                Err(e) => {
                    results.push(ExtensionUpdateResult {
                        ext_id: ext.id,
                        name: ext.manifest.name,
                        old_version: local_ver,
                        new_version: Some(remote_ver),
                        updated: false,
                        message: format!("Rejected update (signature check failed): {}", e),
                    });
                    continue;
                }
            };
            let was_enabled = ext.enabled;
            if let Err(e) = extract_crx_or_zip_to_dir(&bytes, &ext.path) {
                results.push(ExtensionUpdateResult {
                    ext_id: ext.id,
                    name: ext.manifest.name,
                    old_version: local_ver,
                    new_version: Some(remote_ver),
                    updated: false,
                    message: format!("Extract failed: {}", e),
                });
                continue;
            }
            self.record_verification(&ext.id, verify.verified, verify.signer_fingerprint);
            if let Ok(reloaded) = self.load_unpacked_dir(&ext.path) {
                self.set_enabled(&ext.id, was_enabled);
                results.push(ExtensionUpdateResult {
                    ext_id: ext.id,
                    name: reloaded.manifest.name,
                    old_version: local_ver,
                    new_version: Some(remote_ver.clone()),
                    updated: true,
                    message: format!("Updated to v{}", remote_ver),
                });
            }
        }
        results
    }

    pub fn icon_path_for(&self, ext_id: &str) -> Option<PathBuf> {
        let ext = self.get_extension(ext_id)?;
        let rel = ext.manifest.best_icon_rel_path()?;
        resolve_safe_asset_in_dir(&ext.path, &rel)
    }

    /// Collects all active content script CSS & JS rules from enabled extensions for instant CEF injection.
    pub fn collect_live_scripts(
        &self,
        prefs_by_id: &HashMap<String, crate::modules::settings_store::ExtensionPermissionPrefs>,
    ) -> Vec<LiveExtensionScript> {
        let mut out = Vec::new();
        for ext in self.list_extensions() {
            if !ext.enabled {
                continue;
            }
            let prefs = prefs_by_id.get(&ext.id).cloned().unwrap_or_default();
            let site_access = if prefs.site_access.trim().is_empty() {
                "On all sites".to_string()
            } else {
                prefs.site_access.clone()
            };

            let string_msgs = self.load_string_messages_for_extension(&ext.id);
            let raw_msgs = self.load_messages_for_extension(&ext.id);
            let messages_raw_json = if raw_msgs.is_empty() {
                "{}".to_string()
            } else {
                serde_json::to_string(&raw_msgs).unwrap_or_else(|_| "{}".to_string())
            };
            let manifest_raw_json = serde_json::to_string(&self.load_manifest_json_for_extension(&ext.id))
                .unwrap_or_else(|_| "{}".to_string());
            let manifest_name = ext.manifest.name.clone();
            let manifest_version_str = ext.manifest.version.clone();

            if let Some(rules) = ext.manifest.content_scripts.as_ref() {
                for rule in rules {
                    if rule.matches.is_empty() {
                        continue;
                    }
                    let mut css_contents = Vec::new();
                    if let Some(ref css_files) = rule.css {
                        for rel in css_files {
                            if let Some(p) = resolve_safe_asset_in_dir(&ext.path, rel) {
                                if let Ok(text) = fs::read_to_string(&p) {
                                    if !text.trim().is_empty() {
                                        let localized = if text.contains("__MSG_") && !string_msgs.is_empty() {
                                            replace_msg_tokens(&text, &string_msgs)
                                        } else {
                                            text
                                        };
                                        css_contents.push(localized);
                                    }
                                }
                            }
                        }
                    }
                    let mut js_contents = Vec::new();
                    if let Some(ref js_files) = rule.js {
                        for rel in js_files {
                            if let Some(p) = resolve_safe_asset_in_dir(&ext.path, rel) {
                                if let Ok(text) = fs::read_to_string(&p) {
                                    if !text.trim().is_empty() {
                                        js_contents.push(text);
                                    }
                                }
                            }
                        }
                    }
                    if !css_contents.is_empty() || !js_contents.is_empty() {
                        let run_at = rule
                            .run_at
                            .as_deref()
                            .map(|s| s.trim().to_ascii_lowercase())
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| "document_idle".to_string());
                        let world = rule
                            .world
                            .as_deref()
                            .map(|s| s.trim().to_ascii_uppercase())
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| "ISOLATED".to_string());
                        out.push(LiveExtensionScript {
                            ext_id: ext.id.clone(),
                            matches: rule.matches.clone(),
                            exclude_matches: rule.exclude_matches.clone().unwrap_or_default(),
                            css_contents,
                            js_contents,
                            site_access: site_access.clone(),
                            allow_incognito: prefs.allow_incognito,
                            allow_file_urls: prefs.allow_file_urls,
                            granted_permissions: prefs.granted_permissions.clone(),
                            granted_origins: prefs.granted_origins.clone(),
                            run_at,
                            all_frames: rule.all_frames.unwrap_or(false),
                            match_about_blank: rule.match_about_blank.unwrap_or(false),
                            world,
                            manifest_name: manifest_name.clone(),
                            manifest_version_str: manifest_version_str.clone(),
                            manifest_raw_json: manifest_raw_json.clone(),
                            messages_raw_json: messages_raw_json.clone(),
                        });
                    }
                }
            }

            if prefs.allow_user_scripts {
                let registered = self.get_user_scripts(&ext.id);
                for us in registered {
                    if us.matches.is_empty() || us.js_code.is_empty() {
                        continue;
                    }
                    let run_at = if us.run_at.trim().is_empty() {
                        "document_idle".to_string()
                    } else {
                        us.run_at.trim().to_ascii_lowercase()
                    };
                    let world = if us.world.trim().is_empty() {
                        "USER_SCRIPT".to_string()
                    } else {
                        us.world.trim().to_ascii_uppercase()
                    };
                    out.push(LiveExtensionScript {
                        ext_id: ext.id.clone(),
                        matches: us.matches,
                        exclude_matches: us.exclude_matches,
                        css_contents: Vec::new(),
                        js_contents: us.js_code,
                        site_access: site_access.clone(),
                        allow_incognito: prefs.allow_incognito,
                        allow_file_urls: prefs.allow_file_urls,
                        granted_permissions: prefs.granted_permissions.clone(),
                        granted_origins: prefs.granted_origins.clone(),
                        run_at,
                        all_frames: us.all_frames,
                        match_about_blank: false,
                        world,
                        manifest_name: manifest_name.clone(),
                        manifest_version_str: manifest_version_str.clone(),
                        manifest_raw_json: manifest_raw_json.clone(),
                        messages_raw_json: messages_raw_json.clone(),
                    });
                }
            }
        }
        out
    }

    pub fn get_dnr_dynamic_rules(&self, ext_id: &str) -> Vec<serde_json::Value> {
        self.dnr_dynamic_rules
            .read()
            .ok()
            .and_then(|m| m.get(ext_id).cloned())
            .unwrap_or_default()
    }

    pub fn update_dnr_dynamic_rules(
        &self,
        ext_id: &str,
        remove_ids: &[i64],
        add_rules: Vec<serde_json::Value>,
    ) {
        if let Ok(mut m) = self.dnr_dynamic_rules.write() {
            let entry = m.entry(ext_id.to_string()).or_default();
            if !remove_ids.is_empty() {
                entry.retain(|v| {
                    let id = v.get("id").and_then(|x| x.as_i64()).unwrap_or(-1);
                    !remove_ids.contains(&id)
                });
            }
            for r in add_rules {
                let id = r.get("id").and_then(|x| x.as_i64()).unwrap_or(-1);
                if id >= 0 {
                    entry.retain(|existing| {
                        existing.get("id").and_then(|x| x.as_i64()).unwrap_or(-2) != id
                    });
                }
                entry.push(r);
            }
        }
        self.bump_epoch();
    }

    pub fn get_dnr_session_rules(&self, ext_id: &str) -> Vec<serde_json::Value> {
        self.dnr_session_rules
            .read()
            .ok()
            .and_then(|m| m.get(ext_id).cloned())
            .unwrap_or_default()
    }

    pub fn update_dnr_session_rules(
        &self,
        ext_id: &str,
        remove_ids: &[i64],
        add_rules: Vec<serde_json::Value>,
    ) {
        if let Ok(mut m) = self.dnr_session_rules.write() {
            let entry = m.entry(ext_id.to_string()).or_default();
            if !remove_ids.is_empty() {
                entry.retain(|v| {
                    let id = v.get("id").and_then(|x| x.as_i64()).unwrap_or(-1);
                    !remove_ids.contains(&id)
                });
            }
            for r in add_rules {
                let id = r.get("id").and_then(|x| x.as_i64()).unwrap_or(-1);
                if id >= 0 {
                    entry.retain(|existing| {
                        existing.get("id").and_then(|x| x.as_i64()).unwrap_or(-2) != id
                    });
                }
                entry.push(r);
            }
        }
        self.bump_epoch();
    }

    pub fn get_dnr_enabled_rulesets(&self, ext_id: &str) -> Vec<String> {
        if let Ok(m) = self.dnr_enabled_rulesets.read() {
            if let Some(list) = m.get(ext_id) {
                return list.clone();
            }
        }
        if let Some(ext) = self.list_extensions().into_iter().find(|e| e.id == ext_id) {
            if let Some(ref cfg) = ext.manifest.declarative_net_request {
                return cfg
                    .rule_resources
                    .iter()
                    .filter(|r| r.enabled)
                    .map(|r| r.id.clone())
                    .collect();
            }
        }
        Vec::new()
    }

    pub fn update_dnr_enabled_rulesets(
        &self,
        ext_id: &str,
        disable_ids: &[String],
        enable_ids: &[String],
    ) {
        let mut current = self.get_dnr_enabled_rulesets(ext_id);
        if !disable_ids.is_empty() {
            current.retain(|id| !disable_ids.iter().any(|d| d == id));
        }
        for id in enable_ids {
            if !id.trim().is_empty() && !current.contains(id) {
                current.push(id.clone());
            }
        }
        if let Ok(mut m) = self.dnr_enabled_rulesets.write() {
            m.insert(ext_id.to_string(), current);
        }
        self.bump_epoch();
    }

    pub fn collect_compiled_dnr_rules(&self) -> Vec<CompiledDnrRule> {
        let mut out = Vec::new();
        for ext in self.list_extensions() {
            if !ext.enabled {
                continue;
            }
            if let Some(ref cfg) = ext.manifest.declarative_net_request {
                let enabled_sets = self.get_dnr_enabled_rulesets(&ext.id);
                for res in &cfg.rule_resources {
                    if !enabled_sets.contains(&res.id) {
                        continue;
                    }
                    if let Some(p) = resolve_safe_asset_in_dir(&ext.path, &res.path) {
                        if let Ok(raw) = fs::read_to_string(&p) {
                            if let Ok(serde_json::Value::Array(arr)) =
                                serde_json::from_str::<serde_json::Value>(&raw)
                            {
                                for val in arr {
                                    if let Some(rule) =
                                        parse_dnr_rule_json(&ext.id, &val, true, false)
                                    {
                                        out.push(rule);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            for val in self.get_dnr_dynamic_rules(&ext.id) {
                if let Some(rule) = parse_dnr_rule_json(&ext.id, &val, false, false) {
                    out.push(rule);
                }
            }
            for val in self.get_dnr_session_rules(&ext.id) {
                if let Some(rule) = parse_dnr_rule_json(&ext.id, &val, false, true) {
                    out.push(rule);
                }
            }
        }
        out.sort_by(|a, b| {
            b.priority
                .cmp(&a.priority)
                .then_with(|| {
                    let a_allow = matches!(a.action, DnrActionKind::Allow);
                    let b_allow = matches!(b.action, DnrActionKind::Allow);
                    b_allow.cmp(&a_allow)
                })
        });
        out
    }

    pub fn register_user_scripts(&self, ext_id: &str, scripts: Vec<UserScriptRecord>) {
        if let Ok(mut m) = self.user_scripts.write() {
            let entry = m.entry(ext_id.to_string()).or_default();
            for s in scripts {
                entry.retain(|x| x.id != s.id);
                entry.push(s);
            }
        }
        self.bump_epoch();
    }

    pub fn update_user_scripts(&self, ext_id: &str, scripts: Vec<UserScriptRecord>) {
        self.register_user_scripts(ext_id, scripts);
    }

    pub fn unregister_user_scripts(&self, ext_id: &str, ids: Option<&[String]>) {
        if let Ok(mut m) = self.user_scripts.write() {
            if let Some(entry) = m.get_mut(ext_id) {
                match ids {
                    Some(list) => entry.retain(|s| !list.iter().any(|id| id == &s.id)),
                    None => entry.clear(),
                }
            }
        }
        self.bump_epoch();
    }

    pub fn get_user_scripts(&self, ext_id: &str) -> Vec<UserScriptRecord> {
        self.user_scripts
            .read()
            .ok()
            .and_then(|m| m.get(ext_id).cloned())
            .unwrap_or_default()
    }

    pub fn increment_blocked_count(&self, ext_id: &str, delta: u64) {
        if let Ok(mut m) = self.blocked_counts.write() {
            *m.entry(ext_id.to_string()).or_insert(0) += delta;
        }
    }

    pub fn blocked_count_for(&self, ext_id: &str) -> u64 {
        self.blocked_counts
            .read()
            .ok()
            .and_then(|m| m.get(ext_id).copied())
            .unwrap_or(0)
    }

    /// Aurora manages extension popups and MV2/MV3 scripts natively inside Alloy viewports.
    /// Explicitly disable CEF 131's Chrome-bootstrap extension subsystem so it never spawns rogue "Chromium" windows.
    pub fn cef_extension_flags(&self) -> Vec<String> {
        vec![
            "--disable-extensions".to_string(),
            "--disable-component-extensions-with-background-pages".to_string(),
        ]
    }
}

pub fn parse_dnr_rule_json(
    ext_id: &str,
    val: &serde_json::Value,
    is_static: bool,
    is_session: bool,
) -> Option<CompiledDnrRule> {
    let id = val.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
    let priority = val.get("priority").and_then(|v| v.as_i64()).unwrap_or(1);
    let action_obj = val.get("action")?;
    let action_type = action_obj
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let action = match action_type.as_str() {
        "block" => DnrActionKind::Block,
        "allow" | "allowallrequests" => DnrActionKind::Allow,
        "redirect" => {
            let redir = action_obj.get("redirect")?;
            let url = redir.get("url").and_then(|v| v.as_str())?.trim().to_string();
            if url.is_empty() {
                return None;
            }
            DnrActionKind::Redirect { url }
        }
        "modifyheaders" => {
            let mut request_headers = Vec::new();
            if let Some(arr) = action_obj
                .get("requestHeaders")
                .and_then(|v| v.as_array())
            {
                for h in arr {
                    let name = h
                        .get("header")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let op = h
                        .get("operation")
                        .and_then(|v| v.as_str())
                        .unwrap_or("set")
                        .trim()
                        .to_ascii_lowercase();
                    let value = h
                        .get("value")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    if !name.is_empty() {
                        request_headers.push((name, op, value));
                    }
                }
            }
            if request_headers.is_empty() {
                return None;
            }
            DnrActionKind::ModifyHeaders { request_headers }
        }
        _ => return None,
    };

    let cond = val.get("condition").cloned().unwrap_or_default();
    let url_filter = cond
        .get("urlFilter")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let is_url_filter_case_sensitive = cond
        .get("isUrlFilterCaseSensitive")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let str_vec = |key: &str| -> Vec<String> {
        cond.get(key)
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(|s| s.trim().to_ascii_lowercase()))
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    };
    let initiator_domains = {
        let mut v = str_vec("initiatorDomains");
        if v.is_empty() {
            v = str_vec("domains");
        }
        v
    };
    let excluded_initiator_domains = {
        let mut v = str_vec("excludedInitiatorDomains");
        if v.is_empty() {
            v = str_vec("excludedDomains");
        }
        v
    };
    let request_domains = str_vec("requestDomains");
    let excluded_request_domains = str_vec("excludedRequestDomains");
    let resource_types = str_vec("resourceTypes");
    let excluded_resource_types = str_vec("excludedResourceTypes");

    Some(CompiledDnrRule {
        ext_id: ext_id.to_string(),
        id,
        priority,
        url_filter,
        is_url_filter_case_sensitive,
        initiator_domains,
        excluded_initiator_domains,
        request_domains,
        excluded_request_domains,
        resource_types,
        excluded_resource_types,
        action,
        is_static,
        is_session,
    })
}

fn dnr_domain_matches(host: &str, domain: &str) -> bool {
    let h = host.trim().to_ascii_lowercase();
    let d = domain.trim().trim_start_matches('.').to_ascii_lowercase();
    if d.is_empty() || h.is_empty() {
        return false;
    }
    h == d || h.ends_with(&format!(".{}", d))
}

fn match_dnr_wildcard(pattern: &str, text: &str) -> bool {
    if !pattern.contains('*') && !pattern.contains('^') {
        return text.contains(pattern);
    }
    let p_bytes: Vec<char> = pattern.chars().collect();
    let t_bytes: Vec<char> = text.chars().collect();
    let is_sep = |c: char| matches!(c, '/' | '?' | '&' | '=' | ':' | '#' | ';' | ',');
    let mut ti = 0usize;
    while ti <= t_bytes.len() {
        let mut pi = 0usize;
        let mut tj = ti;
        let mut star_pi: Option<usize> = None;
        let mut star_tj = 0usize;
        let mut ok = true;
        while pi < p_bytes.len() {
            let pc = p_bytes[pi];
            if pc == '*' {
                star_pi = Some(pi);
                star_tj = tj;
                pi += 1;
                continue;
            }
            let ch_match = if pc == '^' {
                tj == t_bytes.len() || is_sep(t_bytes[tj])
            } else {
                tj < t_bytes.len() && t_bytes[tj] == pc
            };
            if ch_match {
                pi += 1;
                if !(pc == '^' && tj == t_bytes.len()) {
                    tj += 1;
                }
            } else if let Some(sp) = star_pi {
                star_tj += 1;
                if star_tj > t_bytes.len() {
                    ok = false;
                    break;
                }
                pi = sp + 1;
                tj = star_tj;
            } else {
                ok = false;
                break;
            }
        }
        if ok && pi == p_bytes.len() {
            return true;
        }
        ti += 1;
    }
    false
}

pub fn match_dnr_url_filter(
    raw_filter: &str,
    url: &str,
    req_host: &str,
    case_sensitive: bool,
) -> bool {
    let filter_owned = if case_sensitive {
        raw_filter.to_string()
    } else {
        raw_filter.to_ascii_lowercase()
    };
    let url_owned = if case_sensitive {
        url.to_string()
    } else {
        url.to_ascii_lowercase()
    };
    let f = filter_owned.as_str();
    let u = url_owned.as_str();
    if f.is_empty() || f == "*" {
        return true;
    }
    if let Some(rest) = f.strip_prefix("||") {
        let host_part = rest
            .split(|c| matches!(c, '/' | '^' | '?' | ':' | '*'))
            .next()
            .unwrap_or("");
        if !host_part.is_empty() && !dnr_domain_matches(req_host, host_part) {
            return false;
        }
        if rest.len() == host_part.len() {
            return true;
        }
        let sub_pat = rest.trim_end_matches('|');
        let matched = match_dnr_wildcard(sub_pat, u);
        if rest.ends_with('|') {
            return matched && u.ends_with(sub_pat.split('*').last().unwrap_or(""));
        }
        return matched;
    }
    let anchor_start = f.starts_with('|');
    let anchor_end = f.ends_with('|');
    let body = f.trim_start_matches('|').trim_end_matches('|');
    if anchor_start {
        if let Some(prefix) = body.split(['*', '^']).next() {
            if !u.starts_with(prefix) {
                return false;
            }
        }
    }
    if anchor_end {
        if let Some(suffix) = body.split(['*', '^']).last() {
            if !suffix.is_empty() && !u.ends_with(suffix) {
                return false;
            }
        }
    }
    match_dnr_wildcard(body, u)
}

pub fn evaluate_dnr_rules(
    rules: &[CompiledDnrRule],
    url: &str,
    req_host: &str,
    initiator_host: &str,
    resource_type: &str,
) -> Option<DnrRuleMatch> {
    let rtype = resource_type.trim().to_ascii_lowercase();
    let mut header_mods: Vec<(String, String, String)> = Vec::new();
    let mut header_ext = String::new();
    for rule in rules {
        if !rule.resource_types.is_empty() && !rule.resource_types.contains(&rtype) {
            continue;
        }
        if !rule.excluded_resource_types.is_empty()
            && rule.excluded_resource_types.contains(&rtype)
        {
            continue;
        }
        if !rule.request_domains.is_empty()
            && !rule
                .request_domains
                .iter()
                .any(|d| dnr_domain_matches(req_host, d))
        {
            continue;
        }
        if rule
            .excluded_request_domains
            .iter()
            .any(|d| dnr_domain_matches(req_host, d))
        {
            continue;
        }
        if !rule.initiator_domains.is_empty()
            && !rule
                .initiator_domains
                .iter()
                .any(|d| dnr_domain_matches(initiator_host, d))
        {
            continue;
        }
        if rule
            .excluded_initiator_domains
            .iter()
            .any(|d| dnr_domain_matches(initiator_host, d))
        {
            continue;
        }
        if let Some(ref f) = rule.url_filter {
            if !match_dnr_url_filter(f, url, req_host, rule.is_url_filter_case_sensitive) {
                continue;
            }
        }
        match &rule.action {
            DnrActionKind::Allow => return Some(DnrRuleMatch::Allow),
            DnrActionKind::Block => {
                return Some(DnrRuleMatch::Block {
                    ext_id: rule.ext_id.clone(),
                });
            }
            DnrActionKind::Redirect { url: redir_url } => {
                return Some(DnrRuleMatch::Redirect {
                    ext_id: rule.ext_id.clone(),
                    url: redir_url.clone(),
                });
            }
            DnrActionKind::ModifyHeaders { request_headers } => {
                header_ext = rule.ext_id.clone();
                header_mods.extend(request_headers.iter().cloned());
            }
        }
    }
    if !header_mods.is_empty() {
        return Some(DnrRuleMatch::ModifyHeaders {
            ext_id: header_ext,
            headers: header_mods,
        });
    }
    None
}

fn resolve_safe_asset_in_dir(root_dir: &Path, rel_path: &str) -> Option<PathBuf> {
    let trimmed = rel_path.trim().trim_start_matches('/').trim_start_matches('\\');
    if trimmed.is_empty() {
        return None;
    }
    let clean_rel = Path::new(trimmed);
    for comp in clean_rel.components() {
        match comp {
            std::path::Component::Normal(_) => {}
            _ => return None,
        }
    }
    let root_canon = fs::canonicalize(root_dir).ok()?;
    let candidate = root_canon.join(clean_rel);
    let target_canon = fs::canonicalize(&candidate).ok()?;
    if target_canon.starts_with(&root_canon) && target_canon.is_file() {
        Some(target_canon)
    } else {
        None
    }
}

pub fn path_to_file_url(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let forward = stripped.replace('\\', "/");
    format!("file:///{}", forward.trim_start_matches('/'))
}

fn normalize_rel_url_path(rel_path: &str) -> String {
    rel_path
        .trim()
        .replace('\\', "/")
        .trim_start_matches("./")
        .trim_start_matches('/')
        .to_string()
}

fn strip_json_comments_and_trailing_commas(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut in_str = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            let ch = input[i..].chars().next().unwrap_or('\0');
            out.push(ch);
            if ch == '\\' && i + ch.len_utf8() < bytes.len() {
                let esc = input[i + ch.len_utf8()..].chars().next().unwrap_or('\0');
                out.push(esc);
                i += ch.len_utf8() + esc.len_utf8();
                continue;
            }
            if ch == '"' {
                in_str = false;
            }
            i += ch.len_utf8();
            continue;
        }
        if b == b'"' {
            in_str = true;
            out.push('"');
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() {
            if bytes[i + 1] == b'/' {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            if bytes[i + 1] == b'*' {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    // Strip trailing commas before `}` or `]` outside strings
    let mut cleaned = String::with_capacity(out.len());
    let chars: Vec<char> = out.chars().collect();
    let mut idx = 0usize;
    let mut str_mode = false;
    while idx < chars.len() {
        let c = chars[idx];
        if str_mode {
            cleaned.push(c);
            if c == '\\' && idx + 1 < chars.len() {
                cleaned.push(chars[idx + 1]);
                idx += 2;
                continue;
            }
            if c == '"' {
                str_mode = false;
            }
            idx += 1;
            continue;
        }
        if c == '"' {
            str_mode = true;
            cleaned.push(c);
            idx += 1;
            continue;
        }
        if c == ',' {
            let mut look = idx + 1;
            while look < chars.len() && chars[look].is_ascii_whitespace() {
                look += 1;
            }
            if look < chars.len() && (chars[look] == '}' || chars[look] == ']') {
                idx += 1;
                continue;
            }
        }
        cleaned.push(c);
        idx += 1;
    }
    cleaned
}

fn load_extension_messages_raw(
    ext_dir: &Path,
    default_locale: Option<&str>,
) -> serde_json::Map<String, serde_json::Value> {
    let locales_dir = ext_dir.join("_locales");
    let mut discovered: Vec<String> = Vec::new();
    if let Ok(entries) = fs::read_dir(&locales_dir) {
        discovered = entries
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        discovered.sort();
    }

    let mut candidate_locales: Vec<String> = Vec::new();
    let mut push_locale_match = |want: &str| {
        let norm = want.trim().replace('-', "_");
        if norm.is_empty() {
            return;
        }
        // 1. Exact case-insensitive match against discovered folders (handles en-US -> en_US)
        if let Some(found) = discovered
            .iter()
            .find(|d| d.replace('-', "_").eq_ignore_ascii_case(&norm))
        {
            if !candidate_locales
                .iter()
                .any(|c| c.eq_ignore_ascii_case(found))
            {
                candidate_locales.push(found.clone());
            }
        } else if !candidate_locales
            .iter()
            .any(|c| c.eq_ignore_ascii_case(&norm))
        {
            candidate_locales.push(norm.clone());
        }
        // 2. Base language fallback (e.g., en_US -> en, zh_CN -> zh)
        if let Some((base, _)) = norm.split_once('_') {
            if let Some(found) = discovered
                .iter()
                .find(|d| d.replace('-', "_").eq_ignore_ascii_case(base))
            {
                if !candidate_locales
                    .iter()
                    .any(|c| c.eq_ignore_ascii_case(found))
                {
                    candidate_locales.push(found.clone());
                }
            }
        }
    };

    if let Some(def) = default_locale {
        push_locale_match(def);
    }
    for fallback in ["en", "en_US", "en_GB"] {
        push_locale_match(fallback);
    }
    for loc in &discovered {
        if !candidate_locales
            .iter()
            .any(|l| l.eq_ignore_ascii_case(loc))
        {
            candidate_locales.push(loc.clone());
        }
    }

    for loc in candidate_locales {
        let msg_path = locales_dir.join(&loc).join("messages.json");
        let Ok(raw) = fs::read_to_string(&msg_path) else {
            continue;
        };
        let clean = raw.trim_start_matches('\u{feff}');
        let parsed = serde_json::from_str::<serde_json::Value>(clean).or_else(|_| {
            let relaxed = strip_json_comments_and_trailing_commas(clean);
            serde_json::from_str::<serde_json::Value>(&relaxed)
        });
        if let Ok(serde_json::Value::Object(map)) = parsed {
            if !map.is_empty() {
                let mut lowered = serde_json::Map::with_capacity(map.len());
                for (k, v) in map {
                    lowered.insert(k.to_ascii_lowercase(), v);
                }
                return lowered;
            }
        }
    }

    serde_json::Map::new()
}

fn localize_manifest_json_value(val: &mut serde_json::Value, messages: &HashMap<String, String>) {
    match val {
        serde_json::Value::String(s) => {
            if s.contains("__MSG_") {
                *s = replace_msg_tokens(s, messages);
            }
        }
        serde_json::Value::Array(arr) => {
            for item in arr.iter_mut() {
                localize_manifest_json_value(item, messages);
            }
        }
        serde_json::Value::Object(obj) => {
            for v in obj.values_mut() {
                localize_manifest_json_value(v, messages);
            }
        }
        _ => {}
    }
}

fn resolve_manifest_localization(ext_dir: &Path, manifest: &mut ExtensionManifest) {
    let needs_name = manifest.name.contains("__MSG_");
    let needs_desc = manifest
        .description
        .as_deref()
        .map(|d| d.contains("__MSG_"))
        .unwrap_or(false);
    if !needs_name && !needs_desc {
        return;
    }

    let raw_messages = load_extension_messages_raw(ext_dir, manifest.default_locale.as_deref());
    let mut messages: HashMap<String, String> = HashMap::with_capacity(raw_messages.len());
    for (k, v) in raw_messages {
        if let Some(msg) = v.get("message").and_then(|m| m.as_str()) {
            messages.insert(k, msg.to_string());
        }
    }
    if messages.is_empty() {
        return;
    }

    manifest.name = replace_msg_tokens(&manifest.name, &messages);
    if let Some(ref desc) = manifest.description {
        manifest.description = Some(replace_msg_tokens(desc, &messages));
    }
}

pub fn replace_msg_tokens(input: &str, messages: &HashMap<String, String>) -> String {
    let mut out = input.to_string();
    let mut cursor = 0usize;
    let mut replacements = 0usize;
    while cursor < out.len() && replacements < 256 {
        let Some(rel_start) = out[cursor..].find("__MSG_") else {
            break;
        };
        let start = cursor + rel_start;
        let rest_start = start + 6;
        if rest_start >= out.len() {
            break;
        }
        let Some(end_rel) = out[rest_start..].find("__") else {
            break;
        };
        let key = &out[rest_start..rest_start + end_rel];
        let replacement = messages
            .get(&key.to_ascii_lowercase())
            .cloned()
            .unwrap_or_else(|| key.to_string());
        let end = rest_start + end_rel + 2;
        out.replace_range(start..end, &replacement);
        cursor = (start + replacement.len()).min(out.len());
        replacements += 1;
    }
    out
}

/// Safe JSON serialization for embedding inside an inline `<script>` tag.
fn json_for_inline_script(val: &serde_json::Value) -> String {
    serde_json::to_string(val)
        .unwrap_or_else(|_| "{}".to_string())
        .replace("</", "<\\/")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// Single-source-of-truth WebExtension API polyfill injected synchronously at the
/// start of `<head>` for HTTP-served extension popups/options pages, and reused
/// by the fallback `file:///` / content-script shim.
pub struct ExtensionPolyfillContext<'a> {
    pub ext_id: &'a str,
    pub ext_base_url: &'a str,
    pub manifest: &'a serde_json::Value,
    pub messages: &'a serde_json::Map<String, serde_json::Value>,
    pub storage_local: &'a serde_json::Value,
    pub storage_sync: &'a serde_json::Value,
    pub storage_session: &'a serde_json::Value,
    pub granted_permissions: &'a [String],
    pub granted_origins: &'a [String],
    pub badge_text: &'a str,
    pub badge_color: &'a str,
    pub badge_text_color: &'a str,
    pub active_tab_url: &'a str,
    pub active_tab_title: &'a str,
    pub active_tab_incognito: bool,
    pub options_url: Option<&'a str>,
    pub popup_url: Option<&'a str>,
    pub api_base_url: Option<&'a str>,
    pub is_popup: bool,
    pub is_background: bool,
}

pub fn build_extension_polyfill_js(ctx: &ExtensionPolyfillContext<'_>) -> String {
    let ext_id_json = json_for_inline_script(&serde_json::Value::String(ctx.ext_id.to_string()));
    let ext_base_json =
        json_for_inline_script(&serde_json::Value::String(ctx.ext_base_url.to_string()));
    let manifest_json = json_for_inline_script(ctx.manifest);
    let messages_json = json_for_inline_script(&serde_json::Value::Object(ctx.messages.clone()));
    let local_json = json_for_inline_script(ctx.storage_local);
    let sync_json = json_for_inline_script(ctx.storage_sync);
    let session_json = json_for_inline_script(ctx.storage_session);
    let granted_perms_json = json_for_inline_script(&serde_json::json!(ctx.granted_permissions));
    let granted_origins_json = json_for_inline_script(&serde_json::json!(ctx.granted_origins));
    let badge_text_json =
        json_for_inline_script(&serde_json::Value::String(ctx.badge_text.to_string()));
    let badge_color_json =
        json_for_inline_script(&serde_json::Value::String(ctx.badge_color.to_string()));
    let badge_text_color_json =
        json_for_inline_script(&serde_json::Value::String(ctx.badge_text_color.to_string()));
    let tab_url_json =
        json_for_inline_script(&serde_json::Value::String(ctx.active_tab_url.to_string()));
    let tab_title_json =
        json_for_inline_script(&serde_json::Value::String(ctx.active_tab_title.to_string()));
    let tab_incog_js = if ctx.active_tab_incognito { "true" } else { "false" };
    let options_url_json = match ctx.options_url {
        Some(u) => json_for_inline_script(&serde_json::Value::String(u.to_string())),
        None => "null".to_string(),
    };
    let popup_url_json = match ctx.popup_url {
        Some(u) => json_for_inline_script(&serde_json::Value::String(u.to_string())),
        None => "null".to_string(),
    };
    let api_base_json = match ctx.api_base_url {
        Some(u) => json_for_inline_script(&serde_json::Value::String(u.to_string())),
        None => "null".to_string(),
    };
    let is_popup_js = if ctx.is_popup { "true" } else { "false" };
    let is_bg_js = if ctx.is_background { "true" } else { "false" };

    format!(
        r#"(function(){{
  if (window.__auroraPolyfillLoaded) return;
  window.__auroraPolyfillLoaded = true;

  var EXT_ID = {ext_id_json};
  var EXT_BASE = {ext_base_json};
  var MANIFEST = {manifest_json};
  var I18N_MESSAGES = {messages_json};
  var INIT_LOCAL = {local_json};
  var INIT_SYNC = {sync_json};
  var INIT_SESSION = {session_json};
  var GRANTED_PERMS = Array.isArray({granted_perms_json}) ? {granted_perms_json} : [];
  var GRANTED_ORIGINS = Array.isArray({granted_origins_json}) ? {granted_origins_json} : [];
  var INIT_BADGE_TEXT = {badge_text_json};
  var INIT_BADGE_COLOR = {badge_color_json};
  var INIT_BADGE_TEXT_COLOR = {badge_text_color_json};
  var OPTIONS_URL = {options_url_json};
  var POPUP_URL = {popup_url_json};
  var API_BASE = {api_base_json};
  var IS_POPUP = {is_popup_js};
  var IS_BG = {is_bg_js};
  var CLIENT_ROLE = IS_BG ? 'bg' : (IS_POPUP ? 'popup' : 'page');
  var CLIENT_ID = CLIENT_ROLE + '_' + Math.random().toString(36).slice(2) + '_' + Date.now().toString(36);

  var ACTIVE_TAB = {{
    id: 1,
    index: 0,
    windowId: 1,
    active: true,
    highlighted: true,
    selected: true,
    pinned: false,
    audible: false,
    discarded: false,
    autoDiscardable: true,
    incognito: {tab_incog_js},
    status: 'complete',
    url: {tab_url_json},
    pendingUrl: '',
    title: {tab_title_json},
    favIconUrl: ''
  }};
  window.__auroraActiveTab = ACTIVE_TAB;

  function cloneVal(v){{
    if (v === undefined) return undefined;
    try {{ return JSON.parse(JSON.stringify(v)); }} catch(_e) {{ return v; }}
  }}

  function postJson(path, payload){{
    if (!API_BASE) return Promise.resolve(null);
    try {{
      return fetch(API_BASE + path, {{
        method: 'POST',
        headers: {{ 'Content-Type': 'application/json' }},
        body: JSON.stringify(payload || {{}}),
        keepalive: true
      }}).then(function(r){{ return r.ok ? r.json().catch(function(){{ return null; }}) : null; }}).catch(function(){{ return null; }});
    }} catch(_e) {{ return Promise.resolve(null); }}
  }}

  function resolveExtUrl(p){{
    var s = String(p || '');
    var cePrefix = 'chrome-extension://' + EXT_ID + '/';
    if (s.toLowerCase().indexOf(cePrefix.toLowerCase()) === 0) {{
      s = s.slice(cePrefix.length);
    }} else if (/^chrome-extension:\/\/[^/]+\//i.test(s)) {{
      s = s.replace(/^chrome-extension:\/\/[^/]+\//i, '');
    }}
    s = s.replace(/^\/+/, '');
    if (EXT_BASE) {{
      try {{ return new URL(s, EXT_BASE).href; }} catch(_e) {{ return EXT_BASE + s; }}
    }}
    try {{ return new URL(s, window.location.href).href; }} catch(_e) {{ return s; }}
  }}

  // Rewrite chrome-extension:// fetches & XHRs transparently to local HTTP extension host
  try {{
    var origFetch = window.fetch;
    if (typeof origFetch === 'function') {{
      window.fetch = function(input, init){{
        try {{
          if (typeof input === 'string' && /^chrome-extension:\/\//i.test(input)) {{
            input = resolveExtUrl(input);
          }} else if (input && typeof input.url === 'string' && /^chrome-extension:\/\//i.test(input.url)) {{
            input = new Request(resolveExtUrl(input.url), input);
          }}
        }} catch(_e) {{}}
        return origFetch.call(this, input, init);
      }};
    }}
    var origXhrOpen = XMLHttpRequest && XMLHttpRequest.prototype && XMLHttpRequest.prototype.open;
    if (typeof origXhrOpen === 'function') {{
      XMLHttpRequest.prototype.open = function(method, url){{
        try {{
          if (typeof url === 'string' && /^chrome-extension:\/\//i.test(url)) {{
            arguments[1] = resolveExtUrl(url);
          }}
        }} catch(_e) {{}}
        return origXhrOpen.apply(this, arguments);
      }};
    }}
  }} catch(_e) {{}}

  function makeEvent(){{
    var listeners = [];
    return {{
      addListener: function(fn){{ if (typeof fn === 'function' && listeners.indexOf(fn) === -1) listeners.push(fn); }},
      removeListener: function(fn){{ var i = listeners.indexOf(fn); if (i !== -1) listeners.splice(i, 1); }},
      hasListener: function(fn){{ return listeners.indexOf(fn) !== -1; }},
      hasListeners: function(){{ return listeners.length > 0; }},
      _getListeners: function(){{ return listeners.slice(); }},
      dispatch: function(){{
        var args = arguments;
        listeners.slice().forEach(function(fn){{ try {{ fn.apply(null, args); }} catch(_e) {{}} }});
      }}
    }};
  }}

  function makePromiseOrCb(value, cb){{
    if (typeof cb === 'function') {{
      Promise.resolve().then(function(){{
        c.runtime.lastError = null;
        try {{ cb(value); }} catch(_e) {{}}
      }});
    }}
    return Promise.resolve(value);
  }}

  function openExternalOrTab(url, newTab){{
    if (!url) return;
    var target = String(url);
    if (API_BASE && !/^javascript:/i.test(target)) {{
      postJson('/api/open', {{ url: target, newTab: newTab !== false }});
    }} else {{
      try {{ window.open(target, '_blank'); }} catch(_e) {{}}
    }}
  }}

  var c = window.chrome = window.chrome || {{}};
  window.browser = window.browser || c;
  try {{ if (typeof globalThis !== 'undefined') {{ globalThis.chrome = c; globalThis.browser = window.browser; }} }} catch(_e) {{}}
  try {{ if (typeof self !== 'undefined') {{ self.chrome = c; self.browser = window.browser; }} }} catch(_e) {{}}

  // --- Cross-context Extension Message Bus (BroadcastChannel + HTTP relay) ---
  var pendingReplies = {{}};
  var openPorts = {{}};
  var busChannel = null;
  var busSeq = 0;
  var seenBusIds = {{}};
  function markSeen(id){{
    if (!id) return false;
    if (seenBusIds[id]) return true;
    seenBusIds[id] = 1;
    var keys = Object.keys(seenBusIds);
    if (keys.length > 400) {{
      for (var i = 0; i < 200; i++) delete seenBusIds[keys[i]];
    }}
    return false;
  }}

  function busEmit(ev){{
    ev = ev || {{}};
    ev.fromClient = CLIENT_ID;
    ev.fromRole = CLIENT_ROLE;
    if (!ev.busId) ev.busId = CLIENT_ID + ':' + Math.random().toString(36).slice(2);
    markSeen(ev.busId);
    try {{ if (busChannel) busChannel.postMessage(ev); }} catch(_e) {{}}
    if (API_BASE) {{
      var endpoint = ev.kind === 'reply' ? '/bus/reply' : '/bus/send';
      postJson('/api/ext/' + encodeURIComponent(EXT_ID) + endpoint, ev);
    }}
  }}

  var rtOnMessage = makeEvent();
  var rtOnConnect = makeEvent();
  var rtOnInstalled = makeEvent();
  var rtOnStartup = makeEvent();
  var rtOnSuspend = makeEvent();
  var rtOnUpdateAvailable = makeEvent();

  function dispatchIncomingMessage(ev){{
    var listeners = rtOnMessage._getListeners();
    if (!listeners.length) return;
    var responded = false;
    var wantsAsync = false;
    var sendResp = function(resp){{
      if (responded) return;
      responded = true;
      busEmit({{
        kind: 'reply',
        toClient: ev.fromClient,
        reqId: ev.reqId,
        response: cloneVal(resp)
      }});
    }};
    var sender = ev.sender || {{ id: EXT_ID, url: ev.senderUrl || '', tab: ACTIVE_TAB }};
    for (var i = 0; i < listeners.length; i++) {{
      try {{
        var r = listeners[i](cloneVal(ev.message), sender, sendResp);
        if (r === true) {{
          wantsAsync = true;
        }} else if (r && typeof r.then === 'function') {{
          wantsAsync = true;
          r.then(function(val){{ if (val !== undefined) sendResp(val); }}).catch(function(){{}});
        }}
      }} catch(_e) {{}}
    }}
    if (!responded && !wantsAsync) {{
      // Synchronous listener chose not to send a response
    }}
  }}

  function makeLivePort(portId, name, remoteClient, senderObj){{
    var onMsg = makeEvent();
    var onDisc = makeEvent();
    var closed = false;
    var port = {{
      name: name || '',
      sender: senderObj || {{ id: EXT_ID, url: window.location.href, tab: ACTIVE_TAB }},
      onMessage: onMsg,
      onDisconnect: onDisc,
      postMessage: function(msg){{
        if (closed) return;
        busEmit({{ kind: 'port_msg', portId: portId, toClient: remoteClient || '', message: cloneVal(msg) }});
      }},
      disconnect: function(){{
        if (closed) return;
        closed = true;
        delete openPorts[portId];
        busEmit({{ kind: 'port_disc', portId: portId, toClient: remoteClient || '' }});
        try {{ onDisc.dispatch(port); }} catch(_e) {{}}
      }},
      _deliver: function(msg){{ if (!closed) onMsg.dispatch(cloneVal(msg), port); }},
      _remoteDisconnect: function(){{
        if (closed) return;
        closed = true;
        delete openPorts[portId];
        try {{ onDisc.dispatch(port); }} catch(_e) {{}}
      }}
    }};
    openPorts[portId] = port;
    return port;
  }}

  var storageAreasByName = {{}};
  var contextMenusApiState = {{}};
  var contextMenusOnClicked = makeEvent();
  var permOnAdded = makeEvent();
  var permOnRemoved = makeEvent();
  var syncPermissionsFromServer = function(){{}};

  function applyLiveActiveTab(t){{
    if (!t || typeof t !== 'object') return;
    if (typeof t.url === 'string') ACTIVE_TAB.url = t.url;
    if (typeof t.title === 'string') ACTIVE_TAB.title = t.title;
    if (typeof t.incognito === 'boolean') ACTIVE_TAB.incognito = t.incognito;
    if (typeof t.favIconUrl === 'string') ACTIVE_TAB.favIconUrl = t.favIconUrl;
  }}

  function handleBusEvent(ev){{
    if (!ev || typeof ev !== 'object') return;
    if (ev.fromClient === CLIENT_ID) return;
    if (ev.busId && markSeen(ev.busId)) return;
    if (ev.toClient && ev.toClient !== CLIENT_ID) return;
    if (ev.kind === 'msg') {{
      if (ev.target === 'bg' && !IS_BG) return;
      if (ev.target === 'content') return;
      dispatchIncomingMessage(ev);
    }} else if (ev.kind === 'reply') {{
      var p = pendingReplies[ev.reqId];
      if (p) {{
        delete pendingReplies[ev.reqId];
        p.resolve(ev.response);
      }}
    }} else if (ev.kind === 'port_open') {{
      if (ev.target === 'bg' && !IS_BG) return;
      if (ev.target === 'content') return;
      var incomingPort = makeLivePort(ev.portId, ev.name || '', ev.fromClient, ev.sender);
      rtOnConnect.dispatch(incomingPort);
    }} else if (ev.kind === 'port_msg') {{
      var targetPort = openPorts[ev.portId];
      if (targetPort) targetPort._deliver(ev.message);
    }} else if (ev.kind === 'port_disc') {{
      var discPort = openPorts[ev.portId];
      if (discPort) discPort._remoteDisconnect();
    }} else if (ev.kind === 'storage_change') {{
      var areaObj = storageAreasByName[ev.area];
      if (areaObj && areaObj._applyRemote) areaObj._applyRemote(ev.changes || {{}});
    }} else if (ev.kind === 'permissions_change') {{
      if (ev.action === 'add' || ev.added === true) {{
        var rawAddP = Array.isArray(ev.permissions) ? ev.permissions : [];
        var addedPerms = rawAddP.filter(function(p){{ return !isUrlPattern(p); }});
        var addedOrigins = (Array.isArray(ev.origins) ? ev.origins : []).concat(rawAddP.filter(isUrlPattern));
        addedPerms.forEach(function(p){{ if (GRANTED_PERMS.indexOf(p) === -1) GRANTED_PERMS.push(p); }});
        addedOrigins.forEach(function(o){{
          var no = String(o || '').trim();
          if (no && !GRANTED_ORIGINS.some(function(x){{ return String(x).trim().toLowerCase() === no.toLowerCase(); }})) GRANTED_ORIGINS.push(no);
        }});
        permOnAdded.dispatch({{ permissions: addedPerms.slice(), origins: addedOrigins.slice() }});
      }} else if (ev.action === 'remove' || ev.added === false) {{
        var rawRemP = Array.isArray(ev.permissions) ? ev.permissions : [];
        var remPerms = rawRemP.filter(function(p){{ return !isUrlPattern(p); }});
        var remOrigins = (Array.isArray(ev.origins) ? ev.origins : []).concat(rawRemP.filter(isUrlPattern));
        GRANTED_PERMS = GRANTED_PERMS.filter(function(p){{ return remPerms.indexOf(p) === -1; }});
        GRANTED_ORIGINS = GRANTED_ORIGINS.filter(function(o){{
          return !remOrigins.some(function(r){{ return originPatternsEquivalent(o, r); }});
        }});
        permOnRemoved.dispatch({{ permissions: remPerms.slice(), origins: remOrigins.slice() }});
      }} else {{
        syncPermissionsFromServer();
      }}
    }} else if (ev.kind === 'tab_event') {{
      var tObj = (ev.tab && typeof ev.tab === 'object') ? ev.tab : null;
      if (tObj) applyLiveActiveTab(tObj);
      var tabSnap = cloneVal(tObj || ACTIVE_TAB);
      var tidNum = (tabSnap && typeof tabSnap.id === 'number') ? tabSnap.id : 1;
      if (ev.event === 'updated') {{
        var chInfo = ev.changeInfo || {{ status: tabSnap.status || 'complete', url: tabSnap.url || '' }};
        try {{ c.tabs.onUpdated.dispatch(tidNum, chInfo, tabSnap); }} catch(_e) {{}}
        if (c.webNavigation && tabSnap.url) {{
          var navEv = {{ tabId: tidNum, url: tabSnap.url, frameId: 0, timeStamp: Date.now() }};
          try {{ c.webNavigation.onCommitted.dispatch(navEv); }} catch(_e) {{}}
          if (chInfo.status === 'complete') {{
            try {{ c.webNavigation.onCompleted.dispatch(navEv); }} catch(_e) {{}}
          }}
        }}
      }} else if (ev.event === 'activated') {{
        try {{ c.tabs.onActivated.dispatch({{ tabId: tidNum, windowId: 1 }}); }} catch(_e) {{}}
      }} else if (ev.event === 'created') {{
        try {{ c.tabs.onCreated.dispatch(tabSnap); }} catch(_e) {{}}
      }} else if (ev.event === 'removed') {{
        try {{ c.tabs.onRemoved.dispatch(tidNum, {{ windowId: 1, isWindowClosing: false }}); }} catch(_e) {{}}
      }}
    }} else if (ev.kind === 'context_menu_click') {{
      var itemId = ev.menuItemId;
      var itemMeta = contextMenusApiState[itemId];
      var info = cloneVal(ev.info || {{}});
      if (itemMeta && (itemMeta.type === 'checkbox' || itemMeta.type === 'radio')) {{
        info.wasChecked = !!itemMeta.checked;
        if (itemMeta.type === 'checkbox') {{
          itemMeta.checked = !itemMeta.checked;
        }} else {{
          itemMeta.checked = true;
        }}
        info.checked = !!itemMeta.checked;
      }}
      var tabInfo = cloneVal(ev.tab || ACTIVE_TAB);
      if (IS_BG || contextMenusOnClicked.hasListeners()) {{
        contextMenusOnClicked.dispatch(info, tabInfo);
      }}
    }} else if (ev.kind === 'command_event') {{
      if (c.commands && c.commands.onCommand) {{
        var cmdName = typeof ev.command === 'string' ? ev.command : '';
        if (cmdName && (IS_BG || c.commands.onCommand.hasListeners())) {{
          try {{ c.commands.onCommand.dispatch(cmdName, cloneVal(ev.tab || ACTIVE_TAB)); }} catch(_e) {{}}
        }}
      }}
    }} else if (ev.kind === 'web_request_event') {{
      if (c.webRequest && ev.details) {{
        try {{
          if (ev.phase === 'before' && c.webRequest.onBeforeRequest) c.webRequest.onBeforeRequest.dispatch(ev.details);
          else if (ev.phase === 'completed' && c.webRequest.onCompleted) c.webRequest.onCompleted.dispatch(ev.details);
        }} catch(_e) {{}}
      }}
    }}
  }}

  try {{
    if (typeof BroadcastChannel !== 'undefined') {{
      busChannel = new BroadcastChannel('aurora_ext_bus_' + EXT_ID);
      busChannel.onmessage = function(m){{ handleBusEvent(m.data); }};
    }}
  }} catch(_e) {{}}

  if (API_BASE) {{
    var pollActive = false;
    var pollBus = function(){{
      if (pollActive) return;
      pollActive = true;
      fetch(API_BASE + '/api/ext/' + encodeURIComponent(EXT_ID) + '/bus/poll?client=' + encodeURIComponent(CLIENT_ID) + '&since=' + busSeq + '&role=' + encodeURIComponent(CLIENT_ROLE))
        .then(function(r){{ return r.ok ? r.json() : null; }})
        .then(function(data){{
          if (data && typeof data.seq === 'number') busSeq = data.seq;
          if (data && data.activeTab) applyLiveActiveTab(data.activeTab);
          if (data && Array.isArray(data.events)) {{
            data.events.forEach(handleBusEvent);
          }}
        }})
        .catch(function(){{}})
        .then(function(){{ pollActive = false; }});
    }};
    setTimeout(pollBus, 40);
    setInterval(pollBus, IS_BG ? 200 : 280);
  }}

  function sendBusMessage(message, target, cb, timeoutMs){{
    var reqId = CLIENT_ID + '_r_' + Math.random().toString(36).slice(2);
    var senderObj = {{ id: EXT_ID, url: window.location.href, tab: IS_BG ? undefined : ACTIVE_TAB }};
    var resolved = false;
    var promise = new Promise(function(resolve){{
      var timer = setTimeout(function(){{
        if (resolved) return;
        resolved = true;
        delete pendingReplies[reqId];
        c.runtime.lastError = null;
        if (typeof cb === 'function') {{ try {{ cb(undefined); }} catch(_e) {{}} }}
        resolve(undefined);
      }}, timeoutMs || 4500);
      pendingReplies[reqId] = {{
        resolve: function(resp){{
          if (resolved) return;
          resolved = true;
          clearTimeout(timer);
          c.runtime.lastError = null;
          if (typeof cb === 'function') {{ try {{ cb(resp); }} catch(_e) {{}} }}
          resolve(resp);
        }}
      }};
    }});
    busEmit({{
      kind: 'msg',
      target: target || 'any',
      reqId: reqId,
      message: cloneVal(message),
      sender: senderObj
    }});
    return promise;
  }}

  function parseSendMessageArgs(args){{
    var cb = null;
    if (args.length > 0 && typeof args[args.length - 1] === 'function') {{
      cb = args.pop();
    }}
    var msg = args.length >= 2 && typeof args[0] === 'string' ? args[1] : args[0];
    return {{ msg: msg, cb: cb }};
  }}

  c.runtime = Object.assign(c.runtime || {{}}, {{
    id: EXT_ID,
    lastError: null,
    getManifest: function(){{ return cloneVal(MANIFEST) || {{ manifest_version: 3, name: 'Extension', version: '1.0' }}; }},
    getURL: resolveExtUrl,
    getPlatformInfo: function(cb){{
      return makePromiseOrCb({{ os: 'win', arch: 'x86-64', nacl_arch: 'x86-64' }}, cb);
    }},
    getBrowserInfo: function(cb){{
      return makePromiseOrCb({{ name: 'Aurora', vendor: 'Aurora', version: '131.0', buildID: '' }}, cb);
    }},
    getBackgroundPage: function(cb){{ return makePromiseOrCb(null, cb); }},
    getPackageDirectoryEntry: function(cb){{ return makePromiseOrCb(null, cb); }},
    getContexts: function(_filter, cb){{ return makePromiseOrCb([], cb); }},
    requestUpdateCheck: function(cb){{ return makePromiseOrCb(['no_update', {{ version: (MANIFEST && MANIFEST.version) || '1.0' }}], cb); }},
    reload: function(){{ try {{ window.location.reload(); }} catch(_e) {{}} }},
    openOptionsPage: function(cb){{
      if (OPTIONS_URL) openExternalOrTab(OPTIONS_URL, true);
      return makePromiseOrCb(undefined, cb);
    }},
    sendMessage: function(){{
      var p = parseSendMessageArgs(Array.prototype.slice.call(arguments));
      return sendBusMessage(p.msg, IS_BG ? 'any' : 'bg', p.cb, 4500);
    }},
    sendNativeMessage: function(_app, _msg, cb){{ return makePromiseOrCb(undefined, cb); }},
    connect: function(_id, info){{
      var opts = (typeof _id === 'object' && _id !== null) ? _id : (info || {{}});
      var portId = CLIENT_ID + '_p_' + Math.random().toString(36).slice(2);
      var port = makeLivePort(portId, opts.name || '', '', {{ id: EXT_ID, url: window.location.href, tab: ACTIVE_TAB }});
      busEmit({{
        kind: 'port_open',
        target: IS_BG ? 'any' : 'bg',
        portId: portId,
        name: opts.name || '',
        sender: {{ id: EXT_ID, url: window.location.href, tab: ACTIVE_TAB }}
      }});
      return port;
    }},
    setUninstallURL: function(_u, cb){{ return makePromiseOrCb(undefined, cb); }},
    onMessage: rtOnMessage,
    onMessageExternal: makeEvent(),
    onConnect: rtOnConnect,
    onConnectExternal: makeEvent(),
    onInstalled: rtOnInstalled,
    onStartup: rtOnStartup,
    onSuspend: rtOnSuspend,
    onSuspendCanceled: makeEvent(),
    onUpdateAvailable: rtOnUpdateAvailable
  }});

  // --- chrome.i18n ---
  function getUiLang(){{
    return (navigator.language || 'en-US').replace('-', '_');
  }}
  function formatI18nMessage(entry, substitutions){{
    if (!entry || typeof entry.message !== 'string') return '';
    var subs = [];
    if (Array.isArray(substitutions)) subs = substitutions;
    else if (substitutions !== undefined && substitutions !== null) subs = [substitutions];
    var msg = entry.message;
    var placeholders = entry.placeholders;
    if (placeholders && typeof placeholders === 'object') {{
      var phMap = {{}};
      Object.keys(placeholders).forEach(function(pk){{
        var def = placeholders[pk];
        if (def && typeof def.content === 'string') {{
          var content = def.content.replace(/\$(\d+)/g, function(_m, idx){{
            var n = parseInt(idx, 10) - 1;
            return (n >= 0 && n < subs.length && subs[n] != null) ? String(subs[n]) : '';
          }});
          phMap[pk.toLowerCase()] = content;
        }}
      }});
      msg = msg.replace(/\$([A-Za-z0-9_@]+)\$/g, function(full, pk){{
        var low = pk.toLowerCase();
        return Object.prototype.hasOwnProperty.call(phMap, low) ? phMap[low] : full;
      }});
    }}
    msg = msg.replace(/\$\$|\$(\d+)/g, function(m, idx){{
      if (m === '$$') return '$';
      var n = parseInt(idx, 10) - 1;
      return (n >= 0 && n < subs.length && subs[n] != null) ? String(subs[n]) : '';
    }});
    return msg;
  }}
  c.i18n = {{
    getUILanguage: function(){{ return navigator.language || 'en-US'; }},
    getAcceptLanguages: function(cb){{
      var langs = (navigator.languages && navigator.languages.length) ? Array.prototype.slice.call(navigator.languages) : [navigator.language || 'en-US'];
      return makePromiseOrCb(langs, cb);
    }},
    detectLanguage: function(_text, cb){{
      return makePromiseOrCb({{ isReliable: true, languages: [{{ language: 'en', percentage: 100 }}] }}, cb);
    }},
    getMessage: function(name, substitutions){{
      if (!name) return '';
      var key = String(name);
      if (key === '@@ui_locale') return getUiLang();
      if (key === '@@extension_id') return EXT_ID;
      if (key === '@@bidi_dir') return 'ltr';
      if (key === '@@bidi_reversed_dir') return 'rtl';
      if (key === '@@bidi_start_edge') return 'left';
      if (key === '@@bidi_end_edge') return 'right';
      var entry = I18N_MESSAGES && I18N_MESSAGES[key.toLowerCase()];
      if (!entry) return '';
      return formatI18nMessage(entry, substitutions);
    }}
  }};

  // --- chrome.storage ---
  var storageOnChanged = makeEvent();
  var lsPrefix = 'aurora_ext_' + EXT_ID + '_';
  function makeStorageArea(areaName, initialObj, persist){{
    var mem = {{}};
    if (persist) {{
      try {{
        var p = lsPrefix + areaName + '_';
        for (var i = 0; i < localStorage.length; i++) {{
          var sk = localStorage.key(i);
          if (sk && sk.indexOf(p) === 0) {{
            try {{ mem[sk.slice(p.length)] = JSON.parse(localStorage.getItem(sk)); }} catch(_e) {{}}
          }}
        }}
      }} catch(_e) {{}}
    }}
    if (initialObj && typeof initialObj === 'object') {{
      Object.keys(initialObj).forEach(function(k){{ mem[k] = cloneVal(initialObj[k]); }});
    }}
    function readKey(k){{
      return Object.prototype.hasOwnProperty.call(mem, k) ? cloneVal(mem[k]) : undefined;
    }}
    var areaOnChanged = makeEvent();
    function applyRemote(changes){{
      if (!changes || typeof changes !== 'object') return;
      Object.keys(changes).forEach(function(k){{
        var ch = changes[k];
        if (!ch) return;
        if (Object.prototype.hasOwnProperty.call(ch, 'newValue')) {{
          mem[k] = cloneVal(ch.newValue);
          if (persist) {{ try {{ localStorage.setItem(lsPrefix + areaName + '_' + k, JSON.stringify(mem[k])); }} catch(_e) {{}} }}
        }} else {{
          delete mem[k];
          if (persist) {{ try {{ localStorage.removeItem(lsPrefix + areaName + '_' + k); }} catch(_e) {{}} }}
        }}
      }});
      try {{ areaOnChanged.dispatch(changes, areaName); }} catch(_e) {{}}
      try {{ storageOnChanged.dispatch(changes, areaName); }} catch(_e) {{}}
    }}
    var api = {{
      QUOTA_BYTES: areaName === 'sync' ? 102400 : 10485760,
      QUOTA_BYTES_PER_ITEM: 8192,
      MAX_ITEMS: 512,
      _applyRemote: applyRemote,
      get: function(keys, cb){{
        if (typeof keys === 'function') {{ cb = keys; keys = null; }}
        var out = {{}};
        if (keys == null) {{
          Object.keys(mem).forEach(function(k){{ out[k] = cloneVal(mem[k]); }});
        }} else if (typeof keys === 'string') {{
          var v = readKey(keys);
          if (v !== undefined) out[keys] = v;
        }} else if (Array.isArray(keys)) {{
          keys.forEach(function(k){{
            var v = readKey(k);
            if (v !== undefined) out[k] = v;
          }});
        }} else if (typeof keys === 'object') {{
          Object.keys(keys).forEach(function(k){{
            var v = readKey(k);
            out[k] = v !== undefined ? v : cloneVal(keys[k]);
          }});
        }}
        return makePromiseOrCb(out, cb);
      }},
      getKeys: function(cb){{
        return makePromiseOrCb(Object.keys(mem), cb);
      }},
      set: function(items, cb){{
        var changes = {{}};
        var toPersist = {{}};
        if (items && typeof items === 'object') {{
          Object.keys(items).forEach(function(k){{
            var oldV = readKey(k);
            var newV = cloneVal(items[k]);
            mem[k] = newV;
            toPersist[k] = newV;
            var ch = {{ newValue: cloneVal(newV) }};
            if (oldV !== undefined) ch.oldValue = oldV;
            changes[k] = ch;
            if (persist) {{
              try {{ localStorage.setItem(lsPrefix + areaName + '_' + k, JSON.stringify(newV)); }} catch(_e) {{}}
            }}
          }});
          if (persist && API_BASE && Object.keys(toPersist).length > 0) {{
            postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/storage', {{ area: areaName, set: toPersist, broadcast: true, fromClient: CLIENT_ID }});
          }}
        }}
        if (Object.keys(changes).length > 0) {{
          try {{ areaOnChanged.dispatch(changes, areaName); }} catch(_e) {{}}
          try {{ storageOnChanged.dispatch(changes, areaName); }} catch(_e) {{}}
          busEmit({{ kind: 'storage_change', area: areaName, changes: changes }});
        }}
        return makePromiseOrCb(undefined, cb);
      }},
      remove: function(keys, cb){{
        var arr = Array.isArray(keys) ? keys : (keys != null ? [keys] : []);
        var changes = {{}};
        arr.forEach(function(k){{
          if (Object.prototype.hasOwnProperty.call(mem, k)) {{
            changes[k] = {{ oldValue: cloneVal(mem[k]) }};
            delete mem[k];
          }}
          if (persist) {{
            try {{ localStorage.removeItem(lsPrefix + areaName + '_' + k); }} catch(_e) {{}}
          }}
        }});
        if (persist && API_BASE && arr.length > 0) {{
          postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/storage', {{ area: areaName, remove: arr, broadcast: true, fromClient: CLIENT_ID }});
        }}
        if (Object.keys(changes).length > 0) {{
          try {{ areaOnChanged.dispatch(changes, areaName); }} catch(_e) {{}}
          try {{ storageOnChanged.dispatch(changes, areaName); }} catch(_e) {{}}
          busEmit({{ kind: 'storage_change', area: areaName, changes: changes }});
        }}
        return makePromiseOrCb(undefined, cb);
      }},
      clear: function(cb){{
        var changes = {{}};
        Object.keys(mem).forEach(function(k){{ changes[k] = {{ oldValue: cloneVal(mem[k]) }}; }});
        mem = {{}};
        if (persist) {{
          try {{
            var p = lsPrefix + areaName + '_';
            var rm = [];
            for (var i = 0; i < localStorage.length; i++) {{
              var sk = localStorage.key(i);
              if (sk && sk.indexOf(p) === 0) rm.push(sk);
            }}
            rm.forEach(function(sk){{ localStorage.removeItem(sk); }});
          }} catch(_e) {{}}
          if (API_BASE) {{
            postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/storage', {{ area: areaName, clear: true, broadcast: true, fromClient: CLIENT_ID }});
          }}
        }}
        if (Object.keys(changes).length > 0) {{
          try {{ areaOnChanged.dispatch(changes, areaName); }} catch(_e) {{}}
          try {{ storageOnChanged.dispatch(changes, areaName); }} catch(_e) {{}}
          busEmit({{ kind: 'storage_change', area: areaName, changes: changes }});
        }}
        return makePromiseOrCb(undefined, cb);
      }},
      getBytesInUse: function(_keys, cb){{
        if (typeof _keys === 'function') cb = _keys;
        var bytes = 0;
        try {{ bytes = JSON.stringify(mem).length; }} catch(_e) {{}}
        return makePromiseOrCb(bytes, cb);
      }},
      setAccessLevel: function(_opts, cb){{ return makePromiseOrCb(undefined, cb); }},
      onChanged: areaOnChanged
    }};
    storageAreasByName[areaName] = api;
    return api;
  }}
  c.storage = {{
    local: makeStorageArea('local', INIT_LOCAL, true),
    sync: makeStorageArea('sync', INIT_SYNC, true),
    session: makeStorageArea('session', INIT_SESSION, true),
    managed: makeStorageArea('managed', {{}}, false),
    onChanged: storageOnChanged
  }};

  // --- chrome.tabs ---
  function fetchLiveActiveTab(cb, asArray){{
    if (!API_BASE) {{
      var snap = cloneVal(ACTIVE_TAB);
      return makePromiseOrCb(asArray ? [snap] : snap, cb);
    }}
    var p = fetch(API_BASE + '/api/ext/active-tab')
      .then(function(r){{ return r.ok ? r.json() : null; }})
      .then(function(data){{
        if (data && typeof data === 'object') applyLiveActiveTab(data);
        var res = asArray ? [cloneVal(ACTIVE_TAB)] : cloneVal(ACTIVE_TAB);
        if (typeof cb === 'function') {{ c.runtime.lastError = null; try {{ cb(res); }} catch(_e) {{}} }}
        return res;
      }})
      .catch(function(){{
        var res = asArray ? [cloneVal(ACTIVE_TAB)] : cloneVal(ACTIVE_TAB);
        if (typeof cb === 'function') {{ c.runtime.lastError = null; try {{ cb(res); }} catch(_e) {{}} }}
        return res;
      }});
    return p;
  }}

  function runScriptingAction(op, payload, cb, retVal){{
    var val = retVal === undefined ? [] : retVal;
    if (!API_BASE) return makePromiseOrCb(val, cb);
    var p = postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/scripting', Object.assign({{ op: op }}, payload || {{}}))
      .then(function(){{
        if (typeof cb === 'function') {{ c.runtime.lastError = null; try {{ cb(val); }} catch(_e) {{}} }}
        return val;
      }});
    return p;
  }}

  function serializeExecScriptDetails(o){{
    var files = (o && Array.isArray(o.files)) ? o.files.slice() : (o && o.file ? [String(o.file)] : []);
    var code = '';
    if (o && typeof o.func === 'function') {{
      var args = Array.isArray(o.args) ? o.args : [];
      var argsJson = '[]';
      try {{ argsJson = JSON.stringify(args); }} catch(_e) {{}}
      code = '(' + o.func.toString() + ').apply(null,' + argsJson + ');';
    }} else if (o && typeof o.code === 'string') {{
      code = o.code;
    }}
    return {{ code: code || null, files: files, allFrames: !!(o && (o.allFrames || (o.target && o.target.allFrames))) }};
  }}

  c.tabs = {{
    TAB_ID_NONE: -1,
    query: function(_q, cb){{
      if (typeof _q === 'function') cb = _q;
      return fetchLiveActiveTab(cb, true);
    }},
    get: function(_id, cb){{ return fetchLiveActiveTab(cb, false); }},
    getCurrent: function(cb){{ return fetchLiveActiveTab(cb, false); }},
    create: function(opts, cb){{
      if (opts && opts.url) {{
        openExternalOrTab(opts.url, true);
      }} else if (API_BASE) {{
        postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/tabs-action', {{ op: 'create', active: !(opts && opts.active === false) }});
      }}
      return makePromiseOrCb(cloneVal(ACTIVE_TAB), cb);
    }},
    update: function(id, opts, cb){{
      if (typeof id === 'object' && id !== null) {{ cb = opts; opts = id; }}
      if (opts && opts.url) openExternalOrTab(opts.url, false);
      return makePromiseOrCb(cloneVal(ACTIVE_TAB), cb);
    }},
    reload: function(_id, _opts, cb){{
      if (typeof _id === 'function') cb = _id;
      else if (typeof _opts === 'function') cb = _opts;
      if (API_BASE) postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/tabs-action', {{ op: 'reload' }});
      return makePromiseOrCb(undefined, cb);
    }},
    remove: function(_ids, cb){{
      if (API_BASE) postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/tabs-action', {{ op: 'remove' }});
      return makePromiseOrCb(undefined, cb);
    }},
    getSelected: function(_winId, cb){{
      if (typeof _winId === 'function') cb = _winId;
      return fetchLiveActiveTab(cb, false);
    }},
    captureVisibleTab: function(_winId, _opts, cb){{
      if (typeof _winId === 'function') cb = _winId;
      else if (typeof _opts === 'function') cb = _opts;
      return makePromiseOrCb('', cb);
    }},
    detectLanguage: function(_id, cb){{
      if (typeof _id === 'function') cb = _id;
      return makePromiseOrCb('en', cb);
    }},
    getZoom: function(_id, cb){{ if (typeof _id === 'function') cb = _id; return makePromiseOrCb(1, cb); }},
    setZoom: function(_id, _z, cb){{ if (typeof _z === 'function') cb = _z; return makePromiseOrCb(undefined, cb); }},
    sendMessage: function(){{
      var args = Array.prototype.slice.call(arguments);
      var cb = (args.length > 0 && typeof args[args.length - 1] === 'function') ? args.pop() : null;
      var msg = args.length >= 2 ? args[1] : args[0];
      return sendBusMessage(msg, 'content', cb, 4500);
    }},
    sendRequest: function(){{
      var args = Array.prototype.slice.call(arguments);
      var cb = (args.length > 0 && typeof args[args.length - 1] === 'function') ? args.pop() : null;
      var msg = args.length >= 2 ? args[1] : args[0];
      return sendBusMessage(msg, 'content', cb, 4500);
    }},
    connect: function(_id, info){{
      var portId = CLIENT_ID + '_tp_' + Math.random().toString(36).slice(2);
      var opts = info || {{}};
      var port = makeLivePort(portId, opts.name || '', '', {{ id: EXT_ID, url: window.location.href, tab: ACTIVE_TAB }});
      busEmit({{ kind: 'port_open', target: 'content', portId: portId, name: opts.name || '', sender: {{ id: EXT_ID, url: window.location.href, tab: ACTIVE_TAB }} }});
      return port;
    }},
    insertCSS: function(_id, details, cb){{
      if (typeof _id === 'object' && _id !== null) {{ cb = details; details = _id; }}
      var files = (details && details.file) ? [String(details.file)] : ((details && Array.isArray(details.files)) ? details.files : []);
      var css = (details && typeof details.code === 'string') ? details.code : '';
      return runScriptingAction('insertCSS', {{ css: css || null, files: files }}, cb, undefined);
    }},
    removeCSS: function(_id, details, cb){{
      if (typeof _id === 'object' && _id !== null) {{ cb = details; details = _id; }}
      var files = (details && details.file) ? [String(details.file)] : ((details && Array.isArray(details.files)) ? details.files : []);
      var css = (details && typeof details.code === 'string') ? details.code : '';
      return runScriptingAction('removeCSS', {{ css: css || null, files: files }}, cb, undefined);
    }},
    executeScript: function(_id, details, cb){{
      if (typeof _id === 'object' && _id !== null) {{ cb = details; details = _id; }}
      var payload = serializeExecScriptDetails(details || {{}});
      return runScriptingAction('executeScript', payload, cb, [undefined]);
    }},
    onUpdated: makeEvent(),
    onActivated: makeEvent(),
    onRemoved: makeEvent(),
    onCreated: makeEvent(),
    onHighlighted: makeEvent(),
    onReplaced: makeEvent(),
    onZoomChange: makeEvent()
  }};

  // --- chrome.windows ---
  var WIN_OBJ = {{ id: 1, focused: true, top: 0, left: 0, width: window.screen.availWidth || 1280, height: window.screen.availHeight || 800, incognito: {tab_incog_js}, type: 'normal', state: 'normal', tabs: [ACTIVE_TAB] }};
  c.windows = {{
    WINDOW_ID_NONE: -1,
    WINDOW_ID_CURRENT: -2,
    getCurrent: function(_o, cb){{ if (typeof _o === 'function') cb = _o; return makePromiseOrCb(cloneVal(WIN_OBJ), cb); }},
    getLastFocused: function(_o, cb){{ if (typeof _o === 'function') cb = _o; return makePromiseOrCb(cloneVal(WIN_OBJ), cb); }},
    get: function(_id, _o, cb){{ if (typeof _o === 'function') cb = _o; return makePromiseOrCb(cloneVal(WIN_OBJ), cb); }},
    getAll: function(_o, cb){{ if (typeof _o === 'function') cb = _o; return makePromiseOrCb([cloneVal(WIN_OBJ)], cb); }},
    create: function(opts, cb){{ if (opts && opts.url) openExternalOrTab(Array.isArray(opts.url) ? opts.url[0] : opts.url, true); return makePromiseOrCb(cloneVal(WIN_OBJ), cb); }},
    update: function(_id, _u, cb){{ return makePromiseOrCb(cloneVal(WIN_OBJ), cb); }},
    remove: function(_id, cb){{ return makePromiseOrCb(undefined, cb); }},
    onCreated: makeEvent(),
    onRemoved: makeEvent(),
    onFocusChanged: makeEvent(),
    onBoundsChanged: makeEvent()
  }};

  // --- chrome.extension ---
  c.extension = {{
    inIncognitoContext: {tab_incog_js},
    getURL: resolveExtUrl,
    getViews: function(){{ return [window]; }},
    getBackgroundPage: function(){{ return null; }},
    sendMessage: c.runtime.sendMessage,
    sendRequest: c.runtime.sendMessage,
    onMessage: rtOnMessage,
    onRequest: rtOnMessage,
    isAllowedIncognitoAccess: function(cb){{ return makePromiseOrCb(true, cb); }},
    isAllowedFileSchemeAccess: function(cb){{ return makePromiseOrCb(true, cb); }}
  }};

  // --- chrome.action / browserAction / pageAction ---
  var badgeText = INIT_BADGE_TEXT || '';
  var badgeColor = INIT_BADGE_COLOR || '#007AFF';
  var badgeTextColor = INIT_BADGE_TEXT_COLOR || '#FFFFFF';
  function colorToCss(val, fallback){{
    if (!val) return fallback;
    if (Array.isArray(val) && val.length >= 3) {{
      var a = (val.length >= 4 && typeof val[3] === 'number') ? (val[3] > 1 ? (val[3] / 255) : val[3]) : 1;
      return a < 1 ? ('rgba(' + val[0] + ',' + val[1] + ',' + val[2] + ',' + a.toFixed(2) + ')') : ('rgb(' + val[0] + ',' + val[1] + ',' + val[2] + ')');
    }}
    return String(val);
  }}
  var actionApi = {{
    setBadgeText: function(o, cb){{
      if (o && typeof o.text === 'string') {{
        badgeText = o.text;
        if (API_BASE) postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/action', {{ badgeText: badgeText }});
      }}
      return makePromiseOrCb(undefined, cb);
    }},
    getBadgeText: function(_o, cb){{ if (typeof _o === 'function') cb = _o; return makePromiseOrCb(badgeText, cb); }},
    setBadgeBackgroundColor: function(o, cb){{
      if (o && o.color) {{
        badgeColor = colorToCss(o.color, '#007AFF');
        if (API_BASE) postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/action', {{ badgeColor: badgeColor }});
      }}
      return makePromiseOrCb(undefined, cb);
    }},
    getBadgeBackgroundColor: function(_o, cb){{ if (typeof _o === 'function') cb = _o; return makePromiseOrCb(badgeColor, cb); }},
    setBadgeTextColor: function(o, cb){{
      if (o && o.color) {{
        badgeTextColor = colorToCss(o.color, '#FFFFFF');
        if (API_BASE) postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/action', {{ badgeTextColor: badgeTextColor }});
      }}
      return makePromiseOrCb(undefined, cb);
    }},
    getBadgeTextColor: function(_o, cb){{ if (typeof _o === 'function') cb = _o; return makePromiseOrCb(badgeTextColor, cb); }},
    getUserSettings: function(cb){{ return makePromiseOrCb({{ isOnToolbar: true }}, cb); }},
    setIcon: function(o, cb){{
      if (API_BASE && o) {{
        try {{
          var pathCandidate = null;
          if (typeof o.path === 'string' && o.path) pathCandidate = o.path;
          else if (o.path && typeof o.path === 'object') {{
            pathCandidate = o.path['32'] || o.path['48'] || o.path['24'] || o.path['16'] || o.path[Object.keys(o.path)[0]];
          }}
          if (pathCandidate) {{
            if (/^data:image\//i.test(pathCandidate)) {{
              postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/action', {{ iconDataUrl: pathCandidate }});
            }} else {{
              var iconUrl = resolveExtUrl(pathCandidate);
              fetch(iconUrl).then(function(r){{ return r.ok ? r.blob() : null; }}).then(function(blob){{
                if (!blob) return;
                var fr = new FileReader();
                fr.onload = function(){{
                  if (typeof fr.result === 'string') postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/action', {{ iconDataUrl: fr.result }});
                }};
                fr.readAsDataURL(blob);
              }}).catch(function(){{}});
            }}
          }} else if (o.imageData && typeof document !== 'undefined') {{
            var imgData = o.imageData.data ? o.imageData : (o.imageData['32'] || o.imageData['16'] || o.imageData[Object.keys(o.imageData)[0]]);
            if (imgData && imgData.width && imgData.height && imgData.data) {{
              var cv = document.createElement('canvas');
              cv.width = imgData.width;
              cv.height = imgData.height;
              var ctx = cv.getContext('2d');
              if (ctx) {{
                ctx.putImageData(imgData, 0, 0);
                var dataUrl = cv.toDataURL('image/png');
                postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/action', {{ iconDataUrl: dataUrl }});
              }}
            }}
          }}
        }} catch(_e) {{}}
      }}
      return makePromiseOrCb(undefined, cb);
    }},
    setTitle: function(o, cb){{
      if (o && typeof o.title === 'string' && API_BASE) postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/action', {{ title: o.title }});
      return makePromiseOrCb(undefined, cb);
    }},
    getTitle: function(_o, cb){{ if (typeof _o === 'function') cb = _o; return makePromiseOrCb((MANIFEST && MANIFEST.name) || '', cb); }},
    setPopup: function(o, cb){{
      if (o && typeof o.popup === 'string' && API_BASE) postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/action', {{ popup: o.popup }});
      return makePromiseOrCb(undefined, cb);
    }},
    getPopup: function(_o, cb){{ if (typeof _o === 'function') cb = _o; return makePromiseOrCb(POPUP_URL || '', cb); }},
    enable: function(_id, cb){{ if (typeof _id === 'function') cb = _id; return makePromiseOrCb(undefined, cb); }},
    disable: function(_id, cb){{ if (typeof _id === 'function') cb = _id; return makePromiseOrCb(undefined, cb); }},
    onClicked: makeEvent()
  }};
  c.action = c.action || actionApi;
  c.browserAction = c.browserAction || actionApi;
  c.pageAction = c.pageAction || actionApi;

  // --- chrome.permissions (real MV2/MV3 origin matching & persistence) ---
  function isUrlPattern(p){{
    if (typeof p !== 'string') return false;
    var t = p.trim();
    return t === '<all_urls>' || /^(https?|ftp|file|wss?|\*):\/\//i.test(t);
  }}
  var manifestRawPerms = (MANIFEST && Array.isArray(MANIFEST.permissions)) ? MANIFEST.permissions.filter(function(p){{ return typeof p === 'string'; }}) : [];
  var manifestPerms = manifestRawPerms.filter(function(p){{ return !isUrlPattern(p); }});
  var manifestOrigins = manifestRawPerms.filter(isUrlPattern);
  if (MANIFEST && Array.isArray(MANIFEST.host_permissions)) {{
    MANIFEST.host_permissions.forEach(function(o){{ if (typeof o === 'string' && manifestOrigins.indexOf(o) === -1) manifestOrigins.push(o); }});
  }}

  function uniqueMerge(a, b){{
    var out = [];
    (a || []).concat(b || []).forEach(function(x){{ if (typeof x === 'string' && x && out.indexOf(x) === -1) out.push(x); }});
    return out;
  }}
  function uniqueMergeOrigins(a, b){{
    var out = [];
    (a || []).concat(b || []).forEach(function(x){{
      var s = typeof x === 'string' ? x.trim() : '';
      if (!s) return;
      if (!out.some(function(e){{ return e.toLowerCase() === s.toLowerCase(); }})) out.push(s);
    }});
    return out;
  }}
  function escapeRe(s){{
    return String(s).replace(/[.+?^${{}}()|[\]\\]/g, '\\$&');
  }}
  function parseMatchPattern(raw){{
    var p = String(raw || '').trim();
    if (!p) return null;
    if (p === '<all_urls>' || p === '*') return {{ all: true, scheme: '*', host: '*', path: '/*' }};
    var m = p.match(/^(\*|https?|ftp|file|wss?):\/\/([^\/]*)(\/.*)?$/i);
    if (!m) return null;
    var scheme = m[1].toLowerCase();
    var host = (m[2] || '').toLowerCase();
    var path = m[3] || '/*';
    if (scheme !== 'file' && !host) return null;
    return {{ all: false, scheme: scheme, host: host, path: path }};
  }}
  function normalizeOriginKey(raw){{
    var pp = parseMatchPattern(raw);
    if (!pp) return String(raw || '').trim().toLowerCase();
    if (pp.all) return '<all_urls>';
    var normPath = (pp.path === '/' || pp.path === '') ? '/*' : pp.path;
    return pp.scheme + '://' + pp.host + normPath;
  }}
  function originPatternsEquivalent(a, b){{
    var sa = String(a || '').trim().toLowerCase();
    var sb = String(b || '').trim().toLowerCase();
    if (!sa || !sb) return false;
    if (sa === sb) return true;
    return normalizeOriginKey(sa) === normalizeOriginKey(sb);
  }}
  function schemeCovers(gScheme, tScheme){{
    if (gScheme === '*') return tScheme === 'http' || tScheme === 'https' || tScheme === '*';
    return gScheme === tScheme;
  }}
  function hostMatchesPattern(gHost, tHost){{
    if (!gHost || gHost === '*') return true;
    if (!tHost) return false;
    if (gHost === tHost) return true;
    var gNoPort = gHost.replace(/:\*$/, '');
    var tNoPort = tHost.replace(/:\*$/, '');
    if (gNoPort === tNoPort) return true;
    var gParts = gNoPort.match(/^(\*\.)?([^:]+)(?::(\d+))?$/);
    var tParts = tNoPort.match(/^(\*\.)?([^:]+)(?::(\d+))?$/);
    if (!gParts || !tParts) {{
      var re = new RegExp('^' + escapeRe(gHost).replace(/\*/g, '.*') + '$', 'i');
      return re.test(tHost);
    }}
    if (gParts[3] && tParts[3] && gParts[3] !== tParts[3]) return false;
    if (gParts[3] && !tParts[3] && !gHost.endsWith(':*')) return false;
    var gWildSub = !!gParts[1];
    var tWildSub = !!tParts[1];
    var gDom = gParts[2];
    var tDom = tParts[2];
    if (gWildSub) {{
      // Chrome Match Pattern spec: *.example.com matches example.com and any subdomain
      return tDom === gDom || tDom.endsWith('.' + gDom);
    }}
    if (tWildSub) return false;
    return gDom === tDom;
  }}
  function pathMatchesPattern(gPath, tPath){{
    var gp = (!gPath || gPath === '') ? '/' : gPath;
    var tp = (!tPath || tPath === '') ? '/' : tPath;
    if (gp === '/*' || gp === '*') return true;
    if (gp === tp) return true;
    var re = new RegExp('^' + escapeRe(gp).replace(/\*/g, '.*') + '$', 'i');
    return re.test(tp);
  }}
  function globPatternMatch(pat, url){{
    if (!pat || !url) return false;
    var p = String(pat).trim();
    var u = String(url).trim();
    if (p === '<all_urls>' || p === '*://*/*' || p === '*') return /^(https?|ftp|file|wss?):/i.test(u);
    if (p.toLowerCase() === u.toLowerCase()) return true;
    var pp = parseMatchPattern(p);
    var up = parseMatchPattern(u);
    if (!pp || !up) return false;
    if (!schemeCovers(pp.scheme, up.scheme)) return false;
    if (pp.scheme !== 'file' && !hostMatchesPattern(pp.host, up.host)) return false;
    return pathMatchesPattern(pp.path, up.path);
  }}
  function hasOriginGrant(targetOrigin, originsList){{
    var t = String(targetOrigin || '').trim();
    if (!t) return true;
    var tp = parseMatchPattern(t);
    for (var i = 0; i < originsList.length; i++) {{
      var g = String(originsList[i] || '').trim();
      if (!g) continue;
      if (g.toLowerCase() === t.toLowerCase() || g === '<all_urls>' || g === '*') return true;
      var gp = parseMatchPattern(g);
      if (gp && tp) {{
        if (gp.all) return true;
        if (gp.scheme === '*' && gp.host === '*' && (gp.path === '/*' || gp.path === '*') && (tp.scheme === 'http' || tp.scheme === 'https' || tp.scheme === '*')) return true;
        if (schemeCovers(gp.scheme, tp.scheme) && (gp.scheme === 'file' || hostMatchesPattern(gp.host, tp.host)) && pathMatchesPattern(gp.path, tp.path)) return true;
      }} else if (globPatternMatch(g, t)) {{
        return true;
      }}
    }}
    if (tp && !tp.all && tp.scheme === '*') {{
      var httpTarget = 'http://' + tp.host + tp.path;
      var httpsTarget = 'https://' + tp.host + tp.path;
      return hasOriginGrant(httpTarget, originsList) && hasOriginGrant(httpsTarget, originsList);
    }}
    return false;
  }}
  function currentPermissions(){{ return uniqueMerge(manifestPerms, GRANTED_PERMS); }}
  function currentOrigins(){{ return uniqueMergeOrigins(manifestOrigins, GRANTED_ORIGINS); }}

  syncPermissionsFromServer = function(){{
    if (!API_BASE) return Promise.resolve({{ permissions: currentPermissions(), origins: currentOrigins() }});
    return fetch(API_BASE + '/api/ext/' + encodeURIComponent(EXT_ID) + '/permissions')
      .then(function(r){{ return r.ok ? r.json() : null; }})
      .then(function(d){{
        if (d) {{
          if (Array.isArray(d.permissions)) GRANTED_PERMS = d.permissions.slice();
          if (Array.isArray(d.origins)) GRANTED_ORIGINS = d.origins.slice();
        }}
        return {{ permissions: currentPermissions(), origins: currentOrigins() }};
      }})
      .catch(function(){{ return {{ permissions: currentPermissions(), origins: currentOrigins() }}; }});
  }};

  c.permissions = {{
    getAll: function(cb){{
      return makePromiseOrCb({{ permissions: currentPermissions(), origins: currentOrigins() }}, cb);
    }},
    contains: function(q, cb){{
      var allP = currentPermissions();
      var allO = currentOrigins();
      var ok = true;
      if (q && Array.isArray(q.permissions)) {{
        ok = ok && q.permissions.every(function(p){{
          return isUrlPattern(p) ? hasOriginGrant(p, allO) : allP.indexOf(p) !== -1;
        }});
      }}
      if (q && Array.isArray(q.origins)) {{
        ok = ok && q.origins.every(function(o){{ return hasOriginGrant(o, allO); }});
      }}
      return makePromiseOrCb(ok, cb);
    }},
    request: function(q, cb){{
      var rawP = (q && Array.isArray(q.permissions)) ? q.permissions.filter(function(x){{ return typeof x === 'string' && x; }}) : [];
      var reqP = rawP.filter(function(x){{ return !isUrlPattern(x); }});
      var reqO = uniqueMergeOrigins(
        (q && Array.isArray(q.origins)) ? q.origins.filter(function(x){{ return typeof x === 'string' && x; }}) : [],
        rawP.filter(isUrlPattern)
      );
      GRANTED_PERMS = uniqueMerge(GRANTED_PERMS, reqP);
      GRANTED_ORIGINS = uniqueMergeOrigins(GRANTED_ORIGINS, reqO);
      var emit = function(serverRes){{
        if (serverRes && typeof serverRes === 'object') {{
          if (Array.isArray(serverRes.permissions)) GRANTED_PERMS = uniqueMerge(GRANTED_PERMS, serverRes.permissions);
          if (Array.isArray(serverRes.origins)) GRANTED_ORIGINS = uniqueMergeOrigins(GRANTED_ORIGINS, serverRes.origins);
        }}
        var evObj = {{ permissions: reqP.slice(), origins: reqO.slice() }};
        try {{ permOnAdded.dispatch(evObj); }} catch(_e) {{}}
        busEmit({{ kind: 'permissions_change', action: 'add', permissions: reqP, origins: reqO }});
        if (typeof cb === 'function') {{ c.runtime.lastError = null; try {{ cb(true); }} catch(_e) {{}} }}
        return true;
      }};
      if (API_BASE) {{
        return postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/permissions/request', {{ permissions: reqP, origins: reqO }}).then(emit, function(){{ return emit(null); }});
      }}
      return Promise.resolve(emit(null));
    }},
    remove: function(q, cb){{
      var rawP = (q && Array.isArray(q.permissions)) ? q.permissions.filter(function(x){{ return typeof x === 'string' && x; }}) : [];
      var remP = rawP.filter(function(x){{ return !isUrlPattern(x); }});
      var remO = uniqueMergeOrigins(
        (q && Array.isArray(q.origins)) ? q.origins.filter(function(x){{ return typeof x === 'string' && x; }}) : [],
        rawP.filter(isUrlPattern)
      );
      GRANTED_PERMS = GRANTED_PERMS.filter(function(p){{ return remP.indexOf(p) === -1; }});
      GRANTED_ORIGINS = GRANTED_ORIGINS.filter(function(o){{
        return !remO.some(function(r){{ return originPatternsEquivalent(o, r); }});
      }});
      var emit = function(serverRes){{
        if (serverRes && typeof serverRes === 'object') {{
          if (Array.isArray(serverRes.permissions)) GRANTED_PERMS = serverRes.permissions.slice();
          if (Array.isArray(serverRes.origins)) GRANTED_ORIGINS = serverRes.origins.slice();
        }}
        var evObj = {{ permissions: remP.slice(), origins: remO.slice() }};
        try {{ permOnRemoved.dispatch(evObj); }} catch(_e) {{}}
        busEmit({{ kind: 'permissions_change', action: 'remove', permissions: remP, origins: remO }});
        if (typeof cb === 'function') {{ c.runtime.lastError = null; try {{ cb(true); }} catch(_e) {{}} }}
        return true;
      }};
      if (API_BASE) {{
        return postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/permissions/remove', {{ permissions: remP, origins: remO }}).then(emit, function(){{ return emit(null); }});
      }}
      return Promise.resolve(emit(null));
    }},
    onAdded: permOnAdded,
    onRemoved: permOnRemoved
  }};

  // --- Common auxiliary WebExtension APIs (real scripting, contextMenus & alarms) ---
  var registeredScripts = [];
  c.scripting = c.scripting || {{
    executeScript: function(o, cb){{
      var payload = serializeExecScriptDetails(o || {{}});
      return runScriptingAction('executeScript', payload, cb, [{{ documentId: 'doc-1', frameId: 0, result: undefined }}]);
    }},
    insertCSS: function(o, cb){{
      var files = (o && Array.isArray(o.files)) ? o.files.slice() : [];
      var css = (o && typeof o.css === 'string') ? o.css : '';
      return runScriptingAction('insertCSS', {{ css: css || null, files: files }}, cb, undefined);
    }},
    removeCSS: function(o, cb){{
      var files = (o && Array.isArray(o.files)) ? o.files.slice() : [];
      var css = (o && typeof o.css === 'string') ? o.css : '';
      return runScriptingAction('removeCSS', {{ css: css || null, files: files }}, cb, undefined);
    }},
    registerContentScripts: function(list, cb){{
      if (Array.isArray(list)) {{
        list.forEach(function(item){{
          if (!item || !item.id) return;
          registeredScripts = registeredScripts.filter(function(s){{ return s.id !== item.id; }});
          registeredScripts.push(cloneVal(item));
        }});
      }}
      return makePromiseOrCb(undefined, cb);
    }},
    unregisterContentScripts: function(filter, cb){{
      var ids = (filter && Array.isArray(filter.ids)) ? filter.ids : null;
      registeredScripts = ids ? registeredScripts.filter(function(s){{ return ids.indexOf(s.id) === -1; }}) : [];
      return makePromiseOrCb(undefined, cb);
    }},
    getRegisteredContentScripts: function(filter, cb){{
      if (typeof filter === 'function') {{ cb = filter; filter = null; }}
      var out = registeredScripts.slice();
      if (filter && Array.isArray(filter.ids)) out = out.filter(function(s){{ return filter.ids.indexOf(s.id) !== -1; }});
      return makePromiseOrCb(out, cb);
    }}
  }};
  c.commands = c.commands || {{
    getAll: function(cb){{
      if (!API_BASE) return makePromiseOrCb([], cb);
      return fetch(API_BASE + '/api/ext/' + encodeURIComponent(EXT_ID) + '/commands')
        .then(function(r){{ return r.ok ? r.json() : []; }})
        .catch(function(){{ return []; }})
        .then(function(list){{
          var out = Array.isArray(list) ? list : [];
          if (typeof cb === 'function') {{ c.runtime.lastError = null; try {{ cb(out); }} catch(_e) {{}} }}
          return out;
        }});
    }},
    onCommand: makeEvent()
  }};
  var ctxMenuSeq = 0;
  c.contextMenus = {{
    ACTION_MENU_TOP_LEVEL_LIMIT: 6,
    create: function(props, cb){{
      props = props || {{}};
      var id = props.id != null ? String(props.id) : ('kctx_' + (++ctxMenuSeq));
      var item = {{
        id: id,
        title: typeof props.title === 'string' ? props.title : '',
        type: typeof props.type === 'string' ? props.type : 'normal',
        contexts: Array.isArray(props.contexts) && props.contexts.length ? props.contexts.slice() : ['page'],
        documentUrlPatterns: Array.isArray(props.documentUrlPatterns) ? props.documentUrlPatterns.slice() : [],
        targetUrlPatterns: Array.isArray(props.targetUrlPatterns) ? props.targetUrlPatterns.slice() : [],
        enabled: props.enabled !== false,
        checked: !!props.checked,
        parentId: props.parentId != null ? String(props.parentId) : null
      }};
      contextMenusApiState[id] = item;
      if (API_BASE) {{
        postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/context-menus/create', item);
      }}
      if (typeof cb === 'function') {{
        Promise.resolve().then(function(){{ c.runtime.lastError = null; try {{ cb(); }} catch(_e) {{}} }});
      }}
      return id;
    }},
    update: function(id, props, cb){{
      var key = String(id);
      props = props || {{}};
      if (contextMenusApiState[key]) {{
        Object.keys(props).forEach(function(k){{ contextMenusApiState[key][k] = cloneVal(props[k]); }});
      }}
      if (API_BASE) {{
        postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/context-menus/update', Object.assign({{ id: key }}, props));
      }}
      return makePromiseOrCb(undefined, cb);
    }},
    remove: function(id, cb){{
      var key = String(id);
      delete contextMenusApiState[key];
      if (API_BASE) {{
        postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/context-menus/remove', {{ id: key }});
      }}
      return makePromiseOrCb(undefined, cb);
    }},
    removeAll: function(cb){{
      contextMenusApiState = {{}};
      if (API_BASE) {{
        postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/context-menus/remove-all', {{}});
      }}
      return makePromiseOrCb(undefined, cb);
    }},
    onClicked: contextMenusOnClicked
  }};
  var alarmMap = {{}};
  var alarmTimers = {{}};
  var alarmOnAlarm = makeEvent();
  function clearAlarmTimer(name){{
    if (alarmTimers[name]) {{
      clearTimeout(alarmTimers[name]);
      clearInterval(alarmTimers[name]);
      delete alarmTimers[name];
    }}
  }}
  c.alarms = c.alarms || {{
    create: function(name, info){{
      if (typeof name === 'object' && name !== null) {{ info = name; name = ''; }}
      name = String(name || '');
      info = info || {{}};
      clearAlarmTimer(name);
      var now = Date.now();
      var delayMs = typeof info.when === 'number'
        ? Math.max(0, info.when - now)
        : (typeof info.delayInMinutes === 'number' ? Math.max(0, info.delayInMinutes * 60000) : (typeof info.periodInMinutes === 'number' ? info.periodInMinutes * 60000 : 60000));
      var alarm = {{ name: name, scheduledTime: now + delayMs }};
      if (typeof info.periodInMinutes === 'number' && info.periodInMinutes > 0) alarm.periodInMinutes = info.periodInMinutes;
      alarmMap[name] = alarm;
      var fire = function(){{
        var cur = alarmMap[name];
        if (!cur) return;
        if (cur.periodInMinutes) {{
          cur.scheduledTime = Date.now() + cur.periodInMinutes * 60000;
        }} else {{
          delete alarmMap[name];
          clearAlarmTimer(name);
        }}
        try {{ alarmOnAlarm.dispatch(cloneVal(cur)); }} catch(_e) {{}}
      }};
      if (delayMs <= 2147483000) {{
        alarmTimers[name] = setTimeout(function(){{
          fire();
          if (alarmMap[name] && alarmMap[name].periodInMinutes) {{
            var pMs = Math.max(1000, Math.min(2147483000, alarmMap[name].periodInMinutes * 60000));
            alarmTimers[name] = setInterval(fire, pMs);
          }}
        }}, delayMs);
      }}
    }},
    get: function(n, cb){{ if (typeof n === 'function') {{ cb = n; n = ''; }} return makePromiseOrCb(alarmMap[String(n || '')] ? cloneVal(alarmMap[String(n || '')]) : undefined, cb); }},
    getAll: function(cb){{ return makePromiseOrCb(Object.keys(alarmMap).map(function(k){{ return cloneVal(alarmMap[k]); }}), cb); }},
    clear: function(n, cb){{ if (typeof n === 'function') {{ cb = n; n = ''; }} var k = String(n || ''); var had = !!alarmMap[k]; clearAlarmTimer(k); delete alarmMap[k]; return makePromiseOrCb(had, cb); }},
    clearAll: function(cb){{ Object.keys(alarmTimers).forEach(clearAlarmTimer); alarmMap = {{}}; return makePromiseOrCb(true, cb); }},
    onAlarm: alarmOnAlarm
  }};
  c.notifications = c.notifications || {{
    create: function(_id, _o, cb){{ if (typeof _o === 'function') cb = _o; return makePromiseOrCb('n-1', cb); }},
    clear: function(_id, cb){{ return makePromiseOrCb(true, cb); }},
    onClicked: makeEvent(),
    onClosed: makeEvent()
  }};
  c.management = c.management || {{
    getSelf: function(cb){{
      return makePromiseOrCb({{
        id: EXT_ID,
        name: (MANIFEST && MANIFEST.name) || 'Extension',
        version: (MANIFEST && MANIFEST.version) || '1.0',
        description: (MANIFEST && MANIFEST.description) || '',
        enabled: true,
        installType: 'normal',
        type: 'extension',
        permissions: manifestPerms.slice(),
        hostPermissions: manifestOrigins.slice(),
        optionsUrl: OPTIONS_URL || ''
      }}, cb);
    }},
    getAll: function(cb){{
      if (!API_BASE) return makePromiseOrCb([], cb);
      return fetch(API_BASE + '/api/ext/' + encodeURIComponent(EXT_ID) + '/management')
        .then(function(r){{ return r.ok ? r.json() : []; }})
        .catch(function(){{ return []; }})
        .then(function(list){{
          var out = Array.isArray(list) ? list : [];
          if (typeof cb === 'function') {{ c.runtime.lastError = null; try {{ cb(out); }} catch(_e) {{}} }}
          return out;
        }});
    }},
    onEnabled: makeEvent(),
    onDisabled: makeEvent()
  }};
  c.declarativeNetRequest = c.declarativeNetRequest || {{
    getEnabledRulesets: function(cb){{
      if (!API_BASE) return makePromiseOrCb([], cb);
      return fetch(API_BASE + '/api/ext/' + encodeURIComponent(EXT_ID) + '/dnr?scope=rulesets')
        .then(function(r){{ return r.ok ? r.json() : []; }})
        .catch(function(){{ return []; }})
        .then(function(list){{
          var out = Array.isArray(list) ? list : [];
          if (typeof cb === 'function') {{ c.runtime.lastError = null; try {{ cb(out); }} catch(_e) {{}} }}
          return out;
        }});
    }},
    updateEnabledRulesets: function(o, cb){{
      if (!API_BASE) return makePromiseOrCb(undefined, cb);
      return postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/dnr', {{
        op: 'updateEnabledRulesets',
        disableRulesetIds: (o && Array.isArray(o.disableRulesetIds)) ? o.disableRulesetIds : [],
        enableRulesetIds: (o && Array.isArray(o.enableRulesetIds)) ? o.enableRulesetIds : []
      }}).then(function(){{
        if (typeof cb === 'function') {{ c.runtime.lastError = null; try {{ cb(); }} catch(_e) {{}} }}
      }});
    }},
    getDynamicRules: function(cb){{
      if (!API_BASE) return makePromiseOrCb([], cb);
      return fetch(API_BASE + '/api/ext/' + encodeURIComponent(EXT_ID) + '/dnr?scope=dynamic')
        .then(function(r){{ return r.ok ? r.json() : []; }})
        .catch(function(){{ return []; }})
        .then(function(list){{
          var out = Array.isArray(list) ? list : [];
          if (typeof cb === 'function') {{ c.runtime.lastError = null; try {{ cb(out); }} catch(_e) {{}} }}
          return out;
        }});
    }},
    updateDynamicRules: function(o, cb){{
      if (!API_BASE) return makePromiseOrCb(undefined, cb);
      return postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/dnr', {{
        op: 'updateDynamicRules',
        removeRuleIds: (o && Array.isArray(o.removeRuleIds)) ? o.removeRuleIds : [],
        addRules: (o && Array.isArray(o.addRules)) ? o.addRules : []
      }}).then(function(){{
        if (typeof cb === 'function') {{ c.runtime.lastError = null; try {{ cb(); }} catch(_e) {{}} }}
      }});
    }},
    getSessionRules: function(cb){{
      if (!API_BASE) return makePromiseOrCb([], cb);
      return fetch(API_BASE + '/api/ext/' + encodeURIComponent(EXT_ID) + '/dnr?scope=session')
        .then(function(r){{ return r.ok ? r.json() : []; }})
        .catch(function(){{ return []; }})
        .then(function(list){{
          var out = Array.isArray(list) ? list : [];
          if (typeof cb === 'function') {{ c.runtime.lastError = null; try {{ cb(out); }} catch(_e) {{}} }}
          return out;
        }});
    }},
    updateSessionRules: function(o, cb){{
      if (!API_BASE) return makePromiseOrCb(undefined, cb);
      return postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/dnr', {{
        op: 'updateSessionRules',
        removeRuleIds: (o && Array.isArray(o.removeRuleIds)) ? o.removeRuleIds : [],
        addRules: (o && Array.isArray(o.addRules)) ? o.addRules : []
      }}).then(function(){{
        if (typeof cb === 'function') {{ c.runtime.lastError = null; try {{ cb(); }} catch(_e) {{}} }}
      }});
    }},
    isRegexSupported: function(_o, cb){{ return makePromiseOrCb({{ isSupported: true }}, cb); }}
  }};
  c.userScripts = c.userScripts || {{
    register: function(scripts, cb){{
      if (!API_BASE) return makePromiseOrCb(undefined, cb);
      return fetch(API_BASE + '/api/ext/' + encodeURIComponent(EXT_ID) + '/user-scripts', {{
        method: 'POST',
        headers: {{ 'Content-Type': 'application/json' }},
        body: JSON.stringify({{ op: 'register', scripts: Array.isArray(scripts) ? scripts : [] }})
      }}).then(function(r){{
        if (!r.ok) return r.json().catch(function(){{ return {{ error: 'Allow User Scripts is disabled' }}; }}).then(function(err){{
          c.runtime.lastError = {{ message: (err && err.error) || 'Allow User Scripts is disabled' }};
          if (typeof cb === 'function') {{ try {{ cb(); }} catch(_e) {{}} return; }}
          throw new Error(c.runtime.lastError.message);
        }});
        c.runtime.lastError = null;
        if (typeof cb === 'function') {{ try {{ cb(); }} catch(_e) {{}} }}
      }});
    }},
    update: function(scripts, cb){{
      return c.userScripts.register(scripts, cb);
    }},
    unregister: function(filter, cb){{
      if (!API_BASE) return makePromiseOrCb(undefined, cb);
      var ids = (filter && Array.isArray(filter.ids)) ? filter.ids : null;
      return postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/user-scripts', {{ op: 'unregister', ids: ids }}).then(function(){{
        if (typeof cb === 'function') {{ c.runtime.lastError = null; try {{ cb(); }} catch(_e) {{}} }}
      }});
    }},
    getScripts: function(_filter, cb){{
      if (typeof _filter === 'function') cb = _filter;
      if (!API_BASE) return makePromiseOrCb([], cb);
      return fetch(API_BASE + '/api/ext/' + encodeURIComponent(EXT_ID) + '/user-scripts')
        .then(function(r){{ return r.ok ? r.json() : []; }})
        .catch(function(){{ return []; }})
        .then(function(list){{
          var out = Array.isArray(list) ? list : [];
          if (typeof cb === 'function') {{ c.runtime.lastError = null; try {{ cb(out); }} catch(_e) {{}} }}
          return out;
        }});
    }}
  }};
  c.fontSettings = c.fontSettings || {{
    getFontList: function(cb){{ return makePromiseOrCb([], cb); }}
  }};
  c.sidePanel = c.sidePanel || {{
    open: function(o, cb){{
      if (!API_BASE) return makePromiseOrCb(undefined, cb);
      return postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/side-panel', {{ op: 'open', path: (o && o.path) ? String(o.path) : null }}).then(function(){{
        if (typeof cb === 'function') {{ c.runtime.lastError = null; try {{ cb(); }} catch(_e) {{}} }}
      }});
    }},
    setOptions: function(o, cb){{
      if (!API_BASE) return makePromiseOrCb(undefined, cb);
      return postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/side-panel', {{
        op: 'setOptions',
        path: (o && typeof o.path === 'string') ? o.path : null,
        enabled: (o && typeof o.enabled === 'boolean') ? o.enabled : null
      }}).then(function(){{
        if (typeof cb === 'function') {{ c.runtime.lastError = null; try {{ cb(); }} catch(_e) {{}} }}
      }});
    }},
    getOptions: function(_o, cb){{
      if (!API_BASE) return makePromiseOrCb({{}}, cb);
      return fetch(API_BASE + '/api/ext/' + encodeURIComponent(EXT_ID) + '/side-panel')
        .then(function(r){{ return r.ok ? r.json() : {{}}; }})
        .catch(function(){{ return {{}}; }})
        .then(function(info){{
          if (typeof cb === 'function') {{ c.runtime.lastError = null; try {{ cb(info); }} catch(_e) {{}} }}
          return info;
        }});
    }},
    setPanelBehavior: function(o, cb){{
      if (!API_BASE) return makePromiseOrCb(undefined, cb);
      return postJson('/api/ext/' + encodeURIComponent(EXT_ID) + '/side-panel', {{
        op: 'setPanelBehavior',
        openPanelOnActionClick: !!(o && o.openPanelOnActionClick)
      }}).then(function(){{
        if (typeof cb === 'function') {{ c.runtime.lastError = null; try {{ cb(); }} catch(_e) {{}} }}
      }});
    }}
  }};
  c.cookies = c.cookies || {{
    get: function(_d, cb){{ return makePromiseOrCb(null, cb); }},
    getAll: function(_d, cb){{ return makePromiseOrCb([], cb); }},
    set: function(_d, cb){{ return makePromiseOrCb(null, cb); }},
    remove: function(_d, cb){{ return makePromiseOrCb(null, cb); }},
    onChanged: makeEvent()
  }};
  c.downloads = c.downloads || {{
    download: function(o, cb){{
      if (o && o.url) openExternalOrTab(String(o.url), false);
      return makePromiseOrCb(0, cb);
    }},
    search: function(q, cb){{
      if (typeof q === 'function') {{ cb = q; q = {{}}; }}
      if (!API_BASE) return makePromiseOrCb([], cb);
      var term = (q && q.query && q.query[0]) ? encodeURIComponent(String(q.query[0])) : '';
      return fetch(API_BASE + '/api/ext/' + encodeURIComponent(EXT_ID) + '/downloads?q=' + term)
        .then(function(r){{ return r.ok ? r.json() : []; }})
        .catch(function(){{ return []; }})
        .then(function(list){{
          var out = Array.isArray(list) ? list : [];
          if (typeof cb === 'function') {{ c.runtime.lastError = null; try {{ cb(out); }} catch(_e) {{}} }}
          return out;
        }});
    }},
    onChanged: makeEvent()
  }};
  c.history = c.history || {{
    search: function(q, cb){{
      if (typeof q === 'function') {{ cb = q; q = {{}}; }}
      if (!API_BASE) return makePromiseOrCb([], cb);
      var term = (q && q.text) ? encodeURIComponent(String(q.text)) : '';
      var maxR = (q && typeof q.maxResults === 'number') ? q.maxResults : 50;
      return fetch(API_BASE + '/api/ext/' + encodeURIComponent(EXT_ID) + '/history?q=' + term + '&max=' + maxR)
        .then(function(r){{ return r.ok ? r.json() : []; }})
        .catch(function(){{ return []; }})
        .then(function(list){{
          var out = Array.isArray(list) ? list : [];
          if (typeof cb === 'function') {{ c.runtime.lastError = null; try {{ cb(out); }} catch(_e) {{}} }}
          return out;
        }});
    }}
  }};
  c.bookmarks = c.bookmarks || {{
    getTree: function(cb){{
      if (!API_BASE) return makePromiseOrCb([], cb);
      return fetch(API_BASE + '/api/ext/' + encodeURIComponent(EXT_ID) + '/bookmarks')
        .then(function(r){{ return r.ok ? r.json() : []; }})
        .catch(function(){{ return []; }})
        .then(function(list){{
          var out = Array.isArray(list) ? list : [];
          if (typeof cb === 'function') {{ c.runtime.lastError = null; try {{ cb(out); }} catch(_e) {{}} }}
          return out;
        }});
    }},
    search: function(q, cb){{
      if (typeof q === 'function') {{ cb = q; q = ''; }}
      if (!API_BASE) return makePromiseOrCb([], cb);
      var term = typeof q === 'string' ? q : ((q && (q.query || q.url || q.title)) || '');
      return fetch(API_BASE + '/api/ext/' + encodeURIComponent(EXT_ID) + '/bookmarks?q=' + encodeURIComponent(String(term)))
        .then(function(r){{ return r.ok ? r.json() : []; }})
        .catch(function(){{ return []; }})
        .then(function(list){{
          var out = Array.isArray(list) ? list : [];
          if (typeof cb === 'function') {{ c.runtime.lastError = null; try {{ cb(out); }} catch(_e) {{}} }}
          return out;
        }});
    }}
  }};
  c.action.getUserSettings = c.action.getUserSettings || function(cb){{ return makePromiseOrCb({{ isOnToolbar: true }}, cb); }};
  c.action.setBadgeTextColor = c.action.setBadgeTextColor || function(_o, cb){{ return makePromiseOrCb(undefined, cb); }};
  c.action.getBadgeTextColor = c.action.getBadgeTextColor || function(_o, cb){{ return makePromiseOrCb('#FFFFFF', cb); }};
  c.webRequest = c.webRequest || {{
    onBeforeRequest: makeEvent(),
    onBeforeSendHeaders: makeEvent(),
    onHeadersReceived: makeEvent(),
    onCompleted: makeEvent(),
    onErrorOccurred: makeEvent()
  }};
  c.webNavigation = c.webNavigation || {{
    onCommitted: makeEvent(),
    onCompleted: makeEvent(),
    onDOMContentLoaded: makeEvent(),
    onBeforeNavigate: makeEvent(),
    onHistoryStateUpdated: makeEvent(),
    getAllFrames: function(_o, cb){{ return makePromiseOrCb([], cb); }}
  }};
  c.idle = c.idle || {{
    queryState: function(_s, cb){{ return makePromiseOrCb('active', cb); }},
    setDetectionInterval: function(){{}},
    onStateChanged: makeEvent()
  }};
  c.offscreen = c.offscreen || {{
    createDocument: function(_o, cb){{ return makePromiseOrCb(undefined, cb); }},
    closeDocument: function(cb){{ return makePromiseOrCb(undefined, cb); }},
    hasDocument: function(cb){{ return makePromiseOrCb(false, cb); }}
  }};
  c.declarativeContent = c.declarativeContent || {{
    onPageChanged: {{ addRules: function(_r, cb){{ return makePromiseOrCb(undefined, cb); }}, removeRules: function(_r, cb){{ return makePromiseOrCb(undefined, cb); }}, getRules: function(_r, cb){{ return makePromiseOrCb([], cb); }} }}
  }};

  // --- Service Worker compatibility & lifecycle events for background workers ---
  if (IS_BG) {{
    window.self = window;
    if (typeof window.importScripts !== 'function') {{
      window.importScripts = function(){{
        var bgDir = typeof window.__auroraBgDir === 'string' ? window.__auroraBgDir : '';
        for (var i = 0; i < arguments.length; i++) {{
          try {{
            var rawArg = String(arguments[i] || '');
            var candidates = [resolveExtUrl(rawArg)];
            if (bgDir && !/^(https?:|chrome-extension:|\/)/i.test(rawArg)) {{
              candidates.unshift(resolveExtUrl(bgDir + rawArg));
            }}
            for (var j = 0; j < candidates.length; j++) {{
              var xhr = new XMLHttpRequest();
              xhr.open('GET', candidates[j], false);
              xhr.send(null);
              if (xhr.status >= 200 && xhr.status < 300 && xhr.responseText) {{
                (0, eval)(xhr.responseText);
                break;
              }}
            }}
          }} catch(_e) {{}}
        }}
      }};
    }}
    window.skipWaiting = window.skipWaiting || function(){{ return Promise.resolve(); }};
    window.clients = window.clients || {{
      claim: function(){{ return Promise.resolve(); }},
      matchAll: function(){{ return Promise.resolve([]); }},
      get: function(){{ return Promise.resolve(undefined); }},
      openWindow: function(u){{ openExternalOrTab(u, true); return Promise.resolve(null); }}
    }};
    window.registration = window.registration || {{
      scope: EXT_BASE || '/',
      update: function(){{ return Promise.resolve(); }},
      showNotification: function(){{ return Promise.resolve(); }}
    }};
    window.addEventListener('load', function(){{
      setTimeout(function(){{
        try {{
          var verKey = lsPrefix + '__installed_version__';
          var prevVer = localStorage.getItem(verKey);
          var curVer = (MANIFEST && MANIFEST.version) || '1.0';
          if (!prevVer) {{
            localStorage.setItem(verKey, curVer);
            rtOnInstalled.dispatch({{ reason: 'install' }});
          }} else if (prevVer !== curVer) {{
            localStorage.setItem(verKey, curVer);
            rtOnInstalled.dispatch({{ reason: 'update', previousVersion: prevVer }});
          }}
        }} catch(_e) {{
          try {{ rtOnInstalled.dispatch({{ reason: 'install' }}); }} catch(_e2) {{}}
        }}
        try {{ rtOnStartup.dispatch(); }} catch(_e) {{}}
      }}, 30);
    }});
  }}

  // --- Popup Flexible Auto-Resize & Navigation Handling (Chrome/Edge spec: max 800x600) ---
  if (IS_POPUP && API_BASE) {{
    var MAX_W = 800;
    var MAX_H = 600;
    var MIN_W = 260;
    var MIN_H = 120;
    var lastW = 0;
    var lastH = 0;
    var rafId = 0;

    function measureAndSend(){{
      rafId = 0;
      var de = document.documentElement;
      var body = document.body;
      if (!de || !body) return;
      var bs = window.getComputedStyle(body);
      var hs = window.getComputedStyle(de);
      var mx = (parseFloat(bs.marginLeft) || 0) + (parseFloat(bs.marginRight) || 0)
             + (parseFloat(hs.marginLeft) || 0) + (parseFloat(hs.marginRight) || 0);
      var my = (parseFloat(bs.marginTop) || 0) + (parseFloat(bs.marginBottom) || 0)
             + (parseFloat(hs.marginTop) || 0) + (parseFloat(hs.marginBottom) || 0);

      var bRect = body.getBoundingClientRect();
      var natH = Math.ceil(Math.max(body.scrollHeight + my, bRect.height + my));
      if (natH < 20) natH = Math.ceil(Math.max(de.scrollHeight, de.offsetHeight));

      var vw = window.innerWidth || 0;
      var natW = Math.ceil(Math.max(de.scrollWidth, body.scrollWidth + mx));
      var childMaxRight = 0;
      try {{
        var children = body.children;
        for (var i = 0; i < children.length; i++) {{
          var el = children[i];
          var cs = window.getComputedStyle(el);
          if (cs.display === 'none' || cs.position === 'fixed' || cs.position === 'absolute') continue;
          var r = el.getBoundingClientRect();
          if (r.width > 0 && r.right > childMaxRight) childMaxRight = r.right;
        }}
      }} catch(_e) {{}}
      var boxW = Math.ceil(Math.max(bRect.width + mx, childMaxRight + (parseFloat(bs.marginRight) || 0) + (parseFloat(bs.paddingRight) || 0)));
      if (boxW > 0 && boxW < vw - 2 && de.scrollWidth <= vw + 1) {{
        natW = Math.max(boxW, Math.ceil(body.scrollWidth + mx));
      }} else if (boxW > natW) {{
        natW = boxW;
      }}

      // Reserve vertical scrollbar space when content exceeds MAX_H so right-edge toggles never clip
      if (natH > MAX_H && (de.clientWidth === 0 || vw - de.clientWidth < 4)) {{
        natW += 17;
      }}

      var targetW = Math.min(MAX_W, Math.max(MIN_W, natW));
      var targetH = Math.min(MAX_H, Math.max(MIN_H, natH));
      if (Math.abs(targetW - lastW) >= 2 || Math.abs(targetH - lastH) >= 2) {{
        lastW = targetW;
        lastH = targetH;
        postJson('/api/ext/resize', {{ extId: EXT_ID, width: targetW, height: targetH }});
      }}
    }}

    function scheduleMeasure(){{
      if (rafId) return;
      rafId = requestAnimationFrame(measureAndSend);
    }}

    var origClose = window.close;
    window.close = function(){{
      postJson('/api/ext/close', {{ extId: EXT_ID }});
      try {{ if (origClose) origClose.call(window); }} catch(_e) {{}}
    }};

    var origOpen = window.open;
    window.open = function(url, target){{
      if (url && (!target || target === '_blank' || /^https?:/i.test(String(url)))) {{
        openExternalOrTab(String(url), true);
        return null;
      }}
      try {{ return origOpen ? origOpen.apply(window, arguments) : null; }} catch(_e) {{ return null; }}
    }};

    document.addEventListener('click', function(ev){{
      var a = ev.target && ev.target.closest ? ev.target.closest('a[href]') : null;
      if (!a) return;
      var href = a.getAttribute('href') || '';
      if (!href || href[0] === '#' || /^javascript:/i.test(href)) return;
      var full = a.href || href;
      var isExternal = /^https?:/i.test(full) && (!EXT_BASE || full.indexOf(EXT_BASE) !== 0);
      if (a.target === '_blank' || isExternal) {{
        ev.preventDefault();
        openExternalOrTab(full, true);
      }}
    }}, true);

    function startObservers(){{
      scheduleMeasure();
      [0, 60, 180, 400, 900, 1600].forEach(function(ms){{ setTimeout(scheduleMeasure, ms); }});
      if (document.fonts && document.fonts.ready) {{
        document.fonts.ready.then(scheduleMeasure).catch(function(){{}});
      }}
      if (typeof ResizeObserver !== 'undefined') {{
        var ro = new ResizeObserver(scheduleMeasure);
        try {{ ro.observe(document.documentElement); }} catch(_e) {{}}
        if (document.body) {{ try {{ ro.observe(document.body); }} catch(_e) {{}} }}
      }}
      if (typeof MutationObserver !== 'undefined') {{
        var mo = new MutationObserver(scheduleMeasure);
        try {{ mo.observe(document.documentElement, {{ childList: true, subtree: true, attributes: true, characterData: true }}); }} catch(_e) {{}}
      }}
    }}
    if (document.readyState === 'loading') {{
      document.addEventListener('DOMContentLoaded', startObservers);
    }} else {{
      startObservers();
    }}
    window.addEventListener('load', scheduleMeasure);
  }}
}})();"#,
        ext_id_json = ext_id_json,
        ext_base_json = ext_base_json,
        manifest_json = manifest_json,
        messages_json = messages_json,
        local_json = local_json,
        sync_json = sync_json,
        session_json = session_json,
        granted_perms_json = granted_perms_json,
        granted_origins_json = granted_origins_json,
        badge_text_json = badge_text_json,
        badge_color_json = badge_color_json,
        badge_text_color_json = badge_text_color_json,
        tab_url_json = tab_url_json,
        tab_title_json = tab_title_json,
        tab_incog_js = tab_incog_js,
        options_url_json = options_url_json,
        popup_url_json = popup_url_json,
        api_base_json = api_base_json,
        is_popup_js = is_popup_js
    )
}

pub fn is_chromium_extension_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| matches!(b, b'a'..=b'p'))
}

pub fn extract_crx_id_from_url(url: &str) -> Option<String> {
    let lowered = url.to_ascii_lowercase();
    for token in lowered.split(&['?', '&', '=', '%', '/', '#'][..]) {
        let clean = token.trim();
        if is_chromium_extension_id(clean) {
            return Some(clean.to_string());
        }
        if let Some(rest) = clean.strip_prefix("id%3d").or_else(|| clean.strip_prefix("3d")) {
            let candidate = rest.split(&['&', '%'][..]).next().unwrap_or("");
            if is_chromium_extension_id(candidate) {
                return Some(candidate.to_string());
            }
        }
    }
    None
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
    let kind = if without_query.contains("microsoftedge.microsoft.com/addons")
        || without_query.contains("edge.microsoft.com")
    {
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
    if let Some(id) = extract_crx_id_from_url(&lowered) {
        return Some((kind, id));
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

fn parse_manifest_json(raw: &str) -> Result<ExtensionManifest, String> {
    let clean = raw.trim_start_matches('\u{feff}').trim();
    serde_json::from_str::<ExtensionManifest>(clean).or_else(|_| {
        let relaxed = strip_json_comments_and_trailing_commas(clean);
        serde_json::from_str::<ExtensionManifest>(&relaxed).map_err(|e| e.to_string())
    })
}

// ============================================================================
// Pure-Rust SHA-256 + CRX3 Protobuf/DER Parser + Windows CNG Signature Verifier
// ============================================================================

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

fn sha256_compress(state: &mut [u32; 8], block: &[u8; 64]) {
    let mut w = [0u32; 64];
    for i in 0..16 {
        w[i] = u32::from_be_bytes([
            block[i * 4],
            block[i * 4 + 1],
            block[i * 4 + 2],
            block[i * 4 + 3],
        ]);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ ((!e) & g);
        let temp1 = h
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(SHA256_K[i])
            .wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let temp2 = s0.wrapping_add(maj);

        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(temp1);
        d = c;
        c = b;
        b = a;
        a = temp1.wrapping_add(temp2);
    }
    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
    state[4] = state[4].wrapping_add(e);
    state[5] = state[5].wrapping_add(f);
    state[6] = state[6].wrapping_add(g);
    state[7] = state[7].wrapping_add(h);
}

pub fn sha256_chunks(chunks: &[&[u8]]) -> [u8; 32] {
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let mut buf = [0u8; 64];
    let mut buf_len = 0usize;
    let mut total_bits = 0u64;

    for &chunk in chunks {
        total_bits = total_bits.wrapping_add((chunk.len() as u64).wrapping_mul(8));
        let mut idx = 0usize;
        if buf_len > 0 {
            let need = 64 - buf_len;
            let take = need.min(chunk.len());
            buf[buf_len..buf_len + take].copy_from_slice(&chunk[..take]);
            buf_len += take;
            idx += take;
            if buf_len == 64 {
                sha256_compress(&mut state, &buf);
                buf_len = 0;
            }
        }
        while idx + 64 <= chunk.len() {
            let mut block = [0u8; 64];
            block.copy_from_slice(&chunk[idx..idx + 64]);
            sha256_compress(&mut state, &block);
            idx += 64;
        }
        if idx < chunk.len() {
            let rem = chunk.len() - idx;
            buf[..rem].copy_from_slice(&chunk[idx..]);
            buf_len = rem;
        }
    }

    buf[buf_len] = 0x80;
    buf_len += 1;
    if buf_len > 56 {
        buf[buf_len..64].fill(0);
        sha256_compress(&mut state, &buf);
        buf_len = 0;
    }
    buf[buf_len..56].fill(0);
    buf[56..64].copy_from_slice(&total_bits.to_be_bytes());
    sha256_compress(&mut state, &buf);

    let mut out = [0u8; 32];
    for (i, word) in state.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn hex_prefix(bytes: &[u8], count: usize) -> String {
    bytes
        .iter()
        .take(count)
        .map(|b| format!("{:02x}", b))
        .collect()
}

fn crx_id_from_pubkey_spki(pubkey_der: &[u8]) -> ([u8; 16], String) {
    let digest = sha256_chunks(&[pubkey_der]);
    let mut id_bytes = [0u8; 16];
    id_bytes.copy_from_slice(&digest[..16]);
    let mut id_str = String::with_capacity(32);
    for b in id_bytes {
        id_str.push((b'a' + (b >> 4)) as char);
        id_str.push((b'a' + (b & 0x0F)) as char);
    }
    (id_bytes, id_str)
}

fn pb_read_varint(data: &[u8], pos: &mut usize) -> Option<u64> {
    let mut val = 0u64;
    let mut shift = 0u32;
    while *pos < data.len() && shift < 64 {
        let byte = data[*pos];
        *pos += 1;
        val |= ((byte & 0x7F) as u64) << shift;
        if (byte & 0x80) == 0 {
            return Some(val);
        }
        shift += 7;
    }
    None
}

fn pb_skip_field(data: &[u8], pos: &mut usize, wire: u64) -> Option<()> {
    match wire {
        0 => {
            pb_read_varint(data, pos)?;
        }
        1 => {
            *pos = pos.checked_add(8)?;
        }
        2 => {
            let len = usize::try_from(pb_read_varint(data, pos)?).ok()?;
            *pos = pos.checked_add(len)?;
        }
        5 => {
            *pos = pos.checked_add(4)?;
        }
        _ => return None,
    }
    (*pos <= data.len()).then_some(())
}

fn pb_read_bytes<'a>(data: &'a [u8], pos: &mut usize) -> Option<&'a [u8]> {
    let len = usize::try_from(pb_read_varint(data, pos)?).ok()?;
    let end = pos.checked_add(len)?;
    if end > data.len() {
        return None;
    }
    let slice = &data[*pos..end];
    *pos = end;
    Some(slice)
}

struct ParsedKeyProof<'a> {
    public_key: &'a [u8],
    signature: &'a [u8],
}

fn parse_key_proof(buf: &[u8]) -> Option<ParsedKeyProof<'_>> {
    let mut pos = 0usize;
    let mut public_key: Option<&[u8]> = None;
    let mut signature: Option<&[u8]> = None;
    while pos < buf.len() {
        let tag = pb_read_varint(buf, &mut pos)?;
        let field = tag >> 3;
        let wire = tag & 0x07;
        match (field, wire) {
            (1, 2) => public_key = Some(pb_read_bytes(buf, &mut pos)?),
            (2, 2) => signature = Some(pb_read_bytes(buf, &mut pos)?),
            _ => pb_skip_field(buf, &mut pos, wire)?,
        }
    }
    Some(ParsedKeyProof {
        public_key: public_key?,
        signature: signature?,
    })
}

fn parse_signed_header_crx_id(buf: &[u8]) -> Option<&[u8]> {
    let mut pos = 0usize;
    while pos < buf.len() {
        let tag = pb_read_varint(buf, &mut pos)?;
        let field = tag >> 3;
        let wire = tag & 0x07;
        if field == 1 && wire == 2 {
            return Some(pb_read_bytes(buf, &mut pos)?);
        }
        pb_skip_field(buf, &mut pos, wire)?;
    }
    None
}

struct ParsedCrx3Header<'a> {
    rsa_proofs: Vec<ParsedKeyProof<'a>>,
    ecdsa_proofs: Vec<ParsedKeyProof<'a>>,
    signed_header_data: &'a [u8],
}

fn parse_crx3_header(buf: &[u8]) -> Option<ParsedCrx3Header<'_>> {
    let mut pos = 0usize;
    let mut rsa_proofs = Vec::new();
    let mut ecdsa_proofs = Vec::new();
    let mut signed_header_data: Option<&[u8]> = None;
    while pos < buf.len() {
        let tag = pb_read_varint(buf, &mut pos)?;
        let field = tag >> 3;
        let wire = tag & 0x07;
        match (field, wire) {
            (2, 2) => {
                if let Some(p) = parse_key_proof(pb_read_bytes(buf, &mut pos)?) {
                    rsa_proofs.push(p);
                }
            }
            (3, 2) => {
                if let Some(p) = parse_key_proof(pb_read_bytes(buf, &mut pos)?) {
                    ecdsa_proofs.push(p);
                }
            }
            (10000, 2) => {
                signed_header_data = Some(pb_read_bytes(buf, &mut pos)?);
            }
            _ => pb_skip_field(buf, &mut pos, wire)?,
        }
    }
    Some(ParsedCrx3Header {
        rsa_proofs,
        ecdsa_proofs,
        signed_header_data: signed_header_data?,
    })
}

fn der_read_tlv<'a>(data: &'a [u8], pos: &mut usize) -> Option<(u8, &'a [u8])> {
    let tag = *data.get(*pos)?;
    *pos += 1;
    let first_len = *data.get(*pos)?;
    *pos += 1;
    let len = if (first_len & 0x80) == 0 {
        first_len as usize
    } else {
        let num_bytes = (first_len & 0x7F) as usize;
        if num_bytes == 0 || num_bytes > 4 {
            return None;
        }
        let mut l = 0usize;
        for _ in 0..num_bytes {
            l = (l << 8) | (*data.get(*pos)? as usize);
            *pos += 1;
        }
        l
    };
    let end = pos.checked_add(len)?;
    if end > data.len() {
        return None;
    }
    let slice = &data[*pos..end];
    *pos = end;
    Some((tag, slice))
}

fn der_strip_leading_zero(bytes: &[u8]) -> &[u8] {
    let mut s = bytes;
    while s.len() > 1 && s[0] == 0 {
        s = &s[1..];
    }
    s
}

fn parse_rsa_spki(spki: &[u8]) -> Option<(&[u8], &[u8])> {
    const OID_RSA: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01];
    let mut pos = 0;
    let (tag, outer) = der_read_tlv(spki, &mut pos)?;
    if tag != 0x30 {
        return None;
    }
    let mut opos = 0;
    let (alg_tag, alg_seq) = der_read_tlv(outer, &mut opos)?;
    if alg_tag != 0x30 {
        return None;
    }
    let mut apos = 0;
    let (oid_tag, oid) = der_read_tlv(alg_seq, &mut apos)?;
    if oid_tag != 0x06 || oid != OID_RSA {
        return None;
    }
    let (bs_tag, bitstr) = der_read_tlv(outer, &mut opos)?;
    if bs_tag != 0x03 || bitstr.is_empty() || bitstr[0] != 0 {
        return None;
    }
    let mut rpos = 0;
    let (seq_tag, rsa_seq) = der_read_tlv(&bitstr[1..], &mut rpos)?;
    if seq_tag != 0x30 {
        return None;
    }
    let mut kpos = 0;
    let (n_tag, n_bytes) = der_read_tlv(rsa_seq, &mut kpos)?;
    let (e_tag, e_bytes) = der_read_tlv(rsa_seq, &mut kpos)?;
    if n_tag != 0x02 || e_tag != 0x02 {
        return None;
    }
    Some((der_strip_leading_zero(n_bytes), der_strip_leading_zero(e_bytes)))
}

fn parse_ecdsa_p256_spki(spki: &[u8]) -> Option<([u8; 32], [u8; 32])> {
    const OID_EC_PUB: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01];
    const OID_P256: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07];
    let mut pos = 0;
    let (tag, outer) = der_read_tlv(spki, &mut pos)?;
    if tag != 0x30 {
        return None;
    }
    let mut opos = 0;
    let (alg_tag, alg_seq) = der_read_tlv(outer, &mut opos)?;
    if alg_tag != 0x30 {
        return None;
    }
    let mut apos = 0;
    let (oid_tag, oid) = der_read_tlv(alg_seq, &mut apos)?;
    let (curve_tag, curve) = der_read_tlv(alg_seq, &mut apos)?;
    if oid_tag != 0x06 || oid != OID_EC_PUB || curve_tag != 0x06 || curve != OID_P256 {
        return None;
    }
    let (bs_tag, bitstr) = der_read_tlv(outer, &mut opos)?;
    if bs_tag != 0x03 || bitstr.len() != 66 || bitstr[0] != 0 || bitstr[1] != 0x04 {
        return None;
    }
    let mut x = [0u8; 32];
    let mut y = [0u8; 32];
    x.copy_from_slice(&bitstr[2..34]);
    y.copy_from_slice(&bitstr[34..66]);
    Some((x, y))
}

fn parse_ecdsa_der_sig_to_raw64(der_sig: &[u8]) -> Option<[u8; 64]> {
    let mut pos = 0;
    let (tag, seq) = der_read_tlv(der_sig, &mut pos)?;
    if tag != 0x30 {
        return None;
    }
    let mut spos = 0;
    let (rt, r) = der_read_tlv(seq, &mut spos)?;
    let (st, s) = der_read_tlv(seq, &mut spos)?;
    if rt != 0x02 || st != 0x02 {
        return None;
    }
    let r = der_strip_leading_zero(r);
    let s = der_strip_leading_zero(s);
    if r.len() > 32 || s.len() > 32 {
        return None;
    }
    let mut out = [0u8; 64];
    out[32 - r.len()..32].copy_from_slice(r);
    out[64 - s.len()..64].copy_from_slice(s);
    Some(out)
}

#[cfg(target_os = "windows")]
mod win_cng {
    use std::ffi::c_void;
    use std::sync::OnceLock;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

    type FnOpenAlg = unsafe extern "system" fn(*mut isize, *const u16, *const u16, u32) -> i32;
    type FnCloseAlg = unsafe extern "system" fn(isize, u32) -> i32;
    type FnImportKey =
        unsafe extern "system" fn(isize, isize, *const u16, *mut isize, *const u8, u32, u32) -> i32;
    type FnDestroyKey = unsafe extern "system" fn(isize) -> i32;
    type FnVerifySig =
        unsafe extern "system" fn(isize, *const c_void, *const u8, u32, *const u8, u32, u32) -> i32;

    struct BcryptApi {
        open_alg: FnOpenAlg,
        close_alg: FnCloseAlg,
        import_key: FnImportKey,
        destroy_key: FnDestroyKey,
        verify_sig: FnVerifySig,
    }

    #[repr(C)]
    struct Pkcs1PaddingInfo {
        psz_alg_id: *const u16,
    }

    fn load_bcrypt() -> Option<&'static BcryptApi> {
        static API: OnceLock<Option<BcryptApi>> = OnceLock::new();
        API.get_or_init(|| unsafe {
            let dll: Vec<u16> = "bcrypt.dll\0".encode_utf16().collect();
            let hmod = LoadLibraryW(dll.as_ptr());
            if hmod.is_null() {
                return None;
            }
            macro_rules! sym {
                ($name:literal, $ty:ty) => {{
                    let p = GetProcAddress(hmod, concat!($name, "\0").as_ptr())?;
                    std::mem::transmute::<_, $ty>(p)
                }};
            }
            Some(BcryptApi {
                open_alg: sym!("BCryptOpenAlgorithmProvider", FnOpenAlg),
                close_alg: sym!("BCryptCloseAlgorithmProvider", FnCloseAlg),
                import_key: sym!("BCryptImportKeyPair", FnImportKey),
                destroy_key: sym!("BCryptDestroyKey", FnDestroyKey),
                verify_sig: sym!("BCryptVerifySignature", FnVerifySig),
            })
        })
        .as_ref()
    }

    pub fn verify_rsa_pkcs1_sha256(modulus: &[u8], exponent: &[u8], digest: &[u8; 32], sig: &[u8]) -> bool {
        let Some(api) = load_bcrypt() else {
            return false;
        };
        if modulus.is_empty() || exponent.is_empty() || sig.is_empty() {
            return false;
        }
        let mut blob = Vec::with_capacity(24 + exponent.len() + modulus.len());
        blob.extend_from_slice(&0x3141_5352u32.to_le_bytes()); // BCRYPT_RSAPUBLIC_MAGIC "RSA1"
        blob.extend_from_slice(&((modulus.len() as u32) * 8).to_le_bytes());
        blob.extend_from_slice(&(exponent.len() as u32).to_le_bytes());
        blob.extend_from_slice(&(modulus.len() as u32).to_le_bytes());
        blob.extend_from_slice(&0u32.to_le_bytes());
        blob.extend_from_slice(&0u32.to_le_bytes());
        blob.extend_from_slice(exponent);
        blob.extend_from_slice(modulus);

        let alg_id: Vec<u16> = "RSA\0".encode_utf16().collect();
        let blob_type: Vec<u16> = "RSAPUBLICBLOB\0".encode_utf16().collect();
        let hash_alg: Vec<u16> = "SHA256\0".encode_utf16().collect();
        let pad = Pkcs1PaddingInfo {
            psz_alg_id: hash_alg.as_ptr(),
        };

        unsafe {
            let mut h_alg: isize = 0;
            if (api.open_alg)(&mut h_alg, alg_id.as_ptr(), std::ptr::null(), 0) != 0 {
                return false;
            }
            let mut h_key: isize = 0;
            let imported = (api.import_key)(
                h_alg,
                0,
                blob_type.as_ptr(),
                &mut h_key,
                blob.as_ptr(),
                blob.len() as u32,
                0,
            );
            let ok = if imported == 0 {
                const BCRYPT_PAD_PKCS1: u32 = 0x0000_0002;
                let st = (api.verify_sig)(
                    h_key,
                    &pad as *const _ as *const c_void,
                    digest.as_ptr(),
                    digest.len() as u32,
                    sig.as_ptr(),
                    sig.len() as u32,
                    BCRYPT_PAD_PKCS1,
                );
                (api.destroy_key)(h_key);
                st == 0
            } else {
                false
            };
            (api.close_alg)(h_alg, 0);
            ok
        }
    }

    pub fn verify_ecdsa_p256_sha256(qx: &[u8; 32], qy: &[u8; 32], digest: &[u8; 32], sig_raw64: &[u8; 64]) -> bool {
        let Some(api) = load_bcrypt() else {
            return false;
        };
        let mut blob = Vec::with_capacity(8 + 64);
        blob.extend_from_slice(&0x3153_4345u32.to_le_bytes()); // BCRYPT_ECDSA_PUBLIC_P256_MAGIC "ECS1"
        blob.extend_from_slice(&32u32.to_le_bytes());
        blob.extend_from_slice(qx);
        blob.extend_from_slice(qy);

        let alg_id: Vec<u16> = "ECDSA_P256\0".encode_utf16().collect();
        let blob_type: Vec<u16> = "ECCPUBLICBLOB\0".encode_utf16().collect();

        unsafe {
            let mut h_alg: isize = 0;
            if (api.open_alg)(&mut h_alg, alg_id.as_ptr(), std::ptr::null(), 0) != 0 {
                return false;
            }
            let mut h_key: isize = 0;
            let imported = (api.import_key)(
                h_alg,
                0,
                blob_type.as_ptr(),
                &mut h_key,
                blob.as_ptr(),
                blob.len() as u32,
                0,
            );
            let ok = if imported == 0 {
                let st = (api.verify_sig)(
                    h_key,
                    std::ptr::null(),
                    digest.as_ptr(),
                    digest.len() as u32,
                    sig_raw64.as_ptr(),
                    sig_raw64.len() as u32,
                    0,
                );
                (api.destroy_key)(h_key);
                st == 0
            } else {
                false
            };
            (api.close_alg)(h_alg, 0);
            ok
        }
    }
}

fn verify_rsa_sig(spki: &[u8], digest: &[u8; 32], sig: &[u8]) -> bool {
    let Some((modulus, exponent)) = parse_rsa_spki(spki) else {
        return false;
    };
    #[cfg(target_os = "windows")]
    {
        win_cng::verify_rsa_pkcs1_sha256(modulus, exponent, digest, sig)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (modulus, exponent, digest, sig);
        false
    }
}

fn verify_ecdsa_sig(spki: &[u8], digest: &[u8; 32], der_sig: &[u8]) -> bool {
    let Some((qx, qy)) = parse_ecdsa_p256_spki(spki) else {
        return false;
    };
    let Some(raw64) = parse_ecdsa_der_sig_to_raw64(der_sig) else {
        return false;
    };
    #[cfg(target_os = "windows")]
    {
        win_cng::verify_ecdsa_p256_sha256(&qx, &qy, digest, &raw64)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (qx, qy, digest, raw64);
        false
    }
}

/// Validates CRX3/CRX2 container integrity, derives the real 32-char `a-p` publisher extension ID,
/// and verifies RSA-PKCS1-SHA256 / ECDSA-P256-SHA256 proofs via Windows CNG (`bcrypt.dll`).
pub fn verify_crx_package(bytes: &[u8], expected_id: Option<&str>) -> Result<CrxVerificationInfo, String> {
    if bytes.starts_with(b"PK\x03\x04") {
        return Ok(CrxVerificationInfo {
            format: "ZIP".to_string(),
            extension_id: expected_id.map(str::to_string),
            verified: false,
            signer_fingerprint: None,
            note: "Unsigned ZIP package".to_string(),
        });
    }
    if bytes.len() < 12 || !bytes.starts_with(b"Cr24") {
        return Err("File is neither a valid .crx nor a .zip Chromium extension archive.".to_string());
    }
    let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    match version {
        3 => {
            let header_len =
                u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
            let zip_offset = 12usize
                .checked_add(header_len)
                .ok_or_else(|| "CRX3 header size overflow.".to_string())?;
            if zip_offset >= bytes.len() {
                return Err("CRX3 header exceeds file length.".to_string());
            }
            let header_bytes = &bytes[12..zip_offset];
            let zip_bytes = &bytes[zip_offset..];
            if !zip_bytes.starts_with(b"PK\x03\x04") {
                return Err("CRX3 payload is not a valid ZIP archive.".to_string());
            }
            let header = parse_crx3_header(header_bytes)
                .ok_or_else(|| "Malformed CRX3 protobuf header.".to_string())?;
            let crx_id_raw = parse_signed_header_crx_id(header.signed_header_data)
                .filter(|id| id.len() == 16)
                .ok_or_else(|| "CRX3 signed_header_data missing 16-byte crx_id.".to_string())?;
            let mut derived_id = String::with_capacity(32);
            for &b in crx_id_raw {
                derived_id.push((b'a' + (b >> 4)) as char);
                derived_id.push((b'a' + (b & 0x0F)) as char);
            }
            if let Some(exp) = expected_id {
                if is_chromium_extension_id(exp) && exp != derived_id {
                    return Err(format!(
                        "CRX3 ID mismatch (expected {}, got {}).",
                        exp, derived_id
                    ));
                }
            }
            let signed_len_le = (header.signed_header_data.len() as u32).to_le_bytes();
            let digest = sha256_chunks(&[
                b"CRX3 SignedData\0",
                &signed_len_le,
                header.signed_header_data,
                zip_bytes,
            ]);

            let mut matched_id_key = false;
            let mut verified = false;
            let mut signer_fp: Option<String> = None;

            for proof in &header.rsa_proofs {
                let (pub_id_bytes, _) = crx_id_from_pubkey_spki(proof.public_key);
                if pub_id_bytes.as_slice() != crx_id_raw {
                    continue;
                }
                matched_id_key = true;
                if signer_fp.is_none() {
                    let key_hash = sha256_chunks(&[proof.public_key]);
                    signer_fp = Some(format!("RSA-SHA256:{}", hex_prefix(&key_hash, 8)));
                }
                if verify_rsa_sig(proof.public_key, &digest, proof.signature) {
                    verified = true;
                    break;
                }
            }
            if !verified {
                for proof in &header.ecdsa_proofs {
                    let (pub_id_bytes, _) = crx_id_from_pubkey_spki(proof.public_key);
                    if pub_id_bytes.as_slice() != crx_id_raw {
                        continue;
                    }
                    matched_id_key = true;
                    if signer_fp.is_none() {
                        let key_hash = sha256_chunks(&[proof.public_key]);
                        signer_fp = Some(format!("ECDSA-P256:{}", hex_prefix(&key_hash, 8)));
                    }
                    if verify_ecdsa_sig(proof.public_key, &digest, proof.signature) {
                        verified = true;
                        break;
                    }
                }
            }

            if !matched_id_key {
                return Err("CRX3 has no public key proof matching its crx_id.".to_string());
            }
            #[cfg(target_os = "windows")]
            if !verified {
                return Err("CRX3 cryptographic signature verification failed.".to_string());
            }

            Ok(CrxVerificationInfo {
                format: "CRX3".to_string(),
                extension_id: Some(derived_id),
                verified,
                signer_fingerprint: signer_fp,
                note: if verified {
                    "Signature verified (CRX3)".to_string()
                } else {
                    "CRX3 header & ID validated".to_string()
                },
            })
        }
        2 if bytes.len() >= 16 => {
            let pubkey_len =
                u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
            let sig_len =
                u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as usize;
            let pub_end = 16usize
                .checked_add(pubkey_len)
                .ok_or_else(|| "CRX2 pubkey size overflow.".to_string())?;
            let zip_offset = pub_end
                .checked_add(sig_len)
                .ok_or_else(|| "CRX2 signature size overflow.".to_string())?;
            if zip_offset >= bytes.len() {
                return Err("CRX2 header exceeds file length.".to_string());
            }
            let pubkey = &bytes[16..pub_end];
            let sig = &bytes[pub_end..zip_offset];
            let zip_bytes = &bytes[zip_offset..];
            if !zip_bytes.starts_with(b"PK\x03\x04") {
                return Err("CRX2 payload is not a valid ZIP archive.".to_string());
            }
            let (_, derived_id) = crx_id_from_pubkey_spki(pubkey);
            if let Some(exp) = expected_id {
                if is_chromium_extension_id(exp) && exp != derived_id {
                    return Err(format!(
                        "CRX2 ID mismatch (expected {}, got {}).",
                        exp, derived_id
                    ));
                }
            }
            let digest = sha256_chunks(&[zip_bytes]);
            let verified = verify_rsa_sig(pubkey, &digest, sig);
            #[cfg(target_os = "windows")]
            if !verified {
                return Err("CRX2 RSA signature verification failed.".to_string());
            }
            let key_hash = sha256_chunks(&[pubkey]);
            Ok(CrxVerificationInfo {
                format: "CRX2".to_string(),
                extension_id: Some(derived_id),
                verified,
                signer_fingerprint: Some(format!("RSA-SHA256:{}", hex_prefix(&key_hash, 8))),
                note: if verified {
                    "Signature verified (CRX2)".to_string()
                } else {
                    "CRX2 header & ID validated".to_string()
                },
            })
        }
        other => Err(format!("Unsupported CRX container version: {}", other)),
    }
}

pub fn compare_ext_versions(remote: &str, local: &str) -> std::cmp::Ordering {
    let parse = |s: &str| -> Vec<u64> {
        s.trim()
            .split(|c: char| !c.is_ascii_digit())
            .filter(|p| !p.is_empty())
            .filter_map(|p| p.parse::<u64>().ok())
            .collect()
    };
    let r = parse(remote);
    let l = parse(local);
    let max_len = r.len().max(l.len());
    for i in 0..max_len {
        let rv = r.get(i).copied().unwrap_or(0);
        let lv = l.get(i).copied().unwrap_or(0);
        match rv.cmp(&lv) {
            std::cmp::Ordering::Equal => continue,
            other => return other,
        }
    }
    std::cmp::Ordering::Equal
}

/// Extracts `(version, codebase_url)` from a Chromium Omaha `<updatecheck>` XML response.
pub fn parse_omaha_update_xml(xml: &str) -> Option<(String, String)> {
    let idx = xml.find("<updatecheck")?;
    let tag_end = xml[idx..].find('>')?;
    let attrs = &xml[idx..idx + tag_end];
    let attr = |key: &str| -> Option<String> {
        let needle_dq = format!("{}=\"", key);
        if let Some(p) = attrs.find(&needle_dq) {
            let rest = &attrs[p + needle_dq.len()..];
            let end = rest.find('"')?;
            return Some(rest[..end].replace("&amp;", "&"));
        }
        let needle_sq = format!("{}='", key);
        if let Some(p) = attrs.find(&needle_sq) {
            let rest = &attrs[p + needle_sq.len()..];
            let end = rest.find('\'')?;
            return Some(rest[..end].replace("&amp;", "&"));
        }
        None
    };
    let version = attr("version")?;
    let codebase = attr("codebase")?;
    if version.trim().is_empty() || (!codebase.starts_with("https://") && !codebase.starts_with("http://")) {
        return None;
    }
    Some((version, codebase))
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
        return Err("CRX container does not contain a valid ZIP payload at declared offset.".to_string());
    }
    Err("File is neither a valid .crx nor a .zip Chromium extension archive.".to_string())
}

fn extract_crx_or_zip_to_dir(bytes: &[u8], dest_dir: &Path) -> Result<(), String> {
    let zip_bytes = locate_zip_payload(bytes)?;
    let mut archive = zip::ZipArchive::new(Cursor::new(zip_bytes))
        .map_err(|e| format!("Failed opening extension archive: {}", e))?;

    if archive.len() > MAX_ZIP_ENTRY_COUNT {
        return Err(format!(
            "Extension archive has too many files ({} > {}).",
            archive.len(),
            MAX_ZIP_ENTRY_COUNT
        ));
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

    let staging_dir = dest_dir.with_extension("aurora_staging");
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
            return Err("Unpacked extension exceeds 512 MB limit.".to_string());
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
    let manifest = parse_manifest_json(&manifest_raw).map_err(|e| {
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
