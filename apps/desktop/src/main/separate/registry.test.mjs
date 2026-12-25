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

test('over the main window a held part is told with its point there, and a drop on a place puts it back there', async () => {
  const { windows, made, told, point, shown } = setup();
  const begun = windows.begin(1, carry);
  windows.handover(1, {});
  await begun;
  point(400, 300);
  assert.deepEqual(told.at(-1), { type: 'held', key: 'terminal:s1', part: terminal, point: { x: 300, y: 200 } });
  assert.equal(made[0].log.includes('veil true'), false, 'it stands free over the main window');
  assert.equal(shown.raised, 0);
  windows.aimed('terminal:s1', true);
  assert.equal(made[0].log.at(-1), 'veil true');
  assert.equal(shown.raised, 1, 'the marked place is seen under it');
  windows.aimed('terminal:s1', false);
  assert.equal(made[0].log.at(-1), 'veil false');
  windows.aimed('terminal:s1', true);
  point(1500, 300);
  assert.equal(made[0].log.at(-1), 'veil false');
  assert.equal(told.at(-1).point, null);
  windows.drop({ zone: 'dock' });
  await settled();
  assert.deepEqual(told.at(-1).place, { zone: 'dock' });
  assert.equal(made[0].alive, false);
});

test('a word on a place that comes after a window was let go changes nothing', async () => {
  const { windows, made, point, shown } = setup();
  const begun = windows.begin(1, carry);
  windows.handover(1, {});
  await begun;
  point(400, 300);
  windows.drop(null);
  windows.aimed('terminal:s1', true);
  windows.aimed('conversation:gone', true);
  assert.equal(made[0].log.includes('veil true'), false);
  assert.equal(shown.raised, 0);
});

test('a canceled carry is as if it had not begun', async () => {
  const { windows, made, told } = setup();
  const begun = windows.begin(1, carry);
  windows.handover(1, { text: 'unsent' });
  await begun;
  windows.cancel();
  await settled();
  assert.equal(made[0].alive, false);
  assert.deepEqual(told.at(-1), {
    type: 'putBack',
    key: 'terminal:s1',
    part: terminal,
    handover: { text: 'unsent' },
    place: null,
    canceled: true,
  });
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

test('a prepared window is the one that opens, its page waits for what it is given, and it goes when nothing opens', async () => {
  const { windows, made } = setup();
  windows.prepare(terminal);
  const waiting = windows.own.handover(1);
  void windows.open(1, terminal, true);
  windows.handover(1, { scroll: 1 });
  assert.deepEqual(await waiting, { scroll: 1 });
  assert.equal(made.length, 1);
  windows.prepare({ kind: 'studio' });
  windows.cancel();
  assert.equal(made[1].alive, false);
  assert.equal(made[0].alive, true);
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

test('another window that crashes leaves the one under the pointer there', async () => {
  const { windows, made, point } = setup();
  await windows.open(1, { kind: 'studio' }, false);
  await windows.begin(2, carry);
  for (let times = 0; times < 5; times += 1) made[0].events.crashed('crashed');
  await settled();
  assert.equal(made[0].alive, false);
  point(1500, 300);
  assert.equal(made[1].rect.x, 1450);
});

test('a window whose page crashes under its own drag is let go', async () => {
  const { windows, made, point } = setup();
  await windows.open(1, terminal, false);
  windows.own.grab(1);
  point(600, 600);
  made[0].events.crashed('crashed');
  const { rect } = made[0];
  point(900, 700);
  assert.deepEqual(made[0].rect, rect);
});

test('the main window goes to the tray or the app quits: nothing follows the pointer any more', async () => {
  const { windows, made, kept, point } = setup();
  await windows.begin(1, carry);
  point(1500, 300);
  windows.prepare({ kind: 'studio' });
  windows.mainHidden();
  assert.equal(made[1].alive, false, 'the frame no press opened');
  const { rect } = made[0];
  point(900, 500);
  assert.deepEqual(made[0].rect, rect);
  assert.equal(windows.list().length, 1);
  await windows.begin(2, { ...carry, part: { kind: 'browser', sessionId: 's1' } });
  const stopped = windows.dispose();
  const last = made[2].rect;
  point(10, 10);
  assert.deepEqual(made[2].rect, last);
  await stopped;
  assert.equal(kept.get('written'), true, 'the places are on the disk');
  assert.deepEqual([made[0].log.at(-1), made[2].log.at(-1)], ['left', 'left'], 'each page has stored what it had');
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

test('a press on its own title bar moves nothing; dragged, a maximised window comes down under the pointer', async () => {
  const { windows, made, point } = setup();
  await windows.open(1, terminal, false);
  const [window] = made;
  window.rect = { x: 300, y: 200, width: 600, height: 400 };
  window.maximized = { ...area };
  const press = () => {
    windows.own.grab(1);
  };
  point(960, 10);
  press();
  point(962, 11);
  windows.own.letGo(1);
  assert.deepEqual(window.maximized, area, 'a click');
  press();
  point(960, 40);
  assert.deepEqual(window.rect, { x: 659, y: 29, width: 600, height: 400 });
  windows.own.letGo(1);
  assert.deepEqual(window.rect, { x: 659, y: 29, width: 600, height: 400 });
});

test('where no window can be placed the part comes off when it is let go', async () => {
  const { windows, made, types } = setup({ placeable: false });
  assert.equal(await windows.begin(1, carry), 'on-release');
  windows.handover(1, {});
  assert.equal(made.length, 0);
  windows.drop(null);
  await settled();
  assert.equal(made.length, 1);
  assert.deepEqual(types(), ['opened']);
});

test('a window that went without being asked is not in the way of the next one', async () => {
  const { windows, made, told, types } = setup();
  const settings = { kind: 'settings' };
  await windows.open(1, settings, false);
  await windows.open(2, terminal, true);
  windows.handover(2, { scroll: 4 });
  for (const window of made) window.events.lost();
  await settled();
  assert.deepEqual(windows.list(), []);
  assert.deepEqual(types(), ['opened', 'opened', 'closed', 'putBack']);
  assert.deepEqual(told.at(-1).handover, { scroll: 4 });
  await windows.open(3, settings, false);
  assert.equal(made.length, 3);
});

test('a panel goes into the window of its own conversation, which is told where it is held and is given it', async () => {
  const { windows, made, told, types, point, live } = setup();
  const conversation = { kind: 'conversation', sessionId: 's1' };
  await windows.open(1, conversation, false);
  live(made[0]);
  made[0].rect = { x: 1200, y: 100, width: 400, height: 400 };
  assert.equal(windows.panelHolder('terminal', 's1'), 1);
  const begun = windows.begin(2, carry);
  windows.handover(2, { scroll: 5 });
  await begun;
  assert.equal(windows.panelHolder('terminal', 's1'), 2);
  point(1300, 250);
  const free = { type: 'held', part: terminal, point: null };
  assert.deepEqual(made[0].sent.at(-1), free);
  assert.deepEqual(told.at(-1), { ...free, key: 'terminal:s1', window: 'conversation:s1' }, 'over it, not in it');
  assert.equal(made[1].log.includes('veil true'), false);
  point(1590, 200);
  assert.deepEqual(made[0].sent.at(-1).point, { x: 390, y: 100 }, 'the side its panels stand on');
  assert.equal(made[1].log.at(-1), 'veil true');
  point(1300, 250);
  assert.equal(made[1].log.at(-1), 'veil false');
  point(1300, 140);
  const within = { type: 'held', part: terminal, point: { x: 100, y: 40 } };
  assert.deepEqual(made[0].sent.at(-1), within);
  assert.deepEqual(told.at(-1), { ...within, key: 'terminal:s1', window: 'conversation:s1' });
  windows.drop({ window: 'conversation:s1' });
  await settled();
  assert.deepEqual(made[0].sent.at(-1), {
    type: 'panel',
    part: terminal,
    handover: { scroll: 5 },
    place: { window: 'conversation:s1' },
  });
  assert.deepEqual(told.at(-1), { type: 'moved', key: 'terminal:s1', part: terminal, to: 'conversation:s1' });
  assert.equal(made[1].alive, false);
  assert.equal(windows.panelHolder('terminal', 's1'), 1);
  // Another conversation's window is no place for it, and one that has gone leaves the main window's.
  const other = { kind: 'terminal', sessionId: 's2' };
  await windows.open(3, other, false);
  await windows.putBack('terminal:s2', { window: 'conversation:s1' });
  assert.equal(told.at(-1).type, 'putBack');
  assert.equal(types().filter((type) => type === 'moved').length, 1);
  assert.equal(windows.panelHolder('browser', 's2'), null);
});

test('a window goes on with another conversation: its key, its X and its way back are that one’s', async () => {
  const { windows, made, told, changes, live } = setup();
  const [first, next, last] = ['s1', 's2', 's3'].map((sessionId) => ({ kind: 'conversation', sessionId }));
  await windows.open(1, first, false);
  live(made[0], { text: 'for the next' });
  windows.own.become(1, next, { text: 'left of the first' });
  assert.deepEqual(told.at(-1), {
    type: 'became',
    key: 'conversation:s1',
    part: first,
    to: next,
    handover: { text: 'left of the first' },
  });
  assert.deepEqual(windows.list(), [{ key: 'conversation:s2', part: next }]);
  assert.deepEqual(windows.own.shows(1), next);
  assert.equal(windows.panelHolder('browser', 's2'), 1);
  assert.equal(windows.panelHolder('browser', 's1'), null);
  assert.deepEqual(changes.slice(-3), [
    ['closed', 1, true],
    ['opened', 1, true],
    ['live', 1, true],
  ]);
  windows.own.become(1, { kind: 'studio' }, null);
  assert.deepEqual(windows.own.shows(1), next, 'the kind stays');
  // Closed while it goes on: the X takes what the last one has.
  made[0].events.close();
  windows.own.become(1, last, null);
  await settled();
  assert.deepEqual(told.at(-1), {
    type: 'closed',
    key: 'conversation:s3',
    part: last,
    handover: { text: 'for the next' },
  });
  assert.deepEqual(windows.list(), []);
  // The first opens anew, in a window of its own.
  await windows.open(2, first, false);
  assert.equal(made.length, 2);
});

test('the tab taken out alone is shown by its window, the others by their conversation', async () => {
  const { windows } = setup();
  await windows.open(1, { kind: 'conversation', sessionId: 's1' }, false);
  await windows.open(2, { kind: 'browser', sessionId: 's1', tabIds: ['b'] }, false);
  assert.equal(windows.panelHolder('browser', 's1', 'b'), 2);
  assert.equal(windows.panelHolder('browser', 's1', 'a'), 1);
  assert.equal(windows.panelHolder('browser', 's1'), 1);
});

test('a window is told nothing until its page stands, nor while its page starts over', async () => {
  const { windows, made, live } = setup();
  const told = () => windows.listeners(({ sessionId }) => sessionId === 's1');
  await windows.open(1, { kind: 'browser', sessionId: 's1' }, false);
  assert.deepEqual(told(), []);
  live(made[0]);
  assert.deepEqual(told(), [1]);
  made[0].events.crashed('crashed');
  assert.deepEqual(told(), []);
  windows.own.live(1);
  assert.deepEqual(told(), [1]);
});

test('what a window is asked while its page loads comes after what it began with, which stays its own', async () => {
  const { windows, made, live } = setup();
  const conversation = { kind: 'conversation', sessionId: 's1' };
  void windows.open(1, conversation, true);
  windows.handover(1, { text: 'unsent' });
  await settled();
  const again = windows.open(2, conversation, true);
  windows.handover(2, { surface: 'inherit' });
  await again;
  assert.deepEqual(await windows.own.handover(1), { text: 'unsent' });
  live(made[0]);
  assert.deepEqual(made[0].sent.at(-1), { type: 'handover', handover: { surface: 'inherit' } });
});
