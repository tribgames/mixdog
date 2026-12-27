import assert from 'node:assert/strict';
import test from 'node:test';
import { EventEmitter } from 'node:events';
import {
  DESKTOP_PET_IPC as APP_IPC,
  DESKTOP_PET_ISLAND,
  DESKTOP_PET_ON_ISLAND_GAP,
  DESKTOP_PET_SCALES,
  DESKTOP_PET_WINDOW,
  desktopPetGeometry,
} from '../shared/desktop-pet.ts';
import { DESKTOP_PET_WINDOW_IPC } from '../shared/desktop-pet-bridge.ts';
import { createDesktopPet } from './desktop-pet-window.ts';
import {
  agentHomeSessionId,
  MIXY_AGENT_ID,
} from '../shared/core-src/runtime/agent/orchestrator/session/agent-home.mjs';
import {
  requiredDesktopPetCommand,
  requiredDesktopPetComposer,
  requiredDesktopPetComposerRect,
  requiredDesktopPetDrag,
  requiredDesktopPetNudge,
  requiredDesktopPetOption,
  requiredDesktopPetScale,
  requiredDesktopPetState,
  requiredDesktopPetText,
  requiredDesktopPetTheme,
} from './ipc-validation.ts';

const DESKTOP_PET_MARGIN = 16;
const DESKTOP_PET_PIN_INSET = 2;
const clampToRange = (value, min, max) => Math.min(Math.max(min, max), Math.max(min, value));
const clampPoint = (point, size, area) => ({
  x: Math.round(clampToRange(point.x, area.x, area.x + area.width - size.width)),
  y: Math.round(clampToRange(point.y, area.y, area.y + area.height - size.height)),
});
const placementRules = {
  geometry: ({ scale }) => ({ ...desktopPetGeometry(scale), pinInset: DESKTOP_PET_PIN_INSET }),
  pinned({ content, composer, zoom, scale }) {
    const { sprite, window } = desktopPetGeometry(scale);
    const card = composer.rect;
    const left = content.x + card.x * zoom;
    const restRight = content.x + (card.x + card.width) * zoom - DESKTOP_PET_PIN_INSET;
    const span = composer.island == null ? undefined : composer.islandSpan;
    const overlaps =
      span !== undefined &&
      content.x + span.left * zoom < restRight &&
      content.x + span.right * zoom > restRight - sprite.size;
    let boxRight = restRight;
    let line = content.y + (composer.island ?? card.y - DESKTOP_PET_ISLAND.gap) * zoom;
    if (overlaps) {
      const islandLeft = content.x + span.left * zoom;
      const islandRight = content.x + span.right * zoom;
      boxRight = Math.min(islandRight - DESKTOP_PET_PIN_INSET, restRight);
      boxRight = Math.max(boxRight, Math.min(islandLeft + DESKTOP_PET_PIN_INSET + sprite.size, restRight));
      boxRight = Math.max(boxRight, left + DESKTOP_PET_PIN_INSET + sprite.size);
      line = content.y + span.top * zoom - DESKTOP_PET_ON_ISLAND_GAP;
    }
    return {
      x: Math.round(boxRight - sprite.left - sprite.size),
      y: Math.round(line - (window.height - sprite.bottom)),
    };
  },
  clamp: ({ point, size, workArea }) => clampPoint(point, size, workArea),
  clampFree({ point, scale, workArea }) {
    const { sprite, window } = desktopPetGeometry(scale);
    const above = window.height - sprite.bottom - sprite.size;
    const box = clampPoint(
      { x: point.x + sprite.left, y: point.y + above },
      { width: sprite.size, height: sprite.size + sprite.bottom },
      workArea
    );
    return { x: box.x - sprite.left, y: box.y - above };
  },
  hereAnchor({ point, sprite, content }) {
    const right = sprite.x + sprite.width / 2 > content.x + content.width / 2;
    const bottom = sprite.y + sprite.height / 2 > content.y + content.height / 2;
    return {
      right,
      bottom,
      dx: Math.round(right ? content.x + content.width - point.x : point.x - content.x),
      dy: Math.round(bottom ? content.y + content.height - point.y : point.y - content.y),
    };
  },
  herePosition: ({ anchor, content }) => ({
    x: anchor.right ? content.x + content.width - anchor.dx : content.x + anchor.dx,
    y: anchor.bottom ? content.y + content.height - anchor.dy : content.y + anchor.dy,
  }),
  displayFor({ point, size, displays }) {
    const cx = point.x + size.width / 2;
    const cy = point.y + size.height / 2;
    const inside = displays.find(
      ({ workArea: a }) => cx >= a.x && cx < a.x + a.width && cy >= a.y && cy < a.y + a.height
    );
    if (inside) return inside.id;
    let best = null;
    let distance = Number.POSITIVE_INFINITY;
    for (const display of displays) {
      const a = display.workArea;
      const d = Math.hypot(a.x + a.width / 2 - cx, a.y + a.height / 2 - cy);
      if (d < distance) {
        distance = d;
        best = display.id;
      }
    }
    return best;
  },
  positionOn({ display, prefs, scale }) {
    const geometry = desktopPetGeometry(scale);
    const area = display.workArea;
    const saved = prefs.positions[String(display.id)] ?? {
      x: area.x + area.width - geometry.window.width - DESKTOP_PET_MARGIN,
      y: area.y + area.height - geometry.window.height - DESKTOP_PET_MARGIN,
    };
    return placementRules.clampFree({ point: saved, scale, workArea: area });
  },
};
/** The stored document as the core normalizes it (the cases are in desktop_pet_tests.rs). */
function normalizePrefs(raw = {}) {
  const pinned = raw.pinned !== false;
  return {
    enabled: raw.enabled === true,
    keepAbove: raw.keepAbove === true,
    collapsed: raw.collapsed === true,
    autoAdvance: raw.autoAdvance !== false,
    autoClose: raw.autoClose !== false,
    pinned,
    pinnedHere: !pinned && raw.pinnedHere === true,
    onScreen: !pinned && raw.pinnedHere !== true && raw.onScreen === true,
    scale: DESKTOP_PET_SCALES.includes(raw.scale) ? raw.scale : 100,
    positions: raw.positions ?? {},
    hereAnchor: !pinned && raw.pinnedHere === true ? (raw.hereAnchor ?? null) : null,
  };
}

const tick = () => new Promise((resolve) => setImmediate(resolve));
const DESKTOP_PET_IPC = { ...APP_IPC, ...DESKTOP_PET_WINDOW_IPC };
const SIZE = DESKTOP_PET_WINDOW;
const PRIMARY = { id: 1, workArea: { x: 0, y: 0, width: 1920, height: 1040 } };
const APP_CONTENT = { x: 100, y: 100, width: 1200, height: 800 };
/** Free floating: the tests of the saved-spot behaviour. */
const FREE = { enabled: true, pinned: false };

/** A webContents whose `ipc` records listeners and handlers like Electron's. */
function fakeContents() {
  const listeners = new Map();
  const handlers = new Map();
  const sent = [];
  return {
    sent,
    destroyed: false,
    isDestroyed() {
      return this.destroyed;
    },
    send(channel, ...args) {
      sent.push([channel, ...args]);
    },
    ipc: {
      on(channel, listener) {
        listeners.set(channel, [...(listeners.get(channel) ?? []), listener]);
      },
      removeListener(channel, listener) {
        listeners.set(
          channel,
          (listeners.get(channel) ?? []).filter((entry) => entry !== listener)
        );
      },
      handle(channel, handler) {
        if (handlers.has(channel)) throw new Error(`second handler for ${channel}`);
        handlers.set(channel, handler);
      },
      removeHandler(channel) {
        handlers.delete(channel);
      },
    },
    /** Calls the listeners, then lets the core calls they start finish. */
    emit(channel, ...args) {
      for (const listener of listeners.get(channel) ?? []) listener({}, ...args);
      return tick();
    },
    invoke(channel, ...args) {
      const handler = handlers.get(channel);
      if (!handler) throw new Error(`no handler for ${channel}`);
      return handler({}, ...args);
    },
    handles: (channel) => handlers.has(channel),
    lastView: () => sent.filter(([channel]) => channel === DESKTOP_PET_IPC.view).at(-1)?.[1],
  };
}

function fakeWindow(bounds, layer) {
  const events = new EventEmitter();
  const window = {
    bounds: { ...bounds },
    alwaysOnTop: layer.alwaysOnTop,
    parent: layer.parent,
    /** Calls that change a live window's layer (they move focus on Windows). */
    relayered: 0,
    ignore: null,
    focused: false,
    shown: false,
    destroyed: false,
    webContents: fakeContents(),
    isDestroyed: () => window.destroyed,
    destroy() {
      window.destroyed = true;
      events.emit('closed');
    },
    getPosition: () => [window.bounds.x, window.bounds.y],
    /** Test-only: the user's own placement. */
    setPosition(x, y) {
      window.bounds.x = x;
      window.bounds.y = y;
    },
    setBounds(next) {
      window.bounds = { ...next };
    },
    setAlwaysOnTop() {
      window.relayered += 1;
    },
    setParentWindow() {
      window.relayered += 1;
    },
    setIgnoreMouseEvents(ignore, options) {
      window.ignore = { ignore, forward: options?.forward === true };
    },
    focus() {
      window.focused = true;
    },
    blur() {
      window.focused = false;
    },
    isFocused: () => window.focused,
    shows: [],
    showInactive() {
      window.shown = true;
      window.shows.push({ ...window.bounds });
    },
    hide() {
      window.shown = false;
    },
    isVisible: () => window.shown,
    on(event, listener) {
      events.on(event, listener);
    },
    events,
  };
  return window;
}

function fakeScreen(displays = [PRIMARY]) {
  const events = new EventEmitter();
  return {
    displays,
    getAllDisplays: () => displays,
    getPrimaryDisplay: () => displays[0],
    getDisplayMatching: (rect) =>
      displays.find(
        ({ workArea: a }) => rect.x >= a.x && rect.x < a.x + a.width && rect.y >= a.y && rect.y < a.y + a.height
      ) ?? displays[0],
    on: (event, listener) => events.on(event, listener),
    removeListener: (event, listener) => events.removeListener(event, listener),
    emit: (event) => {
      events.emit(event);
      return tick();
    },
    listeners: (event) => events.listenerCount(event),
  };
}

function fakeApp() {
  const app = {
    webContents: fakeContents(),
    events: new EventEmitter(),
    content: { ...APP_CONTENT },
    zoom: 1,
    visible: true,
    minimized: false,
  };
  app.webContents.getZoomFactor = () => app.zoom;
  const contentsEvents = new EventEmitter();
  app.webContents.on = (event, listener) => contentsEvents.on(event, listener);
  app.webContents.removeListener = (event, listener) => contentsEvents.removeListener(event, listener);
  /** A webContents event (a reload starting, the renderer gone). */
  app.webContents.fire = (event, ...args) => {
    contentsEvents.emit(event, ...args);
    return tick();
  };
  app.isDestroyed = () => false;
  app.getBounds = () => ({ ...app.content });
  app.getContentBounds = () => ({ ...app.content });
  app.isVisible = () => app.visible;
  app.isMinimized = () => app.minimized;
  app.on = (event, listener) => app.events.on(event, listener);
  app.removeListener = (event, listener) => app.events.removeListener(event, listener);
  /** Fire an app-window event after changing its state. */
  app.fire = (event, change = {}) => {
    Object.assign(app, change);
    app.events.emit(event);
    return tick();
  };
  return app;
}

function setup({
  prefs = {},
  displays,
  submitResult = true,
  available = true,
  paint = true,
  pageLoaded = Promise.resolve(),
  avatarImage,
  readError,
  beforeCoreCall,
} = {}) {
  // The overlay is off by default; these tests exercise it, so they start on
  // unless a test passes `enabled` itself (`enabled: undefined` = never chosen).
  let stored = normalizePrefs({ enabled: true, ...prefs });
  const screen = fakeScreen(displays);
  const windows = [];
  const calls = { submit: [], open: [], read: [], copy: [], decide: [], writes: 0, core: [], errors: [] };
  const pet = createDesktopPet({
    screen,
    call: async (method, params) => {
      calls.core.push(method);
      beforeCoreCall?.(method, params);
      if (method === 'desktopPet/state/read') {
        if (readError) throw readError;
        return stored;
      }
      if (method === 'desktopPet/state/write') {
        stored = normalizePrefs(params.prefs);
        calls.writes += 1;
        return stored;
      }
      if (method === 'desktopPet/placement/resolve') return placementRules[params.op](params);
      throw new Error(`unexpected method ${method}`);
    },
    reportError: (what, error) => calls.errors.push([what, error]),
    createWindow: (bounds, layer) => {
      const window = fakeWindow(bounds, layer);
      windows.push(window);
      return window;
    },
    // The pet renderer draws its first frame while loading, unless told not to.
    load: async (window) => {
      await pageLoaded;
      if (paint) window.webContents.emit(DESKTOP_PET_IPC.painted);
    },
    submit: async (sessionId, text) => {
      calls.submit.push([sessionId, text]);
      return submitResult;
    },
    openApp: (sessionId) => calls.open.push(sessionId),
    markRead: (sessionId) => calls.read.push(sessionId),
    copyText: (text) => calls.copy.push(text),
    decideApproval: async (sessionId, id, decision) => {
      calls.decide.push([sessionId, id, decision]);
      return true;
    },
    avatarImage,
  });
  const app = fakeApp();
  pet.attachAppWindow(app);
  // The app window answers whether the representative bot exists.
  if (available) app.webContents.emit(DESKTOP_PET_IPC.available, true);
  return { pet, screen, windows, calls, app, stored: () => stored };
}

/** The app window's composer card after boot (CSS px). */
const BOOT_COMPOSER = { x: 300, y: 600, width: 700, height: 120 };
/** The app renderer's first published state: nothing to say yet. */
const BOOT_STATE = {
  sessionId: agentHomeSessionId(MIXY_AGENT_ID),
  bubble: { kind: 'idle' },
  face: { room: false, members: [] },
  quiet: false,
};
/** Started, with the app booted (its first state published, its composer
 *  laid out) unless `published: false` / `composer: null`. */
const started = async ({ composer = BOOT_COMPOSER, published = true, ...options } = {}) => {
  const context = setup(options);
  context.pet.start();
  if (published) context.app.webContents.emit(DESKTOP_PET_IPC.publish, BOOT_STATE);
  if (composer) context.app.webContents.emit(DESKTOP_PET_IPC.composer, composer);
  await tick();
  return { ...context, window: context.windows[0] };
};
/** The last setting the app window heard. */
const lastConfig = (app) => app.webContents.sent.filter(([channel]) => channel === DESKTOP_PET_IPC.config).at(-1)?.[1];
const MIXY = agentHomeSessionId(MIXY_AGENT_ID);
const STATE = {
  sessionId: MIXY,
  bubble: { kind: 'reply', key: 'turn-1', text: 'Fixed the build.\nAll tests pass.' },
  face: { room: false, members: [{ id: 'mixy', name: 'Mixy', avatar: { kind: 'mascot', species: 'mixy' } }] },
  quiet: false,
};
const command = (window, name) => window.webContents.emit(DESKTOP_PET_IPC.command, name);

// ---- Life -----------------------------------------------------------------------

test('the overlay turned on persists; off persists across a restart; on and quit', async () => {
  const fresh = await started({ prefs: { enabled: undefined } });
  assert.equal(fresh.windows.length, 0);
  assert.deepEqual(await fresh.app.webContents.invoke(DESKTOP_PET_IPC.setEnabled, true), {
    enabled: true,
    pinned: true,
    pinnedHere: false,
    onScreen: false,
    keepAbove: false,
    collapsed: false,
    autoAdvance: true,
    autoClose: true,
    scale: 100,
  });
  await tick();
  assert.equal(fresh.windows.length, 1);
  assert.deepEqual(await fresh.app.webContents.invoke(DESKTOP_PET_IPC.setEnabled, false), {
    enabled: false,
    pinned: true,
    pinnedHere: false,
    onScreen: false,
    keepAbove: false,
    collapsed: false,
    autoAdvance: true,
    autoClose: true,
    scale: 100,
  });
  assert.equal(fresh.windows[0].destroyed, true);
  assert.equal(fresh.stored().enabled, false, 'an explicit off is written');
  fresh.pet.dispose();
  const { pet, windows, app, screen } = await started({ prefs: fresh.stored() });
  assert.equal(windows.length, 0, 'a stored off stays off after restart');
  await app.webContents.invoke(DESKTOP_PET_IPC.setEnabled, true);
  await tick();
  assert.equal(windows.length, 1);
  const [window] = windows;
  assert.equal(window.shown, true, 'shown without taking focus');
  assert.equal(window.focused, false);
  assert.deepEqual(window.ignore, { ignore: true, forward: true }, 'empty pixels click through');
  await app.webContents.invoke(DESKTOP_PET_IPC.setEnabled, true);
  await tick();
  assert.equal(windows.length, 1, 'a second on opens no second window');
  await command(window, 'off');
  assert.equal(window.destroyed, true);
  assert.equal(pet.window(), null);
  assert.equal(lastConfig(app).enabled, false, 'Settings hears the menu turning it off');
  await app.webContents.invoke(DESKTOP_PET_IPC.setEnabled, true);
  await tick();
  pet.dispose();
  assert.equal(windows[1].destroyed, true, 'quit destroys the window');
  assert.equal(screen.listeners('display-removed'), 0);
  assert.throws(() => app.webContents.invoke(DESKTOP_PET_IPC.setEnabled, true), /no handler/);
});

// ---- Chat --------------------------------------------------------------------------

test('the published state and theme reach the pet window; the quick message goes through the send path once', async () => {
  const { window, app, calls } = await started({ prefs: { enabled: true } });
  await app.webContents.emit(DESKTOP_PET_IPC.publish, STATE);
  const base = {
    ...STATE,
    saveFailed: false,
    collapsed: false,
    autoAdvance: true,
    autoClose: true,
    keepAbove: false,
    pinned: true,
    pinnedHere: false,
    onScreen: false,
    scale: 100,
    flipped: false,
    theme: null,
    visible: true,
    screenRight: Math.min(SIZE.width, 1920 - window.bounds.x),
    bubbleSpan: {
      left: Math.max(0, APP_CONTENT.x - window.bounds.x),
      right: Math.min(SIZE.width, APP_CONTENT.x + APP_CONTENT.width - window.bounds.x),
    },
    cutouts: [],
  };
  assert.deepEqual(window.webContents.lastView(), base);
  const theme = { scheme: 'light', vars: { '--mx-composer-surface': '#ffffff', '--mx-text': 'rgb(20, 20, 20)' } };
  await app.webContents.emit(DESKTOP_PET_IPC.theme, theme);
  assert.deepEqual(window.webContents.lastView().theme, theme, 'the app theme is relayed');
  await app.webContents.emit(DESKTOP_PET_IPC.theme, { scheme: 'light', vars: { '--mx-text': 'url(x)' } });
  assert.deepEqual(window.webContents.lastView().theme, theme, 'an unsafe theme is dropped');
  await app.webContents.emit(DESKTOP_PET_IPC.publish, { ...STATE, sessionId: '../etc' });
  await window.webContents.emit(DESKTOP_PET_IPC.ready);
  assert.deepEqual(window.webContents.lastView(), { ...base, theme });
  assert.equal(await window.webContents.invoke(DESKTOP_PET_IPC.send, '  ship it  '), true);
  assert.deepEqual(calls.submit, [[MIXY, 'ship it']]);
  await assert.rejects(async () => window.webContents.invoke(DESKTOP_PET_IPC.send, '   '));
  assert.equal(calls.submit.length, 1);
  await window.webContents.emit(DESKTOP_PET_IPC.open);
  await command(window, 'open');
  assert.deepEqual(calls.open, [MIXY, MIXY]);
  await app.webContents.emit(DESKTOP_PET_IPC.publish, { ...STATE, sessionId: '' });
  assert.equal(await window.webContents.invoke(DESKTOP_PET_IPC.send, 'hello'), false);
  assert.equal(calls.submit.length, 1);
  await window.webContents.emit(DESKTOP_PET_IPC.focusInput, true);
  assert.equal(window.focused, true);
  window.events.emit('blur');
  assert.deepEqual(window.webContents.sent.at(-1), [DESKTOP_PET_IPC.blurred]);
  await window.webContents.emit(DESKTOP_PET_IPC.interactive, true);
  assert.deepEqual(window.ignore, { ignore: false, forward: true });
});

test('a bubble decision applies only to the request the bubble shows, with the decision main holds', async () => {
  const { window, app, calls } = await started();
  const request = (id) => ({
    id,
    title: 'Run a command',
    requester: 'Worker',
    detail: 'npm test',
    full: 'npm test',
    note: '',
    inline: true,
    rows: [
      { label: 'Allow once', decision: { approved: true } },
      { label: 'Deny', decision: { approved: false } },
    ],
    primary: 0,
    deny: 1,
  });
  const bubble = { kind: 'approval', approvals: [request('shown'), request('hidden')], total: 2 };
  await app.webContents.emit(DESKTOP_PET_IPC.publish, { ...STATE, bubble });
  assert.equal(await window.webContents.invoke(DESKTOP_PET_IPC.decide, 'hidden', 0), false);
  assert.equal(await window.webContents.invoke(DESKTOP_PET_IPC.decide, 'shown', 9), false);
  assert.deepEqual(calls.decide, []);
  assert.equal(await window.webContents.invoke(DESKTOP_PET_IPC.decide, 'shown', 1), true);
  assert.deepEqual(
    calls.decide.map(([sessionId, id, decision]) => [sessionId, id, decision.approved]),
    [[MIXY, 'shown', false]]
  );
});

test('a closed app window whose webContents getter throws detaches without an uncaught error', async () => {
  const { app } = await started({ prefs: FREE });
  const contents = app.webContents;
  // Electron: a destroyed BrowserWindow throws on `webContents` during 'closed'.
  Object.defineProperty(app, 'webContents', {
    configurable: true,
    get() {
      throw new TypeError('Object has been destroyed');
    },
  });
  assert.doesNotThrow(() => app.events.emit('closed'));
  assert.equal(contents.handles(DESKTOP_PET_IPC.getConfig), false, 'its channels are released');
  assert.equal(app.events.listenerCount('move'), 0);
});

// ---- Validation --------------------------------------------------------------------------

test('pet IPC validation keeps only the narrow state and bounded inputs', () => {
  const state = requiredDesktopPetState({ ...STATE, extra: 'secret', face: { ...STATE.face, token: 'x' } });
  assert.deepEqual(state, STATE);
  assert.throws(() => requiredDesktopPetState({ ...STATE, sessionId: 'a/b' }), /session id/);
  assert.equal(requiredDesktopPetState({ ...STATE, quiet: 'yes' }).quiet, false, 'quiet only when exactly true');
  assert.equal(requiredDesktopPetState({ ...STATE, quiet: true }).quiet, true);
  assert.throws(() => requiredDesktopPetState({ ...STATE, bubble: { kind: 'reply', key: 'k', text: 'a\u0007' } }));
  assert.throws(() =>
    requiredDesktopPetState({ ...STATE, face: { room: true, members: Array(5).fill(STATE.face.members[0]) } })
  );
  assert.equal(requiredDesktopPetText(' hi '), 'hi');
  assert.throws(() => requiredDesktopPetText('x'.repeat(4001)));
  assert.deepEqual(requiredDesktopPetDrag({ phase: 'move', screenX: 1.6, screenY: 2 }), {
    phase: 'move',
    screenX: 2,
    screenY: 2,
  });
  assert.throws(() => requiredDesktopPetDrag({ phase: 'move', screenX: Number.NaN, screenY: 0 }));
  assert.deepEqual(requiredDesktopPetNudge(200, -3), { dx: 64, dy: -3 });
  assert.equal(requiredDesktopPetComposerRect(null), null);
  assert.deepEqual(requiredDesktopPetComposerRect({ x: 1.4, y: -2, width: 700.6, height: 90, extra: 1 }), {
    x: 1,
    y: -2,
    width: 701,
    height: 90,
  });
  assert.throws(() => requiredDesktopPetComposerRect({ x: 0, y: 0, width: -1, height: 1 }));
  assert.throws(() => requiredDesktopPetComposerRect({ x: 1e9, y: 0, width: 1, height: 1 }));
  const card = { x: 1, y: 600, width: 700, height: 90 };
  assert.equal(requiredDesktopPetComposer(null), null);
  assert.deepEqual(requiredDesktopPetComposer(card), { ...card, island: null }, 'no island reported');
  assert.deepEqual(requiredDesktopPetComposer({ ...card, island: 559.6 }), { ...card, island: 560 });
  assert.throws(() => requiredDesktopPetComposer({ ...card, island: 'top' }), /island/);
  assert.throws(() => requiredDesktopPetComposer({ ...card, island: 1e9 }), /island/);
  for (const scale of [50, 100, 150, 200]) assert.equal(requiredDesktopPetScale(scale), scale);
  for (const bad of [40, 210, 155, 99.5, '100', Number.NaN, null, undefined]) {
    assert.throws(() => requiredDesktopPetScale(bad), /scale/);
  }
  assert.deepEqual(
    requiredDesktopPetTheme({ scheme: 'dark', vars: { '--mx-text': ' #eee ', '--other': 'x', extra: 1 } }),
    { scheme: 'dark', vars: { '--mx-text': '#eee' } }
  );
  assert.throws(() => requiredDesktopPetTheme({ scheme: 'sepia', vars: {} }));
  assert.throws(() => requiredDesktopPetTheme({ scheme: 'dark', vars: { '--mx-text': 'red; x: y' } }));
  for (const code of [0x00, 0x09, 0x1f]) {
    const value = `a${String.fromCharCode(code)}b`;
    assert.throws(() => requiredDesktopPetTheme({ scheme: 'dark', vars: { '--mx-text': value } }), /invalid/);
  }
  assert.throws(() => requiredDesktopPetTheme({ scheme: 'dark', vars: { '--mx-text': 'a\\b' } }), /invalid/);
  assert.deepEqual(requiredDesktopPetTheme({ scheme: 'dark', vars: { '--mx-text': 'a b\u007f\u00e9' } }), {
    scheme: 'dark',
    vars: { '--mx-text': 'a b\u007f\u00e9' },
  });
  assert.equal(requiredDesktopPetCommand('keep-above'), 'keep-above');
  for (const command of ['settings', 'pin-here']) assert.equal(requiredDesktopPetCommand(command), command);
  assert.throws(() => requiredDesktopPetCommand('always-on-top'));
  assert.deepEqual(requiredDesktopPetOption('pinnedHere', true), { name: 'pinnedHere', value: true });
  assert.throws(() => requiredDesktopPetOption('enabled', true), /option/);
  assert.throws(() => requiredDesktopPetOption('pinnedHere', 'yes'), /boolean/);
});
