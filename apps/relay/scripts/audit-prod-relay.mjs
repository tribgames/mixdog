#!/usr/bin/env node
// Read-only audit of the production relay (/opt/mixdog-relay) against release CI builds.
// Lists every renderer-releases registry entry and the default renderer tree hash, and flags
// anything that does not match a CI release artifact or release.yml deploy log.
// Makes zero writes on the VPS or GitHub.
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';

export const PRODUCTION_SSH_HOST = 'root@192.255.139.161';
export const PRODUCTION_INSTALL_DIR = '/opt/mixdog-relay';

function parseArgs(argv) {
  const args = {};
  for (const entry of argv) {
    if (entry === '--json') {
      args.json = true;
      continue;
    }
    const match = /^--([^=]+)=(.*)$/s.exec(entry);
    if (match) args[match[1]] = match[2];
  }
  return args;
}

const REMOTE_SNAPSHOT_CMD = [
  'set -euo pipefail',
  'echo "===DEFAULT_INDEX_SHA256==="',
  `if [ -f "${PRODUCTION_INSTALL_DIR}/renderer/index.html" ]; then sha256sum "${PRODUCTION_INSTALL_DIR}/renderer/index.html" | awk '{print $1}'; else echo MISSING; fi`,
  'echo "===REGISTRY_JSON==="',
  `if [ -f "${PRODUCTION_INSTALL_DIR}/renderer-releases/index.json" ]; then cat "${PRODUCTION_INSTALL_DIR}/renderer-releases/index.json"; else echo "{}"; fi`,
  'echo "===RELEASE_HASHES==="',
  `if [ -d "${PRODUCTION_INSTALL_DIR}/renderer-releases" ]; then for f in "${PRODUCTION_INSTALL_DIR}"/renderer-releases/*/index.html; do [ -f "$f" ] || continue; id="$(basename "$(dirname "$f")")"; hash="$(sha256sum "$f" | awk '{print $1}')"; printf '%s %s\\n' "$id" "$hash"; done; fi`,
].join('; ');

export function parseProdSnapshot(stdout) {
  const text = String(stdout || '');
  const section = (name, nextName) => {
    const startMarker = `===${name}===`;
    const startIdx = text.indexOf(startMarker);
    if (startIdx < 0) return '';
    const bodyStart = startIdx + startMarker.length;
    const endIdx = nextName ? text.indexOf(`===${nextName}===`, bodyStart) : text.length;
    return text.slice(bodyStart, endIdx < 0 ? text.length : endIdx).trim();
  };

  const rawDefault = section('DEFAULT_INDEX_SHA256', 'REGISTRY_JSON');
  const defaultIndexSha256 = /^[0-9a-f]{64}$/i.test(rawDefault) ? rawDefault.toLowerCase() : '';

  const rawRegistry = section('REGISTRY_JSON', 'RELEASE_HASHES');
  let registry = { schemaVersion: 1, releases: [] };
  if (rawRegistry) {
    const parsed = JSON.parse(rawRegistry);
    if (parsed && Array.isArray(parsed.releases)) registry = parsed;
  }

  const releaseHashes = {};
  const rawHashes = section('RELEASE_HASHES', '');
  for (const line of rawHashes.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!trimmed) continue;
    const match = /^(\S+)\s+([0-9a-f]{64})$/i.exec(trimmed);
    if (match) releaseHashes[match[1]] = match[2].toLowerCase();
  }

  return { defaultIndexSha256, registry, releaseHashes };
}

/**
 * Extracts `[deploy] activated <tag> renderer=<sha256> release=<releaseId>` lines from
 * GitHub Actions release.yml deploy-relay logs.
 */
export function parseCiDeployLog(logText) {
  const matches = [];
  const pattern = /\[deploy\]\s+activated\s+(v[^\s]+)\s+renderer=([0-9a-f]{64})\s+release=([^\s]+)/gi;
  for (const match of String(logText || '').matchAll(pattern)) {
    matches.push({
      tag: match[1],
      indexSha256: match[2].toLowerCase(),
      releaseId: match[3] === 'none' ? '' : match[3],
    });
  }
  return matches;
}

export const AUDIT_SCOPE_NOTE = 'Compares SHA-256 of index.html only; other served files are not covered.';

function normalizeVersion(value) {
  return String(value || '')
    .trim()
    .replace(/^v/i, '')
    .toLowerCase();
}

function verificationStatus(indexSha256, matchedCi) {
  if (!indexSha256) return 'missing';
  return matchedCi.length > 0 ? 'ci-match' : 'unverified';
}

export function auditProdAgainstCi({ defaultIndexSha256, registry, releaseHashes = {}, ciReleases = [] }) {
  const byHash = new Map();
  for (const ci of ciReleases) {
    const hash = String(ci?.indexSha256 || '').toLowerCase();
    if (!hash) continue;
    const list = byHash.get(hash) ?? [];
    list.push(ci);
    byHash.set(hash, list);
  }

  const defaultMatches = defaultIndexSha256 ? (byHash.get(defaultIndexSha256) ?? []) : [];
  const defaultTree = {
    indexSha256: defaultIndexSha256 || null,
    matchedCi: defaultMatches,
    status: verificationStatus(defaultIndexSha256, defaultMatches),
  };

  const entries = (registry?.releases ?? []).map((entry) => {
    const id = String(entry?.id || '');
    const desktopVersion = String(entry?.desktopVersion || '');
    const normalizedVersion = normalizeVersion(desktopVersion);
    const shellVersion = String(entry?.shellVersion || '');
    const legacy = Boolean(entry?.legacy);
    const addedAt = typeof entry?.addedAt === 'number' && Number.isFinite(entry.addedAt) ? entry.addedAt : null;
    const diskIndexSha256 = releaseHashes[id] || '';
    const hashMatches = diskIndexSha256 ? (byHash.get(diskIndexSha256) ?? []) : [];

    // A versioned registry entry counts as CI-verified only when CI evidence has the same version.
    // Legacy entries carry no version metadata; they are verified only when their hash matches CI evidence.
    let matchedCi = [];
    const otherVersionCi = [];
    if (legacy || !normalizedVersion) {
      matchedCi = hashMatches;
    } else {
      for (const ci of hashMatches) {
        const ciVersion = normalizeVersion(ci?.tag);
        if (ciVersion && ciVersion === normalizedVersion) matchedCi.push(ci);
        else otherVersionCi.push(ci);
      }
    }

    const status = verificationStatus(diskIndexSha256, matchedCi);
    return {
      id,
      desktopVersion,
      shellVersion,
      addedAt,
      addedAtIso: addedAt !== null ? new Date(addedAt).toISOString() : null,
      legacy,
      diskIndexSha256: diskIndexSha256 || null,
      matchedCi,
      otherVersionCi,
      status,
    };
  });

  const extraDiskReleases = Object.keys(releaseHashes).filter((id) => !entries.some((entry) => entry.id === id));

  const hasUnverified =
    defaultTree.status !== 'ci-match' ||
    entries.some((entry) => entry.status !== 'ci-match') ||
    extraDiskReleases.length > 0;

  return {
    scope: AUDIT_SCOPE_NOTE,
    defaultTree,
    entries,
    extraDiskReleases,
    ciReleaseCount: ciReleases.length,
    hasUnverified,
  };
}

export function formatAuditReport(report) {
  const lines = [];
  const fmtCi = (matches) =>
    matches.map((m) => `${m.tag || '(untagged)'} (run ${m.runId ?? '?'}, ${m.source || 'ci'})`).join(', ');

  lines.push('=== Production Relay Audit (read-only) ===');
  lines.push(`Scope: ${report.scope || AUDIT_SCOPE_NOTE}`);
  lines.push(`Inspected CI release entries: ${report.ciReleaseCount}`);
  lines.push(
    `Default tree (/opt/mixdog-relay/renderer/index.html): ${report.defaultTree.indexSha256 || 'MISSING'} -> ` +
      (report.defaultTree.status === 'ci-match'
        ? `CI MATCH (index.html) [${fmtCi(report.defaultTree.matchedCi)}]`
        : report.defaultTree.status.toUpperCase())
  );
  lines.push('');
  lines.push('Registry entries (/opt/mixdog-relay/renderer-releases/index.json):');
  if (report.entries.length === 0) {
    lines.push('  (none)');
  } else {
    for (const entry of report.entries) {
      let verdict;
      if (entry.status === 'ci-match') {
        verdict = entry.legacy
          ? `CI MATCH (legacy, index.html) [${fmtCi(entry.matchedCi)}]`
          : `CI MATCH (index.html) [${fmtCi(entry.matchedCi)}]`;
      } else if (entry.status === 'missing') {
        verdict = 'MISSING index.html';
      } else if (entry.otherVersionCi?.length > 0) {
        verdict = `UNVERIFIED (hash matched different CI version: ${fmtCi(entry.otherVersionCi)})`;
      } else {
        verdict = entry.legacy ? 'UNVERIFIED (legacy, no CI evidence)' : 'UNVERIFIED (no matching CI evidence)';
      }
      const versionLabel = entry.desktopVersion || '(legacy)';
      const when = entry.addedAtIso || 'unknown-time';
      const hashShort = entry.diskIndexSha256 ? entry.diskIndexSha256.slice(0, 12) : 'missing';
      lines.push(`  - ${entry.id} | desktop=${versionLabel} | added=${when} | index=${hashShort} | ${verdict}`);
    }
  }
  if (report.extraDiskReleases.length > 0) {
    lines.push('');
    lines.push(`Unindexed directories on disk: ${report.extraDiskReleases.join(', ')}`);
  }
  lines.push('');
  lines.push(
    report.hasUnverified
      ? 'VERDICT: UNVERIFIED — one or more production entries or the default tree lack matching CI evidence (only index.html is compared; other served files are not covered).'
      : 'VERDICT: VERIFIED (index.html only) — default tree and every registry entry match inspected CI evidence for their version; other served files are not covered.'
  );
  return lines.join('\n');
}

// Releases run inside Deploy (`deploy.yml` calls `release.yml`), and a run that failed after its relay
// step still registered a bundle: every completed run is read, and the artifact or log decides.
// `release.yml` is listed too for the releases made before Deploy called it.
const RELEASE_WORKFLOWS = ['deploy.yml', 'release.yml'];

function listCompletedRuns(workflow, limit) {
  const raw = execFileSync(
    'gh',
    [
      'run',
      'list',
      '--workflow',
      workflow,
      '--status',
      'completed',
      '--limit',
      String(limit),
      '--json',
      'databaseId,headSha,displayTitle,createdAt,url',
    ],
    { encoding: 'utf8', windowsHide: true }
  );
  return JSON.parse(raw || '[]');
}

function collectCiReleases(limit = 60) {
  const runs = RELEASE_WORKFLOWS.flatMap((workflow) => listCompletedRuns(workflow, limit));
  const results = [];
  for (const run of runs) {
    const runId = run.databaseId;
    const tagMatch = /\bv(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)\b/.exec(String(run.displayTitle || ''));
    const inferredTag = tagMatch ? tagMatch[0] : '';

    // 1. Prefer the live production-relay-<runId> artifact when still within 7-day retention.
    const tmpDir = mkdtempSync(join(tmpdir(), 'mixdog-audit-ci-'));
    let artifactEntry = null;
    try {
      execFileSync('gh', ['run', 'download', String(runId), '-n', `production-relay-${runId}`, '-D', tmpDir], {
        stdio: 'pipe',
        windowsHide: true,
      });
      const indexBytes = readFileSync(join(tmpDir, 'renderer', 'index.html'));
      const indexSha256 = createHash('sha256').update(indexBytes).digest('hex');
      artifactEntry = {
        runId,
        tag: inferredTag,
        headSha: run.headSha || '',
        createdAt: run.createdAt || '',
        indexSha256,
        source: 'ci-artifact',
      };
    } catch {
      // Artifact expired or rehearsal run without production-relay artifact; fall back to deploy log.
    } finally {
      rmSync(tmpDir, { recursive: true, force: true });
    }

    if (artifactEntry?.tag) {
      results.push(artifactEntry);
      continue;
    }

    // 2. Fallback for older runs or runs whose displayTitle omits vX.Y.Z: parse `[deploy] activated` from logs.
    let logHits = [];
    try {
      const log = execFileSync('gh', ['run', 'view', String(runId), '--log'], {
        encoding: 'utf8',
        maxBuffer: 32 * 1024 * 1024,
        stdio: ['ignore', 'pipe', 'pipe'],
        windowsHide: true,
      });
      logHits = parseCiDeployLog(log);
    } catch {
      // Log unavailable or expired; skip log lookup.
    }

    if (artifactEntry) {
      const matchedHit = logHits.find((hit) => hit.indexSha256 === artifactEntry.indexSha256);
      results.push({
        ...artifactEntry,
        tag: matchedHit?.tag || artifactEntry.tag,
        ...(matchedHit?.releaseId ? { releaseId: matchedHit.releaseId } : {}),
      });
      continue;
    }

    for (const hit of logHits) {
      results.push({
        runId,
        tag: hit.tag || inferredTag,
        releaseId: hit.releaseId,
        headSha: run.headSha || '',
        createdAt: run.createdAt || '',
        indexSha256: hit.indexSha256,
        source: 'ci-log',
      });
    }
  }
  return results;
}

function main() {
  const args = parseArgs(process.argv.slice(2));
  const sshHost = args['ssh-host'] || PRODUCTION_SSH_HOST;
  const limit = Math.max(1, Math.min(100, Number(args.limit || 20) || 20));

  const snapshotStdout = execFileSync('ssh', ['-o', 'BatchMode=yes', sshHost, REMOTE_SNAPSHOT_CMD], {
    encoding: 'utf8',
    windowsHide: true,
  });
  const snapshot = parseProdSnapshot(snapshotStdout);
  const ciReleases = collectCiReleases(limit);
  const report = auditProdAgainstCi({ ...snapshot, ciReleases });

  if (args.json) {
    process.stdout.write(`${JSON.stringify(report, null, 2)}\n`);
  } else {
    process.stdout.write(`${formatAuditReport(report)}\n`);
  }
  if (report.hasUnverified) process.exitCode = 2;
}

if (import.meta.url === pathToFileURL(process.argv[1] || '').href) {
  main();
}
