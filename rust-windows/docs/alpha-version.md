# Kestrel Browser — Alpha Version Roadmap (`v0.1.0-alpha.4`)

Main Desktop Project: `rust-windows/` (Rust + Slint UI + Chromium Embedded Framework / CEF).
React Simulator: `src/` (Interactive preview & architecture simulator only).

## Alpha Phases

### Phase 1: Core Registry & Module Architecture
- Central `ModuleRegistry` (`rust-windows/src/registry/mod.rs`) with dependency ordering and lifecycle hooks (`on_init`, `on_shutdown`).
- Decoupled `CommandBusModule` for browser actions (`NewTab`, `Navigate`, `ToggleBookmark`, `TriggerExtensionAction`).
- Version single source of truth via `rust-windows/VERSION` (`0.1.0-alpha.4`) injected at compile time via `build.rs`.

### Phase 2: Slint Global Styling & Reusable Window Chrome
- Global design tokens in `rust-windows/ui/styles/theme.slint` (Light & Dark modes, surface contrast, spacing, radii).
- Reusable Slint components in `rust-windows/ui/components/reusable.slint` (`IconButton`, `BrowserTabItem`, `ExtensionRow`).
- Root `AppWindow` in `rust-windows/ui/app.slint` with tab strip, omnibox, bookmark toggle, and extension drawer.

### Phase 3: Chromium / CEF Engine Integration
- `BrowserEngineModule` (`rust-windows/src/modules/browser_engine.rs`) configured for free, open-source CEF binary distribution.
- Persistent local profile and cache directories under `%LOCALAPPDATA%\KestrelBrowser`.
- 60Hz `cef::do_message_loop_work` pump synchronized with Slint's event loop.

### Phase 4: Chromium Extension Host (Manifest V2 & V3)
- `ExtensionHostModule` (`rust-windows/src/modules/extension_host.rs`) parses `manifest.json`, validates MV2/MV3 schemas, and passes `--enable-extensions` and `--load-extension=...` flags to Chromium/CEF.
- Bundled sample MV3 extension (`rust-windows/extensions/sample-adblock-alpha/`) with `declarativeNetRequest` rules and popup UI.

### Phase 5: Automated Windows Build & GitHub Release Pipeline
- Free GitHub Actions workflow (`.github/workflows/release-rust-windows.yml`) targeting `windows-latest`.
- Version-tagged portable build artifact (`kestrel-browser-windows-x64-v0.1.0-alpha.4.zip`) automatically published to GitHub Releases upon successful build.

---

## Transition Gate to Beta (`beta-version.md`)
When all 5 Alpha phases above are verified and complete, update `rust-windows/VERSION` to `0.2.0-beta.1` and proceed to **`rust-windows/docs/beta-version.md`** to begin Beta hardening (native HWND multi-window embedding, Chrome Web Store `.crx` unpacking, hardware-accelerated WebGPU, and signed MSI/NSIS installer).
