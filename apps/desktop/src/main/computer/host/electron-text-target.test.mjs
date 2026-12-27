import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import { runInNewContext } from 'node:vm';
import test from 'node:test';

registerHooks({
  resolve(specifier, context, next) {
    return specifier === 'electron'
      ? {
          url: 'data:text/javascript,export const screen = { screenToDipPoint: p => ({ x: p.x / 2, y: p.y / 2 }) }; export const BrowserWindow = { getAllWindows: () => globalThis.typingWindows || [] };',
          shortCircuit: true,
        }
      : next(specifier, context);
  },
});
const { typingTargetProbe } = await import('./electron-text-target.ts');

const { underEndpoint } = await import('./command-fence.ts');
/** The endpoint of the relayed command these inputs belong to, admitting everything. */
const fenced = (run) => underEndpoint({ signal: new AbortController().signal, commit() {}, track() {} }, run);

test('typing requires an editable focus and refuses a different editable target, including shadow DOM', () => {
  const field = { tagName: 'INPUT', type: 'text', contains: () => false };
  const document = { activeElement: field, elementFromPoint: () => field };
  const probe = () => runInNewContext(typingTargetProbe({ x: 1, y: 2 }), { document });
  assert.equal(probe(), true);
  // Canvas-hosted editors delegate focus away from the element under the pointer.
  document.elementFromPoint = () => ({});
  assert.equal(probe(), true);
  document.elementFromPoint = () => ({ tagName: 'TEXTAREA' });
  assert.equal(probe(), false);
  document.elementFromPoint = () => field;
  for (const property of ['disabled', 'readOnly']) {
    field[property] = true;
    assert.equal(probe(), false);
    field[property] = false;
  }
  field.type = 'checkbox';
  assert.equal(probe(), false);
  field.type = 'password';
  const shadowRoot = { activeElement: field, elementFromPoint: () => field };
  document.activeElement = { shadowRoot };
  document.elementFromPoint = () => ({ shadowRoot });
  assert.equal(probe(), true);
});

test('observation-only enabled during focus confirmation prevents text after the preparatory click', async () => {
  const { createInputDispatch } = await import('./input-dispatch.ts');
  let observeOnly = false,
    clicks = 0,
    textWrites = 0;
  globalThis.typingWindows = [
    {
      isDestroyed: () => false,
      getNativeWindowHandle: () => Buffer.from([1, 0, 0, 0]),
      getMediaSourceId: () => 'window:1:0',
      getContentBounds: () => ({ x: 0, y: 0 }),
      webContents: {
        isDestroyed: () => false,
        getZoomFactor: () => 1,
        executeJavaScript: async () => {
          observeOnly = true;
          return true;
        },
        insertText: async () => {
          textWrites++;
        },
      },
    },
  ];
  const dispatch = createInputDispatch(
    {
      assertExecutionNotAborted() {},
      isObserveOnly: () => observeOnly,
      sessionIdFor: () => 'typing-fixture',
      callPowerShell: async () => {
        clicks++;
        return { ok: true, result: { delivery_accepted: true } };
      },
    },
    { assertAction() {}, dispatchAuthority: () => ({}) }
  );
  try {
    await assert.rejects(
      fenced(() =>
        dispatch({ action: 'type', text: 'fixture' }, 'type', {
          targetWindowId: 'hwnd:0x1',
          physicalX: 2,
          physicalY: 2,
          allowedWindowIds: ['hwnd:0x1'],
        })
      ),
      /observation_only/
    );
    assert.equal(clicks, 1);
    assert.equal(textWrites, 0);
  } finally {
    delete globalThis.typingWindows;
  }
});

test('a failed preparatory click retains uncertainty and never sends app-owned text', async () => {
  const { createInputDispatch } = await import('./input-dispatch.ts');
  for (const uncertain of [true, false]) {
    let textWrites = 0;
    globalThis.typingWindows = [
      {
        isDestroyed: () => false,
        getNativeWindowHandle: () => Buffer.from([1, 0, 0, 0]),
        getMediaSourceId: () => 'window:1:0',
        webContents: {
          isDestroyed: () => false,
          insertText: async () => {
            textWrites++;
          },
        },
      },
    ];
    const dispatch = createInputDispatch(
      {
        assertExecutionNotAborted() {},
        isObserveOnly: () => false,
        sessionIdFor: () => 'typing-fixture',
        callPowerShell: async () => ({
          ok: true,
          result: {
            action: 'click',
            code: 'background_unsupported',
            text: 'fixture refusal',
            delivery_accepted: uncertain ? null : false,
            input_may_have_executed: uncertain,
          },
        }),
      },
      { assertAction() {}, dispatchAuthority: () => ({}) }
    );
    try {
      const response = await fenced(() =>
        dispatch({ action: 'type', text: 'must not be typed' }, 'type', {
          targetWindowId: 'hwnd:0x1',
          physicalX: 2,
          physicalY: 2,
          allowedWindowIds: ['hwnd:0x1'],
        })
      );
      assert.equal(response.result.action, 'type');
      assert.equal(response.result.code, 'background_unsupported');
      assert.equal(response.result.input_may_have_executed, uncertain);
      assert.equal(response.result.delivery_accepted, uncertain ? null : false);
      assert.equal(textWrites, 0);
    } finally {
      delete globalThis.typingWindows;
    }
  }
});
