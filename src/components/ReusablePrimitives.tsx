import React from 'react';
import type { WorkspaceViewId } from '../registry/types';
import { APP_VERSION } from '../registry/version';

interface TopBarNavItem {
  id: WorkspaceViewId;
  label: string;
}

interface AppTopBarProps {
  navItems: TopBarNavItem[];
  activeView: WorkspaceViewId;
  onSelectView: (id: WorkspaceViewId) => void;
  onInspectRelease: () => void;
}

export function AppTopBar({
  navItems,
  activeView,
  onSelectView,
  onInspectRelease,
}: AppTopBarProps) {
  return (
    <header className="sticky top-0 z-30 border-b border-hairline bg-surface/95 backdrop-blur-sm">
      <div className="mx-auto flex max-w-[1440px] items-center justify-between gap-8 px-6 py-3.5">
        <button
          type="button"
          onClick={() => onSelectView('simulator')}
          className="text-left font-['Plus_Jakarta_Sans'] text-lg font-bold tracking-tight text-ink whitespace-nowrap shrink-0 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-600"
        >
          Kestrel Browser
        </button>

        <nav
          aria-label="Primary workspace navigation"
          className="hidden md:flex items-center gap-6 text-sm font-medium"
        >
          {navItems.map((item) => {
            const isActive = activeView === item.id;
            return (
              <button
                key={item.id}
                type="button"
                onClick={() => onSelectView(item.id)}
                className={`whitespace-nowrap shrink-0 pb-0.5 transition-colors duration-150 focus-visible:outline-2 focus-visible:outline-offset-4 focus-visible:outline-blue-600 ${
                  isActive
                    ? 'border-b-2 border-blue-600 text-ink font-semibold'
                    : 'text-ink-secondary hover:text-ink'
                }`}
              >
                {item.label}
              </button>
            );
          })}
        </nav>

        <div className="shrink-0">
          <button
            type="button"
            onClick={onInspectRelease}
            className="rounded-lg bg-blue-600 px-4 py-2 text-xs font-semibold text-white transition-colors duration-150 hover:bg-blue-700 whitespace-nowrap shrink-0 tabular-nums focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-600"
          >
            Release v{APP_VERSION}
          </button>
        </div>
      </div>

      <nav
        aria-label="Mobile workspace navigation"
        className="flex md:hidden items-center gap-4 overflow-x-auto border-t border-hairline px-4 py-2 text-xs font-medium"
      >
        {navItems.map((item) => {
          const isActive = activeView === item.id;
          return (
            <button
              key={item.id}
              type="button"
              onClick={() => onSelectView(item.id)}
              className={`whitespace-nowrap shrink-0 py-1 ${
                isActive ? 'text-blue-600 font-semibold' : 'text-ink-secondary'
              }`}
            >
              {item.label}
            </button>
          );
        })}
      </nav>
    </header>
  );
}

interface IconActionButtonProps {
  label: string;
  onClick: () => void;
  disabled?: boolean;
  active?: boolean;
  children: React.ReactNode;
}

export function IconActionButton({
  label,
  onClick,
  disabled = false,
  active = false,
  children,
}: IconActionButtonProps) {
  return (
    <button
      type="button"
      title={label}
      aria-label={label}
      disabled={disabled}
      onClick={onClick}
      className={`inline-flex h-8 w-8 items-center justify-center rounded-md transition-colors duration-150 shrink-0 focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-blue-600 ${
        disabled
          ? 'cursor-not-allowed text-ink-muted opacity-40'
          : active
            ? 'bg-blue-600/15 text-blue-600 dark:text-blue-400'
            : 'text-ink-secondary hover:bg-subtle hover:text-ink'
      }`}
    >
      {children}
    </button>
  );
}

interface SurfacePanelProps {
  children: React.ReactNode;
  className?: string;
}

export function SurfacePanel({ children, className = '' }: SurfacePanelProps) {
  return (
    <section
      className={`rounded-xl border border-hairline bg-surface ${className}`}
    >
      {children}
    </section>
  );
}

interface SectionHeadingProps {
  title: string;
  description?: string;
  action?: React.ReactNode;
}

export function SectionHeading({
  title,
  description,
  action,
}: SectionHeadingProps) {
  return (
    <div className="flex flex-wrap items-end justify-between gap-4">
      <div className="space-y-1">
        <h2 className="text-xl font-semibold tracking-tight text-ink">{title}</h2>
        {description && (
          <p className="max-w-2xl text-sm text-ink-secondary">{description}</p>
        )}
      </div>
      {action && <div className="shrink-0">{action}</div>}
    </div>
  );
}

interface ToggleSwitchProps {
  checked: boolean;
  onChange: (next: boolean) => void;
  label: string;
}

export function ToggleSwitch({ checked, onChange, label }: ToggleSwitchProps) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      onClick={() => onChange(!checked)}
      className={`inline-flex items-center gap-2 rounded-lg px-3 py-1.5 text-xs font-semibold transition-colors duration-150 whitespace-nowrap shrink-0 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-600 ${
        checked
          ? 'bg-blue-600 text-white hover:bg-blue-700'
          : 'border border-hairline bg-subtle text-ink-secondary hover:text-ink'
      }`}
    >
      <span>{checked ? 'Active' : 'Off'}</span>
    </button>
  );
}
