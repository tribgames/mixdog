const KINDS = ['worktrees', 'temporary', 'conversations', 'agentWork', 'media', 'attachments', 'other'];
const REFUSABLE = new Set(['conversations', 'media', 'attachments']);
let runs = 0;

export const storageItem = (id, kind, bytes, { subject = id, name = id, detail = {}, ...rest } = {}) => ({
  id,
  subject,
  kind,
  name,
  detail,
  bytes,
  measuring: false,
  safe: !rest.inUse && !REFUSABLE.has(kind),
  ...rest,
});

/** The core's side of `storage/*` over `items`, as the page's link (storage-link.ts) reaches it. Deletions stand still
 *  until `step` moves them. */
export function fakeStorageCore(items = []) {
  const held = new Map(items.map((item) => [item.id, item]));
  const announced = new Set();
  const reconnected = new Set();
  const calls = [];
  /** The conversations that show an item, by its id. */
  const shownIn = new Map();
  /** What goes with a worktree, by its id: what its row tells when not set, null once it is not what was listed. */
  const losses = new Map();
  const lossOf = ({ id, detail: { uncommitted, unmerged } }) => {
    if (losses.has(id)) return losses.get(id);
    if (!uncommitted && !unmerged) return null;
    return { id, ...(uncommitted ? { uncommitted } : {}), ...(unmerged ? { unmerged } : {}), stamp: `work in ${id}` };
  };
  let run;
  let measuring = false;
  let measuredAt;
  const bytesOf = (list) => list.reduce((sum, { bytes }) => sum + bytes, 0);
  const summary = () => {
    const all = [...held.values()];
    const safe = all.filter((item) => item.safe);
    return {
      totalBytes: bytesOf(all),
      kinds: KINDS.map((kind) => {
        const mine = all.filter((item) => item.kind === kind);
        return { kind, bytes: bytesOf(mine), measuring, cleanable: mine.some((item) => !item.inUse) };
      }),
      safeBytes: bytesOf(safe),
      safeCount: safe.length,
      measuring,
      ...(measuredAt === undefined ? {} : { measuredAt }),
      ...(run ? { clean: run } : {}),
    };
  };
  const tell = (method, params) => {
    for (const listener of [...announced]) listener({ method, params });
  };
  const step = (change) => {
    const failed = change.failures ? { failed: change.failures.length } : {};
    run = { ...run, ...failed, ...change, seq: run.seq + 1 };
    tell('storage/clean/updated', { run });
  };
  const answers = {
    'storage/getStorageSummary': () => summary(),
    'storage/listStorageItems': ({ query: { kind, safe, cursor, limit = 100 } }) => {
      const all = [...held.values()].filter((item) => (kind ? item.kind === kind : item.safe === safe));
      all.sort((left, right) => right.bytes - left.bytes);
      if (!kind) all.sort((left, right) => KINDS.indexOf(left.kind) - KINDS.indexOf(right.kind));
      const from = Number(cursor ?? 0);
      const next = from + limit;
      return {
        items: all.slice(from, next),
        ...(next < all.length ? { nextCursor: String(next) } : {}),
        total: all.length,
        totalBytes: bytesOf(all),
        measuring,
      };
    },
    'storage/previewStorageClean': ({ input: { ids } }) => {
      const chosen = [...held.values()].filter((item) => ids.includes(item.id) && !item.inUse);
      const conversations = new Set(chosen.flatMap(({ id }) => shownIn.get(id) ?? [])).size;
      const lost = chosen.flatMap((item) => lossOf(item) ?? []);
      return { count: chosen.length, bytes: bytesOf(chosen), conversations, ...(lost.length ? { losses: lost } : {}) };
    },
    'storage/cleanStorage': ({ input: { ids, kind } }) => {
      const chosen = new Set(ids);
      const others = [...held.values()].filter((item) => (kind ? item.kind === kind && !item.inUse : item.safe));
      const left = others.filter(({ id }) => !chosen.has(id)).length;
      if (run?.state === 'running' || run?.state === 'stopping') return { started: false, run, left };
      runs += 1;
      const startedAt = 1_700_000_000_000 + runs;
      run = {
        runId: `run-${runs}`,
        ...(kind ? { kind } : {}),
        seq: 1,
        state: 'running',
        total: ids.length,
        done: 0,
        freedBytes: 0,
        failed: 0,
        failures: [],
        startedAt,
      };
      return { started: true, run, left };
    },
    'storage/cancelStorageClean': () => {
      step({ state: 'stopping' });
      return { cancelled: true };
    },
  };
  const listen = (listeners, listener) => {
    listeners.add(listener);
    return () => listeners.delete(listener);
  };
  return {
    calls,
    held,
    shownIn,
    losses,
    answers,
    link: {
      call: async (method, params) => {
        calls.push([method, params]);
        return structuredClone(await answers[method](params));
      },
      onAnnounced: (listener) => listen(announced, listener),
      onReconnected: (listener) => listen(reconnected, listener),
    },
    /** Moves the deletion on; one that another device started when `run` names it. */
    step(change) {
      if (!run || (change.runId && change.runId !== run.runId))
        run = { seq: 0, failed: 0, failures: [], freedBytes: 0, ...change };
      step(change);
    },
    measure(now) {
      if (measuring && !now) measuredAt = 1_700_000_000_000;
      measuring = now;
      tell('storage/summary/updated', { summary: summary() });
    },
    reconnect() {
      for (const listener of [...reconnected]) listener();
    },
  };
}
