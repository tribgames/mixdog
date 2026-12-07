import { existsSync } from 'node:fs';
import { basename, dirname, join } from 'node:path';

let registeredMainOutputDir: string | null = null;

/** Records the main bundle's output directory (`out/main`) from the entry module
 *  so code emitted into `out/main/chunks/*` resolves siblings from the same root. */
export function setMainOutputDir(dir: string): void {
  registeredMainOutputDir = existsSync(join(dir, 'index.js')) ? dir : null;
}

/** Resolves the built main output directory (`out/main`), independent of whether
 *  the calling module was emitted into `out/main/index.js` or `out/main/chunks/*.js`.
 *  Returns null when running directly from TypeScript sources. */
export function builtMainOutputDir(): string | null {
  if (registeredMainOutputDir) return registeredMainOutputDir;
  const here =
    typeof import.meta.dirname === 'string' ? import.meta.dirname : typeof __dirname === 'string' ? __dirname : null;
  if (!here) return null;
  const candidate = basename(here) === 'chunks' ? dirname(here) : here;
  return existsSync(join(candidate, 'index.js')) ? candidate : null;
}

/** Resolves a built preload file (`out/preload/<file>`), independent of chunk location. */
export function resolveBuiltPreloadPath(file: string, fallbackAppPath?: () => string | undefined): string {
  const mainDir = builtMainOutputDir();
  if (mainDir) return join(mainDir, '../preload', file);
  const appPath = fallbackAppPath?.();
  if (appPath) return join(appPath, 'out/preload', file);
  const here = typeof import.meta.dirname === 'string' ? import.meta.dirname : process.cwd();
  return join(here, '../preload', file);
}

/** Resolves a built main asset (`out/main/assets/<fileName>`) when present on disk, else null. */
export function resolveBuiltMainAssetPath(fileName: string, baseDir?: string): string | null {
  const root = baseDir ?? builtMainOutputDir();
  if (!root) return null;
  const candidate = join(root, 'assets', fileName);
  return existsSync(candidate) ? candidate : null;
}
