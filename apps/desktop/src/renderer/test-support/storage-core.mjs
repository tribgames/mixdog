const KINDS = ['worktrees', 'temporary', 'conversations', 'agentWork', 'media', 'attachments', 'other'];
const REFUSABLE = new Set(['conversations', 'media', 'attachments']);
let runs = 0;

export const storageItem = (id, kind, bytes, { name = id, detail = {}, ...rest } = {}) => ({
  id,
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
  let run;
  let measuring = false;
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
      ...(run ? { clean: run } : {}),
    };
  };
  const tell = (method, params) => {
    for (const listener of [...announced]) listener({ method, params });
  };
  const step = (change) => {
    run = { ...run, ...change, seq: run.seq + 1 };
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
    'storage/cleanStorage': ({ input: { ids } }) => {
      if (run?.state === 'running' || run?.state === 'stopping') return { started: false, run };
      runs += 1;
      const startedAt = 1_700_000_000_000 + runs;
      run = {
        runId: `run-${runs}`,
        seq: 1,
        state: 'running',
        total: ids.length,
        done: 0,
        freedBytes: 0,
        failures: [],
        startedAt,
      };
      return { started: true, run };
    },
    'storage/cancelStorageClean': () => {
      step({ state: 'stopping' });
      return { run };
    },
  };
  const listen = (listeners, listener) => {
    listeners.add(listener);
    return () => listeners.delete(listener);
  };
  return {
    calls,
    held,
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
        run = { seq: 0, failures: [], freedBytes: 0, ...change };
      step(change);
    },
    measure(now) {
      measuring = now;
      tell('storage/summary/updated', { summary: summary() });
    },
    reconnect() {
      for (const listener of [...reconnected]) listener();
    },
  };
}
