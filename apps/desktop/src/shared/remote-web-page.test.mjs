import assert from 'node:assert/strict';
import test from 'node:test';

import { readRemoteTransportMessage, remoteTransportRecords } from './remote-transport.ts';
import {
  WEB_PAGE_RECORD_BYTES,
  encodeWebPageData,
  isWebPageRequest,
  isWebPageSocket,
  readWebPageData,
  readWebPageMessage,
  readWebPageUrl,
  webPageDataRoom,
  webPageOpen,
  webPageRequestMessage,
  webPageSocketClose,
  webPageSocketMessage,
} from './remote-web-page.ts';

const hex = (bytes) => Buffer.from(bytes).toString('hex');
const bytes = (count) => new Uint8Array(count).fill(7);
const recordOf = (message) => {
  const { records } = remoteTransportRecords(message);
  assert.equal(records.length, 1, 'one record');
  return records[0];
};

test('the vectors both ends share', () => {
  const data = encodeWebPageData('w1', 0, Uint8Array.of(1, 2, 3));
  assert.equal(hex(data), '0500027731010203');
  assert.deepEqual(readWebPageData(data), { id: 'w1', flags: 0, bytes: Uint8Array.of(1, 2, 3) });

  const head = {
    type: 'web-page',
    op: 'head',
    id: 'w1',
    status: 200,
    statusText: 'OK',
    headers: [],
    end: true,
    body: { bytes: Uint8Array.of(1, 2, 3) },
  };
  const record = recordOf(head);
  assert.equal(record.byteLength, 135);
  assert.equal(hex(record.subarray(0, 16)), '040a626f64792e627974657300000074');
  const read = readWebPageMessage(readRemoteTransportMessage(record));
  assert.deepEqual([read.op, read.end, [...read.body], read.cookies], ['head', true, [1, 2, 3], []]);
});

test('a data record cut short or with a bad id ends the session; another record is none', () => {
  assert.equal(readWebPageData(Uint8Array.of(1, 0, 2, 119, 49)), null);
  assert.deepEqual(readWebPageData(Uint8Array.of(5, 3, 1, 119)), { id: 'w', flags: 3, bytes: new Uint8Array(0) });
  for (const broken of [[5], [5, 0], [5, 0, 0], [5, 0, 3, 119, 49], [5, 0, 1, 46], [5, 0, 65, ...Array(65).fill(119)]])
    assert.throws(() => readWebPageData(Uint8Array.from(broken)), /invalid data record/, String(broken));
});

const head = { type: 'web-page', op: 'head', id: 'w1', status: 200, statusText: '', headers: [], end: false };
const cookie = { name: 'a', value: 'b', path: '/', expires: null, sameSite: 'lax' };

test('a message of the PC is taken at its bounds and is a fault past them, naming what it was for', () => {
  const taken = [
    { ...head, status: 599, statusText: 'é'.repeat(64) },
    { ...head, headers: Array(200).fill(['x', 'é']), unknown: 1 },
    { ...head, cookies: Array(50).fill({ ...cookie, expires: 0 }) },
    { ...head, op: 'credit', bytes: 1 },
    { ...head, op: 'socket-close', code: 1000, reason: 'r'.repeat(123) },
    { ...head, op: 'socket-close', code: 4999, reason: '' },
    { ...head, op: 'socket-open', protocol: 'p'.repeat(128) },
    { ...head, op: 'error', word: 'limit' },
  ];
  for (const message of taken) assert.equal(readWebPageMessage(message).op, message.op, JSON.stringify(message));
  const faults = [
    { ...head, status: 199 },
    { ...head, status: 600 },
    { ...head, status: '200' },
    { ...head, statusText: `${'é'.repeat(64)}x` },
    { ...head, headers: Array(201).fill(['x', '']) },
    { ...head, headers: [['X', '']] },
    { ...head, headers: [['x']] },
    { ...head, cookies: Array(51).fill(cookie) },
    { ...head, cookies: [{ ...cookie, sameSite: 'Lax' }] },
    { ...head, body: { bytes: new Uint8Array(0) } },
    { ...head, body: { bytes: 'AA==' } },
    { ...head, end: 1 },
    { ...head, op: 'credit', bytes: 0 },
    { ...head, op: 'credit', bytes: 1.5 },
    { ...head, op: 'socket-close', code: 999, reason: '' },
    { ...head, op: 'socket-close', code: 5000, reason: '' },
    { ...head, op: 'socket-close', code: 1000, reason: 'r'.repeat(124) },
    { ...head, op: 'error', word: 'lost' },
    { ...head, op: 'request' },
  ];
  for (const message of faults)
    assert.deepEqual(
      readWebPageMessage(message),
      message.op === 'request' ? { op: 'fault' } : { op: 'fault', id: 'w1' }
    );
  assert.deepEqual(readWebPageMessage({ ...head, id: 'w.1' }), { op: 'fault' });
  assert.deepEqual(readWebPageMessage({ type: 'web-page', op: 'refused', page: 'p1', word: 'x' }), {
    op: 'fault',
    page: 'p1',
  });
  assert.equal(readWebPageMessage({ type: 'media', op: 'head' }), null);
  assert.equal(readWebPageMessage({ id: 1, method: 'x' }), null);
});

const request = {
  method: 'POST',
  path: '/a?b=c',
  headers: [['x-a', '"\\é']],
  dest: 'empty',
  mode: 'cors',
  referer: '',
  cookie: 'a="b"',
  length: 0,
};

test('a request takes along as much of its body as one record holds, to the byte', () => {
  const whole = webPageRequestMessage('p1', 'w1', { ...request, length: 100_000 }, bytes(100_000), true);
  assert.equal(recordOf(whole.message).byteLength, WEB_PAGE_RECORD_BYTES);
  assert.equal(whole.message.end, false, 'more of it follows');
  const exact = webPageRequestMessage('p1', 'w1', { ...request, length: 100_000 }, bytes(whole.taken), false);
  assert.equal(exact.taken, whole.taken);
  const last = webPageRequestMessage('p1', 'w1', request, bytes(whole.taken - 10), true);
  assert.deepEqual([last.taken, last.message.end], [whole.taken - 10, true]);
  const none = webPageRequestMessage('p1', 'w1', request, bytes(0), true);
  assert.deepEqual([none.taken, none.message.end, 'body' in none.message], [0, true, false]);
});

test('a request larger than a record without its body never leaves; one that just fits goes before its body', () => {
  const fits = (length) =>
    webPageRequestMessage('p1', 'w1', { ...request, cookie: 'c'.repeat(length) }, bytes(5), true);
  const bare = recordOf({ ...fits(1).message, body: undefined, end: false }).byteLength;
  const room = WEB_PAGE_RECORD_BYTES - bare + 1;
  const edge = fits(room);
  assert.deepEqual([edge.taken, edge.message.end, 'body' in edge.message], [0, false, false]);
  assert.equal(recordOf(edge.message).byteLength, WEB_PAGE_RECORD_BYTES);
  assert.equal(fits(room + 1), null);
  const socket = { path: '/', protocols: [], cookie: 'c'.repeat(WEB_PAGE_RECORD_BYTES) };
  assert.equal(webPageSocketMessage('p1', 'w1', socket), null);
});

test('a data record of the room of its id is as large as a record may be', () => {
  for (const id of ['w1', `w${'9'.repeat(63)}`])
    assert.equal(encodeWebPageData(id, 0, bytes(webPageDataRoom(id))).byteLength, WEB_PAGE_RECORD_BYTES);
});

test('what a page may ask the PC for', () => {
  assert.ok(isWebPageRequest(request));
  assert.ok(isWebPageRequest({ ...request, path: `/${'a'.repeat(8191)}` }));
  for (const change of [
    { method: 'CONNECT' },
    { method: 'TRACE' },
    { method: 'get' },
    { method: 'A'.repeat(17) },
    { path: `/${'a'.repeat(8192)}` },
    { path: 'http://localhost:5174/' },
    { path: '/a b' },
    { path: '/a#b' },
    { path: '/é' },
    { path: undefined },
    { headers: Array(201).fill(['a', 'b']) },
    { length: -1 },
    { referer: 'x' },
    { cookie: undefined },
    { cookie: 'a=\n' },
    { dest: 'Script' },
    { mode: 'a b' },
    { headers: [['a b', '']] },
    { headers: [['', '']] },
    { headers: [['a', '\u0100']] },
    { headers: [['a', '\r']] },
    { headers: [['a', '\ud800']] },
  ])
    assert.equal(isWebPageRequest({ ...request, ...change }), false, JSON.stringify(change).slice(0, 60));
  assert.ok(isWebPageSocket({ path: '/', protocols: Array(16).fill('p'.repeat(128)), cookie: '' }));
  assert.equal(isWebPageSocket({ path: '/', protocols: Array(17).fill('p'), cookie: '' }), false);
  for (const protocol of ['p'.repeat(129), '', 'a b', 'a,b', 'é', '\u0001', 1])
    assert.equal(isWebPageSocket({ path: '/', protocols: [protocol], cookie: '' }), false, String(protocol));
});

test('the addresses that open as a page', () => {
  assert.deepEqual(readWebPageUrl('http://localhost:5173/a?b#c'), { address: 'http://localhost:5173', path: '/a?b#c' });
  assert.deepEqual(readWebPageUrl('http://127.0.0.1'), { address: 'http://127.0.0.1', path: '/' });
  assert.deepEqual(readWebPageUrl('http://[::1]:3000/'), { address: 'http://[::1]:3000', path: '/' });
  for (const url of [
    'https://localhost:5173/',
    'ws://localhost:5173/',
    'http://0.0.0.0:5173/',
    'http://app.localhost:5173/',
    'http://localhost.evil:5173/',
    'http://me@localhost:5173/',
    'http://localhost:0/',
    `http://localhost/${'a'.repeat(8192)}`,
    'about:blank',
    '',
  ])
    assert.equal(readWebPageUrl(url), null, url.slice(0, 60));
});

test('a close says only what a socket may say, and cuts its reason inside no character', () => {
  assert.deepEqual(webPageSocketClose('w1', 4000, 'é'.repeat(80)), {
    type: 'web-page',
    op: 'socket-close',
    id: 'w1',
    code: 4000,
    reason: 'é'.repeat(61),
  });
  assert.equal(webPageSocketClose('w1', 1009, '').code, 1009);
  assert.equal(webPageSocketClose('w1', 4000, 'a\ud800b').reason, 'a\ufffdb', 'what no JSON reader refuses');
  for (const code of [1006, 0, 5000, 'x', undefined]) assert.equal(webPageSocketClose('w1', code, 'why').code, 1001);
  const open = webPageOpen('p1', 'http://localhost:1', {
    userAgent: 'é'.repeat(300),
    languages: ['ko-KR', 'ko', 'en'],
  });
  assert.equal(open.userAgent, 'é'.repeat(256));
  assert.equal(open.language, 'ko-KR,ko;q=0.9,en;q=0.8');
});
