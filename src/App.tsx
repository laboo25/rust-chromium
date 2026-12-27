import React, { useEffect, useMemo, useState } from 'react';
import { AppTopBar, SurfacePanel } from './components/ReusablePrimitives';
import {
  INITIAL_ALPHA_PHASES,
  INITIAL_EXTENSIONS,
} from './data/rustWindowsFiles';
import { AlphaRoadmapModule } from './modules/AlphaRoadmapModule';
import { BrowserSimulatorModule } from './modules/BrowserSimulatorModule';
import { CodebaseExplorerModule } from './modules/CodebaseExplorerModule';
import { ExtensionHostModule } from './modules/ExtensionHostModule';
import {
  type ClearRangeKey,
  type HistoryFilterKey,
  matchesHistoryEntry,
} from './modules/HistoryViewModule';
import { simulatorRegistry } from './registry/moduleRegistry';
import type {
  AlphaPhaseItem,
  BookmarkEntry,
  BrowserTab,
  ChromiumExtension,
  HistoryEntry,
  WorkspaceViewId,
} from './registry/types';
import {
  APP_DISPLAY_NAME,
  APP_NAME,
  APP_VERSION,
  GITHUB_ARTIFACT_NAME,
  GITHUB_CHECKSUM_NAME,
  GITHUB_SETUP_NAME,
  MAIN_PROJECT_ROOT,
  internalUrl,
  isInternalUrl,
} from './registry/version';

const HISTORY_STORAGE_KEY = 'kestrel-sim-history-v1';

const SEED_HISTORY: HistoryEntry[] = [
  {
    id: 'hist-seed-1',
    url: 'https://news.kestrel.dev',
    title: 'Kestrel Daily',
    visitedAt: Date.now() - 12 * 60_000,
    visitCount: 3,
  },
  {
    id: 'hist-seed-2',
    url: 'https://docs.slint-cef.dev',
    title: 'Slint + CEF Docs',
    visitedAt: Date.now() - 2 * 3_600_000,
    visitCount: 2,
  },
  {
    id: 'hist-seed-3',
    url: 'https://api.kestrel.dev/manifest.json',
    title: 'manifest.json',
    visitedAt: Date.now() - 2 * 86_400_000,
    visitCount: 1,
  },
];

function deriveTitleFromUrl(url: string): string {
  if (url === internalUrl('start')) return `${APP_NAME} Start`;
  if (url === internalUrl('history')) return `${APP_NAME} History`;
  if (url === internalUrl('site-data')) return 'Site Data & Cookies';
  if (url === internalUrl('customize')) return 'Customize Home Page';
  if (url.includes('news.kestrel.dev')) return 'Kestrel Daily';
  if (url.includes('manifest.json')) return 'manifest.json';
  if (url.includes('docs.slint-cef.dev')) return 'Slint + CEF Docs';
  try {
    return new URL(url).hostname;
  } catch {
    return url;
  }
}

export default function App() {
  const [activeView, setActiveView] = useState<WorkspaceViewId>('simulator');
  const [darkMode, setDarkMode] = useState(false);
  const [showReleaseModal, setShowReleaseModal] = useState(false);

  const [tabs, setTabs] = useState<BrowserTab[]>([
    {
      id: 'tab-1',
      title: 'Kestrel Start',
      url: 'kestrel://start',
      pinned: false,
      loading: false,
      history: ['kestrel://start'],
      historyIndex: 0,
    },
    {
      id: 'tab-2',
      title: 'Kestrel Daily',
      url: 'https://news.kestrel.dev',
      pinned: false,
      loading: false,
      history: ['https://news.kestrel.dev'],
      historyIndex: 0,
    },
  ]);
  const [activeTabId, setActiveTabId] = useState('tab-1');
  const [extensions, setExtensions] =
    useState<ChromiumExtension[]>(INITIAL_EXTENSIONS);
  const [bookmarks, setBookmarks] = useState<BookmarkEntry[]>([
    { url: 'https://news.kestrel.dev', title: 'Kestrel Daily' },
  ]);
  const [historyEntries, setHistoryEntries] = useState<HistoryEntry[]>(() => {
    try {
      const raw = window.localStorage.getItem(HISTORY_STORAGE_KEY);
      if (raw) {
        const parsed = JSON.parse(raw);
        if (Array.isArray(parsed)) return parsed;
      }
    } catch {
      // Ignore storage read failure
    }
    return SEED_HISTORY;
  });
  const [alphaPhases, setAlphaPhases] =
    useState<AlphaPhaseItem[]>(INITIAL_ALPHA_PHASES);

  useEffect(() => {
    document.documentElement.classList.toggle('dark', darkMode);
  }, [darkMode]);

  useEffect(() => {
    try {
      window.localStorage.setItem(
        HISTORY_STORAGE_KEY,
        JSON.stringify(historyEntries),
      );
    } catch {
      // Ignore storage write failure
    }
  }, [historyEntries]);

  const handleNewTab = (url = 'kestrel://start', title?: string) => {
    const id = `tab-${Date.now().toString(36)}`;
    const resolvedTitle = title ?? deriveTitleFromUrl(url);
    setTabs((prev) => [
      ...prev,
      {
        id,
        title: resolvedTitle,
        url,
        pinned: false,
        loading: false,
        history: [url],
        historyIndex: 0,
      },
    ]);
    setActiveTabId(id);
  };

  const handleCloseTab = (id: string) => {
    if (tabs.length <= 1) return;
    const idx = tabs.findIndex((t) => t.id === id);
    const next = tabs.filter((t) => t.id !== id);
    setTabs(next);
    if (activeTabId === id && next.length > 0) {
      const fallback = next[Math.min(Math.max(idx, 0), next.length - 1)];
      setActiveTabId(fallback.id);
    }
  };

  const handleTogglePinTab = (id: string) => {
    setTabs((prev) =>
      prev.map((t) => (t.id === id ? { ...t, pinned: !t.pinned } : t)),
    );
  };

  const handleNavigate = (url: string) => {
    if (url.includes('news.kestrel.dev')) {
      setExtensions((prev) =>
        prev.map((e) =>
          e.effectType === 'adblock' && e.enabled
            ? { ...e, blockedRequests: e.blockedRequests + 2 }
            : e,
        ),
      );
    }

    if (!isInternalUrl(url)) {
      const now = Date.now();
      const title = deriveTitleFromUrl(url);
      setHistoryEntries((prev) => {
        const existing = prev.find((h) => h.url === url);
        if (existing) {
          return [
            {
              ...existing,
              title,
              visitedAt: now,
              visitCount: existing.visitCount + 1,
            },
            ...prev.filter((h) => h.url !== url),
          ];
        }
        return [
          {
            id: `hist-${now.toString(36)}-${Math.random().toString(36).slice(2, 6)}`,
            url,
            title,
            visitedAt: now,
            visitCount: 1,
          },
          ...prev,
        ].slice(0, 300);
      });
    }

    setTabs((prev) =>
      prev.map((t) => {
        if (t.id !== activeTabId) return t;
        const truncated = t.history.slice(0, t.historyIndex + 1);
        const nextHistory = [...truncated, url];
        return {
          ...t,
          url,
          title: deriveTitleFromUrl(url),
          history: nextHistory,
          historyIndex: nextHistory.length - 1,
        };
      }),
    );
  };

  const handleRemoveHistoryEntry = (id: string) => {
    setHistoryEntries((prev) => prev.filter((h) => h.id !== id));
  };

  const handleClearHistory = (
    range: ClearRangeKey,
    opts?: { query?: string; filter?: HistoryFilterKey },
  ) => {
    const now = Date.now();
    if (range === 'all') {
      setHistoryEntries([]);
      return;
    }
    if (range === 'filtered') {
      const q = opts?.query ?? '';
      const f = opts?.filter ?? 'all';
      setHistoryEntries((prev) =>
        prev.filter((h) => !matchesHistoryEntry(h, f, q, now)),
      );
      return;
    }
    const cutoffSec = range === 'hour' ? 3600 : range === '24h' ? 86_400 : 7 * 86_400;
    setHistoryEntries((prev) =>
      prev.filter((h) => now - h.visitedAt > cutoffSec * 1000),
    );
  };

  const handleGoBack = () => {
    setTabs((prev) =>
      prev.map((t) => {
        if (t.id !== activeTabId || t.historyIndex <= 0) return t;
        const nextIndex = t.historyIndex - 1;
        const url = t.history[nextIndex];
        return {
          ...t,
          url,
          title: deriveTitleFromUrl(url),
          historyIndex: nextIndex,
        };
      }),
    );
  };

  const handleGoForward = () => {
    setTabs((prev) =>
      prev.map((t) => {
        if (t.id !== activeTabId || t.historyIndex >= t.history.length - 1) {
          return t;
        }
        const nextIndex = t.historyIndex + 1;
        const url = t.history[nextIndex];
        return {
          ...t,
          url,
          title: deriveTitleFromUrl(url),
          historyIndex: nextIndex,
        };
      }),
    );
  };

  const handleReload = () => {
    const targetId = activeTabId;
    setTabs((prev) =>
      prev.map((t) => (t.id === targetId ? { ...t, loading: true } : t)),
    );
    window.setTimeout(() => {
      setTabs((prev) =>
        prev.map((t) => (t.id === targetId ? { ...t, loading: false } : t)),
      );
    }, 350);
  };

  const handleToggleBookmark = () => {
    const active = tabs.find((t) => t.id === activeTabId);
    if (!active) return;
    setBookmarks((prev) => {
      const exists = prev.some((b) => b.url === active.url);
      if (exists) {
        return prev.filter((b) => b.url !== active.url);
      }
      return [...prev, { url: active.url, title: active.title }];
    });
  };

  const handleToggleExtension = (id: string, enabled: boolean) => {
    setExtensions((prev) =>
      prev.map((e) => (e.id === id ? { ...e, enabled } : e)),
    );
  };

  const handleAddExtension = (ext: ChromiumExtension) => {
    setExtensions((prev) => [...prev, ext]);
  };

  const handleTogglePhase = (id: string) => {
    setAlphaPhases((prev) =>
      prev.map((p) => (p.id === id ? { ...p, completed: !p.completed } : p)),
    );
  };

  const handleCompleteAllPhases = () => {
    setAlphaPhases((prev) => prev.map((p) => ({ ...p, completed: true })));
  };

  // Register UI modules inside SimulatorModuleRegistry
  useMemo(() => {
    simulatorRegistry.register({
      id: 'simulator',
      label: 'Simulator',
      title: 'Browser Simulator',
      render: () => (
        <BrowserSimulatorModule
          tabs={tabs}
          activeTabId={activeTabId}
          extensions={extensions}
          bookmarks={bookmarks}
          historyEntries={historyEntries}
          darkMode={darkMode}
          onToggleDarkMode={() => setDarkMode((prev) => !prev)}
          onSelectTab={setActiveTabId}
          onNewTab={handleNewTab}
          onCloseTab={handleCloseTab}
          onTogglePinTab={handleTogglePinTab}
          onNavigate={handleNavigate}
          onGoBack={handleGoBack}
          onGoForward={handleGoForward}
          onReload={handleReload}
          onToggleBookmark={handleToggleBookmark}
          onRemoveBookmark={(url) =>
            setBookmarks((prev) => prev.filter((b) => b.url !== url))
          }
          onRemoveHistoryEntry={handleRemoveHistoryEntry}
          onClearHistory={handleClearHistory}
          onToggleExtension={handleToggleExtension}
          onOpenExtensionsView={() => setActiveView('extensions')}
          onRemoveHistoryByHosts={(hosts) => {
            const set = new Set(hosts.map((h) => h.toLowerCase()));
            const toRemove = historyEntries.filter((e) => {
              try {
                return set.has(new URL(e.url).hostname.replace(/\.$/, '').toLowerCase());
              } catch {
                return false;
              }
            }).length;
            if (toRemove > 0) {
              setHistoryEntries((prev) =>
                prev.filter((e) => {
                  try {
                    return !set.has(new URL(e.url).hostname.replace(/\.$/, '').toLowerCase());
                  } catch {
                    return true;
                  }
                }),
              );
            }
            return toRemove;
          }}
          onRemoveBookmarksByHosts={(hosts) => {
            const set = new Set(hosts.map((h) => h.toLowerCase()));
            const toRemove = bookmarks.filter((b) => {
              try {
                return set.has(new URL(b.url).hostname.replace(/\.$/, '').toLowerCase());
              } catch {
                return false;
              }
            }).length;
            if (toRemove > 0) {
              setBookmarks((prev) =>
                prev.filter((b) => {
                  try {
                    return !set.has(new URL(b.url).hostname.replace(/\.$/, '').toLowerCase());
                  } catch {
                    return true;
                  }
                }),
              );
            }
            return toRemove;
          }}
        />
      ),
    });

    simulatorRegistry.register({
      id: 'extensions',
      label: 'Extensions',
      title: 'Extension Host',
      render: () => (
        <ExtensionHostModule
          extensions={extensions}
          onToggleExtension={handleToggleExtension}
          onAddExtension={handleAddExtension}
        />
      ),
    });

    simulatorRegistry.register({
      id: 'codebase',
      label: 'Rust Source',
      title: 'Rust + Slint Codebase',
      render: () => <CodebaseExplorerModule />,
    });

    simulatorRegistry.register({
      id: 'roadmap',
      label: 'Alpha Phases',
      title: 'Alpha & Beta Roadmap',
      render: () => (
        <AlphaRoadmapModule
          phases={alphaPhases}
          onTogglePhase={handleTogglePhase}
          onCompleteAllPhases={handleCompleteAllPhases}
        />
      ),
    });
  }, [tabs, activeTabId, extensions, bookmarks, historyEntries, darkMode, alphaPhases]);

  const registeredModules = simulatorRegistry.list();
  const currentModule = simulatorRegistry.get(activeView);

  return (
    <div className="min-h-screen flex flex-col bg-canvas text-ink">
      <AppTopBar
        navItems={registeredModules.map((m) => ({ id: m.id, label: m.label }))}
        activeView={activeView}
        onSelectView={setActiveView}
        onInspectRelease={() => setShowReleaseModal((prev) => !prev)}
      />

      <main className="mx-auto w-full max-w-[1440px] flex-1 px-6 py-8">
        {showReleaseModal && (
          <SurfacePanel className="mb-6 p-5">
            <div className="flex flex-wrap items-start justify-between gap-4">
              <div className="space-y-1">
                <h2 className="text-base font-bold text-ink">
                  GitHub Automated Windows Release Specification (v{APP_VERSION})
                </h2>
                <p className="text-xs text-ink-secondary">
                  Main project root: <span className="font-mono">{MAIN_PROJECT_ROOT}</span> ·
                  Workflow: <span className="font-mono">.github/workflows/release-rust-windows.yml</span> ·
                  Setup EXE: <span className="font-mono">{GITHUB_SETUP_NAME}</span> ·
                  Portable ZIP: <span className="font-mono">{GITHUB_ARTIFACT_NAME}</span> ·
                  Checksums: <span className="font-mono">{GITHUB_CHECKSUM_NAME}</span>
                </p>
              </div>
              <button
                type="button"
                onClick={() => setShowReleaseModal(false)}
                className="rounded-lg border border-hairline px-3 py-1.5 text-xs font-medium text-ink hover:bg-subtle transition-colors"
              >
                Dismiss
              </button>
            </div>
          </SurfacePanel>
        )}

        {currentModule?.render()}
      </main>

      <footer className="border-t border-hairline bg-surface/60">
        <div className="mx-auto flex max-w-[1440px] flex-wrap items-center justify-between gap-4 px-6 py-4 text-xs text-ink-secondary">
          <span>
            {APP_DISPLAY_NAME} v{APP_VERSION} · Main Project: {MAIN_PROJECT_ROOT} (Rust + Slint + Chromium/CEF)
          </span>
          <span>
            100% Free & Open-Source Stack · React Simulator Only
          </span>
        </div>
      </footer>
    </div>
  );
}
