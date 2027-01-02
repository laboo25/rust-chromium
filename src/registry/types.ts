import type { ReactNode } from 'react';

export type WorkspaceViewId = 'simulator' | 'extensions' | 'codebase' | 'roadmap';

export type IslandColor =
  | 'blue'
  | 'purple'
  | 'green'
  | 'amber'
  | 'rose'
  | 'teal'
  | 'slate';

export const UNGROUPED_FILTER_ID = '__ungrouped__';

export interface TabGroup {
  id: string;
  title: string;
  color: IslandColor;
  collapsed: boolean;
}

export interface BrowserTab {
  id: string;
  title: string;
  url: string;
  pinned: boolean;
  loading: boolean;
  history: string[];
  historyIndex: number;
  groupId?: string | null;
}

export interface ExtensionManifest {
  manifest_version: 2 | 3;
  name: string;
  version: string;
  description: string;
  permissions: string[];
  host_permissions?: string[];
  actionTitle?: string;
}

export interface ChromiumExtension {
  id: string;
  enabled: boolean;
  sourcePath: string;
  blockedRequests: number;
  effectType: 'adblock' | 'dark-reader' | 'json-formatter' | 'custom';
  manifest: ExtensionManifest;
}

export interface BookmarkEntry {
  url: string;
  title: string;
}

export interface HistoryEntry {
  id: string;
  url: string;
  title: string;
  visitedAt: number;
  visitCount: number;
}

export interface AlphaPhaseItem {
  id: string;
  number: string;
  title: string;
  summary: string;
  files: string[];
  completed: boolean;
}

export interface SourceFileEntry {
  path: string;
  language: 'rust' | 'slint' | 'toml' | 'json' | 'yaml' | 'markdown';
  summary: string;
  content: string;
}

export interface SimulatorModuleDefinition {
  id: WorkspaceViewId;
  label: string;
  title: string;
  render: () => ReactNode;
}
