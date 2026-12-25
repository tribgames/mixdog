// Which window shows a Visualize tab, as the main window, a conversation's own and a tab's own each see it.
import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

test('a conversation in its window has its Visualize tabs, but for one that stands alone', async (t) => {
  const { window } = installTestDom(t, {
    jsdom: { url: 'http://localhost/' },
    expose: ['navigator'],
  });
  Object.defineProperty(window.navigator, 'userAgent', { value: 'Electron' });
  let hear;
  window.BroadcastChannel = class {
    set onmessage(listener) {
      hear = (data) => listener({ data });
    }
    postMessage() {}
    close() {}
  };
  const windows = await import('./visualize-windows.ts');
  windows.resetVisualizeWindows();
  const conversation = { kind: 'conversation', sessionId: 's' };
  const alone = { kind: 'visualize', sessionId: 's', tabIds: ['b'] };
  const places = () => ({
    a: windows.visualizeStandsHere('s', 'a'),
    b: windows.visualizeStandsHere('s', 'b'),
    links: windows.visualizeConversationHere('s'),
  });
  windows.tellVisualizeWindows({ type: 'pick', sessionId: 's', tabId: 'a' });
  hear({ type: 'stands', part: conversation, on: true });
  hear({ type: 'stands', part: alone, on: true });
  assert.deepEqual(places(), { a: false, b: false, links: false }, 'the main window');
  assert.equal(windows.visualizeStandsHere('other', 'a'), true);

  windows.takeVisualizePartBack(conversation);
  const leave = windows.standVisualizePart(conversation);
  assert.deepEqual(places(), { a: true, b: false, links: true }, 'the window of the conversation');
  assert.equal(windows.visualizeStandsHere('other', 'a'), false);
  leave();

  const end = windows.standVisualizePart(alone);
  assert.deepEqual(places(), { a: false, b: true, links: false }, 'the window of the tab');
  end();
  windows.resetVisualizeWindows();
});
