import React, { useState } from 'react';
import { Check, Copy, FileCode2 } from 'lucide-react';
import { RUST_WINDOWS_SOURCES } from '../data/rustWindowsFiles';
import { SectionHeading, SurfacePanel } from '../components/ReusablePrimitives';
import { APP_VERSION, GITHUB_ARTIFACT_NAME } from '../registry/version';

export function CodebaseExplorerModule() {
  const [selectedPath, setSelectedPath] = useState(RUST_WINDOWS_SOURCES[0].path);
  const [copied, setCopied] = useState(false);

  const selectedFile =
    RUST_WINDOWS_SOURCES.find((f) => f.path === selectedPath) ??
    RUST_WINDOWS_SOURCES[0];

  const handleCopy = async () => {
    try {
      await navigator.clipboard.writeText(selectedFile.content);
      setCopied(true);
      setTimeout(() => setCopied(false), 1600);
    } catch {
      setCopied(false);
    }
  };

  return (
    <div className="space-y-6">
      <SectionHeading
        title="Main Project Codebase (rust-windows/)"
        description={`All production desktop browser source lives inside rust-windows/ at v${APP_VERSION} with automated GitHub Releases publishing ${GITHUB_ARTIFACT_NAME}.`}
      />

      <div className="grid grid-cols-1 lg:grid-cols-12 gap-6">
        <SurfacePanel className="lg:col-span-4 p-3 space-y-1">
          {RUST_WINDOWS_SOURCES.map((file) => {
            const active = file.path === selectedFile.path;
            return (
              <button
                key={file.path}
                type="button"
                onClick={() => setSelectedPath(file.path)}
                className={`flex w-full items-center gap-2.5 rounded-lg px-3 py-2.5 text-left text-xs transition-colors ${
                  active
                    ? 'bg-blue-600 text-white font-semibold'
                    : 'text-ink-secondary hover:bg-subtle hover:text-ink'
                }`}
              >
                <FileCode2 className="h-4 w-4 shrink-0" />
                <span className="font-mono truncate">{file.path}</span>
              </button>
            );
          })}
        </SurfacePanel>

        <SurfacePanel className="lg:col-span-8 overflow-hidden">
          <div className="flex flex-wrap items-center justify-between gap-3 border-b border-hairline bg-chrome px-4 py-3">
            <div>
              <p className="font-mono text-xs font-semibold text-ink">
                {selectedFile.path}
              </p>
              <p className="text-xs text-ink-secondary mt-0.5">
                {selectedFile.summary}
              </p>
            </div>
            <button
              type="button"
              onClick={handleCopy}
              className="inline-flex items-center gap-1.5 rounded-lg border border-hairline bg-surface px-3 py-1.5 text-xs font-medium text-ink hover:bg-subtle transition-colors shrink-0"
            >
              {copied ? (
                <>
                  <Check className="h-3.5 w-3.5 text-emerald-600" />
                  <span>Copied</span>
                </>
              ) : (
                <>
                  <Copy className="h-3.5 w-3.5" />
                  <span>Copy Snippet</span>
                </>
              )}
            </button>
          </div>
          <pre className="overflow-x-auto p-5 font-mono text-xs leading-relaxed text-ink">
            {selectedFile.content}
          </pre>
        </SurfacePanel>
      </div>
    </div>
  );
}
