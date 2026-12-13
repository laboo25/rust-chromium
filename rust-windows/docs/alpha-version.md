# Kestrel Browser — Alpha Version Roadmap (`v0.1.0-alpha.25`)

Main Desktop Project: `rust-windows/` (Rust + Slint UI + Chromium Embedded Framework / CEF).
React Simulator: `src/` (Interactive preview & architecture simulator only).

## Alpha Phases

### Phase 1: Core Registry & Module Architecture
- Central `ModuleRegistry` (`rust-windows/src/registry/mod.rs`) with dependency ordering and lifecycle hooks (`on_init`, `on_shutdown`).
- Decoupled `CommandBusModule` for browser actions (`NewTab`, `Navigate`, `ToggleBookmark`, `TriggerExtensionAction`).
- Persistent local stores: `BookmarkStoreModule`, `HistoryStoreModule` (`history.json`), and `SettingsStoreModule` (`settings.json`) under `%LOCALAPPDATA%\KestrelBrowser\`.
- Version single source of truth via `rust-windows/VERSION` (`0.1.0-alpha.25`) injected at compile time via `build.rs`.

### Phase 2: Slint Global Styling, Context Menus, System Pages & Window Chrome
- Global design tokens in `rust-windows/ui/styles/theme.slint` (Light & Dark modes persisted via `SettingsStoreModule`, compact `38px` top & nav bars, `15px` capsule radii).
- Centralized open-source **Remix Icon** (`v4.6.0`, Apache-2.0) vector path registry in `rust-windows/ui/styles/remix_icons.slint`.
- Multi-resolution Windows app icon (`rust-windows/assets/kestrel.ico`) embedded via `winresource` in `build.rs`, paired with Slint `Window.icon` (`kestrel.png`) and brand emblem.
- Reusable Slint components in `rust-windows/ui/components/reusable.slint` (`SvgIconButton`, `VectorIcon`, `OmniboxInput` with `Ctrl+L` / `Alt+D`, first-click select-all & right-click menu trigger, `ToggleSwitch`, `CompactActionButton`, `WindowControlButton`, pill-rounded `BrowserTabItem` with site favicons + grey `global-line` fallback icon & loading dot, `DrawerHeader`, `PopupCard`, `ExtensionRow`, `MenuRowButton`, `SpeedDialTile`).
- Complete Context Menus in `rust-windows/ui/app.slint`:
  - **Tab Context Menu**: New Tab to Right, Reload Tab, Duplicate Tab, Pin/Unpin Tab, Bookmark/Remove Tab, Copy Tab URL, Open in Split View, Reopen Closed Tab (`Ctrl+Shift+T`), Close Tabs to the Right, Close Other Tabs, Close Tab (`Ctrl+W`).
  - **URL Bar Context Menu**: Cut, Copy, Paste, Paste and Go / Paste and Search, Select All, Clear Address Bar, Bookmark This Page.
  - **Browser Page Context Menu**: Contextual Open Link in New Tab / Split View, Copy Link Address, Open Image/Media in New Tab, Copy Media URL, Copy Selected Text, Search Web for Selection, Undo/Cut/Copy/Paste (editable fields), Back, Forward, Reload/Stop, Copy Page URL, Bookmark Page, Select All, View Page Source, Print Page, Extension Store & Settings shortcuts.
- Built-in Browser Pages (`kestrel://` + `edge://` / `chrome://` URL aliases):
  -   `kestrel://start` — Redesigned customizable New Tab with built-in background themes (`default`, `aurora`, `sunset`, `forest`, `midnight`, `paper`), native Windows Explorer wallpaper image picker (`GetOpenFileNameW`), custom Link Shortcuts editor (add/remove/restore up to 12 shortcuts), Quick Search, Saved Bookmarks & Theme switch.
  - `kestrel://extensions` (`edge://extensions`) — Edge-style Extensions Manager with Developer mode, native Windows Explorer `Load unpacked` picker, `.crx`/`.zip` archive installer, Reload/Open folder, search filter, Details panel (InPrivate, file URLs, site access), toggle & Remove.
  - `kestrel://store` — Chromium & Kestrel Extension Store with live **Chrome Web Store** & **Edge Add-ons** URL/ID `.crx` downloader, local `.crx`/`.zip` package importer, one-click **Add to Kestrel** button when browsing Chrome Web Store tabs, featured Web Store & offline MV3 catalog, category filters, and search.
  - `kestrel://settings`, `kestrel://history` (`Ctrl+H`), `kestrel://bookmarks` (`Ctrl+Shift+O`), `kestrel://downloads` (`Ctrl+J`).

### Phase 3: Chromium / CEF Engine Integration
- `BrowserEngineModule` (`rust-windows/src/modules/browser_engine.rs`) wired to CEF 131 (`branch 6778`) exact Win64 C-ABI structs (`cef_bindings.rs`), including `KestrelContextMenuHandler` (`CefContextMenuHandler` / `CefContextMenuParams` / `CefMenuModel` / `CefRunContextMenuCallback`) intercepting Chromium right-clicks cleanly into the Slint popup layer with `SetWindowRgn` cutouts, plus `CefFrame` editing/source/print commands (`undo`, `redo`, `cut`, `copy`, `paste`, `select_all`, `view_source`, `window.print()`).
- Ref-counted `KestrelClient`, `KestrelLifeSpanHandler` (child-only `DestroyWindow` in `DoClose` returning `1` so closing tabs or the last tab resets cleanly with a fresh UUID to New Tab without closing the window), `KestrelLoadHandler`, `KestrelDisplayHandler`, and pre-initialized multi-threaded Chromium loop.

### Phase 4: Chromium Extension Host (Manifest V2 & V3)
- `ExtensionHostModule` (`rust-windows/src/modules/extension_host.rs`) scans `extensions/` beside the executable, supports native Windows `SHBrowseForFolderW` unpacked loading, downloads & safely unpacks live **CRX2/CRX3** and **ZIP** packages from Chrome Web Store, Microsoft Edge Add-ons, or local disk (`GetOpenFileNameW`), validates MV2/MV3 manifests, preserves disabled state in `settings.json`, and passes `--enable-extensions` & `--load-extension=...` flags to Chromium/CEF.

### Phase 5: Automated Windows Build & GitHub Release Pipeline
- Free GitHub Actions workflow (`.github/workflows/release-rust-windows.yml`) targeting `windows-latest`.
- Version-tagged portable build artifact (`kestrel-browser-windows-x64-v0.1.0-alpha.25.zip`) automatically published to GitHub Releases upon successful build.

---

## Transition Gate to Beta (`beta-version.md`)
All 5 Alpha phases above are implemented in `v0.1.0-alpha.25`. Once you verify the Windows release build runs cleanly on live sites, update `rust-windows/VERSION` to `0.2.0-beta.1` and proceed to **`rust-windows/docs/beta-version.md`** to begin Beta hardening (multi-pane split Chromium viewports, automatic extension updates & hot-reload, hardware-accelerated WebGPU, and signed MSI/NSIS installer).
