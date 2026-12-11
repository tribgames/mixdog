import { appendFile, mkdir, readFile, rename, rm, writeFile } from 'node:fs/promises';
import { basename, dirname, extname, join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const RECEIPT_SCHEMA_VERSION = 1;
// `staged`: installed with -NoLaunch, not proven serving (the previous generation is kept until a launch proves it).
const TERMINAL_STATUSES = new Set(['completed', 'failed', 'staged']);

export function historyPathForReceipt(receiptPath) {
  const resolved = resolve(receiptPath);
  const ext = extname(resolved);
  const stem = basename(resolved, ext);
  return join(dirname(resolved), `${stem}-history.jsonl`);
}

function normalizeIsoUtc(value) {
  if (value == null || value === '') return null;
  const date = value instanceof Date ? value : new Date(String(value));
  const ms = date.getTime();
  if (!Number.isFinite(ms)) {
    throw new Error(`Invalid UTC timestamp: ${String(value)}`);
  }
  return date.toISOString();
}

function isPlainObject(value) {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function mergeStepObjects(previousSteps, nextSteps) {
  const merged = {};
  if (isPlainObject(previousSteps)) {
    for (const [key, value] of Object.entries(previousSteps)) {
      if (value !== undefined) merged[key] = value;
    }
  }
  if (isPlainObject(nextSteps)) {
    for (const [key, value] of Object.entries(nextSteps)) {
      if (value !== undefined) merged[key] = value;
    }
  }
  return merged;
}

function mergeVpsSection(previousVps, nextVps) {
  if (!isPlainObject(previousVps) && !isPlainObject(nextVps)) return null;
  const prev = isPlainObject(previousVps) ? previousVps : {};
  const next = isPlainObject(nextVps) ? nextVps : {};
  const steps = mergeStepObjects(prev.steps, next.steps);
  const merged = { ...prev, ...next };
  if (Object.keys(steps).length > 0) merged.steps = steps;
  return merged;
}

function normalizeTimeline(entries) {
  if (!Array.isArray(entries)) return [];
  return entries
    .filter((entry) => isPlainObject(entry) && typeof entry.status === 'string')
    .map((entry) => ({
      status: entry.status,
      at: normalizeIsoUtc(entry.at) ?? String(entry.at ?? ''),
      ...(entry.pid !== undefined ? { pid: entry.pid } : {}),
      ...(entry.detail ? { detail: String(entry.detail) } : {}),
    }));
}

function sameInstant(left, right) {
  const leftIso = normalizeIsoUtc(left);
  const rightIso = normalizeIsoUtc(right);
  if (!leftIso || !rightIso) return false;
  return Date.parse(leftIso) === Date.parse(rightIso);
}

export function mergeDeployReceipt(previous, update, now = new Date()) {
  const nowIso = normalizeIsoUtc(now);
  const updateStartedAt = normalizeIsoUtc(update.startedAt);
  const previousStartedAt = isPlainObject(previous) ? normalizeIsoUtc(previous.startedAt) : null;
  const continuePrevious =
    isPlainObject(previous) &&
    (Boolean(update.continuePrevious) ||
      (updateStartedAt !== null && previousStartedAt !== null && sameInstant(updateStartedAt, previousStartedAt)));

  const base = continuePrevious ? previous : null;
  const startedAt = (continuePrevious && previousStartedAt) || updateStartedAt || nowIso;
  const elapsedMs = Math.max(0, Math.round(Date.parse(nowIso) - Date.parse(startedAt)));

  const snapshot = isPlainObject(update.snapshot)
    ? mergeStepObjects(base?.snapshot, update.snapshot)
    : isPlainObject(base?.snapshot)
      ? mergeStepObjects(base.snapshot, null)
      : null;

  const vps = mergeVpsSection(base?.vps, update.vps);
  const steps = mergeStepObjects(base?.steps, update.steps);
  const timeline = normalizeTimeline(base?.timeline);
  const status = String(update.status || base?.status || 'running');
  const detail = update.detail !== undefined ? String(update.detail) : '';

  if (update.status) {
    timeline.push({
      status,
      at: nowIso,
      ...(update.pid !== undefined && update.pid !== null ? { pid: Number(update.pid) } : {}),
      ...(detail ? { detail } : {}),
    });
  }

  const alreadyRecorded = Boolean(base?.historyRecorded);
  const shouldAppendHistory = TERMINAL_STATUSES.has(status) && !alreadyRecorded && !update.skipHistory;

  const receipt = {
    schemaVersion: RECEIPT_SCHEMA_VERSION,
    mode: String(update.mode || base?.mode || 'deploy-local'),
    // The deploy this receipt belongs to: a deploy waits only for its own terminal status.
    deployId: String(update.deployId || base?.deployId || ''),
    status,
    detail,
    pid: update.pid !== undefined && update.pid !== null ? Number(update.pid) : (base?.pid ?? null),
    startedAt,
    at: nowIso,
    elapsedMs,
    snapshot,
    ...(vps ? { vps } : {}),
    ...(Object.keys(steps).length > 0 ? { steps } : {}),
    timeline,
    historyRecorded: alreadyRecorded || shouldAppendHistory,
  };

  return { receipt, shouldAppendHistory };
}

function historyRecordFromReceipt(receipt) {
  const { historyRecorded: _ignored, ...record } = receipt;
  return record;
}

async function readJsonOrNull(filePath) {
  try {
    return JSON.parse(await readFile(filePath, 'utf8'));
  } catch (error) {
    if (error?.code === 'ENOENT' || error instanceof SyntaxError) return null;
    throw error;
  }
}

async function writeAtomicJson(filePath, data) {
  await mkdir(dirname(filePath), { recursive: true });
  const tempPath = `${filePath}.${process.pid}.${Date.now()}.tmp`;
  await writeFile(tempPath, `${JSON.stringify(data)}\n`, 'utf8');
  for (let attempt = 1; ; attempt += 1) {
    try {
      await rename(tempPath, filePath);
      return;
    } catch (error) {
      if (!['EPERM', 'EBUSY', 'EACCES'].includes(error?.code) || attempt >= 10) {
        await rm(tempPath, { force: true }).catch(() => {});
        throw error;
      }
      await new Promise((resolveDelay) => setTimeout(resolveDelay, 50 * attempt));
    }
  }
}

export async function writeDeployReceipt({ receiptPath, update, now = new Date() }) {
  const resolved = resolve(receiptPath);
  const previous = await readJsonOrNull(resolved);
  const { receipt, shouldAppendHistory } = mergeDeployReceipt(previous, update, now);
  await writeAtomicJson(resolved, receipt);
  if (shouldAppendHistory) {
    const historyPath = historyPathForReceipt(resolved);
    await mkdir(dirname(historyPath), { recursive: true });
    await appendFile(historyPath, `${JSON.stringify(historyRecordFromReceipt(receipt))}\n`, 'utf8');
  }
  return { receipt, appendedHistory: shouldAppendHistory, historyPath: historyPathForReceipt(resolved) };
}

export async function appendDeployHistory({ receiptPath, record, now = new Date() }) {
  const resolved = resolve(receiptPath);
  const nowIso = normalizeIsoUtc(record.at ?? now);
  const startedAt = normalizeIsoUtc(record.startedAt ?? nowIso);
  const elapsedMs =
    typeof record.elapsedMs === 'number' && Number.isFinite(record.elapsedMs)
      ? Math.max(0, Math.round(record.elapsedMs))
      : Math.max(0, Math.round(Date.parse(nowIso) - Date.parse(startedAt)));
  const normalized = {
    schemaVersion: RECEIPT_SCHEMA_VERSION,
    mode: String(record.mode || 'deploy-vps'),
    status: String(record.status || 'completed'),
    detail: record.detail !== undefined ? String(record.detail) : '',
    ...(record.pid !== undefined && record.pid !== null ? { pid: Number(record.pid) } : {}),
    startedAt,
    at: nowIso,
    elapsedMs,
    ...(isPlainObject(record.snapshot) ? { snapshot: record.snapshot } : {}),
    ...(isPlainObject(record.vps) ? { vps: record.vps } : {}),
    ...(isPlainObject(record.steps) ? { steps: record.steps } : {}),
    ...(Array.isArray(record.timeline) ? { timeline: normalizeTimeline(record.timeline) } : {}),
  };
  const historyPath = historyPathForReceipt(resolved);
  await mkdir(dirname(historyPath), { recursive: true });
  await appendFile(historyPath, `${JSON.stringify(normalized)}\n`, 'utf8');
  return { record: normalized, historyPath };
}

function parseArgs(argv) {
  const args = {};
  for (const entry of argv) {
    const match = /^--([^=]+)=(.*)$/s.exec(entry);
    if (match) args[match[1]] = match[2];
  }
  return args;
}

async function readStdinText() {
  const chunks = [];
  for await (const chunk of process.stdin) chunks.push(chunk);
  return Buffer.concat(chunks).toString('utf8');
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  const action = args.action;
  const receiptPath = args.receipt;
  if (!action || !receiptPath) {
    throw new Error('Usage: deploy-receipt.mjs --action=update|append-history --receipt=<path>');
  }
  const rawPayload = args.payloadFile
    ? await readFile(resolve(args.payloadFile), 'utf8')
    : args.payload || (await readStdinText());
  const cleaned = rawPayload.replace(/^\uFEFF/, '').trim();
  const payload = cleaned ? JSON.parse(cleaned) : {};
  if (action === 'update') {
    const result = await writeDeployReceipt({ receiptPath, update: payload });
    process.stdout.write(`${JSON.stringify(result.receipt)}\n`);
    return;
  }
  if (action === 'append-history') {
    const result = await appendDeployHistory({ receiptPath, record: payload });
    process.stdout.write(`${JSON.stringify(result.record)}\n`);
    return;
  }
  throw new Error(`Unknown deploy-receipt action: ${action}`);
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  await main();
}
