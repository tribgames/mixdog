// What the real pane offers for PC access: nothing on a PC without it, the
// button and its password sheet for an existing installation. Stubs only: no
// service is touched.
import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement', 'KeyboardEvent', 'CustomEvent', 'Event', 'navigator', 'location', 'localStorage'],
});
window.requestAnimationFrame = (callback) => window.setTimeout(callback, 0);
window.cancelAnimationFrame = (handle) => window.clearTimeout(handle);

const { parseRemoteWebrtcDesktopSignal, REMOTE_WEBRTC_VERSION } = await import('../shared/remote-webrtc.ts');
const { setRemoteConnectionState } = await import('./remote-connection-state.ts');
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
const PC_A = 'a'.repeat(32);
const wait = (ms = 10) => new Promise((resolve) => setTimeout(resolve, ms));
const flush = () => act(async () => wait(10));

const peers = [];
class FakeChannel {
  constructor() {
    this.label = 'mixdog-input';
    this.readyState = 'open';
    this.sent = [];
  }
  send(data) {
    this.sent.push(data);
  }
  close() {
    this.readyState = 'closed';
  }
}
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
  async setLocalDescription() {}
  async addIceCandidate() {}
  async getStats() {
    return this.report;
  }
  close() {}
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

function shimApi() {
  const host = { signals: [], listener: null };
  window.mixdogDesktop = {
    remoteBrowserWebrtc: REMOTE_WEBRTC_VERSION,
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
  return host;
}

const desktop = (body) => parseRemoteWebrtcDesktopSignal({ v: REMOTE_WEBRTC_VERSION, source, ...body });
let sessions = 0;
async function goLive(host) {
  const connectionId = `conn${String(++sessions).padStart(16, '0')}`;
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
  await flush();
  await act(async () => peers.at(-1).connect());
  await flush();
  await act(async () =>
    host.listener(desktop({ type: 'promote', connectionId, generation: 1, inputEpoch: 2, geometryGeneration: 1 }))
  );
  await flush();
}

const pushStatus = (patch, offer) =>
  act(async () =>
    peers.at(-1).channel.onmessage({
      data: JSON.stringify({
        v: REMOTE_WEBRTC_VERSION,
        kind: 'screen-status',
        status: {
          state: 'live',
          helper: 'missing',
          control: true,
          ...patch,
          helperInfo: { offer, outcome: null, detail: null, issue: null, secure: patch.secure ?? null },
        },
      }),
    })
  );

/** Opens the pane at PC `deviceId` (a `/d/<id>/` route) and brings the picture up. */
async function openPane(deviceId) {
  setRemoteConnectionState('connected');
  window.history.pushState({}, '', `/d/${deviceId}/`);
  const host = shimApi();
  const element = document.createElement('main');
  document.body.append(element);
  const root = createRoot(element);
  await act(async () =>
    root.render(React.createElement(RemoteScreenPane, { display, onClose() {}, onPickAgain() {} }))
  );
  await flush();
  await goLive(host);
  return {
    element,
    close: async () => {
      await act(async () => root.unmount());
      element.remove();
    },
  };
}

const notice = (element) => element.querySelector('.remote-screen-note-bar');
const buttonNamed = (element, label) => [...element.querySelectorAll('button')].find((b) => b.textContent === label);
const BLOCKED = { state: 'secure-desktop', reason: 'uac', control: false, secure: 'uac' };

test('a PC without PC access: no notice, button or sheet, and the blocked view says it is not available', async () => {
  window.localStorage.clear();
  const pane = await openPane(PC_A);
  try {
    const sentBefore = peers.at(-1).channel.sent.length;
    await pushStatus({}, 'install');
    assert.equal(notice(pane.element), null);
    assert.equal(window.localStorage.length, 0, 'the once-flag is not spent');

    await pushStatus(BLOCKED, 'install');
    const note = pane.element.querySelector('.remote-screen-stage .remote-screen-note');
    assert.match(note.textContent, /An administrator prompt is open on the PC/);
    assert.match(note.textContent, /Access is not available on this PC\./);
    assert.equal(note.querySelector('button'), null);
    assert.equal(pane.element.querySelector('.remote-screen-sheet'), null);
    const asked = peers
      .at(-1)
      .channel.sent.slice(sentBefore)
      .filter((text) => text.includes('screen-helper-'));
    assert.deepEqual(asked, [], 'nothing is asked of the PC');
  } finally {
    await pane.close();
  }
});

test('an existing installation keeps its button and password sheet, and never gets the notice', async () => {
  window.localStorage.clear();
  const pane = await openPane(PC_A);
  try {
    await pushStatus({ helper: 'active' }, 'none');
    assert.equal(notice(pane.element), null);
    await pushStatus({}, 'update');
    assert.equal(notice(pane.element), null);
    assert.equal(window.localStorage.length, 0, 'the once-flag is not spent');

    await pushStatus(BLOCKED, 'update');
    await act(async () => buttonNamed(pane.element, 'Approve access again').click());
    assert.ok(pane.element.querySelector('.remote-screen-sheet[role="dialog"]'), 'the Windows-password sheet');
    await act(async () => buttonNamed(pane.element, 'Cancel').click());
    assert.equal(pane.element.querySelector('.remote-screen-sheet'), null, 'Cancel closes it');
  } finally {
    await pane.close();
  }
});
