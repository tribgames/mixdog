import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';

/** Parses `<index>/<count>` (1-based shard index and positive shard count). */
export function parseShardSpec(value) {
  const match = /^(\d+)\/(\d+)$/.exec(String(value ?? '').trim());
  if (!match) throw new Error(`--test-shard requires <index>/<count> (got ${JSON.stringify(value)})`);
  const index = Number.parseInt(match[1], 10);
  const count = Number.parseInt(match[2], 10);
  if (!Number.isInteger(index) || !Number.isInteger(count) || count < 1 || index < 1 || index > count) {
    throw new Error(`--test-shard index must be between 1 and count (got ${JSON.stringify(value)})`);
  }
  return { index, count };
}

/** Extracts `--test-shard` from node args so weighted sharding handles partitioning instead of Node's index stride. */
export function extractShardOption(nodeArgs) {
  const rest = [];
  let shard = null;
  for (let i = 0; i < nodeArgs.length; i += 1) {
    const arg = nodeArgs[i];
    if (arg === '--test-shard') {
      if (i + 1 >= nodeArgs.length) throw new Error('--test-shard requires a value');
      shard = parseShardSpec(nodeArgs[++i]);
      continue;
    }
    if (arg.startsWith('--test-shard=')) {
      shard = parseShardSpec(arg.slice('--test-shard='.length));
      continue;
    }
    rest.push(arg);
  }
  return { shard, rest };
}

const isPositiveMs = (ms) => typeof ms === 'number' && Number.isFinite(ms) && ms > 0;
const heaviestFirst = (a, b) => b.weight - a.weight || (a.file < b.file ? -1 : a.file > b.file ? 1 : 0);

export function weightForFile(file, { weights = {}, dirDefaults = {}, defaultMs = 1000 } = {}) {
  const exact = weights[file];
  if (isPositiveMs(exact)) return exact;
  let bestPrefix = '';
  let bestWeight = null;
  for (const [prefix, ms] of Object.entries(dirDefaults)) {
    if (isPositiveMs(ms) && file.startsWith(prefix) && prefix.length > bestPrefix.length) {
      bestPrefix = prefix;
      bestWeight = ms;
    }
  }
  if (bestWeight !== null) return bestWeight;
  return isPositiveMs(defaultMs) ? defaultMs : 1000;
}

/** The files whose place in a shard is a guess: they have no measured weight of their own. */
export function unweightedFiles(files, { weights = {} } = {}) {
  return files.filter((file) => !isPositiveMs(weights[file]));
}

/**
 * Partitions `files` into `count` buckets using Longest Processing Time (LPT) greedy assignment.
 * Every file appears in exactly one bucket; unknown files receive their directory or lane default weight.
 * Files listed in `pins` (`{ [file]: 1..count }`) are placed in their pinned bucket before greedy balancing.
 * Within each bucket, files are ordered heaviest-first so concurrent workers avoid late straggler tails.
 */
export function partitionWeighted(files, { count, weights = {}, dirDefaults = {}, defaultMs = 1000, pins = {} }) {
  if (!Number.isInteger(count) || count < 1) throw new Error(`shard count must be a positive integer (got ${count})`);
  const unique = [...new Set(files)].sort();
  const buckets = Array.from({ length: count }, () => ({ load: 0, entries: [] }));
  const unpinned = [];

  for (const file of unique) {
    const weight = weightForFile(file, { weights, dirDefaults, defaultMs });
    const pinnedShard = pins[file];
    if (pinnedShard !== undefined) {
      if (!Number.isInteger(pinnedShard) || pinnedShard < 1 || pinnedShard > count) {
        throw new Error(`pin for ${file} targets shard ${pinnedShard}, outside 1..${count}`);
      }
      const bucket = buckets[pinnedShard - 1];
      bucket.entries.push({ file, weight });
      bucket.load += weight;
    } else {
      unpinned.push({ file, weight });
    }
  }

  unpinned.sort(heaviestFirst);

  for (const entry of unpinned) {
    let target = 0;
    for (let i = 1; i < buckets.length; i += 1) {
      if (buckets[i].load < buckets[target].load) target = i;
    }
    buckets[target].entries.push(entry);
    buckets[target].load += entry.weight;
  }

  return buckets.map((bucket) => bucket.entries.sort(heaviestFirst).map((entry) => entry.file));
}

export function selectWeightedShard(files, { index, count, weights, dirDefaults, defaultMs, pins }) {
  const { index: validIndex, count: validCount } = parseShardSpec(`${index}/${count}`);
  return partitionWeighted(files, { count: validCount, weights, dirDefaults, defaultMs, pins })[validIndex - 1];
}

export function loadShardWeights(filePath, lane, cwd = process.cwd()) {
  const fullPath = resolve(cwd, filePath);
  const raw = JSON.parse(readFileSync(fullPath, 'utf8'));
  const config = raw?.lanes?.[lane];
  if (!config || typeof config !== 'object') {
    throw new Error(`shard weights file ${fullPath} has no configuration for lane "${lane}"`);
  }
  return {
    defaultMs: config.defaultMs ?? 1000,
    dirDefaults: config.dirDefaults ?? {},
    pins: config.pins ?? {},
    weights: config.weights ?? {},
  };
}
