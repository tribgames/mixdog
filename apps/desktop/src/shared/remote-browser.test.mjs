import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

import {
  normalizeBrowserCredentialId,
  normalizeBrowserHistoryQuery,
  normalizeBrowserImportRequest,
  normalizeRemoteBrowserControl,
  normalizeRemoteBrowserTabId,
  normalizeRemoteBrowserStreamOptions,
  remoteBrowserDriveViewport,
  remoteBrowserImagePoint,
} from './remote-browser.ts';

test('remote browser controls forward only the known fields of reload, pointer, wheel and composition-end', () => {
  const documentId = 'p2:17';
  assert.deepEqual(normalizeRemoteBrowserControl({ type: 'reload', extra: 1 }), { type: 'reload' });
  assert.deepEqual(
    normalizeRemoteBrowserControl({
      type: 'pointer',
      documentId,
      phase: 'mousePressed',
      x: 120.5,
      y: 44,
      button: 'left',
      buttons: 1,
      modifiers: 0,
      clickCount: 1,
      ignored: 'not forwarded',
    }),
    {
      type: 'pointer',
      documentId,
      phase: 'mousePressed',
      x: 120.5,
      y: 44,
      button: 'left',
      buttons: 1,
      modifiers: 0,
      clickCount: 1,
    }
  );
  assert.deepEqual(normalizeRemoteBrowserControl({ type: 'wheel', documentId, x: 1, y: 2, deltaX: 0, deltaY: -40 }), {
    type: 'wheel',
    documentId,
    x: 1,
    y: 2,
    deltaX: 0,
    deltaY: -40,
  });
  assert.deepEqual(normalizeRemoteBrowserControl({ type: 'composition-end', documentId, text: '' }), {
    type: 'composition-end',
    documentId,
    text: '',
  });
});

test('remote browser text, key and composition controls need a valid document id', () => {
  const documentId = 'p2:17';
  for (const command of [
    { type: 'text', text: 'hello' },
    { type: 'key', key: 'Backspace' },
    { type: 'composition', text: 'ab', selectionStart: 1, selectionEnd: 2 },
  ]) {
    assert.deepEqual(normalizeRemoteBrowserControl({ ...command, documentId }), { ...command, documentId });
    for (const bad of [undefined, '', 'p0:1', 'p2', 'p2:17\n', 17, null, `p2:${'1'.repeat(64)}`]) {
      assert.throws(() => normalizeRemoteBrowserControl({ ...command, documentId: bad }), /document id is invalid/);
    }
  }
});

test('a typed control names the field of its secret by the number the host gave it, or by none', () => {
  const typed = { type: 'text', documentId: 'p2:17', text: 'hello' };
  for (const secretField of ['', '12']) {
    assert.deepEqual(normalizeRemoteBrowserControl({ ...typed, secretField }), { ...typed, secretField });
  }
  assert.equal('secretField' in normalizeRemoteBrowserControl({ ...typed, secretField: undefined }), false);
  for (const secretField of ['main.7.1', '1'.repeat(17), 12, null]) {
    assert.throws(() => normalizeRemoteBrowserControl({ ...typed, secretField }), /secret field is invalid/);
  }
});

test('remote browser text and key controls are length-bounded', () => {
  const documentId = 'p2:17';
  assert.throws(
    () => normalizeRemoteBrowserControl({ type: 'text', documentId, text: 'x'.repeat(2_001) }),
    /text is invalid/
  );
  assert.throws(
    () => normalizeRemoteBrowserControl({ type: 'key', documentId, key: 'k'.repeat(65) }),
    /key is invalid/
  );
});

test('remote browser pointer controls reject out-of-range fields', () => {
  const documentId = 'p2:17';
  for (const bad of [
    { x: -1, y: 0 },
    { x: Number.NaN, y: 0 },
    { x: 0, y: 100_001 },
    { phase: 'mouseDragged' },
    { button: 'back' },
    { clickCount: 4 },
  ]) {
    assert.throws(() =>
      normalizeRemoteBrowserControl({
        type: 'pointer',
        documentId,
        phase: 'mouseMoved',
        x: 0,
        y: 0,
        button: 'none',
        buttons: 0,
        modifiers: 0,
        clickCount: 0,
        ...bad,
      })
    );
  }
});

test('remote browser wheel controls reject an out-of-range delta', () => {
  assert.throws(
    () => normalizeRemoteBrowserControl({ type: 'wheel', documentId: 'p2:17', x: 0, y: 0, deltaX: 0, deltaY: 20_001 }),
    /deltaY is invalid/
  );
});

test('remote browser controls reject an unknown control type', () => {
  assert.throws(
    () => normalizeRemoteBrowserControl({ type: 'evaluate', script: 'document.cookie' }),
    /unknown remote browser control/
  );
});

test("a dialog answer is admitted for the shown document only, bounded like the pane's", () => {
  const documentId = 'p2:17';
  assert.deepEqual(
    normalizeRemoteBrowserControl({ type: 'answer-dialog', documentId, requestId: 'leave_3', accept: true, extra: 1 }),
    { type: 'answer-dialog', documentId, requestId: 'leave_3', accept: true, promptText: undefined }
  );
  assert.deepEqual(
    normalizeRemoteBrowserControl({
      type: 'answer-dialog',
      documentId,
      requestId: 'prompt_1',
      accept: true,
      promptText: 'name',
      keepDefault: true,
    }),
    { type: 'answer-dialog', documentId, requestId: 'prompt_1', accept: true, promptText: 'name', keepDefault: true }
  );
  for (const bad of [
    { documentId: undefined },
    { requestId: '' },
    { accept: 'yes' },
    { promptText: 'x'.repeat(2_001) },
  ]) {
    assert.throws(() =>
      normalizeRemoteBrowserControl({ type: 'answer-dialog', documentId, requestId: 'leave_3', accept: false, ...bad })
    );
  }
});

test("a choice in a page's list is admitted with its list and a whole index, or null", () => {
  const choice = { type: 'choose-option', documentId: 'p2:17', requestId: 'list_1', index: 3 };
  assert.deepEqual(normalizeRemoteBrowserControl({ ...choice, extra: 1 }), choice);
  assert.equal(normalizeRemoteBrowserControl({ ...choice, index: null }).index, null);
  for (const bad of [{ index: -1 }, { index: 1.5 }, { index: '1' }, { index: undefined }]) {
    assert.throws(() => normalizeRemoteBrowserControl({ ...choice, ...bad }), /Browser index is invalid/);
  }
  assert.throws(() => normalizeRemoteBrowserControl({ ...choice, requestId: '' }), /Browser requestId is invalid/);
});

test('a viewport control carries only a bounded integer size and device scale', () => {
  assert.deepEqual(
    normalizeRemoteBrowserControl({ type: 'viewport', width: 390, height: 780, deviceScaleFactor: 2.625, extra: 1 }),
    { type: 'viewport', width: 390, height: 780, deviceScaleFactor: 2.625 }
  );
  for (const bad of [
    { width: 390.5, height: 780, deviceScaleFactor: 3 },
    { width: 199, height: 780, deviceScaleFactor: 3 },
    { width: 390, height: 3_841, deviceScaleFactor: 3 },
    { width: '390', height: 780, deviceScaleFactor: 3 },
    { height: 780, deviceScaleFactor: 3 },
  ]) {
    assert.throws(() => normalizeRemoteBrowserControl({ type: 'viewport', ...bad }), /viewport size is invalid/);
  }
  for (const deviceScaleFactor of [0.4, 4.1, Number.NaN, '3', undefined]) {
    assert.throws(
      () => normalizeRemoteBrowserControl({ type: 'viewport', width: 390, height: 780, deviceScaleFactor }),
      /viewport scale is invalid/
    );
  }
});

test('the phone asks for its content box, held inside the emulation bounds', () => {
  assert.deepEqual(remoteBrowserDriveViewport({ width: 390.4, height: 700.6 }, 3), {
    width: 390,
    height: 701,
    deviceScaleFactor: 3,
  });
  assert.deepEqual(remoteBrowserDriveViewport({ width: 120, height: 5_000 }, 9), {
    width: 200,
    height: 3_840,
    deviceScaleFactor: 4,
  });
  assert.equal(remoteBrowserDriveViewport({ width: 0, height: 700 }, 2), null);
  assert.equal(remoteBrowserDriveViewport(undefined, 2), null);
  assert.equal(remoteBrowserDriveViewport({ width: 400, height: 700 }, Number.NaN).deviceScaleFactor, 1);
  const viewport = remoteBrowserDriveViewport({ width: 412, height: 800 }, 2.625);
  assert.deepEqual(normalizeRemoteBrowserControl({ type: 'viewport', ...viewport }), { type: 'viewport', ...viewport });
});

test('tab controls: new-tab, select-tab and close-tab are accepted, bad tab ids refused', () => {
  assert.deepEqual(normalizeRemoteBrowserControl({ type: 'new-tab', extra: 1 }), { type: 'new-tab' });
  assert.deepEqual(normalizeRemoteBrowserControl({ type: 'select-tab', tabId: 'p3', x: 1 }), {
    type: 'select-tab',
    tabId: 'p3',
  });
  assert.deepEqual(normalizeRemoteBrowserControl({ type: 'close-tab', tabId: 'p12' }), {
    type: 'close-tab',
    tabId: 'p12',
  });
  // `follow` is the local pane's own marker; a paired client cannot send it.
  assert.deepEqual(normalizeRemoteBrowserControl({ type: 'select-tab', tabId: 'p3', follow: 'resume' }), {
    type: 'select-tab',
    tabId: 'p3',
  });
  assert.deepEqual(normalizeRemoteBrowserControl({ type: 'select-tab', tabId: 'p3', follow: 'agent' }), {
    type: 'select-tab',
    tabId: 'p3',
  });
  for (const type of ['select-tab', 'close-tab']) {
    for (const tabId of [undefined, 3, '', 'main-browser-a', 'p', 'p1x', 'x1', `p${'1'.repeat(80)}`]) {
      assert.throws(() => normalizeRemoteBrowserControl({ type, tabId }), TypeError, `${type} ${String(tabId)}`);
    }
  }
});

test('stream options are bounded and rounded', () => {
  assert.deepEqual(normalizeRemoteBrowserStreamOptions({ maxWidth: 800.4, maxHeight: 600 }), {
    maxWidth: 800,
    maxHeight: 600,
  });
  for (const bad of [
    null,
    {},
    { maxWidth: 10, maxHeight: 600 },
    { maxWidth: 800, maxHeight: 5_000 },
    { maxWidth: '800', maxHeight: 600 },
  ]) {
    assert.throws(() => normalizeRemoteBrowserStreamOptions(bad), /stream max/);
  }
  const fit = { width: 411, height: 782, deviceScaleFactor: 2.625 };
  assert.deepEqual(normalizeRemoteBrowserStreamOptions({ maxWidth: 1080, maxHeight: 2100, fit, extra: 1 }), {
    maxWidth: 1080,
    maxHeight: 2100,
    fit,
  });
  assert.deepEqual(normalizeRemoteBrowserStreamOptions({ maxWidth: 1080, maxHeight: 2100, fit: null }), {
    maxWidth: 1080,
    maxHeight: 2100,
    fit: null,
  });
  for (const bad of ['once', 1, { ...fit, width: 100 }, { ...fit, height: 411.5 }, { ...fit, deviceScaleFactor: 9 }]) {
    assert.throws(
      () => normalizeRemoteBrowserStreamOptions({ maxWidth: 1080, maxHeight: 2100, fit: bad }),
      /stream fit|viewport/
    );
  }
});

test('remote browser taps map through contain sizing and ignore letterbox space', () => {
  assert.deepEqual(
    remoteBrowserImagePoint(
      { left: 0, top: 0, width: 400, height: 400 },
      { width: 800, height: 400 },
      { x: 200, y: 200 }
    ),
    { x: 400, y: 200 }
  );
  assert.equal(
    remoteBrowserImagePoint(
      { left: 0, top: 0, width: 400, height: 400 },
      { width: 800, height: 400 },
      { x: 200, y: 50 }
    ),
    null
  );
});

// The host's own argument table (main/host/browser-command.ts REMOTE_ACTIONS and its `input` branch), with
// the two checks that live in modules this test cannot load (requiredSessionId, normalizeRemoteTabUrl).
function hostRefusal(action, input) {
  const { session_id: session, ...fields } = input ?? {};
  const sessionId = () => {
    if (typeof session !== 'string') throw new TypeError('session id must be a string.');
    const id = session.trim();
    if (!id || id.length > 256 || !/^[A-Za-z0-9_-]+$/u.test(id)) throw new TypeError('session id is invalid.');
  };
  try {
    if (action === 'input') normalizeRemoteBrowserControl(fields);
    else if (action === 'history') normalizeBrowserHistoryQuery(fields.query);
    else if (action === 'tabOpen') {
      if (typeof fields.url !== 'string' || fields.url.length < 1 || fields.url.length > 4_096) {
        throw new TypeError('remote browser url is invalid.');
      }
    } else if (action === 'release') normalizeRemoteBrowserTabId(fields.id);
    else if (action === 'credentialSuggestions') sessionId();
    else if (action === 'credentialFill') {
      sessionId();
      normalizeBrowserCredentialId(fields.credentialId);
    } else if (action === 'importStart') normalizeBrowserImportRequest(fields);
    return null;
  } catch (error) {
    return error.message;
  }
}

// fixtures/remote-browser.json: two rows per (action, refusal text) of the corpus the core's browser_validate tests read.
test('the UI action corpus is refused with the same text the core gives', () => {
  const corpus = JSON.parse(readFileSync(new URL('./fixtures/remote-browser.json', import.meta.url), 'utf8'));
  assert.ok(corpus.rows.length > 50);
  for (const row of corpus.rows) {
    assert.equal(hostRefusal(row.action, row.input), row.error, JSON.stringify(row));
  }
});
