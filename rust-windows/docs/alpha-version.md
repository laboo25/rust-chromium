# Kestrel Browser — Alpha Version Roadmap (`v0.1.0-alpha.38`)

Main Desktop Project: `rust-windows/` (Rust + Slint UI + Chromium Embedded Framework / CEF).
React Simulator: `src/` (Interactive preview & architecture simulator only).

## Alpha Phases

### Phase 1: Core Registry & Module Architecture
- Central `ModuleRegistry` (`rust-windows/src/registry/mod.rs`) with dependency ordering, lifecycle hooks (`on_init`, `on_shutdown`), and central brand/internal URL scheme constants (`APP_NAME`, `APP_DISPLAY_NAME`, `INTERNAL_SCHEME`, `internal_url`).
- Decoupled `CommandBusModule` for browser actions (`NewTab`, `Navigate`, `ToggleBookmark`, `TriggerExtensionAction`).
- Persistent local stores: `BookmarkStoreModule`, `HistoryStoreModule` (`history.json` with range/filtered removal), `SettingsStoreModule` (`settings.json`), `DownloadStoreModule` (`downloads.json`, excluding incognito downloads), and `session.json` open/closed tab session snapshots under `%LOCALAPPDATA%\KestrelBrowser\`.
- Version single source of truth via `rust-windows/VERSION` (`0.1.0-alpha.38`) injected at compile time via `build.rs`.

### Phase 2: Slint Global Styling, Tab Islands, Context Menus, System Pages & Window Chrome
- Global design tokens in `rust-windows/ui/styles/theme.slint` (Light & Dark modes persisted via `SettingsStoreModule`, compact `38px` top & nav bars, `15px` capsule radii, and 7 Tab Island accent/tint color themes).
- Centralized open-source **Remix Icon** (`v4.6.0`, Apache-2.0) vector path registry in `rust-windows/ui/styles/remix_icons.slint`.
- Multi-resolution Windows app icon (`rust-windows/assets/kestrel.ico`) embedded via `winresource` in `build.rs`, paired with Slint `Window.icon` (`kestrel.png`) and brand emblem.
- **Frameless Native Window Resizing & Snap Presets (`alpha.35`)**:
  - `resize-border-width: 5px` across all 4 edges and 4 corners (`680×460` minimum size), bottom-right corner resize grip (`nwse-resize`), `5px` non-maximized CEF HWND perimeter inset so Chromium pages never block edge/corner mouse hit-testing, instant live `WindowEvent::Resized` CEF viewport sync, and 3-dot **Window** size presets (`Compact`, `Default`, `Left`, `Right`, `Maximize`).
- Reusable Slint components in `rust-windows/ui/components/reusable.slint` (`SvgIconButton`, `VectorIcon`, `OmniboxInput` with `Ctrl+L` / `Alt+D`, first-click select-all & right-click menu trigger, `ToggleSwitch`, `CompactActionButton`, `WindowControlButton`, pill-rounded `BrowserTabItem` with Tab Island header chips, colored underlines, collapse/expand, pointer drag-and-drop tab moving, site favicons & loading dot, `DrawerHeader`, `PopupCard`, `ExtensionRow`, `MenuRowButton`, `SpeedDialTile`).
- **Tab Islands, Tab Moving, Tab Manager & Tab Restore**:
  - **Tab Islands (Group Tabs)**: Create a new Tab Island from any tab, add/remove tabs from existing islands, click header chip to collapse/expand, right-click chip to rename, pick from 7 island colors, open new tab inside island, move entire island left/right, ungroup, or close island; plus one-click **Auto-Group Domains**.
  - **Tab Moving**: Pointer drag-and-drop reordering directly on tabs (`BrowserTabItem`), plus `< Move Left` / `Move Right >` controls in Tab Context Menu and Tab Manager.
  - **Tab Manager Drawer (`Ctrl+Shift+A` / Tab Bar button)**: Live search across open tabs & islands, Tab Islands chip strip, Open Tabs list with quick switch/move/group/close controls, and Recently Closed list.
  - **Tab Restore & Session Persistence**: Multi-tab closed history (up to 25 tabs preserving island metadata) with `Ctrl+Shift+T`, single-entry click restore, **Restore All** & **Clear**, and automatic `session.json` startup restore ("Continue where you left off" toggle in `kestrel://settings`).
- Complete Context Menus in `rust-windows/ui/app.slint`:
  - **Tab Context Menu**: New Tab to Right, Add to New/Existing Island, Edit/New Tab in/Remove from Island, Move Tab Left/Right, Reload Tab, Duplicate Tab, Pin/Unpin Tab, Bookmark/Remove Tab, Copy Tab URL, Open in Split View, Reopen Closed Tab (`Ctrl+Shift+T`), Close Tabs to the Right, Close Other Tabs, Close Tab (`Ctrl+W`).
  - **URL Bar Context Menu**: Cut, Copy, Paste, Paste and Go / Paste and Search, Select All, Clear Address Bar, Bookmark This Page.
  - **Browser Page Context Menu**: Contextual Open Link in New Tab / Split View, **Save Link As...**, Copy Link Address, Open Image/Media in New Tab, **Save Image As...**, Copy Media URL, Copy Selected Text, Search Web for Selection, Undo/Cut/Copy/Paste (editable fields), Back, Forward, Reload/Stop, Copy Page URL, Bookmark Page, Select All, View Page Source, Print Page, Extension Store & Settings shortcuts.
- Built-in Browser Pages (`kestrel://` + `edge://` / `chrome://` URL aliases):
  - `kestrel://start` — Clean, distraction-free New Tab Home Page featuring only the brand header, modern capsule search input with inline engine switcher, and link shortcuts grid (`alpha.34`).
  - `kestrel://customize` (`edge://customize`) + **Separate Toolbar Customize Button & Popup (`alpha.34`)** — Dedicated Customize Home Page view and toolbar Palette popover containing Light/Dark theme switch, search engine selector, built-in background presets (`default`, `aurora`, `sunset`, `forest`, `midnight`, `paper`), native Windows Explorer wallpaper image picker (`GetOpenFileNameW`), and Link Shortcuts manager (add/remove/restore up to 12 shortcuts).
  - `kestrel://extensions` (`edge://extensions`) — Edge/Chrome-style Extensions Manager with Developer mode, native Windows Explorer `Load unpacked` picker, `.crx`/`.zip` archive installer, **Open Popup**, **Options**, **Pin to toolbar**, Reload/Open folder, search filter, Details panel (InPrivate, file URLs, site access), toggle & Remove.
  - `kestrel://store` — Chromium & Kestrel Extension Store with live **Chrome Web Store** & **Edge Add-ons** URL/ID `.crx` downloader, local `.crx`/`.zip` package importer, one-click **Add to Kestrel** button when browsing Chrome Web Store tabs, featured Web Store & offline MV3 catalog, category filters, and search.
  - `kestrel://downloads` (`Ctrl+J`) & Toolbar Downloads Popover (`alpha.33`) — Live download progress bar (`DownloadProgressBar`), transfer speed & ETA, Pause/Resume/Cancel, Retry failed/canceled downloads, Open File (`ShellExecuteW`), Show in Folder (`explorer /select`), Copy URL, Download from URL input (via CEF or `ureq` streaming HTTP fallback on `kestrel://` pages), search & status filters (`All`, `Active`, `Completed`, `Interrupted`), active toolbar download badge, and Downloads location picker + "Ask where to save each file" settings in both `kestrel://downloads` and `kestrel://settings`.
  - `kestrel://settings` ("Continue where you left off" session restore toggle & Downloads folder/prompt settings included), **`kestrel://history` (`Ctrl+H`) Hybrid HTML/CSS WebUI + History Popover (`alpha.38`)** (served via `WebUiServerModule` on `127.0.0.1` inside CEF with Slint native fallback, URL bar & Home search bar history suggestions, clean `"Search or enter web address"` placeholder, filter pills `All`/`Today`/`Last 24h`/`Last 7 Days`/`Most Visited`, Same-Site filter, `Clear Filtered`, Quick Clear Range, and granular Clear Browsing Data modal), and `kestrel://bookmarks` (`Ctrl+Shift+O`).
- Chrome-like Extension Toolbar & Popup Experience:
  - Pinned extension icons (`pinned_extensions` in `settings.json`) sit directly beside the puzzle button, auto-pinning newly installed extensions and showing a Chrome-style **Added to Kestrel** confirmation card.
  - Clicking a pinned extension or row in the Extensions popup opens the extension's real `popup.html` inside a dedicated Chromium popup viewport (`__ext_popup__`) or renders a quick control/options card.

  - **Full 3-Dot Browser Menu & Docked Find Bar (`alpha.28`)**:
    - Scrollable 3-dot menu with **New Tab (`Ctrl+T`)**, **New Incognito Tab (`Ctrl+Shift+P`)** (genuine off-the-record in-memory `CefRequestContext`, zero history logging, excluded from `session.json` and `closed_tabs`, violet Incognito badges in tab/omnibox/Start Page), **New Window (`Ctrl+N`)**, **New Incognito Window (`Ctrl+Shift+N`)** via isolated multi-process CEF cache directories (`--new-window` / `--incognito`), **Reopen Closed Tab (`Ctrl+Shift+T`)**, **Tab Manager (`Ctrl+Shift+A`)**, **Duplicate Tab**, and **Split Screen View**.
    - Inline **Zoom Strip** (`-` / `100%` / `+` with `Ctrl++`, `Ctrl+-`, `Ctrl+0`, plus clickable omnibox zoom reset chip), **Window Resize Strip** (`Compact`, `Default`, `Left`, `Right`, `Maximize`), and **Fullscreen Toggle (`F11`)**.
    - Docked **Find in Page Bar (`Ctrl+F`)** with live match counter (`"2 / 9"` / `"No matches"`), Case-Sensitive (`Aa`) toggle, Next/Previous navigation, and dynamic Chromium viewport sizing wired via `CefFindHandler`.
    - **Print Page (`Ctrl+P`)**, **Mute / Unmute Tab Audio** (with tab & omnibox muted speaker badges), **Bookmarks**, **History**, **Downloads**, **Extensions Manager**, **Kestrel Extension Store**, **Customize Home Page**, **View Page Source (`Ctrl+U`)**, **Developer Tools (`F12` / `Ctrl+Shift+I`)**, **Clear Browsing Data**, **Settings (`Ctrl+,`)**, **Light/Dark Theme Switch**, **Close Tab (`Ctrl+W`)**, and **Exit Kestrel (`Alt+F4`)**.

### Phase 3: Chromium / CEF Engine Integration
- `BrowserEngineModule` (`rust-windows/src/modules/browser_engine.rs`) wired to CEF 131 (`branch 6778`) exact Win64 C-ABI structs (`cef_bindings.rs`), including `KestrelDownloadHandler` (`can_download`, `on_before_download`, `on_download_updated` with `CefDownloadItem` & `CefDownloadItemCallback` pause/resume/cancel and `CefBrowserHost::start_download`), `KestrelContextMenuHandler`, `KestrelFindHandler` (`on_find_result`), `CefRequestContext` off-the-record Incognito contexts (`cef_request_context_create_context`), `CefBrowserHost` zoom/print/find/mute/devtools calls, and `CefFrame` editing/source/print commands.
- Ref-counted `KestrelClient`, `KestrelLifeSpanHandler`, `KestrelLoadHandler` (`on_load_end` live CSS/JS injection & `window.chrome` extension API polyfill), `KestrelDisplayHandler`, and pre-initialized multi-threaded Chromium loop.

### Phase 4: Chromium Extension Host (Manifest V2 & V3)
- `ExtensionHostModule` (`rust-windows/src/modules/extension_host.rs`) scans `extensions/` beside the executable, supports native Windows `SHBrowseForFolderW` unpacked loading, downloads & safely unpacks live **CRX2/CRX3** and **ZIP** packages from Chrome Web Store, Microsoft Edge Add-ons, or local disk (`GetOpenFileNameW`), resolves `_locales/*/messages.json` (`__MSG_*__`), validates MV2/MV3 manifests (including icons, `popup.html`, `options_page`/`options_ui`, and `content_scripts`), preserves disabled/pinned state in `settings.json`, applies/removes extension CSS/JS live across open tabs without restart, and passes `--enable-extensions` & `--load-extension=...` flags to Chromium/CEF.

### Phase 5: Automated Windows Build & GitHub Release Pipeline
- Free GitHub Actions workflow (`.github/workflows/release-rust-windows.yml`) targeting `windows-latest`.
- Version-tagged portable build artifact (`kestrel-browser-windows-x64-v0.1.0-alpha.38.zip`) automatically published to GitHub Releases upon successful build.

---

## Transition Gate to Beta (`beta-version.md`)
All 5 Alpha phases above are implemented in `v0.1.0-alpha.38`. Once you verify the Windows release build runs cleanly on live sites, update `rust-windows/VERSION` to `0.2.0-beta.1` and proceed to **`rust-windows/docs/beta-version.md`** to begin Beta hardening (multi-pane split Chromium viewports, automatic extension updates & hot-reload, hardware-accelerated WebGPU, and signed MSI/NSIS installer).
