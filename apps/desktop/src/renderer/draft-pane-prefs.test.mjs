import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act, useRef } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: {
    url: 'https://mixdog.test/',
  },
  expose: ['navigator', 'Event', 'CustomEvent'],
});
window.mixdogDesktop = { rendererDiagnostic() {} };

const { useDraftPanePreferences } = await import('./use-draft-pane-preferences.ts');
const { submittedDraftRoute } = await import('./draft-pane-prefs-store.ts');
const { announceSetupChange } = await import('./setup-change-refresh.ts');

const PROJECT = 'C:/Project/sample';

/** The catalog gate as the renderer applies it before validation: the
 *  requested path passes through untouched. */
const passThroughProjectPath = (candidate) => String(candidate || '').trim();

function Harness({ preferred, resolve, report }) {
  const selection = { kind: 'new' };
  const selectionRef = useRef(selection);
  selectionRef.current = selection;
  report(
    useDraftPanePreferences({
      selection,
      selectionRef,
      snapshot: {},
      projectCatalogValidated: Boolean(preferred),
      preferredDraftProjectPath: preferred,
      effectiveDraftProjectPath: resolve,
    })
  );
  return null;
}

/** Mounts the draft-prefs hook against a live DOM, exposing its API and the
 *  project the "default" draft currently resolves to. */
async function mountDrafts(preferred, resolve = passThroughProjectPath) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const latest = { api: null };
  const render = async (nextPreferred) => {
    await act(async () => {
      root.render(
        React.createElement(Harness, {
          preferred: nextPreferred,
          resolve,
          report: (api) => {
            latest.api = api;
          },
        })
      );
    });
  };
  await render(preferred);
  return {
    render,
    api: () => latest.api,
    project: () => latest.api.resolvedDraftPrefsFor('default').projectPath,
    unmount: async () => {
      await act(async () => root.unmount());
      host.remove();
    },
  };
}

test('an explicit project choice survives a reload', async (t) => {
  window.localStorage.clear();
  const first = await mountDrafts(PROJECT);
  await act(async () => first.api().stageNewTaskProject('C:/Project/other'));
  await first.unmount();

  const second = await mountDrafts(PROJECT);
  t.after(() => second.unmount());
  assert.equal(second.project(), 'C:/Project/other');
});

test('a branch picked for one project is not taken to another', async (t) => {
  window.localStorage.clear();
  const { getBranchIntent, releaseWorktreeDraft, setBranchIntent } = await import('./worktree-branch-model.ts');
  const drafts = await mountDrafts(PROJECT);
  t.after(() => drafts.unmount());
  t.after(() => releaseWorktreeDraft('default'));
  setBranchIntent('default', 'dev', false);
  await act(async () => drafts.api().stageNewTaskProject(PROJECT));
  assert.equal(getBranchIntent('default')?.branch, 'dev', 'the same project again');
  await act(async () => drafts.api().stageNewTaskProject('C:/Project/other'));
  assert.equal(getBranchIntent('default'), undefined);
});

test('legacy entries release their empty project and keep real ones', async (t) => {
  window.localStorage.clear();
  window.localStorage.setItem(
    'mixdog.desktop-draft-pane-prefs.v2',
    JSON.stringify([['default', { projectPath: '', modelSelection: null, workflow: null }]])
  );
  const frozen = await mountDrafts(PROJECT);
  assert.equal(frozen.project(), PROJECT);
  await frozen.unmount();

  window.localStorage.clear();
  window.localStorage.setItem(
    'mixdog.desktop-draft-pane-prefs.v2',
    JSON.stringify([
      [
        'default',
        {
          projectPath: 'C:/Project/other',
          modelSelection: null,
          workflow: null,
        },
      ],
    ])
  );
  const kept = await mountDrafts(PROJECT);
  t.after(() => kept.unmount());
  assert.equal(kept.project(), 'C:/Project/other');
});

test('a catalog that cannot place the stored project releases it, not clears it', async (t) => {
  window.localStorage.clear();
  const chosen = await mountDrafts(PROJECT);
  await act(async () => chosen.api().stageNewTaskProject(PROJECT));
  assert.equal(chosen.project(), PROJECT);
  await chosen.unmount();

  // A phone that reconnects onto an empty catalog: every lookup answers "".
  const blank = await mountDrafts(PROJECT, () => '');
  assert.equal(blank.project(), '');
  await blank.unmount();

  // The lost lookup must not have been stored as an explicit No project, so
  // the choice returns on its own once the catalog is whole again.
  const recovered = await mountDrafts(PROJECT);
  t.after(() => recovered.unmount());
  assert.equal(recovered.project(), PROJECT);
});

const ASTRA = { provider: 'p', model: 'astra', effort: 'high' };

async function mountWithNextTaskModel() {
  window.localStorage.clear();
  const drafts = await mountDrafts(PROJECT);
  await act(async () => drafts.api().stageNewTaskModelSelection(ASTRA));
  return drafts;
}

test('tuning another conversation leaves the next-task model unchanged, including persisted', async (t) => {
  const first = await mountWithNextTaskModel();
  await act(async () => first.api().rememberSessionRouteForNextTask({ provider: 'p', model: 'sol', effort: 'low' }));
  assert.equal(first.api().lastNewTaskPrefs.current.modelSelection.model, 'astra');
  assert.equal(first.api().newTaskModelSelection.model, 'astra');
  await first.unmount();
  const second = await mountDrafts(PROJECT);
  t.after(() => second.unmount());
  assert.equal(second.api().lastNewTaskPrefs.current.modelSelection.model, 'astra');
});

// Issue #149: a New task wrote its draft's selection over the Main (Lead)
// route, so an effort the draft only inherited from the last-used cache
// (written before the Lead was edited) replaced the Lead's saved effort.
// An unpicked draft now paints and runs on the Main route the host holds and
// sends no route; a pick made in that draft is sent, for that task alone.
const LAST_PREFS_KEY = 'mixdog.desktop-last-new-task-prefs.v2';
const CACHED_HIGH = { provider: 'p', model: 'astra', effort: 'high' };

/** A host whose Main route can be rewritten from outside this window. */
function installHost(effort) {
  const host = { main: { provider: 'p', model: 'astra', effort }, presets: [], default: null };
  window.mixdogDesktop = {
    rendererDiagnostic() {},
    invokeCapability: async ({ capability }) =>
      capability === 'getOnboardingStatus'
        ? { value: { default: host.default }, snapshot: null }
        : { value: host.presets, snapshot: host.main },
  };
  return host;
}

async function settle() {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
}

/** A fresh draft whose last-used cache still says high. */
async function mountInheriting() {
  window.localStorage.clear();
  window.localStorage.setItem(
    LAST_PREFS_KEY,
    JSON.stringify({ projectPath: null, modelSelection: CACHED_HIGH, workflow: null })
  );
  const drafts = await mountDrafts(PROJECT);
  await settle();
  return drafts;
}

const resolved = (drafts) => drafts.api().resolvedDraftPrefsFor('default');

test('an unpicked draft paints the host Main route and sends no route', async (t) => {
  installHost('medium');
  const drafts = await mountInheriting();
  t.after(() => drafts.unmount());
  assert.equal(resolved(drafts).modelSelection.effort, 'medium', 'not the cached high');
  assert.equal(submittedDraftRoute(resolved(drafts)), null);
});

// (c) A phone, the TUI or the setup tool writes the host config: no event
// reaches this window, but opening a draft / returning to the window re-reads.
test('a Lead rewritten outside this window is read when the draft opens or the window returns', async (t) => {
  const host = installHost('high');
  const first = await mountInheriting();
  host.main = { ...host.main, effort: 'medium' };
  await act(async () => window.dispatchEvent(new Event('focus')));
  await settle();
  assert.equal(resolved(first).modelSelection.effort, 'medium');
  assert.equal(submittedDraftRoute(resolved(first)), null);
  await first.unmount();

  host.main = { ...host.main, effort: 'low' };
  const reopened = await mountDrafts(PROJECT);
  t.after(() => reopened.unmount());
  await settle();
  assert.equal(resolved(reopened).modelSelection.effort, 'low');
  assert.equal(submittedDraftRoute(resolved(reopened)), null);
});

test('an explicit pick in the draft is the one thing sent, and a host change does not override it', async (t) => {
  const host = installHost('medium');
  const drafts = await mountInheriting();
  t.after(() => drafts.unmount());
  const pick = { provider: 'p', model: 'astra', effort: 'high' };
  await act(async () => drafts.api().stageNewTaskModelSelection(pick));
  assert.deepEqual(submittedDraftRoute(resolved(drafts)), pick);

  host.main = { ...host.main, effort: 'low' };
  await act(async () => announceSetupChange('set_route'));
  await settle();
  assert.equal(resolved(drafts).modelSelection.effort, 'high');
  assert.deepEqual(submittedDraftRoute(resolved(drafts)), pick);
});

// With no Main model saved the host has nothing of its own to run a task on:
// the last pick, which every new draft paints, has to travel with the message.
test('with no Main model saved, every draft sends the model it paints, also after another conversation and a reload', async (t) => {
  window.localStorage.clear();
  const host = installHost();
  host.main = null;
  const sent = (drafts, draftKey) => submittedDraftRoute(drafts.api().resolvedDraftPrefsFor(draftKey));
  const first = await mountDrafts(PROJECT);
  await settle();
  assert.equal(sent(first, 'default'), null, 'nothing chosen: nothing painted, nothing sent');
  assert.equal(resolved(first).modelSelection, null);

  await act(async () => first.api().stageNewTaskModelSelection(ASTRA));
  assert.deepEqual(first.api().resolvedDraftPrefsFor('d2').modelSelection, ASTRA);
  assert.deepEqual(sent(first, 'd2'), ASTRA, 'New task pressed again');
  await act(async () => first.api().rememberSessionRouteForNextTask({ provider: 'p', model: 'sol' }));
  assert.deepEqual(sent(first, 'd3'), ASTRA, "another conversation's tuning is not the pick");
  await first.unmount();

  const reloaded = await mountDrafts(PROJECT);
  t.after(() => reloaded.unmount());
  await settle();
  assert.deepEqual(reloaded.api().resolvedDraftPrefsFor('d4').modelSelection, ASTRA);
  assert.deepEqual(sent(reloaded, 'd4'), ASTRA);

  host.main = { provider: 'p', model: 'nova' };
  await act(async () => announceSetupChange('set_route'));
  await settle();
  assert.equal(reloaded.api().resolvedDraftPrefsFor('d4').modelSelection.model, 'nova');
  assert.equal(sent(reloaded, 'd4'), null, "a saved Main model is the host's to apply");

  host.main = null;
  await act(async () => announceSetupChange('set_route'));
  await settle();
  assert.deepEqual(reloaded.api().newTaskModelSelection, ASTRA, 'Main removed: the open draft paints the last pick');
  assert.deepEqual(sent(reloaded, 'd4'), ASTRA);
});

// Unknown is not "none": a user with a saved Main model, on a slow start or a
// failed read, must not have a task started on an older cached pick.
test('until the host has said whether it holds a Main model, a draft sends no route', async (t) => {
  const silent = () => new Promise(() => {});
  const failing = async () => {
    throw new Error('connection closed');
  };
  for (const [label, capability, answer] of [
    ['not answered', 'listPresets', silent],
    ['read failed', 'listPresets', failing],
    ['default not answered', 'getOnboardingStatus', silent],
    ['default read failed', 'getOnboardingStatus', failing],
  ]) {
    installHost().main = null;
    const { invokeCapability } = window.mixdogDesktop;
    window.mixdogDesktop.invokeCapability = (request) =>
      request.capability === capability ? answer() : invokeCapability(request);
    const drafts = await mountInheriting();
    assert.deepEqual(resolved(drafts).modelSelection, CACHED_HIGH, `${label}: the cached pick is painted`);
    assert.equal(submittedDraftRoute(resolved(drafts)), null, label);
    await act(async () => drafts.api().stageNewTaskModelSelection(ASTRA));
    assert.deepEqual(submittedDraftRoute(resolved(drafts)), ASTRA, `${label}: a pick made in the draft is sent`);
    await drafts.unmount();
  }

  const host = installHost();
  host.main = null;
  host.presets = [{ id: 'opus-mid', name: 'OPUS MID', provider: 'p', model: 'opus', effort: 'medium' }];
  host.default = 'opus-mid';
  const drafts = await mountInheriting();
  t.after(() => drafts.unmount());
  assert.equal(resolved(drafts).modelSelection.model, 'opus', 'an older config names another preset as Main');
  assert.equal(submittedDraftRoute(resolved(drafts)), null);
});

/** A host with the runtime's compare-and-set: the Lead takes a route only while it has none. */
function installEmptyLead() {
  const host = installHost();
  host.main = null;
  host.writes = [];
  window.mixdogDesktop.setModelRoute = async (selection, sessionId) => {
    host.writes.push([selection, sessionId]);
    const { onlyIfEmpty, ...route } = selection;
    if (!onlyIfEmpty || !host.main) {
      host.main = route;
      host.presets = [{ id: 'workflow-lead', ...route }];
    }
    return host.main;
  };
  return host;
}

const NOVA = { provider: 'p', model: 'nova', effort: 'low' };

test('the first model picked, in a new task or in a session, becomes the empty Lead at once and is never replaced', async () => {
  const { useLeadMainRoute } = await import('./workflows-main-route.ts');
  for (const [label, pick] of [
    ['new task', (api, model) => api.stageNewTaskModelSelection(model)],
    ['session', (api, model) => api.rememberSessionRouteForNextTask(model, { modelChoice: true })],
  ]) {
    window.localStorage.clear();
    const host = installEmptyLead();
    window.mixdogDesktop.getSnapshot = async () => null;
    const page = { lead: null };
    const pageRoot = createRoot(document.createElement('main'));
    const pageApi = window.mixdogDesktop;
    function WorkflowPage() {
      page.lead = useLeadMainRoute(true, pageApi)[0];
      return null;
    }
    const drafts = await mountDrafts(PROJECT);
    await act(async () => pageRoot.render(React.createElement(WorkflowPage)));
    await settle();
    assert.deepEqual(host.writes, [], `${label}: nothing is filled in before a pick`);
    assert.equal(page.lead.model, undefined);

    await act(async () => pick(drafts.api(), ASTRA));
    await settle();
    assert.deepEqual(host.writes, [[{ ...ASTRA, onlyIfEmpty: true }, undefined]], label);
    assert.equal(page.lead.model, 'astra', `${label}: an open Workflows page shows the new Lead`);

    await act(async () => pick(drafts.api(), NOVA));
    await settle();
    assert.equal(host.main.model, 'astra', `${label}: a Lead with a model stands`);
    assert.equal(host.writes.length, 1, `${label}: and is not asked again`);
    await drafts.unmount();
    await act(async () => pageRoot.unmount());
  }
});

test("tuning a session's model and picking a bot's leave the empty Lead alone", async (t) => {
  window.localStorage.clear();
  const host = installEmptyLead();
  const drafts = await mountDrafts(PROJECT);
  t.after(() => drafts.unmount());
  await settle();
  await act(async () => drafts.api().rememberSessionRouteForNextTask(ASTRA));
  await act(async () => drafts.api().rememberSessionRouteForNextTask(ASTRA, { modelChoice: true, agentChat: true }));
  await settle();
  assert.deepEqual(host.writes, []);
});

test('a start fills no empty Lead from the last pick', async (t) => {
  const host = installEmptyLead();
  const drafts = await mountInheriting();
  t.after(() => drafts.unmount());
  assert.deepEqual(host.writes, []);
  assert.deepEqual(submittedDraftRoute(resolved(drafts)), CACHED_HIGH, 'the first message still carries it');
});

test('a pick that loses the race to another window keeps its draft and leaves the winner as the Lead', async (t) => {
  window.localStorage.clear();
  const host = installEmptyLead();
  const drafts = await mountDrafts(PROJECT);
  t.after(() => drafts.unmount());
  await settle();
  // The other window's pick landed; this one has not heard of it yet.
  host.main = NOVA;
  await act(async () => drafts.api().stageNewTaskModelSelection(ASTRA));
  await settle();
  assert.equal(host.main, NOVA);
  assert.equal(resolved(drafts).modelSelection.model, 'astra', 'the pick stands for its draft');
  assert.equal(drafts.api().resolvedDraftPrefsFor('d2').modelSelection.model, 'nova', 'the next draft starts on it');
  assert.equal(drafts.api().lastNewTaskPrefs.current.modelSelection.model, 'nova');
});

test('a Lead write that fails leaves the pick to the draft, whose first message carries it', async (t) => {
  window.localStorage.clear();
  installEmptyLead();
  window.mixdogDesktop.setModelRoute = async () => {
    throw new Error('connection closed');
  };
  const drafts = await mountDrafts(PROJECT);
  t.after(() => drafts.unmount());
  await settle();
  await act(async () => drafts.api().stageNewTaskModelSelection(ASTRA));
  await settle();
  assert.deepEqual(submittedDraftRoute(resolved(drafts)), ASTRA);
});

test('a pick answered late never replaces the Lead published meanwhile', async (t) => {
  window.localStorage.clear();
  const host = installEmptyLead();
  let answer = null;
  window.mixdogDesktop.setModelRoute = () =>
    new Promise((resolve) => {
      answer = resolve;
    });
  const drafts = await mountDrafts(PROJECT);
  t.after(() => drafts.unmount());
  await settle();
  await act(async () => drafts.api().stageNewTaskModelSelection(ASTRA));
  assert.ok(answer, 'the pick was offered to the empty Lead');
  host.main = NOVA;
  await act(async () => announceSetupChange('set_route'));
  await settle();
  // The answer names a route the host held when it ran: older than nova.
  await act(async () => answer({ provider: 'p', model: 'sol' }));
  await settle();
  assert.equal(
    drafts.api().resolvedDraftPrefsFor('d2').modelSelection.model,
    'nova',
    'the inheriting draft keeps the published Lead'
  );
  assert.equal(submittedDraftRoute(drafts.api().resolvedDraftPrefsFor('d2')), null);
});

test('drafts paint the Lead from the next start on, not the older pick the cache held', async (t) => {
  const host = installHost('high');
  host.main = NOVA;
  const drafts = await mountInheriting();
  t.after(() => drafts.unmount());
  assert.equal(JSON.parse(window.localStorage.getItem(LAST_PREFS_KEY)).modelSelection.model, 'nova');
});

test('an explicit model choice replaces the next-task model', async (t) => {
  const drafts = await mountWithNextTaskModel();
  t.after(() => drafts.unmount());
  await act(async () =>
    drafts.api().rememberSessionRouteForNextTask({ provider: 'p', model: 'sol', effort: 'low' }, { modelChoice: true })
  );
  assert.equal(drafts.api().lastNewTaskPrefs.current.modelSelection.model, 'sol');
});

test("a pick named for another pane's draft stages that draft, not the focused one", async (t) => {
  window.localStorage.clear();
  const drafts = await mountDrafts(PROJECT);
  t.after(() => drafts.unmount());
  const pick = { provider: 'p', model: 'sol', effort: 'low' };
  await act(async () => {
    drafts.api().stageNewTaskProject('C:/Project/other', 'pane-b');
    drafts.api().stageNewTaskModelSelection(pick, 'pane-b');
    drafts.api().stageNewTaskWorkflow({ id: 'review', name: 'Review' }, 'pane-b');
    drafts.api().stageNewTaskOrchestrationMode('swarm', 'pane-b');
  });
  const other = drafts.api().resolvedDraftPrefsFor('pane-b');
  assert.equal(other.projectPath, 'C:/Project/other');
  assert.equal(other.sentModelSelection.model, 'sol');
  assert.deepEqual(other.workflow, { id: 'review', name: 'Review' });
  assert.equal(other.orchestrationMode, 'swarm');
  const focused = drafts.api().draftPanePrefs.current.get('default');
  assert.deepEqual(
    focused,
    { projectPath: null, modelSelection: null, workflow: null },
    'the focused draft is untouched'
  );
  assert.notEqual(drafts.api().newTaskProjectPath, 'C:/Project/other');
  assert.notEqual(drafts.api().newTaskModelSelection?.model, 'sol');
});

test('a projectless new task is No project for that draft only and leaves the next-task seed alone', async (t) => {
  window.localStorage.clear();
  const drafts = await mountDrafts(PROJECT);
  t.after(() => drafts.unmount());
  await act(async () => drafts.api().stageNewTaskProject('C:/Project/other'));
  assert.equal(drafts.api().lastNewTaskPrefs.current.projectPath, 'C:/Project/other');

  await act(async () => drafts.api().resetNewTaskDraft(null, { projectless: true }));
  assert.equal(drafts.project(), '');
  assert.equal(drafts.api().newTaskProjectPath, '');
  assert.equal(drafts.api().lastNewTaskPrefs.current.projectPath, 'C:/Project/other');
  assert.equal(
    JSON.parse(window.localStorage.getItem('mixdog.desktop-last-new-task-prefs.v2')).projectPath,
    'C:/Project/other'
  );
});
