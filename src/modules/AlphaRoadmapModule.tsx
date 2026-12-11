import React, { useState } from 'react';
import { ArrowRight, CheckCircle2, Circle } from 'lucide-react';
import { SectionHeading, SurfacePanel } from '../components/ReusablePrimitives';
import type { AlphaPhaseItem } from '../registry/types';
import {
  APP_VERSION,
  GITHUB_ARTIFACT_NAME,
  NEXT_BETA_VERSION,
} from '../registry/version';

interface AlphaRoadmapModuleProps {
  phases: AlphaPhaseItem[];
  onTogglePhase: (id: string) => void;
  onCompleteAllPhases: () => void;
}

export function AlphaRoadmapModule({
  phases,
  onTogglePhase,
  onCompleteAllPhases,
}: AlphaRoadmapModuleProps) {
  const [showBetaPreview, setShowBetaPreview] = useState(false);

  const completedCount = phases.filter((p) => p.completed).length;
  const allComplete = completedCount === phases.length;

  return (
    <div className="space-y-6">
      <SectionHeading
        title="Alpha Version Roadmap (alpha-version.md)"
        description={`Tracking all ${phases.length} Alpha phases for v${APP_VERSION}. Once every Alpha phase is verified, transition to beta-version.md (${NEXT_BETA_VERSION}).`}
        action={
          !allComplete ? (
            <button
              type="button"
              onClick={onCompleteAllPhases}
              className="rounded-lg bg-blue-600 px-4 py-2 text-xs font-semibold text-white hover:bg-blue-700 transition-colors"
            >
              Verify All Alpha Phases
            </button>
          ) : undefined
        }
      />

      {allComplete && (
        <SurfacePanel className="p-6 border-emerald-600/40 bg-emerald-600/5">
          <div className="flex flex-wrap items-center justify-between gap-4">
            <div className="space-y-1">
              <h3 className="text-lg font-bold text-ink">
                All Alpha Phases Complete — Proceed to beta-version.md
              </h3>
              <p className="text-sm text-ink-secondary">
                All 5 phases in <span className="font-mono">rust-windows/docs/alpha-version.md</span> are
                finished for <span className="font-mono">v{APP_VERSION}</span>. You are ready to advance
                to <span className="font-mono">rust-windows/docs/beta-version.md</span> (v
                {NEXT_BETA_VERSION}).
              </p>
            </div>
            <button
              type="button"
              onClick={() => setShowBetaPreview((prev) => !prev)}
              className="inline-flex items-center gap-2 rounded-lg bg-blue-600 px-4 py-2 text-xs font-semibold text-white hover:bg-blue-700 transition-colors whitespace-nowrap shrink-0"
            >
              <span>{showBetaPreview ? 'Hide beta-version.md' : 'Go to beta-version.md'}</span>
              <ArrowRight className="h-3.5 w-3.5" />
            </button>
          </div>

          {showBetaPreview && (
            <div className="mt-5 border-t border-hairline pt-4 space-y-2 text-sm text-ink-secondary">
              <h4 className="font-semibold text-ink">
                Next Milestone: rust-windows/docs/beta-version.md (v{NEXT_BETA_VERSION})
              </h4>
              <ol className="list-decimal pl-5 space-y-1 text-xs">
                <li>Native Win32 child HWND embedding for multi-window CefBrowserHost views.</li>
                <li>CRX3 archive unpacker & drag-and-drop extension installer in ExtensionHostModule.</li>
                <li>Floating Slint + CEF popup windows for chrome.action extension popups.</li>
                <li>Download manager drawer and indexed local history search.</li>
                <li>Open-source NSIS / WiX Windows installer alongside {GITHUB_ARTIFACT_NAME}.</li>
              </ol>
            </div>
          )}
        </SurfacePanel>
      )}

      <div className="space-y-3">
        {phases.map((phase) => (
          <SurfacePanel key={phase.id} className="p-5">
            <div className="flex flex-wrap items-start justify-between gap-4">
              <div className="space-y-1.5">
                <div className="flex items-center gap-2.5">
                  <span className="font-mono text-xs font-semibold text-blue-600 dark:text-blue-400 tabular-nums">
                    {phase.number}.
                  </span>
                  <h3 className="text-base font-semibold text-ink">{phase.title}</h3>
                </div>
                <p className="text-sm text-ink-secondary max-w-3xl">
                  {phase.summary}
                </p>
                <p className="font-mono text-[11px] text-ink-muted">
                  Files: {phase.files.join(' · ')}
                </p>
              </div>

              <button
                type="button"
                onClick={() => onTogglePhase(phase.id)}
                className={`inline-flex items-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-semibold transition-colors whitespace-nowrap shrink-0 ${
                  phase.completed
                    ? 'bg-emerald-600/15 text-emerald-700 dark:text-emerald-300'
                    : 'border border-hairline bg-subtle text-ink-secondary hover:text-ink'
                }`}
              >
                {phase.completed ? (
                  <>
                    <CheckCircle2 className="h-3.5 w-3.5" />
                    <span>Verified</span>
                  </>
                ) : (
                  <>
                    <Circle className="h-3.5 w-3.5" />
                    <span>Mark Complete</span>
                  </>
                )}
              </button>
            </div>
          </SurfacePanel>
        ))}
      </div>
    </div>
  );
}
