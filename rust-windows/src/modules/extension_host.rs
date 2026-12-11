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
}

/// Manages Chromium-compatible Manifest V2/V3 unpacked extensions and bridges
/// `chrome.runtime`, `chrome.storage`, and `chrome.declarativeNetRequest` to CEF.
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

        let entry = LoadedExtension {
            id,
            path: dir.to_path_buf(),
            enabled: true,
            manifest,
            blocked_count: 0,
        };

        if let Ok(mut list) = self.loaded.write() {
            list.retain(|e| e.id != entry.id);
            list.push(entry.clone());
        }
        Ok(entry)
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
