import React, { useEffect, useMemo, useRef, useState } from 'react';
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
import {
  type AlphaPhaseItem,
  type BookmarkEntry,
  type BrowserTab,
  type ChromiumExtension,
  type HistoryEntry,
  type IslandColor,
  type TabGroup,
  UNGROUPED_FILTER_ID,
  type WorkspaceViewId,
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

const HISTORY_STORAGE_KEY = 'aurora-sim-history-v1';
const TAB_GROUPS_STORAGE_KEY = 'aurora-sim-tab-groups-v1';
const AUTO_GROUP_PALETTE: IslandColor[] = ['blue', 'purple', 'green', 'amber', 'rose', 'teal', 'slate'];

function extractGroupDomain(url: string): string | null {
  if (!url || isInternalUrl(url)) return null;
  try {
    const host = new URL(url).hostname.replace(/^www\./i, '').toLowerCase();
    return host || null;
  } catch {
    return null;
  }
}

function formatDomainGroupTitle(host: string): string {
  const base = host.split('.')[0] ?? host;
  return base ? base.charAt(0).toUpperCase() + base.slice(1) : host;
}

function tabMatchesFilter(tab: BrowserTab, filterId: string): boolean {
  if (tab.pinned) return true;
  if (!filterId) return true;
  if (filterId === UNGROUPED_FILTER_ID) return !tab.groupId;
  return tab.groupId === filterId;
}

const SEED_HISTORY: HistoryEntry[] = [
  {
    id: 'hist-seed-1',
    url: 'https://news.aurora.dev',
    title: 'Aurora Daily',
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
    url: 'https://api.aurora.dev/manifest.json',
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
  if (url.includes('news.aurora.dev')) return 'Aurora Daily';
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
      title: 'Aurora Start',
      url: 'aurora://start',
      pinned: false,
      loading: false,
      history: ['aurora://start'],
      historyIndex: 0,
      groupId: null,
    },
    {
      id: 'tab-2',
      title: 'Aurora Daily',
      url: 'https://news.aurora.dev',
      pinned: false,
      loading: false,
      history: ['https://news.aurora.dev'],
      historyIndex: 0,
      groupId: null,
    },
  ]);
  const [activeTabId, setActiveTabId] = useState('tab-1');
  const [tabGroups, setTabGroups] = useState<TabGroup[]>(() => {
    try {
      const raw = window.localStorage.getItem(TAB_GROUPS_STORAGE_KEY);
      if (raw) {
        const parsed = JSON.parse(raw);
        if (parsed && Array.isArray(parsed.groups)) return parsed.groups;
      }
    } catch {
      // Ignore storage read failure
    }
    return [];
  });
  const [activeGroupId, setActiveGroupId] = useState<string>(() => {
    try {
      const raw = window.localStorage.getItem(TAB_GROUPS_STORAGE_KEY);
      if (raw) {
        const parsed = JSON.parse(raw);
        if (parsed && typeof parsed.activeGroupId === 'string') return parsed.activeGroupId;
      }
    } catch {
      // Ignore storage read failure
    }
    return '';
  });
  const [groupStatus, setGroupStatus] = useState('');
  const [toastMessage, setToastMessage] = useState('');
  const toastTimerRef = useRef<number | null>(null);
  const perGroupLastTabRef = useRef<Record<string, string>>({});

  const showToast = (msg: string) => {
    setToastMessage(msg);
    if (toastTimerRef.current !== null) {
      window.clearTimeout(toastTimerRef.current);
    }
    toastTimerRef.current = window.setTimeout(() => {
      setToastMessage((curr) => (curr === msg ? '' : curr));
      toastTimerRef.current = null;
    }, 3200);
  };

  useEffect(() => {
    return () => {
      if (toastTimerRef.current !== null) {
        window.clearTimeout(toastTimerRef.current);
      }
    };
  }, []);

  useEffect(() => {
    try {
      window.localStorage.setItem(
        TAB_GROUPS_STORAGE_KEY,
        JSON.stringify({ groups: tabGroups, activeGroupId }),
      );
    } catch {
      // Ignore storage write failure
    }
  }, [tabGroups, activeGroupId]);

  const [extensions, setExtensions] =
    useState<ChromiumExtension[]>(INITIAL_EXTENSIONS);
  const [bookmarks, setBookmarks] = useState<BookmarkEntry[]>([
    { url: 'https://news.aurora.dev', title: 'Aurora Daily' },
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

  useEffect(() => {
    if (
      activeGroupId &&
      activeGroupId !== UNGROUPED_FILTER_ID &&
      !tabGroups.some((g) => g.id === activeGroupId)
    ) {
      setActiveGroupId('');
    }
  }, [tabGroups, activeGroupId]);

  const normalizeActiveGroup = (nextTabs: BrowserTab[], nextGroups: TabGroup[], currentFilter: string): string => {
    if (!currentFilter) return '';
    if (currentFilter === UNGROUPED_FILTER_ID) {
      return nextTabs.some((t) => !t.pinned && !t.groupId) ? UNGROUPED_FILTER_ID : '';
    }
    return nextGroups.some((g) => g.id === currentFilter) ? currentFilter : '';
  };

  const handleSelectTab = (id: string) => {
    setActiveTabId(id);
    const key = activeGroupId || '__all__';
    perGroupLastTabRef.current[key] = id;
  };

  const handleSelectActiveGroup = (filterId: string) => {
    const prevKey = activeGroupId || '__all__';
    perGroupLastTabRef.current[prevKey] = activeTabId;

    const nextFilter = normalizeActiveGroup(tabs, tabGroups, filterId);
    setActiveGroupId(nextFilter);
    setGroupStatus('');

    const visible = tabs.filter((t) => tabMatchesFilter(t, nextFilter));
    if (visible.length === 0) return;
    if (visible.some((t) => t.id === activeTabId)) return;

    const remembered = perGroupLastTabRef.current[nextFilter || '__all__'];
    const target =
      visible.find((t) => t.id === remembered) ??
      visible.find((t) => !t.pinned) ??
      visible[0];
    if (target) {
      setActiveTabId(target.id);
    }
  };

  const handleNewTab = (url = 'aurora://start', title?: string, explicitGroupId?: string | null) => {
    const id = `tab-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 5)}`;
    const resolvedTitle = title ?? deriveTitleFromUrl(url);
    const targetGroupId =
      explicitGroupId !== undefined
        ? explicitGroupId
        : activeGroupId && activeGroupId !== UNGROUPED_FILTER_ID
          ? activeGroupId
          : null;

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
        groupId: targetGroupId,
      },
    ]);
    setActiveTabId(id);
    if (targetGroupId) {
      perGroupLastTabRef.current[targetGroupId] = id;
    } else if (!activeGroupId || activeGroupId === UNGROUPED_FILTER_ID) {
      perGroupLastTabRef.current[activeGroupId || '__all__'] = id;
    }
  };

  const handleCloseTab = (id: string) => {
    if (tabs.length <= 1) return;
    const prevVisible = tabs.filter((t) => tabMatchesFilter(t, activeGroupId));
    const visIdx = prevVisible.findIndex((t) => t.id === id);
    const idx = tabs.findIndex((t) => t.id === id);
    const next = tabs.filter((t) => t.id !== id);
    setTabs(next);

    const nextFilter = normalizeActiveGroup(next, tabGroups, activeGroupId);
    if (nextFilter !== activeGroupId) setActiveGroupId(nextFilter);

    if (activeTabId === id && next.length > 0) {
      const nextVisible = next.filter((t) => tabMatchesFilter(t, nextFilter));
      if (nextVisible.length > 0) {
        const fallback = nextVisible[Math.min(Math.max(visIdx, 0), nextVisible.length - 1)];
        setActiveTabId(fallback.id);
      } else {
        const fallback = next[Math.min(Math.max(idx, 0), next.length - 1)];
        setActiveTabId(fallback.id);
      }
    }
  };

  const handleTogglePinTab = (id: string) => {
    setTabs((prev) =>
      prev.map((t) => (t.id === id ? { ...t, pinned: !t.pinned, groupId: !t.pinned ? null : t.groupId } : t)),
    );
  };

  const handleCreateNamedGroup = (title: string, color: IslandColor, includeCurrent: boolean) => {
    const cleaned = title.trim();
    if (!cleaned) return;
    const groupId = `grp-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 5)}`;
    const nextGroup: TabGroup = { id: groupId, title: cleaned, color, collapsed: false };
    const active = tabs.find((t) => t.id === activeTabId);
    const canMoveCurrent = includeCurrent && active && !active.pinned;

    setTabGroups((prev) => [...prev, nextGroup]);
    if (canMoveCurrent && active) {
      setTabs((prev) => prev.map((t) => (t.id === active.id ? { ...t, groupId } : t)));
      perGroupLastTabRef.current[groupId] = active.id;
    }
    setActiveGroupId(groupId);
    const msg = canMoveCurrent
      ? `Created "${cleaned}" with current tab`
      : `Created group "${cleaned}"`;
    setGroupStatus(msg);
    showToast(msg);
  };

  const handleRenameGroup = (groupId: string, title: string) => {
    const cleaned = title.trim();
    if (!cleaned) return;
    setTabGroups((prev) => prev.map((g) => (g.id === groupId ? { ...g, title: cleaned } : g)));
    setGroupStatus(`Renamed group to "${cleaned}"`);
  };

  const handleSetGroupColor = (groupId: string, color: IslandColor) => {
    setTabGroups((prev) => prev.map((g) => (g.id === groupId ? { ...g, color } : g)));
  };

  const handleMoveTabToGroup = (tabId: string, groupId: string | null) => {
    const targetTab = tabs.find((t) => t.id === tabId);
    if (!targetTab || targetTab.pinned) return;

    const nextTabs = tabs.map((t) => (t.id === tabId ? { ...t, groupId } : t));
    setTabs(nextTabs);

    const nextFilter = normalizeActiveGroup(nextTabs, tabGroups, activeGroupId);
    if (nextFilter !== activeGroupId) setActiveGroupId(nextFilter);

    if (groupId) {
      const grp = tabGroups.find((g) => g.id === groupId);
      const msg = grp ? `Moved tab to "${grp.title}"` : 'Moved tab to group';
      setGroupStatus(msg);
      showToast(msg);
    } else {
      setGroupStatus('Removed tab from group');
      showToast('Removed tab from group');
    }
  };

  const handleUngroup = (groupId: string) => {
    const grp = tabGroups.find((g) => g.id === groupId);
    const nextGroups = tabGroups.filter((g) => g.id !== groupId);
    const nextTabs = tabs.map((t) => (t.groupId === groupId ? { ...t, groupId: null } : t));
    setTabGroups(nextGroups);
    setTabs(nextTabs);
    if (activeGroupId === groupId) setActiveGroupId('');
    const msg = grp ? `Ungrouped "${grp.title}"` : 'Ungrouped tabs';
    setGroupStatus(msg);
    showToast(msg);
  };

  const handleCloseGroup = (groupId: string) => {
    const grp = tabGroups.find((g) => g.id === groupId);
    const remainingTabs = tabs.filter((t) => t.pinned || t.groupId !== groupId);
    const nextGroups = tabGroups.filter((g) => g.id !== groupId);

    if (remainingTabs.length === 0) {
      const freshId = `tab-${Date.now().toString(36)}`;
      setTabs([
        {
          id: freshId,
          title: 'Aurora Start',
          url: 'aurora://start',
          pinned: false,
          loading: false,
          history: ['aurora://start'],
          historyIndex: 0,
          groupId: null,
        },
      ]);
      setActiveTabId(freshId);
    } else {
      setTabs(remainingTabs);
      if (!remainingTabs.some((t) => t.id === activeTabId)) {
        setActiveTabId(remainingTabs[0].id);
      }
    }
    setTabGroups(nextGroups);
    if (activeGroupId === groupId) setActiveGroupId('');
    const msg = grp ? `Closed group "${grp.title}"` : 'Closed group';
    setGroupStatus(msg);
    showToast(msg);
  };

  const handleAutoGroup = () => {
    const byDomain = new Map<string, string[]>();
    for (const tab of tabs) {
      if (tab.pinned || tab.groupId) continue;
      const host = extractGroupDomain(tab.url);
      if (!host) continue;
      const list = byDomain.get(host) ?? [];
      list.push(tab.id);
      byDomain.set(host, list);
    }

    const candidates = Array.from(byDomain.entries()).filter(([, ids]) => ids.length >= 2);
    if (candidates.length === 0) {
      const msg = 'Need 2+ ungrouped tabs from the same site to auto-group';
      setGroupStatus(msg);
      showToast(msg);
      return;
    }

    const newGroups: TabGroup[] = [];
    const tabGroupAssignments = new Map<string, string>();
    let colorIdx = tabGroups.length;
    let groupedTabs = 0;

    for (const [host, ids] of candidates) {
      const existing = tabGroups.find(
        (g) => g.title.toLowerCase() === formatDomainGroupTitle(host).toLowerCase(),
      );
      let gid: string;
      if (existing) {
        gid = existing.id;
      } else {
        gid = `grp-${Date.now().toString(36)}-${colorIdx}`;
        newGroups.push({
          id: gid,
          title: formatDomainGroupTitle(host),
          color: AUTO_GROUP_PALETTE[colorIdx % AUTO_GROUP_PALETTE.length],
          collapsed: false,
        });
        colorIdx += 1;
      }
      for (const tid of ids) {
        tabGroupAssignments.set(tid, gid);
        groupedTabs += 1;
      }
    }

    if (newGroups.length > 0) {
      setTabGroups((prev) => [...prev, ...newGroups]);
    }
    setTabs((prev) =>
      prev.map((t) => {
        const assigned = tabGroupAssignments.get(t.id);
        return assigned ? { ...t, groupId: assigned } : t;
      }),
    );
    const msg = `Auto-grouped ${groupedTabs} tabs into ${candidates.length} ${candidates.length === 1 ? 'group' : 'groups'}`;
    setGroupStatus(msg);
    showToast(msg);
  };

  const handleReorderTabInVisibleStrip = (tabId: string, targetVisibleIndex: number) => {
    setTabs((prev) => {
      const visible = prev.filter((t) => tabMatchesFilter(t, activeGroupId));
      const srcVisIdx = visible.findIndex((t) => t.id === tabId);
      if (srcVisIdx === -1) return prev;
      const clampedTargetVis = Math.max(0, Math.min(targetVisibleIndex, visible.length - 1));
      if (srcVisIdx === clampedTargetVis) return prev;

      const srcTab = visible[srcVisIdx];
      const targetTab = visible[clampedTargetVis];
      if (!srcTab || !targetTab || srcTab.pinned !== targetTab.pinned) return prev;

      const srcRealIdx = prev.findIndex((t) => t.id === srcTab.id);
      const targetRealIdx = prev.findIndex((t) => t.id === targetTab.id);
      if (srcRealIdx === -1 || targetRealIdx === -1) return prev;

      const next = [...prev];
      const [moved] = next.splice(srcRealIdx, 1);
      const finalMoved: BrowserTab =
        !activeGroupId && !moved.pinned ? { ...moved, groupId: targetTab.groupId ?? null } : moved;
      next.splice(targetRealIdx, 0, finalMoved);
      return next;
    });
  };

  const handleNavigate = (url: string) => {
    if (url.includes('news.aurora.dev')) {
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
          tabGroups={tabGroups}
          activeGroupId={activeGroupId}
          groupStatus={groupStatus}
          toastMessage={toastMessage}
          activeTabId={activeTabId}
          extensions={extensions}
          bookmarks={bookmarks}
          historyEntries={historyEntries}
          darkMode={darkMode}
          onToggleDarkMode={() => setDarkMode((prev) => !prev)}
          onSelectTab={handleSelectTab}
          onNewTab={handleNewTab}
          onCloseTab={handleCloseTab}
          onTogglePinTab={handleTogglePinTab}
          onSelectActiveGroup={handleSelectActiveGroup}
          onCreateGroup={handleCreateNamedGroup}
          onRenameGroup={handleRenameGroup}
          onSetGroupColor={handleSetGroupColor}
          onMoveTabToGroup={handleMoveTabToGroup}
          onUngroup={handleUngroup}
          onCloseGroup={handleCloseGroup}
          onAutoGroup={handleAutoGroup}
          onReorderTabInVisibleStrip={handleReorderTabInVisibleStrip}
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
  }, [
    tabs,
    tabGroups,
    activeGroupId,
    groupStatus,
    toastMessage,
    activeTabId,
    extensions,
    bookmarks,
    historyEntries,
    darkMode,
    alphaPhases,
  ]);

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
