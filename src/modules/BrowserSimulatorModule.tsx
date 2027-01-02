import React, { useState } from 'react';
import {
  ArrowLeft,
  ArrowRight,
  Bookmark,
  Check,
  Clock,
  Code2,
  Globe,
  Image as ImageIcon,
  Minus,
  Moon,
  MoreVertical,
  Palette,
  Pin,
  Plus,
  Puzzle,
  RotateCcw,
  RotateCw,
  Search,
  ShieldCheck,
  Sun,
  Trash2,
  Upload,
  X,
} from 'lucide-react';
import {
  IconActionButton,
  SurfacePanel,
  ToggleSwitch,
} from '../components/ReusablePrimitives';
import {
  TabGroupSwitcher,
  islandColorVar,
} from '../components/TabGroupSwitcher';
import {
  type BookmarkEntry,
  type BrowserTab,
  type ChromiumExtension,
  type HistoryEntry,
  type IslandColor,
  type TabGroup,
  UNGROUPED_FILTER_ID,
} from '../registry/types';
import {
  APP_NAME,
  APP_VERSION,
  INTERNAL_SCHEME_PREFIX,
  MAIN_PROJECT_ROOT,
  internalUrl,
} from '../registry/version';
import {
  type ClearRangeKey,
  type HistoryFilterKey,
  HistoryViewModule,
} from './HistoryViewModule';
import { SiteDataViewModule } from './SiteDataViewModule';

interface BrowserSimulatorModuleProps {
  tabs: BrowserTab[];
  tabGroups: TabGroup[];
  activeGroupId: string;
  groupStatus: string;
  toastMessage: string;
  activeTabId: string;
  extensions: ChromiumExtension[];
  bookmarks: BookmarkEntry[];
  historyEntries: HistoryEntry[];
  darkMode: boolean;
  onToggleDarkMode: () => void;
  onSelectTab: (id: string) => void;
  onNewTab: (url?: string, title?: string, explicitGroupId?: string | null) => void;
  onCloseTab: (id: string) => void;
  onTogglePinTab: (id: string) => void;
  onSelectActiveGroup: (groupId: string) => void;
  onCreateGroup: (title: string, color: IslandColor, includeCurrent: boolean) => void;
  onRenameGroup: (groupId: string, title: string) => void;
  onSetGroupColor: (groupId: string, color: IslandColor) => void;
  onMoveTabToGroup: (tabId: string, groupId: string | null) => void;
  onUngroup: (groupId: string) => void;
  onCloseGroup: (groupId: string) => void;
  onAutoGroup: () => void;
  onReorderTabInVisibleStrip: (tabId: string, targetVisibleIndex: number) => void;
  onNavigate: (url: string) => void;
  onGoBack: () => void;
  onGoForward: () => void;
  onReload: () => void;
  onToggleBookmark: () => void;
  onRemoveBookmark: (url: string) => void;
  onRemoveHistoryEntry: (id: string) => void;
  onClearHistory: (
    range: ClearRangeKey,
    opts?: { query?: string; filter?: HistoryFilterKey; clearClosedTabs?: boolean },
  ) => void;
  onToggleExtension: (id: string, enabled: boolean) => void;
  onOpenExtensionsView: () => void;
  onRemoveHistoryByHosts: (hosts: string[]) => number;
  onRemoveBookmarksByHosts: (hosts: string[]) => number;
}

type HomeBgPreset =
  | 'default'
  | 'aurora'
  | 'sunset'
  | 'forest'
  | 'ocean'
  | 'ember'
  | 'midnight'
  | 'paper'
  | 'wall_alpine'
  | 'wall_dunes'
  | 'wall_coast'
  | 'wall_pine'
  | 'wall_fjord'
  | 'wall_glass'
  | 'image';

type GradientPreset =
  | 'default'
  | 'aurora'
  | 'sunset'
  | 'forest'
  | 'ocean'
  | 'ember'
  | 'midnight'
  | 'paper';

const WALLPAPER_LIBRARY: { id: HomeBgPreset; label: string; src: string; thumb: string }[] = [
  { id: 'wall_alpine', label: 'Alpine Dawn', src: '/assets/wallpapers/alpine.jpg', thumb: '/assets/wallpapers/thumbs/alpine.jpg' },
  { id: 'wall_dunes', label: 'Desert Dunes', src: '/assets/wallpapers/dunes.jpg', thumb: '/assets/wallpapers/thumbs/dunes.jpg' },
  { id: 'wall_coast', label: 'Coast', src: '/assets/wallpapers/coast.jpg', thumb: '/assets/wallpapers/thumbs/coast.jpg' },
  { id: 'wall_pine', label: 'Misty Pine', src: '/assets/wallpapers/pine.jpg', thumb: '/assets/wallpapers/thumbs/pine.jpg' },
  { id: 'wall_fjord', label: 'Nordic Lake', src: '/assets/wallpapers/fjord.jpg', thumb: '/assets/wallpapers/thumbs/fjord.jpg' },
  { id: 'wall_glass', label: 'Silk Glass', src: '/assets/wallpapers/glass.jpg', thumb: '/assets/wallpapers/thumbs/glass.jpg' },
];

const MAX_WALL_W = 1600;
const MAX_WALL_H = 900;

function resizeImageFileToDataUrl(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    if (!file.type.startsWith('image/')) {
      reject(new Error('Unsupported file type'));
      return;
    }
    const objUrl = URL.createObjectURL(file);
    const img = new Image();
    img.onload = () => {
      try {
        const scale = Math.min(1, MAX_WALL_W / img.width, MAX_WALL_H / img.height);
        const w = Math.max(1, Math.round(img.width * scale));
        const h = Math.max(1, Math.round(img.height * scale));
        const canvas = document.createElement('canvas');
        canvas.width = w;
        canvas.height = h;
        const ctx = canvas.getContext('2d');
        if (!ctx) {
          reject(new Error('Canvas unavailable'));
          return;
        }
        ctx.drawImage(img, 0, 0, w, h);
        resolve(canvas.toDataURL('image/jpeg', 0.82));
      } finally {
        URL.revokeObjectURL(objUrl);
      }
    };
    img.onerror = () => {
      URL.revokeObjectURL(objUrl);
      reject(new Error('Failed to decode image'));
    };
    img.src = objUrl;
  });
}

interface SimulatorShortcut {
  title: string;
  url: string;
  subtitle: string;
}

const DEFAULT_SIM_SHORTCUTS: SimulatorShortcut[] = [
  {
    title: 'DuckDuckGo',
    url: 'https://duckduckgo.com',
    subtitle: 'Private search',
  },
  {
    title: 'Aurora News',
    url: 'https://news.aurora.dev',
    subtitle: 'Tests MV3 AdBlocker',
  },
  {
    title: 'JSON Endpoint',
    url: 'https://api.aurora.dev/manifest.json',
    subtitle: 'Tests JSON Inspector',
  },
  {
    title: 'Slint + CEF Docs',
    url: 'https://docs.slint-cef.dev',
    subtitle: 'rust-windows/ blueprint',
  },
];

const BG_PRESET_CLASSES: Record<
  GradientPreset,
  { light: string; dark: string; swatch: string; label: string; lightSwatch?: boolean }
> = {
  default: {
    light: 'bg-white text-slate-900',
    dark: 'bg-page-dark',
    swatch: 'linear-gradient(135deg, #f5f5f7 0%, #e5e5ea 100%)',
    label: 'Default',
    lightSwatch: true,
  },
  aurora: {
    light: 'bg-gradient-to-br from-slate-900 via-blue-900 to-sky-600 text-white',
    dark: 'bg-gradient-to-br from-slate-950 via-blue-950 to-sky-700 text-white',
    swatch: 'linear-gradient(135deg, #181823 0%, #1C2E4A 52%, #0A84FF 100%)',
    label: 'Aurora',
  },
  sunset: {
    light: 'bg-gradient-to-br from-purple-950 via-pink-700 to-amber-500 text-white',
    dark: 'bg-gradient-to-br from-purple-950 via-pink-800 to-amber-600 text-white',
    swatch: 'linear-gradient(135deg, #2D1B3E 0%, #B8336A 54%, #FF9F0A 100%)',
    label: 'Sunset',
  },
  forest: {
    light: 'bg-gradient-to-br from-emerald-950 via-emerald-800 to-emerald-500 text-white',
    dark: 'bg-gradient-to-br from-emerald-950 via-emerald-900 to-emerald-600 text-white',
    swatch: 'linear-gradient(135deg, #10261A 0%, #1B4D36 52%, #30D158 100%)',
    label: 'Forest',
  },
  ocean: {
    light: 'bg-gradient-to-br from-slate-950 via-cyan-900 to-sky-400 text-white',
    dark: 'bg-gradient-to-br from-slate-950 via-cyan-950 to-sky-600 text-white',
    swatch: 'linear-gradient(135deg, #0C1B2A 0%, #0E5A7A 52%, #38BDF8 100%)',
    label: 'Ocean',
  },
  ember: {
    light: 'bg-gradient-to-br from-stone-950 via-orange-800 to-amber-500 text-white',
    dark: 'bg-gradient-to-br from-stone-950 via-orange-900 to-amber-600 text-white',
    swatch: 'linear-gradient(135deg, #2A1215 0%, #9A3412 52%, #F59E0B 100%)',
    label: 'Ember',
  },
  midnight: {
    light: 'bg-gradient-to-br from-slate-950 via-slate-800 to-indigo-900 text-white',
    dark: 'bg-gradient-to-br from-slate-950 via-slate-900 to-indigo-950 text-white',
    swatch: 'linear-gradient(135deg, #181823 0%, #232330 58%, #2E2E38 100%)',
    label: 'Midnight',
  },
  paper: {
    light: 'bg-gradient-to-br from-slate-50 via-indigo-100 to-pink-100 text-slate-900',
    dark: 'bg-gradient-to-br from-slate-900 via-indigo-950 to-slate-900 text-slate-100',
    swatch: 'linear-gradient(135deg, #FAFAFC 0%, #E8F0FF 55%, #F6ECF8 100%)',
    label: 'Paper',
    lightSwatch: true,
  },
};

function normalizeUrl(input: string): string {
  const trimmed = input.trim();
  if (!trimmed) return internalUrl('start');
  if (
    trimmed.startsWith('http://') ||
    trimmed.startsWith('https://') ||
    trimmed.startsWith(INTERNAL_SCHEME_PREFIX)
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
  tabGroups,
  activeGroupId,
  groupStatus,
  toastMessage,
  activeTabId,
  extensions,
  bookmarks,
  historyEntries,
  darkMode,
  onToggleDarkMode,
  onSelectTab,
  onNewTab,
  onCloseTab,
  onTogglePinTab,
  onSelectActiveGroup,
  onCreateGroup,
  onRenameGroup,
  onSetGroupColor,
  onMoveTabToGroup,
  onUngroup,
  onCloseGroup,
  onAutoGroup,
  onReorderTabInVisibleStrip,
  onNavigate,
  onGoBack,
  onGoForward,
  onReload,
  onToggleBookmark,
  onRemoveBookmark,
  onRemoveHistoryEntry,
  onClearHistory,
  onToggleExtension,
  onOpenExtensionsView,
  onRemoveHistoryByHosts,
  onRemoveBookmarksByHosts,
}: BrowserSimulatorModuleProps) {
  const activeTab = tabs.find((t) => t.id === activeTabId) ?? tabs[0];
  const visibleTabs = React.useMemo(
    () =>
      tabs.filter((t) => {
        if (t.pinned) return true;
        if (!activeGroupId) return true;
        if (activeGroupId === UNGROUPED_FILTER_ID) return !t.groupId;
        return t.groupId === activeGroupId;
      }),
    [tabs, activeGroupId],
  );
  const ungroupedCount = React.useMemo(
    () => tabs.filter((t) => !t.pinned && !t.groupId).length,
    [tabs],
  );
  const isFocusedGroupMode = Boolean(activeGroupId && activeGroupId !== UNGROUPED_FILTER_ID);
  const groupById = React.useMemo(() => {
    const map = new Map<string, TabGroup>();
    for (const grp of tabGroups) map.set(grp.id, grp);
    return map;
  }, [tabGroups]);

  const [addressDraft, setAddressDraft] = useState(activeTab?.url ?? internalUrl('start'));
  const [homeQuery, setHomeQuery] = useState('');
  const [omniboxFocused, setOmniboxFocused] = useState(false);
  const [homeSearchFocused, setHomeSearchFocused] = useState(false);
  const [openPopupExtId, setOpenPopupExtId] = useState<string | null>(null);
  const [historyOpen, setHistoryOpen] = useState(false);
  const [menuOpen, setMenuOpen] = useState(false);
  const [tabGroupsOpen, setTabGroupsOpen] = useState(false);
  const [draggingTabId, setDraggingTabId] = useState<string | null>(null);
  const [dragOverTabId, setDragOverTabId] = useState<string | null>(null);
  const [tabContextMenu, setTabContextMenu] = useState<{
    tabId: string;
    x: number;
    y: number;
  } | null>(null);
  const [customizeOpen, setCustomizeOpen] = useState(false);
  const [addShortcutOpen, setAddShortcutOpen] = useState(false);
  const [devToolsOpen, setDevToolsOpen] = useState(false);
  const [windowPreset, setWindowPreset] = useState<'compact' | 'default' | 'max'>('default');
  const [bgPreset, setBgPreset] = useState<HomeBgPreset>('default');
  const [customBgUrl, setCustomBgUrl] = useState<string>('');

  React.useEffect(() => {
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Tab' && e.ctrlKey && visibleTabs.length > 1) {
        e.preventDefault();
        const currIdx = visibleTabs.findIndex((t) => t.id === activeTabId);
        const step = e.shiftKey ? -1 : 1;
        const nextIdx =
          currIdx === -1 ? 0 : (currIdx + step + visibleTabs.length) % visibleTabs.length;
        onSelectTab(visibleTabs[nextIdx].id);
      } else if (e.key === 'Escape') {
        setTabGroupsOpen(false);
        setTabContextMenu(null);
      }
    };
    window.addEventListener('keydown', handleKeyDown);
    return () => window.removeEventListener('keydown', handleKeyDown);
  }, [visibleTabs, activeTabId, onSelectTab]);

  React.useEffect(() => {
    setAddressDraft(activeTab?.url ?? internalUrl('start'));
  }, [activeTab?.id, activeTab?.url]);
  const bgFileInputRef = React.useRef<HTMLInputElement | null>(null);
  const [shortcuts, setShortcuts] = useState<SimulatorShortcut[]>(DEFAULT_SIM_SHORTCUTS);
  const [editingShortcutIndex, setEditingShortcutIndex] = useState<number | null>(null);
  const [newShortcutTitle, setNewShortcutTitle] = useState('');
  const [newShortcutUrl, setNewShortcutUrl] = useState('');
  const [shortcutError, setShortcutError] = useState('');

  const handleUploadBg = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    e.target.value = '';
    if (!file) return;
    try {
      const resizedUrl = await resizeImageFileToDataUrl(file);
      setCustomBgUrl(resizedUrl);
      setBgPreset('image');
    } catch {
      // Ignore invalid image files cleanly
    }
  };

  const activeWallpaper = WALLPAPER_LIBRARY.find((w) => w.id === bgPreset);
  const activeBgImageUrl = bgPreset === 'image' ? customBgUrl : activeWallpaper?.src ?? '';
  const activeBgLabel =
    bgPreset === 'image'
      ? 'Custom Image'
      : activeWallpaper?.label ??
        BG_PRESET_CLASSES[(bgPreset in BG_PRESET_CLASSES ? bgPreset : 'default') as GradientPreset].label;

  const renderBackgroundPicker = (compact: boolean) => (
    <div className={compact ? 'space-y-2.5' : 'space-y-4'}>
      <div className="space-y-1.5">
        <div className="flex items-center justify-between">
          <p className="text-token-xs font-semibold text-ink-secondary">Wallpaper Library</p>
          <span className="text-token-xs text-ink-muted">{activeBgLabel}</span>
        </div>
        <div className="grid grid-cols-3 gap-1.5">
          {WALLPAPER_LIBRARY.map((wall) => {
            const active = bgPreset === wall.id;
            return (
              <button
                key={wall.id}
                type="button"
                onClick={() => setBgPreset(wall.id)}
                className={`group relative overflow-hidden rounded-lg border text-left transition-colors ${
                  compact ? 'h-14' : 'h-24'
                } ${active ? 'border-[var(--accent-primary)] ring-1 ring-[var(--accent-primary)]' : 'border-hairline hover:border-blue-400/70'}`}
              >
                <img
                  src={wall.thumb}
                  alt={wall.label}
                  referrerPolicy="no-referrer"
                  className="h-full w-full object-cover"
                />
                <div className="absolute inset-x-0 bottom-0 bg-gradient-to-t from-black/75 via-black/35 to-transparent px-1.5 py-0.5">
                  <span className="block truncate text-[10px] font-semibold text-white">{wall.label}</span>
                </div>
                {active && (
                  <span className="absolute right-1 top-1 flex h-4 w-4 items-center justify-center rounded-full bg-blue-600 text-white">
                    <Check className="h-2.5 w-2.5" />
                  </span>
                )}
              </button>
            );
          })}
        </div>
      </div>

      <div className="space-y-1.5">
        <p className="text-token-xs font-semibold text-ink-secondary">Gradients & Colors</p>
        <div className="grid grid-cols-4 gap-1.5">
          {(Object.keys(BG_PRESET_CLASSES) as GradientPreset[]).map((preset) => {
            const cfg = BG_PRESET_CLASSES[preset];
            const active = bgPreset === preset;
            return (
              <button
                key={preset}
                type="button"
                onClick={() => setBgPreset(preset)}
                style={{ background: cfg.swatch }}
                className={`relative overflow-hidden rounded-lg border transition-colors ${
                  compact ? 'h-10' : 'h-14'
                } ${active ? 'border-[var(--accent-primary)] ring-1 ring-[var(--accent-primary)]' : 'border-hairline hover:border-blue-400/70'}`}
              >
                <span
                  className={`absolute inset-x-0 bottom-0 block truncate px-1 py-0.5 text-[9.5px] font-semibold ${
                    cfg.lightSwatch ? 'bg-white/75 text-slate-900' : 'bg-black/40 text-white'
                  }`}
                >
                  {cfg.label}
                </span>
                {active && (
                  <span className="absolute right-1 top-1 flex h-3.5 w-3.5 items-center justify-center rounded-full bg-blue-600 text-white">
                    <Check className="h-2.5 w-2.5" />
                  </span>
                )}
              </button>
            );
          })}
        </div>
      </div>

      <div className="space-y-1">
        <div className="flex items-center gap-1.5">
          <input
            ref={bgFileInputRef}
            type="file"
            accept="image/*"
            onChange={handleUploadBg}
            className="hidden"
          />
          <button
            type="button"
            onClick={() => bgFileInputRef.current?.click()}
            className="flex-1 inline-flex items-center justify-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-semibold btn-token-primary whitespace-nowrap"
          >
            <Upload className="h-3.5 w-3.5" />
            <span>{bgPreset === 'image' && customBgUrl ? 'Change Custom Image...' : 'Upload Background Image...'}</span>
          </button>
          {(bgPreset !== 'default' || customBgUrl) && (
            <button
              type="button"
              onClick={() => {
                setCustomBgUrl('');
                setBgPreset('default');
              }}
              className="rounded-lg border border-hairline bg-chrome px-2.5 py-1.5 text-xs font-semibold text-ink hover:bg-subtle whitespace-nowrap"
            >
              Reset
            </button>
          )}
        </div>
        <p className="text-[10px] text-ink-muted">
          Large images are resized to 1600×900 max before saving to reduce RAM usage.
        </p>
      </div>
    </div>
  );

  // Sync draft when active tab changes
  React.useEffect(() => {
    if (activeTab) {
      setAddressDraft(activeTab.url);
    }
  }, [activeTab?.id, activeTab?.url]);

  const buildHistorySuggestions = (query: string) => {
    const q = query.trim().toLowerCase();
    const isBrowsingInternal = q.startsWith(INTERNAL_SCHEME_PREFIX);
    const matches: { kind: 'bookmark' | 'history'; title: string; url: string; badge: string }[] = [];
    const seen = new Set<string>();
    for (const bm of bookmarks) {
      if (q && !isBrowsingInternal && !bm.title.toLowerCase().includes(q) && !bm.url.toLowerCase().includes(q)) {
        continue;
      }
      if (!q || isBrowsingInternal) continue;
      seen.add(bm.url);
      matches.push({ kind: 'bookmark', title: bm.title, url: bm.url, badge: 'Bookmark' });
      if (matches.length >= 3) break;
    }
    const sortedHistory = [...historyEntries].sort((a, b) => b.visitedAt - a.visitedAt);
    for (const h of sortedHistory) {
      if (seen.has(h.url)) continue;
      if (q && !isBrowsingInternal && !h.title.toLowerCase().includes(q) && !h.url.toLowerCase().includes(q)) {
        continue;
      }
      seen.add(h.url);
      matches.push({
        kind: 'history',
        title: h.title,
        url: h.url,
        badge: h.visitCount > 1 ? `History · ${h.visitCount}x` : 'History',
      });
      if (matches.length >= 6) break;
    }
    return matches;
  };

  const omniboxSuggestions = omniboxFocused ? buildHistorySuggestions(addressDraft) : [];
  const homeSuggestions = homeSearchFocused ? buildHistorySuggestions(homeQuery) : [];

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

  const normalizeShortcutInput = (raw: string): string => {
    const trimmed = raw.trim();
    if (!trimmed) return '';
    const lower = trimmed.toLowerCase();
    if (
      lower.startsWith('javascript:') ||
      lower.startsWith('vbscript:') ||
      lower.startsWith('data:') ||
      lower.startsWith('file:')
    ) {
      return '';
    }
    if (lower.startsWith('http://') || lower.startsWith('https://') || lower.startsWith('aurora://')) {
      return trimmed;
    }
    if (lower.startsWith('localhost') || lower.startsWith('127.0.0.1')) {
      return `http://${trimmed}`;
    }
    return `https://${trimmed}`;
  };

  const openShortcutModal = (index: number | null) => {
    setCustomizeOpen(false);
    setShortcutError('');
    if (index !== null && shortcuts[index]) {
      setEditingShortcutIndex(index);
      setNewShortcutTitle(shortcuts[index].title);
      setNewShortcutUrl(shortcuts[index].url);
    } else {
      setEditingShortcutIndex(null);
      setNewShortcutTitle('');
      setNewShortcutUrl('');
    }
    setAddShortcutOpen(true);
  };

  const closeShortcutModal = () => {
    setEditingShortcutIndex(null);
    setShortcutError('');
    setAddShortcutOpen(false);
  };

  const handleSaveShortcut = (e: React.FormEvent) => {
    e.preventDefault();
    if (editingShortcutIndex === null && shortcuts.length >= 12) return;
    const normalized = normalizeShortcutInput(newShortcutUrl);
    if (!normalized) {
      setShortcutError('Enter a valid website URL.');
      return;
    }
    const key = normalized.toLowerCase().replace(/\/+$/, '');
    const duplicate = shortcuts.some(
      (sc, idx) => idx !== editingShortcutIndex && sc.url.toLowerCase().replace(/\/+$/, '') === key
    );
    if (duplicate) {
      setShortcutError('A shortcut for this URL already exists.');
      return;
    }
    const title = newShortcutTitle.trim() || normalized.replace(/^https?:\/\//, '').split('/')[0];
    const subtitle = normalized.replace(/^https?:\/\//, '');
    if (editingShortcutIndex !== null) {
      setShortcuts((prev) =>
        prev.map((sc, idx) => (idx === editingShortcutIndex ? { title, url: normalized, subtitle } : sc))
      );
    } else {
      setShortcuts((prev) => [...prev, { title, url: normalized, subtitle }]);
    }
    setNewShortcutTitle('');
    setNewShortcutUrl('');
    closeShortcutModal();
  };

  const handleRemoveShortcut = (index: number) => {
    setShortcuts((prev) => prev.filter((_, idx) => idx !== index));
  };

  const renderViewportContent = () => {
    const url = activeTab?.url ?? internalUrl('start');
    const pageDarkSurface = darkMode || darkReaderActive;

    if (url === internalUrl('history')) {
      return (
        <HistoryViewModule
          entries={historyEntries}
          pageDarkSurface={pageDarkSurface}
          onNavigate={onNavigate}
          onNewTab={onNewTab}
          onRemoveEntry={onRemoveHistoryEntry}
          onClearHistory={onClearHistory}
        />
      );
    }

    if (url === internalUrl('site-data')) {
      return (
        <SiteDataViewModule
          tabs={tabs}
          historyEntries={historyEntries}
          bookmarks={bookmarks}
          pageDarkSurface={pageDarkSurface}
          onNavigate={onNavigate}
          onRemoveHistoryByHosts={onRemoveHistoryByHosts}
          onRemoveBookmarksByHosts={onRemoveBookmarksByHosts}
        />
      );
    }

    if (url === internalUrl('start')) {
      const handleHomeSearch = (e: React.FormEvent) => {
        e.preventDefault();
        if (!homeQuery.trim()) return;
        setHomeSearchFocused(false);
        onNavigate(normalizeUrl(homeQuery));
        setHomeQuery('');
      };

      const gradKey = (bgPreset in BG_PRESET_CLASSES ? bgPreset : 'default') as GradientPreset;
      const surfaceClass = activeBgImageUrl
        ? 'bg-slate-900 text-white'
        : pageDarkSurface
          ? BG_PRESET_CLASSES[gradKey].dark
          : BG_PRESET_CLASSES[gradKey].light;
      const isVivid = Boolean(activeBgImageUrl) || (bgPreset !== 'default' && bgPreset !== 'paper');

      return (
        <div
          className={`relative min-h-[440px] flex flex-col items-center justify-center p-8 overflow-hidden transition-colors duration-150 ${surfaceClass}`}
        >
          {activeBgImageUrl && (
            <>
              <img
                src={activeBgImageUrl}
                alt={activeBgLabel}
                referrerPolicy="no-referrer"
                className="pointer-events-none absolute inset-0 h-full w-full object-cover"
              />
              <div className="pointer-events-none absolute inset-0 bg-gradient-to-b from-black/20 via-black/35 to-black/50" />
            </>
          )}
          <div className="relative z-10 w-full max-w-2xl space-y-7">
            <div className="flex items-center justify-center gap-2.5">
              <h1 className="text-2xl font-bold tracking-tight">{APP_NAME}</h1>
            </div>

            <form onSubmit={handleHomeSearch} className="relative mx-auto max-w-xl">
              <div
                className={`flex h-12 items-center gap-3 rounded-full border px-4 shadow-token-soft focus-within:border-blue-600 ${
                  pageDarkSurface || isVivid
                    ? 'border-slate-700 bg-slate-900/90 text-slate-100'
                    : 'border-slate-200 bg-white text-slate-900'
                }`}
              >
                <Search className="h-4 w-4 shrink-0 text-ink-muted" />
                <input
                  type="text"
                  value={homeQuery}
                  onFocus={() => setHomeSearchFocused(true)}
                  onBlur={() => window.setTimeout(() => setHomeSearchFocused(false), 140)}
                  onChange={(e) => setHomeQuery(e.target.value)}
                  placeholder="Search or enter web address"
                  className="w-full bg-transparent text-sm outline-none placeholder:text-ink-muted"
                />
                <button
                  type="submit"
                  aria-label="Search"
                  className="flex h-8 w-8 shrink-0 items-center justify-center rounded-full btn-token-primary"
                >
                  <ArrowRight className="h-4 w-4" />
                </button>
              </div>

              {homeSearchFocused && (
                <div className="absolute left-0 right-0 top-14 z-20 rounded-xl border border-hairline bg-surface p-2 shadow-token-popup text-ink">
                  {homeSuggestions.length === 0 ? (
                    <p className="px-2.5 py-2 text-xs text-ink-muted">
                      No matching history yet.
                    </p>
                  ) : (
                    <div className="space-y-1">
                      {homeSuggestions.map((s) => (
                        <button
                          key={`${s.kind}-${s.url}`}
                          type="button"
                          onMouseDown={(ev) => {
                            ev.preventDefault();
                            onNavigate(s.url);
                            setHomeQuery('');
                            setHomeSearchFocused(false);
                          }}
                          className="w-full flex items-center gap-2 rounded-lg px-2.5 py-1.5 text-left hover:bg-subtle transition-colors"
                        >
                          <Search className="h-3.5 w-3.5 shrink-0 text-ink-muted" />
                          <span className="truncate text-xs font-medium text-ink">{s.title}</span>
                        </button>
                      ))}
                    </div>
                  )}
                  <div className="mt-1.5 flex items-center justify-between border-t border-hairline pt-1.5 px-2">
                    <button
                      type="button"
                      onMouseDown={(ev) => {
                        ev.preventDefault();
                        onNavigate(internalUrl('history'));
                        setHomeSearchFocused(false);
                      }}
                      className="text-token-xs font-semibold text-accent hover:underline"
                    >
                      View Full History
                    </button>
                    <button
                      type="button"
                      onMouseDown={(ev) => {
                        ev.preventDefault();
                        onClearHistory('all');
                        setHomeSearchFocused(false);
                      }}
                      className="text-token-xs font-semibold text-danger hover:underline"
                    >
                      Clear History
                    </button>
                  </div>
                </div>
              )}
            </form>

            <div className="grid grid-cols-2 sm:grid-cols-4 gap-3">
              {shortcuts.map((dest, idx) => (
                <div
                  key={`${dest.url}-${dest.title}-${idx}`}
                  title="Right-click to edit"
                  onContextMenu={(e) => {
                    e.preventDefault();
                    openShortcutModal(idx);
                  }}
                  className={`group relative rounded-xl border p-3.5 text-left transition-colors duration-150 ${
                    pageDarkSurface || isVivid
                      ? 'border-slate-700/80 bg-slate-900/75 text-slate-100 hover:border-blue-400/70'
                      : 'border-slate-200 bg-slate-50 text-slate-900 hover:border-blue-500/60 hover:bg-white'
                  }`}
                >
                  <button
                    type="button"
                    onClick={() => onNavigate(dest.url)}
                    className="w-full text-left focus-visible:outline-2 focus-visible:outline-blue-600"
                  >
                    <div className="flex items-center justify-between gap-2 pr-4">
                      <span className="text-xs font-semibold truncate">{dest.title}</span>
                      <Globe className="h-3.5 w-3.5 shrink-0 opacity-60 group-hover:text-blue-500 group-hover:opacity-100" />
                    </div>
                    <p className="mt-1 font-mono text-token-xs opacity-65 truncate">
                      {dest.url}
                    </p>
                  </button>
                  <button
                    type="button"
                    aria-label={`Remove ${dest.title}`}
                    title="Remove shortcut"
                    onClick={() => handleRemoveShortcut(idx)}
                    className="absolute right-1.5 top-1.5 rounded p-0.5 opacity-60 hover:opacity-100 hover:bg-black/10"
                  >
                    <Minus className="h-3 w-3" />
                  </button>
                </div>
              ))}
            </div>

            {shortcuts.length < 12 && (
              <div className="flex justify-center pt-1">
                <button
                  type="button"
                  onClick={() => openShortcutModal(null)}
                  className={`inline-flex items-center gap-1.5 rounded-full border px-4 py-1.5 text-xs font-semibold transition-colors ${
                    pageDarkSurface || isVivid
                      ? 'border-slate-700/80 bg-slate-900/80 text-slate-100 hover:border-blue-400/70'
                      : 'border-slate-200 bg-white text-slate-800 hover:border-blue-500/60 hover:bg-slate-50'
                  }`}
                >
                  <Plus className="h-3.5 w-3.5" />
                  <span>Add shortcut</span>
                </button>
              </div>
            )}
          </div>

          {/* Subtle bottom-left active wallpaper badge */}
          {activeBgImageUrl && (
            <div className="absolute left-4 bottom-4 z-10 inline-flex items-center gap-1.5 rounded-full border border-white/20 bg-black/40 px-2.5 py-1 text-[11px] font-medium text-white backdrop-blur-sm">
              <ImageIcon className="h-3 w-3" />
              <span>{activeBgLabel}</span>
            </div>
          )}

          {/* Floating Bottom-Right Minimal Icon-Only Customize Button */}
          <button
            type="button"
            title="Customize Home Page"
            aria-label="Customize Home Page"
            onClick={() => {
              setHistoryOpen(false);
              setMenuOpen(false);
              setTabGroupsOpen(false);
              setOpenPopupExtId(null);
              setAddShortcutOpen(false);
              setCustomizeOpen((prev) => !prev);
            }}
            className={`absolute right-4 bottom-4 z-10 inline-flex h-9 w-9 items-center justify-center rounded-full border transition-colors shrink-0 ${
              customizeOpen
                ? 'border-[var(--accent-primary)] btn-token-primary'
                : pageDarkSurface || isVivid
                  ? 'border-slate-700/80 bg-slate-900/90 text-slate-100 hover:border-blue-400/70'
                  : 'border-slate-200 bg-white text-slate-800 hover:border-blue-500/60 hover:bg-slate-50'
            }`}
          >
            <Palette className="h-4 w-4" />
          </button>
        </div>
      );
    }

    if (url === internalUrl('customize')) {
      return (
        <div
          className={`min-h-[440px] p-8 transition-colors duration-150 ${
            pageDarkSurface ? 'bg-page-dark' : 'bg-white text-slate-900'
          }`}
        >
          <div className="mx-auto max-w-3xl space-y-6">
            <div className="flex flex-wrap items-center justify-between gap-4 border-b border-hairline pb-4">
              <div>
                <h2 className="text-xl font-bold">Customize Home Page</h2>
                <p className="text-xs text-ink-secondary mt-0.5">
                  Configure browser appearance and wallpaper presets.
                </p>
              </div>
              <button
                type="button"
                onClick={() => onNavigate('aurora://start')}
                className="rounded-lg bg-blue-600 px-3.5 py-2 text-xs font-semibold text-white hover:bg-blue-700 transition-colors"
              >
                Open Home Page
              </button>
            </div>

            <div className="rounded-xl border border-hairline bg-chrome p-4 space-y-3">
              <div className="flex items-center justify-between">
                <div>
                  <h3 className="text-sm font-semibold text-ink">Browser Theme</h3>
                  <p className="text-xs text-ink-secondary">Switch between Light and Dark mode.</p>
                </div>
                <button
                  type="button"
                  onClick={onToggleDarkMode}
                  className="inline-flex items-center gap-1.5 rounded-lg border border-hairline bg-surface px-3 py-1.5 text-xs font-semibold text-ink hover:bg-subtle"
                >
                  {darkMode ? <Sun className="h-3.5 w-3.5" /> : <Moon className="h-3.5 w-3.5" />}
                  <span>{darkMode ? 'Dark' : 'Light'}</span>
                </button>
              </div>

              <div className="border-t border-hairline pt-3">
                <p className="text-xs font-semibold text-ink mb-2">Home Page Background & Wallpaper Library</p>
                {renderBackgroundPicker(false)}
              </div>
            </div>

            <div className="rounded-xl border border-blue-500/30 bg-blue-500/10 px-4 py-3 text-xs text-ink">
              Shortcuts are managed separately on the New Tab page using the{' '}
              <span className="font-semibold">Add shortcut</span> button or the remove icon on each tile.
            </div>
          </div>
        </div>
      );
    }

    if (url.includes('news.aurora.dev')) {
      return (
        <div
          className={`min-h-[440px] p-8 transition-colors duration-150 ${
            pageDarkSurface ? 'bg-page-dark' : 'bg-white text-slate-900'
          }`}
        >
          <div className="mx-auto max-w-3xl space-y-6">
            <div className="flex flex-wrap items-center justify-between gap-4 border-b border-hairline pb-4">
              <div>
                <p className="text-xs text-ink-secondary">Aurora Daily · Tech Briefing</p>
                <h2 className="text-2xl font-bold">
                  Rust & Slint Native Desktop Rendering Benchmarks
                </h2>
              </div>
              <div className="text-xs font-medium tabular-nums text-ink-secondary">
                {adBlockActive
                  ? 'Aurora Shield: 2 ad frames blocked'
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
                    Enable Aurora Shield AdBlocker in the extension toolbar to filter this node.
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
        name: 'Aurora Shield AdBlocker',
        version: '0.1.0',
        app_target: `v${APP_VERSION}`,
        permissions: ['declarativeNetRequest', 'storage', 'activeTab'],
        cef_flags: ['--disable-extensions', '--disable-component-extensions-with-background-pages'],
      };
      return (
        <div
          className={`min-h-[440px] p-8 transition-colors duration-150 ${
            pageDarkSurface ? 'bg-page-dark' : 'bg-white text-slate-900'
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
          pageDarkSurface ? 'bg-page-dark' : 'bg-white text-slate-900'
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
            onClick={() => onNavigate('aurora://start')}
            className="rounded-lg border border-hairline px-4 py-2 text-xs font-semibold hover:bg-subtle transition-colors"
          >
            Return to Aurora Start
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
          {(activeTab?.url ?? internalUrl('start')) !== internalUrl('start') && (
            <button
              type="button"
              onClick={() => setDevToolsOpen((prev) => !prev)}
              className={`inline-flex items-center gap-2 rounded-lg border px-3 py-2 text-xs font-semibold transition-colors whitespace-nowrap shrink-0 ${
                devToolsOpen
                  ? 'border-[var(--accent-primary)] btn-token-primary'
                  : 'border-hairline bg-surface text-ink hover:bg-subtle'
              }`}
            >
              <Code2 className="h-3.5 w-3.5" />
              <span>{devToolsOpen ? 'Hide Inspector' : 'CEF Inspector'}</span>
            </button>
          )}
        </div>
      </div>

      {/* Simulated Slint + Chromium Desktop Window */}
      <SurfacePanel
        radius={windowPreset === 'max' ? 'none' : 'window'}
        className={`overflow-hidden mx-auto transition-all duration-150 ${
          windowPreset === 'compact'
            ? 'max-w-3xl'
            : windowPreset === 'default'
              ? 'max-w-6xl'
              : 'w-full'
        }`}
      >
        {/* Simulated Window Tab Strip (mirrors rust-windows/ui/app.slint) */}
        <div className="relative flex items-center justify-between gap-2 bg-chrome px-3 pt-2 pb-1.5">
          <div className="flex min-w-0 flex-1 items-center gap-1.5">
            <TabGroupSwitcher
              tabs={tabs}
              groups={tabGroups}
              activeGroupId={activeGroupId}
              activeTab={activeTab}
              visibleTabCount={visibleTabs.length}
              ungroupedCount={ungroupedCount}
              isOpen={tabGroupsOpen}
              dragTabId={draggingTabId}
              statusMessage={groupStatus}
              onToggleOpen={() => {
                setOpenPopupExtId(null);
                setHistoryOpen(false);
                setMenuOpen(false);
                setCustomizeOpen(false);
                setTabContextMenu(null);
                setTabGroupsOpen((prev) => !prev);
              }}
              onClose={() => setTabGroupsOpen(false)}
              onSelectGroup={onSelectActiveGroup}
              onCreateGroup={onCreateGroup}
              onRenameGroup={onRenameGroup}
              onSetGroupColor={onSetGroupColor}
              onMoveTabToGroup={onMoveTabToGroup}
              onNewTabInGroup={(gid) => onNewTab('aurora://start', 'New Tab', gid)}
              onUngroup={onUngroup}
              onCloseGroup={onCloseGroup}
              onAutoGroup={onAutoGroup}
              onDropTabOnGroup={(tid, gid) => {
                onMoveTabToGroup(tid, gid);
                setDraggingTabId(null);
                setDragOverTabId(null);
              }}
            />

            <div className="flex min-w-0 flex-1 items-center gap-1 overflow-x-auto">
              {visibleTabs.map((tab, visIdx) => {
                const active = tab.id === activeTab?.id;
                const grp = tab.groupId ? groupById.get(tab.groupId) : undefined;
                const showGroupDot = !isFocusedGroupMode && Boolean(grp);
                const isDragOver = dragOverTabId === tab.id && draggingTabId !== tab.id;
                return (
                  <div
                    key={tab.id}
                    draggable
                    onDragStart={(e) => {
                      setDraggingTabId(tab.id);
                      e.dataTransfer.effectAllowed = 'move';
                      e.dataTransfer.setData('text/aurora-tab-id', tab.id);
                    }}
                    onDragOver={(e) => {
                      if (!draggingTabId || draggingTabId === tab.id) return;
                      e.preventDefault();
                      e.dataTransfer.dropEffect = 'move';
                      setDragOverTabId(tab.id);
                    }}
                    onDragLeave={() => {
                      if (dragOverTabId === tab.id) setDragOverTabId(null);
                    }}
                    onDrop={(e) => {
                      e.preventDefault();
                      const srcId = e.dataTransfer.getData('text/aurora-tab-id') || draggingTabId;
                      setDragOverTabId(null);
                      setDraggingTabId(null);
                      if (srcId && srcId !== tab.id) {
                        onReorderTabInVisibleStrip(srcId, visIdx);
                      }
                    }}
                    onDragEnd={() => {
                      setDraggingTabId(null);
                      setDragOverTabId(null);
                    }}
                    onContextMenu={(e) => {
                      e.preventDefault();
                      setTabGroupsOpen(false);
                      setMenuOpen(false);
                      setHistoryOpen(false);
                      setOpenPopupExtId(null);
                      setTabContextMenu({ tabId: tab.id, x: e.clientX, y: e.clientY });
                    }}
                    className={`group flex h-8 items-center gap-2 rounded-full px-3 text-xs transition-colors shrink-0 select-none ${
                      tab.pinned ? 'w-11 justify-center' : 'max-w-[200px] min-w-[132px]'
                    } ${
                      active
                        ? 'bg-surface text-ink font-semibold'
                        : 'text-ink-secondary hover:bg-surface/60 hover:text-ink'
                    } ${
                      isDragOver ? 'ring-1 ring-[var(--accent-primary)]' : ''
                    } ${
                      draggingTabId === tab.id ? 'opacity-60' : ''
                    }`}
                  >
                    <button
                      type="button"
                      onClick={() => onSelectTab(tab.id)}
                      className="flex min-w-0 flex-1 items-center gap-1.5 text-left"
                    >
                      {showGroupDot && grp ? (
                        <span
                          className="h-2 w-2 shrink-0 rounded-full"
                          title={grp.title}
                          style={{ backgroundColor: islandColorVar(grp.color) }}
                        />
                      ) : (
                        <Globe className="h-3.5 w-3.5 shrink-0 text-accent" />
                      )}
                      {!tab.pinned && <span className="truncate">{tab.title}</span>}
                    </button>

                    {tab.pinned ? (
                      <button
                        type="button"
                        title="Unpin tab"
                        aria-label={`Unpin ${tab.title}`}
                        onClick={() => onTogglePinTab(tab.id)}
                        className="rounded p-0.5 text-accent hover:bg-subtle transition-colors shrink-0"
                      >
                        <Pin className="h-3 w-3 fill-current" />
                      </button>
                    ) : (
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
                onClick={() => onNewTab('aurora://start', 'New Tab')}
              >
                <Plus className="h-4 w-4" />
              </IconActionButton>
            </div>
          </div>

          <div className="flex items-center gap-2 shrink-0 pr-1">
            {toastMessage && (
              <div
                role="status"
                aria-live="polite"
                className="hidden md:inline-flex items-center rounded-md border border-hairline bg-surface px-2.5 py-1 text-token-xs font-medium text-ink max-w-[260px] truncate"
              >
                {toastMessage}
              </div>
            )}
            <span className="hidden sm:inline text-token-xs font-mono text-ink-muted tabular-nums shrink-0">
              Slint Window · v{APP_VERSION}
            </span>
          </div>
        </div>

        {/* Tab Context Menu */}
        {tabContextMenu && (() => {
          const ctxTab = tabs.find((t) => t.id === tabContextMenu.tabId);
          if (!ctxTab) return null;
          return (
            <>
              <div
                className="fixed inset-0 z-40"
                onClick={() => setTabContextMenu(null)}
                onContextMenu={(e) => {
                  e.preventDefault();
                  setTabContextMenu(null);
                }}
              />
              <div
                role="menu"
                style={{
                  position: 'fixed',
                  left: Math.min(tabContextMenu.x, window.innerWidth - 220),
                  top: Math.min(tabContextMenu.y, window.innerHeight - 260),
                }}
                className="z-50 w-52 rounded-xl border border-hairline bg-surface p-1.5 shadow-token-popup space-y-0.5 text-xs"
              >
                <button
                  type="button"
                  onClick={() => {
                    onTogglePinTab(ctxTab.id);
                    setTabContextMenu(null);
                  }}
                  className="flex w-full items-center justify-between rounded-lg px-2.5 py-1.5 text-ink hover:bg-subtle"
                >
                  <span>{ctxTab.pinned ? 'Unpin Tab' : 'Pin Tab'}</span>
                </button>
                {!ctxTab.pinned && (
                  <>
                    <div className="my-1 border-t border-hairline" />
                    <p className="px-2.5 py-0.5 text-token-2xs font-semibold text-ink-muted">
                      Move to Group
                    </p>
                    {tabGroups.length === 0 ? (
                      <button
                        type="button"
                        onClick={() => {
                          setTabContextMenu(null);
                          setTabGroupsOpen(true);
                        }}
                        className="flex w-full items-center rounded-lg px-2.5 py-1.5 text-ink-secondary hover:bg-subtle hover:text-ink"
                      >
                        Create New Group...
                      </button>
                    ) : (
                      tabGroups.map((grp) => (
                        <button
                          key={grp.id}
                          type="button"
                          onClick={() => {
                            onMoveTabToGroup(ctxTab.id, grp.id);
                            setTabContextMenu(null);
                          }}
                          className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-ink hover:bg-subtle"
                        >
                          <span
                            className="h-2 w-2 shrink-0 rounded-full"
                            style={{ backgroundColor: islandColorVar(grp.color) }}
                          />
                          <span className="min-w-0 flex-1 truncate text-left">{grp.title}</span>
                          {ctxTab.groupId === grp.id && <Check className="h-3 w-3 text-accent" />}
                        </button>
                      ))
                    )}
                    {ctxTab.groupId && (
                      <button
                        type="button"
                        onClick={() => {
                          onMoveTabToGroup(ctxTab.id, null);
                          setTabContextMenu(null);
                        }}
                        className="flex w-full items-center rounded-lg px-2.5 py-1.5 text-ink-secondary hover:bg-subtle hover:text-ink"
                      >
                        Remove from Group
                      </button>
                    )}
                  </>
                )}
                {tabs.length > 1 && (
                  <>
                    <div className="my-1 border-t border-hairline" />
                    <button
                      type="button"
                      onClick={() => {
                        onCloseTab(ctxTab.id);
                        setTabContextMenu(null);
                      }}
                      className="flex w-full items-center rounded-lg px-2.5 py-1.5 text-danger hover:bg-[var(--danger-soft)]"
                    >
                      Close Tab
                    </button>
                  </>
                )}
              </div>
            </>
          );
        })()}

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
              <RotateCw className={`h-4 w-4 ${activeTab?.loading ? 'animate-spin' : ''}`} />
            </IconActionButton>
          </div>

          <form onSubmit={handleAddressSubmit} className="relative min-w-[200px] flex-1">
            <div className="url-bar-token flex h-8 items-center gap-2 rounded-full px-3">
              <input
                type="text"
                aria-label="Omnibox URL input"
                value={addressDraft}
                onFocus={() => setOmniboxFocused(true)}
                onBlur={() => window.setTimeout(() => setOmniboxFocused(false), 140)}
                onChange={(e) => setAddressDraft(e.target.value)}
                className="w-full bg-transparent font-mono text-xs text-ink outline-none"
                placeholder="Search or enter web address"
              />
              <IconActionButton
                label="History"
                active={activeTab?.url === internalUrl('history')}
                onClick={() => onNavigate(internalUrl('history'))}
              >
                <Clock className="h-3.5 w-3.5" />
              </IconActionButton>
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

            {omniboxFocused && omniboxSuggestions.length > 0 && (
              <div className="absolute left-0 right-0 top-9 z-30 rounded-xl border border-hairline bg-surface p-2 shadow-token-popup">
                <div className="space-y-1">
                  {omniboxSuggestions.map((s) => (
                    <button
                      key={`omni-${s.kind}-${s.url}`}
                      type="button"
                      onMouseDown={(ev) => {
                        ev.preventDefault();
                        onNavigate(s.url);
                        setOmniboxFocused(false);
                      }}
                      className="w-full flex items-center gap-2 rounded-lg px-2.5 py-1.5 text-left hover:bg-subtle transition-colors"
                    >
                      <Search className="h-3.5 w-3.5 shrink-0 text-ink-muted" />
                      <span className="truncate text-xs font-medium text-ink">{s.title}</span>
                    </button>
                  ))}
                </div>
                <div className="mt-1.5 flex items-center justify-between border-t border-hairline pt-1.5 px-2">
                  <button
                    type="button"
                    onMouseDown={(ev) => {
                      ev.preventDefault();
                      onNavigate(internalUrl('history'));
                      setOmniboxFocused(false);
                    }}
                    className="text-token-xs font-semibold text-accent hover:underline"
                  >
                    Open Full History
                  </button>
                  <button
                    type="button"
                    onMouseDown={(ev) => {
                      ev.preventDefault();
                      onClearHistory('all');
                      setOmniboxFocused(false);
                    }}
                    className="text-token-xs font-semibold text-danger hover:underline"
                  >
                    Clear History
                  </button>
                </div>
              </div>
            )}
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
                  onClick={() => {
                    setHistoryOpen(false);
                    setCustomizeOpen(false);
                    setMenuOpen(false);
                    setTabGroupsOpen(false);
                    setOpenPopupExtId((curr) => (curr === ext.id ? null : ext.id));
                  }}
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
            <IconActionButton
              label="History"
              active={historyOpen || activeTab?.url === internalUrl('history')}
              onClick={() => {
                setOpenPopupExtId(null);
                setCustomizeOpen(false);
                setMenuOpen(false);
                setTabGroupsOpen(false);
                setHistoryOpen((prev) => !prev);
              }}
            >
              <Clock className="h-4 w-4" />
            </IconActionButton>
            <IconActionButton
              label="Browser Menu"
              active={menuOpen}
              onClick={() => {
                setOpenPopupExtId(null);
                setHistoryOpen(false);
                setCustomizeOpen(false);
                setAddShortcutOpen(false);
                setTabGroupsOpen(false);
                setMenuOpen((prev) => !prev);
              }}
            >
              <MoreVertical className="h-4 w-4" />
            </IconActionButton>
          </div>

          {/* Click-outside backdrop to dismiss open popovers */}
          {(customizeOpen || addShortcutOpen || historyOpen || menuOpen || tabGroupsOpen || openPopupExtId !== null) && (
            <div
              className="fixed inset-0 z-10"
              onClick={() => {
                setCustomizeOpen(false);
                setAddShortcutOpen(false);
                setHistoryOpen(false);
                setMenuOpen(false);
                setTabGroupsOpen(false);
                setOpenPopupExtId(null);
              }}
            />
          )}

          {/* Toolbar History Quick Popover */}
          {historyOpen && (
            <div className="absolute right-20 top-12 z-20 w-80 max-h-[400px] overflow-y-auto rounded-xl border border-hairline bg-surface p-3.5 shadow-token-popup space-y-2.5">
              <div className="flex items-center justify-between gap-2 border-b border-hairline pb-2">
                <div className="flex items-center gap-2">
                  <Clock className="h-4 w-4 text-blue-600" />
                  <h3 className="text-xs font-semibold text-ink">
                    Recent History ({historyEntries.length})
                  </h3>
                </div>
                <button
                  type="button"
                  onClick={() => {
                    onNavigate(internalUrl('history'));
                    setHistoryOpen(false);
                  }}
                  className="text-token-xs font-semibold text-accent hover:underline"
                >
                  Manage All
                </button>
              </div>
              {historyEntries.length === 0 ? (
                <p className="py-3 text-center text-xs text-ink-muted">No browsing history yet.</p>
              ) : (
                <div className="max-h-52 overflow-y-auto space-y-1">
                  {historyEntries.slice(0, 8).map((entry) => (
                    <div
                      key={entry.id}
                      className="flex items-center justify-between gap-1 rounded-lg px-2 py-1.5 hover:bg-subtle transition-colors"
                    >
                      <button
                        type="button"
                        onClick={() => {
                          onNavigate(entry.url);
                          setHistoryOpen(false);
                        }}
                        className="min-w-0 flex-1 text-left"
                      >
                        <p className="truncate text-xs font-medium text-ink">{entry.title}</p>
                        <p className="truncate font-mono text-token-2xs text-ink-muted">{entry.url}</p>
                      </button>
                      <button
                        type="button"
                        aria-label={`Remove ${entry.title}`}
                        onClick={() => onRemoveHistoryEntry(entry.id)}
                        className="rounded p-1 text-ink-muted hover:text-red-500 shrink-0"
                      >
                        <Trash2 className="h-3 w-3" />
                      </button>
                    </div>
                  ))}
                </div>
              )}
              <div className="flex items-center justify-between border-t border-hairline pt-2">
                <button
                  type="button"
                  onClick={() => {
                    onClearHistory('24h');
                    setHistoryOpen(false);
                  }}
                  className="rounded-md border border-hairline px-2 py-1 text-token-xs font-medium text-ink hover:bg-subtle"
                >
                  Clear 24h
                </button>
                <button
                  type="button"
                  onClick={() => {
                    onNavigate(internalUrl('history'));
                    setHistoryOpen(false);
                  }}
                  className="rounded-md btn-token-danger px-2.5 py-1 text-token-xs font-semibold"
                >
                  Clear Data...
                </button>
              </div>
            </div>
          )}

          {/* Toolbar popovers continue below; Customize & Add Shortcut modals render inside viewport */}

          {/* 3-Dot Menu with Bookmarks */}
          {menuOpen && (
            <div className="absolute right-3 top-12 z-20 w-72 rounded-xl border border-hairline bg-surface p-3 shadow-token-popup space-y-2">
              <button
                type="button"
                onClick={() => {
                  onNewTab('aurora://start', 'New Tab');
                  setMenuOpen(false);
                }}
                className="w-full flex items-center justify-between rounded-lg px-2.5 py-1.5 text-xs font-medium text-ink hover:bg-subtle transition-colors"
              >
                <span>New Tab</span>
                <span className="text-token-xs text-ink-muted">Ctrl+T</span>
              </button>
              <button
                type="button"
                onClick={() => {
                  onToggleBookmark();
                  setMenuOpen(false);
                }}
                className="w-full flex items-center justify-between rounded-lg px-2.5 py-1.5 text-xs font-medium text-ink hover:bg-subtle transition-colors"
              >
                <span>{isBookmarked ? 'Remove Bookmark' : 'Bookmark This Page'}</span>
                <Bookmark className="h-3.5 w-3.5" fill={isBookmarked ? 'currentColor' : 'none'} />
              </button>
              <div className="border-t border-hairline pt-2 space-y-1">
                <p className="px-2.5 text-token-xs font-semibold text-ink-secondary">
                  Bookmarks ({bookmarks.length})
                </p>
                {bookmarks.length === 0 ? (
                  <p className="px-2.5 py-1 text-token-xs text-ink-muted">
                    No bookmarks saved yet.
                  </p>
                ) : (
                  <div className="max-h-36 overflow-y-auto space-y-1">
                    {bookmarks.map((bm) => (
                      <div
                        key={bm.url}
                        className="flex items-center justify-between gap-1 rounded-lg px-2 py-1 hover:bg-subtle transition-colors"
                      >
                        <button
                          type="button"
                          onClick={() => {
                            onNavigate(bm.url);
                            setMenuOpen(false);
                          }}
                          className="min-w-0 flex-1 truncate text-left text-xs text-ink"
                        >
                          {bm.title}
                        </button>
                        <button
                          type="button"
                          title={`Remove ${bm.title}`}
                          aria-label={`Remove ${bm.title}`}
                          onClick={() => onRemoveBookmark(bm.url)}
                          className="rounded p-1 text-ink-muted hover:text-red-500 shrink-0"
                        >
                          <Trash2 className="h-3 w-3" />
                        </button>
                      </div>
                    ))}
                  </div>
                )}
              </div>
              <div className="border-t border-hairline pt-2 space-y-1">
                <div className="flex items-center justify-between rounded-lg bg-chrome px-2.5 py-1.5">
                  <span className="text-token-xs font-semibold text-ink-secondary">Window</span>
                  <div className="flex items-center gap-1">
                    {(['compact', 'default', 'max'] as const).map((preset) => (
                      <button
                        key={preset}
                        type="button"
                        onClick={() => {
                          setWindowPreset(preset);
                          setMenuOpen(false);
                        }}
                        className={`rounded px-2 py-0.5 text-token-xs font-medium capitalize transition-colors ${
                          windowPreset === preset
                            ? 'bg-blue-600 text-white'
                            : 'border border-hairline bg-surface text-ink hover:bg-subtle'
                        }`}
                      >
                        {preset}
                      </button>
                    ))}
                  </div>
                </div>
                <button
                  type="button"
                  onClick={() => {
                    onNavigate(internalUrl('site-data'));
                    setMenuOpen(false);
                  }}
                  className="w-full flex items-center justify-between rounded-lg px-2.5 py-1.5 text-xs font-medium text-ink hover:bg-subtle transition-colors"
                >
                  <span>Site Data &amp; Cookies</span>
                  <ShieldCheck className="h-3.5 w-3.5 text-ink-muted" />
                </button>
              </div>
            </div>
          )}

          {/* Extension Popup Surface */}
          {activePopupExt && (
            <div className="absolute right-3 top-12 z-20 w-72 rounded-xl border border-hairline bg-surface p-4 shadow-token-popup">
              <div className="flex items-start justify-between gap-2">
                <div>
                  <h3 className="text-sm font-semibold text-ink">
                    {activePopupExt.manifest.name}
                  </h3>
                  <p className="text-token-xs font-mono text-ink-muted">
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
                  className="text-xs font-medium text-accent hover:underline"
                >
                  Close Popup
                </button>
              </div>
            </div>
          )}
        </div>

        {/* Simulated Web Content + Optional CEF Inspector Split */}
        <div className="grid grid-cols-1 lg:grid-cols-12">
          <div className={`relative ${devToolsOpen ? 'lg:col-span-8' : 'lg:col-span-12'}`}>
            {renderViewportContent()}

            {/* Bottom-right Customize Home Page Modal (no search engine selector) */}
            {customizeOpen && (
              <div className="absolute right-4 bottom-14 z-20 w-[360px] max-w-[calc(100%-2rem)] rounded-xl border border-hairline bg-surface p-3.5 shadow-token-popup space-y-3">
                <div className="flex items-center justify-between gap-2 border-b border-hairline pb-2">
                  <div className="flex items-center gap-2">
                    <Palette className="h-4 w-4 text-blue-600" />
                    <h3 className="text-xs font-semibold text-ink">Customize Home Page</h3>
                  </div>
                  <div className="flex items-center gap-2">
                    <button
                      type="button"
                      onClick={() => {
                        onNavigate('aurora://customize');
                        setCustomizeOpen(false);
                      }}
                      className="text-token-xs font-semibold text-accent hover:underline"
                    >
                      Open Full Page
                    </button>
                    <button
                      type="button"
                      aria-label="Close Customize"
                      onClick={() => setCustomizeOpen(false)}
                      className="rounded p-0.5 text-ink-muted hover:bg-subtle hover:text-ink"
                    >
                      <X className="h-3.5 w-3.5" />
                    </button>
                  </div>
                </div>

                <div className="flex items-center justify-between rounded-lg bg-chrome px-2.5 py-2">
                  <span className="text-xs font-medium text-ink">Browser Theme</span>
                  <button
                    type="button"
                    onClick={onToggleDarkMode}
                    className="inline-flex items-center gap-1.5 rounded-md border border-hairline bg-surface px-2.5 py-1 text-token-xs font-semibold text-ink hover:bg-subtle"
                  >
                    {darkMode ? <Sun className="h-3 w-3" /> : <Moon className="h-3 w-3" />}
                    <span>{darkMode ? 'Dark' : 'Light'}</span>
                  </button>
                </div>

                {renderBackgroundPicker(true)}
              </div>
            )}

            {/* Dedicated Add / Edit Shortcut Modal (separate from Customize) */}
            {addShortcutOpen && (
              <div className="absolute inset-0 z-20 flex items-center justify-center bg-black/25 p-4">
                <div className="w-full max-w-sm rounded-xl border border-hairline bg-surface p-4 shadow-token-popup space-y-3">
                  <div className="flex items-center justify-between border-b border-hairline pb-2">
                    <h3 className="text-xs font-semibold text-ink">
                      {editingShortcutIndex !== null
                        ? 'Edit Shortcut'
                        : `Add Shortcut (${shortcuts.length}/12)`}
                    </h3>
                    <button
                      type="button"
                      aria-label="Close Shortcut Modal"
                      onClick={closeShortcutModal}
                      className="rounded p-0.5 text-ink-muted hover:bg-subtle hover:text-ink"
                    >
                      <X className="h-3.5 w-3.5" />
                    </button>
                  </div>

                  <form onSubmit={handleSaveShortcut} className="space-y-2.5">
                    <div className="space-y-1">
                      <label className="text-token-xs font-semibold text-ink-secondary">Name</label>
                      <input
                        type="text"
                        value={newShortcutTitle}
                        onChange={(e) => setNewShortcutTitle(e.target.value)}
                        placeholder="e.g. YouTube"
                        className="w-full rounded-md border border-hairline bg-canvas px-2.5 py-1.5 text-xs text-ink outline-none focus:border-blue-600"
                      />
                    </div>
                    <div className="space-y-1">
                      <label className="text-token-xs font-semibold text-ink-secondary">URL</label>
                      <input
                        type="text"
                        value={newShortcutUrl}
                        onChange={(e) => {
                          setNewShortcutUrl(e.target.value);
                          if (shortcutError) setShortcutError('');
                        }}
                        placeholder="e.g. youtube.com"
                        className="w-full rounded-md border border-hairline bg-canvas px-2.5 py-1.5 font-mono text-xs text-ink outline-none focus:border-blue-600"
                      />
                    </div>
                    {shortcutError && (
                      <p className="text-token-xs font-medium text-red-500">{shortcutError}</p>
                    )}
                    <div className="flex items-center justify-between gap-2 pt-1">
                      {editingShortcutIndex !== null ? (
                        <button
                          type="button"
                          onClick={() => {
                            handleRemoveShortcut(editingShortcutIndex);
                            closeShortcutModal();
                          }}
                          className="inline-flex items-center gap-1 rounded-md border border-hairline bg-chrome px-2.5 py-1 text-xs font-medium text-red-500 hover:bg-subtle"
                        >
                          <Trash2 className="h-3 w-3" />
                          <span>Remove</span>
                        </button>
                      ) : (
                        <button
                          type="button"
                          onClick={() => {
                            setShortcuts(DEFAULT_SIM_SHORTCUTS);
                            closeShortcutModal();
                          }}
                          className="inline-flex items-center gap-1 rounded-md border border-hairline bg-chrome px-2.5 py-1 text-xs font-medium text-ink hover:bg-subtle"
                        >
                          <RotateCcw className="h-3 w-3" />
                          <span>Restore Defaults</span>
                        </button>
                      )}
                      <div className="flex items-center gap-1.5">
                        <button
                          type="button"
                          onClick={closeShortcutModal}
                          className="rounded-md border border-hairline bg-surface px-2.5 py-1 text-xs font-medium text-ink hover:bg-subtle"
                        >
                          Cancel
                        </button>
                        <button
                          type="submit"
                          className="rounded-md bg-blue-600 px-3 py-1 text-xs font-semibold text-white hover:bg-blue-700"
                        >
                          {editingShortcutIndex !== null ? 'Save' : 'Add'}
                        </button>
                      </div>
                    </div>
                  </form>
                </div>
              </div>
            )}
          </div>

          {devToolsOpen && (activeTab?.url ?? internalUrl('start')) !== internalUrl('start') && (
            <aside className="border-t lg:border-t-0 lg:border-l border-hairline bg-chrome p-4 lg:col-span-4 space-y-4">
              <div className="flex items-center justify-between">
                <h3 className="text-xs font-semibold text-ink">
                  CEF Runtime & Extension Flags
                </h3>
                <span className="text-token-xs font-mono text-ink-muted">
                  Port 9222
                </span>
              </div>

              <div className="space-y-1.5">
                <p className="text-token-xs font-medium text-ink-secondary">
                  Generated Chromium Flags
                </p>
                <pre className="overflow-x-auto rounded-lg border border-hairline bg-surface p-2.5 font-mono text-token-xs text-ink">
                  {`--disable-extensions\n--disable-component-extensions-with-background-pages\n# Alloy ExtensionHost active: ${extensions
                    .filter((e) => e.enabled)
                    .map((e) => e.sourcePath)
                    .join(', ') || '(none)'}`}
                </pre>
              </div>

              <div className="space-y-1.5">
                <p className="text-token-xs font-medium text-ink-secondary">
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
