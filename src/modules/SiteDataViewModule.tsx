import React, { useMemo, useState } from 'react';
import {
  ChevronDown,
  ChevronRight,
  Clock,
  Cookie,
  Database,
  ExternalLink,
  Search,
  Settings2,
  ShieldCheck,
  Star,
  Trash2,
} from 'lucide-react';
import type { BookmarkEntry, BrowserTab, HistoryEntry } from '../registry/types';
import { internalUrl } from '../registry/version';

export type SiteDataFilterKey = 'all' | 'permissions' | 'history' | 'bookmarks' | 'open';
export type SiteDataSortKey = 'activity' | 'visits' | 'name';

export interface SiteDataBulkOptions {
  cookies: boolean;
  storage: boolean;
  history: boolean;
  permissions: boolean;
  bookmarks: boolean;
}

interface SitePermissionMap {
  [host: string]: {
    permissions?: number;
    cookies?: boolean;
    storage?: boolean;
  };
}

interface SiteDataViewModuleProps {
  tabs: BrowserTab[];
  historyEntries: HistoryEntry[];
  bookmarks: BookmarkEntry[];
  pageDarkSurface: boolean;
  onNavigate: (url: string) => void;
  onRemoveHistoryByHosts: (hosts: string[]) => number;
  onRemoveBookmarksByHosts: (hosts: string[]) => number;
}

const STORAGE_KEY = 'kestrel.sim.site_data_meta.v1';

function normalizeSiteHost(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed || trimmed.includes('*') || /[\s\\"\x00-\x1f]/.test(trimmed)) {
    return null;
  }
  let candidate = trimmed;
  if (/^[a-zA-Z][a-zA-Z0-9+.-]*:\/\//.test(candidate)) {
    if (!/^https?:\/\//i.test(candidate)) return null;
  } else {
    if (/^(about|data|blob|file|javascript|mailto|tel|chrome|edge|kestrel):/i.test(candidate)) {
      return null;
    }
    candidate = `https://${candidate}`;
  }
  try {
    const u = new URL(candidate);
    const host = u.hostname.replace(/\.$/, '').toLowerCase();
    if (!host || host.length > 253) return null;
    return host;
  } catch {
    return null;
  }
}

function loadSimSiteMeta(): SitePermissionMap {
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw) as unknown;
    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
      return parsed as SitePermissionMap;
    }
  } catch {
    // ignore invalid localStorage data
  }
  return {};
}

function saveSimSiteMeta(meta: SitePermissionMap): void {
  try {
    window.localStorage.setItem(STORAGE_KEY, JSON.stringify(meta));
  } catch {
    // ignore storage quota errors
  }
}

function formatRelTime(ts: number): string {
  if (!ts) return '';
  const diff = Math.max(0, Math.floor((Date.now() - ts) / 1000));
  if (diff < 60) return 'just now';
  if (diff < 3600) return `${Math.floor(diff / 60)}m ago`;
  if (diff < 86400) return `${Math.floor(diff / 3600)}h ago`;
  return `${Math.floor(diff / 86400)}d ago`;
}

export function SiteDataViewModule({
  tabs,
  historyEntries,
  bookmarks,
  pageDarkSurface,
  onNavigate,
  onRemoveHistoryByHosts,
  onRemoveBookmarksByHosts,
}: SiteDataViewModuleProps) {
  const [metaMap, setMetaMap] = useState<SitePermissionMap>(() => {
    const initial = loadSimSiteMeta();
    return initial;
  });
  const [searchQuery, setSearchQuery] = useState('');
  const [filter, setFilter] = useState<SiteDataFilterKey>('all');
  const [sort, setSort] = useState<SiteDataSortKey>('activity');
  const [customDomain, setCustomDomain] = useState('');
  const [selected, setSelected] = useState<Set<string>>(() => new Set());
  const [expanded, setExpanded] = useState<Set<string>>(() => new Set());
  const [statusBanner, setStatusBanner] = useState('');
  const [opts, setOpts] = useState<SiteDataBulkOptions>({
    cookies: true,
    storage: true,
    history: true,
    permissions: true,
    bookmarks: false,
  });

  const rows = useMemo(() => {
    interface Agg {
      host: string;
      historyCount: number;
      visitCount: number;
      bookmarkCount: number;
      permissionCount: number;
      hasCookies: boolean;
      hasStorage: boolean;
      isOpen: boolean;
      lastActive: number;
    }
    const map = new Map<string, Agg>();
    const ensure = (host: string): Agg => {
      let row = map.get(host);
      if (!row) {
        const stored = metaMap[host];
        row = {
          host,
          historyCount: 0,
          visitCount: 0,
          bookmarkCount: 0,
          permissionCount: stored?.permissions ?? 0,
          hasCookies: stored?.cookies ?? true,
          hasStorage: stored?.storage ?? true,
          isOpen: false,
          lastActive: 0,
        };
        map.set(host, row);
      }
      return row;
    };

    for (const h of historyEntries) {
      const host = normalizeSiteHost(h.url);
      if (!host) continue;
      const r = ensure(host);
      r.historyCount += 1;
      r.visitCount += h.visitCount;
      if (h.visitedAt > r.lastActive) r.lastActive = h.visitedAt;
    }
    for (const b of bookmarks) {
      const host = normalizeSiteHost(b.url);
      if (!host) continue;
      const r = ensure(host);
      r.bookmarkCount += 1;
    }
    for (const t of tabs) {
      if (t.url.startsWith(internalUrl('')) || t.url.startsWith('about:')) continue;
      const host = normalizeSiteHost(t.url);
      if (!host) continue;
      ensure(host).isOpen = true;
    }
    for (const [host, st] of Object.entries(metaMap)) {
      if (st.permissions && st.permissions > 0) {
        const r = ensure(host);
        r.permissionCount = st.permissions;
      }
    }

    const q = searchQuery.trim().toLowerCase();
    const list = Array.from(map.values()).filter((r) => {
      if (q && !r.host.includes(q)) return false;
      switch (filter) {
        case 'permissions':
          return r.permissionCount > 0;
        case 'history':
          return r.historyCount > 0;
        case 'bookmarks':
          return r.bookmarkCount > 0;
        case 'open':
          return r.isOpen;
        default:
          return true;
      }
    });

    list.sort((a, b) => {
      if (sort === 'name') return a.host.localeCompare(b.host);
      if (sort === 'visits') {
        return b.visitCount - a.visitCount || b.lastActive - a.lastActive || a.host.localeCompare(b.host);
      }
      return b.lastActive - a.lastActive || Number(b.isOpen) - Number(a.isOpen) || a.host.localeCompare(b.host);
    });
    return { total: map.size, items: list };
  }, [bookmarks, filter, historyEntries, metaMap, searchQuery, sort, tabs]);

  const activeSelected = useMemo(
    () => Array.from(selected).filter((h) => rows.items.some((r) => r.host === h)),
    [rows.items, selected],
  );

  const applyDelete = (
    rawHosts: string[],
    cats: SiteDataBulkOptions,
  ) => {
    const valid = Array.from(
      new Set(rawHosts.map((h) => normalizeSiteHost(h)).filter((h): h is string => Boolean(h))),
    );
    if (valid.length === 0) {
      setStatusBanner('Enter a valid domain name (no wildcards or internal URLs).');
      return;
    }

    const parts: string[] = [];
    if (cats.cookies || cats.storage || cats.permissions) {
      const next: SitePermissionMap = { ...metaMap };
      for (const h of valid) {
        const cur = next[h] ?? {};
        next[h] = {
          ...cur,
          cookies: cats.cookies ? false : cur.cookies,
          storage: cats.storage ? false : cur.storage,
          permissions: cats.permissions ? 0 : cur.permissions,
        };
      }
      setMetaMap(next);
      saveSimSiteMeta(next);
      if (cats.cookies) parts.push('cookies');
      if (cats.storage) parts.push('storage');
      if (cats.permissions) parts.push('permissions');
    }
    if (cats.history) {
      const n = onRemoveHistoryByHosts(valid);
      if (n > 0) parts.push(`${n} history`);
    }
    if (cats.bookmarks) {
      const n = onRemoveBookmarksByHosts(valid);
      if (n > 0) parts.push(`${n} bookmarks`);
    }

    const target = valid.length === 1 ? valid[0] : `${valid.length} sites`;
    setStatusBanner(
      parts.length > 0
        ? `Cleared ${parts.join(', ')} for ${target}.`
        : `No matching records removed for ${target}.`,
    );
  };

  const surfaceCls = pageDarkSurface
    ? 'bg-slate-950 text-slate-100'
    : 'bg-canvas text-ink';
  const cardCls = pageDarkSurface
    ? 'border-slate-800 bg-slate-900'
    : 'border-hairline bg-surface';

  const handleToggleSelect = (host: string) => {
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(host)) next.delete(host);
      else next.add(host);
      return next;
    });
  };

  const handleToggleExpand = (host: string) => {
    setExpanded((prev) => {
      const next = new Set(prev);
      if (next.has(host)) next.delete(host);
      else next.add(host);
      return next;
    });
  };

  const allSelected = rows.items.length > 0 && activeSelected.length === rows.items.length;

  return (
    <div className={`min-h-[440px] p-6 space-y-4 ${surfaceCls}`}>
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h2 className="text-lg font-bold tracking-tight">Site Data &amp; Cookies</h2>
          <p className="text-xs text-ink-secondary">
            {rows.total} {rows.total === 1 ? 'site tracked' : 'sites tracked'}
            {activeSelected.length > 0 ? ` · ${activeSelected.length} selected` : ''}
          </p>
        </div>
        <div className={`flex h-9 w-64 items-center gap-2 rounded-full border px-3 ${cardCls}`}>
          <Search className="h-3.5 w-3.5 text-ink-muted shrink-0" />
          <input
            type="text"
            value={searchQuery}
            onChange={(e) => setSearchQuery(e.target.value)}
            placeholder="Search sites..."
            className="w-full bg-transparent text-xs outline-none placeholder:text-ink-muted"
          />
        </div>
      </div>

      {statusBanner && (
        <div className="flex items-center justify-between rounded-lg border border-blue-500/30 bg-blue-500/10 px-3 py-2 text-xs font-medium text-blue-600 dark:text-blue-400">
          <span>{statusBanner}</span>
          <button
            type="button"
            onClick={() => setStatusBanner('')}
            className="text-token-xs underline opacity-80 hover:opacity-100"
          >
            Dismiss
          </button>
        </div>
      )}

      {/* Controls & Direct Domain Clear */}
      <div className={`rounded-xl border p-3.5 space-y-3 ${cardCls}`}>
        <div className="flex flex-wrap items-center justify-between gap-3">
          <p className="text-xs text-ink-secondary max-w-md">
            One-click remove clears cookies, storage, history &amp; permissions while keeping bookmarks safe unless selected.
          </p>
          <form
            onSubmit={(e) => {
              e.preventDefault();
              if (!customDomain.trim()) return;
              applyDelete([customDomain], {
                cookies: true,
                storage: true,
                history: false,
                permissions: false,
                bookmarks: false,
              });
              setCustomDomain('');
            }}
            className="flex items-center gap-2"
          >
            <input
              type="text"
              value={customDomain}
              onChange={(e) => setCustomDomain(e.target.value)}
              placeholder="Any domain (e.g. example.com)"
              className="h-8 w-52 rounded-lg border border-hairline bg-transparent px-2.5 text-xs outline-none focus:border-blue-500"
            />
            <button
              type="submit"
              disabled={!customDomain.trim()}
              className="h-8 rounded-lg btn-token-danger px-3 text-xs font-semibold disabled:opacity-40"
            >
              Clear Domain
            </button>
          </form>
        </div>

        <div className="flex flex-wrap items-center justify-between gap-2 border-t border-hairline pt-2.5">
          <div className="flex flex-wrap items-center gap-1.5">
            {([
              ['all', 'All'],
              ['permissions', 'Permissions'],
              ['history', 'History'],
              ['bookmarks', 'Bookmarks'],
              ['open', 'Open Tabs'],
            ] as const).map(([key, label]) => (
              <button
                key={key}
                type="button"
                onClick={() => setFilter(key)}
                className={`rounded-md px-2.5 py-1 text-xs font-medium transition-colors ${
                  filter === key
                    ? 'bg-blue-600 text-white'
                    : 'bg-subtle text-ink-secondary hover:text-ink'
                }`}
              >
                {label}
              </button>
            ))}
          </div>

          <div className="flex items-center gap-1.5">
            <span className="text-token-xs text-ink-muted">Sort:</span>
            {([
              ['activity', 'Activity'],
              ['visits', 'Visits'],
              ['name', 'A–Z'],
            ] as const).map(([key, label]) => (
              <button
                key={key}
                type="button"
                onClick={() => setSort(key)}
                className={`rounded-md px-2 py-1 text-token-xs font-medium ${
                  sort === key
                    ? 'bg-blue-600 text-white'
                    : 'bg-subtle text-ink-secondary hover:text-ink'
                }`}
              >
                {label}
              </button>
            ))}
            {rows.items.length > 0 && (
              <button
                type="button"
                onClick={() =>
                  setSelected(allSelected ? new Set() : new Set(rows.items.map((r) => r.host)))
                }
                className="ml-1 rounded-md border border-hairline px-2.5 py-1 text-token-xs font-semibold hover:bg-subtle"
              >
                {allSelected ? 'Deselect All' : 'Select All'}
              </button>
            )}
          </div>
        </div>
      </div>

      {/* Bulk Action Bar */}
      {activeSelected.length > 0 && (
        <div className={`rounded-xl border-2 border-blue-500 p-3 flex flex-wrap items-center justify-between gap-3 ${cardCls}`}>
          <div className="space-y-2">
            <p className="text-xs font-semibold">
              Remove data for {activeSelected.length}{' '}
              {activeSelected.length === 1 ? 'selected site' : 'selected sites'}
            </p>
            <div className="flex flex-wrap items-center gap-3">
              {([
                ['cookies', 'Cookies', false],
                ['storage', 'Storage', false],
                ['history', 'History', false],
                ['permissions', 'Permissions', false],
                ['bookmarks', 'Bookmarks', true],
              ] as const).map(([key, label, danger]) => (
                <label
                  key={key}
                  className={`flex items-center gap-1.5 text-xs cursor-pointer ${
                    danger && opts[key] ? 'text-red-500 font-semibold' : ''
                  }`}
                >
                  <input
                    type="checkbox"
                    checked={opts[key]}
                    onChange={() => setOpts((prev) => ({ ...prev, [key]: !prev[key] }))}
                    className="accent-blue-600"
                  />
                  {label}
                </label>
              ))}
            </div>
          </div>
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={() => setSelected(new Set())}
              className="rounded-lg border border-hairline px-3 py-1.5 text-xs font-medium hover:bg-subtle"
            >
              Cancel
            </button>
            <button
              type="button"
              disabled={!Object.values(opts).some(Boolean)}
              onClick={() => {
                applyDelete(activeSelected, opts);
                setSelected(new Set());
              }}
              className="flex items-center gap-1.5 rounded-lg btn-token-danger px-3 py-1.5 text-xs font-semibold disabled:opacity-40"
            >
              <Trash2 className="h-3.5 w-3.5" />
              Remove Selected
            </button>
          </div>
        </div>
      )}

      {/* Site Rows */}
      {rows.items.length === 0 ? (
        <div className={`rounded-xl border p-8 text-center space-y-1.5 ${cardCls}`}>
          <ShieldCheck className="mx-auto h-7 w-7 text-ink-muted" />
          <p className="text-sm font-semibold">No sites match your current filter.</p>
          <p className="text-xs text-ink-secondary">
            Visit websites or clear any domain directly above.
          </p>
        </div>
      ) : (
        <div className="space-y-2">
          {rows.items.map((item) => {
            const isSel = selected.has(item.host);
            const isExp = expanded.has(item.host);
            const summaryParts: string[] = [];
            if (item.visitCount > 0) summaryParts.push(`${item.visitCount} ${item.visitCount === 1 ? 'visit' : 'visits'}`);
            if (item.permissionCount > 0) summaryParts.push(`${item.permissionCount} permissions`);
            if (item.bookmarkCount > 0) summaryParts.push(`${item.bookmarkCount} ${item.bookmarkCount === 1 ? 'bookmark' : 'bookmarks'}`);
            if (item.isOpen) summaryParts.push('Open');
            const rel = formatRelTime(item.lastActive);
            if (rel) summaryParts.push(rel);
            const monogram = item.host.replace(/^www\./, '').charAt(0).toUpperCase() || 'S';

            return (
              <div
                key={item.host}
                className={`rounded-xl border transition-colors ${
                  isSel ? 'border-blue-500' : 'border-hairline'
                } ${pageDarkSurface ? 'bg-slate-900' : 'bg-surface'}`}
              >
                <div className="flex items-center justify-between gap-3 px-3.5 py-2.5">
                  <div className="flex min-w-0 items-center gap-3">
                    <input
                      type="checkbox"
                      aria-label={`Select ${item.host}`}
                      checked={isSel}
                      onChange={() => handleToggleSelect(item.host)}
                      className="h-4 w-4 accent-blue-600 shrink-0"
                    />
                    <div
                      className={`flex h-8 w-8 shrink-0 items-center justify-center rounded-lg text-xs font-bold ${
                        item.isOpen
                          ? 'bg-blue-500/15 text-blue-600 dark:text-blue-400'
                          : 'bg-subtle text-ink'
                      }`}
                    >
                      {monogram}
                    </div>
                    <div className="min-w-0">
                      <p className="truncate text-sm font-semibold">{item.host}</p>
                      <p className="truncate text-xs text-ink-secondary">
                        {summaryParts.length > 0 ? summaryParts.join(' · ') : 'Site data'}
                      </p>
                    </div>
                  </div>
                  <div className="flex items-center gap-1.5 shrink-0">
                    <button
                      type="button"
                      onClick={() => handleToggleExpand(item.host)}
                      className="flex items-center gap-1 rounded-lg border border-hairline px-2.5 py-1 text-xs font-medium hover:bg-subtle"
                    >
                      {isExp ? 'Hide' : 'Manage'}
                      {isExp ? <ChevronDown className="h-3.5 w-3.5" /> : <ChevronRight className="h-3.5 w-3.5" />}
                    </button>
                    <button
                      type="button"
                      onClick={() => {
                        applyDelete([item.host], {
                          cookies: true,
                          storage: true,
                          history: true,
                          permissions: true,
                          bookmarks: false,
                        });
                        setSelected((prev) => {
                          const next = new Set(prev);
                          next.delete(item.host);
                          return next;
                        });
                        setExpanded((prev) => {
                          const next = new Set(prev);
                          next.delete(item.host);
                          return next;
                        });
                      }}
                      className="flex items-center gap-1 rounded-lg px-2.5 py-1 text-xs font-semibold text-red-500 hover:bg-red-500/10"
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                      Remove
                    </button>
                  </div>
                </div>

                {isExp && (
                  <div className="border-t border-hairline px-3.5 py-2.5 space-y-1">
                    <div className="flex items-center justify-between pb-1">
                      <span className="text-token-xs font-semibold text-ink-muted">
                        Individual data categories for {item.host}
                      </span>
                      <button
                        type="button"
                        onClick={() => onNavigate(`https://${item.host}`)}
                        className="flex items-center gap-1 text-token-xs font-semibold text-blue-600 hover:underline"
                      >
                        Open Site <ExternalLink className="h-3 w-3" />
                      </button>
                    </div>

                    <div className="flex items-center justify-between rounded-lg px-2.5 py-1.5 hover:bg-subtle">
                      <div className="flex items-center gap-2.5">
                        <Cookie className="h-4 w-4 text-ink-secondary" />
                        <div>
                          <p className="text-xs font-semibold">Cookies</p>
                          <p className="text-token-xs text-ink-muted">
                            {item.hasCookies ? 'Active session & preference cookies' : 'Cleared in simulator'}
                          </p>
                        </div>
                      </div>
                      <button
                        type="button"
                        onClick={() =>
                          applyDelete([item.host], { cookies: true, storage: false, history: false, permissions: false, bookmarks: false })
                        }
                        className="text-xs font-medium text-ink hover:text-red-500"
                      >
                        Clear Cookies
                      </button>
                    </div>

                    <div className="flex items-center justify-between rounded-lg px-2.5 py-1.5 hover:bg-subtle">
                      <div className="flex items-center gap-2.5">
                        <Database className="h-4 w-4 text-ink-secondary" />
                        <div>
                          <p className="text-xs font-semibold">Site Storage &amp; Cache</p>
                          <p className="text-token-xs text-ink-muted">
                            {item.hasStorage ? 'localStorage, IndexedDB & Cache Storage' : 'Cleared in simulator'}
                          </p>
                        </div>
                      </div>
                      <button
                        type="button"
                        onClick={() =>
                          applyDelete([item.host], { cookies: false, storage: true, history: false, permissions: false, bookmarks: false })
                        }
                        className="text-xs font-medium text-ink hover:text-red-500"
                      >
                        Clear Storage
                      </button>
                    </div>

                    {item.historyCount > 0 && (
                      <div className="flex items-center justify-between rounded-lg px-2.5 py-1.5 hover:bg-subtle">
                        <div className="flex items-center gap-2.5">
                          <Clock className="h-4 w-4 text-ink-secondary" />
                          <div>
                            <p className="text-xs font-semibold">Browsing History</p>
                            <p className="text-token-xs text-ink-muted">
                              {item.historyCount} entries · {item.visitCount} visits
                            </p>
                          </div>
                        </div>
                        <button
                          type="button"
                          onClick={() =>
                            applyDelete([item.host], { cookies: false, storage: false, history: true, permissions: false, bookmarks: false })
                          }
                          className="text-xs font-medium text-ink hover:text-red-500"
                        >
                          Remove History
                        </button>
                      </div>
                    )}

                    {item.permissionCount > 0 && (
                      <div className="flex items-center justify-between rounded-lg px-2.5 py-1.5 hover:bg-subtle">
                        <div className="flex items-center gap-2.5">
                          <Settings2 className="h-4 w-4 text-ink-secondary" />
                          <div>
                            <p className="text-xs font-semibold">Site Permissions</p>
                            <p className="text-token-xs text-ink-muted">
                              {item.permissionCount} saved origin overrides
                            </p>
                          </div>
                        </div>
                        <button
                          type="button"
                          onClick={() =>
                            applyDelete([item.host], { cookies: false, storage: false, history: false, permissions: true, bookmarks: false })
                          }
                          className="text-xs font-medium text-ink hover:text-red-500"
                        >
                          Reset Rules
                        </button>
                      </div>
                    )}

                    {item.bookmarkCount > 0 && (
                      <div className="flex items-center justify-between rounded-lg px-2.5 py-1.5 hover:bg-subtle">
                        <div className="flex items-center gap-2.5">
                          <Star className="h-4 w-4 text-red-500" />
                          <div>
                            <p className="text-xs font-semibold">Bookmarks</p>
                            <p className="text-token-xs text-ink-muted">
                              {item.bookmarkCount} saved bookmarks
                            </p>
                          </div>
                        </div>
                        <button
                          type="button"
                          onClick={() =>
                            applyDelete([item.host], { cookies: false, storage: false, history: false, permissions: false, bookmarks: true })
                          }
                          className="text-xs font-semibold text-red-500 hover:underline"
                        >
                          Remove Bookmarks
                        </button>
                      </div>
                    )}
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}
