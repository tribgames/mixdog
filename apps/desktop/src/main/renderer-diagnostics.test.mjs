import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';

import { createDesktopDiagnostics } from './desktop-diagnostics.ts';
import {
  interfaceStaysHung,
  normalizeRendererComposerActionDiagnostic,
  normalizeRendererDiagnostic,
  normalizeRendererFollowReleaseDiagnostic,
  normalizeRendererFollowRearmDiagnostic,
  normalizeRendererScrollJumpDiagnostic,
  normalizeRendererWhatsNewDiagnostic,
  rendererRecoveryDecision,
} from './renderer-recovery.ts';

test('a transcript scroll jump is recorded with both places, the list events before it and the rows in view', () => {
  const place = { scrollTop: 840.4, scrollHeight: 4000, clientHeight: 800, anchorKey: 's1:h4', anchorOffset: 12.6 };
  const events = Array.from({ length: 14 }, (_, at) => ({ at, kind: 'row-height', key: `s1:h${at}`, a: 40, b: 120 }));
  const record = normalizeRendererScrollJumpDiagnostic({
    kind: 'scroll-jump',
    at: 1_700_000_000_000,
    session: 's1',
    delta: -400.2,
    following: false,
    before: place,
    after: { ...place, scrollTop: 1240.4, anchorKey: 's1:h6 <b>' },
    events,
    visible: ['s1:h6', 's1:h7'],
  });
  assert.equal(record.delta, -400);
  assert.deepEqual(record.before, {
    scrollTop: 840,
    scrollHeight: 4000,
    clientHeight: 800,
    anchorKey: 's1:h4',
    anchorOffset: 13,
  });
  assert.equal(record.after.anchorKey, 's1:h6b', 'free text is stripped from keys');
  assert.equal(record.events.length, 10, 'at most ten events');
  assert.deepEqual(record.visible, ['s1:h6', 's1:h7']);
  assert.equal(normalizeRendererScrollJumpDiagnostic({ kind: 'follow-rearm' }), null);
});

test('a renderer the system ended is reloaded, and one that keeps ending is offered a reload', () => {
  // out of memory, the OS ends the renderer: Electron reports it killed or evicted, not crashed
  for (const reason of ['killed', 'memory-eviction', 'oom', 'crashed']) {
    assert.equal(rendererRecoveryDecision([], reason, 1_000).action, 'reload', reason);
  }
  assert.equal(rendererRecoveryDecision([1_000, 2_000], 'killed', 3_000).action, 'prompt');
  // an interface that hangs on every load is ended every 45 s
  assert.equal(rendererRecoveryDecision([1_000, 46_000], 'crashed', 91_000).action, 'prompt');
  assert.equal(rendererRecoveryDecision([1_000, 46_000], 'crashed', 300_000).action, 'reload');
  assert.equal(rendererRecoveryDecision([], 'clean-exit', 1_000).action, 'none');
});

test('an interface reported as unresponsive is hung only when its own frame answers nothing for the whole wait', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  // a framed page is what does not answer: the interface runs the script at once
  assert.equal(await interfaceStaysHung(async () => 0), false);
  // the interface ended while it was asked
  assert.equal(await interfaceStaysHung(async () => Promise.reject(new Error('gone'))), false);
  assert.equal(
    await interfaceStaysHung(() => {
      throw new Error('disposed');
    }),
    false
  );

  // each question of a hung interface, and the turn in which the wait for it ran out
  const ask = () => {
    const asked = [];
    const verdict = interfaceStaysHung(() => new Promise((resolve) => asked.push(resolve)));
    const runOut = async () => {
      t.mock.timers.tick(15_000);
      await new Promise(setImmediate);
    };
    return { asked, verdict, runOut };
  };
  const late = ask();
  await late.runOut();
  assert.equal(late.asked.length, 2, 'a wait that ran out is asked again');
  late.asked[1](0);
  assert.equal(await late.verdict, false, 'an interface that came back is left alone');

  const hung = ask();
  await hung.runOut();
  await hung.runOut();
  assert.equal(await hung.verdict, true);
});

test('a composer Stop record keeps what the core answered', () => {
  const stop = {
    kind: 'composer-action',
    action: 'stop',
    turnBusy: true,
    queueCount: 0,
    draftLength: 0,
    composing: false,
    uptimeMs: 10,
  };
  assert.deepEqual(
    normalizeRendererComposerActionDiagnostic({
      ...stop,
      source: 'stop-button',
      stopOutcome: 'nothing',
      aborted: false,
      stopReason: 'idle',
    }),
    {
      action: 'stop',
      source: 'stop-button',
      turnBusy: true,
      queueCount: 0,
      draftLength: 0,
      composing: false,
      uptimeMs: 10,
      stopOutcome: 'nothing',
      aborted: false,
      stopReason: 'idle',
    }
  );
  const escaped = normalizeRendererComposerActionDiagnostic({ ...stop, source: 'escape', stopOutcome: 'bogus' });
  assert.equal(escaped.action, 'stop');
  assert.equal('stopOutcome' in escaped, false, 'an unknown outcome is dropped, the record kept');
});

test('a follow release is recorded with its reason and where the view stood', () => {
  assert.deepEqual(
    normalizeRendererFollowReleaseDiagnostic({
      kind: 'follow-release',
      reason: 'scroll',
      input: 'wheel',
      top: 1200.4,
      delta: -31.6,
      distance: 31.6,
      windowFocused: true,
      pageHidden: false,
      extra: 'dropped',
    }),
    { reason: 'scroll', input: 'wheel', top: 1200, delta: -32, distance: 32, windowFocused: true, pageHidden: false }
  );
  assert.equal(normalizeRendererFollowReleaseDiagnostic({ kind: 'follow-release', reason: '' }), null);
  assert.equal(normalizeRendererFollowReleaseDiagnostic({ kind: 'long-task' }), null);
});

test('a follow re-arm is recorded with its reason and where the view stood', () => {
  assert.deepEqual(
    normalizeRendererFollowRearmDiagnostic({ kind: 'follow-rearm', reason: 'scroll', top: 1800.6, distance: 149.4 }),
    { reason: 'scroll', top: 1801, distance: 149 }
  );
  assert.equal(normalizeRendererFollowRearmDiagnostic({ kind: 'follow-rearm', reason: '' }), null);
  assert.equal(normalizeRendererFollowRearmDiagnostic({ kind: 'follow-release', reason: 'wheel' }), null);
});

test("what's-new diagnostics keep a bounded event record and reject unknown events", () => {
  assert.deepEqual(
    normalizeRendererWhatsNewDiagnostic({
      kind: 'whats-new',
      event: 'failed',
      version: '1.1.1',
      errorName: 'TypeError',
      message: 'a\nb',
    }),
    { step: 'failed', version: '1.1.1', errorName: 'TypeError', message: 'a b' }
  );
  assert.equal(normalizeRendererWhatsNewDiagnostic({ kind: 'whats-new', event: 'bogus', version: '1' }), null);
  assert.equal(normalizeRendererWhatsNewDiagnostic({ kind: 'long-task' }), null);
});

test("a what's-new record keeps its own event name in the diagnostics log", async () => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-whats-new-diag-'));
  try {
    const diagnostics = createDesktopDiagnostics(join(dir, 'desktop-diagnostics.jsonl'), {
      appVersion: '1.1.1',
      packaged: true,
    });
    diagnostics.write(
      'renderer-whats-new',
      normalizeRendererWhatsNewDiagnostic({ kind: 'whats-new', event: 'skipped', version: '1.1.1', reason: 'current' })
    );
    await diagnostics.flush();
    const line = JSON.parse(await readFile(diagnostics.filePath, 'utf8'));
    assert.equal(line.event, 'renderer-whats-new');
    assert.equal(line.step, 'skipped');
    assert.equal(line.reason, 'current');
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test('coalesced diagnostics bursts preserve all lines across rotation and respect existing file size', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-diag-rotate-'));
  const filePath = join(dir, 'nested', 'desktop-diagnostics.jsonl');
  try {
    const maxBytes = 4 * 1024;
    const diagnostics = createDesktopDiagnostics(filePath, { appVersion: '1.1.1', packaged: true }, { maxBytes });
    const payload = 'x'.repeat(600);
    // 10 synchronous burst writes (~7.5 KB total) must rotate cleanly without exceeding maxBytes in .1.
    for (let i = 0; i < 10; i += 1) diagnostics.write('burst', { seq: i, payload });
    await diagnostics.flush();

    const rotatedRaw = await readFile(`${filePath}.1`, 'utf8');
    const currentRaw = await readFile(filePath, 'utf8');
    assert.ok(Buffer.byteLength(rotatedRaw) <= maxBytes, 'rotated archive stays within maxBytes');
    assert.ok(Buffer.byteLength(currentRaw) <= maxBytes, 'active log stays within maxBytes');
    const parsed = [...rotatedRaw.trim().split('\n'), ...currentRaw.trim().split('\n')].map((line) => JSON.parse(line));
    assert.deepEqual(
      parsed.map((entry) => entry.seq),
      [0, 1, 2, 3, 4, 5, 6, 7, 8, 9],
      'every coalesced line is preserved in order across rotation'
    );

    // A fresh instance picks up the existing on-disk file size before rotating.
    const next = createDesktopDiagnostics(filePath, { appVersion: '1.1.1', packaged: true }, { maxBytes });
    for (let i = 10; i < 16; i += 1) next.write('burst', { seq: i, payload });
    await next.flush();
    const nextRotatedRaw = await readFile(`${filePath}.1`, 'utf8');
    const nextCurrentRaw = await readFile(filePath, 'utf8');
    assert.ok(Buffer.byteLength(nextRotatedRaw) <= maxBytes, 'subsequent rotation respects prior file size');
    assert.ok(
      nextCurrentRaw
        .trim()
        .split('\n')
        .some((line) => JSON.parse(line).seq === 15),
      'flush drains the final queued write'
    );
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test('transcript reads and tab changes fill a bounded log of their own and never push the boot lines out', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-diag-reads-'));
  const filePath = join(dir, 'desktop-diagnostics.jsonl');
  try {
    const maxBytes = 4 * 1024;
    const diagnostics = createDesktopDiagnostics(filePath, { appVersion: '1.1.1', packaged: true }, { maxBytes });
    diagnostics.write('desktop-start', { totalMs: 1 });
    const payload = 'x'.repeat(600);
    for (let seq = 0; seq < 40; seq += 1) {
      diagnostics.write(seq % 2 ? 'renderer-transcript-read' : 'renderer-view-observed', { seq, payload });
    }
    diagnostics.writeSync('will-quit');
    await diagnostics.flush();
    const events = (await readFile(filePath, 'utf8'))
      .trim()
      .split('\n')
      .map((line) => JSON.parse(line).event);
    assert.deepEqual(events, ['desktop-start', 'will-quit']);
    const reads = await readFile(diagnostics.readsFilePath, 'utf8');
    assert.equal(JSON.parse(reads.trim().split('\n').at(-1)).seq, 39, 'the queued reads are written on quit too');
    for (let seq = 40; seq < 60; seq += 1) diagnostics.write('renderer-transcript-read', { seq, payload });
    await diagnostics.flush();
    assert.ok(Buffer.byteLength(await readFile(diagnostics.readsFilePath, 'utf8')) <= maxBytes);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test('writeSync lands queued lines and its own before returning, so a force-killed quit keeps them', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-diag-sync-'));
  const filePath = join(dir, 'nested', 'desktop-diagnostics.jsonl');
  try {
    const diagnostics = createDesktopDiagnostics(filePath, { appVersion: '1.1.1', packaged: true });
    diagnostics.write('window-closed', { seq: 0 });
    diagnostics.writeSync('will-quit', { seq: 1 });
    const seqs = () =>
      readFileSync(filePath, 'utf8')
        .trim()
        .split('\n')
        .map((line) => JSON.parse(line).seq);
    assert.deepEqual(seqs(), [0, 1], 'nothing awaited: both lines are on disk in order');
    diagnostics.write('later', { seq: 2 });
    await diagnostics.flush();
    assert.deepEqual(seqs(), [0, 1, 2], 'the async queue keeps working after a sync write, without duplicates');
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test('external removal of active diagnostics log before rotation preserves .1 and writes new events', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-diag-ext-rm-'));
  const filePath = join(dir, 'desktop-diagnostics.jsonl');
  try {
    const maxBytes = 4 * 1024;
    const diagnostics = createDesktopDiagnostics(filePath, { appVersion: '1.1.1', packaged: true }, { maxBytes });
    const payload = 'y'.repeat(600);
    // Write enough lines to create .1 and fill the active log close to maxBytes.
    for (let i = 0; i < 10; i += 1) diagnostics.write('initial', { seq: i, payload });
    await diagnostics.flush();

    const archiveBefore = await readFile(`${filePath}.1`, 'utf8');
    assert.ok(archiveBefore.length > 0, 'rotated archive exists before external removal');

    // Externally delete only the active log while cached currentBytes still thinks it is near maxBytes.
    await rm(filePath);

    // Queue a burst whose cached total would exceed maxBytes; rotation must re-stat and preserve .1.
    for (let i = 10; i < 15; i += 1) diagnostics.write('after-rm', { seq: i, payload });
    await diagnostics.flush();

    const archiveAfter = await readFile(`${filePath}.1`, 'utf8');
    assert.equal(archiveAfter, archiveBefore, '.1 archive is preserved when active log was externally removed');
    const activeLines = (await readFile(filePath, 'utf8'))
      .trim()
      .split('\n')
      .map((line) => JSON.parse(line));
    assert.deepEqual(
      activeLines.map((entry) => entry.seq),
      [10, 11, 12, 13, 14],
      'all new events are written cleanly after external removal'
    );
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test('a notice keeps the sentence the user saw', () => {
  const details = normalizeRendererDiagnostic({
    phase: 'notice',
    errorName: 'BridgeError',
    fingerprint: 'a1b2c3d4',
    message: 'Mixdog session request timed out: invokeCapability.',
  });
  assert.equal(details.phase, 'notice');
  assert.equal(details.message, 'Mixdog session request timed out: invokeCapability.');
  assert.equal(details.fingerprint, 'a1b2c3d4');
});

test('notice text is collapsed and bounded', () => {
  const details = normalizeRendererDiagnostic({
    phase: 'console',
    errorName: 'ConsoleError',
    fingerprint: '00ff00ff',
    message: `line one\n\tline\u0000two ${'x'.repeat(400)}`,
  });
  // biome-ignore lint/suspicious/noControlCharactersInRegex: asserts the NUL in the input was stripped
  assert.ok(!/[\n\t\u0000]/.test(String(details.message)));
  assert.ok(String(details.message).startsWith('line one line two '));
  assert.equal(String(details.message).length, 300);
});

test('a crash report carries no free text', () => {
  const details = normalizeRendererDiagnostic({
    phase: 'boundary',
    errorName: 'TypeError',
    fingerprint: 'deadbeef',
    message: 'user@example.com opened C:\\Secret\\file.txt',
  });
  assert.equal(details.message, undefined);
});

test('an unknown phase collapses instead of passing through', () => {
  const details = normalizeRendererDiagnostic({
    phase: 'made-up',
    errorName: 'Whatever',
    fingerprint: 'zzzz',
    message: 'should not be recorded',
  });
  assert.equal(details.phase, 'unknown');
  assert.equal(details.message, undefined);
  assert.equal(details.fingerprint, '00000000');
});

test('a boundary failure keeps its stack frames, component stack and selected conversation; an entry that is not a frame is left out whole', () => {
  const details = normalizeRendererDiagnostic({
    phase: 'boundary',
    errorName: 'RangeError',
    fingerprint: '713bee18',
    stack: [
      'Le@react-vendor-C.js:8:1234',
      'x C:\\Users\\a\\secret.txt',
      '/Users/alice/secret-project',
      '<anonymous>@C:/Users/alice/x.js:1:2',
    ],
    componentStack: ['MarkdownBody@MarkdownBody-CL.js:6:77', 'section', 'at Users alice'],
    sessionId: 'sess_desktop_02f53a65',
  });
  assert.deepEqual(details.stack, ['Le@react-vendor-C.js:8:1234']);
  assert.deepEqual(details.componentStack, ['MarkdownBody@MarkdownBody-CL.js:6:77', 'section']);
  assert.equal(details.sessionId, 'sess_desktop_02f53a65');
});
