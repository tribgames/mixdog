import assert from 'node:assert/strict';
import test, { mock } from 'node:test';

import { createSeparateWindows } from './registry.ts';

mock.timers.enable({ apis: ['setInterval'] });

const area = { x: 0, y: 0, width: 1920, height: 1040 };
const MAIN = { x: 100, y: 100, width: 1000, height: 700 };
const settled = () => new Promise((resolve) => setImmediate(resolve));

function setup({ placeable = true } = {}) {
  const made = [];
  const told = [];
  const kept = new Map();
  const cursor = { x: 0, y: 0 };
  const shown = { visible: true, raised: 0, focused: 0 };
  const changes = [];
  const windows = createSeparateWindows({
    main: () => ({
      visible: () => shown.visible,
      bounds: () => MAIN,
      contentBounds: () => MAIN,
      zoom: () => 1,
      raise: () => {
        shown.raised += 1;
      },
      focus: () => {
        shown.focused += 1;
      },
      send: (event) => told.push(event),
      capture: async () => 'data:picture',
    }),
    create: (part, bounds, events) => {
      const window = {
        part,
        events,
        contentsId: made.length + 1,
        painted: Promise.resolve(),
        rect: bounds,
        log: [],
        sent: [],
        alive: true,
        visible: () => window.alive,
        contentBounds: () => window.rect,
        zoom: () => 1,
        bounds: () => window.rect,
        frame: () => window.maximized ?? window.rect,
        setBounds: (next) => {
          window.rect = next;
          window.maximized = null;
        },
        show: ({ active }) => window.log.push(active ? 'show' : 'show inactive'),
        hide: () => window.log.push('hide'),
        focus: () => window.log.push('focus'),
        hold: (held) => window.log.push(`hold ${held}`),
        veil: (on) => window.log.push(`veil ${on}`),
        raise: () => window.log.push('raise'),
        toggleMaximize: () => window.log.push('maximize'),
        send: (event) => window.sent.push(event),
        reload: () => window.log.push('reload'),
        leave: async () => {
          await settled();
          window.log.push('left');
          window.alive = false;
        },
        destroy: () => {
          window.alive = false;
        },
      };
      made.push(window);
      return window;
    },
    bounds: {
      last: (kind) => kept.get(kind),
      remember: (kind, rect) => kept.set(kind, rect),
      flush: async () => kept.set('written', true),
    },
    screens: { workAreaFor: () => area },
    cursor: () => ({ ...cursor }),
    placeable,
    diagnose: () => {},
  });
  windows.watch(({ type, contentsId }) => changes.push([type, contentsId, made[contentsId - 1].alive]));
  return {
    windows,
    made,
    told,
    kept,
    shown,
    changes,
    types: () => told.map(({ type }) => type),
    point(x, y) {
      cursor.x = x;
      cursor.y = y;
      mock.timers.tick(8);
    },
    /** The page of a window stands, with `handover` to give when it is asked. */
    live(window, handover = {}) {
      windows.own.live(window.contentsId);
      const { send } = window;
      window.send = (event) => {
        send(event);
        if (event.type === 'collect') windows.own.collected(window.contentsId, event.id, handover);
      };
    },
  };
}

const terminal = { kind: 'terminal', sessionId: 's1' };
const carry = {
  part: terminal,
  grip: { x: 50, y: 10 },
  size: { width: 600, height: 400 },
  from: { x: 0, y: 0, width: 600, height: 400 },
};

test('a carried part stands under the pointer, rests where it is let go, and its X leaves the main window what its page has', async () => {
  const { windows, made, told, types, kept, changes, shown, point, live } = setup();
  windows.handover(1, {});
  const begun = windows.begin(7, carry);
  windows.handover(7, { scroll: 3 });
  assert.equal(await begun, 'carried');
  const [window] = made;
  assert.deepEqual(await windows.own.handover(1), { scroll: 3 });
  assert.equal(await windows.own.picture(1), 'data:picture');
  point(1500, 300);
  assert.deepEqual(window.rect, { x: 1450, y: 290, width: 600, height: 400 });
  windows.drop(null);
  await settled();
  assert.deepEqual(window.log, ['hold true', 'show inactive', 'hold false', 'focus']);
  assert.deepEqual(kept.get('terminal'), window.rect);
  live(window, { scroll: 9 });
  window.events.close();
  await settled();
  assert.deepEqual(types(), ['opened', 'closed']);
  assert.deepEqual(told[1].handover, { scroll: 9 });
  assert.equal(window.alive, false);
  assert.equal(shown.focused, 1);
  assert.deepEqual(windows.list(), []);
  // Main's own parts hear of the end while the window still stands.
  assert.deepEqual(changes, [
    ['opened', 1, true],
    ['live', 1, true],
    ['closed', 1, true],
  ]);
});

test('a part that is gone leaves nothing, not even while its window is closing', async () => {
  const { windows, made, told, live } = setup();
  await windows.open(1, terminal, false);
  live(made[0], { scroll: 9 });
  await windows.end('terminal:s1');
  assert.deepEqual(told.at(-1), { type: 'closed', key: 'terminal:s1', part: terminal });
  await windows.open(2, terminal, false);
  live(made[1], { scroll: 9 });
  windows.own.end(made[1].contentsId);
  await windows.end('terminal:s1');
  await settled();
  assert.deepEqual(told.at(-1), { type: 'closed', key: 'terminal:s1', part: terminal });
});

test('one part has one window: a second opening comes to the front and gives its page the new handover', async () => {
  const { windows, made, told, types, live } = setup();
  const settings = { kind: 'settings' };
  void windows.open(1, settings, true);
  windows.handover(1, { section: 'general' });
  await settled();
  live(made[0]);
  const again = windows.open(2, settings, true);
  windows.handover(2, { section: 'composer' });
  await again;
  assert.equal(made.length, 1);
  assert.equal(made[0].log.at(-1), 'focus');
  assert.deepEqual(made[0].sent.at(-1), { type: 'handover', handover: { section: 'composer' } });
  assert.deepEqual(types(), ['opened']);
  // Settings leave nothing to keep.
  made[0].events.close();
  await settled();
  assert.deepEqual(types(), ['opened', 'closed']);
  assert.equal(told.at(-1).handover, undefined);
});

test("the main window's reload keeps the windows, its hiding ends settings alone, its end ends all", async () => {
  const { windows, made } = setup();
  await windows.open(1, terminal, false);
  await windows.open(2, { kind: 'settings' }, false);
  windows.mainLeft();
  assert.deepEqual(
    windows.list().map(({ key }) => key),
    ['terminal:s1', 'settings']
  );
  windows.mainHidden();
  await settled();
  assert.deepEqual(
    made.map(({ alive }) => alive),
    [true, false]
  );
  await windows.dispose();
  assert.equal(made[0].alive, false);
});

test('a page that crashes starts again in its frame; one that keeps crashing gives its part back', async () => {
  const { windows, made, told } = setup();
  void windows.open(1, terminal, true);
  windows.handover(1, { scroll: 2 });
  await settled();
  const [window] = made;
  window.events.crashed('crashed');
  assert.equal(window.log.at(-1), 'reload');
  for (let times = 0; times < 5 && window.alive; times += 1) {
    window.events.crashed('crashed');
    await settled();
  }
  assert.equal(window.alive, false);
  assert.deepEqual(told.at(-1).handover, { scroll: 2 });
});

test("a page answers only for its own window's part", async () => {
  const { windows, made, told } = setup();
  await windows.open(1, terminal, false);
  await windows.open(2, { kind: 'studio' }, false);
  windows.own.live(1);
  windows.own.live(2);
  made[0].events.close();
  const { id } = made[0].sent.at(-1);
  windows.own.collected(2, id, { forged: true });
  windows.own.collected(1, id, { scroll: 1 });
  await settled();
  assert.deepEqual(told.at(-1).handover, { scroll: 1 });
});
