import assert from 'node:assert/strict';
import { appendFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { app, BrowserWindow } from 'electron';
import { makeTempDirSync, removeTempDir } from '../../../../../scripts/lib/scoped-temp.mjs';
import { createBrowserGuestCdp } from './cdp';
import { createBrowserDisplayCapture } from './display-capture';
import { guardPageTeardown, guestTearingDown } from './guest-teardown';
import { BrowserGuestStateStore } from './host-state';
import { createBrowserNativeViews } from './native-view';
import { captureBrowserPageThumbnail } from './page-identity-capture';
import { createBrowserPagePower } from './page-power';
import { createBrowserScreenshotService } from './screenshot';
import { captureViewportImage } from './screenshot-engines';

// This process owns only disposable windows/profile; never attach to the live app.
const profile = makeTempDirSync('cdp-lifecycle');
app.setPath('userData', profile);
app.commandLine.appendSwitch('site-per-process');
const notes = new Map<string, string>();
guardPageTeardown(app, (key, value) => notes.set(key, value));
const server = createServer((req, res) => {
  if (req.url === '/slow') {
    const timer = setTimeout(() => res.end('<p>slow frame</p>'), 250);
    res.once('close', () => clearTimeout(timer));
    return;
  }
  res.setHeader('Content-Type', 'text/html');
  const port = (server.address() as { port: number }).port;
  if (req.url === '/webauthn-frame') {
    res.end(`<script>window.parent.postMessage({ type: 'ready' }, '*');</script>`);
    return;
  }
  if (req.url === '/webauthn-popup-first-doc') {
    res.end(`<!doctype html><h1>first-doc</h1><script>
      window.__firstDocOutcome = (async () => {
        const started = performance.now();
        try {
          await navigator.credentials.get({
            publicKey: {
              challenge: new Uint8Array(32),
              rpId: location.hostname,
              userVerification: 'discouraged',
              timeout: 15000,
            },
          });
          return { ok: true, elapsedMs: performance.now() - started };
        } catch (e) {
          return { ok: false, name: e.name, elapsedMs: performance.now() - started };
        }
      })();
    </script>`);
    return;
  }
  if (req.url === '/webauthn-takeover') {
    res.end(`<!doctype html><body style="margin:0"><button id="btn" style="width:200px;height:200px">Go</button><script>
      window.__clicks = 0;
      document.getElementById('btn').addEventListener('click', () => {
        window.__clicks += 1;
        console.log('TAKEOVER_CLICKED');
      });
    </script></body>`);
    return;
  }
  if (
    req.url === '/webauthn' ||
    req.url === '/webauthn-outer' ||
    req.url === '/webauthn-nav' ||
    req.url === '/webauthn-popup'
  ) {
    res.end(`<h1>${req.url}</h1>`);
    return;
  }
  res.end(
    req.url === '/frame'
      ? `<iframe src="http://127.0.0.1:${port}/slow"></iframe>`
      : `<h1>navigation</h1><iframe src="http://localhost:${port}/frame"></iframe>`
  );
});
async function run() {
  await app.whenReady();
  await new Promise<void>((resolve) => server.listen(0, resolve));
  const port = (server.address() as { port: number }).port;
  const state = new BrowserGuestStateStore();
  const cdp = createBrowserGuestCdp({
    state,
    interceptFetchPatterns: () => [],
    matchInterceptRule: () => undefined,
  });
  let observedFrame = false;
  for (let iteration = 0; iteration < 12; iteration++) {
    const window = new BrowserWindow({ show: false, webPreferences: { sandbox: true } });
    const guest = window.webContents;
    await cdp.guestDebugger(guest);
    await guest.loadURL(`http://127.0.0.1:${port}/?iteration=${iteration}`);
    for (let tries = 0; tries < 40 && state.for(guest).cdpSessions.size === 0; tries++) {
      await new Promise((resolve) => setTimeout(resolve, 25));
    }
    observedFrame ||= state.for(guest).cdpSessions.size > 0;
    assert.equal(await cdp.evaluate(guest, 'document.querySelector("h1").textContent'), 'navigation');
    // Start frame navigation, then immediately detach or close the owning tab.
    await cdp.evaluate(guest, `document.querySelector('iframe').src = 'http://localhost:${port}/slow'`);
    const navigation = guest.loadURL(`http://127.0.0.1:${port}/?next=${iteration}`).catch(() => undefined);
    if (iteration % 2 === 0) {
      await cdp.detach(guest);
      await navigation;
      await cdp.guestDebugger(guest);
      assert.equal(await cdp.evaluate(guest, 'document.querySelector("h1").textContent'), 'navigation');
      await cdp.detach(guest);
      assert.equal(state.for(guest).cdpSessions.size, 0);
    }
    window.destroy();
    await navigation;
  }
  assert.ok(observedFrame, 'exercise a real out-of-process iframe');

  // Driven pages suppress OS WebAuthn UI across navigations, cross-origin frames and opened popups.
  // Each probe uses a 15 s WebAuthn timeout and asserts immediate (< 1.5 s) NotAllowedError so
  // unsuppressed requests (which wait for the OS prompt or time out at 15 s) and accidental
  // virtual-credential creation on uv=discouraged both fail this check.
  {
    const window = new BrowserWindow({ show: false, focusable: false, webPreferences: { sandbox: true } });
    const guest = window.webContents;
    let resolvePopup!: (child: BrowserWindow) => void;
    const popupReady = new Promise<BrowserWindow>((resolve) => {
      resolvePopup = resolve;
    });
    guest.setWindowOpenHandler(() => ({
      action: 'allow',
      overrideBrowserWindowOptions: { show: false, focusable: false, webPreferences: { sandbox: true } },
    }));
    guest.on('did-create-window', (child) => {
      cdp.inheritDrive(guest, child.webContents);
      void cdp.attachOpenedPage(child.webContents);
      resolvePopup(child);
    });
    const release = cdp.drive(guest);
    await cdp.guestDebugger(guest);
    await guest.loadURL(`http://localhost:${port}/webauthn`);

    type ProbeOutcome = { ok: boolean; name?: string; elapsedMs: number };
    const evalWithGesture = async <T>(
      target: Electron.WebContents,
      expression: string,
      sessionId?: string
    ): Promise<T> => {
      const response = await cdp.call<{ result?: { value?: T }; exceptionDetails?: { text?: string } }>(
        target,
        'Runtime.evaluate',
        { expression, returnByValue: true, awaitPromise: true, userGesture: true },
        undefined,
        sessionId ? { sessionId } : {}
      );
      if (response.exceptionDetails) throw new Error(response.exceptionDetails.text || 'evaluate failed');
      return response.result?.value as T;
    };
    const assertImmediateNotAllowed = (outcome: ProbeOutcome, label: string): void => {
      assert.equal(outcome.ok, false, `${label}: WebAuthn call must never succeed`);
      assert.equal(outcome.name, 'NotAllowedError', `${label}: expected NotAllowedError`);
      assert.ok(
        outcome.elapsedMs < 1500,
        `${label}: expected immediate rejection (< 1500ms, got ${Math.round(outcome.elapsedMs)}ms)`
      );
    };
    const measureExpr = (callExpr: string) => `(async () => {
      const started = performance.now();
      try {
        await ${callExpr};
        return { ok: true, elapsedMs: performance.now() - started };
      } catch (e) {
        return { ok: false, name: e.name, elapsedMs: performance.now() - started };
      }
    })()`;
    const getDiscoverableExpr = measureExpr(
      `navigator.credentials.get({ publicKey: { challenge: new Uint8Array(32), rpId: location.hostname, userVerification: 'discouraged', timeout: 15000 } })`
    );
    const getHybridAllowExpr = measureExpr(
      `navigator.credentials.get({ publicKey: { challenge: new Uint8Array(32), rpId: location.hostname, userVerification: 'discouraged', allowCredentials: [{ type: 'public-key', id: new Uint8Array(16), transports: ['hybrid'] }], timeout: 15000 } })`
    );
    const createDiscouragedExpr = measureExpr(
      `navigator.credentials.create({ publicKey: { rp: { id: location.hostname, name: 'Test' }, user: { id: new Uint8Array(8), name: 'u', displayName: 'U' }, challenge: new Uint8Array(32), pubKeyCredParams: [{ type: 'public-key', alg: -7 }], authenticatorSelection: { userVerification: 'discouraged', residentKey: 'discouraged' }, timeout: 15000 } })`
    );
    const createCrossPlatformDiscouragedExpr = measureExpr(
      `navigator.credentials.create({ publicKey: { rp: { id: location.hostname, name: 'Test' }, user: { id: new Uint8Array(8), name: 'u', displayName: 'U' }, challenge: new Uint8Array(32), pubKeyCredParams: [{ type: 'public-key', alg: -7 }], authenticatorSelection: { authenticatorAttachment: 'cross-platform', userVerification: 'discouraged' }, timeout: 15000 } })`
    );
    const getConditionalExpr = measureExpr(
      `navigator.credentials.get({ mediation: 'conditional', publicKey: { challenge: new Uint8Array(32), rpId: location.hostname, userVerification: 'discouraged', timeout: 15000 } })`
    );

    assertImmediateNotAllowed(await evalWithGesture<ProbeOutcome>(guest, getDiscoverableExpr), 'root get');
    assertImmediateNotAllowed(await evalWithGesture<ProbeOutcome>(guest, getHybridAllowExpr), 'root hybrid get');
    assertImmediateNotAllowed(await evalWithGesture<ProbeOutcome>(guest, getConditionalExpr), 'root conditional get');
    assertImmediateNotAllowed(await evalWithGesture<ProbeOutcome>(guest, createDiscouragedExpr), 'root create uv=disc');
    assertImmediateNotAllowed(
      await evalWithGesture<ProbeOutcome>(guest, createCrossPlatformDiscouragedExpr),
      'root create xplat uv=disc'
    );

    // Cross-site OOPIF: 127.0.0.1 embeds localhost so --site-per-process isolates the iframe in its own
    // process while localhost remains a valid WebAuthn rpId.
    await guest.loadURL(`http://127.0.0.1:${port}/webauthn-outer`);
    let resolveFrameSession!: (sessionId: string) => void;
    const frameSessionReady = new Promise<string>((resolve) => {
      resolveFrameSession = resolve;
    });
    const onDebuggerMessage = (
      _event: Electron.Event,
      method: string,
      params: { sessionId?: string; targetInfo?: { type?: string } }
    ) => {
      if (method === 'Target.attachedToTarget' && params.targetInfo?.type === 'iframe' && params.sessionId) {
        guest.debugger.removeListener('message', onDebuggerMessage);
        resolveFrameSession(params.sessionId);
      }
    };
    guest.debugger.on('message', onDebuggerMessage);
    await evalWithGesture<void>(
      guest,
      `new Promise((resolve) => {
        const frame = document.createElement('iframe');
        frame.allow = 'publickey-credentials-get *; publickey-credentials-create *';
        const onMessage = (e) => {
          if (e.source !== frame.contentWindow || e.data?.type !== 'ready') return;
          window.removeEventListener('message', onMessage);
          resolve();
        };
        window.addEventListener('message', onMessage);
        frame.src = 'http://localhost:${port}/webauthn-frame';
        document.body.appendChild(frame);
      })`
    );
    const frameSessionId = await frameSessionReady;
    const frameChild = state.for(guest).cdpSessions.get(frameSessionId);
    assert.ok(frameChild, 'cross-site iframe must attach as its own OOPIF session');
    await frameChild.ready;
    assertImmediateNotAllowed(
      await evalWithGesture<ProbeOutcome>(guest, getDiscoverableExpr, frameSessionId),
      'cross-site OOPIF iframe get'
    );
    assertImmediateNotAllowed(
      await evalWithGesture<ProbeOutcome>(guest, createDiscouragedExpr, frameSessionId),
      'cross-site OOPIF iframe create uv=disc'
    );

    await evalWithGesture<void>(guest, `void window.open('http://localhost:${port}/webauthn-popup-first-doc')`);
    const popup = await popupReady;
    await cdp.attachOpenedPage(popup.webContents);
    if (popup.webContents.isLoading()) {
      await new Promise<void>((resolve) => popup.webContents.once('did-finish-load', () => resolve()));
    }
    const firstDocOutcome = await evalWithGesture<ProbeOutcome>(popup.webContents, `window.__firstDocOutcome`);
    assertImmediateNotAllowed(firstDocOutcome, 'popup first-document get');
    assertImmediateNotAllowed(await evalWithGesture<ProbeOutcome>(popup.webContents, getDiscoverableExpr), 'popup get');
    assertImmediateNotAllowed(
      await evalWithGesture<ProbeOutcome>(popup.webContents, createDiscouragedExpr),
      'popup create uv=disc'
    );
    await cdp.detach(popup.webContents);
    popup.destroy();

    await guest.loadURL(`http://sub.localhost:${port}/webauthn-nav`);
    assertImmediateNotAllowed(await evalWithGesture<ProbeOutcome>(guest, getDiscoverableExpr), 'post-nav get');
    assertImmediateNotAllowed(
      await evalWithGesture<ProbeOutcome>(guest, createDiscouragedExpr),
      'post-nav create uv=disc'
    );

    release();
    await cdp.detach(guest);
    window.destroy();

    // Idle agent tab after diagnostic-domain linger expires must still suppress WebAuthn (no timer removal).
    {
      const idleWindow = new BrowserWindow({ show: false, focusable: false, webPreferences: { sandbox: true } });
      const idleGuest = idleWindow.webContents;
      const idleState = new BrowserGuestStateStore();
      const idleCdp = createBrowserGuestCdp({
        state: idleState,
        interceptFetchPatterns: () => [],
        matchInterceptRule: () => undefined,
        lingerMs: 50,
      });
      const origSend = idleGuest.debugger.sendCommand.bind(idleGuest.debugger);
      let resolveRuntimeDisabled!: () => void;
      const runtimeDisabled = new Promise<void>((resolve) => {
        resolveRuntimeDisabled = resolve;
      });
      idleGuest.debugger.sendCommand = ((method: string, params?: Record<string, unknown>, sessionId?: string) => {
        if (method === 'Runtime.disable') resolveRuntimeDisabled();
        return origSend(method, params, sessionId);
      }) as typeof idleGuest.debugger.sendCommand;
      const idleRelease = idleCdp.drive(idleGuest);
      await idleCdp.guestDebugger(idleGuest);
      await idleGuest.loadURL(`http://localhost:${port}/webauthn`);
      idleRelease();
      await runtimeDisabled;
      assert.equal(idleCdp.isWebAuthnSuppressed(idleGuest), true, 'suppression must survive diagnostic-domain linger');
      const idleGet = await idleCdp.call<{ result?: { value?: ProbeOutcome } }>(idleGuest, 'Runtime.evaluate', {
        expression: getDiscoverableExpr,
        returnByValue: true,
        awaitPromise: true,
        userGesture: true,
      });
      assertImmediateNotAllowed(idleGet.result?.value as ProbeOutcome, 'idle post-linger get');
      const idleCreate = await idleCdp.call<{ result?: { value?: ProbeOutcome } }>(idleGuest, 'Runtime.evaluate', {
        expression: createDiscouragedExpr,
        returnByValue: true,
        awaitPromise: true,
        userGesture: true,
      });
      assertImmediateNotAllowed(idleCreate.result?.value as ProbeOutcome, 'idle post-linger create uv=disc');
      await idleCdp.detach(idleGuest);
      idleWindow.destroy();
    }

    // Live Electron native-view takeover while agent drive hold is still live:
    // the click reaches the page as Chromium delivered it, once, and suppression is removed.
    {
      const shellWindow = new BrowserWindow({ show: false, focusable: false, webPreferences: { sandbox: true } });
      const pageWindow = new BrowserWindow({ show: false, focusable: false, webPreferences: { sandbox: true } });
      const takeoverGuest = pageWindow.webContents;
      let resolveClicked!: () => void;
      const pageClicked = new Promise<void>((resolve) => {
        resolveClicked = resolve;
      });
      takeoverGuest.on('console-message', (details) => {
        if (details.message === 'TAKEOVER_CLICKED') resolveClicked();
      });
      let resolveRemoved!: () => void;
      let rejectRemoved!: (error: unknown) => void;
      const removed = new Promise<void>((resolve, reject) => {
        resolveRemoved = resolve;
        rejectRemoved = reject;
      });
      const nativeViews = createBrowserNativeViews({
        shell: shellWindow,
        currentGuest: () => takeoverGuest,
        humanInput: (g) => cdp.stopDriving(g).then(resolveRemoved, rejectRemoved),
      });
      nativeViews.watch(takeoverGuest);
      const heldRelease = cdp.drive(takeoverGuest);
      await cdp.guestDebugger(takeoverGuest);
      await takeoverGuest.loadURL(`http://localhost:${port}/webauthn-takeover`);
      assert.equal(cdp.isWebAuthnSuppressed(takeoverGuest), true);
      // Chromium drops input to a page that has not put up its first frame; a person cannot press what is not there yet.
      await takeoverGuest.executeJavaScript('new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)))');
      // Do NOT call heldRelease(): takeover must succeed with the drive hold still live.
      takeoverGuest.sendInputEvent({ type: 'mouseDown', x: 50, y: 50, button: 'left', clickCount: 1 });
      takeoverGuest.sendInputEvent({ type: 'mouseUp', x: 50, y: 50, button: 'left', clickCount: 1 });
      await Promise.all([pageClicked, removed]);
      assert.equal(await takeoverGuest.executeJavaScript('window.__clicks'), 1, 'the click must reach the page once');
      assert.equal(cdp.isWebAuthnSuppressed(takeoverGuest), false, 'suppression must be removed after takeover');
      heldRelease();
      await cdp.detach(takeoverGuest);
      pageWindow.destroy();
      shellWindow.destroy();
    }
  }

  // A native popup (offscreen:false) torn down while CDP is attached: the
  // debugger's detach and the commands it rejects settle before isDestroyed()
  // turns true, and a native call there used to crash the main process.
  {
    const opener = new BrowserWindow({
      show: false,
      focusable: false,
      webPreferences: { sandbox: true, offscreen: true },
    });
    let resolvePopup!: (child: BrowserWindow) => void;
    opener.webContents.setWindowOpenHandler(() => ({
      action: 'allow',
      overrideBrowserWindowOptions: {
        show: false,
        focusable: false,
        webPreferences: { sandbox: true, offscreen: false },
      },
    }));
    opener.webContents.on('did-create-window', (child) => {
      void cdp.attachOpenedPage(child.webContents).catch(() => undefined);
      resolvePopup(child);
    });
    await opener.webContents.loadURL(`http://127.0.0.1:${port}/webauthn`);
    const openPopup = async (): Promise<BrowserWindow> => {
      const ready = new Promise<BrowserWindow>((resolve) => {
        resolvePopup = resolve;
      });
      await opener.webContents.executeJavaScript(`void window.open('http://127.0.0.1:${port}/webauthn-popup')`, true);
      const popup = await ready;
      if (popup.webContents.isLoading()) {
        await new Promise<void>((resolve) => popup.webContents.once('did-finish-load', () => resolve()));
      }
      assert.equal(popup.webContents.isOffscreen(), false, 'the popup must use a native view');
      await cdp.guestDebugger(popup.webContents);
      return popup;
    };
    // The outcome is taken as the call starts, so a refusal is never unhandled.
    const settle = (call: () => unknown): Promise<PromiseSettledResult<unknown>> => {
      let started: Promise<unknown>;
      try {
        started = Promise.resolve(call());
      } catch (error) {
        started = Promise.reject(error);
      }
      return started.then(
        (value) => ({ status: 'fulfilled' as const, value }),
        (reason) => ({ status: 'rejected' as const, reason })
      );
    };
    const hangingCommand = (guest: Electron.WebContents) =>
      guest.debugger.sendCommand('Runtime.evaluate', { expression: 'new Promise(() => {})', awaitPromise: true });
    const screenshots = createBrowserScreenshotService(cdp, 10_000, 10_000);

    for (const teardown of ['close', 'destroy'] as const) {
      const popup = await openPopup();
      const guest = popup.webContents;
      const display = createBrowserDisplayCapture();
      let shown = false;
      const power = createBrowserPagePower({ isDisplayed: () => shown });
      power.track(guest);
      let throttlingCalls = 0;
      const setBackgroundThrottling = guest.setBackgroundThrottling.bind(guest);
      guest.setBackgroundThrottling = (allowed: boolean) => {
        throttlingCalls++;
        setBackgroundThrottling(allowed);
      };
      const captures: Promise<PromiseSettledResult<unknown>>[] = [];
      const thumbnails: Promise<PromiseSettledResult<unknown>>[] = [];
      const raceNativeCalls = (): void => {
        captures.push(
          settle(() => captureViewportImage(guest, 10_000)),
          settle(() => display(guest))
        );
        thumbnails.push(settle(() => captureBrowserPageThumbnail(guest)));
        shown = !shown;
        power.refresh(guest);
      };
      const screenshot = screenshots.capture(guest, false).catch((error) => error);
      const pending = hangingCommand(guest).then(
        () => assert.fail('the hanging command must not resolve'),
        raceNativeCalls
      );
      guest.debugger.once('detach', raceNativeCalls);
      const destroyed = new Promise<void>((resolve) => guest.once('destroyed', () => resolve()));
      if (teardown === 'close') void guest.executeJavaScript('window.close()').catch(() => undefined);
      else popup.destroy();
      await Promise.all([destroyed, pending, screenshot]);
      assert.equal(captures.length, 4, `${teardown}: both race paths ran`);
      for (const outcome of await Promise.all(captures)) {
        assert.equal(outcome.status, 'rejected', `${teardown}: native capture must be refused`);
      }
      for (const outcome of await Promise.all(thumbnails)) {
        assert.deepEqual(outcome, { status: 'fulfilled', value: null }, `${teardown}: thumbnail must be refused`);
      }
      assert.equal(throttlingCalls, 0, `${teardown}: throttling must not change during teardown`);
    }

    // A command fails as its page goes: its own cleanup (snapshot-ref-calls) attaches no debugger again, and what else
    // asks for one while the page is still going is refused.
    for (const teardown of ['close', 'destroy'] as const) {
      const popup = await openPopup();
      const guest = popup.webContents;
      const { result } = await cdp.call<{ result: { objectId: string } }>(guest, 'Runtime.evaluate', {
        expression: 'document.body',
      });
      let attached = 0;
      const attach = guest.debugger.attach.bind(guest.debugger);
      guest.debugger.attach = (...args) => {
        attached++;
        attach(...args);
      };
      let again: Promise<PromiseSettledResult<unknown>> | undefined;
      const command = cdp
        .call(guest, 'Runtime.callFunctionOn', {
          objectId: result.objectId,
          functionDeclaration: '() => new Promise(() => {})',
          awaitPromise: true,
        })
        .finally(() => {
          assert.equal(guest.isDestroyed(), false, `${teardown}: the page is still going`);
          cdp.releaseObject(guest, result.objectId);
          assert.equal(attached, 0, `${teardown}: a release attaches nothing`);
          again = settle(() => cdp.guestDebugger(guest));
        });
      const ended = settle(() => command);
      await cdp.evaluate(guest, '1');
      const destroyed = new Promise<void>((resolve) => guest.once('destroyed', () => resolve()));
      if (teardown === 'close') void guest.executeJavaScript('window.close()').catch(() => undefined);
      else popup.destroy();
      await destroyed;
      assert.equal((await ended).status, 'rejected', `${teardown}: the command ends with its page`);
      assert.equal((await again)?.status, 'rejected', `${teardown}: no debugger for a page that goes`);
    }

    // Chromium reports the frames of a page that goes before it detaches its debugger.
    {
      const popup = await openPopup();
      const guest = popup.webContents;
      const page = guest.debugger;
      await guest.loadURL(`http://127.0.0.1:${port}/`);
      assert.ok(state.for(guest).cdpSessions.size > 0, 'the page has a frame of another site');
      const outcomes: Promise<PromiseSettledResult<unknown>>[] = [];
      await cdp.evaluate(guest, '1');
      assert.equal(notes.get('page-call'), `${guest.id} Runtime.evaluate returned`);
      assert.equal(notes.get('page-life'), `${guest.id} did-navigate`);
      guest.once('render-view-deleted' as 'destroyed', () => {
        assert.equal(guest.isDestroyed(), false);
        assert.equal(page.isAttached(), true);
        guest.setBackgroundThrottling(false);
        guest.backgroundThrottling = false;
        outcomes.push(
          settle(() => guest.capturePage()),
          settle(() => page.sendCommand('Page.captureScreenshot')),
          settle(() => page.sendCommand('Emulation.setFocusEmulationEnabled', { enabled: true }))
        );
      });
      const destroyed = new Promise<void>((resolve) => guest.once('destroyed', () => resolve()));
      popup.destroy();
      await destroyed;
      assert.equal(outcomes.length, 3, 'the page was still attached as it went');
      for (const outcome of await Promise.all(outcomes)) assert.equal(outcome.status, 'rejected');
    }

    // A page that survives a detach is usable again on the next turn, and a
    // drive released in the detach turn still restores throttling.
    {
      const popup = await openPopup();
      const guest = popup.webContents;
      const display = createBrowserDisplayCapture();
      const power = createBrowserPagePower({ isDisplayed: () => false });
      power.track(guest);
      const releasePower = power.drive(guest);
      const throttlingCalls: boolean[] = [];
      let resolveThrottled!: () => void;
      const throttled = new Promise<void>((resolve) => {
        resolveThrottled = resolve;
      });
      const setBackgroundThrottling = guest.setBackgroundThrottling.bind(guest);
      guest.setBackgroundThrottling = (allowed: boolean) => {
        throttlingCalls.push(allowed);
        setBackgroundThrottling(allowed);
        if (allowed) resolveThrottled();
      };
      // As a command's own finally releases its drive (command-runner).
      const command = hangingCommand(guest).finally(releasePower);
      const refused = command.then(
        () => 'resolved',
        () =>
          captureViewportImage(guest, 10_000).then(
            () => 'captured',
            (error: Error) => error.message
          )
      );
      void cdp.detach(guest);
      assert.equal(guestTearingDown(guest), true, 'a detach marks the page for this turn');
      const displayRefused = display(guest).then(
        () => 'captured',
        (error: Error) => error.message
      );
      assert.equal(await refused, 'browser page is unavailable');
      assert.equal(await displayRefused, 'browser page is unavailable');
      assert.deepEqual(throttlingCalls, [], 'throttling waits out the detach turn');
      await throttled;
      assert.deepEqual(throttlingCalls, [true], 'the released drive throttles the page once the detach turn ends');
      assert.equal(guestTearingDown(guest), false, 'a surviving page is not blacklisted');
      assert.equal(guest.isDestroyed(), false);
      await captureViewportImage(guest, 10_000);
      popup.destroy();
    }
    opener.destroy();
  }

  const message =
    'CDP lifecycle integration passed (12 navigation/detach/tab-close cycles + WebAuthn suppression + popup teardown race)\n';
  if (process.env.MIXDOG_BROWSER_INTEGRATION_LOG) appendFileSync(process.env.MIXDOG_BROWSER_INTEGRATION_LOG, message);
  console.log(message);
}
app.on('window-all-closed', () => {
  /* Keep the isolated test process alive between cycles. */
});
run().then(
  async () => {
    server.close();
    await removeTempDir(profile);
    app.exit(0);
  },
  async (error) => {
    console.error(error);
    server.close();
    await removeTempDir(profile);
    app.exit(1);
  }
);
