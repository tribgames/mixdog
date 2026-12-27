import assert from 'node:assert/strict';
import test from 'node:test';
import { JSDOM } from 'jsdom';

// ApprovalCard reads the window while it loads.
const dom = new JSDOM('<!doctype html><div id="host"></div>', { url: 'https://mixdog.test/' });
for (const key of ['window', 'document', 'HTMLElement', 'Element', 'Node', 'navigator']) {
  Object.defineProperty(globalThis, key, { configurable: true, value: dom.window[key] });
}

const { phoneDockScreenAction } = await import('./phone-dock-switch.ts');
const { closeRemoteScreen, openRemoteScreen, remoteScreenOpen } = await import(
  './remote-screen-request.ts'
);

test('the ⋯ menu item opens the view and is absent without a host that serves it', () => {
  assert.equal(phoneDockScreenAction(false, true), null);
  const action = phoneDockScreenAction(true, false);
  assert.equal(action.id, 'switch-pc-screen');
  assert.equal(action.label, 'View entire PC screen');
  assert.equal(action.separatorBefore, false);
  assert.equal(phoneDockScreenAction(true, true).separatorBefore, true);
  assert.equal(remoteScreenOpen(), false);
  action.onSelect();
  assert.equal(remoteScreenOpen(), true);
  closeRemoteScreen();
  assert.equal(remoteScreenOpen(), false);
  openRemoteScreen();
  openRemoteScreen();
  assert.equal(remoteScreenOpen(), true);
  closeRemoteScreen();
});
