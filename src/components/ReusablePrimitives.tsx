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
          className="inline-flex items-center gap-2.5 text-left font-['Plus_Jakarta_Sans'] text-lg font-bold tracking-tight text-ink whitespace-nowrap shrink-0 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent-primary)]"
        >
          <img
            src="/assets/aurora.png"
            alt="Aurora Browser"
            className="h-6 w-6 rounded-md object-contain"
          />
          <span>Aurora Browser</span>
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
                className={`whitespace-nowrap shrink-0 pb-0.5 transition-colors duration-150 focus-visible:outline-2 focus-visible:outline-offset-4 focus-visible:outline-[var(--accent-primary)] ${
                  isActive
                    ? 'border-b-2 border-[var(--accent-primary)] text-ink font-semibold'
                    : 'text-ink-secondary hover:text-ink'
                }`}
              >
                {item.label}
              </button>
            );
          })}
        </nav>

        <div className="shrink-0">
          <ActionButton variant="primary" size="md" onClick={onInspectRelease}>
            Release v{APP_VERSION}
          </ActionButton>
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
                isActive ? 'text-accent font-semibold' : 'text-ink-secondary'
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

interface ActionButtonProps {
  variant?: 'primary' | 'danger' | 'surface';
  size?: 'xs' | 'sm' | 'md';
  onClick: () => void;
  disabled?: boolean;
  className?: string;
  children: React.ReactNode;
}

export function ActionButton({
  variant = 'surface',
  size = 'sm',
  onClick,
  disabled = false,
  className = '',
  children,
}: ActionButtonProps) {
  const variantClass =
    variant === 'primary'
      ? 'btn-token-primary'
      : variant === 'danger'
        ? 'btn-token-danger'
        : 'btn-token-surface';
  const sizeClass =
    size === 'xs'
      ? 'px-2 py-1 text-token-xs font-medium'
      : size === 'md'
        ? 'px-4 py-2 text-token-sm font-semibold'
        : 'px-2.5 py-1 text-token-xs font-semibold';

  return (
    <button
      type="button"
      disabled={disabled}
      onClick={onClick}
      className={`inline-flex items-center justify-center gap-1.5 whitespace-nowrap shrink-0 tabular-nums focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent-primary)] disabled:opacity-35 disabled:cursor-not-allowed ${variantClass} ${sizeClass} ${className}`}
    >
      {children}
    </button>
  );
}

interface StatusBadgeProps {
  children: React.ReactNode;
  className?: string;
}

export function StatusBadge({ children, className = '' }: StatusBadgeProps) {
  return (
    <span
      className={`badge-token-accent inline-flex items-center px-1.5 py-0.5 text-token-2xs font-semibold shrink-0 ${className}`}
    >
      {children}
    </span>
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
      className={`inline-flex h-8 w-8 items-center justify-center rounded-md transition-colors duration-150 shrink-0 focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-[var(--accent-primary)] ${
        disabled
          ? 'cursor-not-allowed text-[var(--icon-disabled)]'
          : active
            ? 'badge-token-accent'
            : 'text-[var(--icon-primary)] hover:bg-subtle hover:text-ink'
      }`}
    >
      {children}
    </button>
  );
}

interface SurfacePanelProps {
  children: React.ReactNode;
  className?: string;
  radius?: 'panel' | 'window' | 'none';
}

export function SurfacePanel({
  children,
  className = '',
  radius = 'panel',
}: SurfacePanelProps) {
  const radiusClass =
    radius === 'window'
      ? 'window-shell-rounded'
      : radius === 'none'
        ? 'window-shell-flat'
        : 'rounded-xl';
  return (
    <section
      className={`${radiusClass} border border-hairline bg-surface ${className}`}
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
      className={`inline-flex items-center gap-2 px-3 py-1.5 text-token-sm font-semibold whitespace-nowrap shrink-0 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent-primary)] ${
        checked ? 'btn-token-primary' : 'btn-token-surface text-ink-secondary'
      }`}
    >
      <span>{checked ? 'Active' : 'Off'}</span>
    </button>
  );
}
