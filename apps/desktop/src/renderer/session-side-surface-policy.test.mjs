import assert from 'node:assert/strict';
import test from 'node:test';

import {
  recordAgentSessionPanelIdentities,
  sessionSideDockEntryForSession,
  supersededAgentSessionPanels,
  withSessionDiff,
  withSessionPanelView,
  withSessionSideSurface,
} from './session-side-surface-policy.ts';

const sessionDiff = (sessionId, rel = 'src/a.ts') => ({
  kind: 'diff',
  project: 'C:/p',
  rel,
  source: 'session',
  hash: sessionId,
});

test("a session's diff shows for its own session only; other sessions keep the pane as it was", () => {
  const folded = { open: false, view: 'session-diff', surface: '', diff: null };
  let diffs = new Map();
  diffs = withSessionDiff(diffs, 'alpha', sessionDiff('alpha'));
  // Own session: the diff column is up, in front of the remembered panel.
  const alpha = sessionSideDockEntryForSession(folded, 'alpha', null, diffs.get('alpha'));
  assert.equal(alpha.open, true);
  assert.equal(alpha.surface, 'diff');
  assert.equal(alpha.diff.rel, 'src/a.ts');
  // Another session in the same pane: closed stays closed (the pane entry
  // never absorbed the diff).
  const beta = sessionSideDockEntryForSession(folded, 'beta', null, diffs.get('beta') ?? null);
  assert.strictEqual(beta, folded);
  // Back on the owning session, the same diff returns.
  assert.deepEqual(sessionSideDockEntryForSession(folded, 'alpha', null, diffs.get('alpha')), alpha);
  // Closing drops the session's entry; replacing keeps ONE per session.
  diffs = withSessionDiff(diffs, 'alpha', sessionDiff('alpha', 'src/b.ts'));
  assert.equal(diffs.get('alpha').rel, 'src/b.ts');
  diffs = withSessionDiff(diffs, 'alpha', null);
  assert.equal(diffs.size, 0);
});

const panel = {
  open: true,
  view: 'source-control',
  surface: '',
  diff: null,
};

test('Terminal selection follows its session without leaking through the pane', () => {
  const alpha = sessionSideDockEntryForSession(panel, 'alpha', 'terminal');
  assert.equal(alpha.open, true);
  assert.equal(alpha.surface, 'terminal');
  const beta = sessionSideDockEntryForSession(alpha, 'beta', null);
  assert.equal(beta.open, false);
  assert.equal(beta.surface, '');
  assert.strictEqual(sessionSideDockEntryForSession(alpha, 'alpha', 'terminal'), alpha);
});

test('Browser Use and Terminal retain independent session selections', () => {
  let surfaces = new Map();
  surfaces = withSessionSideSurface(surfaces, 'alpha', 'terminal');
  surfaces = withSessionSideSurface(surfaces, 'beta', 'browser');
  assert.deepEqual(
    [...surfaces],
    [
      ['alpha', 'terminal'],
      ['beta', 'browser'],
    ]
  );
  assert.strictEqual(withSessionSideSurface(surfaces, 'alpha', 'terminal'), surfaces);
  surfaces = withSessionSideSurface(surfaces, 'alpha', null);
  assert.deepEqual([...surfaces], [['beta', 'browser']]);
});

test('a pane-local diff stays above a remembered session surface', () => {
  const diff = {
    ...panel,
    surface: 'diff',
    diff: { kind: 'diff' },
    owner: 'alpha',
  };
  assert.strictEqual(sessionSideDockEntryForSession(diff, 'alpha', 'terminal'), diff);
});

test('the Session Diff list shows for its own session only; other sessions fold', () => {
  const showing = { open: true, view: 'session-diff', surface: '', diff: null };
  // The owning session keeps the list up.
  assert.strictEqual(sessionSideDockEntryForSession(showing, 'alpha', null, null, 'session-diff'), showing);
  // A session that never opened it folds, even though the pane remembers it.
  const folded = sessionSideDockEntryForSession(showing, 'beta', null, null, null);
  assert.equal(folded.open, false);
  assert.equal(folded.surface, '');
  // Outside any session (a New Task draft) the session-owned list folds too.
  const draft = sessionSideDockEntryForSession(showing, '', null, null, null);
  assert.equal(draft.open, false);
  assert.equal(draft.surface, '');
});

test("a session's list restores over the pane's remembered view", () => {
  const pulling = { open: true, view: 'pull-requests', surface: '', diff: null };
  const restored = sessionSideDockEntryForSession(pulling, 'alpha', null, null, 'session-diff');
  assert.equal(restored.open, true);
  assert.equal(restored.view, 'session-diff');
  assert.equal(restored.surface, '');
});

test("a session file diff still wins over the session's list", () => {
  const fileDiff = {
    kind: 'diff',
    project: 'C:/p',
    rel: 'src/a.ts',
    source: 'session',
    hash: 'alpha',
  };
  const shown = sessionSideDockEntryForSession(
    { open: true, view: 'pull-requests', surface: '', diff: null },
    'alpha',
    null,
    fileDiff,
    'session-diff'
  );
  assert.equal(shown.surface, 'diff');
  assert.equal(shown.diff.rel, 'src/a.ts');
});

test('session list selections stay per session', () => {
  let views = new Map();
  views = withSessionPanelView(views, 'alpha', 'session-diff');
  assert.equal(views.get('alpha'), 'session-diff');
  assert.strictEqual(withSessionPanelView(views, 'alpha', 'session-diff'), views);
  views = withSessionPanelView(views, 'beta', 'session-diff');
  assert.equal(views.size, 2);
  views = withSessionPanelView(views, 'alpha', null);
  assert.deepEqual([...views], [['beta', 'session-diff']]);
});

test('file tabs, a Files tree or a git diff show beside the session they opened with only', () => {
  const files = [{ project: 'C:/p', rel: 'image-9cb6.png', nonce: 1, openedAt: 1 }];
  const file = { open: true, view: 'visualize', surface: 'file', diff: null, files, owner: 'alpha' };
  assert.strictEqual(sessionSideDockEntryForSession(file, 'alpha', null), file);
  // A bot chat, another session or a draft in the same pane: the dock is closed for it.
  for (const other of ['sess_home_agent-marketer', 'beta', '']) {
    const shown = sessionSideDockEntryForSession(file, other, null);
    assert.equal(shown.open, false, `no foreign panel beside ${other || 'a draft'}`);
    assert.equal(shown.surface, '');
  }
  // Its own panel still opens there; the file tabs stay held for their session, never in beta's strip.
  const beta = sessionSideDockEntryForSession(file, 'beta', null, null, 'visualize');
  assert.equal(beta.open, true);
  assert.equal(beta.surface, '');
  assert.equal(beta.files, undefined);
  assert.deepEqual(beta.held.alpha.files, files);
  for (const surface of ['files', 'diff']) {
    const entry = { ...file, surface, folder: { project: 'C:/p', rel: '', nonce: 1 }, diff: { kind: 'diff' } };
    assert.equal(sessionSideDockEntryForSession(entry, 'beta', null).open, false, surface);
    assert.strictEqual(sessionSideDockEntryForSession(entry, 'alpha', null), entry, surface);
  }
  // Opened beside no conversation (Studio, a main file tab): beside such tabs only.
  const { owner: _owner, ...unowned } = file;
  assert.strictEqual(sessionSideDockEntryForSession(unowned, '', null), unowned);
  assert.equal(sessionSideDockEntryForSession(unowned, 'beta', null).files, undefined);
});

test('the visualize view rides its own session like the Session Diff list', () => {
  const showing = { open: true, view: 'visualize', surface: '', diff: null };
  assert.strictEqual(sessionSideDockEntryForSession(showing, 'alpha', null, null, 'visualize'), showing);
  const other = sessionSideDockEntryForSession(showing, 'beta', null, null, null);
  assert.equal(other.open, false);
  assert.equal(other.surface, '');
});

test('supersededAgentSessionPanels scopes by parentSessionId (falling back to ownerSessionId), skips claimed tabs, and pins already-superseded historical rows', () => {
  const grandOld = {
    tag: 'check',
    agent: 'reviewer',
    sessionId: 'grand-a-1',
    ownerSessionId: 'lead-1',
    parentSessionId: 'worker-a',
    createdAt: 1_000,
    released: true,
  };
  const siblingGrand = {
    tag: 'check',
    agent: 'reviewer',
    sessionId: 'grand-b-1',
    ownerSessionId: 'lead-1',
    parentSessionId: 'worker-b',
    createdAt: 2_000,
  };
  const grandRespawn = {
    tag: 'check',
    agent: 'reviewer',
    sessionId: 'grand-a-2',
    ownerSessionId: 'lead-1',
    parentSessionId: 'worker-a',
    title: 'Recheck',
    createdAt: 3_000,
  };
  const panels = new Map([['lead-1', { sessionId: 'grand-a-1', title: 'check' }]]);
  const identities = new Map();
  // Observed while active before close.
  recordAgentSessionPanelIdentities(identities, panels, [{ ...grandOld, released: false }]);
  // Sibling sub-agent under the same Lead sharing the tag must not hijack.
  assert.strictEqual(supersededAgentSessionPanels(panels, [grandOld, siblingGrand], identities), panels);
  // A respawn already open in a tab is claimed and must not retarget (and close) the side panel.
  assert.strictEqual(
    supersededAgentSessionPanels(panels, [grandOld, siblingGrand, grandRespawn], identities, new Set(['grand-a-2'])),
    panels
  );
  // Once unclaimed, the same parent's respawn supersedes the closed grand-agent.
  const followed = supersededAgentSessionPanels(panels, [grandOld, siblingGrand, grandRespawn], identities);
  assert.deepEqual(followed.get('lead-1'), { sessionId: 'grand-a-2', title: 'Recheck · check' });

  // Explicitly observing an already-released row when its respawn already exists pins it to history.
  const historicalIdentities = new Map();
  recordAgentSessionPanelIdentities(historicalIdentities, panels, [grandOld, grandRespawn]);
  assert.equal(historicalIdentities.get('grand-a-1')?.pinned, true);
  assert.strictEqual(
    supersededAgentSessionPanels(panels, [grandOld, grandRespawn], historicalIdentities),
    panels,
    'stays on explicitly opened historical row'
  );
});

test('supersededAgentSessionPanels preserves remembered.at when released oldRow has no timestamp', () => {
  const newerClosed = {
    tag: 'check',
    agent: 'reviewer',
    sessionId: 'sess-new-closed',
    ownerSessionId: 'lead-1',
    parentSessionId: 'worker-a',
    createdAt: 2_000,
    released: false,
  };
  const olderLive = {
    tag: 'check',
    agent: 'reviewer',
    sessionId: 'sess-older-live',
    ownerSessionId: 'lead-1',
    parentSessionId: 'worker-a',
    createdAt: 1_000,
    released: false,
  };
  const panels = new Map([['lead-1', { sessionId: 'sess-new-closed', title: 'check' }]]);
  const identities = new Map();
  recordAgentSessionPanelIdentities(identities, panels, [newerClosed]);

  // Released snapshot omits createdAt/startedAt (`at: 0`): must NOT shadow remembered.at (2_000) and jump backwards.
  const stamplessReleased = { ...newerClosed, createdAt: undefined, startedAt: undefined, released: true };
  assert.strictEqual(
    supersededAgentSessionPanels(panels, [stamplessReleased, olderLive], identities),
    panels,
    'stampless released oldRow must not let an older live session supersede a newer one'
  );

  // A genuinely newer live session still supersedes using the preserved remembered.at.
  const newestLive = {
    ...newerClosed,
    sessionId: 'sess-newest-live',
    title: 'Fresh',
    createdAt: 3_000,
    released: false,
  };
  const followed = supersededAgentSessionPanels(panels, [stamplessReleased, olderLive, newestLive], identities);
  assert.deepEqual(followed.get('lead-1'), { sessionId: 'sess-newest-live', title: 'Fresh · check' });
});
