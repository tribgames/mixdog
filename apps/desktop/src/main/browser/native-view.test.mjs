import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { registerHooks } from 'node:module';
import test from 'node:test';

let ids = 0;
/** Which page has the keyboard. */
let focused = null;
class Contents extends EventEmitter {
  id = ++ids;
  destroyed = false;
  isDestroyed = () => this.destroyed;
  isOffscreen = () => false;
  isFocused = () => focused === this;
  getZoomFactor = () => 1;
  focus() {
    focused = this;
    this.emit('focus');
  }
  setWindowOpenHandler() {}
  close() {
    if (this.destroyed) return;
    this.destroyed = true;
    this.emit('destroyed');
  }
}
class View {
  constructor({ webContents = new Contents() } = {}) {
    this.webContents = webContents;
  }
  setBackgroundColor() {}
  setBounds(bounds) {
    this.bounds = bounds;
  }
  getBounds() {
    return this.bounds;
  }
}
class Window extends EventEmitter {
  webContents = new Contents();
  visible = false;
  minimized = false;
  destroyed = false;
  size = [800, 600];
  constructor() {
    super();
    const children = [];
    this.contentView = {
      children,
      // A view has one parent: one still in another window is a mistake Electron answers with a crash or a stray view.
      addChildView(view, index = children.length) {
        if (view.parent === this) {
          this.removeChildView(view);
          if (view.webContents === focused) focused = null;
        }
        assert.equal(view.parent ?? null, null, 'the view is still in another window');
        view.parent = this;
        children.splice(index, 0, view);
      },
      removeChildView(view) {
        assert.equal(view.parent, this);
        view.parent = null;
        children.splice(children.indexOf(view), 1);
      },
    };
  }
  isDestroyed = () => this.destroyed;
  isVisible = () => this.visible;
  active = true;
  isFocused = () => this.active;
  isMinimized = () => this.minimized;
  getContentSize = () => this.size;
  setContentSize(width, height) {
    this.size = [width, height];
  }
  at = [0, 0];
  setBounds({ x, y, width, height }) {
    this.at = [x, y];
    this.size = [width, height];
  }
  getBounds = () => ({ x: this.at[0], y: this.at[1], width: this.size[0], height: this.size[1] });
  getContentBounds = () => this.getBounds();
  showInactive() {
    this.set({ visible: true }, 'show');
  }
  set(state, event) {
    Object.assign(this, state);
    this.emit(event);
  }
  destroy() {
    if (this.destroyed) return;
    this.destroyed = true;
    this.emit('closed');
  }
}
/** Two monitors: the app stands on the one, a parked page is nearest to the other. */
const screen = { getDisplayMatching: ({ x }) => ({ scaleFactor: x < 0 ? 1 : 1.5 }) };
globalThis.__nativeViewElectron = { Window, View, screen };
registerHooks({
  resolve: (specifier, context, next) =>
    specifier === 'electron'
      ? {
          url: 'data:text/javascript,const e=globalThis.__nativeViewElectron;export const BaseWindow=e.Window;export const BrowserWindow=e.Window;export const WebContentsView=e.View;export const screen=e.screen;',
          shortCircuit: true,
        }
      : next(specifier, context),
});
const { createBrowserNativeViews } = await import('./native-view.ts');
const { browserPageGeometry } = await import('./page-geometry.ts');
const { browserPageView, createBrowserPageWindow } = await import('./page-window.ts');
const { overPageWindow } = await import('./over-page-view.ts');

const RECT = { x: 10, y: 20, width: 500, height: 400 };
const WIDE = { x: 0, y: 60, width: 900, height: 700 };

/** The main window's panel and one window of its own, over real page windows. */
function fixture() {
  const [main, apart] = [new Window(), new Window()];
  for (const window of [main, apart]) window.visible = true;
  const { guest, window: own } = createBrowserPageWindow({}, true);
  let holder = 'main';
  const views = createBrowserNativeViews({
    shell: main,
    shellOf: (viewer) => (viewer === 'main' ? main : apart.destroyed ? null : apart),
    currentGuest: () => guest,
    has: (viewer) => viewer === holder,
    humanInput() {},
  });
  views.watch(guest);
  const view = browserPageView(guest);
  const where = () => {
    const places = Object.entries({ main, apart, own }).filter(([, window]) =>
      window.contentView.children.includes(view)
    );
    assert.equal(places.length, 1, 'a page is in one window at any time');
    return places[0][0];
  };
  return {
    ...{ main, apart, own, guest, view, views, where },
    stand(next) {
      holder = next;
      views.moved();
    },
  };
}

test('every page goes back to its own window when they are given up, one placed halfway too', () => {
  const { main, guest, views, where } = fixture();
  views.present('main', RECT);
  assert.equal(views.isShown(guest), true);
  assert.deepEqual(views.giveUp(), ['main']);
  assert.equal(where(), 'own');
  assert.equal(views.isShown(guest), false);
  const { addChildView } = main.contentView;
  main.contentView.addChildView = () => {
    throw new Error('no view');
  };
  assert.throws(() => views.present('main', RECT), /no view/);
  assert.deepEqual(views.giveUp(), ['main']);
  assert.equal(where(), 'own');
  main.contentView.addChildView = addChildView;
});

test('the app takes the keyboard from the page', () => {
  const { main, guest, views } = fixture();
  views.present('main', RECT, { focus: true });
  assert.equal(focused, guest);
  views.present('main', RECT, { focus: 'app' });
  assert.equal(focused, main.webContents);
});

test('a page goes to a window of its own and back as the same view, whatever the main window does meanwhile', () => {
  const { main, apart, guest, view, views, where, stand } = fixture();
  assert.equal(views.present('main', RECT).shown, true);
  assert.equal(where(), 'main');

  stand('apart');
  assert.equal(where(), 'own', 'it runs on between the two');
  assert.equal(views.present('apart', WIDE).shown, true);
  assert.equal(where(), 'apart');
  assert.deepEqual(view.bounds, WIDE);

  // The main window's pane still asks for it until it folds, and is hidden, shown, reloaded and folded.
  assert.equal(views.present('main', RECT).shown, false);
  main.set({ visible: false }, 'hide');
  main.set({ visible: true }, 'show');
  main.webContents.emit('did-start-navigation', {}, 'app://', false, true);
  views.present('main', null);
  assert.equal(where(), 'apart');
  assert.deepEqual(view.bounds, WIDE);

  // Held at another size; minimised, it draws on in its own window.
  views.present('apart', { ...WIDE, width: 640 });
  assert.equal(view.bounds.width, 640);
  apart.set({ minimized: true }, 'minimize');
  assert.equal(where(), 'own');
  assert.equal(view.bounds.width, 640);
  apart.set({ minimized: false }, 'restore');
  assert.equal(where(), 'apart');

  // The way back, before its window goes.
  stand('main');
  views.present('apart', null);
  assert.equal(where(), 'own');
  apart.destroy();
  assert.equal(views.present('main', RECT).shown, true);
  assert.equal(where(), 'main');
  assert.deepEqual(view.bounds, RECT);
  assert.equal(guest.isDestroyed(), false);
});

test('a carry given up puts the page back where the panel that never folded still wants it', () => {
  const { view, views, where, stand } = fixture();
  views.present('main', RECT);
  stand('apart');
  views.present('apart', WIDE);
  views.present('apart', null);
  stand('main');
  assert.equal(where(), 'main');
  assert.deepEqual(view.bounds, RECT);
});

test('a separate window whose page starts over parks its own page and no other', () => {
  const { main, apart, views, where, stand } = fixture();
  stand('apart');
  views.present('apart', WIDE);
  main.webContents.emit('render-process-gone');
  assert.equal(where(), 'apart');
  apart.webContents.emit('render-process-gone');
  assert.equal(where(), 'own');
  assert.equal(views.present('apart', WIDE).shown, true);
  assert.equal(where(), 'apart');
});

test('the keyboard follows the page: told of when it leaves the window, given back as it returns', async () => {
  const { main, guest, views } = fixture();
  views.present('main', RECT);
  assert.equal(guest.isFocused(), false, 'only when asked');
  guest.focus();
  assert.deepEqual(views.present('main', null), { shown: false, focused: true });
  assert.equal(main.webContents.isFocused(), true);
  assert.deepEqual(views.present('main', RECT, { focus: true }), { shown: true, focused: false });
  assert.equal(guest.isFocused(), true);
  // The system takes the focus from a window before it says it is minimised.
  focused = null;
  main.set({ minimized: true, active: false }, 'minimize');
  main.set({ minimized: false }, 'restore');
  main.webContents.focus();
  main.set({ active: true }, 'focus');
  await new Promise(setImmediate);
  assert.equal(guest.isFocused(), true, 'a window brought back is typed in where it was');
  // Its own renderer may be the one to take the page out, and the user may turn to the shell meanwhile.
  for (const used of [false, true]) {
    guest.focus();
    focused = null;
    main.active = false;
    views.present('main', null);
    main.webContents.focus();
    main.active = true;
    if (used) main.webContents.emit('input-event', {}, { type: 'mouseDown' });
    views.present('main', RECT);
    await new Promise(setImmediate);
    assert.equal(guest.isFocused(), !used);
  }
  assert.equal(views.present('main', null).focused, false);
});

test('the renderer opens no window but an empty view over its pages, which takes the keyboard from nobody', async () => {
  const { main, guest, view, views } = fixture();
  const name = 'mixdog-over-page-1';
  for (const details of [
    { url: 'https://a.example/', frameName: name },
    { url: 'about:blank', frameName: '' },
    { url: 'about:blank', frameName: 'other' },
  ]) {
    assert.equal(overPageWindow(main, details), null, JSON.stringify(details));
  }
  const over = overPageWindow(main, { url: 'about:blank', frameName: name }).createWindow({
    webContents: new Contents(),
  });
  const above = main.contentView.children.find(({ webContents }) => webContents === over);
  const rect = { x: 90, y: 170, width: 100, height: 48 };
  views.present('main', RECT, {
    over: [
      { name, rect },
      { name: 'mixdog-over-page-gone', rect },
    ],
  });
  assert.deepEqual(above.bounds, rect);
  assert.deepEqual(main.contentView.children, [view, above], 'over the page, whichever came first');

  guest.focus();
  over.emit('before-mouse-event');
  over.focus();
  await new Promise(setImmediate);
  assert.equal(guest.isFocused(), true);

  over.close();
  assert.deepEqual(main.contentView.children, [view]);
});

test('a page in fullscreen gives way as any other: parked when asked, tabs switched, or its window starts over', () => {
  for (const take of [
    ({ views }) => assert.equal(views.present('main', null).shown, false),
    ({ stand }) => stand('apart'),
    ({ main }) => main.webContents.emit('did-start-navigation', {}, 'app://', false, true),
    ({ main }) => main.webContents.emit('render-process-gone'),
  ]) {
    const scene = fixture();
    scene.views.present('main', RECT);
    scene.guest.emit('enter-html-full-screen');
    scene.views.present('main', WIDE);
    assert.deepEqual(scene.view.bounds, WIDE, 'where its pane is');
    take(scene);
    assert.equal(scene.where(), 'own');
  }
});

test('the views over the page go with the document that opened them', () => {
  for (const end of [
    ({ webContents }) => webContents.emit('did-navigate'),
    ({ webContents }) => webContents.emit('render-process-gone'),
  ]) {
    const { main } = fixture();
    const opened = [1, 2].map((at) =>
      overPageWindow(main, { url: 'about:blank', frameName: `mixdog-over-page-${at}` }).createWindow({
        webContents: new Contents(),
      })
    );
    assert.equal(main.contentView.children.length, 2);
    end(main);
    assert.deepEqual(main.contentView.children, []);
    assert.ok(opened.every((contents) => contents.isDestroyed()));
  }
});

test('a page draws at the scale of the display its window is on', () => {
  const { guest, views, stand } = fixture();
  const { viewport } = browserPageGeometry(true);
  assert.equal(viewport(guest).pixels.width, viewport(guest).width, 'parked');
  views.present('main', RECT);
  assert.deepEqual(viewport(guest).pixels, { width: 750, height: 600 });
  views.present('main', null);
  assert.deepEqual(viewport(guest).pixels, { width: 500, height: 400 });
  stand('apart');
  views.present('apart', WIDE);
  assert.deepEqual(viewport(guest).pixels, { width: 1350, height: 1050 });
});
