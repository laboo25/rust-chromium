use std::any::Any;
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

pub const APP_VERSION: &str = env!("KESTREL_APP_VERSION");
pub const APP_NAME: &str = "Kestrel";
pub const APP_DISPLAY_NAME: &str = "Kestrel Browser";
pub const INTERNAL_SCHEME: &str = "kestrel";
pub const INTERNAL_SCHEME_PREFIX: &str = "kestrel://";

pub fn internal_url(page: &str) -> String {
    format!("{}{}", INTERNAL_SCHEME_PREFIX, page)
}

pub fn is_internal_url(url: &str) -> bool {
    url.starts_with(INTERNAL_SCHEME_PREFIX)
}

/// Strictly normalizes a URL, origin, or bare hostname to an exact lowercase host
/// (stripping scheme, path, query, fragment, userinfo, trailing dot, and standard ports).
/// Rejects empty strings, wildcards, whitespace, control characters, and non-HTTP(S) schemes.
pub fn normalize_site_host(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains('*')
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control() || c == '\\' || c == '"')
    {
        return None;
    }

    let without_scheme = if let Some((scheme, rest)) = trimmed.split_once("://") {
        let s = scheme.to_ascii_lowercase();
        if s != "http" && s != "https" {
            return None;
        }
        rest
    } else {
        let lowered = trimmed.to_ascii_lowercase();
        if lowered.starts_with("about:")
            || lowered.starts_with("data:")
            || lowered.starts_with("blob:")
            || lowered.starts_with("file:")
            || lowered.starts_with("javascript:")
            || lowered.starts_with("mailto:")
            || lowered.starts_with("tel:")
            || lowered.starts_with("chrome:")
            || lowered.starts_with("edge:")
            || lowered.starts_with("kestrel:")
        {
            return None;
        }
        trimmed
    };

    let authority = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .trim();
    if authority.is_empty() {
        return None;
    }
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host_raw = if host_port.starts_with('[') {
        let end = host_port.find(']')?;
        &host_port[..=end]
    } else {
        let (h, port_opt) = match host_port.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (host_port, None),
        };
        if let Some(p) = port_opt {
            if p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
        }
        h
    };

    let host = host_raw.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() || host.len() > 253 {
        return None;
    }
    if host.starts_with('[') {
        if host.len() < 3 || !host.ends_with(']') {
            return None;
        }
        let inner = &host[1..host.len() - 1];
        if !inner.chars().all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.') {
            return None;
        }
        return Some(host);
    }
    if !host
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_')
    {
        return None;
    }
    if host.starts_with('.') || host.starts_with('-') || host.ends_with('-') {
        return None;
    }
    Some(host)
}

pub fn site_host_matches(raw: &str, targets: &std::collections::HashSet<String>) -> bool {
    if targets.is_empty() {
        return false;
    }
    normalize_site_host(raw)
        .map(|h| targets.contains(&h))
        .unwrap_or(false)
}

/// Expands a validated host or HTTP(S) origin into concrete HTTP(S) origins for CEF cookie/storage clearing.
/// Never produces wildcard origins.
pub fn expand_host_origins(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains('*')
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control() || c == '\\' || c == '"')
    {
        return Vec::new();
    }
    if let Some((scheme, rest)) = trimmed.split_once("://") {
        let s = scheme.to_ascii_lowercase();
        if s != "http" && s != "https" {
            return Vec::new();
        }
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host_port = authority.rsplit('@').next().unwrap_or(authority).to_ascii_lowercase();
        if normalize_site_host(&format!("{}://{}", s, host_port)).is_some() {
            return vec![format!("{}://{}", s, host_port)];
        }
        return Vec::new();
    }
    if let Some(host) = normalize_site_host(trimmed) {
        return vec![format!("https://{}", host), format!("http://{}", host)];
    }
    Vec::new()
}

/// Atomically writes compact JSON to `path` via a sibling `.tmp` file + rename.
/// Avoids redundant `create_dir_all` calls when the parent directory already exists.
pub fn atomic_write_json_file<T: serde::Serialize + ?Sized>(
    path: &std::path::Path,
    value: &T,
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    let json = serde_json::to_string(value).map_err(|e| e.to_string())?;
    let tmp_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .map(|n| format!("{}.tmp", n))
        .unwrap_or_else(|| "kestrel_write.tmp".to_string());
    let tmp_path = path.with_file_name(tmp_name);
    if let Err(err) = std::fs::write(&tmp_path, json.as_bytes()) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err.to_string());
    }
    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err.to_string());
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum ModulePhase {
    Registered,
    Initialized,
    Running,
    Shutdown,
}

#[derive(Debug, Clone)]
pub struct ModuleDescriptor {
    pub id: &'static str,
    pub name: &'static str,
    pub version: &'static str,
    pub dependencies: &'static [&'static str],
    pub phase: ModulePhase,
}

pub trait BrowserModule: Send + Sync {
    fn descriptor(&self) -> ModuleDescriptor;
    fn on_init(&self, registry: &ModuleRegistry) -> Result<(), String>;
    fn on_shutdown(&self) -> Result<(), String> {
        Ok(())
    }
    fn as_any(&self) -> &dyn Any;
}

/// Central Registry coordinating all browser modules, lifecycle phases, and shared state.
pub struct ModuleRegistry {
    modules: RwLock<HashMap<&'static str, Arc<dyn BrowserModule>>>,
    order: RwLock<Vec<&'static str>>,
}

impl ModuleRegistry {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            modules: RwLock::new(HashMap::new()),
            order: RwLock::new(Vec::new()),
        })
    }

    pub fn register<M: BrowserModule + 'static>(&self, module: M) -> Result<(), String> {
        let desc = module.descriptor();
        let mut map = self.modules.write().map_err(|_| "Registry write lock poisoned")?;
        if map.contains_key(desc.id) {
            return Err(format!("Duplicate module registration: {}", desc.id));
        }
        map.insert(desc.id, Arc::new(module));
        let mut order = self.order.write().map_err(|_| "Order write lock poisoned")?;
        order.push(desc.id);
        Ok(())
    }

    pub fn init_all(&self) -> Result<(), String> {
        let ids: Vec<&'static str> = {
            let order = self.order.read().map_err(|_| "Order read lock poisoned")?;
            order.clone()
        };

        for id in ids {
            let module = {
                let map = self.modules.read().map_err(|_| "Registry read lock poisoned")?;
                map.get(id).cloned()
            };

            if let Some(m) = module {
                let desc = m.descriptor();
                for dep in desc.dependencies {
                    let map = self.modules.read().map_err(|_| "Registry read lock poisoned")?;
                    if !map.contains_key(dep) {
                        return Err(format!("Module '{}' missing dependency '{}'", desc.id, dep));
                    }
                }
                tracing::info!(
                    module = desc.id,
                    version = desc.version,
                    app_version = APP_VERSION,
                    "Initializing browser module"
                );
                m.on_init(self)?;
            }
        }
        Ok(())
    }

    pub fn shutdown_all(&self) -> Result<(), String> {
        let mut ids: Vec<&'static str> = {
            let order = self.order.read().map_err(|_| "Order read lock poisoned")?;
            order.clone()
        };
        ids.reverse();

        for id in ids {
            let module = {
                let map = self.modules.read().map_err(|_| "Registry read lock poisoned")?;
                map.get(id).cloned()
            };
            if let Some(m) = module {
                m.on_shutdown()?;
            }
        }
        Ok(())
    }
}
