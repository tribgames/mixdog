import assert from 'node:assert/strict';
import test from 'node:test';

import {
  requiredGitBranchName,
  requiredModelSelection,
  requiredNewTaskDraft,
  requiredConversationNotificationSetting,
  requiredNotificationDeviceId,
  requiredNotificationPreferencesPatch,
  requiredNotificationTarget,
} from './ipc-validation.ts';
import { requiredDesktopCapabilityReadRequests, requiredDesktopCapabilityRequest } from './ipc-capability-request.ts';

test('a notification preferences patch keeps only known fields with valid values', () => {
  const patch = {
    scope: 'bots',
    events: { error: true },
    automaticRuns: false,
    quietHours: { enabled: true, start: '23:30', end: '07:00', days: 'weekdays', allowWaiting: true },
    holdWhileDesktopActive: true,
    taskbarFlash: false,
  };
  assert.deepEqual(requiredNotificationPreferencesPatch(patch), patch);
  assert.deepEqual(requiredNotificationPreferencesPatch({}), {});
  for (const bad of [
    null,
    [],
    { scope: 'some' },
    { events: { mentions: true } },
    { events: { error: 'yes' } },
    { quietHours: { start: '24:00' } },
    { quietHours: { end: '7:00' } },
    { quietHours: { days: 'sundays' } },
    { quietHours: { snooze: true } },
    { automaticRuns: 1 },
    { volume: 3 },
  ]) {
    assert.throws(() => requiredNotificationPreferencesPatch(bad), TypeError, JSON.stringify(bad));
  }
});

test('a conversation override names a session, bot or room and a mute end in epoch ms or none', () => {
  assert.deepEqual(requiredNotificationTarget({ kind: 'room', id: 'r1' }), { kind: 'room', id: 'r1' });
  for (const bad of [{ kind: 'bot', id: 'x' }, { kind: 'agent', id: '' }, { kind: 'agent', id: 'a/b' }, null]) {
    assert.throws(() => requiredNotificationTarget(bad), TypeError);
  }
  assert.deepEqual(requiredConversationNotificationSetting({ mode: 'always' }), { mode: 'always' });
  assert.deepEqual(requiredConversationNotificationSetting({ mode: 'inherit' }), { mode: 'inherit' });
  assert.deepEqual(requiredConversationNotificationSetting({ mode: 'muted', until: null }), {
    mode: 'muted',
    until: null,
  });
  assert.deepEqual(requiredConversationNotificationSetting({ mode: 'muted', until: 1_800_000_000_000 }), {
    mode: 'muted',
    until: 1_800_000_000_000,
  });
  for (const bad of [
    { mode: 'muted' },
    { mode: 'muted', until: -1 },
    { mode: 'muted', until: 1.5 },
    { mode: 'always', until: null },
    { mode: 'loud' },
  ]) {
    assert.throws(() => requiredConversationNotificationSetting(bad), TypeError, JSON.stringify(bad));
  }
  assert.equal(requiredNotificationDeviceId('pc'), 'pc');
  assert.throws(() => requiredNotificationDeviceId(''), TypeError);
});

test('immediate resume validates its addressed session and turn at the desktop boundary', () => {
  const request = { capability: 'retryFailedTurn', sessionId: 'sess_retry', args: ['sess_retry', 'turn:u1'] };
  assert.deepEqual(requiredDesktopCapabilityRequest(request), request);
  assert.throws(() => requiredDesktopCapabilityRequest({ ...request, args: [] }), TypeError);
  assert.throws(() => requiredDesktopCapabilityRequest({ ...request, args: ['sess_retry', ''] }), TypeError);
  assert.throws(() => requiredDesktopCapabilityRequest({ ...request, sessionId: 'sess_other' }), TypeError);
  assert.throws(
    () => requiredDesktopCapabilityRequest({ capability: 'retryFailedTurn', args: request.args }),
    TypeError
  );
});

test('a model route selection carries the per-route effortAuto boolean like fast', () => {
  const base = { provider: 'openai', model: 'gpt-test', effort: 'high', fast: true };
  assert.deepEqual(requiredModelSelection({ ...base, effortAuto: false }), { ...base, effortAuto: false });
  assert.deepEqual(requiredModelSelection({ ...base, effortAuto: true }), { ...base, effortAuto: true });
  assert.deepEqual(requiredModelSelection({ ...base, autoEffort: false }), { ...base, autoEffort: false });
  assert.deepEqual(requiredModelSelection(base), base);
  assert.throws(() => requiredModelSelection({ ...base, effortAuto: 'off' }), /effortAuto must be a boolean/);
  assert.throws(() => requiredModelSelection({ ...base, autoEffort: 'off' }), /autoEffort must be a boolean/);
});

test('a selection carries the Lead fallback chain: leaf selections only', () => {
  const base = { provider: 'openai', model: 'gpt-test', effort: 'high' };
  const chain = { ...base, fallbacks: [{ provider: 'anthropic', model: 'claude-test' }] };
  assert.deepEqual(requiredModelSelection(chain), chain);
  assert.deepEqual(requiredModelSelection({ ...base, fallbacks: [] }), { ...base, fallbacks: [] });
  assert.throws(() => requiredModelSelection({ ...base, fallbacks: 'x' }), /fallbacks must be an array/);
  assert.throws(
    () => requiredModelSelection({ ...base, fallbacks: [{ provider: 'a', model: 'b', fallbacks: [] }] }),
    /leaf selections/
  );
});

test('saveStarterGuideState passes only a well-formed guide state', () => {
  const save = (state) => requiredDesktopCapabilityRequest({ capability: 'saveStarterGuideState', args: [state] });
  assert.deepEqual(save({ closed: true, welcomed: true, visited: ['provider', 'remote'] }).args, [
    { closed: true, welcomed: true, visited: ['provider', 'remote'] },
  ]);
  for (const bad of [
    'junk',
    null,
    [],
    {},
    { closed: 1, welcomed: true, visited: [] },
    { closed: false, welcomed: false },
    { closed: false, welcomed: false, visited: ['nope'] },
    { closed: false, welcomed: false, visited: [7] },
    { closed: false, welcomed: false, visited: [], extra: true },
  ]) {
    assert.throws(() => save(bad), TypeError, JSON.stringify(bad));
  }
  assert.throws(() => requiredDesktopCapabilityRequest({ capability: 'saveStarterGuideState', args: [] }), TypeError);
});

test('the turn review bar reaches its diff with only a boolean refresh option', () => {
  for (const args of [
    [],
    [{}],
    [{ refresh: true }],
    [{ refresh: false, known: 'a'.repeat(32) }],
    [{ refresh: true, summary: true }],
    [{ refresh: true, summary: true, poll: 'background' }],
  ]) {
    assert.doesNotThrow(() => requiredDesktopCapabilityRequest({ capability: 'getTurnReviewDiff', args }));
  }
  for (const args of [
    [{ refresh: 'yes' }],
    [{ cwd: 'C:/' }],
    [{ known: 'not-a-tag' }],
    [{ summary: 'yes' }],
    [{ poll: 'foreground' }],
    [{ poll: true }],
    [null],
    [[]],
    [{ refresh: true }, {}],
  ]) {
    assert.throws(() => requiredDesktopCapabilityRequest({ capability: 'getTurnReviewDiff', args }), TypeError);
  }
});

test('the request log pages twice with the first page time pinned as asOf, and refuses a malformed asOf', () => {
  const read = (args) => requiredDesktopCapabilityRequest({ capability: 'getUsageRequests', args });
  const first = { view: 'hour', status: 'failed', limit: 50 };
  const generatedAt = Date.now() - 1000;
  assert.doesNotThrow(() => read([first]));
  assert.doesNotThrow(() => read([{ ...first, cursor: '1789:01ab', asOf: generatedAt }]));
  assert.doesNotThrow(() => read([{ ...first, cursor: '1788:02cd', asOf: generatedAt }]));
  // A remote runtime's clock may run ahead of this one: the runtime checks the future.
  assert.doesNotThrow(() => read([{ ...first, cursor: '1789:01ab', asOf: Date.now() + 60_000 }]));
  for (const asOf of [0, -1, Number.NaN, Number.POSITIVE_INFINITY, '1789', null]) {
    assert.throws(() => read([{ ...first, cursor: '1789:01ab', asOf }]), TypeError, String(asOf));
  }
});

test('Code Tidy status reads travel the read lane with no arguments', () => {
  for (const capability of ['getTidyEngineStatus', 'getTidyInstallStatus']) {
    assert.deepEqual(requiredDesktopCapabilityRequest({ capability }), { capability, args: [] });
    assert.deepEqual(requiredDesktopCapabilityReadRequests([{ capability, args: [] }]), [{ capability, args: [] }]);
    assert.throws(
      () => requiredDesktopCapabilityRequest({ capability, args: ['tidy'] }),
      /invalid number of arguments/
    );
  }
});

test('Media generation toggles but never installs, and its generator pin is a one-argument write', () => {
  assert.deepEqual(requiredDesktopCapabilityRequest({ capability: 'setBuiltinToolEnabled', args: ['media', false] }), {
    capability: 'setBuiltinToolEnabled',
    args: ['media', false],
  });
  assert.throws(
    () => requiredDesktopCapabilityRequest({ capability: 'installBuiltinFeature', args: ['media'] }),
    /installBuiltinFeature requires/
  );
  assert.doesNotThrow(() =>
    requiredDesktopCapabilityRequest({ capability: 'setMediaPin', args: [{ kind: 'image', lane: '' }] })
  );
});

test('developer settings travel the read lane and option writes require an id and boolean', () => {
  assert.deepEqual(requiredDesktopCapabilityReadRequests([{ capability: 'getDeveloperSettings' }]), [
    { capability: 'getDeveloperSettings', args: [] },
  ]);
  assert.throws(
    () => requiredDesktopCapabilityRequest({ capability: 'getDeveloperSettings', args: ['x'] }),
    /invalid number of arguments/
  );
  assert.deepEqual(
    requiredDesktopCapabilityRequest({ capability: 'setDeveloperOption', args: ['devProviders', true] }),
    {
      capability: 'setDeveloperOption',
      args: ['devProviders', true],
    }
  );
  assert.throws(
    () => requiredDesktopCapabilityRequest({ capability: 'setDeveloperOption', args: ['devProviders', 'on'] }),
    /requires a boolean value/
  );
  assert.throws(
    () => requiredDesktopCapabilityRequest({ capability: 'setDeveloperOption', args: ['  ', false] }),
    /developer option id is invalid/
  );
  assert.throws(
    () => requiredDesktopCapabilityRequest({ capability: 'setDeveloperOption', args: [7, false] }),
    /developer option id must be a string/
  );
  assert.throws(
    () => requiredDesktopCapabilityRequest({ capability: 'setDeveloperOption', args: ['devProviders'] }),
    /invalid number of arguments/
  );
});

test('orchestration modes cross the read/configure and new-task IPC boundaries', () => {
  assert.deepEqual(requiredDesktopCapabilityReadRequests([{ capability: 'getOrchestrationMode' }]), [
    { capability: 'getOrchestrationMode', args: [] },
  ]);
  for (const orchestrationMode of ['none', 'focused', 'balanced', 'swarm']) {
    assert.deepEqual(
      requiredDesktopCapabilityRequest({ capability: 'setOrchestrationMode', args: [orchestrationMode] }),
      { capability: 'setOrchestrationMode', args: [orchestrationMode] }
    );
    assert.deepEqual(requiredNewTaskDraft({ workflowId: 'default', orchestrationMode }), {
      workflowId: 'default',
      orchestrationMode,
    });
  }
  assert.throws(() => requiredNewTaskDraft({ orchestrationMode: 'invalid' }), /orchestrationMode is invalid/);
});

test('git branch validation trims surrounding whitespace without weakening rejection rules', () => {
  assert.equal(requiredGitBranchName('\t feature/topic \n'), 'feature/topic');
  assert.equal(requiredGitBranchName(` ${'x'.repeat(512)} `), 'x'.repeat(512));
  assert.throws(() => requiredGitBranchName(null), { name: 'TypeError', message: 'git branch must be a string.' });
  for (const value of [' \t\n', 'x'.repeat(513), ' -main ', 'fea\0ture', 'fea\nture', 'fea\rture']) {
    assert.throws(() => requiredGitBranchName(value), { name: 'TypeError', message: 'git branch is invalid.' });
  }
});

test('save-as sources accept only http(s) and data URLs', async () => {
  const { requiredSaveSource, requiredAttachmentFile, sanitizedFileName } = await import('./ipc-validation.ts');
  assert.equal(requiredSaveSource('https://example.com/a.txt').kind, 'http');
  assert.equal(requiredSaveSource('data:text/plain;base64,aGk=').bytes.toString(), 'hi');
  assert.equal(requiredSaveSource('data:text/plain,h%20i').bytes.toString(), 'h i');
  for (const bad of ['file:///etc/passwd', 'javascript:alert(1)', 'ftp://x/y', '', 'nope', 5]) {
    assert.throws(() => requiredSaveSource(bad), TypeError);
  }
  assert.equal(sanitizedFileName('a/b\\c:d.txt'), 'a-b-c-d.txt');
  assert.equal(sanitizedFileName(''), 'download');
  const pdf = requiredAttachmentFile('data:application/pdf;base64,aGk=', 'My Report.PDF');
  assert.equal(pdf.extension, 'pdf');
  assert.equal(pdf.baseName, 'My-Report');
  assert.equal(requiredAttachmentFile('data:application/pdf;base64,aGk=', 'noext').extension, 'pdf');
  // Text-kind attachments off the allowlist open as .txt.
  assert.equal(requiredAttachmentFile('data:text/html;base64,aGk=', 'x.html').extension, 'txt');
  assert.equal(requiredAttachmentFile('data:text/plain;base64,aGk=', 'run.bat').extension, 'txt');
  assert.equal(requiredAttachmentFile('data:text/x-python;base64,aGk=', 'a.py').extension, 'txt');
  assert.equal(requiredAttachmentFile('data:text/plain;base64,aGk=', 'notes.md').extension, 'md');
  assert.equal(
    requiredAttachmentFile(
      'data:application/vnd.openxmlformats-officedocument.wordprocessingml.document;base64,aGk=',
      'a.docx'
    ).extension,
    'docx'
  );
  for (const [mime, file, extension] of [
    ['application/x-hwp', 'form.hwp', 'hwp'],
    ['application/hwp+zip', 'form.HWPX', 'hwpx'],
    ['audio/aac', 'memo.aac', 'aac'],
    ['video/x-msvideo', 'clip.avi', 'avi'],
    ['video/3gpp', 'clip.3gp', '3gp'],
    ['audio/ogg', 'noext', 'ogg'],
    ['video/quicktime', 'noext', 'mov'],
  ]) {
    assert.equal(requiredAttachmentFile(`data:${mime};base64,aGk=`, file).extension, extension);
  }
  // Anything else off the allowlist is rejected.
  for (const [mime, file] of [
    ['application/octet-stream', 'x.cpl'],
    ['application/octet-stream', 'x.msc'],
    ['application/java-archive', 'x.jar'],
    ['application/octet-stream', 'x.py'],
    ['application/x-msdownload', 'x.exe'],
    ['application/octet-stream', 'noext'],
  ]) {
    assert.throws(() => requiredAttachmentFile(`data:${mime};base64,aGk=`, file), TypeError, `${mime} ${file}`);
  }
  assert.throws(() => requiredAttachmentFile('http://x/', 'a.txt'), TypeError);
});
