use std::any::Any;
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use crate::registry::{BrowserModule, ModuleDescriptor, ModulePhase, ModuleRegistry, APP_VERSION};

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub enum BrowserCommand {
    NewTab { url: String },
    CloseTab { tab_id: String },
    SwitchTab { tab_id: String },
    Navigate { tab_id: String, url: String },
    GoBack { tab_id: String },
    GoForward { tab_id: String },
    Reload { tab_id: String },
    ToggleBookmark { url: String, title: String },
    TriggerExtensionAction { extension_id: String },
    ToggleExtensionEnabled { extension_id: String, enabled: bool },
    OpenDevTools { tab_id: String },
}

pub type CommandHandler = Arc<dyn Fn(&BrowserCommand) -> Result<(), String> + Send + Sync>;

pub struct CommandBusModule {
    handlers: RwLock<HashMap<String, Vec<CommandHandler>>>,
}

impl CommandBusModule {
    pub fn new() -> Self {
        Self {
            handlers: RwLock::new(HashMap::new()),
        }
    }

    pub fn subscribe(&self, topic: &str, handler: CommandHandler) {
        if let Ok(mut map) = self.handlers.write() {
            map.entry(topic.to_string()).or_default().push(handler);
        }
    }

    pub fn dispatch(&self, topic: &str, cmd: &BrowserCommand) -> Result<(), String> {
        let list = {
            let map = self.handlers.read().map_err(|_| "CommandBus read lock poisoned")?;
            map.get(topic).cloned().unwrap_or_default()
        };
        for handler in list {
            handler(cmd)?;
        }
        Ok(())
    }
}

impl BrowserModule for CommandBusModule {
    fn descriptor(&self) -> ModuleDescriptor {
        ModuleDescriptor {
            id: "core.command_bus",
            name: "Command Bus",
            version: APP_VERSION,
            dependencies: &[],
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
