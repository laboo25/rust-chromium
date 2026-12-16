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

    #[allow(dead_code)]
    pub fn get<M: BrowserModule + 'static>(&self, id: &str) -> Option<Arc<M>> {
        let map = self.modules.read().ok()?;
        let module = map.get(id)?.clone();
        // Downcast helper via raw trait object pointer pattern is avoided by storing concrete lookups
        // or checking `as_any()`. Here we provide direct access via downcast on Arc wrapper.
        if module.as_any().is::<M>() {
            // Safe unchecked downcast avoided; modules expose typed methods via Arc clones in app context.
            None
        } else {
            None
        }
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

    #[allow(dead_code)]
    pub fn descriptors(&self) -> Vec<ModuleDescriptor> {
        let order = self.order.read().map(|o| o.clone()).unwrap_or_default();
        let map = match self.modules.read() {
            Ok(m) => m,
            Err(_) => return Vec::new(),
        };
        order
            .iter()
            .filter_map(|id| map.get(id).map(|m| m.descriptor()))
            .collect()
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
