# Kestrel Browser — Beta Version Plan (`v0.2.0-beta.1`)

Prerequisite: All phases in `alpha-version.md` completed and verified.

## Beta Objectives
1. **Native Child HWND Embedding**: Attach `CefBrowserHost` directly to Win32 child window handles managed alongside Slint layout geometry.
2. **CRX3 Signature & Unpacker**: Direct `.crx` archive extraction and drag-and-drop installation in `ExtensionHostModule`.
3. **Extension Popup Windows**: Dedicated floating Slint/CEF popup surfaces for `chrome.action` popups (`popup.html`).
4. **Download Manager & History Search**: Full Chromium download progress tray and indexed local history search.
5. **Windows Installer Packaging**: Free WiX / NSIS open-source installer alongside portable ZIP in GitHub Releases.
