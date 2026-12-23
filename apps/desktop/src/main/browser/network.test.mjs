import assert from 'node:assert/strict';
import { join } from 'node:path';
import test from 'node:test';

import { BrowserNetworkLedger, InflightRequestTypes } from './network.ts';
import { formatNetworkHeaders } from './network-report.ts';
import { BrowserConsoleLedger } from './console.ts';
import {
  browserDownloadExceedsLimit,
  browserDownloadSavePath,
  MAX_BROWSER_DOWNLOAD_BYTES,
  safeBrowserDownloadName,
} from './downloads.ts';
import { createBrowserIntercept } from './intercept.ts';
import { createBrowserInitScripts } from './init-scripts.ts';
import { validateBrowserToolArgs } from '../../shared/core-src/runtime/browser-bridge/action-schema.mjs';
import { browserStorageKeyIsSensitive, createBrowserPageState } from './page-state.ts';

test('browser network ledger records request, response, timing, and filters', () => {
  const ledger = new BrowserNetworkLedger();
  const request = ledger.requestWillBeSent(
    {
      requestId: '10.1',
      type: 'Fetch',
      request: {
        method: 'POST',
        url: 'https://example.test/api/items',
        headers: { 'content-type': 'application/json' },
        postData: '{"name":"demo"}',
        hasPostData: true,
      },
    },
    undefined,
    1_000
  );
  assert.equal(request.id, 'r1');
  ledger.responseReceived({
    requestId: '10.1',
    type: 'Fetch',
    response: {
      status: 201,
      statusText: 'Created',
      headers: { 'content-type': 'application/json' },
      mimeType: 'application/json',
      protocol: 'h2',
    },
  });
  ledger.loadingFinished({ requestId: '10.1', encodedDataLength: 123 }, undefined, 1_075);

  assert.equal(ledger.pendingCount, 0);
  assert.equal(ledger.get('r1').status, 201);
  assert.equal(ledger.get('r1').finishedAt, 1_075);
  assert.deepEqual(
    ledger.list({ query: 'items', resourceTypes: ['fetch'] }).requests.map((entry) => entry.id),
    ['r1']
  );
  assert.equal(ledger.list({ resourceTypes: ['image'] }).total, 0);
});

test("the method of the page's own documents is kept after they loaded, by address", () => {
  const types = new InflightRequestTypes();
  const load = (requestId, url, method, { type = 'Document', sessionId } = {}) => {
    types.follow('Network.requestWillBeSent', { requestId, type, request: { url, method } }, sessionId);
    types.follow('Network.loadingFinished', { requestId }, sessionId);
  };
  load('1', 'https://a.test/login', 'GET');
  load('2', 'https://a.test/api', 'POST', { type: 'XHR' });
  load('3', 'https://frame.test/', 'POST', { sessionId: 'frame-1' });
  assert.equal(types.size, 0);
  assert.equal(types.documentMethod('https://a.test/login#top'), 'GET');
  assert.equal(types.documentMethod('https://a.test/api'), '', 'not a document');
  assert.equal(types.documentMethod('https://frame.test/'), '', "not the page's own");
  load('4', 'https://a.test/login', 'POST');
  assert.equal(types.documentMethod('https://a.test/login'), 'POST', 'the latest one counts');
  for (let index = 0; index < 60; index += 1) load(`n${index}`, `https://a.test/${index}`, 'GET');
  assert.equal(types.documentMethod('https://a.test/login'), '', 'the oldest go');
});

test('a page is submitting while a form or its script is on its way, and not once its document or target is gone', () => {
  const types = new InflightRequestTypes();
  const send = (requestId, type, method, sessionId) =>
    types.follow(
      'Network.requestWillBeSent',
      { requestId, type, request: { url: 'https://a.test/', method } },
      sessionId
    );
  send('1', 'Fetch', 'GET');
  send('2', 'Ping', 'POST');
  assert.equal(types.submitting, false);
  send('3', 'XHR', 'POST');
  assert.equal(types.submitting, true);
  types.follow('Network.loadingFinished', { requestId: '3' });
  assert.equal(types.submitting, false);
  send('4', 'Document', 'POST');
  send('4', 'Document', 'GET');
  assert.equal(types.submitting, false, 'answered with a redirect');
  send('5', 'Fetch', 'POST', 'frame-1');
  types.forgetSubmits('frame-2');
  assert.equal(types.submitting, true);
  types.forgetSubmits('frame-1');
  assert.equal(types.submitting, false);
  send('6', 'Fetch', 'POST');
  types.forgetSubmits();
  assert.equal(types.submitting, false);
});

test('a request reports the headers actually sent, not only the provisional ones', () => {
  const ledger = new BrowserNetworkLedger();
  ledger.requestWillBeSent(
    {
      requestId: '11.1',
      type: 'Document',
      request: { method: 'GET', url: 'https://example.test/', headers: { 'User-Agent': 'probe' } },
    },
    undefined,
    1_000
  );
  ledger.requestWillBeSentExtraInfo({
    requestId: '11.1',
    headers: { 'Accept-Language': 'ko-KR,ko;q=0.9', Cookie: 'session=secret-value' },
  });

  const entry = ledger.get('r1');
  assert.equal(entry.requestHeaders['Accept-Language'], 'ko-KR,ko;q=0.9', 'the network stack adds these later');
  assert.equal(entry.requestHeaders['User-Agent'], 'probe', 'the provisional headers stay');
  const report = formatNetworkHeaders(entry.requestHeaders).join('\n');
  assert.match(report, /- Cookie: \[REDACTED\]/, 'merging headers must not start showing credentials');
  assert.doesNotMatch(report, /secret-value/);
});

test('a WebSocket reports the upgrade request it sent, with credentials still hidden', () => {
  const ledger = new BrowserNetworkLedger();
  ledger.webSocketCreated({ requestId: 'ws-1', url: 'wss://example.test/socket' });
  ledger.webSocketWillSendHandshakeRequest({
    requestId: 'ws-1',
    request: {
      headers: {
        Origin: 'https://example.test',
        'Sec-WebSocket-Protocol': 'chat',
        Cookie: 'session=secret-value',
      },
    },
  });

  const report = formatNetworkHeaders(ledger.get('r1').requestHeaders).join('\n');
  assert.match(report, /- Origin: https:\/\/example\.test/);
  assert.match(report, /- Sec-WebSocket-Protocol: chat/);
  assert.match(report, /- Cookie: \[REDACTED\]/);
  assert.doesNotMatch(report, /secret-value/);
});

test('a header both events report is listed once, spelled as it went on the wire', () => {
  const ledger = new BrowserNetworkLedger();
  ledger.requestWillBeSent(
    {
      requestId: '12.1',
      type: 'Document',
      request: {
        method: 'GET',
        url: 'https://example.test/',
        headers: { 'User-Agent': 'provisional', 'Upgrade-Insecure-Requests': '1' },
      },
    },
    undefined,
    1_000
  );
  ledger.requestWillBeSentExtraInfo({
    requestId: '12.1',
    headers: { 'user-agent': 'sent', 'upgrade-insecure-requests': '1', 'accept-language': 'ko' },
  });

  const entry = ledger.get('r1');
  assert.deepEqual(Object.keys(entry.requestHeaders).sort(), [
    'accept-language',
    'upgrade-insecure-requests',
    'user-agent',
  ]);
  assert.equal(entry.requestHeaders['user-agent'], 'sent', 'the value that went on the wire wins');
  const report = formatNetworkHeaders(entry.requestHeaders).join('\n');
  assert.doesNotMatch(report, /User-Agent/, 'a reader must not see the same header twice');
});

test('browser network reports redact custom credential headers', () => {
  assert.deepEqual(
    formatNetworkHeaders({
      'X-Auth-Token': 'opaque-value',
      'X-Amz-Security-Token': 'another-secret',
      Accept: 'application/json',
    }),
    ['- X-Auth-Token: [REDACTED]', '- X-Amz-Security-Token: [REDACTED]', '- Accept: application/json']
  );
});

test('browser storage diagnostics classify opaque credential keys', () => {
  assert.equal(browserStorageKeyIsSensitive('access_token'), true);
  assert.equal(browserStorageKeyIsSensitive('session-id'), true);
  assert.equal(browserStorageKeyIsSensitive('theme'), false);
});

test('bounded network records preserve exact UTF-16 prefixes, including split surrogate pairs', () => {
  const ledger = new BrowserNetworkLedger();
  const body = `${'b'.repeat(63_999)}🙂\0tail`;
  const name = `${'h'.repeat(255)}🙂tail`;
  const value = `${'v'.repeat(8_191)}🙂\0tail`;
  const url = `https://example.test/${'u'.repeat(16_363)}🙂tail`;
  const request = ledger.requestWillBeSent({
    requestId: 'unicode',
    type: 'Fetch',
    request: { method: 'POST', url, headers: { [name]: value }, postData: body },
  });
  assert.equal(request.url, url.slice(0, 16_384));
  assert.equal(request.requestBody, body.slice(0, 64_000));
  assert.equal(request.requestBody.charCodeAt(63_999), 0xd83d);
  assert.deepEqual(request.requestHeaders, { [name.slice(0, 256)]: value.slice(0, 8_192) });
  ledger.responseReceived({
    requestId: 'unicode',
    response: { status: 200, headers: { [name]: value } },
  });
  assert.deepEqual(request.responseHeaders, request.requestHeaders);
  const socket = ledger.webSocketCreated({ requestId: 'unicode-socket', url: 'wss://example.test/socket' });
  const frame = `${'f'.repeat(15_999)}🙂\0tail`;
  ledger.webSocketFrame(
    {
      requestId: 'unicode-socket',
      response: { opcode: 1, payloadData: frame },
    },
    'received'
  );
  assert.equal(socket.webSocketFrames[0].data, frame.slice(0, 16_000));
  assert.equal(socket.webSocketFrames[0].data.charCodeAt(15_999), 0xd83d);
});

test('browser network ledger keeps redirect hops distinct and records failures', () => {
  const ledger = new BrowserNetworkLedger();
  ledger.requestWillBeSent(
    {
      requestId: '20.1',
      type: 'Document',
      request: { method: 'GET', url: 'https://example.test/old', headers: {} },
    },
    'frame',
    2_000
  );
  ledger.requestWillBeSent(
    {
      requestId: '20.1',
      type: 'Document',
      redirectResponse: {
        status: 302,
        statusText: 'Found',
        headers: { location: '/new' },
      },
      request: { method: 'GET', url: 'https://example.test/new', headers: {} },
    },
    'frame',
    2_010
  );
  ledger.loadingFailed(
    {
      requestId: '20.1',
      errorText: 'net::ERR_FAILED',
    },
    'frame',
    2_020
  );

  assert.equal(ledger.get('r1').status, 302);
  assert.equal(ledger.get('r1').redirectedTo, 'https://example.test/new');
  assert.equal(ledger.get('r2').failure, 'net::ERR_FAILED');
  assert.deepEqual(
    ledger.list().requests.map((entry) => entry.id),
    ['r2', 'r1']
  );
});

test('browser network ledger reconciles a completed main document when CDP omits loadingFinished', () => {
  const ledger = new BrowserNetworkLedger();
  ledger.requestWillBeSent(
    {
      requestId: '25.1',
      type: 'Document',
      request: { method: 'GET', url: 'https://example.test/page#old', headers: {} },
    },
    undefined,
    2_500
  );
  ledger.responseReceived({
    requestId: '25.1',
    type: 'Document',
    response: { status: 200, mimeType: 'text/html', headers: {} },
  });

  assert.equal(ledger.pendingCount, 1);
  assert.equal(ledger.finishDocument('https://example.test/page#new', 2_550), 1);
  assert.equal(ledger.pendingCount, 0);
  assert.equal(ledger.get('r1').finishedAt, 2_550);
});

test('browser network ledger reports the newest document status for a URL', () => {
  const ledger = new BrowserNetworkLedger();
  ledger.requestWillBeSent(
    {
      requestId: '26.1',
      type: 'Document',
      request: { method: 'GET', url: 'https://example.test/missing', headers: {} },
    },
    undefined,
    2_600
  );
  ledger.responseReceived({
    requestId: '26.1',
    type: 'Document',
    response: { status: 404, statusText: 'Not Found', mimeType: 'text/html', headers: {} },
  });
  ledger.requestWillBeSent(
    {
      requestId: '26.2',
      type: 'Fetch',
      request: { method: 'GET', url: 'https://example.test/missing', headers: {} },
    },
    undefined,
    2_610
  );
  ledger.responseReceived({
    requestId: '26.2',
    type: 'Fetch',
    response: { status: 500, statusText: 'Boom', headers: {} },
  });

  assert.deepEqual(ledger.documentStatus('https://example.test/missing#section'), {
    status: 404,
    statusText: 'Not Found',
    mimeType: 'text/html',
  });
  assert.equal(ledger.documentStatus('https://example.test/other'), null);
  assert.equal(ledger.documentStatus(''), null);
});

test('browser network ledger records WebSocket handshakes and frames', () => {
  const ledger = new BrowserNetworkLedger();
  const socket = ledger.webSocketCreated(
    {
      requestId: '30.1',
      url: 'wss://example.test/socket',
    },
    undefined,
    3_000
  );
  ledger.webSocketHandshakeResponse({
    requestId: '30.1',
    response: { status: 101, statusText: 'Switching Protocols', headers: {} },
  });
  ledger.webSocketFrame(
    {
      requestId: '30.1',
      response: { opcode: 1, payloadData: 'hello server' },
    },
    'sent',
    undefined,
    3_010
  );
  ledger.webSocketFrame(
    {
      requestId: '30.1',
      response: { opcode: 1, payloadData: 'hello client' },
    },
    'received',
    undefined,
    3_020
  );
  ledger.webSocketClosed({ requestId: '30.1' }, undefined, 3_030);

  assert.equal(socket.resourceType, 'websocket');
  assert.equal(socket.status, 101);
  assert.deepEqual(
    socket.webSocketFrames.map((frame) => frame.direction),
    ['sent', 'received']
  );
  assert.equal(socket.finishedAt, 3_030);
});

test('browser network ledger bounds pending requests and untrusted payload memory', () => {
  const ledger = new BrowserNetworkLedger(2);
  const oversized = 'x'.repeat(100_000);
  for (let index = 1; index <= 3; index += 1) {
    ledger.requestWillBeSent({
      requestId: String(index),
      type: 'Fetch',
      request: {
        method: 'POST',
        url: `https://example.test/${index}${oversized}`,
        headers: Object.fromEntries(Array.from({ length: 140 }, (_, header) => [`x-${header}`, oversized])),
        postData: oversized,
      },
    });
  }
  assert.equal(ledger.get('r1'), undefined);
  assert.equal(ledger.pendingCount, 2);
  const newest = ledger.get('r3');
  assert.ok(newest.url.length <= 16_384);
  assert.ok(newest.requestBody.length <= 64_000);
  assert.equal(Object.keys(newest.requestHeaders).length, 128);
  assert.ok(Object.values(newest.requestHeaders).every((value) => value.length <= 8_192));

  const socket = ledger.webSocketCreated({
    requestId: 'socket',
    url: 'wss://example.test/socket',
  });
  for (let index = 0; index < 120; index += 1) {
    ledger.webSocketFrame(
      {
        requestId: 'socket',
        response: { opcode: 1, payloadData: oversized },
      },
      'received'
    );
  }
  assert.ok(socket.webSocketFrames.length <= 100);
  assert.ok(socket.webSocketFrames.reduce((total, frame) => total + frame.data.length, 0) <= 256_000);
});

test('browser console ledger bounds untrusted entries and its formatted report', () => {
  const ledger = new BrowserConsoleLedger();
  const oversized = 'page-console '.repeat(20_000);
  for (let index = 0; index < 30; index += 1) {
    ledger.record('error', `${index}:${oversized}`);
  }
  const report = ledger.format('all', '', 200);
  assert.match(report, /UNTRUSTED CONSOLE DATA/);
  assert.match(report, /\[truncated\]/);
  assert.ok(report.length < 45_000);
});

test('browser intercept mutations roll back when Chromium rejects the new pattern set', async () => {
  const guest = {};
  const intercept = createBrowserIntercept();
  await assert.rejects(
    intercept.interceptResult(guest, { operation: 'add', url: '*/api/*', body: 'fixture' }, async () => {
      throw new Error('CDP unavailable');
    }),
    /CDP unavailable/
  );
  assert.match(
    (await intercept.interceptResult(guest, { operation: 'list' }, async () => {})).text,
    /No intercept rules are active/
  );

  const added = await intercept.interceptResult(
    guest,
    { operation: 'add', url: '*/api/*', body: 'fixture' },
    async () => {}
  );
  const id = added.text.match(/\[(i\d+)\]/)?.[1];
  assert.ok(id);
  await assert.rejects(
    intercept.interceptResult(guest, { operation: 'remove', ruleId: id }, async () => {
      throw new Error('CDP unavailable');
    }),
    /CDP unavailable/
  );
  assert.match(
    (await intercept.interceptResult(guest, { operation: 'list' }, async () => {})).text,
    new RegExp(`\\[${id}\\]`)
  );
});

test('blank intercept patterns fail before normalization or rule application; explicit wildcards remain allowed', async () => {
  const guest = {};
  const intercept = createBrowserIntercept();
  let applications = 0;
  const apply = async () => {
    applications++;
  };
  for (const url of ['', ' \t\n']) {
    assert.equal(
      validateBrowserToolArgs({ action: 'intercept', input: { operation: 'add', url, abort: true } }).ok,
      false
    );
    await assert.rejects(
      intercept.interceptResult(guest, { operation: 'add', url, abort: true }, apply),
      /requires url/
    );
  }
  assert.equal(applications, 0);
  assert.equal(intercept.hasInterceptRules(guest), false);
  await intercept.interceptResult(guest, { operation: 'add', url: '*', abort: true }, apply);
  assert.equal(applications, 1);
  assert.ok(intercept.matchInterceptRule(guest, 'https://example.test/', 'document'));
});

test('browser downloads stay inside the download directory with stable collision handling', () => {
  assert.equal(safeBrowserDownloadName('../secrets.txt'), 'secrets.txt');
  assert.equal(safeBrowserDownloadName('..\\..\\NUL.txt'), '_NUL.txt');
  assert.equal(safeBrowserDownloadName('bad:name?.json'), 'bad_name_.json');

  const directory = join('safe', 'downloads');
  const occupied = new Set([join(directory, 'report.pdf'), join(directory, 'rs-report.pdf')]);
  const destination = browserDownloadSavePath(directory, '../report.pdf', {
    exists: (path) => occupied.has(path),
    now: () => 1_000,
  });
  assert.equal(destination.file, 'report.pdf');
  assert.equal(destination.path, join(directory, 'rs-1-report.pdf'));
  assert.equal(browserDownloadExceedsLimit(0, MAX_BROWSER_DOWNLOAD_BYTES), false);
  assert.equal(browserDownloadExceedsLimit(MAX_BROWSER_DOWNLOAD_BYTES + 1, -1), true);
  assert.equal(browserDownloadExceedsLimit(0, -1, 3 * 1024 * 1024 * 1024), true);
});

test('clearing init scripts preserves untouched entries when cancellation lands midway', async () => {
  const guest = {};
  const controller = new AbortController();
  let identifiers = 0;
  let removals = 0;
  const scripts = createBrowserInitScripts({
    cdp: {
      call: async (_guest, method) => {
        if (method === 'Page.addScriptToEvaluateOnNewDocument') {
          identifiers += 1;
          return { identifier: `chromium-${identifiers}` };
        }
        removals += 1;
        if (removals === 2) {
          controller.abort(new Error('fixture cancelled'));
          throw controller.signal.reason;
        }
        return {};
      },
    },
  });
  await scripts.initScriptResult(guest, { operation: 'add', script: 'window.one = 1' });
  await scripts.initScriptResult(guest, { operation: 'add', script: 'window.two = 2' });

  await assert.rejects(scripts.initScriptResult(guest, { operation: 'clear' }, controller.signal), /fixture cancelled/);
  const listed = await scripts.initScriptResult(guest, { operation: 'list' });
  assert.doesNotMatch(listed.text, /\[is1\]/);
  assert.match(listed.text, /\[is2\]/);
});

test('cookie observations redact common tokens and cap oversized profiles', async () => {
  const secret = 'ghp_abcdefghijklmnopqrstuvwxyz1234567890';
  const cookies = Array.from({ length: 205 }, (_, index) => ({
    name: `cookie-${index}`,
    value: index === 0 ? secret : `value-${index}`,
    domain: 'example.test',
    path: '/',
    secure: true,
    httpOnly: true,
    session: true,
    sameSite: 'lax',
  }));
  const pageState = createBrowserPageState({
    partitionSession: {
      cookies: {
        get: async () => cookies,
        set: async () => {},
        remove: async () => {},
      },
    },
    urlPolicy: () => ({}),
    evaluate: async () => undefined,
    invalidateInteractionState() {},
    formatEvaluationValue: () => '',
  });
  const result = await pageState.cookiesResult(
    {
      getURL: () => 'https://example.test/',
    },
    { operation: 'list' }
  );
  assert.match(result.text, /UNTRUSTED PAGE DATA/);
  assert.match(result.text, /Cookies \(205; showing 200\)/);
  assert.doesNotMatch(result.text, new RegExp(secret));
  assert.doesNotMatch(result.text, /cookie-204/);
  assert.ok(result.text.length < 25_000);
});
