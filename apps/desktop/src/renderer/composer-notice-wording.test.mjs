import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

// What the composer's error toast says: a refused file in the app's own sentence, a refused send in the wording its
// classification gives it.
const { restore } = installTestDom(null, {
  html: '<!doctype html><body><main></main></body>',
  jsdom: { pretendToBeVisual: true },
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
window.mixdogDesktop = {
  invokeCapability: async (request) =>
    request.capability === 'getVoiceStatus' ? { value: { installed: false } } : { value: { skills: [] } },
  readCapabilities: async (requests) => requests.map(() => ({ ok: true, value: { skills: [] } })),
  searchProjectFiles: async () => [],
  rendererDiagnostic() {},
};

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { Composer } = await import('./Composer.tsx');
const { DesktopToastRegion, DESKTOP_TOAST_EVENT } = await import('./desktop-toasts.tsx');

const baseProps = {
  turnBusy: false,
  commandBusy: false,
  transitioning: false,
  focusRequest: 0,
  projectScope: 'C:/project',
  hasConversation: true,
  provider: 'openai-oauth',
  model: 'test-model',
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

async function mount(t, id, props) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  await act(async () =>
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
          ...props,
        }),
        React.createElement(DesktopToastRegion, { toasts: [], bridgeError: '', onDismissBridgeError() {} })
      )
    )
  );
  return host;
}

/** Runs `action` and resolves with the toast it raises, once rendered. */
async function toastOf(action) {
  const raised = new Promise((resolve) => window.addEventListener(DESKTOP_TOAST_EVENT, resolve, { once: true }));
  await act(async () => action());
  await raised;
  await act(async () => {});
  const toasts = document.querySelectorAll('.mx-toast');
  assert.equal(toasts.length, 1);
  return toasts[0].textContent;
}

test("an attached file of a type the composer refuses gets its reason as the toast's own sentence", async (t) => {
  const host = await mount(t, 'notice-file', { submit: async () => true });
  const input = host.querySelector('input[type="file"]');
  const file = new window.File([new Uint8Array([0, 1, 2, 0, 255])], 'blob.bin', { type: 'application/octet-stream' });
  Object.defineProperty(input, 'files', { configurable: true, value: [file] });
  const text = await toastOf(() => input.dispatchEvent(new window.Event('change', { bubbles: true })));
  assert.match(text, /blob\.bin: this file type can't be attached\./);
  assert.doesNotMatch(text, /Something went wrong/);
});

test('a send the provider refuses for its rate limit says so in the classified wording, not its raw text', async (t) => {
  const host = await mount(t, 'notice-send', {
    submit: async () => {
      throw new Error('429 Too Many Requests: rate limit exceeded');
    },
  });
  const field = host.querySelector('textarea');
  await act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set.call(field, 'hello');
    field.dispatchEvent(new window.Event('input', { bubbles: true }));
  });
  const text = await toastOf(() =>
    host.querySelector('form.composer').dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }))
  );
  assert.match(text, /The provider is temporarily limiting requests\./);
  assert.doesNotMatch(text, /429 Too Many Requests/);
});
