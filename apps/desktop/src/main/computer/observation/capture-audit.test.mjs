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
