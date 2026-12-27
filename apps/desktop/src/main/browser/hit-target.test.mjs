import assert from 'node:assert/strict';
import test from 'node:test';

import { BROWSER_HIT_GUARD } from './hit-target.ts';

function armedGuard() {
  const listeners = new Map();
  const view = {
    addEventListener: (type, listener) => listeners.set(type, listener),
    removeEventListener: (type) => listeners.delete(type),
    setTimeout: () => 1,
    clearTimeout() {},
    frameElement: null,
  };
  const element = { isConnected: true, ownerDocument: { defaultView: view }, getClientRects: () => [{}] };
  const guard = Function(`return (${BROWSER_HIT_GUARD})`)();
  guard.call(element, 'token', false);
  const fire = (path, type = 'pointerdown') => {
    let prevented = 0;
    listeners.get(type)({
      type,
      isTrusted: true,
      composedPath: () => path,
      preventDefault: () => {
        prevented++;
      },
      stopImmediatePropagation() {},
    });
    return prevented;
  };
  return { element, guard, fire, listeners };
}

test("the event-time guard accepts the control's own label as the landing spot", () => {
  const viaLabel = armedGuard();
  const label = { nodeType: 1, tagName: 'LABEL', control: viaLabel.element };
  assert.equal(viaLabel.fire([{ nodeType: 1, tagName: 'SPAN' }, label]), 0);
  assert.deepEqual(viaLabel.guard.call(viaLabel.element, 'token', true), { blocked: false });

  const otherLabel = armedGuard();
  const stranger = { nodeType: 1, tagName: 'LABEL', control: { isConnected: true } };
  assert.equal(otherLabel.fire([stranger]), 1, 'a label for another control is still an overlay');
  assert.deepEqual(otherLabel.guard.call(otherLabel.element, 'token', true), { blocked: true });
  assert.equal(otherLabel.listeners.size, 0, 'reading the outcome removes the listeners');
});

test('an overlay covering a still-present target after a press is still blocked', () => {
  const f = armedGuard();
  f.fire([f.element]);
  assert.equal(f.fire([{}], 'mouseup'), 1);
  assert.deepEqual(f.guard.call(f.element, 'token', true), { blocked: true });
});
