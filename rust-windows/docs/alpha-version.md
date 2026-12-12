# Kestrel Browser — Alpha Version Roadmap (`v0.1.0-alpha.12`)

Main Desktop Project: `rust-windows/` (Rust + Slint UI + Chromium Embedded Framework / CEF).
React Simulator: `src/` (Interactive preview & architecture simulator only).

## Alpha Phases

### Phase 1: Core Registry & Module Architecture
- Central `ModuleRegistry` (`rust-windows/src/registry/mod.rs`) with dependency ordering and lifecycle hooks (`on_init`, `on_shutdown`).
- Decoupled `CommandBusModule` for browser actions (`NewTab`, `Navigate`, `ToggleBookmark`, `TriggerExtensionAction`).
- Version single source of truth via `rust-windows/VERSION` (`0.1.0-alpha.12`) injected at compile time via `build.rs`.

### Phase 2: Slint Global Styling, App Icon & Reusable Window Chrome
- Global design tokens in `rust-windows/ui/styles/theme.slint` (Light & Dark modes, compact `38px` top & nav bars, `15px` capsule radii, surface contrast).
- Multi-resolution Windows app icon (`rust-windows/assets/kestrel.ico`) embedded via `winresource` in `build.rs`, paired with Slint `Window.icon` (`kestrel.png`) and brand emblem in Top Bar and New Tab Start Page.
- Reusable Slint components in `rust-windows/ui/components/reusable.slint` (`SvgIconButton`, `VectorIcon`, `OmniboxInput` with `Ctrl+L` select-all, `CompactActionButton`, `WindowControlButton`, pill-rounded `BrowserTabItem`, `DrawerHeader`, `PopupCard`, `ExtensionRow`, `MenuRowButton`, `SpeedDialTile`).
- Root `AppWindow` (`rust-windows/ui/app.slint`) and unified New Tab `StartPage` (`rust-windows/ui/views/start_page.slint`) with:
  - Compact `38px` Tab Island bar + `38px` Navigation/Omnibox bar (`76px` total top chrome) with pill-rounded tab headers, active tab elevation, circular close buttons, and capsule URL & options bars.
  - Relative floating `PopupCard` dropdowns anchored under Extensions, Downloads, Profiles, and 3-Dot Menu buttons (click-outside & `Escape` dismissal, Win32 `SetWindowRgn` HWND cutouts so popups always render cleanly over Chromium).
  - Home button returning the active tab to the empty Start Page while keeping tab & Chromium history intact so Prev (`<`) immediately returns to the previous page.
  - Empty URL bar on New Tab, Aero Snap maximize state sync, scrollable `Flickable` Tab Island (middle-click close, right-click pin, pinned-left sorting), and live Split Tabs side-by-side Chromium viewports.

### Phase 3: Chromium / CEF Engine Integration
- `BrowserEngineModule` (`rust-windows/src/modules/browser_engine.rs`) wired to CEF 131 (`branch 6778`) exact Win64 C-ABI structs (`cef_bindings.rs`), loading `chrome_elf.dll` + `libcef.dll` cleanly from the executable directory.
- Ref-counted `KestrelClient`, `KestrelLifeSpanHandler`, `KestrelDisplayHandler`, and `KestrelApp` handlers (`CEF_RUNTIME_STYLE_ALLOY`, `multi_threaded_message_loop = 1`) for crash-free site loading, live tab title/URL sync, in-tab navigation (`load_url`, `reload`, `go_back`, `go_forward`), and `WS_CLIPCHILDREN` + `SetWindowRgn` viewport clipping across primary and split viewports.
- Persistent local profile & nested cache directories under `%LOCALAPPDATA%\KestrelBrowser\UserData`.

### Phase 4: Chromium Extension Host (Manifest V2 & V3)
- `ExtensionHostModule` (`rust-windows/src/modules/extension_host.rs`) scans `extensions/` beside the executable (preserving user enable/disable toggles on reload), parses `manifest.json`, validates MV2/MV3 schemas, and passes `--enable-extensions` and `--load-extension=...` flags to Chromium/CEF.
- Bundled sample MV3 extension (`rust-windows/extensions/sample-adblock-alpha/`) with `declarativeNetRequest` rules and popup UI.

### Phase 5: Automated Windows Build & GitHub Release Pipeline
- Free GitHub Actions workflow (`.github/workflows/release-rust-windows.yml`) targeting `windows-latest`.
- Version-tagged portable build artifact (`kestrel-browser-windows-x64-v0.1.0-alpha.12.zip`) automatically published to GitHub Releases upon successful build.

---

## Transition Gate to Beta (`beta-version.md`)
All 5 Alpha phases above are implemented in `v0.1.0-alpha.12`. Once you verify the Windows release build runs cleanly on live sites, update `rust-windows/VERSION` to `0.2.0-beta.1` and proceed to **`rust-windows/docs/beta-version.md`** to begin Beta hardening (multi-pane split Chromium viewports, Chrome Web Store `.crx` unpacking, hardware-accelerated WebGPU, and signed MSI/NSIS installer).
