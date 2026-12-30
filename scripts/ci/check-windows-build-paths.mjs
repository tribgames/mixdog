#!/usr/bin/env node
// Advisory check for self-hosted Windows runners: reports whether the job's active target, temp and
// checkout directories are covered by the Defender exclusions recorded by defender-exclusions.ps1.
// Non-admin runner processes cannot read Get-MpPreference directly, so this reads the log written when
// defender-exclusions.ps1 was last run elevated and emits GitHub ::warning:: notices without failing.
//
// Usage: node scripts/ci/check-windows-build-paths.mjs [--log <path>] <label=path>...
import { existsSync, readFileSync } from 'node:fs';
import { resolve, win32 } from 'node:path';
import { pathToFileURL } from 'node:url';

export function normalizeWinPath(input) {
  const slash = String(input ?? '')
    .trim()
    .replaceAll('/', '\\');
  const stripped = slash.replace(/\\+$/, '');
  return stripped.toLowerCase();
}

export function isCoveredBy(targetPath, exclusions) {
  const norm = normalizeWinPath(targetPath);
  if (!norm) return false;
  return exclusions.some((entry) => {
    const ex = normalizeWinPath(entry);
    return Boolean(ex) && (norm === ex || norm.startsWith(`${ex}\\`));
  });
}

// Matched in this order: a header naming more than one status takes the first.
const LOG_STATUSES = [
  ['removed', /\bremoved\b/i],
  ['failed', /\bFAILED\b/],
  ['added', /\badded\b/i],
];

/** Parses the `paths:` section written by defender-exclusions.ps1. */
export function parseExclusionLog(text) {
  const lines = text.split(/\r?\n/);
  const header = lines[0]?.trim() ?? '';
  const status = LOG_STATUSES.find(([, pattern]) => pattern.test(header))?.[0] ?? 'unknown';
  const paths = [];
  let inPaths = false;
  for (const line of lines.slice(1)) {
    const trimmed = line.trim();
    if (trimmed === 'paths:') {
      inPaths = true;
      continue;
    }
    if (trimmed.endsWith(':') && !/^[A-Za-z]:/.test(trimmed)) {
      inPaths = false;
      continue;
    }
    if (inPaths && trimmed) paths.push(trimmed);
  }
  return { status, paths };
}

export function defaultLogPath(env = process.env) {
  if (env.MIXDOG_DEFENDER_LOG) return env.MIXDOG_DEFENDER_LOG;
  if (env.MIXDOG_BUILD_ROOT) {
    const root = env.MIXDOG_BUILD_ROOT.replaceAll('/', '\\').replace(/\\+$/, '');
    if (/^[A-Za-z]:$/.test(root)) return win32.join(`${root}\\`, 'mixdog-build', 'tmp', 'defender-exclusions.log');
    const parent = /\\runner$/i.test(root) ? win32.dirname(root) : root;
    return win32.join(parent, 'tmp', 'defender-exclusions.log');
  }
  return null;
}

export function evaluatePaths({ logPath, entries, read = (p) => readFileSync(p, 'utf8'), exists = existsSync }) {
  const checked = entries.filter(([, value]) => Boolean(value));
  if (!logPath) {
    return {
      ok: false,
      warnings: [
        'No Defender exclusion log to read: set MIXDOG_BUILD_ROOT or MIXDOG_DEFENDER_LOG, or pass --log <path>',
      ],
    };
  }
  if (!exists(logPath)) {
    return {
      ok: false,
      warnings: [
        `Defender exclusion log not found at ${logPath}: run defender-exclusions.ps1 elevated to confirm exclusions cover ${checked.map(([k, v]) => `${k}=${v}`).join(', ')}`,
      ],
    };
  }
  let text;
  try {
    text = read(logPath);
  } catch (err) {
    return {
      ok: false,
      warnings: [
        `Could not read Defender exclusion log at ${logPath}: ${err instanceof Error ? err.message : String(err)}`,
      ],
    };
  }
  const parsed = parseExclusionLog(text);
  if (parsed.status !== 'added') {
    return {
      ok: false,
      warnings: [`Defender exclusion log ${logPath} status is "${parsed.status}" (expected "added")`],
    };
  }
  const uncovered = checked.filter(([, value]) => !isCoveredBy(value, parsed.paths));
  if (uncovered.length === 0) return { ok: true, warnings: [] };
  return {
    ok: false,
    warnings: uncovered.map(
      ([label, value]) =>
        `${label} (${value}) is outside logged Defender exclusions in ${logPath}; process/file scanning may throttle test execution`
    ),
  };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const argv = process.argv.slice(2);
  let logPath = defaultLogPath();
  const entries = [];
  for (let i = 0; i < argv.length; i += 1) {
    if (argv[i] === '--log') {
      logPath = argv[++i];
    } else {
      const eq = argv[i].indexOf('=');
      if (eq > 0) entries.push([argv[i].slice(0, eq), resolve(argv[i].slice(eq + 1))]);
    }
  }
  const result = evaluatePaths({ logPath, entries });
  if (result.ok) {
    console.log(`[windows-build-paths] all ${entries.length} paths covered by logged Defender exclusions (${logPath})`);
  } else {
    for (const warning of result.warnings) console.log(`::warning title=windows-build-paths::${warning}`);
  }
}
