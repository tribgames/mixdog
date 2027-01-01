import assert from 'node:assert/strict';
import test from 'node:test';

import {
  browserApprovalDecision,
  browserApprovalPrompt,
  subscribeBrowserApprovals,
} from './browser-approval-protocol.ts';

function fakeClient(pending = []) {
  const listeners = new Set();
  const responses = [];
  return {
    responses,
    emit: (event) => {
      for (const l of listeners) l(event);
    },
    listeners,
    failRespond: false,
    pendingServerRequests: () => pending,
    on(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    respond(id, answer) {
      if (this.failRespond) throw new Error('connectionLost');
      responses.push({ id, answer });
    },
  };
}

const browserRequest = (id, request = {}) => ({
  id,
  method: 'item/browser/requestApproval',
  params: { threadId: 't1', surfaceThreadId: 't0', action: 'submit', request, requestedAt: 1, order: 0 },
});

test('choices map to tool approval decisions', () => {
  assert.deepEqual(browserApprovalDecision('once'), { approved: true, remember: 'once' });
  assert.deepEqual(browserApprovalDecision('session'), { approved: true, remember: 'session' });
  assert.deepEqual(browserApprovalDecision('always'), { approved: true, remember: 'always' });
  assert.deepEqual(browserApprovalDecision('deny'), { approved: false });
  assert.deepEqual(browserApprovalDecision('deny', 'no'), { approved: false, reason: 'no' });
});

test('the prompt keeps the card fields and takes the ids from the envelope', () => {
  const prompt = browserApprovalPrompt('a1', {
    action: 'upload',
    threadId: 't1',
    surfaceThreadId: 't0',
    request: {
      url: 'https://x.test/p',
      requester: 'Lead',
      target: 'Upload files',
      steps: [{ verb: 'upload', label: 'Attach', fallback: 'field' }],
      details: '1. upload ref=p1-s1-e1',
      paths: ['/a'],
      files: [{ name: 'f', path: '/a/f', size: 3, outside: true }],
      remember: { kinds: ['upload'], session: true },
      payment: true,
    },
  });
  assert.equal(prompt.id, 'a1');
  assert.equal(prompt.sessionId, 't1');
  assert.equal(prompt.surfaceSessionId, 't0');
  assert.equal(prompt.action, 'upload');
  assert.deepEqual(prompt.steps, [{ verb: 'upload', label: 'Attach', fallback: 'field' }]);
  assert.equal(prompt.details, '1. upload ref=p1-s1-e1');
  assert.deepEqual(prompt.remember, { kinds: ['upload'], session: true });
  assert.equal(prompt.files[0].outside, true);
  assert.equal(prompt.payment, true);
  const bare = browserApprovalPrompt('a2', { action: 'post', threadId: 't1', request: null });
  assert.equal(bare.remember, null);
  assert.deepEqual(bare.paths, []);
  assert.equal('surfaceSessionId' in bare, false);
});

test('a raised card shows and its answer reaches the core', () => {
  const client = fakeClient([browserRequest('held')]);
  const seen = [];
  subscribeBrowserApprovals(client, (prompt, answer) => seen.push({ prompt, answer }));
  client.emit({ type: 'serverRequest', request: browserRequest('r1', { url: 'u' }) });
  client.emit({ type: 'serverRequest', request: { id: 'other', method: 'item/tool/requestApproval', params: {} } });
  assert.deepEqual(
    seen.map((s) => s.prompt.id),
    ['held', 'r1']
  );
  assert.equal(seen[1].answer('deny', 'because'), true);
  assert.deepEqual(client.responses, [{ id: 'r1', answer: { result: { approved: false, reason: 'because' } } }]);
});

test('an answer that cannot leave reports false', () => {
  const client = fakeClient();
  const seen = [];
  subscribeBrowserApprovals(client, (_prompt, answer) => seen.push(answer));
  client.emit({ type: 'serverRequest', request: browserRequest('r1') });
  client.failRespond = true;
  const original = console.error;
  console.error = () => undefined;
  try {
    assert.equal(seen[0]('once'), false);
  } finally {
    console.error = original;
  }
});

test('the core resolving a request elsewhere closes its card; stopping closes the rest', () => {
  const client = fakeClient();
  const closed = [];
  const stop = subscribeBrowserApprovals(
    client,
    () => undefined,
    (id) => closed.push(id)
  );
  client.emit({ type: 'serverRequest', request: browserRequest('r1') });
  client.emit({ type: 'serverRequest', request: browserRequest('r2') });
  client.emit({ type: 'serverRequestResolved', params: { threadId: 't1', requestId: 'r1', resolution: {} } });
  client.emit({ type: 'serverRequestResolved', params: { threadId: 't1', requestId: 'zzz', resolution: {} } });
  assert.deepEqual(closed, ['r1']);
  stop();
  assert.deepEqual(closed, ['r1', 'r2']);
  assert.equal(client.listeners.size, 0);
});

test('a dropped connection closes the cards; the core offers them again after the reconnect', () => {
  const client = fakeClient();
  const opened = [];
  const closed = [];
  subscribeBrowserApprovals(
    client,
    (prompt) => opened.push(prompt.id),
    (id) => closed.push(id)
  );
  client.emit({ type: 'serverRequest', request: browserRequest('r1') });
  client.emit({ type: 'status', status: { state: 'reconnecting', attempt: 0 } });
  assert.deepEqual(closed, ['r1']);
  client.emit({ type: 'status', status: { state: 'ready', serverInstanceId: 's' } });
  client.emit({ type: 'serverRequest', request: browserRequest('r1') });
  assert.deepEqual(opened, ['r1', 'r1']);
  assert.deepEqual(closed, ['r1']);
});

test('browserApprovalPrompt forwards page metadata, snapshot, formFields, and upload thumbnails while rejecting unsafe image URLs', () => {
  const favicon = 'data:image/png;base64,iVBORw0KGgo=';
  const thumb = 'data:image/jpeg;base64,/9j/4AAQ';
  const snapshot = {
    dataUrl: 'data:image/jpeg;base64,/9j/4AAQ',
    width: 640,
    height: 360,
    targetBox: { x: 80, y: 100, width: 160, height: 40 },
  };
  const prompt = browserApprovalPrompt('m1', {
    action: 'upload',
    threadId: 't1',
    request: {
      url: 'https://shop.example.com/upload',
      pageTitle: '  Upload Receipt  ',
      favicon,
      snapshot,
      formFields: [
        { label: 'Note', value: 'Invoice' },
        { label: 'PIN', value: '••••', masked: true },
        { label: 'Empty', value: '' },
        // The text being sent travels as a row the 1.5.10 page draws too.
        { label: '', value: 'first line\n\nsecond line', sentText: true },
      ],
      files: [
        { name: 'receipt.png', path: '/a/receipt.png', size: 1200, outside: false, thumbnail: thumb },
        { name: 'notes.txt', path: '/a/notes.txt', size: 42, outside: false, thumbnail: 'https://evil.test/x.png' },
      ],
    },
  });
  assert.equal(prompt.pageTitle, 'Upload Receipt');
  assert.equal(prompt.favicon, favicon);
  assert.deepEqual(prompt.snapshot, snapshot);
  assert.deepEqual(prompt.formFields, [
    { label: 'Note', value: 'Invoice' },
    { label: 'PIN', value: '••••', masked: true },
  ]);
  assert.equal(prompt.sendText, 'first line\n\nsecond line');
  assert.equal(prompt.files[0].thumbnail, thumb);
  assert.equal('thumbnail' in prompt.files[1], false);

  const unsafe = browserApprovalPrompt('m2', {
    action: 'submit',
    threadId: 't1',
    request: {
      url: 'https://shop.example.com/pay',
      favicon: 'https://evil.test/favicon.ico',
      snapshot: { dataUrl: 'javascript:alert(1)', width: 640, height: 360 },
    },
  });
  assert.equal('favicon' in unsafe, false);
  assert.equal('snapshot' in unsafe, false);
  assert.equal('sendText' in unsafe, false, 'an older core sends none');
});
