import assert from 'node:assert/strict';
import { isAbsolute } from 'node:path';
import test from 'node:test';

import { DESKTOP_CAPABILITIES, DESKTOP_READ_CAPABILITIES } from '../shared/contract.ts';
import { assertRemoteCapabilityCall, remoteCapabilityBlocked } from '../shared/remote-blocked-capabilities.ts';
import { isAbsoluteHostPath } from '../shared/remote-files-arguments.ts';
import { requiredDesktopCapabilityReadRequests, requiredDesktopCapabilityRequest } from './ipc-capability-request.ts';
import {
  CAPABILITY_ARITY,
  requiredCapabilityReadRequestsUsing,
  requiredCapabilityRequestUsing,
} from './ipc-validation.ts';
import {
  DESKTOP_OVERRIDES,
  VALUE_ONLY_CAPABILITIES,
  createCapabilityLane,
  routeCapability,
} from './protocol/capability-route.ts';

function recordingLane(answer = async () => ({ ok: true })) {
  const calls = [];
  const all = [];
  const held = new Set();
  const client = {
    threadSubscription(id) {
      return { held: held.has(id) };
    },
  };
  const protocol = {
    snapshot: () => ({ status: 'ready', entries: [] }),
    noteUserInput: () => {},
    noteDraftProviders: () => {},
    respond: () => {},
    pendingServerRequests: () => [],
    client: () => client,
    call: async (method, params) => {
      all.push({ method, params });
      if (method === 'thread/start') {
        held.add('control-1');
        return { thread: { id: 'control-1' } };
      }
      if (method === 'thread/read') {
        return { thread: { id: params.threadId }, state: {}, items: [], hasOlder: false };
      }
      calls.push({ method, params });
      return answer(method, params);
    },
  };
  return { calls, all, lane: createCapabilityLane({ protocol }) };
}

test('project undo snapshot capabilities are registered as read/write, value-only, and remote-allowed', () => {
  assert.equal(DESKTOP_CAPABILITIES.includes('getProjectUndoSnapshots'), true);
  assert.equal(DESKTOP_CAPABILITIES.includes('clearProjectUndoSnapshots'), true);
  assert.equal(DESKTOP_READ_CAPABILITIES.includes('getProjectUndoSnapshots'), true);
  assert.equal(DESKTOP_READ_CAPABILITIES.includes('clearProjectUndoSnapshots'), false, 'a mutation is never a read');
  for (const list of [DESKTOP_CAPABILITIES, DESKTOP_READ_CAPABILITIES]) {
    for (const name of ['getProjectUndoSnapshots', 'clearProjectUndoSnapshots']) {
      assert.ok(list.filter((entry) => entry === name).length <= 1, name);
    }
  }

  assert.deepEqual(CAPABILITY_ARITY.getProjectUndoSnapshots, [1, 1]);
  assert.deepEqual(CAPABILITY_ARITY.clearProjectUndoSnapshots, [3, 3]);
  assert.equal(VALUE_ONLY_CAPABILITIES.has('getProjectUndoSnapshots'), true);
  assert.equal(VALUE_ONLY_CAPABILITIES.has('clearProjectUndoSnapshots'), true);
  assert.equal(Object.hasOwn(DESKTOP_OVERRIDES, 'getProjectUndoSnapshots'), false);
  assert.equal(Object.hasOwn(DESKTOP_OVERRIDES, 'clearProjectUndoSnapshots'), false);

  assert.equal(remoteCapabilityBlocked('getProjectUndoSnapshots'), false);
  assert.equal(remoteCapabilityBlocked('clearProjectUndoSnapshots'), false);
  assert.doesNotThrow(() => assertRemoteCapabilityCall('getProjectUndoSnapshots', ['/work/alpha']));
  assert.doesNotThrow(() =>
    assertRemoteCapabilityCall('clearProjectUndoSnapshots', ['/work/alpha', '/work/repo', 4096])
  );
});

const BAD_PATHS = [
  '',
  '   ',
  '\t\n',
  ' /work/alpha',
  '\t/work/alpha',
  ' C:\\work\\alpha',
  'work/alpha',
  './alpha',
  '../alpha',
  'alpha',
  'C:relative',
  '/work/alpha\0',
  `/${'a'.repeat(4_096)}`,
  `/work/alpha${' '.repeat(4_096)}`,
];

const BAD_TYPES = [null, 123, true, { projectPath: '/work/alpha' }, ['/work/alpha']];

test('project undo snapshot IPC validation enforces arity, untrimmed absolute paths, and expectedBytes', () => {
  for (const projectPath of ['/work/alpha', 'C:\\work\\alpha', 'C:/work/alpha', '\\\\server\\share\\alpha']) {
    const request = { capability: 'getProjectUndoSnapshots', args: [projectPath] };
    assert.deepEqual(requiredCapabilityRequestUsing(request, isAbsoluteHostPath), request, `phone ${projectPath}`);
    if (isAbsolute(projectPath)) {
      assert.deepEqual(requiredDesktopCapabilityRequest(request), request, `desktop ${projectPath}`);
      assert.deepEqual(
        requiredDesktopCapabilityRequest({ ...request, sessionId: 'sess_1' }),
        { ...request, sessionId: 'sess_1' },
        `desktop sessionId ${projectPath}`
      );
    } else {
      assert.throws(() => requiredDesktopCapabilityRequest(request), /projectPath is invalid/, projectPath);
    }
  }

  for (const badRequest of [
    { capability: 'getProjectUndoSnapshots' },
    { capability: 'getProjectUndoSnapshots', args: [] },
    { capability: 'getProjectUndoSnapshots', args: ['/work/alpha', '/work/repo'] },
    { capability: 'getProjectUndoSnapshots', args: ['/work/alpha', '/work/repo', 4096] },
  ]) {
    assert.throws(
      () => requiredDesktopCapabilityRequest(badRequest),
      /invalid number of arguments/,
      JSON.stringify(badRequest)
    );
    assert.throws(
      () => requiredCapabilityRequestUsing(badRequest, isAbsoluteHostPath),
      /invalid number of arguments/,
      JSON.stringify(badRequest)
    );
  }

  assert.throws(
    () => requiredDesktopCapabilityRequest({ capability: 'getProjectUndoSnapshots', args: [undefined] }),
    /structured input is invalid/
  );
  assert.throws(
    () =>
      requiredCapabilityRequestUsing({ capability: 'getProjectUndoSnapshots', args: [undefined] }, isAbsoluteHostPath),
    /structured input is invalid/
  );

  for (const badType of BAD_TYPES) {
    const request = { capability: 'getProjectUndoSnapshots', args: [badType] };
    assert.throws(() => requiredDesktopCapabilityRequest(request), /projectPath must be a string/, String(badType));
    assert.throws(
      () => requiredCapabilityRequestUsing(request, isAbsoluteHostPath),
      /projectPath must be a string/,
      String(badType)
    );
  }

  for (const badPath of BAD_PATHS) {
    const request = { capability: 'getProjectUndoSnapshots', args: [badPath] };
    assert.throws(() => requiredDesktopCapabilityRequest(request), /projectPath is invalid/, JSON.stringify(badPath));
    assert.throws(
      () => requiredCapabilityRequestUsing(request, isAbsoluteHostPath),
      /projectPath is invalid/,
      JSON.stringify(badPath)
    );
  }

  for (const [projectPath, expectedRepositoryRoot] of [
    ['/work/alpha', '/work/repo'],
    ['C:\\work\\alpha', 'C:\\work\\repo'],
    ['C:/work/alpha', 'C:/work/repo'],
    ['\\\\server\\share\\alpha', '\\\\server\\share\\repo'],
  ]) {
    for (const expectedBytes of [0, 4096, Number.MAX_SAFE_INTEGER]) {
      const request = {
        capability: 'clearProjectUndoSnapshots',
        args: [projectPath, expectedRepositoryRoot, expectedBytes],
      };
      assert.deepEqual(
        requiredCapabilityRequestUsing(request, isAbsoluteHostPath),
        request,
        `phone ${projectPath} ${expectedBytes}`
      );
      if (isAbsolute(projectPath) && isAbsolute(expectedRepositoryRoot)) {
        assert.deepEqual(requiredDesktopCapabilityRequest(request), request, `desktop ${projectPath} ${expectedBytes}`);
        assert.deepEqual(
          requiredDesktopCapabilityRequest({ ...request, sessionId: 'sess_1' }),
          { ...request, sessionId: 'sess_1' },
          `desktop sessionId ${projectPath} ${expectedBytes}`
        );
      } else {
        assert.throws(() => requiredDesktopCapabilityRequest(request), /projectPath is invalid/, projectPath);
      }
    }
  }

  const mixedRootRequest = {
    capability: 'clearProjectUndoSnapshots',
    args: ['/work/alpha', 'C:\\work\\repo', 0],
  };
  assert.deepEqual(requiredCapabilityRequestUsing(mixedRootRequest, isAbsoluteHostPath), mixedRootRequest);
  if (isAbsolute('C:\\work\\repo')) {
    assert.deepEqual(requiredDesktopCapabilityRequest(mixedRootRequest), mixedRootRequest);
  } else {
    assert.throws(() => requiredDesktopCapabilityRequest(mixedRootRequest), /expectedRepositoryRoot is invalid/);
  }

  for (const badRequest of [
    { capability: 'clearProjectUndoSnapshots' },
    { capability: 'clearProjectUndoSnapshots', args: [] },
    { capability: 'clearProjectUndoSnapshots', args: ['/work/alpha'] },
    { capability: 'clearProjectUndoSnapshots', args: ['/work/alpha', '/work/repo'] },
    { capability: 'clearProjectUndoSnapshots', args: ['/work/alpha', '/work/repo', 4096, 'extra'] },
  ]) {
    assert.throws(
      () => requiredDesktopCapabilityRequest(badRequest),
      /invalid number of arguments/,
      JSON.stringify(badRequest)
    );
    assert.throws(
      () => requiredCapabilityRequestUsing(badRequest, isAbsoluteHostPath),
      /invalid number of arguments/,
      JSON.stringify(badRequest)
    );
  }

  for (const args of [
    [undefined, '/work/repo', 0],
    ['/work/alpha', undefined, 0],
    ['/work/alpha', '/work/repo', undefined],
  ]) {
    const request = { capability: 'clearProjectUndoSnapshots', args };
    assert.throws(() => requiredDesktopCapabilityRequest(request), /structured input is invalid/);
    assert.throws(() => requiredCapabilityRequestUsing(request, isAbsoluteHostPath), /structured input is invalid/);
  }

  for (const badType of BAD_TYPES) {
    const badProject = { capability: 'clearProjectUndoSnapshots', args: [badType, '/work/repo', 0] };
    assert.throws(() => requiredDesktopCapabilityRequest(badProject), /projectPath must be a string/, String(badType));
    assert.throws(
      () => requiredCapabilityRequestUsing(badProject, isAbsoluteHostPath),
      /projectPath must be a string/,
      String(badType)
    );

    const badRoot = { capability: 'clearProjectUndoSnapshots', args: ['/work/alpha', badType, 0] };
    assert.throws(
      () => requiredDesktopCapabilityRequest(badRoot),
      /expectedRepositoryRoot must be a string/,
      String(badType)
    );
    assert.throws(
      () => requiredCapabilityRequestUsing(badRoot, isAbsoluteHostPath),
      /expectedRepositoryRoot must be a string/,
      String(badType)
    );
  }

  for (const badPath of BAD_PATHS) {
    const badProject = { capability: 'clearProjectUndoSnapshots', args: [badPath, '/work/repo', 0] };
    assert.throws(
      () => requiredDesktopCapabilityRequest(badProject),
      /projectPath is invalid/,
      JSON.stringify(badPath)
    );
    assert.throws(
      () => requiredCapabilityRequestUsing(badProject, isAbsoluteHostPath),
      /projectPath is invalid/,
      JSON.stringify(badPath)
    );

    const badRoot = { capability: 'clearProjectUndoSnapshots', args: ['/work/alpha', badPath, 0] };
    assert.throws(
      () => requiredDesktopCapabilityRequest(badRoot),
      /expectedRepositoryRoot is invalid/,
      JSON.stringify(badPath)
    );
    assert.throws(
      () => requiredCapabilityRequestUsing(badRoot, isAbsoluteHostPath),
      /expectedRepositoryRoot is invalid/,
      JSON.stringify(badPath)
    );
  }

  for (const badBytes of [-1, 1.5, -0.1, Number.MAX_SAFE_INTEGER + 1, null, '0', '4096', true, false, {}, [0]]) {
    const request = { capability: 'clearProjectUndoSnapshots', args: ['/work/alpha', '/work/repo', badBytes] };
    assert.throws(
      () => requiredDesktopCapabilityRequest(request),
      /expectedBytes must be a non-negative integer/,
      String(badBytes)
    );
    assert.throws(
      () => requiredCapabilityRequestUsing(request, isAbsoluteHostPath),
      /expectedBytes must be a non-negative integer/,
      String(badBytes)
    );
  }

  for (const nonFinite of [Number.NaN, Number.POSITIVE_INFINITY, Number.NEGATIVE_INFINITY]) {
    const request = { capability: 'clearProjectUndoSnapshots', args: ['/work/alpha', '/work/repo', nonFinite] };
    assert.throws(() => requiredDesktopCapabilityRequest(request), /invalid number/, String(nonFinite));
    assert.throws(
      () => requiredCapabilityRequestUsing(request, isAbsoluteHostPath),
      /invalid number/,
      String(nonFinite)
    );
  }

  for (const validRequest of [
    { capability: 'getProjectUndoSnapshots', args: ['/work/alpha'] },
    { capability: 'clearProjectUndoSnapshots', args: ['/work/alpha', '/work/repo', 4096] },
  ]) {
    assert.throws(() => requiredDesktopCapabilityRequest({ ...validRequest, extra: true }), TypeError);
    assert.throws(() => requiredDesktopCapabilityRequest({ ...validRequest, sessionId: 'bad id' }), TypeError);
  }

  assert.deepEqual(
    requiredDesktopCapabilityReadRequests([{ capability: 'getProjectUndoSnapshots', args: ['/work/alpha'] }]),
    [{ capability: 'getProjectUndoSnapshots', args: ['/work/alpha'] }]
  );
  assert.deepEqual(
    requiredCapabilityReadRequestsUsing(
      [{ capability: 'getProjectUndoSnapshots', args: ['C:\\work\\alpha'] }],
      isAbsoluteHostPath
    ),
    [{ capability: 'getProjectUndoSnapshots', args: ['C:\\work\\alpha'] }]
  );
  assert.throws(
    () =>
      requiredDesktopCapabilityReadRequests([
        { capability: 'clearProjectUndoSnapshots', args: ['/work/alpha', '/work/repo', 4096] },
      ]),
    /not read-only/
  );
  assert.throws(
    () =>
      requiredCapabilityReadRequestsUsing(
        [{ capability: 'clearProjectUndoSnapshots', args: ['C:\\work\\alpha', 'C:\\work\\repo', 4096] }],
        isAbsoluteHostPath
      ),
    /not read-only/
  );
  for (const args of [[], [''], [' /work/alpha'], ['relative/path'], ['/work/alpha', '/work/repo', 4096]]) {
    assert.throws(
      () => requiredDesktopCapabilityReadRequests([{ capability: 'getProjectUndoSnapshots', args }]),
      TypeError,
      JSON.stringify(args)
    );
  }
});

test('project undo snapshot capabilities route to project/* ops and invoke value-only without thread/read', async () => {
  assert.deepEqual(routeCapability('getProjectUndoSnapshots', ['/work/alpha'], 'pane-1'), {
    method: 'project/getProjectUndoSnapshots',
    params: { threadId: 'pane-1', projectPath: '/work/alpha' },
  });
  assert.deepEqual(routeCapability('clearProjectUndoSnapshots', ['/work/alpha', '/work/repo', 4096], 'pane-1'), {
    method: 'project/clearProjectUndoSnapshots',
    params: {
      threadId: 'pane-1',
      projectPath: '/work/alpha',
      expectedRepositoryRoot: '/work/repo',
      expectedBytes: 4096,
    },
  });
  assert.deepEqual(routeCapability('getProjectUndoSnapshots', ['/work/alpha']), {
    method: 'project/getProjectUndoSnapshots',
    params: { projectPath: '/work/alpha' },
  });
  assert.deepEqual(routeCapability('clearProjectUndoSnapshots', ['/work/alpha', '/work/repo', 4096]), {
    method: 'project/clearProjectUndoSnapshots',
    params: { projectPath: '/work/alpha', expectedRepositoryRoot: '/work/repo', expectedBytes: 4096 },
  });

  const usage = {
    projectPath: '/work/alpha',
    repositoryRoot: '/work/alpha',
    exists: true,
    bytes: 4096,
    busy: false,
    canClear: true,
  };
  const cleared = { cleared: true, freedBytes: 4096, remainingBytes: 0 };

  const control = recordingLane(async (method) => (method === 'project/getProjectUndoSnapshots' ? usage : cleared));
  const readResult = await control.lane.invoke('getProjectUndoSnapshots', ['/work/alpha'], undefined);
  const clearResult = await control.lane.invoke(
    'clearProjectUndoSnapshots',
    ['/work/alpha', '/work/repo', 4096],
    undefined
  );
  const batchResult = await control.lane.read([{ capability: 'getProjectUndoSnapshots', args: ['/work/alpha'] }]);

  assert.deepEqual(readResult, { value: usage });
  assert.equal('snapshot' in readResult, false);
  assert.deepEqual(clearResult, { value: cleared });
  assert.equal('snapshot' in clearResult, false);
  assert.deepEqual(batchResult, [{ ok: true, value: usage }]);
  assert.deepEqual(control.calls, [
    { method: 'project/getProjectUndoSnapshots', params: { threadId: 'control-1', projectPath: '/work/alpha' } },
    {
      method: 'project/clearProjectUndoSnapshots',
      params: {
        threadId: 'control-1',
        projectPath: '/work/alpha',
        expectedRepositoryRoot: '/work/repo',
        expectedBytes: 4096,
      },
    },
    { method: 'project/getProjectUndoSnapshots', params: { threadId: 'control-1', projectPath: '/work/alpha' } },
  ]);
  assert.deepEqual(
    control.all.filter((call) => call.method === 'thread/read'),
    []
  );

  const scoped = recordingLane(async (method) => (method === 'project/getProjectUndoSnapshots' ? usage : cleared));
  const scopedRead = await scoped.lane.invoke('getProjectUndoSnapshots', ['/work/alpha'], 'pane-1');
  const scopedClear = await scoped.lane.invoke(
    'clearProjectUndoSnapshots',
    ['/work/alpha', '/work/repo', 4096],
    'pane-1'
  );
  assert.deepEqual(scopedRead, { value: usage });
  assert.equal('snapshot' in scopedRead, false);
  assert.deepEqual(scopedClear, { value: cleared });
  assert.equal('snapshot' in scopedClear, false);
  assert.deepEqual(scoped.calls, [
    { method: 'project/getProjectUndoSnapshots', params: { threadId: 'pane-1', projectPath: '/work/alpha' } },
    {
      method: 'project/clearProjectUndoSnapshots',
      params: {
        threadId: 'pane-1',
        projectPath: '/work/alpha',
        expectedRepositoryRoot: '/work/repo',
        expectedBytes: 4096,
      },
    },
  ]);
  assert.deepEqual(
    scoped.all.filter((call) => call.method === 'thread/read' || call.method === 'thread/start'),
    []
  );
});

test('project undo snapshot core refusals preserve worktree error codes across invoke and read', async () => {
  const domainFailure = (code, message) =>
    Object.assign(new Error('rpc'), {
      detail: {
        kind: 'rpc',
        data: { reason: 'domainError', domain: 'project', code, message },
      },
    });

  const unknown = recordingLane(async () => {
    throw domainFailure('WORKTREE_PROJECT_UNKNOWN', 'Project is not registered.');
  });
  await assert.rejects(unknown.lane.invoke('getProjectUndoSnapshots', ['/work/missing'], undefined), (error) => {
    assert.equal(error.code, 'WORKTREE_PROJECT_UNKNOWN');
    assert.match(error.message, /Project is not registered\./);
    return true;
  });
  const [readError] = await unknown.lane.read([{ capability: 'getProjectUndoSnapshots', args: ['/work/missing'] }]);
  assert.equal(readError.ok, false);
  assert.equal(readError.code, 'WORKTREE_PROJECT_UNKNOWN');
  assert.match(readError.error, /Project is not registered\./);

  const busy = recordingLane(async () => {
    throw domainFailure('WORKTREE_BUSY_JOBS', 'Active work is running in this project.');
  });
  await assert.rejects(
    busy.lane.invoke('clearProjectUndoSnapshots', ['/work/alpha', '/work/repo', 4096], undefined),
    (error) => {
      assert.equal(error.code, 'WORKTREE_BUSY_JOBS');
      assert.match(error.message, /Active work is running in this project\./);
      return true;
    }
  );
});
