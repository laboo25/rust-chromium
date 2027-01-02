import React, { useState } from 'react';
import {
  AppWindow,
  Check,
  ChevronDown,
  FolderPlus,
  Layers,
  Pencil,
  Plus,
  Sparkles,
  Trash2,
  Ungroup,
  X,
} from 'lucide-react';
import {
  type BrowserTab,
  type IslandColor,
  type TabGroup,
  UNGROUPED_FILTER_ID,
} from '../registry/types';

export const ISLAND_COLORS: readonly IslandColor[] = [
  'blue',
  'purple',
  'green',
  'amber',
  'rose',
  'teal',
  'slate',
] as const;

export function islandColorVar(color: IslandColor | string | null | undefined): string {
  switch (color) {
    case 'purple':
      return 'var(--island-purple)';
    case 'green':
      return 'var(--island-green)';
    case 'amber':
      return 'var(--island-amber)';
    case 'rose':
      return 'var(--island-rose)';
    case 'teal':
      return 'var(--island-teal)';
    case 'slate':
      return 'var(--island-slate)';
    default:
      return 'var(--island-blue)';
  }
}

export function islandTintVar(color: IslandColor | string | null | undefined): string {
  switch (color) {
    case 'purple':
      return 'var(--island-purple-tint)';
    case 'green':
      return 'var(--island-green-tint)';
    case 'amber':
      return 'var(--island-amber-tint)';
    case 'rose':
      return 'var(--island-rose-tint)';
    case 'teal':
      return 'var(--island-teal-tint)';
    case 'slate':
      return 'var(--island-slate-tint)';
    default:
      return 'var(--island-blue-tint)';
  }
}

interface ColorPickerRowProps {
  selected: IslandColor;
  onSelect: (color: IslandColor) => void;
}

function ColorPickerRow({ selected, onSelect }: ColorPickerRowProps) {
  return (
    <div className="flex items-center gap-1.5" role="radiogroup" aria-label="Group color">
      {ISLAND_COLORS.map((color) => {
        const isSelected = selected === color;
        return (
          <button
            key={color}
            type="button"
            role="radio"
            aria-checked={isSelected}
            aria-label={`Color ${color}`}
            title={color.charAt(0).toUpperCase() + color.slice(1)}
            onClick={() => onSelect(color)}
            className={`flex h-5 w-5 items-center justify-center rounded-full transition-transform ${
              isSelected ? 'scale-110 ring-2 ring-offset-1 ring-offset-[var(--bg-surface)]' : 'hover:scale-105'
            }`}
            style={{
              backgroundColor: islandColorVar(color),
              ...(isSelected ? { ['--tw-ring-color' as string]: islandColorVar(color) } : {}),
            }}
          >
            {isSelected && <Check className="h-2.5 w-2.5 text-white" strokeWidth={3} />}
          </button>
        );
      })}
    </div>
  );
}

interface TabGroupSwitcherProps {
  tabs: BrowserTab[];
  groups: TabGroup[];
  activeGroupId: string;
  activeTab: BrowserTab | undefined;
  visibleTabCount: number;
  ungroupedCount: number;
  isOpen: boolean;
  dragTabId: string | null;
  statusMessage: string;
  onToggleOpen: () => void;
  onClose: () => void;
  onSelectGroup: (groupId: string) => void;
  onCreateGroup: (title: string, color: IslandColor, includeCurrent: boolean) => void;
  onRenameGroup: (groupId: string, title: string) => void;
  onSetGroupColor: (groupId: string, color: IslandColor) => void;
  onMoveTabToGroup: (tabId: string, groupId: string | null) => void;
  onNewTabInGroup: (groupId: string) => void;
  onUngroup: (groupId: string) => void;
  onCloseGroup: (groupId: string) => void;
  onAutoGroup: () => void;
  onDropTabOnGroup: (tabId: string, groupId: string | null) => void;
}

export function TabGroupSwitcher({
  tabs,
  groups,
  activeGroupId,
  activeTab,
  visibleTabCount,
  ungroupedCount,
  isOpen,
  dragTabId,
  statusMessage,
  onToggleOpen,
  onClose,
  onSelectGroup,
  onCreateGroup,
  onRenameGroup,
  onSetGroupColor,
  onMoveTabToGroup,
  onNewTabInGroup,
  onUngroup,
  onCloseGroup,
  onAutoGroup,
  onDropTabOnGroup,
}: TabGroupSwitcherProps) {
  const [creating, setCreating] = useState(false);
  const [draftName, setDraftName] = useState('');
  const [draftColor, setDraftColor] = useState<IslandColor>('blue');
  const [includeCurrent, setIncludeCurrent] = useState(true);
  const [editingGroupId, setEditingGroupId] = useState<string | null>(null);
  const [editName, setEditName] = useState('');
  const [dragOverTarget, setDragOverTarget] = useState<string | null>(null);

  const selectedGroup = groups.find((g) => g.id === activeGroupId);
  const isAll = activeGroupId === '';
  const isUngrouped = activeGroupId === UNGROUPED_FILTER_ID;
  const switcherLabel = selectedGroup
    ? selectedGroup.title
    : isUngrouped
      ? 'Ungrouped'
      : 'All Tabs';
  const canGroupActiveTab = Boolean(activeTab && !activeTab.pinned);

  const handleCreateSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    const cleaned = draftName.trim();
    if (!cleaned) return;
    onCreateGroup(cleaned, draftColor, includeCurrent && canGroupActiveTab);
    setDraftName('');
    setDraftColor('blue');
    setCreating(false);
  };

  const startEditGroup = (group: TabGroup) => {
    setCreating(false);
    setEditingGroupId(group.id);
    setEditName(group.title);
  };

  const commitEditGroup = (groupId: string) => {
    const cleaned = editName.trim();
    if (cleaned) {
      onRenameGroup(groupId, cleaned);
    }
    setEditingGroupId(null);
  };

  const countForGroup = (groupId: string) =>
    tabs.filter((t) => !t.pinned && t.groupId === groupId).length;

  const handleDragOverRow = (e: React.DragEvent, targetId: string) => {
    if (!dragTabId) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = 'move';
    setDragOverTarget(targetId);
  };

  const handleDropRow = (e: React.DragEvent, groupId: string | null) => {
    e.preventDefault();
    const droppedId = e.dataTransfer.getData('text/aurora-tab-id') || dragTabId;
    setDragOverTarget(null);
    if (droppedId) {
      onDropTabOnGroup(droppedId, groupId);
    }
  };

  return (
    <div className="relative shrink-0">
      <button
        type="button"
        aria-haspopup="menu"
        aria-expanded={isOpen}
        title="Switch or manage Tab Groups"
        onClick={() => {
          setCreating(false);
          setEditingGroupId(null);
          onToggleOpen();
        }}
        onDragOver={(e) => {
          if (!dragTabId) return;
          e.preventDefault();
          setDragOverTarget('__switcher__');
          if (!isOpen) onToggleOpen();
        }}
        onDragLeave={() => {
          if (dragOverTarget === '__switcher__') setDragOverTarget(null);
        }}
        onDrop={(e) => {
          e.preventDefault();
          setDragOverTarget(null);
        }}
        className={`flex h-8 max-w-[168px] items-center gap-1.5 rounded-lg px-2 text-xs font-medium transition-colors ${
          isOpen
            ? 'bg-surface text-ink border border-hairline'
            : dragTabId
              ? 'bg-surface/80 text-ink border border-dashed border-[var(--accent-primary)]'
              : 'text-ink hover:bg-surface/70 border border-transparent'
        }`}
      >
        {selectedGroup ? (
          <span
            className="h-2 w-2 shrink-0 rounded-full"
            style={{ backgroundColor: islandColorVar(selectedGroup.color) }}
          />
        ) : isUngrouped ? (
          <AppWindow className="h-3.5 w-3.5 shrink-0 text-ink-secondary" />
        ) : (
          <Layers className="h-3.5 w-3.5 shrink-0 text-ink-secondary" />
        )}
        <span className="truncate">{switcherLabel}</span>
        <span className="text-token-xs font-mono text-ink-muted tabular-nums shrink-0">
          {visibleTabCount}
        </span>
        <ChevronDown
          className={`h-3 w-3 shrink-0 text-ink-muted transition-transform ${isOpen ? 'rotate-180' : ''}`}
        />
      </button>

      {isOpen && (
        <div
          role="menu"
          aria-label="Tab Groups"
          className="absolute left-0 top-10 z-30 w-[308px] rounded-xl border border-hairline bg-surface p-2.5 shadow-token-popup space-y-2"
        >
          <div className="flex items-center justify-between gap-2 px-1 pb-1 border-b border-hairline">
            <div className="flex items-center gap-1.5">
              <Layers className="h-3.5 w-3.5 text-ink-secondary" />
              <span className="text-xs font-semibold text-ink">Tab Groups</span>
            </div>
            <button
              type="button"
              aria-label="Close Tab Groups"
              onClick={onClose}
              className="rounded p-0.5 text-ink-muted hover:bg-subtle hover:text-ink transition-colors"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          </div>

          <div className="space-y-0.5">
            {/* All Tabs Row */}
            <button
              type="button"
              onClick={() => {
                onSelectGroup('');
                onClose();
              }}
              className={`flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-xs transition-colors ${
                isAll ? 'bg-subtle text-ink font-semibold' : 'text-ink hover:bg-subtle/70'
              }`}
            >
              <Layers className="h-3.5 w-3.5 shrink-0 text-ink-secondary" />
              <span className="min-w-0 flex-1 truncate text-left">All Tabs</span>
              <span className="text-token-xs font-mono text-ink-muted tabular-nums">
                {tabs.length}
              </span>
              {isAll && <Check className="h-3.5 w-3.5 shrink-0 text-accent" />}
            </button>

            {/* Conditional Ungrouped Row */}
            {ungroupedCount > 0 && groups.length > 0 && (
              <button
                type="button"
                onClick={() => {
                  onSelectGroup(UNGROUPED_FILTER_ID);
                  onClose();
                }}
                onDragOver={(e) => handleDragOverRow(e, UNGROUPED_FILTER_ID)}
                onDragLeave={() => setDragOverTarget(null)}
                onDrop={(e) => handleDropRow(e, null)}
                className={`flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-xs transition-colors ${
                  dragOverTarget === UNGROUPED_FILTER_ID
                    ? 'bg-[var(--accent-soft)] ring-1 ring-[var(--accent-primary)]'
                    : isUngrouped
                      ? 'bg-subtle text-ink font-semibold'
                      : 'text-ink hover:bg-subtle/70'
                }`}
              >
                <AppWindow className="h-3.5 w-3.5 shrink-0 text-ink-secondary" />
                <span className="min-w-0 flex-1 truncate text-left">Ungrouped</span>
                <span className="text-token-xs font-mono text-ink-muted tabular-nums">
                  {ungroupedCount}
                </span>
                {isUngrouped && <Check className="h-3.5 w-3.5 shrink-0 text-accent" />}
              </button>
            )}
          </div>

          <div className="border-t border-hairline pt-1.5 space-y-1">
            {groups.length === 0 && !creating ? (
              <p className="px-2 py-2 text-center text-token-xs text-ink-muted">
                No tab groups yet. Create one or auto-group by site.
              </p>
            ) : (
              <div className="max-h-52 overflow-y-auto space-y-1">
                {groups.map((grp) => {
                  const selected = activeGroupId === grp.id;
                  const count = countForGroup(grp.id);
                  const isEditing = editingGroupId === grp.id;

                  if (isEditing) {
                    return (
                      <div
                        key={grp.id}
                        className="rounded-lg border border-hairline bg-subtle/60 p-2 space-y-2"
                      >
                        <div className="flex items-center gap-1.5">
                          <input
                            type="text"
                            autoFocus
                            value={editName}
                            onChange={(e) => setEditName(e.target.value)}
                            onKeyDown={(e) => {
                              if (e.key === 'Enter') commitEditGroup(grp.id);
                              if (e.key === 'Escape') setEditingGroupId(null);
                            }}
                            className="min-w-0 flex-1 rounded-md border border-hairline bg-surface px-2 py-1 text-xs text-ink outline-none focus:border-[var(--accent-primary)]"
                            aria-label="Rename tab group"
                          />
                          <button
                            type="button"
                            onClick={() => commitEditGroup(grp.id)}
                            className="rounded-md btn-token-primary px-2 py-1 text-token-xs font-semibold"
                          >
                            Save
                          </button>
                        </div>
                        <ColorPickerRow
                          selected={grp.color}
                          onSelect={(c) => onSetGroupColor(grp.id, c)}
                        />
                        <div className="flex items-center justify-between pt-1 border-t border-hairline">
                          <button
                            type="button"
                            onClick={() => {
                              onUngroup(grp.id);
                              setEditingGroupId(null);
                            }}
                            className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-token-xs text-ink-secondary hover:bg-surface hover:text-ink"
                          >
                            <Ungroup className="h-3 w-3" />
                            <span>Ungroup</span>
                          </button>
                          <button
                            type="button"
                            onClick={() => {
                              onCloseGroup(grp.id);
                              setEditingGroupId(null);
                            }}
                            className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-token-xs text-danger hover:bg-[var(--danger-soft)]"
                          >
                            <Trash2 className="h-3 w-3" />
                            <span>Close Group</span>
                          </button>
                        </div>
                      </div>
                    );
                  }

                  return (
                    <div
                      key={grp.id}
                      onDragOver={(e) => handleDragOverRow(e, grp.id)}
                      onDragLeave={() => setDragOverTarget(null)}
                      onDrop={(e) => handleDropRow(e, grp.id)}
                      className={`group flex items-center gap-1 rounded-lg px-2 py-1.5 transition-colors ${
                        dragOverTarget === grp.id
                          ? 'ring-1'
                          : selected
                            ? 'bg-subtle'
                            : 'hover:bg-subtle/70'
                      }`}
                      style={
                        dragOverTarget === grp.id
                          ? {
                              backgroundColor: islandTintVar(grp.color),
                              borderColor: islandColorVar(grp.color),
                            }
                          : undefined
                      }
                    >
                      <button
                        type="button"
                        onClick={() => {
                          onSelectGroup(grp.id);
                          onClose();
                        }}
                        className="flex min-w-0 flex-1 items-center gap-2 text-left text-xs"
                      >
                        <span
                          className="h-2.5 w-2.5 shrink-0 rounded-full"
                          style={{ backgroundColor: islandColorVar(grp.color) }}
                        />
                        <span
                          className={`truncate ${selected ? 'font-semibold text-ink' : 'text-ink'}`}
                        >
                          {grp.title}
                        </span>
                      </button>

                      <div className="flex items-center gap-0.5 shrink-0 opacity-0 group-hover:opacity-100 focus-within:opacity-100 transition-opacity">
                        {canGroupActiveTab && activeTab && activeTab.groupId !== grp.id && (
                          <button
                            type="button"
                            title="Move current tab here"
                            aria-label={`Move current tab to ${grp.title}`}
                            onClick={() => onMoveTabToGroup(activeTab.id, grp.id)}
                            className="rounded p-1 text-ink-muted hover:bg-surface hover:text-ink"
                          >
                            <FolderPlus className="h-3 w-3" />
                          </button>
                        )}
                        <button
                          type="button"
                          title="Edit group"
                          aria-label={`Edit ${grp.title}`}
                          onClick={() => startEditGroup(grp)}
                          className="rounded p-1 text-ink-muted hover:bg-surface hover:text-ink"
                        >
                          <Pencil className="h-3 w-3" />
                        </button>
                        <button
                          type="button"
                          title="New tab in group"
                          aria-label={`New tab in ${grp.title}`}
                          onClick={() => {
                            onNewTabInGroup(grp.id);
                            onClose();
                          }}
                          className="rounded p-1 text-ink-muted hover:bg-surface hover:text-ink"
                        >
                          <Plus className="h-3 w-3" />
                        </button>
                      </div>

                      <span className="ml-0.5 text-token-xs font-mono text-ink-muted tabular-nums shrink-0">
                        {count}
                      </span>
                      {selected && (
                        <Check
                          className="h-3.5 w-3.5 shrink-0"
                          style={{ color: islandColorVar(grp.color) }}
                        />
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </div>

          {statusMessage && (
            <p className="px-1.5 text-token-xs text-ink-secondary">{statusMessage}</p>
          )}

          {creating ? (
            <form
              onSubmit={handleCreateSubmit}
              className="space-y-2 border-t border-hairline pt-2 px-0.5"
            >
              <input
                type="text"
                autoFocus
                value={draftName}
                onChange={(e) => setDraftName(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Escape') {
                    setCreating(false);
                    setDraftName('');
                  }
                }}
                placeholder="Group name (e.g. Work, Research)"
                className="w-full rounded-lg border border-hairline bg-subtle/60 px-2.5 py-1.5 text-xs text-ink outline-none focus:border-[var(--accent-primary)] focus:bg-surface"
              />
              <ColorPickerRow selected={draftColor} onSelect={setDraftColor} />
              {canGroupActiveTab && (
                <label className="flex items-center gap-2 text-token-xs text-ink-secondary cursor-pointer select-none">
                  <input
                    type="checkbox"
                    checked={includeCurrent}
                    onChange={(e) => setIncludeCurrent(e.target.checked)}
                    className="rounded border-hairline accent-[var(--accent-primary)]"
                  />
                  <span>Include current tab</span>
                </label>
              )}
              <div className="flex items-center justify-end gap-1.5 pt-0.5">
                <button
                  type="button"
                  onClick={() => {
                    setCreating(false);
                    setDraftName('');
                  }}
                  className="rounded-lg border border-hairline px-2.5 py-1 text-token-xs font-medium text-ink hover:bg-subtle"
                >
                  Cancel
                </button>
                <button
                  type="submit"
                  disabled={!draftName.trim()}
                  className="rounded-lg btn-token-primary px-3 py-1 text-token-xs font-semibold disabled:opacity-45"
                >
                  Create Group
                </button>
              </div>
            </form>
          ) : (
            <div className="flex items-center gap-1.5 border-t border-hairline pt-2">
              <button
                type="button"
                onClick={() => {
                  setEditingGroupId(null);
                  setDraftName('');
                  setIncludeCurrent(true);
                  setCreating(true);
                }}
                className="flex flex-1 items-center justify-center gap-1.5 rounded-lg border border-hairline bg-surface px-2.5 py-1.5 text-xs font-medium text-ink hover:bg-subtle transition-colors"
              >
                <Plus className="h-3.5 w-3.5" />
                <span>New Group</span>
              </button>
              <button
                type="button"
                onClick={onAutoGroup}
                title="Automatically group ungrouped tabs by domain"
                className="flex flex-1 items-center justify-center gap-1.5 rounded-lg border border-hairline bg-surface px-2.5 py-1.5 text-xs font-medium text-ink hover:bg-subtle transition-colors"
              >
                <Sparkles className="h-3.5 w-3.5 text-accent" />
                <span>Auto-Group</span>
              </button>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
