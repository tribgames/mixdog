// A packaged desktop keeps the skill scripts' runtime imports only inside runtime.asar, which plain Node cannot
// open; `mixdog-skill-node` launchers run this process's executable on src/skill-script-entry.mjs, which maps the
// script back into the archive.
import { realpathSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

/** This module's package root (src/runtime/shared → the package). */
export const SKILL_SCRIPT_PACKAGE_ROOT = path.resolve(fileURLToPath(new URL('.', import.meta.url)), '..', '..', '..');

function pathApi(platform) {
  return platform === 'win32' ? path.win32 : path.posix;
}

/** The `…/runtime.asar` prefix of a location inside the runtime archive, or null. */
export function archiveRootOf(location, platform = process.platform) {
  const sep = platform === 'win32' ? '[\\\\/]' : '/';
  const match = new RegExp(`^(.*?${sep}runtime\\.asar)(?=${sep}|$)`).exec(String(location || ''));
  return match ? pathApi(platform).normalize(match[1]) : null;
}

/**
 * The path a script must be imported from. A built-in skill's directory is
 * handed out under `runtime.asar.unpacked` (skillExecutionDir), but its
 * relative imports only resolve from the archive, so a script under the
 * sidecar of the archive that holds this package maps back into it. Source
 * trees and npm installs keep the real path (symlinks resolved, as the ESM
 * loader resolves them for import.meta.url).
 */
export function canonicalSkillScriptPath(
  target,
  {
    packageRoot = SKILL_SCRIPT_PACKAGE_ROOT,
    platform = process.platform,
    cwd = process.cwd(),
    realpath = realpathSync,
  } = {}
) {
  const api = pathApi(platform);
  let location = api.resolve(cwd, String(target));
  try {
    location = realpath(location);
  } catch {
    // A missing script fails at import with its own path in the message.
  }
  const archive = archiveRootOf(packageRoot, platform);
  if (!archive) return location;
  const sidecar = `${archive}.unpacked${api.sep}`;
  const fold = (value) => (platform === 'win32' ? value.replaceAll('/', '\\').toLowerCase() : value);
  if (!fold(location).startsWith(fold(sidecar))) return location;
  return `${archive}${api.sep}${location.slice(sidecar.length)}`;
}

/** Environment variable carrying a PowerShell caller's arguments to the entry. */
export const SKILL_ARGV_ENV = 'MIXDOG_SKILL_ARGV';
const SKILL_ARGV_TAG = 'mixdog1';

/** The arguments a PowerShell caller sent through SKILL_ARGV_ENV, or null. */
export function decodeSkillArgv(value) {
  const text = typeof value === 'string' ? value : '';
  if (!text.startsWith(SKILL_ARGV_TAG)) return null;
  const rest = text.slice(SKILL_ARGV_TAG.length);
  if (!rest) return [];
  return rest
    .slice(1)
    .split(',')
    .map((item) => Buffer.from(item, 'base64').toString('utf8'));
}
