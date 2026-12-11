import React, { useState } from 'react';
import { FolderOpen, Puzzle } from 'lucide-react';
import {
  SectionHeading,
  SurfacePanel,
  ToggleSwitch,
} from '../components/ReusablePrimitives';
import type { ChromiumExtension } from '../registry/types';

interface ExtensionHostModuleProps {
  extensions: ChromiumExtension[];
  onToggleExtension: (id: string, enabled: boolean) => void;
  onAddExtension: (ext: ChromiumExtension) => void;
}

const DEFAULT_CUSTOM_MANIFEST = JSON.stringify(
  {
    manifest_version: 3,
    name: 'Custom DevTools Helper',
    version: '0.1.0',
    description: 'User-loaded unpacked MV3 extension tested in Kestrel Simulator.',
    permissions: ['activeTab', 'storage'],
    host_permissions: ['https://*/*'],
  },
  null,
  2,
);

export function ExtensionHostModule({
  extensions,
  onToggleExtension,
  onAddExtension,
}: ExtensionHostModuleProps) {
  const [manifestText, setManifestText] = useState(DEFAULT_CUSTOM_MANIFEST);
  const [parseError, setParseError] = useState<string | null>(null);
  const [statusNote, setStatusNote] = useState<string | null>(null);

  const handleLoadUnpacked = (e: React.FormEvent) => {
    e.preventDefault();
    setParseError(null);
    setStatusNote(null);

    try {
      const parsed = JSON.parse(manifestText);
      if (parsed.manifest_version !== 2 && parsed.manifest_version !== 3) {
        setParseError('Only Manifest V2 or Manifest V3 extensions are supported by CEF.');
        return;
      }
      if (!parsed.name || typeof parsed.name !== 'string') {
        setParseError('manifest.json requires a valid string "name" field.');
        return;
      }

      const id = parsed.name
        .toLowerCase()
        .replace(/[^a-z0-9]+/g, '-')
        .replace(/^-|-$/g, '');

      onAddExtension({
        id: `${id}-${Date.now().toString().slice(-4)}`,
        enabled: true,
        sourcePath: `unpacked://${id}`,
        blockedRequests: 0,
        effectType: 'custom',
        manifest: {
          manifest_version: parsed.manifest_version,
          name: parsed.name,
          version: String(parsed.version ?? '0.1.0'),
          description: String(
            parsed.description ?? 'Loaded via unpacked manifest.json',
          ),
          permissions: Array.isArray(parsed.permissions) ? parsed.permissions : [],
          host_permissions: Array.isArray(parsed.host_permissions)
            ? parsed.host_permissions
            : [],
          actionTitle: parsed.name,
        },
      });
      setStatusNote(`Loaded "${parsed.name}" into ExtensionHostModule.`);
    } catch {
      setParseError('Invalid JSON syntax in manifest.json.');
    }
  };

  return (
    <div className="space-y-6">
      <SectionHeading
        title="Chromium Extension Host (MV2 / MV3)"
        description="Simulates rust-windows/src/modules/extension_host.rs parsing unpacked manifest.json packages and wiring --load-extension flags into Chromium/CEF."
      />

      <div className="grid grid-cols-1 lg:grid-cols-12 gap-6">
        <div className="lg:col-span-7 space-y-3">
          {extensions.map((ext) => (
            <SurfacePanel key={ext.id} className="p-5">
              <div className="flex flex-wrap items-start justify-between gap-4">
                <div className="space-y-1">
                  <div className="flex items-center gap-2">
                    <Puzzle className="h-4 w-4 text-blue-600 dark:text-blue-400 shrink-0" />
                    <h3 className="text-base font-semibold text-ink">
                      {ext.manifest.name}
                    </h3>
                  </div>
                  <p className="text-xs text-ink-secondary">
                    Version {ext.manifest.version} · Manifest V
                    {ext.manifest.manifest_version} · {ext.sourcePath}
                  </p>
                </div>

                <ToggleSwitch
                  checked={ext.enabled}
                  label={`Toggle ${ext.manifest.name}`}
                  onChange={(next) => onToggleExtension(ext.id, next)}
                />
              </div>

              <p className="mt-3 text-sm text-ink-secondary">
                {ext.manifest.description}
              </p>

              <p className="mt-3 text-xs font-mono text-ink-muted">
                Permissions:{' '}
                {ext.manifest.permissions.length > 0
                  ? ext.manifest.permissions.join(', ')
                  : 'none'}
              </p>
            </SurfacePanel>
          ))}
        </div>

        <div className="lg:col-span-5">
          <SurfacePanel className="p-5">
            <form onSubmit={handleLoadUnpacked} className="space-y-4">
              <div className="flex items-center gap-2">
                <FolderOpen className="h-4 w-4 text-blue-600 dark:text-blue-400" />
                <h3 className="text-base font-semibold text-ink">
                  Load Unpacked manifest.json
                </h3>
              </div>
              <p className="text-xs text-ink-secondary">
                Paste any free Chromium Manifest V2 or V3 JSON definition to test
                validation and live toolbar registration.
              </p>

              <textarea
                rows={11}
                aria-label="Unpacked manifest.json editor"
                value={manifestText}
                onChange={(e) => setManifestText(e.target.value)}
                className="w-full rounded-lg border border-hairline bg-canvas p-3 font-mono text-xs text-ink outline-none focus:border-blue-600"
              />

              {parseError && (
                <p className="text-xs font-medium text-red-600 dark:text-red-400">
                  {parseError}
                </p>
              )}
              {statusNote && (
                <p className="text-xs font-medium text-emerald-600 dark:text-emerald-400">
                  {statusNote}
                </p>
              )}

              <button
                type="submit"
                className="w-full rounded-lg bg-blue-600 px-4 py-2 text-xs font-semibold text-white hover:bg-blue-700 transition-colors"
              >
                Load Unpacked Extension
              </button>
            </form>
          </SurfacePanel>
        </div>
      </div>
    </div>
  );
}
