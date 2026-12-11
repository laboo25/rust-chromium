import type { AlphaPhaseItem, ChromiumExtension, SourceFileEntry } from '../registry/types';
import { APP_VERSION, GITHUB_ARTIFACT_NAME } from '../registry/version';

export const INITIAL_EXTENSIONS: ChromiumExtension[] = [
  {
    id: 'sample-adblock-alpha',
    enabled: true,
    sourcePath: 'rust-windows/extensions/sample-adblock-alpha',
    blockedRequests: 14,
    effectType: 'adblock',
    manifest: {
      manifest_version: 3,
      name: 'Kestrel Shield AdBlocker',
      version: '0.1.0',
      description: 'Free open-source Manifest V3 tracker and banner blocker bundled with Kestrel Browser.',
      permissions: ['declarativeNetRequest', 'storage', 'activeTab'],
      host_permissions: ['<all_urls>'],
      actionTitle: 'Kestrel Shield',
    },
  },
  {
    id: 'midnight-reader-mv3',
    enabled: false,
    sourcePath: 'unpacked://midnight-reader-mv3',
    blockedRequests: 0,
    effectType: 'dark-reader',
    manifest: {
      manifest_version: 3,
      name: 'Midnight Reader CSS',
      version: '1.2.4',
      description: 'Injects adaptive dark surface stylesheets across light web pages via content_scripts.',
      permissions: ['scripting', 'storage', 'activeTab'],
      host_permissions: ['https://*/*'],
      actionTitle: 'Toggle Page Tint',
    },
  },
  {
    id: 'json-tree-inspector',
    enabled: true,
    sourcePath: 'unpacked://json-tree-inspector',
    blockedRequests: 0,
    effectType: 'json-formatter',
    manifest: {
      manifest_version: 3,
      name: 'JSON Tree Inspector',
      version: '0.9.1',
      description: 'Formats raw application/json responses into collapsible, syntax-highlighted trees.',
      permissions: ['activeTab'],
      host_permissions: ['<all_urls>'],
      actionTitle: 'Inspect JSON',
    },
  },
];

export const INITIAL_ALPHA_PHASES: AlphaPhaseItem[] = [
  {
    id: 'phase-1',
    number: '01',
    title: 'Core Registry & Module Bus',
    summary:
      'Central ModuleRegistry with dependency ordering, CommandBus dispatch, and single-source VERSION injection.',
    files: [
      'rust-windows/VERSION',
      'rust-windows/build.rs',
      'rust-windows/src/registry/mod.rs',
      'rust-windows/src/modules/command_bus.rs',
    ],
    completed: true,
  },
  {
    id: 'phase-2',
    number: '02',
    title: 'Slint Global Theme & Reusable Chrome',
    summary:
      'Global design tokens in theme.slint and zero-duplicate primitives (IconButton, BrowserTabItem, ExtensionRow) wired to AppWindow.',
    files: [
      'rust-windows/ui/styles/theme.slint',
      'rust-windows/ui/components/reusable.slint',
      'rust-windows/ui/app.slint',
    ],
    completed: true,
  },
  {
    id: 'phase-3',
    number: '03',
    title: 'Chromium / CEF Engine Integration',
    summary:
      'BrowserEngineModule configuring open-source CEF distribution, persistent local cache/profile paths, and 60Hz Slint loop pump.',
    files: [
      'rust-windows/Cargo.toml',
      'rust-windows/src/modules/browser_engine.rs',
      'rust-windows/src/modules/tab_manager.rs',
    ],
    completed: true,
  },
  {
    id: 'phase-4',
    number: '04',
    title: 'Manifest V2/V3 Extension Host',
    summary:
      'Unpacked manifest.json scanner generating --enable-extensions and --load-extension flags for CEF plus bundled sample MV3 AdBlocker.',
    files: [
      'rust-windows/src/modules/extension_host.rs',
      'rust-windows/extensions/sample-adblock-alpha/manifest.json',
      'rust-windows/extensions/sample-adblock-alpha/rules.json',
    ],
    completed: true,
  },
  {
    id: 'phase-5',
    number: '05',
    title: 'Automated Windows Build & GitHub Release',
    summary: `Free GitHub Actions workflow compiling rust-windows on windows-latest and auto-publishing ${GITHUB_ARTIFACT_NAME} to GitHub Releases.`,
    files: [
      '.github/workflows/release-rust-windows.yml',
      'rust-windows/docs/alpha-version.md',
      'rust-windows/docs/beta-version.md',
    ],
    completed: true,
  },
];

export const RUST_WINDOWS_SOURCES: SourceFileEntry[] = [
  {
    path: 'rust-windows/Cargo.toml',
    language: 'toml',
    summary: 'Rust manifest with Slint 1.9, open-source CEF bindings, and Windows API crates.',
    content: `[package]
name = "kestrel-browser"
version = "${APP_VERSION}"
edition = "2021"
license = "Apache-2.0"
build = "build.rs"

[dependencies]
slint = "1.9"
serde = { version = "1.0", features = ["derive"] }
serde_json = "1.0"
tokio = { version = "1.42", features = ["rt-multi-thread", "macros", "sync", "fs"] }
url = "2.5"
uuid = { version = "1.11", features = ["v4"] }
dirs = "5.0"

tracing = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter"] }

[target.'cfg(target_os = "windows")'.dependencies]
windows-sys = { version = "0.59", features = [
  "Win32_Foundation",
  "Win32_UI_WindowsAndMessaging",
  "Win32_System_LibraryLoader",
] }

[build-dependencies]
slint-build = "1.9"`,
  },
  {
    path: 'rust-windows/src/registry/mod.rs',
    language: 'rust',
    summary: 'Central ModuleRegistry enforcing dependency validation, lifecycle hooks, and version sync.',
    content: `pub const APP_VERSION: &str = env!("KESTREL_APP_VERSION");

pub trait BrowserModule: Send + Sync {
    fn descriptor(&self) -> ModuleDescriptor;
    fn on_init(&self, registry: &ModuleRegistry) -> Result<(), String>;
    fn on_shutdown(&self) -> Result<(), String> { Ok(()) }
    fn as_any(&self) -> &dyn Any;
}

impl ModuleRegistry {
    pub fn init_all(&self) -> Result<(), String> {
        for id in self.ordered_ids() {
            let module = self.get_raw(id)?;
            for dep in module.descriptor().dependencies {
                self.assert_registered(dep)?;
            }
            module.on_init(self)?;
        }
        Ok(())
    }
}`,
  },
  {
    path: 'rust-windows/src/modules/extension_host.rs',
    language: 'rust',
    summary: 'Parses Manifest V2/V3 unpacked Chromium extensions and builds CEF startup flags.',
    content: `pub fn load_unpacked_dir(&self, dir: &Path) -> Result<LoadedExtension, String> {
    let manifest_path = dir.join("manifest.json");
    let raw = fs::read_to_string(&manifest_path)?;
    let manifest: ExtensionManifest = serde_json::from_str(&raw)?;
    if manifest.manifest_version != 2 && manifest.manifest_version != 3 {
        return Err(format!("Unsupported manifest_version {}", manifest.manifest_version));
    }
    Ok(LoadedExtension { id, path: dir.to_path_buf(), enabled: true, manifest, blocked_count: 0 })
}

pub fn cef_extension_flags(&self) -> Vec<String> {
    let paths: Vec<String> = self.list_extensions()
        .into_iter().filter(|e| e.enabled)
        .map(|e| e.path.to_string_lossy().to_string()).collect();
    vec!["--enable-extensions".into(), format!("--load-extension={}", paths.join(","))]
}`,
  },
  {
    path: 'rust-windows/ui/styles/theme.slint',
    language: 'slint',
    summary: 'Global Slint styling tokens supporting Light and Dark modes without duplicate rules.',
    content: `export global Theme {
    in-out property <bool> dark-mode: false;
    out property <color> bg-canvas: dark-mode ? #0B0F17 : #F5F7FA;
    out property <color> bg-chrome: dark-mode ? #121826 : #EAEFF5;
    out property <color> bg-surface: dark-mode ? #1A2233 : #FFFFFF;
    out property <color> border-hairline: dark-mode ? #28334A : #D7E0EA;
    out property <color> text-primary: dark-mode ? #F1F5F9 : #0F172A;
    out property <color> accent-primary: #2563EB;
}`,
  },
  {
    path: 'rust-windows/ui/components/reusable.slint',
    language: 'slint',
    summary: 'Reusable Slint chrome primitives: IconButton, BrowserTabItem, and ExtensionRow.',
    content: `export component BrowserTabItem inherits Rectangle {
    in property <TabItemData> tab;
    callback select-tab(string);
    callback close-tab(string);
    height: 32px;
    border-radius: Theme.radius-md;
    background: tab.active ? Theme.bg-surface : transparent;
    // Shared across tab strip without duplicated markup
}`,
  },
  {
    path: '.github/workflows/release-rust-windows.yml',
    language: 'yaml',
    summary: 'Automated Windows CI workflow building rust-windows and publishing versioned GitHub Releases.',
    content: `name: Build and Release Kestrel Browser (Windows Alpha)
on:
  push:
    branches: ["main"]
    paths: ["rust-windows/**", ".github/workflows/release-rust-windows.yml"]

jobs:
  build-windows:
    runs-on: windows-latest
    steps:
      - uses: actions/checkout@v4
      - name: Read Project Version
        run: $version = (Get-Content VERSION -Raw).Trim()
      - name: Check & Build Rust + Slint Browser
        run: |
          cargo check --all-targets
          cargo build --release
      - name: Automatic GitHub Release on Build Success
        if: success()
        uses: softprops/action-gh-release@v2
        with:
          tag_name: v\${{ steps.meta.outputs.version }}
          files: rust-windows/${GITHUB_ARTIFACT_NAME}`,
  },
];
