import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import test from 'node:test';

registerHooks({
  resolve(specifier, context, next) {
    return specifier === 'electron'
      ? {
          url:
            'data:text/javascript,' +
            encodeURIComponent(`
        export const BrowserWindow = { getAllWindows: () => globalThis.captureFixture?.windows || [] };
        export const desktopCapturer = { getSources: async (options) => globalThis.captureFixture.sources(options) };
        export const nativeImage = { createFromBuffer: (buffer) => globalThis.captureFixture.decode(buffer) };
        export const screen = {
          getDisplayMatching: () => ({ scaleFactor: globalThis.captureFixture?.scaleFactor ?? 1 }),
          dipToScreenRect: (_window, rect) => rect,
        };
      `),
          shortCircuit: true,
        }
      : next(specifier, context);
  },
});
const { createCaptureEngine } = await import('./capture.ts');
const { createSessionState } = await import('../session/state.ts');
const { createExecutionState } = await import('../host/execution-state.ts');
const { createInputDispatch } = await import('../host/input-dispatch.ts');
const { createComputerExecutionPolicy } = await import('../host/execution-policy.ts');
const { createCommandRouter } = await import('../host/command-router.ts');
const { createWindowReads } = await import('../host/window-reads.ts');
const { createWindowTargeting } = await import('../input/targeting.ts');
const { framePoint } = await import('./analysis.ts');
const { decodeBufferToBitmapOffThread, parseEncodedImageDimensions } = await import('../../capture-image-worker.ts');

const PNG_MAGIC = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);

const WINDOWS_PERMISSIONS = {
  screen_capture: 'not_required_on_windows',
  accessibility: 'not_required_on_windows',
  input: 'target_integrity_dependent',
};

function image(width, height, markerRect) {
  const bitmap = Buffer.alloc(width * height * 4, 128);
  for (let i = 3; i < bitmap.length; i += 4) bitmap[i] = 255;
  if (markerRect) {
    const x0 = Math.max(0, markerRect.x);
    const y0 = Math.max(0, markerRect.y);
    const x1 = Math.min(width, markerRect.x + markerRect.width);
    const y1 = Math.min(height, markerRect.y + markerRect.height);
    for (let y = y0; y < y1; y++) {
      for (let x = x0; x < x1; x++) {
        const off = (y * width + x) * 4;
        bitmap[off] = 200; // B
        bitmap[off + 1] = 120; // G
        bitmap[off + 2] = 40; // R
        bitmap[off + 3] = 255;
      }
    }
  }
  return {
    getSize: () => ({ width, height }),
    isEmpty: () => false,
    toBitmap: () => bitmap,
    toJPEG: () => Buffer.from('fixture pixels'),
    toPNG: () => Buffer.from(`lossless ${width}x${height}`),
    resize: ({ width: next, height: nextHeight }) => image(next, nextHeight ?? Math.round((height * next) / width)),
    crop: (region) => image(region.width, region.height),
  };
}

async function assertZoomMatchesMarker(base64Jpeg, expectedWidth, expectedHeight) {
  const jpeg = Buffer.from(base64Jpeg, 'base64');
  assert.deepEqual(parseEncodedImageDimensions(jpeg), { width: expectedWidth, height: expectedHeight });
  const decoded = await decodeBufferToBitmapOffThread({ bytes: jpeg });
  assert.equal(decoded.width, expectedWidth);
  assert.equal(decoded.height, expectedHeight);
  // Check corners and center match the marker color (R=40, G=120, B=200), not background gray (128).
  for (const [x, y] of [
    [0, 0],
    [expectedWidth - 1, 0],
    [0, expectedHeight - 1],
    [expectedWidth - 1, expectedHeight - 1],
    [Math.floor(expectedWidth / 2), Math.floor(expectedHeight / 2)],
  ]) {
    const off = (y * expectedWidth + x) * 4;
    const b = decoded.bitmap[off];
    const g = decoded.bitmap[off + 1];
    const r = decoded.bitmap[off + 2];
    assert.ok(b > 175 && r < 65 && Math.abs(g - 120) < 25, `pixel (${x},${y}) rgb=(${r},${g},${b}) missed marker rect`);
  }
}

function fixture(overrides = {}) {
  const bounds = {
    window_id: 'hwnd:0x1',
    x: -8,
    y: -31,
    width: 816,
    height: 631,
    client_x: 0,
    client_y: 0,
    client_width: 800,
    client_height: 600,
    related_window_ids: ['hwnd:0x1'],
  };
  const requests = [];
  const callPowerShell = async (request) => {
    requests.push(request);
    const supplied = await overrides.native?.(request);
    if (supplied) return supplied;
    if (request.action === 'input_idle_state')
      return {
        ok: true,
        result: { observer_ready: true, monitor: 'worker-a', sequence: 3 },
      };
    if (request.action === 'window_bounds') return { ok: true, result: bounds };
    if (request.action === 'snapshot')
      return {
        ok: true,
        result: { window_id: 'hwnd:0x1', elements: [], total_elements: 0 },
      };
    if (request.action === 'ocr_image') return { ok: true, result: { words: [], lines: [], total_words: 0 } };
    throw new Error(`unexpected fixture request: ${request.action}`);
  };
  const state = createSessionState({ callPowerShell });
  const execution = createExecutionState();
  const active = { sessionId: 'a', aborted: false };
  execution.activeExecutionsBySession.set('a', active);
  const host = {
    ...state,
    ...execution,
    callPowerShell,
    nativeSurfaceBackends: ['print_window', 'wgc'],
    readPermissions: () => WINDOWS_PERMISSIONS,
    ...overrides.host,
  };
  const capture = createCaptureEngine(host);
  globalThis.captureFixture = {
    sources: async () => [{ id: 'window:1:0', name: 'fixture', thumbnail: image(800, 600) }],
  };
  const run = (operation) => execution.executionContext.run(active, operation);
  return { state, execution, active, host, capture, run, requests, bounds };
}

test('a timed-out provider stays an error while later captures use fresh pixels without repeated worker restarts', async (t) => {
  let now = 10_000;
  t.mock.method(Date, 'now', () => now);
  let snapshots = 0;
  const failure = 'computer_command_timeout: command exceeded 2500ms; the input host was restarted';
  const f = fixture({
    native: (request) => {
      if (request.action !== 'snapshot') return;
      snapshots++;
      throw new Error(failure);
    },
  });
  const command = { action: 'capture', window_id: 'hwnd:0x1', session_id: 'a', mode: 'state' };
  for (let index = 0; index < 3; index++) {
    const result = await f.run(() => f.capture.captureComputer(command));
    assert.equal(result.payload.accessibility_status, 'error');
    if (index === 0) assert.equal(result.payload.accessibility_error, failure);
    else {
      // Only the read that timed out restarted the host; a cache hit says so.
      assert.match(result.payload.accessibility_error, /^computer_command_timeout: cached result of an earlier/);
      assert.doesNotMatch(result.payload.accessibility_error, /restarted/);
    }
    assert.equal(result.payload.accessibility_cache, 'timed_out_provider');
    assert.equal(result.payload.accessibility_retry_after_ms, 30_000);
    assert.equal(result.payload.pixel_status, 'available');
    assert.equal(result.payload.foreground_input_ready, true);
  }
  assert.equal(snapshots, 1);
  await assert.rejects(
    f.run(() => f.capture.captureComputer({ ...command, mode: 'ax' })),
    /computer_command_timeout/
  );
  assert.equal(snapshots, 2, 'explicit semantic inspection is never replaced by cached absence');
  now += 30_001;
  await f.run(() => f.capture.captureComputer(command));
  assert.equal(snapshots, 3, 'the provider may recover after the bounded retry delay');
});

test('the observation after an action takes the cached stall instead of spending the timeout again', async (t) => {
  const now = 10_000;
  t.mock.method(Date, 'now', () => now);
  let snapshots = 0;
  const f = fixture({
    native: (request) => {
      if (request.action !== 'snapshot') return;
      snapshots++;
      throw new Error('computer_command_timeout: snapshot exceeded 2500ms');
    },
  });
  const observation = {
    action: 'capture',
    mode: 'ax',
    window_id: 'hwnd:0x1',
    session_id: 'a',
    observation_after: true,
  };
  await assert.rejects(
    f.run(() => f.capture.captureComputer(observation)),
    /computer_command_timeout/
  );
  assert.equal(snapshots, 1);
  const cached = await f.run(() => f.capture.captureComputer(observation));
  assert.equal(cached.payload.ok, true);
  assert.equal(cached.payload.accessibility_cache, 'timed_out_provider');
  assert.equal(cached.payload.returned_elements, 0);
  assert.equal(snapshots, 1, 'the post-action observation never restarts the stalled provider');
  // An explicit ax capture keeps its escape hatch.
  await assert.rejects(
    f.run(() => f.capture.captureComputer({ ...observation, observation_after: false })),
    /computer_command_timeout/
  );
  assert.equal(snapshots, 2);
});

test('releasing a session forgets which frames it was already sent', async () => {
  const f = fixture();
  const action = { action: 'click', window_id: 'hwnd:0x1', session_id: 'a' };
  const after = () => f.run(() => f.capture.captureAfterAction(action, 'hwnd:0x1', 0));
  assert.ok((await after()).image);
  const repeated = await after();
  assert.equal(repeated.image, undefined);
  assert.equal(repeated.metadata.image_unchanged, true);
  // A released session starts over: its next observation carries the frame again.
  f.capture.releaseCaptureSession('a');
  const fresh = await after();
  assert.ok(fresh.image, 'the first frame after release must not be dropped as a repeat');
  assert.equal(fresh.metadata.image_unchanged, undefined);
});

test('a provider that keeps timing out is retried on a doubling delay, and one good read clears it', async (t) => {
  let now = 10_000;
  t.mock.method(Date, 'now', () => now);
  let stalled = true;
  const f = fixture({
    native: (request) => {
      if (request.action !== 'snapshot') return;
      if (stalled) throw new Error('computer_command_timeout: snapshot exceeded 2500ms');
      return { ok: true, result: { elements: [], total_elements: 0, window_id: 'hwnd:0x1' } };
    },
  });
  const command = { action: 'capture', window_id: 'hwnd:0x1', session_id: 'a', mode: 'state' };
  for (const expected of [30_000, 60_000, 120_000, 120_000]) {
    const result = await f.run(() => f.capture.captureComputer(command));
    assert.equal(result.payload.accessibility_retry_after_ms, expected);
    now += expected + 1;
  }
  stalled = false;
  const recovered = await f.run(() => f.capture.captureComputer(command));
  assert.equal(recovered.payload.accessibility_cache, undefined);
  stalled = true;
  const relapsed = await f.run(() => f.capture.captureComputer(command));
  assert.equal(relapsed.payload.accessibility_retry_after_ms, 30_000, 'recovery resets the escalation');
});

test('state capture retains lossless source pixels for OCR while keeping the model image compact', async () => {
  const f = fixture();
  Object.assign(f.bounds, {
    width: 2000,
    height: 1000,
    client_width: 2000,
    client_height: 1000,
  });
  globalThis.captureFixture.sources = async () => [{ id: 'window:1:0', name: 'fixture', thumbnail: image(2000, 1000) }];
  const result = await f.run(() =>
    f.capture.captureComputer({
      action: 'capture',
      window_id: 'hwnd:0x1',
      session_id: 'a',
      mode: 'state',
    })
  );
  const ocr = f.requests.find((request) => request.action === 'ocr_image');
  const ocrBytes = Buffer.from(ocr.image_base64, 'base64');
  assert.ok(ocrBytes.subarray(0, 8).equals(PNG_MAGIC), 'OCR image must be lossless PNG');
  assert.deepEqual(parseEncodedImageDimensions(ocrBytes), { width: 2000, height: 1000 });
  assert.ok(result.payload.width < 2000);
  assert.equal(result.image.mimeType, 'image/jpeg');
  assert.equal(result.payload.ocrImage, undefined);
});

test('missing compositor sources use an exact window-owned surface, including zoom', async () => {
  const nativeBounds = { x: -8, y: -31, width: 816, height: 631 };
  const expectedCrop = { x: 10, y: 20, width: 100, height: 100 };
  const f = fixture({
    native: (request) =>
      request.action === 'window_capture'
        ? {
            ok: true,
            result: {
              window_id: 'hwnd:0x1',
              capture_source: 'window_surface',
              ...nativeBounds,
              image_base64: Buffer.from('native fixture').toString('base64'),
            },
          }
        : undefined,
  });
  globalThis.captureFixture.sources = async () => [];
  globalThis.captureFixture.decode = () => image(816, 631, expectedCrop);
  const shot = await f.run(() =>
    f.capture.captureScreenshot({
      action: 'screenshot',
      window_id: 'hwnd:0x1',
      session_id: 'a',
    })
  );
  assert.equal(shot.route, 'window_surface');
  assert.deepEqual(
    [shot.frame.originX, shot.frame.originY, shot.frame.physicalWidth, shot.frame.physicalHeight],
    [-8, -31, 816, 631]
  );
  const zoom = await f.run(() =>
    f.capture.captureZoom({
      action: 'zoom',
      frame_id: shot.frameId,
      region: [10, 20, 110, 120],
      session_id: 'a',
    })
  );
  assert.ok(zoom.image);
  await assertZoomMatchesMarker(zoom.image.data, expectedCrop.width, expectedCrop.height);
  assert.equal(f.requests.filter((request) => request.action === 'window_capture').length, 2);
});

test('native fallback rejects screen crops and another window before publishing pixels', async () => {
  for (const result of [
    { window_id: 'hwnd:0x2', capture_source: 'window_surface' },
    { window_id: 'hwnd:0x1', capture_source: 'screen_region' },
  ]) {
    const f = fixture({
      native: (request) =>
        request.action === 'window_capture'
          ? { ok: true, result: { ...result, x: 0, y: 0, width: 800, height: 600, image_base64: 'fixture' } }
          : undefined,
    });
    globalThis.captureFixture.sources = async () => [];
    globalThis.captureFixture.decode = () => {
      throw new Error('foreign pixels must not be decoded');
    };
    const shot = await f.run(() =>
      f.capture.captureScreenshot({ action: 'screenshot', window_id: 'hwnd:0x1', session_id: 'a' })
    );
    assert.equal(shot.image, undefined);
    assert.equal(shot.pixelUnavailable.code, 'pixel_unavailable');
    assert.equal(f.state.framesBySession.get('a')?.size || 0, 0);
  }
});

test('unusable PrintWindow pixels fall through to WGC and zoom retains that exact backend', async () => {
  const expectedCrop = { x: 10, y: 20, width: 100, height: 100 };
  const f = fixture({
    native: (request) =>
      request.action === 'window_capture'
        ? {
            ok: true,
            result: {
              window_id: 'hwnd:0x1',
              capture_source: 'window_surface',
              x: 0,
              y: 0,
              width: 800,
              height: 600,
              image_base64: Buffer.from(request.capture_backend).toString('base64'),
            },
          }
        : undefined,
  });
  globalThis.captureFixture.sources = async () => [];
  globalThis.captureFixture.decode = (buffer) => {
    const pixels = image(800, 600, expectedCrop);
    if (buffer.toString() === 'print_window') pixels.toBitmap = () => Buffer.alloc(800 * 600 * 4);
    return pixels;
  };
  const shot = await f.run(() =>
    f.capture.captureScreenshot({
      action: 'screenshot',
      window_id: 'hwnd:0x1',
      session_id: 'a',
    })
  );
  assert.equal(shot.route, 'window_surface');
  assert.equal(shot.frame.sourceId, 'window-surface:wgc:hwnd:0x1');
  assert.equal(shot.frame.nativeBackend, 'wgc');
  assert.deepEqual(
    shot.captureAttempts.map(({ backend, status, code }) => [backend, status, code]),
    [
      ['print_window', 'unavailable', 'blank_black_frame'],
      ['wgc', 'captured', undefined],
    ]
  );
  const zoom = await f.run(() =>
    f.capture.captureZoom({
      action: 'zoom',
      frame_id: shot.frameId,
      region: [10, 20, 110, 120],
      session_id: 'a',
    })
  );
  assert.ok(zoom.image);
  await assertZoomMatchesMarker(zoom.image.data, expectedCrop.width, expectedCrop.height);
  assert.deepEqual(
    f.requests.filter((request) => request.action === 'window_capture').map((request) => request.capture_backend),
    ['print_window', 'wgc', 'wgc']
  );
});

test('a rendered title bar cannot make a blank native client surface usable', async () => {
  const f = fixture({
    native: (request) =>
      request.action === 'window_capture'
        ? {
            ok: true,
            result: {
              window_id: 'hwnd:0x1',
              capture_source: 'window_surface',
              x: -8,
              y: -31,
              width: 816,
              height: 631,
              image_base64: Buffer.from(request.capture_backend).toString('base64'),
            },
          }
        : undefined,
  });
  globalThis.captureFixture.sources = async () => [];
  globalThis.captureFixture.decode = (buffer) => {
    const pixels = image(816, 631);
    if (buffer.toString() === 'print_window') {
      pixels.toBitmap = () => {
        const bitmap = Buffer.alloc(816 * 631 * 4, 128);
        for (let y = 31; y < 631; y++) bitmap.fill(255, (y * 816 + 8) * 4, (y * 816 + 808) * 4);
        return bitmap;
      };
    }
    return pixels;
  };
  const shot = await f.run(() =>
    f.capture.captureScreenshot({ action: 'screenshot', window_id: 'hwnd:0x1', session_id: 'a' })
  );
  assert.equal(shot.frame.nativeBackend, 'wgc');
  assert.deepEqual(
    shot.captureAttempts.map(({ backend, status, code }) => [backend, status, code]),
    [
      ['print_window', 'unavailable', 'blank_white_frame'],
      ['wgc', 'captured', undefined],
    ]
  );
});

test('native capture denial, geometry changes and minimized targets do not switch backend or owner', async () => {
  for (const code of ['capture_denied', 'capture_geometry_changed', 'capture_minimized', 'capture_cloaked']) {
    const f = fixture({
      native: (request) =>
        request.action === 'window_capture' ? { ok: false, error: `${code}|fixture failure` } : undefined,
    });
    f.bounds.owner_id = 'hwnd:0x2';
    globalThis.captureFixture.sources = async () => [];
    const shot = await f.run(() =>
      f.capture.captureScreenshot({
        action: 'screenshot',
        window_id: 'hwnd:0x1',
        session_id: 'a',
      })
    );
    assert.equal(shot.image, undefined);
    assert.match(shot.pixelUnavailable.message, new RegExp(code));
    // A hidden window says how to bring it back; recapturing cannot.
    const hidden = code === 'capture_minimized' || code === 'capture_cloaked';
    assert.equal(shot.pixelUnavailable.reason, hidden ? 'window_hidden' : 'capture_source_unavailable');
    if (hidden) assert.match(shot.pixelUnavailable.message, /window focus/);
    assert.deepEqual(
      f.requests.filter((request) => request.action === 'window_capture').map((request) => request.capture_backend),
      ['print_window']
    );
    assert.ok(f.requests.every((request) => !request.window_id || request.window_id === 'hwnd:0x1'));
  }
});

test('a native geometry change falls to a working compositor, whose frame is still validated, and skips WGC', async () => {
  const f = fixture({
    native: (request) =>
      request.action === 'window_capture' ? { ok: false, error: 'capture_geometry_changed|resized' } : undefined,
  });
  const shot = await f.run(() =>
    f.capture.captureScreenshot({ action: 'screenshot', window_id: 'hwnd:0x1', session_id: 'a' })
  );
  assert.ok(shot.image);
  assert.equal(shot.route, 'composited');
  assert.equal(shot.frame.physicalWidth, 800);
  assert.equal(shot.frame.physicalHeight, 600);
  assert.deepEqual(
    shot.captureAttempts.map(({ backend, status, code }) => [backend, status, code]),
    [
      ['print_window', 'failed', 'capture_geometry_changed'],
      ['composited', 'captured', undefined],
    ]
  );
  assert.deepEqual(
    f.requests.filter((request) => request.action === 'window_capture').map((request) => request.capture_backend),
    ['print_window']
  );

  // The compositor frame faces the same checks: a mismatched shape is refused
  // and the geometry change is what the caller hears.
  const wrong = fixture({
    native: (request) =>
      request.action === 'window_capture' ? { ok: false, error: 'capture_geometry_changed|resized' } : undefined,
  });
  globalThis.captureFixture.sources = async () => [{ id: 'window:1:0', name: 'fixture', thumbnail: image(300, 600) }];
  const refused = await wrong.run(() =>
    wrong.capture.captureScreenshot({ action: 'screenshot', window_id: 'hwnd:0x1', session_id: 'a' })
  );
  assert.equal(refused.image, undefined);
  assert.match(refused.pixelUnavailable.message, /capture_geometry_changed/);
});

test('macOS captures through the per-window composited source and names a missing Screen Recording grant', async () => {
  for (const [screen_capture, expected] of [
    ['denied', /composited: macOS Screen Recording is not granted/],
    ['granted', /exact window capture unavailable; composited: capture_source_unavailable/],
  ]) {
    const f = fixture({
      host: {
        nativeSurfaceBackends: [],
        readPermissions: () => ({ screen_capture, accessibility: 'granted', input: 'accessibility_dependent' }),
      },
    });
    globalThis.captureFixture.sources = async () => [];
    const shot = await f.run(() =>
      f.capture.captureScreenshot({ action: 'screenshot', window_id: 'hwnd:0x1', session_id: 'a' })
    );
    assert.equal(shot.image, undefined);
    assert.equal(shot.pixelUnavailable.reason, 'capture_source_unavailable');
    assert.match(shot.pixelUnavailable.message, expected);
    assert.doesNotMatch(shot.pixelUnavailable.message, /wgc|print_window/);
    // No Windows-only surface is requested from the macOS worker.
    assert.equal(
      f.requests.some((request) => request.action === 'window_capture'),
      false
    );
  }

  const f = fixture({
    host: {
      nativeSurfaceBackends: [],
      readPermissions: () => ({
        screen_capture: 'granted',
        accessibility: 'granted',
        input: 'accessibility_dependent',
      }),
    },
  });
  const shot = await f.run(() =>
    f.capture.captureScreenshot({ action: 'screenshot', window_id: 'hwnd:0x1', session_id: 'a' })
  );
  assert.ok(shot.image);
  assert.equal(shot.frame.nativeBackend, undefined);
  assert.deepEqual(
    shot.captureAttempts.map(({ backend, status }) => [backend, status]),
    [['composited', 'captured']]
  );
});

test('cancellation after PrintWindow failure prevents WGC capture', async () => {
  const f = fixture({
    native: (request) => {
      if (request.action !== 'window_capture') return;
      f.active.aborted = true;
      return { ok: false, error: 'capture_source_unavailable|fixture failure' };
    },
  });
  globalThis.captureFixture.sources = async () => [];
  await assert.rejects(
    f.run(() =>
      f.capture.captureScreenshot({
        action: 'screenshot',
        window_id: 'hwnd:0x1',
        session_id: 'a',
      })
    ),
    /computer_session_aborted/
  );
  assert.equal(f.requests.filter((request) => request.action === 'window_capture').length, 1);
  assert.equal(f.state.framesBySession.get('a')?.size || 0, 0);
});

test('native cleanup failure remains separate from the primary failure and stops owner fallback', async () => {
  const f = fixture({
    native: (request) =>
      request.action === 'window_capture'
        ? {
            ok: false,
            error: 'capture_wgc_unavailable|private provider detail',
            result: { capture_cleanup: { status: 'failed', text: 'private cleanup detail' } },
          }
        : undefined,
  });
  f.bounds.owner_id = 'hwnd:0x2';
  globalThis.captureFixture.sources = async () => [];
  const shot = await f.run(() =>
    f.capture.captureScreenshot({
      action: 'screenshot',
      window_id: 'hwnd:0x1',
      session_id: 'a',
    })
  );
  assert.equal(shot.image, undefined);
  assert.equal(shot.captureAttempts.at(-1).code, 'capture_wgc_unavailable');
  assert.deepEqual(shot.captureAttempts.at(-1).cleanup, { status: 'failed' });
  assert.equal(f.requests.filter((request) => request.action === 'window_capture').length, 1);
  assert.equal(JSON.stringify(shot).includes('private'), false);
});

test('capture payload retains earlier failures after successful fallback', async () => {
  const f = fixture({
    native: (request) => {
      if (request.action !== 'window_capture') return undefined;
      if (request.capture_backend === 'print_window')
        return { ok: false, error: 'capture_source_unavailable|fixture failure' };
      return {
        ok: true,
        result: {
          window_id: 'hwnd:0x1',
          capture_source: 'window_surface',
          x: 0,
          y: 0,
          width: 800,
          height: 600,
          image_base64: 'fixture',
          capture_cleanup: { status: 'confirmed' },
        },
      };
    },
  });
  globalThis.captureFixture.sources = async () => [];
  globalThis.captureFixture.decode = () => image(800, 600);
  const capture = await f.run(() =>
    f.capture.captureComputer({
      action: 'capture',
      mode: 'vision',
      window_id: 'hwnd:0x1',
      session_id: 'a',
    })
  );
  assert.deepEqual(
    capture.payload.capture_attempts.map((row) => [row.backend, row.status]),
    [
      ['print_window', 'failed'],
      ['wgc', 'captured'],
    ]
  );
  assert.equal(capture.payload.capture_attempts[1].cleanup.status, 'confirmed');
});

test('portrait captures register the final bounded image dimensions for coordinate input', async () => {
  const f = fixture();
  Object.assign(f.bounds, { width: 1275, height: 2274, client_width: 1275, client_height: 2274 });
  globalThis.captureFixture.sources = async () => [{ id: 'window:1:0', thumbnail: image(1275, 2274) }];
  const shot = await f.run(() =>
    f.capture.captureScreenshot({ action: 'screenshot', window_id: 'hwnd:0x1', session_id: 'a' })
  );
  assert.ok(shot.frame.captureHeight <= 1568);
  assert.ok(Math.ceil(shot.frame.captureWidth / 28) * Math.ceil(shot.frame.captureHeight / 28) <= 1568);
  assert.equal(shot.frame.physicalWidth, 1275);
  assert.equal(shot.frame.physicalHeight, 2274);
  assert.match(shot.description, new RegExp(`${shot.frame.captureWidth}x${shot.frame.captureHeight}`));
});

test('a Windows composited frame maps clicks onto the rectangle the compositor drew', async () => {
  // Measured on a Chrome window: Electron's thumbnail covers the window rect
  // inset by the resize-frame metrics, which is neither its outer nor its client rect.
  const drawn = { x: 2574, y: 272, width: 1357, height: 1282 };
  const f = fixture({
    native: (request) =>
      request.action === 'window_capture' ? { ok: false, error: 'capture_source_unavailable|fixture' } : undefined,
  });
  Object.assign(f.bounds, {
    x: 2570,
    y: 271,
    width: 1365,
    height: 1287,
    client_x: 2578,
    client_y: 271,
    client_width: 1349,
    client_height: 1279,
    composited_x: drawn.x,
    composited_y: drawn.y,
    composited_width: drawn.width,
    composited_height: drawn.height,
  });
  globalThis.captureFixture.sources = async ({ thumbnailSize }) => [
    { id: 'window:1:0', name: 'fixture', thumbnail: image(thumbnailSize.width, thumbnailSize.height) },
  ];
  const shot = await f.run(() =>
    f.capture.captureScreenshot({ action: 'screenshot', window_id: 'hwnd:0x1', session_id: 'a' })
  );
  assert.equal(shot.route, 'composited');
  const { frame } = shot;
  assert.ok(frame.captureWidth < drawn.width, 'the frame is downscaled');
  assert.deepEqual(framePoint(frame, 0, 0), { x: drawn.x, y: drawn.y });
  // The frame's last pixel shows the last drawn pixel, to within the downscale.
  const last = framePoint(frame, frame.captureWidth - 1, frame.captureHeight - 1);
  assert.ok(Math.abs(last.x - (drawn.x + drawn.width - 1)) <= 1, JSON.stringify(last));
  assert.ok(Math.abs(last.y - (drawn.y + drawn.height - 1)) <= 1, JSON.stringify(last));
});

test('client origin zero and app-owned zoom retain the observed surface coordinates', async () => {
  const f = fixture();
  const expectedCrop = { x: 10, y: 20, width: 100, height: 100 };
  const owned = {
    isDestroyed: () => false,
    webContents: { isDestroyed: () => false },
    getNativeWindowHandle: () => Buffer.from([1, 0, 0, 0]),
    getMediaSourceId: () => 'window:1:0',
    getContentBounds: () => ({ x: 0, y: 0, width: 800, height: 600 }),
    capturePage: async () => image(800, 600, expectedCrop),
  };
  globalThis.captureFixture.windows = [owned];
  const shot = await f.run(() =>
    f.capture.captureScreenshot({
      action: 'screenshot',
      window_id: 'hwnd:0x1',
      session_id: 'a',
    })
  );
  assert.equal(shot.frame.originX, 0);
  assert.equal(shot.frame.originY, 0);
  const zoom = await f.run(() =>
    f.capture.captureZoom({
      action: 'zoom',
      frame_id: shot.frameId,
      region: [10, 20, 110, 120],
      session_id: 'a',
    })
  );
  await assertZoomMatchesMarker(zoom.image.data, expectedCrop.width, expectedCrop.height);
  const frame = f.state.framesBySession.get('a').get(zoom.frameId);
  assert.deepEqual([frame.originX, frame.originY, frame.physicalWidth, frame.physicalHeight], [10, 20, 100, 100]);
});

test('a composited zoom on a macOS Retina display cuts from the backing pixels, not the point-sized frame', async () => {
  const f = fixture({ host: { nativeSurfaceBackends: [] } });
  const requested = [];
  // Native points are backing pixels / scale on macOS only; elsewhere they are pixels already.
  const scale = process.platform === 'darwin' ? 2 : 1;
  globalThis.captureFixture.scaleFactor = 2;
  globalThis.captureFixture.sources = async (options) => {
    requested.push(options.thumbnailSize);
    return [
      {
        id: 'window:1:0',
        name: 'fixture',
        thumbnail: image(options.thumbnailSize.width, options.thumbnailSize.height, {
          x: Math.round(10 * scale),
          y: Math.round(20 * scale),
          width: Math.round(100 * scale),
          height: Math.round(100 * scale),
        }),
      },
    ];
  };
  try {
    const shot = await f.run(() =>
      f.capture.captureScreenshot({ action: 'screenshot', window_id: 'hwnd:0x1', session_id: 'a' })
    );
    const parent = f.state.framesBySession.get('a').get(shot.frameId);
    const zoom = await f.run(() =>
      f.capture.captureZoom({ action: 'zoom', frame_id: shot.frameId, region: [10, 20, 110, 120], session_id: 'a' })
    );
    assert.ok(zoom.image);
    assert.deepEqual(requested.at(-1), {
      width: Math.round(parent.windowWidth * scale),
      height: Math.round(parent.windowHeight * scale),
    });
    const frame = f.state.framesBySession.get('a').get(zoom.frameId);
    await assertZoomMatchesMarker(
      zoom.image.data,
      Math.round(frame.physicalWidth * scale),
      Math.round(frame.physicalHeight * scale)
    );
  } finally {
    delete globalThis.captureFixture.scaleFactor;
  }
});

test('cancelled or cross-session-invalidated captures never republish input targets', async () => {
  for (const reason of ['cancelled', 'another-session']) {
    const f = fixture();
    globalThis.captureFixture.sources = async () => {
      if (reason === 'cancelled') {
        f.active.aborted = true;
        f.state.releaseSessionState('a', () => {});
      } else {
        f.execution.invalidateObservationsForWindows(['hwnd:0x1'], 'b');
      }
      return [{ id: 'window:1:0', thumbnail: image(800, 600) }];
    };
    await assert.rejects(
      f.run(() =>
        f.capture.captureComputer({
          action: 'capture',
          mode: 'vision',
          window_id: 'hwnd:0x1',
          session_id: 'a',
        })
      ),
      reason === 'cancelled' ? /computer_session_aborted/ : /stale_frame/
    );
    assert.equal(f.state.framesBySession.get('a')?.size || 0, 0);
    assert.equal(f.state.observedWindowBySession.has('a'), false);
  }
});

test('another session invalidates stored frames, refs and scopes only for its changed window', async () => {
  const f = fixture();
  for (const [sessionId, windowId] of [
    ['a', 'hwnd:0x1'],
    ['b', 'hwnd:0x1'],
    ['c', 'hwnd:0x2'],
  ]) {
    f.state.rememberFrame({
      id: 'frame',
      sessionId,
      windowId,
      relatedWindowIds: [windowId],
      capturedAt: performance.now(),
    });
    f.state.rememberObservedWindowScope({ session_id: sessionId }, windowId);
    f.state.elementTargetsBySession.set(sessionId, new Map([['ref', { windowId }]]));
  }
  f.state.invalidateWindowTargets(['HWND:0X1'], 'b');
  await assert.rejects(f.state.requireValidFrame({ frame_id: 'frame', session_id: 'a' }), /stale_frame/);
  assert.equal(f.state.elementTargetsBySession.has('a'), false);
  assert.equal(f.state.observedWindowBySession.has('a'), false);
  for (const unaffected of ['b', 'c']) {
    assert.equal(f.state.framesBySession.get(unaffected).has('frame'), true);
    assert.equal(f.state.observedWindowBySession.has(unaffected), true);
  }
});

test('stable captures carry the original watermark; input during a capture publishes it not foreground-ready', async () => {
  for (const changed of [false, true]) {
    let reads = 0;
    const f = fixture({
      native: (request) => {
        if (request.action !== 'input_idle_state') return undefined;
        const sequence = ++reads > 1 && changed ? 4 : 3;
        return { ok: true, result: { observer_ready: true, monitor: 'worker-a', sequence } };
      },
    });
    const command = { action: 'capture', mode: 'vision', window_id: 'hwnd:0x1', session_id: 'a' };
    const observation = await f.run(() => f.capture.captureComputer(command));
    assert.equal(observation.payload.foreground_input_ready, !changed);
    assert.equal(observation.payload.foreground_input_reason, changed ? 'user_input_during_capture' : undefined);
    assert.equal(f.state.observedWindowBySession.has('a'), true);
    const scope = f.state.freshObservedWindowScope(command);
    assert.equal(scope.inputObservation.ready, !changed);
    const sent = [];
    const dispatch = createInputDispatch(
      {
        ...f.host,
        isObserveOnly: () => false,
        readWindowIntegrity: async () => ({ known: true, higher: false }),
        callPowerShell: async (request) => {
          sent.push(request);
          return { ok: true };
        },
      },
      createComputerExecutionPolicy()
    );
    const target = { targetWindowId: 'hwnd:0x1', allowedWindowIds: ['hwnd:0x1'], observedScope: scope };
    const foreground = () =>
      dispatch({ action: 'key', keys: '{TAB}', delivery: 'foreground', session_id: 'a' }, 'key', target);
    if (changed) {
      await assert.rejects(foreground(), /foreground_input_not_ready/);
      assert.deepEqual(sent, [], 'foreground input is never sent on a not-ready observation');
      await dispatch({ action: 'key', keys: 'a', delivery: 'background', session_id: 'a' }, 'key', target);
      assert.equal(sent.length > 0, true, 'background input proceeds');
    } else {
      await foreground();
      assert.equal(sent[0].observed_input_monitor_id, 'worker-a');
      assert.equal(sent[0].observed_input_user_sequence, 3);
    }
  }
});
test('input into other processes during a capture keeps it foreground-ready; input into the target does not', async () => {
  for (const intoTarget of [false, true]) {
    let reads = 0;
    const f = fixture({
      native: (request) => {
        if (request.action !== 'input_idle_state') return undefined;
        const later = ++reads > 1;
        // The user typed elsewhere (sequence 4); only input into the target moves its own sequence.
        const result = { observer_ready: true, monitor: 'worker-a', sequence: later ? 4 : 3, target_sequence: 3 };
        if (later && intoTarget) result.target_sequence = 4;
        return { ok: true, result };
      },
    });
    const command = { action: 'capture', mode: 'vision', window_id: 'hwnd:0x1', session_id: 'a' };
    const observation = await f.run(() => f.capture.captureComputer(command));
    const idleReads = f.requests.filter((request) => request.action === 'input_idle_state');
    assert.equal(idleReads.length > 1, true);
    for (const request of idleReads) assert.equal(request.input_target_window_id, 'hwnd:0x1');
    assert.equal(observation.payload.foreground_input_ready, !intoTarget);
    assert.equal(observation.payload.foreground_input_reason, intoTarget ? 'user_input_during_capture' : undefined);
    const scope = f.state.freshObservedWindowScope(command);
    assert.deepEqual(
      scope.inputObservation,
      intoTarget
        ? { ready: false, monitor: 'worker-a', sequence: 3, reason: 'user_input_during_capture' }
        : { ready: true, monitor: 'worker-a', sequence: 3 },
      'the token stays the sequence before the capture'
    );
  }
});

test('unavailable input observers remain distinguishable from user intervention in usable captures', async () => {
  for (const failed of [false, true]) {
    const f = fixture({
      native: (request) => {
        if (request.action !== 'input_idle_state') return;
        if (failed) throw new Error('input observer probe failed');
        return { ok: true, result: { observer_ready: false, monitor: 'worker-a', sequence: 3 } };
      },
    });
    const result = await f.run(() =>
      f.capture.captureComputer({
        action: 'capture',
        mode: 'vision',
        window_id: 'hwnd:0x1',
        session_id: 'a',
      })
    );
    assert.equal(result.payload.ok, true);
    assert.equal(result.payload.foreground_input_ready, false);
    assert.equal(result.payload.foreground_input_reason, 'input_observer_unavailable');
  }
});

// The native observer counts a gap once when it opens, so the gap read already
// carries sequence 4; a clean recovery reports the same 4.
function gapFixture(gapReads, recoveredSequence = 4) {
  let reads = 0;
  const f = fixture({
    native: (request) => {
      if (request.action !== 'input_idle_state') return;
      const gap = ++reads <= gapReads;
      return {
        ok: true,
        result: gap
          ? { observer_ready: false, observer_reason: 'input_gap', monitor: 'worker-a', sequence: 4 }
          : { observer_ready: true, observer_reason: '', monitor: 'worker-a', sequence: recoveredSequence },
      };
    },
  });
  const command = { action: 'capture', mode: 'vision', window_id: 'hwnd:0x1', session_id: 'a' };
  const sent = [];
  const dispatch = createInputDispatch(
    {
      ...f.host,
      isObserveOnly: () => false,
      readWindowIntegrity: async () => ({ known: true, higher: false }),
      callPowerShell: async (request) => {
        sent.push(request);
        return { ok: true };
      },
    },
    createComputerExecutionPolicy()
  );
  const send = (delivery) => {
    const target = {
      targetWindowId: 'hwnd:0x1',
      allowedWindowIds: ['hwnd:0x1'],
      observedScope: f.state.freshObservedWindowScope(command),
    };
    return dispatch({ action: 'key', keys: '{TAB}', delivery, session_id: 'a' }, 'key', target);
  };
  return { f, command, sent, send, reads: () => reads };
}

test('a recovering input gap settles before the capture is published, so foreground input proceeds', async () => {
  const { f, command, sent, send } = gapFixture(1);
  const result = await f.run(() => f.capture.captureComputer(command));
  assert.equal(result.payload.foreground_input_ready, true);
  assert.equal(result.payload.foreground_input_reason, undefined);
  await send('foreground');
  assert.equal(sent.length, 1);
  assert.equal(sent[0].observed_input_monitor_id, 'worker-a');
  assert.equal(sent[0].observed_input_user_sequence, 4);
});

test('input counted while a gap recovers refuses foreground input instead of becoming the baseline', async () => {
  const { f, command, sent, send } = gapFixture(1, 5);
  const result = await f.run(() => f.capture.captureComputer(command));
  assert.equal(result.payload.foreground_input_ready, false);
  assert.equal(result.payload.foreground_input_reason, 'user_input_during_capture');
  assert.equal(f.state.freshObservedWindowScope(command).inputObservation.sequence, 4);
  await assert.rejects(send('foreground'), /foreground_input_not_ready.*user_input_during_capture/);
  assert.deepEqual(sent, [], 'foreground input is never sent on input that arrived during the wait');
});

test('a persisting input gap refuses foreground input as user input, not as a broken observer', async () => {
  const { f, command, sent, send, reads } = gapFixture(Number.POSITIVE_INFINITY);
  const result = await f.run(() => f.capture.captureComputer(command));
  assert.equal(reads() > 2, true, 'the gap was re-read before giving up');
  assert.equal(result.payload.foreground_input_ready, false);
  assert.equal(result.payload.foreground_input_reason, 'user_input_during_capture');
  await assert.rejects(send('foreground'), /foreground_input_not_ready.*user_input_during_capture/);
  assert.deepEqual(sent, [], 'foreground input is never sent while input keeps arriving');
  await send('background');
  assert.equal(sent.length > 0, true, 'background input proceeds');
});

test('failed accessibility workers permit fresh pixels and OCR without replaying the failed provider', async () => {
  let monitor = 'worker-a';
  const f = fixture({
    native: (request) => {
      if (request.action === 'input_idle_state')
        return {
          ok: true,
          result: { observer_ready: true, monitor, sequence: 0 },
        };
      if (request.action === 'snapshot') {
        monitor = 'worker-b';
        f.state.invalidateWorkerGeneration('a');
        throw new Error('computer_command_timeout: fixture provider stopped');
      }
    },
  });
  const result = await f.run(() =>
    f.capture.captureComputer({
      action: 'capture',
      mode: 'state',
      include_ocr: true,
      window_id: 'hwnd:0x1',
      session_id: 'a',
    })
  );
  assert.equal(result.payload.ok, true);
  assert.ok(result.image);
  assert.equal(result.payload.foreground_input_ready, true);
  assert.equal(f.requests.filter((request) => request.action === 'snapshot').length, 1);
  assert.equal(f.requests.filter((request) => request.action === 'ocr_image').length, 1);
  assert.equal(f.state.freshObservedWindowScope({ session_id: 'a' }).inputObservation.monitor, 'worker-b');
});

test('another session changing a resolved target during preparation still prevents dispatch', {
  skip: !['win32', 'darwin'].includes(process.platform) && 'Windows and macOS only',
}, async () => {
  const f = fixture();
  const command = { action: 'key', keys: '{TAB}', window_id: 'hwnd:0x1', session_id: 'a' };
  f.state.rememberObservedWindowScope(command, command.window_id);
  let dispatched = 0;
  const router = createCommandRouter({
    ...f.host,
    isObserveOnly: () => false,
    resolveInputTarget: async () => ({
      targetWindowId: command.window_id,
      allowedWindowIds: [command.window_id],
      observedScope: f.state.freshObservedWindowScope(command),
    }),
    claimComputerTargets: async () => {},
    readComputerWindows: async () => {
      f.state.invalidateWindowTargets([command.window_id], 'b');
      f.execution.invalidateObservationsForWindows([command.window_id], 'b');
      return [];
    },
    callPowerShell: async () => {
      dispatched++;
      return { ok: true };
    },
  });
  await assert.rejects(
    f.run(() => router.runCommand(command)),
    /stale_frame/
  );
  assert.equal(dispatched, 0);
});

test('bounded zoom derives authorization from its original frame, not an extra window selector', {
  skip: !['win32', 'darwin'].includes(process.platform) && 'Windows and macOS only',
}, async () => {
  const f = fixture();
  const shot = await f.run(() =>
    f.capture.captureScreenshot({
      action: 'screenshot',
      window_id: 'hwnd:0x1',
      session_id: 'a',
    })
  );
  let pid = 100;
  const router = createCommandRouter({
    ...f.host,
    ...f.capture,
    isObserveOnly: () => false,
    policy: createComputerExecutionPolicy({
      version: 1,
      actions: ['capture'],
      windows: [{ id: 'hwnd:0x1', pid: 100 }],
      expiresAt: new Date(Date.now() + 60_000).toISOString(),
    }),
    readComputerWindows: async () => [{ id: 'hwnd:0x1', pid }],
  });
  const command = { action: 'zoom', frame_id: shot.frameId, region: [0, 0, 100, 100], session_id: 'a' };
  pid = 999;
  await assert.rejects(
    f.run(() => router.runCommand(command)),
    /computer_policy_denied/
  );
  pid = 100;
  assert.ok((await f.run(() => router.runCommand(command))).image);
});

test('elevated semantic refs are refused before opening UAC', async () => {
  let launched = 0;
  const dispatch = createInputDispatch(
    {
      sessionIdFor: () => 'a',
      assertExecutionNotAborted() {},
      isObserveOnly: () => false,
      readWindowIntegrity: async () => ({ known: true, higher: true }),
      callPowerShellElevated: async () => {
        launched++;
        return { ok: true };
      },
    },
    createComputerExecutionPolicy()
  );
  await assert.rejects(
    dispatch({ action: 'click', ref: 'r', delivery: 'foreground' }, 'click', {
      targetWindowId: 'hwnd:0x1',
      allowedWindowIds: ['hwnd:0x1'],
      observedScope: { inputObservation: { ready: true, monitor: 'original', sequence: 0 } },
    }),
    /privileged_worker_ref_unsupported/
  );
  assert.equal(launched, 0);
});

test('element normalisation keeps the shortcut an app advertises for a control', () => {
  const { normalizeElementRecords } = createSessionState({ callPowerShell: async () => ({ ok: true }) });
  // The backend reads AcceleratorKey/AccessKey, but only fields named here survive
  // the host boundary: a missing name silently drops the evidence.
  const [element, plain] = normalizeElementRecords([
    { mark: 1, ref: 's1:e0', role: 'Edit', name: 'address bar', accelerator: 'Ctrl+L', access_key: 'Alt+d' },
    { mark: 2, ref: 's1:e1', role: 'Button', name: 'plain' },
  ]);
  assert.equal(element.accelerator, 'Ctrl+L');
  assert.equal(element.access_key, 'Alt+d');
  assert.equal(plain.accelerator, undefined);
  assert.equal(plain.access_key, undefined);
});

test('the compact element view keeps the shortcut it was given', async () => {
  const { frameElements } = await import('./analysis.ts');
  // Compact output names its fields explicitly, so an unnamed one disappears
  // even after the host has normalised it.
  const [withShortcut, without] = frameElements(
    [
      { mark: 1, ref: 's1:e0', role: 'Edit', name: 'address bar', accelerator: 'Ctrl+L', access_key: 'Alt+d' },
      { mark: 2, ref: 's1:e1', role: 'Button', name: 'plain' },
    ],
    undefined,
    true
  );
  assert.equal(withShortcut.accelerator, 'Ctrl+L');
  assert.equal(withShortcut.access_key, 'Alt+d');
  assert.equal(hasOwnProperty.call(without, 'accelerator'), false);
});

test('app listing returns process names from the full native window read', async () => {
  const reads = createWindowReads({
    sessionIdFor: () => 'a',
    callPowerShell: async (request) => ({
      ok: true,
      result: {
        windows: [
          {
            id: 'hwnd:0x1',
            title: 'fixture',
            pid: 100,
            app: request.action === 'list_windows' ? 'notepad' : '',
          },
        ],
      },
    }),
  });
  const targeting = createWindowTargeting(reads);
  const { apps } = JSON.parse((await targeting.listComputerApps({ action: 'list_apps' })).text);
  assert.deepEqual(
    apps.map((app) => [app.name, app.pid]),
    [['notepad', 100]]
  );
});

test('a chrome-only capture hands back the refs of the re-read that replaced the first ones', async () => {
  let generation = 0;
  const f = fixture({
    native: (request) => {
      if (request.action !== 'snapshot') return;
      generation++;
      return {
        ok: true,
        result: {
          window_id: 'hwnd:0x1',
          generation,
          total_elements: 1,
          elements: [
            { mark: 1, ref: `s${generation}:e0`, role: 'Button', name: 'Close', x: 770, y: 0, width: 30, height: 30 },
          ],
        },
      };
    },
  });
  const result = await f.run(() =>
    f.capture.captureComputer({ action: 'capture', window_id: 'hwnd:0x1', session_id: 'a', mode: 'state' })
  );
  assert.equal(generation, 2, 'the chrome-only answer is re-read once');
  assert.equal(result.payload.accessibility_status, 'chrome_only');
  assert.equal(result.payload.generation, 2);
  const refs = JSON.stringify(result.payload.elements);
  assert.match(refs, /s2:e0/);
  assert.doesNotMatch(refs, /s1:e0/, 'refs the native host already retired are never handed out');
});

test('a failed chrome-only re-read reports its error instead of the retired first refs', async () => {
  let generation = 0;
  const f = fixture({
    native: (request) => {
      if (request.action !== 'snapshot') return;
      generation++;
      if (generation > 1) return { ok: false, error: 'accessibility candidate limit exceeded' };
      return {
        ok: true,
        result: {
          window_id: 'hwnd:0x1',
          generation,
          total_elements: 1,
          elements: [{ mark: 1, ref: 's1:e0', role: 'Button', name: 'Close', x: 770, y: 0, width: 30, height: 30 }],
        },
      };
    },
  });
  const result = await f.run(() =>
    f.capture.captureComputer({ action: 'capture', window_id: 'hwnd:0x1', session_id: 'a', mode: 'state' })
  );
  assert.equal(result.payload.accessibility_status, 'error');
  assert.doesNotMatch(JSON.stringify(result.payload.elements), /s1:e0/);
});

test('releasing a session forgets its stalled accessibility provider', async () => {
  let snapshots = 0;
  const f = fixture({
    native: (request) => {
      if (request.action !== 'snapshot') return;
      snapshots++;
      throw new Error('computer_command_timeout: snapshot exceeded 2500ms');
    },
  });
  const command = { action: 'capture', window_id: 'hwnd:0x1', session_id: 'a', mode: 'state' };
  await f.run(() => f.capture.captureComputer(command));
  await f.run(() => f.capture.captureComputer(command));
  assert.equal(snapshots, 1, 'the stalled provider is cached for the session');
  f.capture.releaseCaptureSession('a');
  await f.run(() => f.capture.captureComputer(command));
  assert.equal(snapshots, 2, 'a released session asks the provider again');
});

test('capture authorization runs before any capture request, and a refusal leaves no observation', async () => {
  const authorized = [];
  const f = fixture({
    host: {
      authorizeCapture: async (command, windowId) => {
        authorized.push({ windowId, requests: f.requests.length });
        if (command.refuse) throw new Error('saved_login_pixel_guard: fixture refusal');
      },
    },
  });
  const command = { action: 'capture', window_id: 'hwnd:0x1', session_id: 'a', mode: 'state' };
  f.state.rememberFrame({
    id: 'frame',
    sessionId: 'a',
    windowId: 'hwnd:0x1',
    relatedWindowIds: ['hwnd:0x1'],
    capturedAt: performance.now(),
  });
  f.state.rememberObservedWindowScope(command, 'hwnd:0x1');
  await assert.rejects(
    f.run(() => f.capture.captureComputer({ ...command, refuse: true })),
    /saved_login_pixel_guard: fixture refusal/
  );
  assert.deepEqual(authorized, [{ windowId: 'hwnd:0x1', requests: 0 }]);
  assert.deepEqual(f.requests, [], 'a refused capture dispatches nothing');
  assert.equal(f.state.framesBySession.get('a')?.size || 0, 0);
  assert.equal(f.state.observedWindowBySession.has('a'), false);
  const result = await f.run(() => f.capture.captureComputer(command));
  assert.equal(result.payload.ok, true);
  assert.deepEqual(authorized[1], { windowId: 'hwnd:0x1', requests: 0 });
});

test('an observation worker replaced during a capture earns one fresh-pixel read, never for ax', async () => {
  for (const mode of ['state', 'ax']) {
    let reads = 0;
    const f = fixture({
      native: (request) => {
        if (request.action !== 'input_idle_state') return undefined;
        const monitor = ++reads > 1 ? 'worker-b' : 'worker-a';
        return { ok: true, result: { observer_ready: true, monitor, sequence: 3 } };
      },
    });
    const command = { action: 'capture', window_id: 'hwnd:0x1', session_id: 'a', mode };
    if (mode === 'ax') {
      await assert.rejects(
        f.run(() => f.capture.captureComputer(command)),
        /input_observation_unavailable: observation worker changed during capture/
      );
      continue;
    }
    const result = await f.run(() => f.capture.captureComputer({ ...command, include_ocr: true }));
    assert.equal(result.payload.ok, true);
    assert.ok(result.image);
    assert.equal(result.payload.foreground_input_ready, true);
    const changedAt = f.requests.filter((request) => request.action === 'input_idle_state')[1];
    const replacement = f.requests.slice(f.requests.indexOf(changedAt) + 1);
    assert.equal(
      replacement.some((request) => request.action === 'snapshot' || request.action === 'ocr_image'),
      false,
      'the replacement read takes fresh pixels only'
    );
    assert.equal(f.state.freshObservedWindowScope(command).inputObservation.monitor, 'worker-b');
  }
});
