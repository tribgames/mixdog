const later = (fn) => setTimeout(fn, 0);

// A key that is an array is held as its JSON; keys order as IndexedDB orders them: numbers, strings, arrays.
const keyOf = (key) => (Array.isArray(key) ? JSON.stringify(key) : key);
const rank = (key) => (Array.isArray(key) ? 2 : typeof key === 'string' ? 1 : 0);
function compare(one, other) {
  if (rank(one) !== rank(other)) return rank(one) - rank(other);
  if (!Array.isArray(one)) return one < other ? -1 : Number(one > other);
  for (let at = 0; at < Math.min(one.length, other.length); at += 1) {
    const order = compare(one[at], other[at]);
    if (order) return order;
  }
  return one.length - other.length;
}
const isRange = (key) => typeof key === 'object' && !Array.isArray(key);
const within = (store, { lower, upper }) =>
  [...store.keys()].filter((held) => {
    const key = String(held).startsWith('[') ? JSON.parse(held) : held;
    return compare(key, lower) >= 0 && compare(key, upper) <= 0;
  });
export const fakeKeyRange = { bound: (lower, upper) => ({ lower, upper }) };

export function fakeIndexedDB() {
  const databases = new Map();
  const stats = { opens: 0 };
  let tail = Promise.resolve();

  const transaction = (stores, name) => {
    const store = stores.get(name);
    const tx = {};
    const turn = tail;
    let release = () => {};
    tail = new Promise((resolve) => {
      release = resolve;
    });
    let pending = 0;
    let finished = false;
    const settle = () => {
      if (pending !== 0 || finished) return;
      finished = true;
      tx.oncomplete?.();
      release();
    };
    const run = (apply) => {
      const request = {};
      pending += 1;
      turn.then(() =>
        later(() => {
          request.result = apply();
          request.onsuccess?.();
          pending -= 1;
          later(settle);
        })
      );
      return request;
    };
    tx.objectStore = () => ({
      get: (key) => run(() => structuredClone(store.get(keyOf(key)))),
      put: (value, key) =>
        run(() => {
          store.set(keyOf(key), structuredClone(value));
          return key;
        }),
      delete: (key) =>
        run(() => {
          for (const held of isRange(key) ? within(store, key) : [keyOf(key)]) store.delete(held);
        }),
      getAll: (range) => run(() => within(store, range).map((held) => structuredClone(store.get(held)))),
    });
    return tx;
  };

  return {
    databases,
    stats,
    open(name) {
      const request = {};
      stats.opens += 1;
      later(() => {
        const created = !databases.has(name);
        if (created) databases.set(name, new Map());
        const stores = databases.get(name);
        request.result = {
          createObjectStore: (store) => stores.set(store, new Map()),
          transaction: (store) => transaction(stores, store),
          close() {},
        };
        if (created) request.onupgradeneeded?.();
        request.onsuccess?.();
      });
      return request;
    },
  };
}
