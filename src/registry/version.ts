export const APP_VERSION = '0.8.1';
export const NEXT_BETA_VERSION = '1.0.0';
export const APP_NAME = 'Kestrel';
export const APP_DISPLAY_NAME = 'Kestrel Browser';
export const INTERNAL_SCHEME = 'kestrel';
export const INTERNAL_SCHEME_PREFIX = `${INTERNAL_SCHEME}://`;

export function internalUrl(page: string): string {
  return `${INTERNAL_SCHEME_PREFIX}${page}`;
}

export function isInternalUrl(url: string): boolean {
  return (
    url.startsWith(INTERNAL_SCHEME_PREFIX) ||
    url.startsWith('edge://') ||
    url.startsWith('chrome://')
  );
}

export const GITHUB_SETUP_NAME = `kestrel-browser-setup-windows-x64-v${APP_VERSION}.exe`;
export const GITHUB_PORTABLE_EXE_NAME = `kestrel-browser-portable-windows-x64-v${APP_VERSION}.exe`;
export const GITHUB_ARTIFACT_NAME = `kestrel-browser-windows-x64-v${APP_VERSION}.zip`;
export const GITHUB_CHECKSUM_NAME = `kestrel-browser-windows-x64-v${APP_VERSION}.sha256.txt`;
export const MAIN_PROJECT_ROOT = 'rust-windows/';
