import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { waitFor } from './test-support/wait-for.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement', 'KeyboardEvent', 'CustomEvent', 'Event', 'navigator', 'location', 'localStorage'],
});
window.requestAnimationFrame = (callback) => window.setTimeout(callback, 0);
window.cancelAnimationFrame = (handle) => window.clearTimeout(handle);

const { parseRemoteWebrtcDesktopSignal, REMOTE_WEBRTC_VERSION } = await import('../shared/remote-webrtc.ts');
const { REMOTE_CONNECTION_READY_EVENT, setRemoteConnectionState } = await import('./remote-connection-state.ts');
const { DesktopErrorBoundary } = await import('./RendererRecovery.tsx');
const { default: RemoteScreenPane } = await import('./RemoteScreenPane.tsx');

const hex = (byte) => Array.from({ length: 32 }, () => byte).join(':');
const DESKTOP_FP = { algorithm: 'sha-256', value: hex('AB') };
const PHONE_FP = { algorithm: 'sha-256', value: hex('CD') };
const sdp = (fp) => `v=0\r\no=- 1 2 IN IP4 127.0.0.1\r\ns=-\r\na=fingerprint:${fp.algorithm} ${fp.value}\r\n`;
const source = { kind: 'screen', screenId: '7' };
const display = { screenId: '7', label: 'Primary', primary: true, pixelWidth: 1280, pixelHeight: 720, scaleFactor: 1 };
const geometry = {
  generation: 1,
  cssWidth: 1280,
  cssHeight: 720,
  deviceScaleFactor: 1,
  pixelWidth: 1280,
  pixelHeight: 720,
};
/** Before a "nothing happened" check: the pane has no timer on these paths, what it would send goes out in promise
 *  continuations and frames (here a 0 ms timeout), so a short turn of the loop proves the absence. */
const flush = () => act(async () => new Promise((resolve) => setTimeout(resolve, 10)));

const peers = [];
class FakeChannel {
  constructor() {
    this.label = 'mixdog-input';
    this.readyState = 'open';
  }
  send() {}
  close() {
    this.readyState = 'closed';
  }
}
/** The page's RTCPeerConnection: DTLS comes up with the desktop's certificate on `connect`. */
class FakePeer {
  constructor() {
    this.connectionState = 'new';
    this.iceConnectionState = 'new';
    this.report = new Map();
    peers.push(this);
  }
  async setRemoteDescription() {}
  async createAnswer() {
    return { type: 'answer', sdp: sdp(PHONE_FP) };
  }
  async setLocalDescription(description) {
    this.localDescription = description;
  }
  async addIceCandidate() {}
  getStats() {
    this.statsRead = Promise.resolve(this.report);
    return this.statsRead;
  }
  close() {
    this.closed = true;
  }
  connect() {
    this.report.set('t', { id: 't', type: 'transport', dtlsState: 'connected', remoteCertificateId: 'rc' });
    this.report.set('rc', {
      id: 'rc',
      type: 'certificate',
      fingerprint: DESKTOP_FP.value,
      fingerprintAlgorithm: DESKTOP_FP.algorithm,
    });
    this.channel = new FakeChannel();
    this.ondatachannel({ channel: this.channel });
    this.ontrack({ receiver: {}, streams: ['stream'], track: {} });
    this.connectionState = 'connected';
    this.iceConnectionState = 'connected';
    this.onconnectionstatechange();
  }
}
globalThis.RTCPeerConnection = FakePeer;
window.RTCPeerConnection = FakePeer;
globalThis.RTCRtpReceiver = { getCapabilities: () => ({ codecs: [{ mimeType: 'video/VP8' }] }) };

/** The relay shim's api: its live-view members exist only while a host is connected. */
function shimApi() {
  const host = { up: true, signals: [], listener: null };
  const members = {
    remoteBrowserWebrtcSignal: async (signal) => {
      host.signals.push(signal);
    },
    onRemoteBrowserWebrtc: (listener) => {
      host.listener = listener;
      return () => {
        if (host.listener === listener) host.listener = null;
      };
    },
    remoteBrowserControlOrdered: async () => {},
    remoteScreenDisplays: async () => [display],
  };
  const api = {};
  Object.defineProperty(api, 'remoteBrowserWebrtc', { get: () => (host.up ? REMOTE_WEBRTC_VERSION : 0) });
  for (const [key, value] of Object.entries(members)) {
    Object.defineProperty(api, key, { get: () => (host.up ? value : undefined) });
  }
  window.mixdogDesktop = api;
  return host;
}

const desktop = (body) => parseRemoteWebrtcDesktopSignal({ v: REMOTE_WEBRTC_VERSION, source, ...body });

/** The PC offers connection `n`, DTLS comes up, and it promotes: the picture is live. */
async function goLive(host, n) {
  const connectionId = `conn${String(n).padStart(16, '0')}`;
  await act(async () =>
    host.listener(
      desktop({
        type: 'offer',
        connectionId,
        generation: 1,
        sdp: sdp(DESKTOP_FP),
        fingerprints: [DESKTOP_FP],
        iceServers: [],
        iceTransportPolicy: 'all',
        geometry,
        inputEpoch: 1,
      })
    )
  );
  await waitFor(() => host.signals.some((signal) => signal.type === 'answer' && signal.connectionId === connectionId));
  // The viewer checks the certificate in the stats it reads on the connected state, then takes the promote.
  await act(async () => {
    peers.at(-1).connect();
    await peers.at(-1).statsRead;
  });
  await act(async () =>
    host.listener(desktop({ type: 'promote', connectionId, generation: 1, inputEpoch: 2, geometryGeneration: 1 }))
  );
  await waitFor(() => document.querySelector('.remote-screen-picture')?.style.opacity === '1');
}

const readies = (host) => host.signals.filter((signal) => signal.type === 'ready').length;
const departures = (host) =>
  host.signals.filter((signal) => signal.type === 'close' && signal.reason === 'viewer-left');

/** A lost connection is retried silently (as RemoteConnectionBanner does):
 *  no state card, no text; the picture's place stays shown. */
function assertSilent(element, when) {
  assert.equal(element.querySelector('.remote-screen-stage .browser-remote-empty'), null, `no state card ${when}`);
  assert.doesNotMatch(element.textContent, /connect|Could not/i, `no connection text ${when}`);
  assert.equal(element.querySelector('.remote-screen-picture')?.style.opacity, '1', `the picture stays ${when}`);
}

test('regression: the screen pane survives the phone losing its connection and comes back silently by itself', async () => {
  setRemoteConnectionState('connected');
  const host = shimApi();
  const element = document.createElement('main');
  document.body.append(element);
  const root = createRoot(element);
  const tree = React.createElement(
    DesktopErrorBoundary,
    null,
    React.createElement(RemoteScreenPane, { display, onClose() {}, onPickAgain() {} })
  );
  try {
    await act(async () => root.render(tree));
    await waitFor(() => readies(host) === 1);
    assert.equal(readies(host), 1, 'the view asks for the screen');
    await goLive(host, 1);
    assert.equal(document.querySelector('.remote-screen-picture').style.opacity, '1', 'live');

    // The network changes: the relay leg drops (the shim has no host members
    // then), the video channel closes, and the app shell re-renders.
    host.up = false;
    await act(async () => setRemoteConnectionState('reconnecting'));
    await act(async () => peers.at(-1).channel.onclose());
    await act(async () => root.render(tree));
    await flush();
    assert.equal(document.querySelector('.desktop-recovery-screen'), null, 'no renderer recovery screen');
    assertSilent(element, 'while the relay is down');
    assert.equal(readies(host), 1, 'nothing is asked of a PC that is not connected');

    // Back on a network: a new relay connection, and with it a new session.
    host.up = true;
    await act(async () => {
      setRemoteConnectionState('connected');
      window.dispatchEvent(new window.Event(REMOTE_CONNECTION_READY_EVENT));
    });
    await waitFor(() => readies(host) === 2);
    assert.equal(readies(host), 2, 'the view asks for the screen again by itself');
    assert.deepEqual(departures(host), [], 'the old viewer must not send a close over the new relay');
    assertSilent(element, 'until the new session pictures');
    await goLive(host, 2);
    assert.equal(document.querySelector('.remote-screen-picture').style.opacity, '1', 'live again');
    assertSilent(element, 'live again');
  } finally {
    await act(async () => root.unmount());
    element.remove();
  }
  const latestReady = host.signals.findLast((signal) => signal.type === 'ready');
  assert.deepEqual(
    departures(host),
    [
      {
        v: REMOTE_WEBRTC_VERSION,
        source,
        type: 'close',
        reason: 'viewer-left',
        connectionId: 'conn0000000000000002',
        generation: 1,
        viewerAttempt: latestReady.viewerAttempt,
      },
    ],
    'unmount tells the connected host exactly which viewer left'
  );
});

test('a session the PC ended because the phone’s connection left starts again; one its user stopped does not', async () => {
  setRemoteConnectionState('connected');
  const host = shimApi();
  const element = document.createElement('main');
  document.body.append(element);
  const root = createRoot(element);
  const push = (status) =>
    act(async () =>
      peers.at(-1).channel.onmessage({
        data: JSON.stringify({
          v: REMOTE_WEBRTC_VERSION,
          kind: 'screen-status',
          status: {
            ...status,
            helperInfo: { offer: 'none', outcome: null, detail: null, issue: null, secure: null },
          },
        }),
      })
    );
  try {
    await act(async () =>
      root.render(React.createElement(RemoteScreenPane, { display, onClose() {}, onPickAgain() {} }))
    );
    await waitFor(() => readies(host) === 1);
    await goLive(host, 3);
    await push({ state: 'stopped', reason: 'viewer-left', helper: 'not-needed', control: false });
    await waitFor(() => readies(host) === 2);
    assert.equal(readies(host), 2, 'asked again at once: the relay is up');
    assertSilent(element, 'after a viewer-left stop');

    await goLive(host, 4);
    const video = element.querySelector('video');
    await push({ state: 'stopped', reason: 'user', helper: 'not-needed', control: false });
    await waitFor(() => peers.at(-1).closed);
    assert.equal(peers.at(-1).closed, true, 'the host stop releases the receiving peer');
    assert.equal(video.srcObject, null, 'the detached video no longer retains the stream');
    await act(async () => window.dispatchEvent(new window.Event(REMOTE_CONNECTION_READY_EVENT)));
    await flush();
    assert.equal(readies(host), 2, 'a stop someone decided is not undone by a reconnect');
    assert.equal(document.querySelector('.remote-screen-stage .remote-screen-picture'), null, 'the stopped card');
  } finally {
    await act(async () => root.unmount());
    element.remove();
  }
});

test('regression: a deliberate stop overtaking a queued reconnect stands: no new session, the stopped card stays', async () => {
  setRemoteConnectionState('connected');
  const host = shimApi();
  const element = document.createElement('main');
  document.body.append(element);
  const root = createRoot(element);
  try {
    await act(async () =>
      root.render(React.createElement(RemoteScreenPane, { display, onClose() {}, onPickAgain() {} }))
    );
    await waitFor(() => readies(host) === 1);
    await goLive(host, 5);
    const before = readies(host);
    // A new relay connection queues a replacement; the PC's user stops the
    // session before React commits it (one batch).
    await act(async () => {
      window.dispatchEvent(new window.Event(REMOTE_CONNECTION_READY_EVENT));
      peers.at(-1).channel.onmessage({
        data: JSON.stringify({
          v: REMOTE_WEBRTC_VERSION,
          kind: 'screen-status',
          status: {
            state: 'stopped',
            reason: 'user',
            helper: 'not-needed',
            control: false,
            helperInfo: { offer: 'none', outcome: null, detail: null, issue: null, secure: null },
          },
        }),
      });
    });
    await flush();
    assert.equal(readies(host), before, 'no ready: the stop stands');
    assert.equal(element.querySelector('.remote-screen-picture'), null, 'the stopped card is shown');
  } finally {
    await act(async () => root.unmount());
    element.remove();
  }
});

/** The page goes to the background (`hidden`) or comes back (`visible`). */
const setVisibility = (state) =>
  act(async () => {
    Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => state });
    document.dispatchEvent(new window.Event('visibilitychange'));
  });

/** The PC's user stops the session (on the newest channel). */
const pushUserStop = () =>
  peers.at(-1).channel.onmessage({
    data: JSON.stringify({
      v: REMOTE_WEBRTC_VERSION,
      kind: 'screen-status',
      status: {
        state: 'stopped',
        reason: 'user',
        helper: 'not-needed',
        control: false,
        helperInfo: { offer: 'none', outcome: null, detail: null, issue: null, secure: null },
      },
    }),
  });
const userStop = () => act(async () => pushUserStop());

test('regression: leaving the app and coming back does not undo a deliberate stop; while live it resumes', async () => {
  setRemoteConnectionState('connected');
  const host = shimApi();
  const element = document.createElement('main');
  document.body.append(element);
  const root = createRoot(element);
  try {
    await act(async () =>
      root.render(React.createElement(RemoteScreenPane, { display, onClose() {}, onPickAgain() {} }))
    );
    await waitFor(() => readies(host) === 1);
    await goLive(host, 6);

    // Live: away and back asks for the screen again, and it is live again.
    const live = readies(host);
    await setVisibility('hidden');
    await waitFor(() => departures(host).length === 1);
    assert.deepEqual(
      departures(host).map(({ connectionId }) => connectionId),
      ['conn0000000000000006']
    );
    await setVisibility('visible');
    await waitFor(() => readies(host) === live + 1);
    assert.equal(readies(host), live + 1, 'shown again: a new ready');
    await goLive(host, 7);
    await act(async () =>
      host.listener(
        desktop({ type: 'close', connectionId: 'conn0000000000000006', generation: 1, reason: 'viewer-left' })
      )
    );
    assert.equal(peers.at(-1).closed, undefined, 'a late close of the old viewer cannot end its replacement');
    assert.equal(element.querySelector('.remote-screen-picture')?.style.opacity, '1', 'live again');

    // Stopped on purpose by the PC's user: away and back changes nothing.
    await userStop();
    await flush();
    const stopped = readies(host);
    await setVisibility('hidden');
    await flush();
    await setVisibility('visible');
    await flush();
    assert.equal(readies(host), stopped, 'no ready: the stop stands');
    assert.equal(element.querySelector('.remote-screen-picture'), null, 'the stopped card stays');
  } finally {
    delete document.visibilityState;
    await act(async () => root.unmount());
    element.remove();
  }
});

test('regression: the app goes to the background, its relay session ends, and on return the view comes back by itself', async () => {
  setRemoteConnectionState('connected');
  const host = shimApi();
  const element = document.createElement('main');
  document.body.append(element);
  const root = createRoot(element);
  try {
    await act(async () =>
      root.render(React.createElement(RemoteScreenPane, { display, onClose() {}, onPickAgain() {} }))
    );
    await waitFor(() => readies(host) === 1);
    await goLive(host, 10);
    await setVisibility('hidden');
    await waitFor(() => departures(host).length === 1);
    // The phone suspends: its session ends and the shim loses the host's members.
    host.up = false;
    await act(async () => setRemoteConnectionState('connecting'));
    await flush();
    const before = readies(host);
    // Back to the front before the new session is up: the shown page asks, and nothing reaches a PC.
    await setVisibility('visible');
    await flush();
    assert.equal(readies(host), before, 'no ready reaches a PC while none is connected');
    assert.equal(element.querySelector('.remote-screen-actions'), null, 'no error card while reconnecting');
    // The new session: the host's members come with its ready status, then the sync.
    host.up = true;
    await act(async () => setRemoteConnectionState('syncing'));
    await flush();
    assert.equal(element.querySelector('.remote-screen-actions'), null, 'no error card while syncing');
    await act(async () => {
      setRemoteConnectionState('connected');
      window.dispatchEvent(new window.Event(REMOTE_CONNECTION_READY_EVENT));
    });
    await waitFor(() => readies(host) === before + 1);
    assert.equal(readies(host), before + 1, 'asked again on the new session');
    await goLive(host, 11);
    assert.equal(element.querySelector('.remote-screen-picture')?.style.opacity, '1', 'live again');
  } finally {
    delete document.visibilityState;
    await act(async () => root.unmount());
    element.remove();
  }
});

test('a phone that takes its kept relay session up again gets its picture back on the PC’s close alone', async () => {
  setRemoteConnectionState('connected');
  const host = shimApi();
  const element = document.createElement('main');
  document.body.append(element);
  const root = createRoot(element);
  try {
    await act(async () =>
      root.render(React.createElement(RemoteScreenPane, { display, onClose() {}, onPickAgain() {} }))
    );
    await waitFor(() => readies(host) === 1);
    await goLive(host, 20);
    // The phone is out of reach: its relay leg drops and its video ends.
    host.up = false;
    await act(async () => setRemoteConnectionState('reconnecting'));
    await act(async () => peers.at(-1).channel.onclose());
    // The session is resumed: no ready event, only what the PC sent meanwhile.
    host.up = true;
    await act(async () => setRemoteConnectionState('connected'));
    const ended = { connectionId: 'conn0000000000000020', generation: 1, reason: 'ice-failed' };
    await act(async () => host.listener(desktop({ type: 'demote', ...ended, inputEpoch: 3 })));
    await act(async () => host.listener(desktop({ type: 'close', ...ended, retryAfterMs: 0 })));
    await waitFor(() => readies(host) === 2);
    await goLive(host, 21);
    assertSilent(element, 'live again');
  } finally {
    await act(async () => root.unmount());
    element.remove();
  }
});

test('a PC that ends the attempt before offering shows the error card; Try again asks once more', async () => {
  setRemoteConnectionState('connected');
  const host = shimApi();
  const element = document.createElement('main');
  document.body.append(element);
  const root = createRoot(element);
  try {
    await act(async () =>
      root.render(React.createElement(RemoteScreenPane, { display, onClose() {}, onPickAgain() {} }))
    );
    await waitFor(() => readies(host) === 1);
    assert.equal(readies(host), 1);
    await act(async () =>
      host.listener(
        desktop({ type: 'close', connectionId: 'conn0000000000000012', generation: 1, reason: 'viewer-left' })
      )
    );
    await waitFor(() => /Could not connect to PC screen/.test(element.textContent));
    assert.match(element.textContent, /Could not connect to PC screen/);
    const again = [...element.querySelectorAll('button')].find((button) => button.textContent === 'Try again');
    await act(async () => again.click());
    await waitFor(() => readies(host) === 2);
    assert.equal(readies(host), 2, 'Try again asks the PC again');
    await goLive(host, 13);
    assert.equal(element.querySelector('.remote-screen-picture')?.style.opacity, '1', 'live after Try again');
  } finally {
    await act(async () => root.unmount());
    element.remove();
  }
});

test('regression: a late offer to a replacement a deliberate stop left unstarted opens no peer; after View again it does', async () => {
  setRemoteConnectionState('connected');
  const host = shimApi();
  const element = document.createElement('main');
  document.body.append(element);
  const root = createRoot(element);
  const answers = () => host.signals.filter((signal) => signal.type === 'answer').length;
  const offer = (n) =>
    act(async () =>
      host.listener(
        desktop({
          type: 'offer',
          connectionId: `conn${String(n).padStart(16, '0')}`,
          generation: 1,
          sdp: sdp(DESKTOP_FP),
          fingerprints: [DESKTOP_FP],
          iceServers: [],
          iceTransportPolicy: 'all',
          geometry,
          inputEpoch: 1,
        })
      )
    );
  try {
    await act(async () =>
      root.render(React.createElement(RemoteScreenPane, { display, onClose() {}, onPickAgain() {} }))
    );
    await waitFor(() => readies(host) === 1);
    await goLive(host, 8);
    // A queued replacement, overtaken by the PC's user stopping the session
    // before React commits it (one batch).
    await act(async () => {
      window.dispatchEvent(new window.Event(REMOTE_CONNECTION_READY_EVENT));
      pushUserStop();
    });
    await flush();
    const before = { peers: peers.length, answers: answers(), readies: readies(host) };

    await offer(9);
    await flush();
    assert.equal(peers.length, before.peers, 'no peer for an offer nobody asked for');
    assert.equal(answers(), before.answers, 'no answer');
    assert.equal(readies(host), before.readies);
    assert.equal(element.querySelector('.remote-screen-picture'), null, 'the stopped card stays');

    // View again: the user asks for it, and the same offer is taken.
    const again = [...element.querySelectorAll('button')].find((button) => button.textContent === 'View again');
    await act(async () => again.click());
    await waitFor(() => readies(host) === before.readies + 1);
    assert.equal(readies(host), before.readies + 1, 'asked for again');
    await goLive(host, 9);
    assert.equal(peers.length, before.peers + 1, 'a peer for the asked-for session');
    assert.equal(answers(), before.answers + 1, 'answered');
    assert.equal(element.querySelector('.remote-screen-picture')?.style.opacity, '1', 'live again');
  } finally {
    await act(async () => root.unmount());
    element.remove();
  }
});

test('an unrelated render error during an outage is a render failure, not a connection one', async () => {
  setRemoteConnectionState('reconnecting');
  const element = document.createElement('main');
  document.body.append(element);
  const root = createRoot(element);
  const quiet = console.error;
  console.error = () => {};
  const Broken = () => {
    throw new TypeError('unrelated');
  };
  try {
    await act(async () => root.render(React.createElement(DesktopErrorBoundary, null, React.createElement(Broken))));
    assert.equal(element.querySelector('.desktop-recovery-screen h1')?.textContent, 'Could not show this screen');
    assert.match(element.textContent, /Your work continues on your PC\. Retry this screen or reload the interface\./);
    assert.doesNotMatch(element.textContent, /connection|desktop/i);
  } finally {
    console.error = quiet;
    await act(async () => root.unmount());
    element.remove();
    setRemoteConnectionState('connected');
  }
});
