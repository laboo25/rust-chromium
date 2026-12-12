# Kestrel Browser — Alpha Version Roadmap (`v0.1.0-alpha.18`)

Main Desktop Project: `rust-windows/` (Rust + Slint UI + Chromium Embedded Framework / CEF).
React Simulator: `src/` (Interactive preview & architecture simulator only).

## Alpha Phases

### Phase 1: Core Registry & Module Architecture
- Central `ModuleRegistry` (`rust-windows/src/registry/mod.rs`) with dependency ordering and lifecycle hooks (`on_init`, `on_shutdown`).
- Decoupled `CommandBusModule` for browser actions (`NewTab`, `Navigate`, `ToggleBookmark`, `TriggerExtensionAction`).
- Version single source of truth via `rust-windows/VERSION` (`0.1.0-alpha.18`) injected at compile time via `build.rs`.

### Phase 2: Slint Global Styling, Remix Icons, App Icon & Reusable Window Chrome
- Global design tokens in `rust-windows/ui/styles/theme.slint` (Light & Dark modes, compact `38px` top & nav bars, `15px` capsule radii, surface contrast).
- Centralized open-source **Remix Icon** (`v4.6.0`, Apache-2.0) vector path registry in `rust-windows/ui/styles/remix_icons.slint` with automatic `-line` / `-fill` state switching (`home-4`, `star`, `puzzle`, `download-2`, `layout-column`, `user-3`, `more-2`, window controls, and omnibox indicators).
- Multi-resolution Windows app icon (`rust-windows/assets/kestrel.ico`) embedded via `winresource` in `build.rs`, paired with Slint `Window.icon` (`kestrel.png`) and brand emblem in Top Bar and New Tab Start Page.
- Reusable Slint components in `rust-windows/ui/components/reusable.slint` (`SvgIconButton`, `VectorIcon`, `OmniboxInput` with `Ctrl+L` select-all, `CompactActionButton`, `WindowControlButton`, pill-rounded `BrowserTabItem`, `DrawerHeader`, `PopupCard`, `ExtensionRow`, `MenuRowButton`, `SpeedDialTile`).
- Root `AppWindow` (`rust-windows/ui/app.slint`) and unified New Tab `StartPage` (`rust-windows/ui/views/start_page.slint`) with compact `38px` Tab Island + `38px` Navigation/Omnibox bars (`76px` total), relative floating `PopupCard` dropdowns (`SetWindowRgn` HWND cutouts) including right-click Tab Context Menu, crisp pin+monogram pinned tabs, `[Back, Forward, Refresh, Home]` nav layout with normal Home button, Home-to-Prev history preservation, empty URL bar on New Tab, Aero Snap sync, and live Split Tabs.

### Phase 3: Chromium / CEF Engine Integration
- `BrowserEngineModule` (`rust-windows/src/modules/browser_engine.rs`) wired to CEF 131 (`branch 6778`) exact Win64 C-ABI structs (`cef_bindings.rs`), loading `chrome_elf.dll` + `libcef.dll` cleanly from the executable directory.
- Ref-counted `KestrelClient`, `KestrelLifeSpanHandler` (child-only `DestroyWindow` in `DoClose` returning `1` so closing tabs or the last tab resets cleanly with a fresh UUID to New Tab without sending `WM_CLOSE` to the parent window), `KestrelDisplayHandler`, and `KestrelApp` handlers (`CEF_RUNTIME_STYLE_ALLOY`, `multi_threaded_message_loop = 1`) pre-initialized once at startup with non-blocking `SWP_ASYNCWINDOWPOS`, `ShowWindowAsync`, non-blocking `SetWindowRgn(..., 0)` + `InvalidateRect`, lock-free viewport updates, and O(1) `IsWindow` pruning so Quick Links and URLs open smoothly without `Not Responding` stalls.
- Persistent local profile & nested cache directories under `%LOCALAPPDATA%\KestrelBrowser\UserData`.

### Phase 4: Chromium Extension Host (Manifest V2 & V3)
- `ExtensionHostModule` (`rust-windows/src/modules/extension_host.rs`) scans `extensions/` beside the executable (preserving user enable/disable toggles on reload), parses `manifest.json`, validates MV2/MV3 schemas, and passes `--enable-extensions` and `--load-extension=...` flags to Chromium/CEF.
- Bundled sample MV3 extension (`rust-windows/extensions/sample-adblock-alpha/`) with `declarativeNetRequest` rules and popup UI.

### Phase 5: Automated Windows Build & GitHub Release Pipeline
- Free GitHub Actions workflow (`.github/workflows/release-rust-windows.yml`) targeting `windows-latest`.
- Version-tagged portable build artifact (`kestrel-browser-windows-x64-v0.1.0-alpha.18.zip`) automatically published to GitHub Releases upon successful build.

---

## Transition Gate to Beta (`beta-version.md`)
All 5 Alpha phases above are implemented in `v0.1.0-alpha.18`. Once you verify the Windows release build runs cleanly on live sites, update `rust-windows/VERSION` to `0.2.0-beta.1` and proceed to **`rust-windows/docs/beta-version.md`** to begin Beta hardening (multi-pane split Chromium viewports, Chrome Web Store `.crx` unpacking, hardware-accelerated WebGPU, and signed MSI/NSIS installer).
