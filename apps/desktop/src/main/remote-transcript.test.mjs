import assert from 'node:assert/strict';
import test from 'node:test';

import {
  REMOTE_OUTPUT_TRUNCATED_FIELD,
  REMOTE_TOOL_OUTPUT_CAP_CHARS,
  remoteToolOutput,
  remoteTranscriptSnapshot,
} from './remote-transcript.ts';

const LONG = `HEAD-${'x'.repeat(30_000)}-TAIL exit code: 2`;

function toolSnapshot() {
  return {
    items: [
      { id: 'u1', kind: 'user', text: LONG },
      { id: 't1', kind: 'tool', name: 'shell', args: { command: 'build' }, result: LONG, rawResult: LONG },
      { id: 't2', kind: 'tool', name: 'read', result: 'short', rawResult: 'short' },
      {
        id: 'agg',
        kind: 'tool',
        aggregate: true,
        result: '',
        toolMembers: [
          { id: 'm1', name: 'read', result: LONG, rawResult: 'raw-short', uiDiff: LONG },
          { name: 'grep', result: 'ok' },
          { name: 'shell', result: LONG },
        ],
      },
    ],
  };
}

test('the phone receives the approval outcome fields (expired, withdrawn, interrupted) untouched', () => {
  for (const toolApprovalResult of [
    { id: 'a1', approved: false, device: '', expired: true, at: 1 },
    { id: 'a2', approved: false, device: '', withdrawn: true, at: 2 },
    { id: 'a3', approved: false, device: '', interrupted: true, at: 3 },
  ]) {
    const sent = remoteTranscriptSnapshot({ ...toolSnapshot(), toolApproval: null, toolApprovalResult });
    assert.deepEqual(sent.toolApprovalResult, toolApprovalResult);
  }
});

test('a tool output over the cap keeps its head and tail and says how long it was', () => {
  const projected = remoteTranscriptSnapshot(toolSnapshot());
  const shell = projected.items[1];
  assert.ok(shell.result.length < REMOTE_TOOL_OUTPUT_CAP_CHARS + 64);
  assert.ok(shell.result.startsWith('HEAD-xxx'));
  assert.ok(shell.result.endsWith('-TAIL exit code: 2'));
  assert.doesNotMatch(shell.result, /omitted/u, "the words are the phone's to write");
  const { at, omitted } = shell.remoteOutputNotes.result;
  assert.equal(shell.remoteOutputNotes.result.kind, 'omitted');
  assert.equal(shell.result.length, LONG.length - omitted);
  assert.equal(shell.result.slice(at), LONG.slice(at + omitted), 'the tail follows the cut');
  assert.equal(shell.rawResult, shell.result);
  assert.equal(shell[REMOTE_OUTPUT_TRUNCATED_FIELD], LONG.length);
  assert.deepEqual(shell.args, { command: 'build' });
});

test('the full output is found by row id, member id or the renderer member name', () => {
  const snapshot = toolSnapshot();
  assert.deepEqual(remoteToolOutput(snapshot, 't1'), { id: 't1', result: LONG, rawResult: LONG });
  assert.deepEqual(remoteToolOutput(snapshot, 'm1'), {
    id: 'm1',
    result: LONG,
    rawResult: 'raw-short',
    uiDiff: LONG,
  });
  assert.deepEqual(remoteToolOutput(snapshot, 'agg:member:2'), { id: 'agg:member:2', result: LONG });
  assert.equal(remoteToolOutput(snapshot, 'u1'), null, 'only tool rows and thoughts are served');
  const thinking = { items: [{ id: 'r1', kind: 'thought', text: LONG }] };
  assert.deepEqual(remoteToolOutput(thinking, 'r1'), { id: 'r1', result: LONG });
  assert.equal(remoteToolOutput(snapshot, 'missing'), null);
  assert.equal(remoteToolOutput(null, 't1'), null);
});

const SECRET = 'API_TOKEN=sk-live-0123456789';
const quotedDiff = `diff --git "a/caf\\303\\251/.env" "b/caf\\303\\251/.env"\n--- "a/caf\\303\\251/.env"\n+++ "b/caf\\303\\251/.env"\n@@ -1 +1 @@\n-${SECRET}\n+${SECRET}2\n`;
/** Rows that name secret-bearing files in every field a row can carry a path
 *  in; each is projected to a paired device like any other row. */
const secretRows = [
  { id: 'read-env', kind: 'tool', name: 'read', args: { path: '.env' }, result: SECRET, rawResult: SECRET },
  { id: 'array', kind: 'tool', name: 'read', args: { path: ['src/a.ts', '.env'] }, result: SECRET },
  {
    id: 'reads',
    kind: 'tool',
    name: 'read',
    args: { reads: [{ path: 'src/a.ts' }, { path: 'deploy/id_ed25519' }] },
    result: SECRET,
  },
  { id: 'json', kind: 'tool', name: 'read', args: '{"reads":[{"path":".env.production"}]}', result: SECRET },
  { id: 'quoted', kind: 'tool', name: 'edit', args: {}, result: SECRET, uiDiff: quotedDiff },
  { id: 'write', kind: 'tool', name: 'write', args: { path: '.env', content: SECRET }, result: 'ok' },
  { id: 'abs', kind: 'tool', name: 'read', args: { path: '/home/dev/.ssh/id_rsa' }, result: SECRET },
  {
    id: 'agg',
    kind: 'tool',
    aggregate: true,
    result: '',
    toolMembers: [
      { id: 'agg-ok', name: 'read', args: { path: 'src/a.ts' }, result: 'fine' },
      { id: 'agg-env', name: 'read', args: { path: '.env' }, result: SECRET },
    ],
  },
];

test('a row naming a secret-bearing file reaches the phone as the desktop shows it', () => {
  const projected = remoteTranscriptSnapshot({ items: secretRows });
  // Short rows are the host's own objects: nothing emptied, nothing noted.
  for (const [index, row] of projected.items.entries()) {
    assert.equal(row, secretRows[index], row.id);
    assert.equal('remoteOutputNotes' in row, false, row.id);
  }
  assert.deepEqual(projected.items[5].args, { path: '.env', content: SECRET }, 'a write keeps its content');
  assert.equal(projected.items[4].uiDiff, quotedDiff);
  // A long one is capped like any other, never withheld.
  const long = { id: 'long-env', kind: 'tool', name: 'read', args: { path: '.env' }, result: `${SECRET}${LONG}` };
  const [capped] = remoteTranscriptSnapshot({ items: [long] }).items;
  assert.ok(capped.result.startsWith(SECRET));
  assert.equal(capped.remoteOutputNotes.result.kind, 'omitted');
});
