// The tab list with some of its tabs in a window of their own: two windows over one storage, each a module of its own, where a
// change reaches the other window only as a storage event.
import assert from 'node:assert/strict';
import test from 'node:test';

const SID = 's';
const MAIN_KEY = 'mixdog.desktop-terminal-tabs.v1';
/** The ids of the test's tabs in the order they were opened. */
let ids = [];
const id = (n) => ids[n - 1];
const tick = () => new Promise((resolve) => setImmediate(resolve));

function sharedLocks() {
  const queues = new Map();
  const grant = (name) => {
    const next = queues.get(name)?.[0];
    if (!next || next.granted) return;
    next.granted = true;
    void Promise.resolve(next.run()).then(() => end(name));
  };
  const end = (name) => {
    queues.get(name)?.shift();
    grant(name);
  };
  return {
    /** The window that holds `name` is gone. */
    end,
    request(name, run) {
      queues.set(name, [...(queues.get(name) ?? []), { run, granted: false }]);
      queueMicrotask(() => grant(name));
      return new Promise(() => undefined);
    },
  };
}

let loads = 0;
async function desktop(t) {
  ids = [`session-terminal:${SID}`];
  const stored = new Map();
  const windows = [];
  const locks = sharedLocks();
  const writes = [];
  const before = { window: globalThis.window, navigator: Object.getOwnPropertyDescriptor(globalThis, 'navigator') };
  t.after(() => {
    globalThis.window = before.window;
    Object.defineProperty(globalThis, 'navigator', before.navigator);
  });
  Object.defineProperty(globalThis, 'navigator', { configurable: true, value: { locks } });
  const set = (key, value) => {
    const from = globalThis.window;
    writes.push([from.name, key]);
    if (value === null) stored.delete(key);
    else stored.set(key, value);
    for (const other of windows) {
      if (other === from) continue;
      globalThis.window = other;
      for (const listener of other.listeners) listener({ key, newValue: value });
    }
    globalThis.window = from;
  };
  const localStorage = {
    get length() {
      return stored.size;
    },
    key: (index) => [...stored.keys()][index] ?? null,
    getItem: (key) => stored.get(key) ?? null,
    setItem: (key, value) => set(key, String(value)),
    removeItem: (key) => stored.has(key) && set(key, null),
  };
  const pc = {
    locks,
    stored,
    takeWrites: () => writes.splice(0),
    /** `key` names the part of a separate window. */
    async open(name, key) {
      const host = {
        name,
        key,
        mixdogDesktop: {
          separate: {
            list: async () => windows.flatMap((open) => (open.key ? [{ key: open.key }] : [])),
            ...(key ? { self: { key } } : {}),
          },
        },
        localStorage,
        listeners: [],
        addEventListener: (_type, listener) => host.listeners.push(listener),
      };
      windows.push(host);
      loads += 1;
      globalThis.window = host;
      const module = await import(`./session-terminal-tabs.ts?window=${loads}`);
      const tabs = {
        ...module,
        openSessionTerminalTab(...args) {
          const made = module.openSessionTerminalTab(...args);
          ids.push(made.id);
          return made;
        },
      };
      return {
        async run(act) {
          globalThis.window = host;
          const result = await act(tabs);
          await tick();
          return result;
        },
        shown: () => {
          globalThis.window = host;
          const { tabs: list, activeId } = tabs.getSessionTerminalTabs(SID);
          return [list.map((tab) => tab.name ?? ids.indexOf(tab.id) + 1), activeId];
        },
        close: () => windows.splice(windows.indexOf(host), 1),
        /** The page starts over in the same window: its lock is free until the new one asks for it. */
        async reload(main) {
          host.listeners = [];
          await main.run(() => locks.end(`mixdog.desktop-terminal-window.v1:${key}`));
          windows.splice(windows.indexOf(host), 1);
          return pc.open(name, key);
        },
      };
    },
  };
  return pc;
}

async function threeTabs(pc) {
  const main = await pc.open('main');
  await main.run((tabs) => {
    tabs.openSessionTerminalTab(SID);
    tabs.openSessionTerminalTab(SID);
    tabs.selectSessionTerminalTab(SID, id(2));
  });
  return main;
}

test('a tab taken out leaves the strip, and comes back to its place with what was made and changed beside it', async (t) => {
  const pc = await desktop(t);
  const main = await threeTabs(pc);
  const separate = await pc.open('separate', 'terminal:s:2');
  await separate.run((tabs) => tabs.takeTerminalTabs('terminal:s:2', SID, { ids: [id(2)] }));
  assert.deepEqual(separate.shown(), [[2], id(2)]);
  assert.deepEqual(main.shown(), [[1, 3], id(3)], 'the tab after it is shown in its place');

  // Both windows change the list, neither over the other; no two tabs share an id.
  await separate.run((tabs) => tabs.openSessionTerminalTab(SID));
  await main.run((tabs) => tabs.openSessionTerminalTab(SID));
  await separate.run((tabs) => tabs.renameSessionTerminalTab(SID, id(2), 'build'));
  await main.run((tabs) => tabs.closeSessionTerminalTab(SID, id(1)));
  assert.deepEqual(separate.shown(), [['build', 4], id(4)]);
  assert.deepEqual(main.shown(), [[3, 5], id(5)]);
  const writers = new Map();
  for (const [name, key] of pc.takeWrites()) writers.set(key, (writers.get(key) ?? new Set()).add(name));
  assert.deepEqual([...writers.get(MAIN_KEY)], ['main']);
  assert.equal(writers.size, 2);

  const held = await separate.run((tabs) => tabs.giveTerminalTabs());
  await main.run((tabs) => tabs.returnTerminalTabs('terminal:s:2', JSON.parse(JSON.stringify(held)), true));
  assert.deepEqual(main.shown(), [['build', 3, 5, 4], id(4)]);
  assert.deepEqual([...pc.stored.keys()], [MAIN_KEY]);
});

test('the whole panel out leaves the main window none; a tab closed out there does not come back', async (t) => {
  const pc = await desktop(t);
  const main = await threeTabs(pc);
  const separate = await pc.open('separate', 'terminal:s');
  await separate.run((tabs) => tabs.takeTerminalTabs('terminal:s', SID, { activeId: id(3) }));
  assert.deepEqual(separate.shown(), [[1, 2, 3], id(3)]);
  assert.deepEqual(main.shown(), [[], '']);
  await main.run((tabs) => tabs.adoptSessionTerminalTabs(SID, [{ id: id(2), tab: 2 }]));
  assert.deepEqual(main.shown(), [[], ''], 'a run in a tab that is out does not bring it back');
  await separate.run((tabs) => tabs.closeSessionTerminalTab(SID, id(3)));

  // The window ends without a word: its lock is what tells.
  separate.close();
  await main.run(() => pc.locks.end('mixdog.desktop-terminal-window.v1:terminal:s'));
  assert.deepEqual(main.shown(), [[1, 2], id(2)]);
});

test('a main window that starts again keeps out what an open window holds and takes back what none does', async (t) => {
  const pc = await desktop(t);
  const first = await threeTabs(pc);
  const separate = await pc.open('separate', 'terminal:s:2');
  await separate.run((tabs) => tabs.takeTerminalTabs('terminal:s:2', SID, { ids: [id(2)] }));
  first.close();
  const again = await pc.open('main');
  await again.run((tabs) => tabs.getSessionTerminalTabs(SID));
  assert.deepEqual(again.shown(), [[1, 3], id(3)]);
  separate.close();
  await again.run(() => pc.locks.end('mixdog.desktop-terminal-window.v1:terminal:s:2'));
  assert.deepEqual(again.shown(), [[1, 2, 3], id(3)], 'the tab shown here stays the one shown');
});

test('a separate window loaded again keeps its tabs, and gives them back once it is closed', async (t) => {
  const pc = await desktop(t);
  const main = await threeTabs(pc);
  const key = 'terminal:s:2';
  let separate = await pc.open('separate', key);
  await separate.run((tabs) => tabs.takeTerminalTabs(key, SID, { ids: [id(2)] }));
  const beside = await pc.open('conversation', 'conversation:s');
  assert.deepEqual(beside.shown()[0], [1, 3]);
  await separate.run((tabs) => tabs.openSessionTerminalTab(SID));
  for (let time = 0; time < 2; time += 1) {
    separate = await separate.reload(main);
    assert.deepEqual(main.shown()[0], [1, 3], 'the main window leaves them to the window that loads');
    await separate.run((tabs) => tabs.takeTerminalTabs(key, SID, { ids: [id(2)] }));
    assert.deepEqual(separate.shown(), [[2, 4], id(4)]);
    assert.deepEqual(main.shown()[0], [1, 3]);
  }

  separate.close();
  await main.run(() => pc.locks.end(`mixdog.desktop-terminal-window.v1:${key}`));
  assert.deepEqual(main.shown(), [[1, 2, 3, 4], id(3)]);
  assert.deepEqual(beside.shown()[0], [1, 2, 3, 4]);
  assert.deepEqual([...pc.stored.keys()], [MAIN_KEY]);
});

test('a tab restarted from another device stays in every window, the only one shown in it and beside a new one', async (t) => {
  const pc = await desktop(t);
  const main = await threeTabs(pc);
  const separate = await pc.open('separate', 'terminal:s:2');
  await separate.run((tabs) => tabs.takeTerminalTabs('terminal:s:2', SID, { ids: [id(2)] }));
  await main.run((tabs) => tabs.closeSessionTerminalTab(SID, id(3)));
  const lists = async (...numbers) => {
    const rows = numbers.map((n) => ({ id: id(n), terminal: { core: 'run-1', incarnation: n } }));
    for (const window of [main, separate]) await window.run((tabs) => tabs.followCoreTerminals(rows, 'run-1'));
  };
  await lists(1, 2);
  for (const left of [1, 2]) {
    await lists(left);
    assert.deepEqual(
      [main.shown(), separate.shown()],
      [
        [[1], id(1)],
        [[2], id(2)],
      ]
    );
    await lists(1, 2);
  }
  await main.run((tabs) => tabs.openSessionTerminalTab(SID));
  await separate.run((tabs) => tabs.openSessionTerminalTab(SID));
  assert.deepEqual(
    [main.shown()[0], separate.shown()[0]],
    [
      [1, 4],
      [2, 5],
    ]
  );
  await lists(1, 2, 4, 5);
  await lists(1, 2);
  assert.deepEqual([main.shown()[0], separate.shown()[0]], [[1], [2]], 'one ended for good goes');
  const held = await separate.run((tabs) => tabs.giveTerminalTabs());
  await main.run((tabs) => tabs.returnTerminalTabs('terminal:s:2', held));
  assert.deepEqual(main.shown()[0], [1, 2]);
});

test('the active tab ended from another device leaves its neighbour active, at once and after each load', async (t) => {
  const pc = await desktop(t);
  const main = await threeTabs(pc);
  const rows = (...numbers) => numbers.map((n) => ({ id: id(n) }));
  await main.run((tabs) => tabs.followCoreTerminals(rows(1, 2, 3), 'run-1'));
  await main.run((tabs) => tabs.followCoreTerminals(rows(1, 3), 'run-1'));
  assert.deepEqual(main.shown(), [[1, 3], id(3)]);
  const stored = JSON.parse(pc.stored.get(MAIN_KEY));
  const storedActive = stored[SID].activeId;
  main.close();
  // Data already stored names the ended tab as the active one.
  stored[SID].activeId = id(2);
  pc.stored.set(MAIN_KEY, JSON.stringify(stored));
  for (let load = 0; load < 2; load += 1) {
    const again = await pc.open('main');
    assert.deepEqual(again.shown(), [[1, 3], id(3)]);
    again.close();
  }
  assert.equal(storedActive, id(3));
});

test("a session's end takes the tabs of its separate window with it", async (t) => {
  const pc = await desktop(t);
  const main = await threeTabs(pc);
  const separate = await pc.open('separate', 'terminal:s:2');
  let ended = 0;
  await separate.run((tabs) =>
    tabs.takeTerminalTabs('terminal:s:2', SID, {
      ids: [id(2)],
      onReleased: () => {
        ended += 1;
      },
    })
  );
  const made = await separate.run((tabs) => tabs.openSessionTerminalTab(SID));
  const released = await main.run((tabs) => tabs.releaseSessionTerminalTabs(SID));
  assert.deepEqual(released, [id(1), id(2), id(3), made.id]);
  assert.equal(ended, 1);
  assert.equal(pc.stored.get('mixdog.desktop-terminal-window.v1:terminal:s:2'), undefined);
});

test('a tab let go over the window of its conversation stands there with the others, and comes back with them', async (t) => {
  const { open, locks } = await desktop(t);
  const main = await open('main');
  await main.run((tabs) => {
    tabs.openSessionTerminalTab(SID);
    tabs.openSessionTerminalTab(SID);
  });
  const alone = await open('alone');
  await alone.run((tabs) => tabs.takeTerminalTabs('alone', SID, { ids: [id(3)] }));
  const conversation = await open('conversation');
  await conversation.run((tabs) => tabs.takeTerminalTabs('conversation', SID, {}));
  assert.deepEqual(conversation.shown()[0], [1, 2]);

  const handed = await alone.run((tabs) => tabs.giveTerminalTabs());
  await conversation.run((tabs) => tabs.returnTerminalTabs('alone', handed, true));
  alone.close();
  await main.run(() => locks.end('mixdog.desktop-terminal-window.v1:alone'));
  assert.deepEqual(conversation.shown(), [[1, 2, 3], id(3)]);
  assert.deepEqual(main.shown()[0], []);

  const home = await conversation.run((tabs) => tabs.giveTerminalTabs());
  await main.run((tabs) => tabs.returnTerminalTabs('conversation', home, true));
  assert.deepEqual(main.shown(), [[1, 2, 3], id(3)]);
});

test('a window that goes on with another conversation leaves its terminals to the main window, and may take them again', async (t) => {
  const pc = await desktop(t);
  const main = await threeTabs(pc);
  const conversation = await pc.open('separate', 'conversation:s');
  await conversation.run((tabs) => tabs.takeTerminalTabs('terminal:s', SID, {}));
  await conversation.run((tabs) => tabs.openSessionTerminalTab(SID));
  assert.deepEqual(main.shown()[0], []);
  await conversation.run((tabs) => {
    tabs.giveTerminalTabs();
    tabs.leaveTerminalTabs();
  });
  await tick();
  assert.deepEqual(main.shown()[0], [1, 2, 3, 4]);
  await conversation.run((tabs) => tabs.takeTerminalTabs('terminal:s', SID, {}));
  assert.deepEqual(conversation.shown()[0], [1, 2, 3, 4]);
  assert.deepEqual(main.shown()[0], []);
});
