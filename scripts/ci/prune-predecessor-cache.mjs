#!/usr/bin/env node
// Deletes superseded Actions cache entries on a ref while preserving the ref head's entries.
//
// Two modes:
//   1. Sweep mode (`--sweep`, used by `.github/workflows/cache-prune.yml` on `workflow_run`):
//      Lists all caches on `ref`, groups recognized cache keys into families via `familyOfKey`,
//      verifies `expectedSha` is still the current tip of `ref` (skipping if a newer commit landed),
//      checks whether any older-SHA run overlapped `[runStartedAt, now]` (protecting entries created
//      during an overlap so a late-saving older run cannot cause HEAD's entry to be deleted by
//      timestamp order), re-checks the ref tip before deleting, and deletes superseded entries, with every entry of a
//      retired family. With RETIRED_ONLY=true (a run starts) it deletes the retired families alone, whatever the ref tip.
//   2. Single-family mode (`--key <key> --prefix <prefix>`):
//      Verifies `expectedSha` is still the tip of `ref` (when supplied) and deletes entries in
//      `prefix` on `ref` strictly superseded by `key`.
//
// Transient API/network failures warn and exit 0 so a cache API hiccup never fails CI.
import { pathToFileURL } from 'node:url';

const MAX_PAGES = 10;
const PER_PAGE = 100;
const REQUEST_TIMEOUT_MS = 30_000;
const HEX_HASH = '[0-9a-f]{16,}';

// Every cache family saved by workflows in this repository. Ordered specific-first; each regex
// captures the canonical family identifier (group 1) so distinct OS/arch/tool/profile families
// never collide while successive commits/versions in the same family share one group.
export const CACHE_FAMILIES = [
  // release-gate.yml
  /^(computer-cargo-(?:Linux|macOS|Windows)-)/i,
  /^(computer-exe-(?:Linux|macOS|Windows)-)/i,
  /^(desktop-out-v8-)/i,
  /^(electron-(?:Linux|macOS|Windows)-(?:X64|ARM64)-)/i,
  /^(main-native-cargo-(?:Linux|macOS|Windows)-(?:X64|ARM64)-)/i,
  /^(relay-release-linux-(?:X64|ARM64)-)/i,
  /^(patch-test-cargo-)/i,
  /^(office-fonts-(?:Linux|macOS)-)/i,
  /^(browser-import-cargo-(?:Linux|macOS|Windows)-)/i,
  /^(secure-desktop-cargo-(?:Linux|macOS|Windows)-)/i,
  /^(window-cargo-(?:Linux|macOS|Windows)-)/i,
  /^(core-deps-(?:linux|macos|windows)-(?:X64|ARM64)-)/i,
  /^(mixdogd-dev-(?:linux|macos|windows)-(?:X64|ARM64)-(?:(?:zstd|gzip)-)?dev-controls-)/i,
  /^(mixdogd-dev-(?:linux|macos|windows)-(?:X64|ARM64)-nonshipping-)/i,
  /^(mixdogd-deps-(?:linux|macos|windows)-(?:X64|ARM64)-)/i,
  /^(core-clippy-(?:linux|macos|windows)-(?:X64|ARM64)-)/i,
  /^(core-lint-units-(?:linux|macos|windows)-(?:X64|ARM64)-)/i,
  /^(mixdogd-release-(?:linux|macos|windows)-(?:X64|ARM64)-shipping-)/i,
  /^(core-release-(?:linux|macos|windows)-(?:X64|ARM64)-shipping-)/i,
  // dependency-audit.yml
  /^(cargo-audit-(?:Linux|macOS|Windows)-)/i,
  // linux-native-tools.yml
  /^(native-glibc228-(?:x64|arm64)-(?:computer|graph|main-native)-)/i,
  // graph-release.yml
  /^(graph-cargo-(?:Linux|macOS|Windows)-(?:X64|ARM64)-)/i,
  /^(graph-deps-v1-(?:darwin|linux|win32)-(?:x64|arm64)-)/i,
  // desktop-package.yml (small compiled native helpers, the Intel node_modules + Windows TrustedSigning module)
  new RegExp(`^(desktop-browser-import-v1-(?:x64|arm64)-.+)-${HEX_HASH}$`, 'i'),
  new RegExp(`^(desktop-secure-desktop-v1-(?:x64|arm64)-.+)-${HEX_HASH}-signer-[0-9a-f]+$`, 'i'),
  new RegExp(`^(desktop-window-library-v2-(?:x64|arm64)-.+)-${HEX_HASH}$`, 'i'),
  new RegExp(
    `^(desktop-main-native-v1-(?:darwin|win32|linux)-(?:x64|arm64)-.+)-rust[^-]+-${HEX_HASH}-${HEX_HASH}$`,
    'i'
  ),
  new RegExp(`^(desktop-computer-native-v1-(?:darwin|win32|linux)-(?:x64|arm64)-.+)-rust[^-]+-${HEX_HASH}$`, 'i'),
  new RegExp(
    `^(desktop-node-modules-v1-.+-(?:darwin|win32|linux)-(?:x64|arm64))-(?:dependency-lock-v\\d+-)?${HEX_HASH}$`,
    'i'
  ),
  /^(trusted-signing-module-v1-)/i,
  // release.yml (stage-relay)
  /^(relay-web-precompress-v1-)/i,
  // mobile-android.yml
  /^(gradle-android-v1-(?:Linux|macOS|Windows)-)/i,
  // .github/actions/office-runtime/action.yml (Linux .deb cache used by linux-desktop-verify.yml)
  /^(office-debs-v1-(?:X64|ARM64)-)/i,
];

// Families no workflow saves or reads any more. Unread, they would still outlive release entries read less recently.
const RETIRED_FAMILIES = [
  /^spawn-deps-/i,
  /^graph-test-cargo-/i,
  /^core-release-(?:linux|macos|windows)-(?:X64|ARM64)-nolto-/i,
];
const isRetired = (entry) => RETIRED_FAMILIES.some((pattern) => pattern.test(entry?.key));

export function familyOfKey(key) {
  if (typeof key !== 'string' || !key) return null;
  for (const pattern of CACHE_FAMILIES) {
    const match = pattern.exec(key);
    if (match) return match[1].toLowerCase();
  }
  return null;
}

export function selectPredecessors(entries, { key, prefix, ref }) {
  if (!prefix) throw new Error('CACHE_PREFIX must not be empty');
  if (!key) throw new Error('CACHE_KEY must not be empty');
  const keyLower = key.toLowerCase();
  const prefixLower = prefix.toLowerCase();
  if (!keyLower.startsWith(prefixLower)) {
    throw new Error(`CACHE_KEY ${JSON.stringify(key)} does not start with CACHE_PREFIX ${JSON.stringify(prefix)}`);
  }
  if (keyLower === prefixLower) {
    return { saved: null, predecessors: [], reason: 'exact-prefix' };
  }

  const family = entries.filter(
    (entry) =>
      entry && typeof entry.key === 'string' && entry.ref === ref && entry.key.toLowerCase().startsWith(prefixLower)
  );

  let saved = null;
  for (const entry of family) {
    if (entry.key.toLowerCase() !== keyLower) continue;
    const ts = Date.parse(entry.created_at);
    if (!Number.isFinite(ts)) continue;
    if (!saved || ts > Date.parse(saved.created_at)) saved = entry;
  }
  if (!saved) {
    return { saved: null, predecessors: [], reason: 'saved-key-not-found' };
  }

  const savedAt = Date.parse(saved.created_at);
  const predecessors = family.filter((entry) => {
    if (entry.id === saved.id) return false;
    const ts = Date.parse(entry.created_at);
    return Number.isFinite(ts) && ts <= savedAt;
  });
  return { saved, predecessors, reason: null };
}

export function selectSweepPredecessors(entries, { ref, protectedSinceMs = null }) {
  const byFamily = new Map();
  const predecessors = [];
  for (const entry of entries) {
    if (!entry || typeof entry.key !== 'string' || entry.ref !== ref) continue;
    if (isRetired(entry)) {
      predecessors.push(entry);
      continue;
    }
    const ts = Date.parse(entry.created_at);
    if (!Number.isFinite(ts)) continue;
    const family = familyOfKey(entry.key);
    if (!family) continue;
    let list = byFamily.get(family);
    if (!list) {
      list = [];
      byFamily.set(family, list);
    }
    list.push({ entry, ts });
  }

  const kept = [];
  for (const [family, items] of byFamily) {
    items.sort((a, b) => b.ts - a.ts || (Number(b.entry.id) || 0) - (Number(a.entry.id) || 0));
    kept.push({ family, entry: items[0].entry });
    for (let i = 1; i < items.length; i += 1) {
      if (protectedSinceMs !== null && items[i].ts >= protectedSinceMs) {
        kept.push({ family, entry: items[i].entry });
      } else {
        predecessors.push(items[i].entry);
      }
    }
  }
  return { kept, predecessors, families: byFamily.size };
}

export function computeProtectedSinceMs(runs, { expectedSha, runStartedAt, currentRunId = null }) {
  const runStartMs = Date.parse(runStartedAt);
  if (!Number.isFinite(runStartMs) || !expectedSha) return null;
  const expectedLower = expectedSha.toLowerCase();
  let earliest = null;
  for (const run of runs) {
    if (!run || (currentRunId !== null && String(run.id) === String(currentRunId))) continue;
    if (run.name === 'Cache Prune') continue;
    if (typeof run.head_sha !== 'string' || run.head_sha.toLowerCase() === expectedLower) continue;
    const active = run.status === 'in_progress' || run.status === 'queued';
    const updatedMs = Date.parse(run.updated_at);
    const overlapped = active || (Number.isFinite(updatedMs) && updatedMs >= runStartMs);
    if (!overlapped) continue;
    const otherStartMs = Date.parse(run.run_started_at ?? run.created_at);
    const candidate = Number.isFinite(otherStartMs) ? Math.min(runStartMs, otherStartMs) : runStartMs;
    earliest = earliest === null ? candidate : Math.min(earliest, candidate);
  }
  return earliest;
}

function makeHeaders(token, accept = 'application/vnd.github+json') {
  return {
    Authorization: `Bearer ${token}`,
    Accept: accept,
    'X-GitHub-Api-Version': '2022-11-28',
    'User-Agent': 'mixdog-ci-prune-predecessor-cache',
  };
}

async function fetchRefHeadSha({ base, repo, ref, token, fetchImpl, warn }) {
  const url = `${base}/repos/${repo}/commits/${encodeURIComponent(ref)}`;
  let res;
  try {
    res = await fetchImpl(url, {
      headers: makeHeaders(token, 'application/vnd.github.sha'),
      signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS),
    });
  } catch (error) {
    warn(`::warning::[prune-predecessor-cache] ref head lookup failed: ${error?.message ?? error}`);
    return { sha: null, error: 'ref-head-error' };
  }
  if (!res.ok) {
    warn(`::warning::[prune-predecessor-cache] ref head lookup returned HTTP ${res.status} for ${ref}`);
    return { sha: null, error: `ref-head-http-${res.status}` };
  }
  let text;
  try {
    text = (await res.text()).trim();
  } catch (error) {
    warn(`::warning::[prune-predecessor-cache] ref head read failed: ${error?.message ?? error}`);
    return { sha: null, error: 'ref-head-read-error' };
  }
  if (!/^[0-9a-f]{40}$/i.test(text)) {
    warn(`::warning::[prune-predecessor-cache] unexpected ref head SHA for ${ref}: ${JSON.stringify(text)}`);
    return { sha: null, error: 'ref-head-invalid' };
  }
  return { sha: text.toLowerCase(), error: null };
}

async function listCaches({ base, repo, ref, prefix, token, fetchImpl, warn }) {
  const headers = makeHeaders(token);
  const entries = [];
  for (let page = 1; page <= MAX_PAGES; page += 1) {
    const keyParam = prefix ? `&key=${encodeURIComponent(prefix)}` : '';
    const url = `${base}/repos/${repo}/actions/caches?ref=${encodeURIComponent(ref)}${keyParam}&per_page=${PER_PAGE}&page=${page}`;
    let res;
    try {
      res = await fetchImpl(url, { headers, signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS) });
    } catch (error) {
      warn(`::warning::[prune-predecessor-cache] list request failed: ${error?.message ?? error}`);
      return { entries: null, error: 'list-error' };
    }
    if (!res.ok) {
      warn(`::warning::[prune-predecessor-cache] list returned HTTP ${res.status} for ${prefix || ref}`);
      return { entries: null, error: `list-http-${res.status}` };
    }
    let body;
    try {
      body = await res.json();
    } catch (error) {
      warn(`::warning::[prune-predecessor-cache] invalid list JSON: ${error?.message ?? error}`);
      return { entries: null, error: 'list-json-error' };
    }
    const batch = Array.isArray(body?.actions_caches) ? body.actions_caches : [];
    entries.push(...batch);
    if (batch.length < PER_PAGE) break;
  }
  return { entries, error: null };
}

async function listRecentRuns({ base, repo, branch, token, fetchImpl, warn }) {
  const url = `${base}/repos/${repo}/actions/runs?branch=${encodeURIComponent(branch)}&per_page=30`;
  let res;
  try {
    res = await fetchImpl(url, { headers: makeHeaders(token), signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS) });
  } catch (error) {
    warn(`::warning::[prune-predecessor-cache] runs list failed: ${error?.message ?? error}`);
    return { runs: null, error: 'runs-list-error' };
  }
  if (!res.ok) {
    warn(`::warning::[prune-predecessor-cache] runs list returned HTTP ${res.status} for branch ${branch}`);
    return { runs: null, error: `runs-list-http-${res.status}` };
  }
  let body;
  try {
    body = await res.json();
  } catch (error) {
    warn(`::warning::[prune-predecessor-cache] invalid runs list JSON: ${error?.message ?? error}`);
    return { runs: null, error: 'runs-list-json-error' };
  }
  return { runs: Array.isArray(body?.workflow_runs) ? body.workflow_runs : [], error: null };
}

async function deleteEntries({ base, repo, predecessors, token, fetchImpl, warn }) {
  const headers = makeHeaders(token);
  const deleted = [];
  let freedBytes = 0;
  for (const entry of predecessors) {
    const url = `${base}/repos/${repo}/actions/caches/${encodeURIComponent(String(entry.id))}`;
    let res;
    try {
      res = await fetchImpl(url, { method: 'DELETE', headers, signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS) });
    } catch (error) {
      warn(`::warning::[prune-predecessor-cache] delete ${entry.id} (${entry.key}) failed: ${error?.message ?? error}`);
      continue;
    }
    if (res.status === 204 || res.status === 200) {
      deleted.push(entry);
      freedBytes += Number(entry.size_in_bytes) || 0;
    } else if (res.status !== 404) {
      warn(`::warning::[prune-predecessor-cache] delete ${entry.id} (${entry.key}) returned HTTP ${res.status}`);
    }
  }
  return { deleted, freedBytes };
}

export async function prunePredecessorCaches({
  repo,
  ref,
  key,
  prefix,
  expectedSha = null,
  token,
  apiUrl = 'https://api.github.com',
  fetchImpl = globalThis.fetch,
  log = (msg) => console.log(msg),
  warn = (msg) => console.warn(msg),
}) {
  if (!repo || !/^[^/\s]+\/[^/\s]+$/.test(repo)) {
    throw new Error(`invalid GITHUB_REPOSITORY: ${JSON.stringify(repo)}`);
  }
  if (!ref) throw new Error('GITHUB_REF must not be empty');
  if (!prefix) throw new Error('CACHE_PREFIX must not be empty');
  if (!key) throw new Error('CACHE_KEY must not be empty');
  if (!key.toLowerCase().startsWith(prefix.toLowerCase())) {
    throw new Error(`CACHE_KEY ${JSON.stringify(key)} does not start with CACHE_PREFIX ${JSON.stringify(prefix)}`);
  }
  if (key.toLowerCase() === prefix.toLowerCase()) {
    log(`[prune-predecessor-cache] key equals prefix (${prefix}); nothing to prune`);
    return { deleted: [], skipped: 'exact-prefix' };
  }
  if (!token) {
    warn('[prune-predecessor-cache] missing GH_TOKEN; skipping predecessor cleanup');
    return { deleted: [], skipped: 'missing-token' };
  }

  const base = apiUrl.replace(/\/+$/, '');
  if (expectedSha) {
    const head = await fetchRefHeadSha({ base, repo, ref, token, fetchImpl, warn });
    if (head.error) return { deleted: [], skipped: head.error };
    if (head.sha !== expectedSha.toLowerCase()) {
      log(`[prune-predecessor-cache] skipping: ${ref} head is ${head.sha}, not run SHA ${expectedSha}`);
      return { deleted: [], skipped: 'not-ref-head' };
    }
  }

  const listed = await listCaches({ base, repo, ref, prefix, token, fetchImpl, warn });
  if (listed.error) return { deleted: [], skipped: listed.error };

  const { predecessors, reason } = selectPredecessors(listed.entries, { key, prefix, ref });
  if (reason) {
    log(`[prune-predecessor-cache] skipped (${reason}) for key ${key}`);
    return { deleted: [], skipped: reason };
  }
  if (!predecessors.length) {
    log(`[prune-predecessor-cache] no superseded caches for prefix ${prefix} on ${ref}`);
    return { deleted: [], skipped: null };
  }

  if (expectedSha) {
    const recheck = await fetchRefHeadSha({ base, repo, ref, token, fetchImpl, warn });
    if (recheck.error) return { deleted: [], skipped: recheck.error };
    if (recheck.sha !== expectedSha.toLowerCase()) {
      log(`[prune-predecessor-cache] aborting before delete: ${ref} moved to ${recheck.sha}`);
      return { deleted: [], skipped: 'ref-moved' };
    }
  }

  const { deleted, freedBytes } = await deleteEntries({ base, repo, predecessors, token, fetchImpl, warn });
  log(
    `[prune-predecessor-cache] deleted ${deleted.length}/${predecessors.length} superseded cache(s) for ${prefix} (${(freedBytes / 1048576).toFixed(1)} MiB freed)`
  );
  return { deleted, skipped: null };
}

export async function sweepRefCaches({
  repo,
  ref,
  branch = null,
  expectedSha = null,
  runStartedAt = null,
  currentRunId = null,
  retiredOnly = false,
  token,
  apiUrl = 'https://api.github.com',
  fetchImpl = globalThis.fetch,
  log = (msg) => console.log(msg),
  warn = (msg) => console.warn(msg),
}) {
  if (!repo || !/^[^/\s]+\/[^/\s]+$/.test(repo)) {
    throw new Error(`invalid GITHUB_REPOSITORY: ${JSON.stringify(repo)}`);
  }
  if (!ref) throw new Error('GITHUB_REF must not be empty');
  if (!token) {
    warn('[prune-predecessor-cache] missing GH_TOKEN; skipping cache sweep');
    return { deleted: [], skipped: 'missing-token' };
  }

  const base = apiUrl.replace(/\/+$/, '');
  if (retiredOnly) {
    const listed = await listCaches({ base, repo, ref, prefix: '', token, fetchImpl, warn });
    if (listed.error) return { deleted: [], skipped: listed.error };
    const predecessors = listed.entries.filter((entry) => entry.ref === ref && isRetired(entry));
    const { deleted, freedBytes } = await deleteEntries({ base, repo, predecessors, token, fetchImpl, warn });
    log(
      `[prune-predecessor-cache] deleted ${deleted.length}/${predecessors.length} cache(s) of retired families on ${ref} (${(freedBytes / 1048576).toFixed(1)} MiB freed)`
    );
    return { deleted, skipped: null };
  }
  if (expectedSha) {
    const head = await fetchRefHeadSha({ base, repo, ref, token, fetchImpl, warn });
    if (head.error) return { deleted: [], skipped: head.error };
    if (head.sha !== expectedSha.toLowerCase()) {
      log(`[prune-predecessor-cache] skipping sweep: ${ref} head is ${head.sha}, not run SHA ${expectedSha}`);
      return { deleted: [], skipped: 'not-ref-head' };
    }
  }

  let protectedSinceMs = null;
  const resolvedBranch = branch ?? (ref.startsWith('refs/heads/') ? ref.slice('refs/heads/'.length) : null);
  if (expectedSha && runStartedAt && resolvedBranch) {
    const recent = await listRecentRuns({ base, repo, branch: resolvedBranch, token, fetchImpl, warn });
    if (recent.error) return { deleted: [], skipped: recent.error };
    protectedSinceMs = computeProtectedSinceMs(recent.runs, { expectedSha, runStartedAt, currentRunId });
    if (protectedSinceMs !== null) {
      log(
        `[prune-predecessor-cache] older-SHA run overlapped; protecting entries created since ${new Date(protectedSinceMs).toISOString()}`
      );
    }
  }

  const listed = await listCaches({ base, repo, ref, prefix: '', token, fetchImpl, warn });
  if (listed.error) return { deleted: [], skipped: listed.error };

  const { predecessors, families } = selectSweepPredecessors(listed.entries, { ref, protectedSinceMs });
  if (!predecessors.length) {
    log(`[prune-predecessor-cache] no superseded caches across ${families} managed family/families on ${ref}`);
    return { deleted: [], skipped: null };
  }

  if (expectedSha) {
    const recheck = await fetchRefHeadSha({ base, repo, ref, token, fetchImpl, warn });
    if (recheck.error) return { deleted: [], skipped: recheck.error };
    if (recheck.sha !== expectedSha.toLowerCase()) {
      log(`[prune-predecessor-cache] aborting sweep before delete: ${ref} moved to ${recheck.sha}`);
      return { deleted: [], skipped: 'ref-moved' };
    }
  }

  const { deleted, freedBytes } = await deleteEntries({ base, repo, predecessors, token, fetchImpl, warn });
  log(
    `[prune-predecessor-cache] swept ${deleted.length}/${predecessors.length} superseded cache(s) across ${families} family/families on ${ref} (${(freedBytes / 1048576).toFixed(1)} MiB freed)`
  );
  return { deleted, skipped: null };
}

function parseArgs(argv) {
  const args = { sweep: false };
  for (let i = 0; i < argv.length; i += 1) {
    if (argv[i] === '--sweep') {
      args.sweep = true;
    } else if (argv[i].startsWith('--') && i + 1 < argv.length) {
      args[argv[i].slice(2)] = argv[i + 1];
      i += 1;
    }
  }
  return args;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const args = parseArgs(process.argv.slice(2));
  const common = {
    repo: args.repo ?? process.env.GITHUB_REPOSITORY,
    ref: args.ref ?? process.env.CACHE_REF ?? process.env.GITHUB_REF,
    expectedSha: args.sha ?? process.env.EXPECTED_SHA ?? null,
    token: process.env.GH_TOKEN ?? process.env.GITHUB_TOKEN,
    apiUrl: process.env.GITHUB_API_URL || 'https://api.github.com',
  };
  if (args.sweep) {
    await sweepRefCaches({
      ...common,
      branch: args.branch ?? process.env.CACHE_BRANCH ?? null,
      runStartedAt: args['run-started-at'] ?? process.env.RUN_STARTED_AT ?? null,
      currentRunId: args['run-id'] ?? process.env.TRIGGER_RUN_ID ?? null,
      retiredOnly: process.env.RETIRED_ONLY === 'true',
    });
  } else {
    await prunePredecessorCaches({
      ...common,
      key: args.key ?? process.env.CACHE_KEY,
      prefix: args.prefix ?? process.env.CACHE_PREFIX,
    });
  }
}
