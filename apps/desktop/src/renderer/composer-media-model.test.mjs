import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom, toolModulesSource } from './test-support/test-dom.mjs';

// Audio and video in the composer when the selected model is known not to take them, and when only the core knows.
const { restore } = installTestDom(null, {
  html: '<!doctype html><body><main></main></body>',
  jsdom: { pretendToBeVisual: true, url: 'https://mixdog.test/' },
  expose: ['navigator', 'Node', 'Element', 'HTMLElement', 'MutationObserver', 'CustomEvent', 'sessionStorage'],
  globals: {
    ResizeObserver: class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  },
});
test.after(() => restore());
Object.defineProperty(window.navigator, 'userAgent', { value: 'Electron' });
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.HTMLElement.prototype.scrollIntoView = () => {};
const sections = toolModulesSource();
sections.publishSection('agents', []);
window.mixdogDesktop = {
  sections: sections.sections,
  invokeCapability: async ({ capability }) => {
    if (capability === 'getVoiceStatus') return { value: { installed: false } };
    if (capability === 'getLeadStatus') return { value: { created: true, route: { provider: 'openai', model: '' } } };
    return { value: { skills: [] } };
  },
  readCapabilities: async (requests) => requests.map(() => ({ ok: true, value: { skills: [] } })),
  searchProjectFiles: async () => [],
  rendererDiagnostic() {},
};

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { Composer } = await import('./Composer.tsx');
const { DesktopToastRegion, DESKTOP_TOAST_EVENT } = await import('./desktop-toasts.tsx');
const { writeCachedModelCatalog } = await import('./model-catalog-cache.ts');

const row = (model, flags = {}) => ({ provider: 'openai', model, display: model, ...flags });
const CATALOG = [
  row('deaf', { supportsAudioInput: false, supportsVideoInput: false }),
  row('hears', { supportsAudioInput: true, supportsVideoInput: false }),
  row('unknown'),
];

const baseProps = {
  turnBusy: false,
  commandBusy: false,
  transitioning: false,
  focusRequest: 0,
  projectScope: 'C:/project',
  hasConversation: true,
  provider: 'openai',
  effort: 'medium',
  fast: false,
  fastCapable: false,
  paneActive: true,
  abort: async () => ({}),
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

async function mount(t, id, submit) {
  writeCachedModelCatalog(CATALOG);
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  const render = (model) =>
    act(async () =>
      root.render(
        React.createElement(
          React.Fragment,
          null,
          React.createElement(Composer, {
            ...baseProps,
            historyScope: id,
            identityScope: id,
            recoveryScope: id,
            sessionId: id,
            submit,
            model,
          }),
          React.createElement(DesktopToastRegion, { toasts: [], bridgeError: '', onDismissBridgeError() {} })
        )
      )
    );
  const field = () => host.querySelector('textarea');
  const chips = () => [...host.querySelectorAll('.attachment-card')].map((card) => card.textContent);
  const settle = async (done) => {
    for (let turn = 0; turn < 50 && !done(); turn += 1) await act(async () => new Promise(setImmediate));
  };
  return {
    host,
    render,
    chips,
    settle,
    draft: () => field().value,
    status: () => host.querySelector('.composer-skill-status')?.textContent ?? '',
    async type(text) {
      await act(async () => {
        Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set.call(field(), text);
        field().dispatchEvent(new window.Event('input', { bubbles: true }));
      });
    },
    async attach(file) {
      const input = host.querySelector('input[type="file"]');
      Object.defineProperty(input, 'files', { configurable: true, value: [file] });
      const before = chips().length;
      await act(async () => input.dispatchEvent(new window.Event('change', { bubbles: true })));
      await settle(() => chips().length > before);
      assert.equal(chips().length, before + 1);
    },
    send: () =>
      act(async () =>
        host
          .querySelector('form.composer')
          .dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }))
      ),
  };
}

async function toastOf(action) {
  const raised = new Promise((resolve) => window.addEventListener(DESKTOP_TOAST_EVENT, resolve, { once: true }));
  await action();
  await raised;
  await act(async () => {});
  return [...document.querySelectorAll('.mx-toast')].at(-1).textContent;
}

const mp3 = () => new File(['ID3'], 'memo.mp3', { type: 'audio/mpeg' });

for (const [code, headline] of [
  ['media-model-unknown', "This model isn't known to take audio or video."],
  ['media-too-long', 'An attached audio or video file is too long for this model.'],
  [
    'media-file-access',
    "An attached file of this type can only be read from disk, and this session doesn't allow that.",
  ],
  ['media-codec', ''],
]) {
  test(`a send the core refuses with ${code} says why and brings the draft back whole`, async (t) => {
    const words = 'memo.mp3 was not sent to unknown: the core said so.';
    const composer = await mount(t, `refused-${code}`, async () => {
      throw Object.assign(new Error(words), { code });
    });
    await composer.render('unknown');
    await composer.type('listen');
    await composer.attach(mp3());
    assert.equal(composer.status(), '');
    let raised;
    window.addEventListener(DESKTOP_TOAST_EVENT, (event) => (raised = event.detail), { once: true });
    const text = await toastOf(composer.send);
    assert.ok(text.includes(headline || words), text);
    assert.equal(raised.text, headline || words);
    assert.equal(raised.details, headline ? words : undefined, 'the core names the file and its limits');
    await composer.settle(() => composer.chips().length > 0);
    assert.equal(composer.draft(), 'listen');
    assert.equal(composer.chips().length, 1);
  });
}
