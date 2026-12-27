import assert from 'node:assert/strict';
import test from 'node:test';
import { JSDOM } from 'jsdom';

import { renderPairing, STRINGS, stateForPreview, viewFor, type Hooks } from './pairing-ui.ts';

const noHooks: Hooks = {
  onAction() {},
  onCodeInput() {},
  onOpenHost() {},
  onForgetHost() {},
};

test('code step: one redemption at a time — input and button wait with a pending label', () => {
  const dom = new JSDOM('<!doctype html><div id="screen"></div>');
  const root = dom.window.document.getElementById('screen') as HTMLElement;
  const s = STRINGS.ko;
  const state = { ...stateForPreview('code', s), busy: true };
  renderPairing(root, { view: viewFor(state, s), state, strings: s, codeValue: '482917' }, noHooks);
  assert.equal((root.querySelector('input') as HTMLInputElement).disabled, true);
  const connect = root.querySelector('[data-action="connect"]') as HTMLButtonElement;
  assert.deepEqual([connect.disabled, connect.textContent], [true, '연결 중…']);
});
