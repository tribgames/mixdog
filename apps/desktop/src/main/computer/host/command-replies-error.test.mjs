import assert from 'node:assert/strict';
import test from 'node:test';
import { createCommandReplies } from './command-replies.ts';
import { observationRoute } from './command-observation-routes.ts';

test('an unavailable recapture carries trusted error metadata separately from reply text', async () => {
  const replies = createCommandReplies({
    sessionIdFor: () => 'fixture',
    invalidateActionTargets() {},
    freshObservedWindowScope: () => undefined,
    resolveRecaptureWindowTarget: async () => ({ windowId: '', error: 'no exact target' }),
    captureAfterAction: async () => assert.fail('do not capture an invented target'),
  });
  const result = await replies.recaptureRequiredReply(
    { action: 'clipboard_read' },
    new Error('computer_foreground_available_recapture_required: desktop lane changed')
  );
  assert.equal(result.isError, true);
  assert.equal(JSON.parse(result.text).ok, false);
  assert.equal(result.image, undefined);
});

test('observation replies attach structured frame metadata for window and screen frames even with image_output file', async () => {
  const replies = createCommandReplies({
    sessionIdFor: () => 'frame-meta-fixture',
    invalidateActionTargets() {},
    freshObservedWindowScope: () => undefined,
    resolveRecaptureWindowTarget: async () => ({ windowId: '' }),
    captureAfterAction: async () => assert.fail('unused'),
  });
  const windowFrame = {
    id: 'frame-win-zoom',
    kind: 'window',
    sourceId: 'window:2',
    windowId: 'hwnd:0x2',
    captureWidth: 400,
    captureHeight: 300,
  };
  const screenFrame = {
    id: 'frame-scr-1',
    kind: 'screen',
    sourceId: 'screen:0',
    displayId: '0',
    captureWidth: 1200,
    captureHeight: 800,
  };
  const image = { mimeType: 'image/jpeg', data: Buffer.from([0xff, 0xd8, 0xff, 0xd9]).toString('base64') };
  const host = {
    sessionIdFor: () => 'frame-meta-fixture',
    verifyWindowState: async () => assert.fail('unused'),
    listComputerApps: async () => assert.fail('unused'),
    rememberObservedWindowScope() {},
    captureComputer: async () => ({
      payload: { ok: true, action: 'capture', frame_id: windowFrame.id, width: 400, height: 300 },
      frame: windowFrame,
    }),
    captureScreenshot: async () => ({
      description: 'Screenshot of Display 1 (1200x800); frame_id=frame-scr-1; coordinates are pixels in this frame',
      image,
      frameId: screenFrame.id,
      frame: screenFrame,
    }),
    captureZoom: async () => ({
      description: 'Zoom of frame-0 region (0,0)-(400,300) (400x300); frame_id=frame-win-zoom; coordinates are pixels in this frame',
      image,
      frameId: windowFrame.id,
      frame: windowFrame,
    }),
  };

  const fileZoom = await observationRoute(host, replies, { action: 'zoom', image_output: 'file' }, 'zoom');
  assert.equal(fileZoom.image, undefined);
  assert.match(fileZoom.text, /frame written to /);
  assert.deepEqual(fileZoom.frame, {
    id: 'frame-win-zoom',
    width: 400,
    height: 300,
    kind: 'window',
    sourceId: 'window:2',
    windowId: 'hwnd:0x2',
  });

  const fileScreen = await observationRoute(
    host,
    replies,
    { action: 'screenshot', screen: 0, image_output: 'file' },
    'screenshot'
  );
  assert.equal(fileScreen.image, undefined);
  assert.match(fileScreen.text, /frame written to /);
  assert.deepEqual(fileScreen.frame, {
    id: 'frame-scr-1',
    width: 1200,
    height: 800,
    kind: 'screen',
    sourceId: 'screen:0',
    displayId: '0',
  });

  const captureReply = await observationRoute(host, replies, { action: 'capture', image_output: 'file' }, 'capture');
  assert.equal(captureReply.image, undefined);
  assert.deepEqual(captureReply.frame, {
    id: 'frame-win-zoom',
    width: 400,
    height: 300,
    kind: 'window',
    sourceId: 'window:2',
    windowId: 'hwnd:0x2',
  });
});
