import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, { html: '<!doctype html><html><body></body></html>' });
after(restore);

const { createRoot } = await import('react-dom/client');
const { commitImmediateOverlay, usePressTrigger } = await import('./immediate-overlay.ts');

const h = React.createElement;

/** A trigger that toggles a panel, whose field takes the focus as it opens. */
function Trigger({ onActivate }) {
  const [open, setOpen] = React.useState(false);
  const field = React.useRef(null);
  React.useEffect(() => {
    if (open) queueMicrotask(() => field.current?.focus());
  }, [open]);
  const press = usePressTrigger(() => {
    onActivate();
    commitImmediateOverlay(() => setOpen((shown) => !shown));
  });
  return h(
    React.Fragment,
    null,
    h('button', { type: 'button', 'aria-expanded': open, ...press }),
    open && h('input', { ref: field })
  );
}

async function mount(t) {
  const host = document.body.appendChild(document.createElement('div'));
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  let activations = 0;
  await act(async () => root.render(h(Trigger, { onActivate: () => (activations += 1) })));
  const button = host.querySelector('button');
  const fire = (type, pointerType, init = {}) =>
    act(async () =>
      button.dispatchEvent(
        new window.PointerEvent(type, { bubbles: true, cancelable: true, button: 0, pointerType, ...init })
      )
    );
  return {
    button,
    fire,
    /** What a browser sends for a tap: the focus is the trigger's before the click. */
    async tap(pointerType) {
      await fire('pointerdown', pointerType);
      await fire('pointerup', pointerType);
      button.focus();
      await fire('click', pointerType, { detail: 1 });
    },
    seen: () => ({ activations, open: button.getAttribute('aria-expanded') === 'true' }),
  };
}

for (const pointerType of ['touch', 'pen']) {
  test(`${pointerType}: a press that scrolls or slides off does nothing; a tap opens once and the next one closes`, async (t) => {
    const { button, fire, tap, seen } = await mount(t);
    await fire('pointerdown', pointerType);
    await fire('pointercancel', pointerType);
    assert.deepEqual(seen(), { activations: 0, open: false }, 'the browser took the press for a scroll');
    await fire('pointerdown', pointerType);
    await fire('pointerup', pointerType);
    assert.deepEqual(seen(), { activations: 0, open: false }, 'no click came: the pointer slid off');

    await tap(pointerType);
    assert.deepEqual(seen(), { activations: 1, open: true });
    assert.equal(document.activeElement, button, 'the focus stays on the trigger, as after a mouse press');
    await tap(pointerType);
    assert.deepEqual(seen(), { activations: 2, open: false });
  });
}

test('a tap the browser hands to the trigger as a click alone opens it', async (t) => {
  const { fire, seen } = await mount(t);
  await fire('click', 'touch', { detail: 1 });
  assert.deepEqual(seen(), { activations: 1, open: true });
});

test('a mouse opens on the press and its click changes nothing, also one synthesized with detail 0', async (t) => {
  const { fire, seen } = await mount(t);
  await fire('pointerdown', 'mouse');
  assert.deepEqual(seen(), { activations: 1, open: true });
  await fire('click', 'mouse', { detail: 1 });
  assert.deepEqual(seen(), { activations: 1, open: true });
  await fire('pointerdown', 'mouse');
  await fire('click', 'mouse', { detail: 0 });
  assert.deepEqual(seen(), { activations: 2, open: false });
  await fire('pointerdown', 'mouse', { button: 2 });
  await fire('click', 'mouse', { detail: 1 });
  assert.deepEqual(seen(), { activations: 2, open: false }, 'neither another button nor a click without its press');
});

test('a keyboard click opens and what opened keeps the focus', async (t) => {
  const { button, fire, seen } = await mount(t);
  button.focus();
  await fire('click', '', { detail: 0 });
  assert.deepEqual(seen(), { activations: 1, open: true });
  assert.equal(document.activeElement.tagName, 'INPUT');
});
