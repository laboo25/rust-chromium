import React, { useMemo, useState } from 'react';
import { Clock, ExternalLink, Search, Trash2 } from 'lucide-react';
import type { HistoryEntry } from '../registry/types';
import { ActionButton, StatusBadge } from '../components/ReusablePrimitives';
import { APP_NAME } from '../registry/version';

export type HistoryFilterKey = 'all' | 'today' | '24h' | '7d' | 'frequent';
export type ClearRangeKey = 'hour' | '24h' | '7d' | 'all' | 'filtered';

interface HistoryViewModuleProps {
  entries: HistoryEntry[];
  pageDarkSurface: boolean;
  onNavigate: (url: string) => void;
  onNewTab: (url: string, title?: string) => void;
  onRemoveEntry: (id: string) => void;
  onClearHistory: (
    range: ClearRangeKey,
    opts?: { query?: string; filter?: HistoryFilterKey; clearClosedTabs?: boolean },
  ) => void;
}

const FILTER_OPTIONS: { id: HistoryFilterKey; label: string }[] = [
  { id: 'all', label: 'All' },
  { id: 'today', label: 'Today' },
  { id: '24h', label: 'Last 24h' },
  { id: '7d', label: 'Last 7 Days' },
  { id: 'frequent', label: 'Most Visited' },
];

export function matchesHistoryEntry(
  entry: HistoryEntry,
  filter: HistoryFilterKey,
  query: string,
  nowMs: number,
): boolean {
  const q = query.trim().toLowerCase();
  if (
    q &&
    !entry.title.toLowerCase().includes(q) &&
    !entry.url.toLowerCase().includes(q)
  ) {
    return false;
  }
  const ageSec = Math.max(0, Math.floor((nowMs - entry.visitedAt) / 1000));
  switch (filter) {
    case 'today':
    case '24h':
      return ageSec <= 86_400;
    case '7d':
      return ageSec <= 7 * 86_400;
    default:
      return true;
  }
}

function getDomain(url: string): string {
  try {
    return new URL(url).hostname || url;
  } catch {
    return url;
  }
}

function formatRelTime(ts: number, nowMs: number): string {
  const diff = Math.max(0, Math.floor((nowMs - ts) / 1000));
  if (diff < 60) return 'Just now';
  if (diff < 3600) return `${Math.floor(diff / 60)}m ago`;
  if (diff < 86_400) return `${Math.floor(diff / 3600)}h ago`;
  return `${Math.floor(diff / 86_400)}d ago`;
}

export function HistoryViewModule({
  entries,
  pageDarkSurface,
  onNavigate,
  onNewTab,
  onRemoveEntry,
  onClearHistory,
}: HistoryViewModuleProps) {
  const [filter, setFilter] = useState<HistoryFilterKey>('all');
  const [query, setQuery] = useState('');
  const [clearModalOpen, setClearModalOpen] = useState(false);
  const [clearRange, setClearRange] = useState<Exclude<ClearRangeKey, 'filtered'>>('24h');
  const [alsoClearClosedTabs, setAlsoClearClosedTabs] = useState(false);

  const nowMs = Date.now();
  const filteredEntries = useMemo(() => {
    const list = entries.filter((e) => matchesHistoryEntry(e, filter, query, nowMs));
    if (filter === 'frequent') {
      return [...list].sort(
        (a, b) => b.visitCount - a.visitCount || b.visitedAt - a.visitedAt,
      );
    }
    return [...list].sort((a, b) => b.visitedAt - a.visitedAt);
  }, [entries, filter, query, nowMs]);

  return (
    <div
      className={`min-h-[440px] p-8 transition-colors duration-150 ${
        pageDarkSurface ? 'bg-page-dark' : 'bg-white text-slate-900'
      }`}
    >
      <div className="mx-auto max-w-4xl space-y-5">
        <div className="flex flex-wrap items-center justify-between gap-4 border-b border-hairline pb-4">
          <div className="flex items-center gap-3">
            <div className="flex h-10 w-10 items-center justify-center rounded-xl badge-token-accent">
              <Clock className="h-5 w-5" />
            </div>
            <div>
              <h2 className="text-xl font-bold">{APP_NAME} History</h2>
              <p className="text-xs text-ink-secondary">
                {filteredEntries.length} shown of {entries.length} recorded visits
              </p>
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            {(filter !== 'all' || query.trim() !== '') && filteredEntries.length > 0 && (
              <button
                type="button"
                onClick={() => onClearHistory('filtered', { query, filter })}
                className="rounded-lg border border-red-500/40 px-3 py-1.5 text-xs font-semibold text-danger hover:bg-red-500/10"
              >
                Clear Filtered ({filteredEntries.length})
              </button>
            )}
            <ActionButton variant="danger" size="md" onClick={() => setClearModalOpen(true)}>
              <Trash2 className="h-3.5 w-3.5" />
              <span>Clear Browsing Data...</span>
            </ActionButton>
          </div>
        </div>

        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex flex-wrap items-center gap-1.5">
            {FILTER_OPTIONS.map((opt) => (
              <button
                key={opt.id}
                type="button"
                onClick={() => setFilter(opt.id)}
                className={`px-3 py-1.5 text-xs font-semibold ${
                  filter === opt.id ? 'btn-token-primary' : 'btn-token-surface bg-chrome'
                }`}
              >
                {opt.label}
              </button>
            ))}
          </div>

          <div className="flex h-9 w-full sm:w-64 items-center gap-2 rounded-lg border border-hairline bg-canvas px-3 focus-within:border-[var(--accent-primary)]">
            <Search className="h-3.5 w-3.5 text-ink-muted shrink-0" />
            <input
              type="text"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="Search title, URL, or domain..."
              className="w-full bg-transparent text-xs text-ink outline-none placeholder:text-ink-muted"
            />
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-2 rounded-xl border border-hairline bg-chrome px-3.5 py-2.5">
          <span className="text-token-xs font-semibold text-ink-secondary">Quick Clear:</span>
          {(['hour', '24h', '7d', 'all'] as const).map((r) => (
            <button
              key={r}
              type="button"
              onClick={() => onClearHistory(r)}
              className="btn-token-surface px-2.5 py-1 text-token-xs font-medium hover:text-danger"
            >
              {r === 'hour'
                ? 'Last Hour'
                : r === '24h'
                  ? 'Last 24h'
                  : r === '7d'
                    ? 'Last 7 Days'
                    : 'Clear All History'}
            </button>
          ))}
        </div>

        {filteredEntries.length === 0 ? (
          <div className="rounded-xl border border-dashed border-hairline p-10 text-center text-xs text-ink-muted">
            No matching history items. Visit sites or clear the active filter to view history.
          </div>
        ) : (
          <div className="space-y-2">
            {filteredEntries.map((entry) => {
              const domain = getDomain(entry.url);
              return (
                <div
                  key={entry.id}
                  className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-hairline bg-chrome px-3.5 py-2.5"
                >
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-2">
                      <button
                        type="button"
                        onClick={() => onNavigate(entry.url)}
                        className="truncate text-left text-xs font-semibold text-ink hover:text-accent"
                      >
                        {entry.title}
                      </button>
                      <StatusBadge>{entry.visitCount}x</StatusBadge>
                    </div>
                    <p className="mt-0.5 truncate font-mono text-token-xs text-ink-muted">
                      {domain} · {entry.url}
                    </p>
                  </div>

                  <div className="flex items-center gap-1.5 shrink-0">
                    <span className="text-token-xs text-ink-secondary tabular-nums mr-1">
                      {formatRelTime(entry.visitedAt, nowMs)}
                    </span>
                    <ActionButton size="xs" onClick={() => setQuery(domain)}>
                      Site
                    </ActionButton>
                    <button
                      type="button"
                      onClick={() => onNewTab(entry.url, entry.title)}
                      title="Open in New Tab"
                      className="btn-token-surface p-1 text-ink-secondary hover:text-ink"
                    >
                      <ExternalLink className="h-3.5 w-3.5" />
                    </button>
                    <button
                      type="button"
                      onClick={() => onRemoveEntry(entry.id)}
                      aria-label={`Remove ${entry.title}`}
                      className="btn-token-surface p-1 text-ink-muted hover:text-danger"
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </button>
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </div>

      {clearModalOpen && (
        <div className="fixed inset-0 z-30 flex items-center justify-center bg-black/50 p-4">
          <div className="w-full max-w-md rounded-xl border border-hairline bg-surface p-5 shadow-token-popup space-y-4">
            <h3 className="text-sm font-bold text-ink">Clear Browsing Data</h3>
            <div className="space-y-1.5">
              <p className="text-token-xs font-semibold text-ink-secondary">Time range</p>
              <div className="grid grid-cols-2 gap-2">
                {(['hour', '24h', '7d', 'all'] as const).map((r) => (
                  <button
                    key={r}
                    type="button"
                    onClick={() => setClearRange(r)}
                    className={`px-3 py-1.5 text-xs font-semibold ${
                      clearRange === r ? 'btn-token-primary' : 'btn-token-surface bg-chrome'
                    }`}
                  >
                    {r === 'hour'
                      ? 'Last Hour'
                      : r === '24h'
                        ? 'Last 24 Hours'
                        : r === '7d'
                          ? 'Last 7 Days'
                          : 'All Time'}
                  </button>
                ))}
              </div>
            </div>
            <label className="flex items-center gap-2 text-xs text-ink">
              <input
                type="checkbox"
                checked={alsoClearClosedTabs}
                onChange={(e) => setAlsoClearClosedTabs(e.target.checked)}
              />
              <span>Also clear closed tabs history in active session</span>
            </label>
            <div className="flex justify-end gap-2 pt-1">
              <ActionButton size="sm" onClick={() => setClearModalOpen(false)}>
                Cancel
              </ActionButton>
              <ActionButton
                variant="danger"
                size="sm"
                onClick={() => {
                  onClearHistory(clearRange, { clearClosedTabs: alsoClearClosedTabs });
                  setClearModalOpen(false);
                }}
              >
                Clear Data
              </ActionButton>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
