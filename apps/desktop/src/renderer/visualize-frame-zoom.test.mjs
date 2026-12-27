import assert from 'node:assert/strict';
import test from 'node:test';
import { JSDOM } from 'jsdom';

import { FRAME_ZOOM_REQUEST, frameZoomBridgeScript } from '../shared/frame-zoom-script.ts';
import { serveFrameZoom } from './visualize-frame-zoom.ts';
import { registerZoomTarget } from './zoom-target.ts';

// A real parent document with a real iframe window: the bridge script runs in
// the frame, its gestures are real DOM events dispatched on the frame's
// window, and what it posts is delivered to the parent as a message from it.
function remotePage(beforeBridge) {
  const dom = new JSDOM('<!doctype html><body><div id="panel"><iframe tabindex="0"></iframe></div></body>', {
    runScripts: 'outside-only',
  });
  const frame = dom.window.document.querySelector('iframe');
  const inner = frame.contentWindow;
  globalThis.window = dom.window;
  globalThis.document = dom.window.document;
  const posted = [];
  dom.window.postMessage = (message) => posted.push(JSON.parse(JSON.stringify(message)));
  beforeBridge?.(inner);
  inner.eval(frameZoomBridgeScript());
  // The frame is drawn at twice its layout size (the panel's zoom).
  Object.defineProperty(frame, 'clientWidth', { value: 400 });
  Object.defineProperty(frame, 'clientHeight', { value: 300 });
  frame.getBoundingClientRect = () => ({ left: 100, top: 40, width: 800, height: 600 });
  const received = [];
  const unregister = registerZoomTarget({
    element: dom.window.document.getElementById('panel'),
    enabled: () => true,
    hovered: () => true,
    command: (...args) => received.push(args),
  });
  dom.window.document.elementFromPoint = () => frame;
  const stop = serveFrameZoom(frame);
  const deliver = (data, source = inner) =>
    dom.window.dispatchEvent(new dom.window.MessageEvent('message', { data, source }));
  const flush = () => {
    for (const message of posted.splice(0)) deliver(message);
  };
  const done = () => {
    stop();
    unregister();
    dom.window.close();
  };
  return { dom, inner, frame, posted, received, deliver, flush, done };
}

test('only the frame itself can zoom the panel, and only with a well-formed message', () => {
  const { dom, received, deliver, done } = remotePage();
  try {
    deliver({ type: FRAME_ZOOM_REQUEST, zoom: 'in', x: 1, y: 1 }, dom.window);
    deliver({ type: 'other', zoom: 'in' });
    deliver({ type: FRAME_ZOOM_REQUEST, zoom: 'sideways' });
    deliver({ type: FRAME_ZOOM_REQUEST, zoom: 'in', x: Number.NaN, y: 1 });
    deliver(null);
    // Only the NaN place gets through, and as a placeless key.
    assert.deepEqual(received, [['in']]);
  } finally {
    done();
  }
});
