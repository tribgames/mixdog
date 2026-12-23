import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

// What a key and a mount cost the page: the style writes of the composer's eased boxes, and the layouts their own reads
// force. A read of a box after a write to one lays the page out again, transcript and all.

const observers = new Set();
const { window, document, restore } = installTestDom(null, {
  html: '<!doctype html><body><main></main></body>',
  jsdom: { pretendToBeVisual: true },
  expose: ['navigator', 'Node', 'Element', 'HTMLElement', 'MutationObserver', 'sessionStorage'],
  globals: {
    ResizeObserver: class {
      targets = new Set();
      constructor(callback) {
        this.callback = callback;
        observers.add(this);
      }
      observe(target) {
        this.targets.add(target);
      }
      unobserve(target) {
        this.targets.delete(target);
      }
      disconnect() {
        observers.delete(this);
      }
    },
  },
});
test.after(() => restore());
Object.defineProperty(window.navigator, 'userAgent', { value: 'Electron' });
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.HTMLElement.prototype.scrollIntoView = () => {};
window.HTMLElement.prototype.animate = () => ({ cancel() {} });
window.mixdogDesktop = {
  invokeCapability: async ({ capability }) => ({ value: capability === 'skillsStatus' ? { skills: [] } : {} }),
  readCapabilities: async (requests) => requests.map(() => ({ ok: true, value: { skills: [] } })),
  searchProjectFiles: async () => [],
  rendererDiagnostic() {},
};

const FIELD = 'composer-text-field';
const EASED = `.composer-tray, .${FIELD}`;
const RELEASED = 'calc-size(auto, round(size, 1px))';

let fieldHeight = 42;
let dirty = false;
let forced = 0;
const writes = [];
const originalRect = window.HTMLElement.prototype.getBoundingClientRect;
window.HTMLElement.prototype.getBoundingClientRect = function getBoundingClientRect() {
  const isField = this.tagName === 'TEXTAREA';
  if (!isField && !this.classList.contains('composer-tray-body')) return originalRect.call(this);
  if (dirty) forced += 1;
  dirty = false;
  const height = isField ? fieldHeight : 0;
  return { width: 400, height, top: 0, left: 0, right: 400, bottom: height };
};

const boxOf = (style) => [...document.querySelectorAll(EASED)].find((box) => box.style === style);
function wrote(style, name, value) {
  const box = boxOf(style);
  if (!box) return;
  writes.push([box.className, name, value]);
  if (name === 'height') dirty = true;
}
// jsdom's style parser drops calc-size(): the height is kept as written, as the engine keeps it.
const styleProto = window.CSSStyleDeclaration.prototype;
const heights = new WeakMap();
Object.defineProperty(styleProto, 'height', {
  configurable: true,
  get() {
    return heights.get(this) ?? '';
  },
  set(value) {
    heights.set(this, String(value));
    wrote(this, 'height', String(value));
  },
});
const { setProperty, removeProperty } = styleProto;
styleProto.setProperty = function (name, value, priority) {
  wrote(this, name, value);
  return setProperty.call(this, name, value, priority);
};
styleProto.removeProperty = function (name) {
  if (name !== 'height') {
    if (this.getPropertyValue(name)) wrote(this, name, '');
    return removeProperty.call(this, name);
  }
  const was = heights.get(this) ?? '';
  heights.delete(this);
  if (was) wrote(this, 'height', '');
  return was;
};

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { Composer } = await import('./Composer.tsx');

async function mountComposer(t, id) {
  const props = {
    turnBusy: false,
    commandBusy: false,
    transitioning: false,
    focusRequest: 0,
    historyScope: id,
    identityScope: id,
    recoveryScope: id,
    sessionId: id,
    projectScope: 'C:/project',
    hasConversation: true,
    provider: 'openai-oauth',
    model: 'test-model',
    effort: 'medium',
    fast: false,
    fastCapable: false,
    paneActive: true,
    submit: async () => true,
    abort: async () => {},
    invokeResult: (action) => action(),
    applySnapshot() {},
    onNewTask() {},
    onResumeSession() {},
    onOpenSessions() {},
    onOpenProjects() {},
    onOpenSettings() {},
    onOpenCommandSurface() {},
    dropTargetRef: { current: null },
  };
  const root = createRoot(document.querySelector('main'));
  t.after(() => act(async () => root.unmount()));
  forced = 0;
  dirty = true;
  await act(async () => root.render(React.createElement(Composer, props)));
  const area = document.querySelector('form.composer textarea');
  return { area, field: area.parentElement, mountLayouts: forced };
}

const setValue = Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set;
/** One key as the engine gives it: the text changes, then the box's own style writes are what this returns. */
async function key(area, value, init) {
  writes.length = 0;
  forced = 0;
  await act(async () => {
    setValue.call(area, value);
    area.dispatchEvent(new window.InputEvent('input', { bubbles: true, ...init }));
  });
  return writes.filter(([box]) => box === FIELD);
}

test('mounting the composer lays the dock out once, however many eased boxes it has, and holds each by the end of the task', async (t) => {
  const { mountLayouts, field } = await mountComposer(t, 'eased-mount');
  const boxes = [...document.querySelectorAll(EASED)];
  t.diagnostic(`${boxes.length} eased boxes, ${mountLayouts} layouts forced by their reads`);
  assert.ok(boxes.length >= 4, 'the composer has its trays and its field');
  assert.equal(mountLayouts, 1, 'their reads share one layout');
  for (const box of boxes) assert.match(box.style.height, /^round\(var\(/, `${box.className} is held`);
  assert.equal(field.style.getPropertyValue('--island-slot-height'), '42px');
});

test('a key that keeps the field its height writes no style; a new line lets the field go', async (t) => {
  const { area, field } = await mountComposer(t, 'eased-typing');
  let text = '';
  const perKey = [];
  for (const letter of 'typing a word') {
    text += letter;
    perKey.push((await key(area, text, { inputType: 'insertText', data: letter })).length);
  }
  perKey.push((await key(area, text.slice(0, -1), { inputType: 'deleteContentBackward' })).length);
  t.diagnostic(`style writes per key: ${perKey.join(' ')}`);
  assert.deepEqual(new Set(perKey), new Set([0]));

  fieldHeight = 63;
  t.after(() => {
    fieldHeight = 42;
  });
  assert.ok((await key(area, `${text}\n`, { inputType: 'insertLineBreak' })).length > 0);
  assert.equal(field.style.height, RELEASED, 'the new line lands with the text');
});

test('a composition step lets the field go at every step, its height kept or not', async (t) => {
  const { area, field } = await mountComposer(t, 'eased-composition');
  for (const [text, init] of [
    ['ㅎ', { inputType: 'insertCompositionText', isComposing: true }],
    ['하', { inputType: 'insertCompositionText', isComposing: true }],
    ['한', { inputType: 'insertCompositionText' }],
  ]) {
    assert.ok((await key(area, text, init)).length > 0, text);
    assert.equal(field.style.height, RELEASED, text);
  }
});
