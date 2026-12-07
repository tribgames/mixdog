import { spawnSync } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

export const GATE_PASS_FILENAME = 'mixdog-gate-passes.json';
const SHA_RE = /^[0-9a-f]{40}$/;
const DEFAULT_MAX_ENTRIES = 50;

export function gatePassFilePath(gitCommonDir) {
  return gitCommonDir ? join(gitCommonDir, GATE_PASS_FILENAME) : null;
}

export function resolveGitCommonDir(cwd) {
  const result = spawnSync('git', ['rev-parse', '--path-format=absolute', '--git-common-dir'], {
    cwd,
    encoding: 'utf8',
    windowsHide: true,
  });
  return result.status === 0 ? result.stdout.trim() || null : null;
}

export function readGatePasses(file) {
  let passes;
  try {
    passes = JSON.parse(readFileSync(file, 'utf8'))?.passes;
  } catch {
    return {};
  }
  if (!passes || typeof passes !== 'object' || Array.isArray(passes)) return {};
  const valid = {};
  for (const [sha, entry] of Object.entries(passes)) {
    if (!SHA_RE.test(sha) || !entry || typeof entry !== 'object' || typeof entry.passedAt !== 'string') continue;
    valid[sha] = {
      passedAt: entry.passedAt,
      ...(typeof entry.durationMs === 'number' && Number.isFinite(entry.durationMs) && entry.durationMs >= 0
        ? { durationMs: Math.round(entry.durationMs) }
        : {}),
    };
  }
  return valid;
}

export function findGatePass(file, sha) {
  if (!file || !SHA_RE.test(sha ?? '')) return null;
  return readGatePasses(file)[sha] ?? null;
}

// Atomic temp-file + rename write (same pattern as saveTimingHistory) so concurrent worktrees never corrupt the file.
export function recordGatePass(
  file,
  sha,
  { passedAt = new Date().toISOString(), durationMs, maxEntries = DEFAULT_MAX_ENTRIES } = {}
) {
  if (!file || !SHA_RE.test(sha ?? '')) {
    return new Error(`invalid gate pass target (${file ?? 'none'}, ${sha ?? 'none'})`);
  }
  const existing = readGatePasses(file);
  existing[sha] = {
    passedAt,
    ...(typeof durationMs === 'number' && Number.isFinite(durationMs) && durationMs >= 0
      ? { durationMs: Math.round(durationMs) }
      : {}),
  };
  const kept = Object.entries(existing)
    .sort(([, a], [, b]) => Date.parse(b.passedAt) - Date.parse(a.passedAt))
    .slice(0, maxEntries);
  const temp = `${file}.${process.pid}.${randomUUID()}.tmp`;
  try {
    writeFileSync(temp, `${JSON.stringify({ version: 1, passes: Object.fromEntries(kept) }, null, 2)}\n`);
    renameSync(temp, file);
    return null;
  } catch (error) {
    try {
      rmSync(temp, { force: true });
    } catch {
      // Report the write/rename failure rather than cleanup noise.
    }
    return error;
  }
}
