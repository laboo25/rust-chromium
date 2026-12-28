# Kestrel Browser — Release Plan (`v0.2.2`)

Versioning follows `major.minor.patch` (`major-update.new-feature.fix-bug`):
- `v0.2.x` — bug fixes
- `v0.3.0` — new features
- `v1.0.0` — major updates

## Completed Milestones
1. **Native Child HWND Embedding**: `CefBrowserHost` attached directly to Win32 child window handles managed alongside Slint layout geometry.
2. **CRX3/CRX2 Signature & Unpacker**: Direct `.crx` archive extraction and Chrome/Edge Web Store installation in `ExtensionHostModule`.
3. **Extension Popup Windows & Runtime**: Dedicated floating Slint/CEF popup surfaces, background worker host, shared `chrome.storage`, persisted `chrome.permissions`, and `chrome.contextMenus`.
4. **Download Manager & History Search**: Multi-chunk downloads (`download_engine.rs`) and indexed local history search.
5. **Windows Installer Packaging (NSIS)**: Free open-source NSIS Setup EXE (`kestrel-browser-setup-windows-x64-v0.2.2.exe`) alongside portable ZIP (`kestrel-browser-windows-x64-v0.2.2.zip`) and SHA-256 checksums in GitHub Releases.
6. **Split-Screen Responsive Reflow & Chrome Extension Compatibility (`v0.2.2`)**: Triggers `CefBrowserHost::was_resized()` + deferred post-layout sync on split-screen toggles and resizes; clamps/clips both panes cleanly; honors `allow_incognito`, `allow_file_urls`, `On specific sites`, and `match_about_blank`; expands `__ext_bg__` sandbox permissions; upgrades content-script polyfill (`chrome-extension://` fetch/XHR rewrite, full manifest, real `permissions`, incognito state, `tabs`/`windows`/`i18n`/`scripting`); broadcasts live `tabs`/`webNavigation` events; and connects `bookmarks`, `history`, `downloads`, and `management` APIs to real Kestrel stores.
