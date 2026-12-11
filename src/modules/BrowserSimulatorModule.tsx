import React, { useState } from 'react';
import {
  ArrowLeft,
  ArrowRight,
  Bookmark,
  Code2,
  Globe,
  Moon,
  Pin,
  Plus,
  Puzzle,
  RotateCw,
  ShieldCheck,
  Sun,
  X,
} from 'lucide-react';
import {
  IconActionButton,
  SurfacePanel,
  ToggleSwitch,
} from '../components/ReusablePrimitives';
import type {
  BookmarkEntry,
  BrowserTab,
  ChromiumExtension,
} from '../registry/types';
import { APP_VERSION, MAIN_PROJECT_ROOT } from '../registry/version';

interface BrowserSimulatorModuleProps {
  tabs: BrowserTab[];
  activeTabId: string;
  extensions: ChromiumExtension[];
  bookmarks: BookmarkEntry[];
  darkMode: boolean;
  onToggleDarkMode: () => void;
  onSelectTab: (id: string) => void;
  onNewTab: (url?: string, title?: string) => void;
  onCloseTab: (id: string) => void;
  onTogglePinTab: (id: string) => void;
  onNavigate: (url: string) => void;
  onGoBack: () => void;
  onGoForward: () => void;
  onReload: () => void;
  onToggleBookmark: () => void;
  onToggleExtension: (id: string, enabled: boolean) => void;
  onOpenExtensionsView: () => void;
}

function normalizeUrl(input: string): string {
  const trimmed = input.trim();
  if (!trimmed) return 'kestrel://start';
  if (
    trimmed.startsWith('http://') ||
    trimmed.startsWith('https://') ||
    trimmed.startsWith('kestrel://')
  ) {
    return trimmed;
  }
  if (trimmed.includes('.') && !trimmed.includes(' ')) {
    return `https://${trimmed}`;
  }
  return `https://duckduckgo.com/?q=${encodeURIComponent(trimmed)}`;
}

export function BrowserSimulatorModule({
  tabs,
  activeTabId,
  extensions,
  bookmarks,
  darkMode,
  onToggleDarkMode,
  onSelectTab,
  onNewTab,
  onCloseTab,
  onTogglePinTab,
  onNavigate,
  onGoBack,
  onGoForward,
  onReload,
  onToggleBookmark,
  onToggleExtension,
  onOpenExtensionsView,
}: BrowserSimulatorModuleProps) {
  const activeTab = tabs.find((t) => t.id === activeTabId) ?? tabs[0];
  const [addressDraft, setAddressDraft] = useState(activeTab?.url ?? 'kestrel://start');
  const [openPopupExtId, setOpenPopupExtId] = useState<string | null>(null);
  const [devToolsOpen, setDevToolsOpen] = useState(false);

  // Sync draft when active tab changes
  React.useEffect(() => {
    if (activeTab) {
      setAddressDraft(activeTab.url);
    }
  }, [activeTab?.id, activeTab?.url]);

  const adBlockActive = extensions.some(
    (e) => e.effectType === 'adblock' && e.enabled,
  );
  const darkReaderActive = extensions.some(
    (e) => e.effectType === 'dark-reader' && e.enabled,
  );
  const jsonFormatterActive = extensions.some(
    (e) => e.effectType === 'json-formatter' && e.enabled,
  );

  const isBookmarked = bookmarks.some((b) => b.url === activeTab?.url);
  const activePopupExt = extensions.find((e) => e.id === openPopupExtId);

  const handleAddressSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    onNavigate(normalizeUrl(addressDraft));
  };

  const quickDestinations = [
    {
      title: 'Kestrel Start',
      url: 'kestrel://start',
      subtitle: 'Local launcher & active modules',
    },
    {
      title: 'Kestrel News Feed (AdTest)',
      url: 'https://news.kestrel.dev',
      subtitle: 'Tests MV3 AdBlocker rules',
    },
    {
      title: 'JSON Manifest Endpoint',
      url: 'https://api.kestrel.dev/manifest.json',
      subtitle: 'Tests JSON Tree Inspector',
    },
    {
      title: 'Slint + CEF Architecture',
      url: 'https://docs.slint-cef.dev',
      subtitle: 'Main rust-windows/ blueprint',
    },
  ];

  const renderViewportContent = () => {
    const url = activeTab?.url ?? 'kestrel://start';
    const pageDarkSurface = darkMode || darkReaderActive;

    if (url === 'kestrel://start') {
      return (
        <div
          className={`min-h-[440px] p-8 transition-colors duration-150 ${
            pageDarkSurface ? 'bg-[#0e1524] text-slate-100' : 'bg-white text-slate-900'
          }`}
        >
          <div className="mx-auto max-w-3xl space-y-8">
            <div className="space-y-2">
              <p className="text-xs font-medium text-ink-secondary">
                Simulated Chromium Viewport · {MAIN_PROJECT_ROOT} Target v{APP_VERSION}
              </p>
              <h1 className="text-3xl font-bold tracking-tight">
                Kestrel Desktop Browser
              </h1>
              <p className="text-sm text-ink-secondary leading-relaxed">
                This React workspace simulates the Slint window chrome and Chromium/CEF extension
                runtime built inside <span className="font-mono">{MAIN_PROJECT_ROOT}</span>. Open
                any destination below to verify MV3 extensions, tab state, and bookmarks.
              </p>
            </div>

            <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
              {quickDestinations.map((dest) => (
                <button
                  key={dest.url}
                  type="button"
                  onClick={() => onNavigate(dest.url)}
                  className={`group rounded-xl border p-4 text-left transition-colors duration-150 focus-visible:outline-2 focus-visible:outline-blue-600 ${
                    pageDarkSurface
                      ? 'border-slate-800 bg-slate-900/70 hover:border-blue-500/60'
                      : 'border-slate-200 bg-slate-50 hover:border-blue-500/60 hover:bg-white'
                  }`}
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-sm font-semibold">{dest.title}</span>
                    <Globe className="h-4 w-4 text-ink-muted group-hover:text-blue-600" />
                  </div>
                  <p className="mt-1 text-xs text-ink-secondary">{dest.subtitle}</p>
                  <p className="mt-2 font-mono text-[11px] text-ink-muted truncate">
                    {dest.url}
                  </p>
                </button>
              ))}
            </div>

            {bookmarks.length > 0 && (
              <div className="border-t border-hairline pt-6 space-y-3">
                <h3 className="text-sm font-semibold">Saved Bookmarks</h3>
                <div className="flex flex-wrap gap-2">
                  {bookmarks.map((bm) => (
                    <button
                      key={bm.url}
                      type="button"
                      onClick={() => onNavigate(bm.url)}
                      className="rounded-lg border border-hairline bg-subtle px-3 py-1.5 text-xs font-medium text-ink hover:border-blue-600 transition-colors"
                    >
                      {bm.title}
                    </button>
                  ))}
                </div>
              </div>
            )}
          </div>
        </div>
      );
    }

    if (url.includes('news.kestrel.dev')) {
      return (
        <div
          className={`min-h-[440px] p-8 transition-colors duration-150 ${
            pageDarkSurface ? 'bg-[#0e1524] text-slate-100' : 'bg-white text-slate-900'
          }`}
        >
          <div className="mx-auto max-w-3xl space-y-6">
            <div className="flex flex-wrap items-center justify-between gap-4 border-b border-hairline pb-4">
              <div>
                <p className="text-xs text-ink-secondary">Kestrel Daily · Tech Briefing</p>
                <h2 className="text-2xl font-bold">
                  Rust & Slint Native Desktop Rendering Benchmarks
                </h2>
              </div>
              <div className="text-xs font-medium tabular-nums text-ink-secondary">
                {adBlockActive
                  ? 'Kestrel Shield: 2 ad frames blocked'
                  : '2 ad requests loaded (Shield Off)'}
              </div>
            </div>

            {!adBlockActive ? (
              <div className="rounded-lg border border-amber-500/40 bg-amber-500/10 p-4 flex items-center justify-between gap-4">
                <div>
                  <p className="text-xs font-semibold text-amber-600 dark:text-amber-400">
                    Simulated Third-Party Ad Banner (doubleclick.net)
                  </p>
                  <p className="text-xs text-ink-secondary mt-0.5">
                    Enable Kestrel Shield AdBlocker in the extension toolbar to filter this node.
                  </p>
                </div>
                <button
                  type="button"
                  onClick={() => onToggleExtension('sample-adblock-alpha', true)}
                  className="rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-semibold text-white whitespace-nowrap shrink-0"
                >
                  Enable Shield
                </button>
              </div>
            ) : (
              <div className="rounded-lg border border-emerald-600/30 bg-emerald-600/10 px-4 py-3 text-xs text-emerald-700 dark:text-emerald-300 flex items-center gap-2">
                <ShieldCheck className="h-4 w-4 shrink-0" />
                <span>
                  MV3 declarativeNetRequest rule matched <span className="font-mono">doubleclick.net</span> and <span className="font-mono">googlesyndication.com</span> — ad slots collapsed cleanly.
                </span>
              </div>
            )}

            <article className="space-y-4 text-sm leading-relaxed text-ink-secondary">
              <p>
                Combining Slint declarative vector rendering for the window chrome with Chromium
                Embedded Framework (CEF) for web content isolates browser tabs cleanly while
                preserving full Manifest V3 extension compatibility.
              </p>
              <p>
                In <span className="font-mono">rust-windows/src/modules/extension_host.rs</span>,
                the ExtensionHostModule parses each unpacked extension directory and passes
                <span className="font-mono"> --load-extension</span> directly to Chromium.
              </p>
            </article>
          </div>
        </div>
      );
    }

    if (url.includes('manifest.json')) {
      const sampleJson = {
        manifest_version: 3,
        name: 'Kestrel Shield AdBlocker',
        version: '0.1.0',
        app_target: `v${APP_VERSION}`,
        permissions: ['declarativeNetRequest', 'storage', 'activeTab'],
        cef_flags: ['--enable-extensions', '--load-extension=extensions/sample-adblock-alpha'],
      };
      return (
        <div
          className={`min-h-[440px] p-8 transition-colors duration-150 ${
            pageDarkSurface ? 'bg-[#0e1524] text-slate-100' : 'bg-white text-slate-900'
          }`}
        >
          <div className="mx-auto max-w-3xl space-y-4">
            <div className="flex items-center justify-between gap-4">
              <h2 className="text-lg font-semibold">
                {jsonFormatterActive
                  ? 'Formatted JSON Response (JSON Tree Inspector Active)'
                  : 'Raw application/json Response'}
              </h2>
              <span className="text-xs text-ink-secondary">200 OK · 312 B</span>
            </div>
            <pre
              className={`overflow-x-auto rounded-xl border border-hairline p-4 font-mono text-xs leading-relaxed ${
                pageDarkSurface ? 'bg-slate-950 text-blue-300' : 'bg-slate-50 text-slate-800'
              }`}
            >
              {jsonFormatterActive
                ? JSON.stringify(sampleJson, null, 2)
                : JSON.stringify(sampleJson)}
            </pre>
          </div>
        </div>
      );
    }

    return (
      <div
        className={`min-h-[440px] p-8 transition-colors duration-150 ${
          pageDarkSurface ? 'bg-[#0e1524] text-slate-100' : 'bg-white text-slate-900'
        }`}
      >
        <div className="mx-auto max-w-3xl space-y-5">
          <p className="text-xs font-mono text-ink-muted">{url}</p>
          <h2 className="text-2xl font-bold">Chromium/CEF Navigation Target</h2>
          <p className="text-sm text-ink-secondary leading-relaxed">
            Simulated render surface for <span className="font-mono">{url}</span>. In the native
            Windows build inside <span className="font-mono">{MAIN_PROJECT_ROOT}</span>, this area
            hosts a child Win32 HWND bound to <span className="font-mono">CefBrowserHost</span>,
            with active extensions injecting content scripts and network rules.
          </p>
          <button
            type="button"
            onClick={() => onNavigate('kestrel://start')}
            className="rounded-lg border border-hairline px-4 py-2 text-xs font-semibold hover:bg-subtle transition-colors"
          >
            Return to Kestrel Start
          </button>
        </div>
      </div>
    );
  };

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-4">
        <div>
          <h1 className="text-2xl font-bold tracking-tight text-ink">
            Interactive Desktop Browser Simulator
          </h1>
          <p className="text-sm text-ink-secondary">
            Simulator only — main Rust + Slint + Chromium project lives in{' '}
            <span className="font-mono text-ink">{MAIN_PROJECT_ROOT}</span> (v{APP_VERSION})
          </p>
        </div>

        <div className="flex items-center gap-2">
          <button
            type="button"
            onClick={onToggleDarkMode}
            className="inline-flex items-center gap-2 rounded-lg border border-hairline bg-surface px-3 py-2 text-xs font-semibold text-ink hover:bg-subtle transition-colors whitespace-nowrap shrink-0"
          >
            {darkMode ? <Sun className="h-3.5 w-3.5" /> : <Moon className="h-3.5 w-3.5" />}
            <span>{darkMode ? 'Light Theme' : 'Dark Theme'}</span>
          </button>
          <button
            type="button"
            onClick={() => setDevToolsOpen((prev) => !prev)}
            className={`inline-flex items-center gap-2 rounded-lg border px-3 py-2 text-xs font-semibold transition-colors whitespace-nowrap shrink-0 ${
              devToolsOpen
                ? 'border-blue-600 bg-blue-600 text-white'
                : 'border-hairline bg-surface text-ink hover:bg-subtle'
            }`}
          >
            <Code2 className="h-3.5 w-3.5" />
            <span>{devToolsOpen ? 'Hide Inspector' : 'CEF Inspector'}</span>
          </button>
        </div>
      </div>

      {/* Simulated Slint + Chromium Desktop Window */}
      <SurfacePanel className="overflow-hidden">
        {/* Simulated Window Tab Strip (mirrors rust-windows/ui/app.slint) */}
        <div className="flex items-center justify-between gap-2 border-b border-hairline bg-chrome px-3 pt-2 pb-1.5">
          <div className="flex min-w-0 flex-1 items-center gap-1 overflow-x-auto">
            {tabs.map((tab) => {
              const active = tab.id === activeTab?.id;
              return (
                <div
                  key={tab.id}
                  className={`group flex h-8 items-center gap-2 rounded-lg px-2.5 text-xs transition-colors shrink-0 ${
                    tab.pinned ? 'w-11 justify-center' : 'max-w-[200px] min-w-[132px]'
                  } ${
                    active
                      ? 'border border-hairline bg-surface text-ink font-semibold'
                      : 'text-ink-secondary hover:bg-surface/60 hover:text-ink'
                  }`}
                >
                  <button
                    type="button"
                    onClick={() => onSelectTab(tab.id)}
                    className="flex min-w-0 flex-1 items-center gap-1.5 text-left"
                  >
                    <Globe className="h-3.5 w-3.5 shrink-0 text-blue-600 dark:text-blue-400" />
                    {!tab.pinned && <span className="truncate">{tab.title}</span>}
                  </button>

                  {!tab.pinned && (
                    <div className="flex items-center gap-0.5 shrink-0">
                      <button
                        type="button"
                        title="Pin tab"
                        aria-label={`Pin ${tab.title}`}
                        onClick={() => onTogglePinTab(tab.id)}
                        className="rounded p-0.5 text-ink-muted opacity-0 group-hover:opacity-100 hover:text-ink transition-opacity"
                      >
                        <Pin className="h-3 w-3" />
                      </button>
                      {tabs.length > 1 && (
                        <button
                          type="button"
                          title="Close tab"
                          aria-label={`Close ${tab.title}`}
                          onClick={() => onCloseTab(tab.id)}
                          className="rounded p-0.5 text-ink-muted hover:bg-subtle hover:text-ink"
                        >
                          <X className="h-3 w-3" />
                        </button>
                      )}
                    </div>
                  )}
                </div>
              );
            })}

            <IconActionButton
              label="New Tab"
              onClick={() => onNewTab('kestrel://start', 'New Tab')}
            >
              <Plus className="h-4 w-4" />
            </IconActionButton>
          </div>

          <span className="hidden sm:inline text-[11px] font-mono text-ink-muted tabular-nums shrink-0 pr-1">
            Slint Window · v{APP_VERSION}
          </span>
        </div>

        {/* Navigation & Omnibox Toolbar */}
        <div className="relative flex flex-wrap items-center gap-2 border-b border-hairline bg-surface px-3 py-2">
          <div className="flex items-center gap-1">
            <IconActionButton
              label="Go Back"
              disabled={!activeTab || activeTab.historyIndex <= 0}
              onClick={onGoBack}
            >
              <ArrowLeft className="h-4 w-4" />
            </IconActionButton>
            <IconActionButton
              label="Go Forward"
              disabled={
                !activeTab || activeTab.historyIndex >= activeTab.history.length - 1
              }
              onClick={onGoForward}
            >
              <ArrowRight className="h-4 w-4" />
            </IconActionButton>
            <IconActionButton label="Reload" onClick={onReload}>
              <RotateCw className="h-4 w-4" />
            </IconActionButton>
          </div>

          <form onSubmit={handleAddressSubmit} className="min-w-[200px] flex-1">
            <div className="flex h-8 items-center gap-2 rounded-lg border border-hairline bg-canvas px-3 focus-within:border-blue-600">
              <input
                type="text"
                aria-label="Omnibox URL input"
                value={addressDraft}
                onChange={(e) => setAddressDraft(e.target.value)}
                className="w-full bg-transparent font-mono text-xs text-ink outline-none"
                placeholder="Search or enter URL (e.g. https://news.kestrel.dev)"
              />
              <IconActionButton
                label={isBookmarked ? 'Remove Bookmark' : 'Add Bookmark'}
                active={isBookmarked}
                onClick={onToggleBookmark}
              >
                <Bookmark
                  className="h-3.5 w-3.5"
                  fill={isBookmarked ? 'currentColor' : 'none'}
                />
              </IconActionButton>
            </div>
          </form>

          {/* Chromium Extension Action Bar */}
          <div className="flex items-center gap-1 border-l border-hairline pl-2">
            {extensions
              .filter((e) => e.enabled)
              .map((ext) => (
                <IconActionButton
                  key={ext.id}
                  label={ext.manifest.actionTitle ?? ext.manifest.name}
                  active={openPopupExtId === ext.id}
                  onClick={() =>
                    setOpenPopupExtId((curr) => (curr === ext.id ? null : ext.id))
                  }
                >
                  {ext.effectType === 'adblock' ? (
                    <ShieldCheck className="h-4 w-4" />
                  ) : (
                    <Puzzle className="h-4 w-4" />
                  )}
                </IconActionButton>
              ))}
            <button
              type="button"
              onClick={onOpenExtensionsView}
              className="rounded-md px-2.5 py-1.5 text-xs font-medium text-ink-secondary hover:bg-subtle hover:text-ink transition-colors whitespace-nowrap shrink-0"
            >
              Manage ({extensions.filter((e) => e.enabled).length})
            </button>
          </div>

          {/* Extension Popup Surface */}
          {activePopupExt && (
            <div className="absolute right-3 top-12 z-20 w-72 rounded-xl border border-hairline bg-surface p-4 shadow-lg">
              <div className="flex items-start justify-between gap-2">
                <div>
                  <h3 className="text-sm font-semibold text-ink">
                    {activePopupExt.manifest.name}
                  </h3>
                  <p className="text-[11px] font-mono text-ink-muted">
                    v{activePopupExt.manifest.version} · MV
                    {activePopupExt.manifest.manifest_version}
                  </p>
                </div>
                <ToggleSwitch
                  checked={activePopupExt.enabled}
                  label={`Toggle ${activePopupExt.manifest.name}`}
                  onChange={(next) => onToggleExtension(activePopupExt.id, next)}
                />
              </div>
              <p className="mt-2 text-xs text-ink-secondary">
                {activePopupExt.manifest.description}
              </p>
              {activePopupExt.effectType === 'adblock' && (
                <p className="mt-3 rounded-lg bg-subtle px-3 py-2 text-xs font-mono tabular-nums text-ink">
                  Blocked requests: {activePopupExt.blockedRequests}
                </p>
              )}
              <div className="mt-3 flex justify-end">
                <button
                  type="button"
                  onClick={() => setOpenPopupExtId(null)}
                  className="text-xs font-medium text-blue-600 hover:underline"
                >
                  Close Popup
                </button>
              </div>
            </div>
          )}
        </div>

        {/* Simulated Web Content + Optional CEF Inspector Split */}
        <div className="grid grid-cols-1 lg:grid-cols-12">
          <div className={devToolsOpen ? 'lg:col-span-8' : 'lg:col-span-12'}>
            {renderViewportContent()}
          </div>

          {devToolsOpen && (
            <aside className="border-t lg:border-t-0 lg:border-l border-hairline bg-chrome p-4 lg:col-span-4 space-y-4">
              <div className="flex items-center justify-between">
                <h3 className="text-xs font-semibold text-ink">
                  CEF Runtime & Extension Flags
                </h3>
                <span className="text-[11px] font-mono text-ink-muted">
                  Port 9222
                </span>
              </div>

              <div className="space-y-1.5">
                <p className="text-[11px] font-medium text-ink-secondary">
                  Generated Chromium Flags
                </p>
                <pre className="overflow-x-auto rounded-lg border border-hairline bg-surface p-2.5 font-mono text-[11px] text-ink">
                  {`--enable-extensions\n--load-extension=${extensions
                    .filter((e) => e.enabled)
                    .map((e) => e.sourcePath)
                    .join(',') || '(none)'}`}
                </pre>
              </div>

              <div className="space-y-1.5">
                <p className="text-[11px] font-medium text-ink-secondary">
                  Active Tab State
                </p>
                <dl className="space-y-1 text-xs">
                  <div className="flex justify-between gap-2">
                    <dt className="text-ink-muted">Tab ID</dt>
                    <dd className="font-mono text-ink truncate">{activeTab?.id}</dd>
                  </div>
                  <div className="flex justify-between gap-2">
                    <dt className="text-ink-muted">History Depth</dt>
                    <dd className="font-mono tabular-nums text-ink">
                      {(activeTab?.historyIndex ?? 0) + 1} /{' '}
                      {activeTab?.history.length ?? 1}
                    </dd>
                  </div>
                  <div className="flex justify-between gap-2">
                    <dt className="text-ink-muted">Extensions Active</dt>
                    <dd className="font-mono tabular-nums text-ink">
                      {extensions.filter((e) => e.enabled).length}
                    </dd>
                  </div>
                </dl>
              </div>
            </aside>
          )}
        </div>
      </SurfacePanel>
    </div>
  );
}
