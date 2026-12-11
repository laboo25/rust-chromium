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
import { simulatorRegistry } from './registry/moduleRegistry';
import type {
  AlphaPhaseItem,
  BookmarkEntry,
  BrowserTab,
  ChromiumExtension,
  WorkspaceViewId,
} from './registry/types';
import {
  APP_VERSION,
  GITHUB_ARTIFACT_NAME,
  MAIN_PROJECT_ROOT,
} from './registry/version';

function deriveTitleFromUrl(url: string): string {
  if (url === 'kestrel://start') return 'Kestrel Start';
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
  const [alphaPhases, setAlphaPhases] =
    useState<AlphaPhaseItem[]>(INITIAL_ALPHA_PHASES);

  useEffect(() => {
    document.documentElement.classList.toggle('dark', darkMode);
  }, [darkMode]);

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
    setTabs((prev) => {
      if (prev.length <= 1) return prev;
      const idx = prev.findIndex((t) => t.id === id);
      const next = prev.filter((t) => t.id !== id);
      if (activeTabId === id && next.length > 0) {
        const fallback = next[Math.min(idx, next.length - 1)];
        setActiveTabId(fallback.id);
      }
      return next;
    });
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
    const active = tabs.find((t) => t.id === activeTabId);
    if (active) {
      handleNavigate(active.url);
    }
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
          onToggleExtension={handleToggleExtension}
          onOpenExtensionsView={() => setActiveView('extensions')}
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
  }, [tabs, activeTabId, extensions, bookmarks, darkMode, alphaPhases]);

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
                  Release archive: <span className="font-mono">{GITHUB_ARTIFACT_NAME}</span>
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
            Kestrel Browser v{APP_VERSION} · Main Project: {MAIN_PROJECT_ROOT} (Rust + Slint + Chromium/CEF)
          </span>
          <span>
            100% Free & Open-Source Stack · React Simulator Only
          </span>
        </div>
      </footer>
    </div>
  );
}
