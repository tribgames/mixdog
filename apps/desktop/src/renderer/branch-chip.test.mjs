import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { dialogTitled, enter, footButton, footButtons, rowTitled } from './test-support/parts.mjs';
import { installTestDom } from './test-support/test-dom.mjs';
const { overrideConfirmAction, overridePromptAction } = await import('./app-confirm.tsx');

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement', 'Element', 'Node', 'navigator'],
});
const { createRoot } = await import('react-dom/client');
// A coarse primary pointer keeps the search field from auto-focusing.
window.matchMedia = (query) => ({
  matches: query.includes('coarse'),
  addEventListener() {},
  removeEventListener() {},
});
window.requestAnimationFrame = (callback) => window.setTimeout(callback, 0);
window.cancelAnimationFrame = (handle) => window.clearTimeout(handle);
HTMLElement.prototype.scrollIntoView = () => {};
Object.defineProperty(window, 'innerHeight', { configurable: true, value: 900 });
Object.defineProperty(window, 'innerWidth', { configurable: true, value: 1200 });

const calls = [];
let menuReply;
let projectMenuReply;
let handlers = {};
window.mixdogDesktop = {
  rendererDiagnostic() {},
  async invokeCapability(request) {
    calls.push(request);
    if (handlers[request.capability]) return { value: await handlers[request.capability](request), snapshot: null };
    if (request.capability === 'getBranchMenu') return { value: menuReply, snapshot: null };
    if (request.capability === 'getProjectBranchMenu') return { value: projectMenuReply, snapshot: null };
    throw new Error('WORKTREE_NOT_IMPLEMENTED');
  },
};

const { BranchChip } = await import('./BranchChip.tsx');
const { clearBranchMenuCache } = await import('./branch-menu.tsx');
const model = await import('./worktree-branch-model.ts');
const { initUiLanguage, setUiLanguagePreference } = await import('./i18n.ts');

const branch = (name, current = false) => ({ name, current, remote: false, upstream: '' });
const workspace = (over = {}) => ({
  projectPath: '/p',
  repoCommonDir: '/p/.git',
  cwd: '/p',
  worktreeId: null,
  branch: 'main',
  baseCommit: null,
  mergeTarget: 'main',
  revision: 3,
  transition: { state: 'idle', txId: null },
  ...over,
});
const menuFor = (over = {}) => ({
  workspace: workspace(),
  branches: [branch('main', true), branch('feat/ssh-remote'), branch('next-patch'), branch('ext-branch')],
  occupancy: [
    { branch: 'main', kind: 'current' },
    { branch: 'feat/ssh-remote', kind: 'session', sessionId: 'other-session' },
    { branch: 'next-patch', kind: 'free' },
    { branch: 'ext-branch', kind: 'external', path: '/elsewhere/ext' },
  ],
  retainedWorktree: null,
  ...over,
});
/** A Project menu with no session (getProjectBranchMenu): revision 0, real occupancy. */
const draftMenu = () =>
  menuFor({
    workspace: workspace({ revision: 0 }),
    branches: [branch('main', true), branch('dev'), branch('mixdog/held')],
    occupancy: [
      { branch: 'main', kind: 'current' },
      { branch: 'dev', kind: 'free' },
      { branch: 'mixdog/held', kind: 'session', sessionId: 'holder' },
    ],
  });
const rect = (top = 600) => ({ x: 300, y: top, left: 300, right: 460, top, bottom: top + 28, width: 160, height: 28 });

async function mount(t, props = {}, { keepCache = false, gate = null, handlers: initial = {} } = {}) {
  calls.length = 0;
  handlers = gate
    ? {
        getBranchMenu: async () => {
          await gate.promise;
          return menuReply;
        },
        ...initial,
      }
    : { ...initial };
  if (!keepCache) clearBranchMenuCache();
  menuReply ??= menuFor();
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const opened = [];
  await act(async () =>
    root.render(
      React.createElement(BranchChip, {
        sessionId: 's1',
        draftId: '',
        projectPath: '/p',
        ...props,
      })
    )
  );
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  const anchor = host.querySelector('.composer-branch-context');
  if (anchor) anchor.getBoundingClientRect = () => rect();
  return { host, opened, trigger: host.querySelector('.branch-chip-trigger') };
}
const openMenu = async (trigger) => {
  await act(async () => trigger.click());
  return document.querySelector('.branch-menu');
};
const items = (menu) => [...menu.querySelectorAll('.branch-menu-item')];
const worktreeButton = (menu) => menu.querySelector('[data-kind="worktree"]');
const worktreeBox = (menu) => menu.querySelector('.branch-menu-foot input[type="checkbox"]');
const chipIcon = (trigger) => trigger.querySelector('svg').getAttribute('class');
const settle = () => act(async () => {});
const typeBranchName = async (input, value) => {
  await act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set.call(input, value);
    input.dispatchEvent(new window.Event('input', { bubbles: true }));
  });
};
const pressBranchKey = async (input, key, options = {}) => {
  await act(async () => input.dispatchEvent(new window.KeyboardEvent('keydown', { key, bubbles: true, ...options })));
};

for (const draft of [false, true]) {
  test(`new branch opens a name dialog without native prompt (${draft ? 'draft' : 'session'})`, async (t) => {
    setUiLanguagePreference('en');
    await initUiLanguage();
    menuReply = menuFor();
    projectMenuReply = draftMenu();
    const prompt = t.mock.method(window, 'prompt', () => {
      throw new Error('prompt() is and will not be supported.');
    });
    const draftId = 'dialog-branch';
    const { trigger } = await mount(t, draft ? { sessionId: '', draftId } : {});
    if (draft) await act(async () => model.setWorktreeIntent(draftId, true));
    t.after(async () => act(async () => model.setWorktreeIntent(draftId, false)));
    const capability = draft ? 'selectProjectBranch' : 'selectBranch';
    handlers[capability] = () => {
      const updated = menuFor({ workspace: workspace({ branch: 'feat/dialog', revision: 4 }) });
      if (draft) projectMenuReply = updated;
      else menuReply = updated;
      return { revision: 4, workspace: updated.workspace };
    };
    const menu = await openMenu(trigger);
    calls.length = 0;
    await act(async () => menu.querySelector('[data-kind="create"]').click());
    const dialog = dialogTitled('New branch');
    assert.ok(dialog, 'New branch must open a separate name dialog');
    assert.equal(document.querySelector('.branch-menu'), null);
    assert.equal(dialog.getAttribute('role'), 'dialog');
    const input = rowTitled('New branch name', dialog).querySelector('input');
    assert.equal(document.activeElement, input);
    assert.equal(prompt.mock.callCount(), 0);
    assert.deepEqual(calls, []);
    await typeBranchName(input, '   ');
    await act(async () => enter(input));
    assert.deepEqual(calls, [], 'blank names must not reach the runtime');
    await typeBranchName(input, '  feat/dialog  ');
    await pressBranchKey(input, 'Enter', { isComposing: true });
    assert.deepEqual(calls, [], 'IME confirmation must not create a branch');
    if (draft) await act(async () => dialog.querySelector('[type="submit"]').click());
    else await act(async () => enter(input));
    assert.deepEqual(
      calls.filter((call) => call.capability === capability),
      draft
        ? []
        : [{ capability, args: [{ branch: 'feat/dialog', create: true, expectedRevision: 3 }], sessionId: 's1' }]
    );
    assert.equal(document.querySelector('.branch-menu'), null);
    assert.equal(dialogTitled('New branch'), null);
    assert.equal(trigger.querySelector('.branch-chip-label').textContent, 'feat/dialog');
    assert.equal(document.activeElement, trigger);
    if (draft) {
      assert.equal(model.getWorktreeIntent(draftId), true);
      assert.deepEqual(model.getBranchIntent(draftId), { branch: 'feat/dialog', create: true });
    }
  });
}

test('branch name dialog blocks duplicate requests and preserves failed names for retry', async (t) => {
  menuReply = menuFor();
  const { trigger } = await mount(t);
  let rejectCreation;
  handlers.selectBranch = () =>
    new Promise((_, reject) => {
      rejectCreation = reject;
    });
  const menu = await openMenu(trigger);
  await act(async () => menu.querySelector('[data-kind="create"]').click());
  const dialog = dialogTitled('New branch');
  const input = dialog.querySelector('input');
  assert.ok(input);
  await typeBranchName(input, 'feat/retry');
  await act(async () => enter(input));
  await act(async () => enter(input));
  await act(async () => dialog.querySelector('[type="submit"]').click());
  await pressBranchKey(input, 'Escape');
  await act(async () => {
    dialog.parentElement.dispatchEvent(new window.Event('pointerdown', { bubbles: true }));
    dialog.parentElement.dispatchEvent(new window.MouseEvent('click', { bubbles: true }));
  });
  assert.equal(dialogTitled('New branch'), dialog, 'busy creation cannot be dismissed');
  assert.equal(calls.filter((call) => call.capability === 'selectBranch').length, 1);
  await act(async () => rejectCreation(new Error('Branch creation failed')));
  assert.match(dialog.querySelector('.mx-dialog-notes').textContent, /Branch creation failed/);
  assert.equal(input.value, 'feat/retry');
  handlers.selectBranch = () => ({ workspace: workspace(), revision: 4 });
  await act(async () => enter(input));
  assert.equal(calls.filter((call) => call.capability === 'selectBranch').length, 2);
  assert.equal(document.querySelector('.branch-menu'), null);
  assert.equal(dialogTitled('New branch'), null);
});

test('occupancy: shared worktrees move this session; an unmanaged worktree branch is shown, not pickable', async (t) => {
  menuReply = menuFor();
  const { trigger, opened } = await mount(t);
  handlers.selectBranch = (request) => ({
    revision: 4,
    workspace: workspace({ branch: request.args[0].branch, revision: 4 }),
  });
  let menu = await openMenu(trigger);
  const [, used, free, external] = items(menu);
  assert.equal(used.getAttribute('data-tooltip'), null);
  // Its pick would be refused (WORKTREE_BRANCH_OCCUPIED): disabled, with where it is checked out.
  assert.equal(external.dataset.branch, 'ext-branch');
  assert.equal(external.getAttribute('aria-disabled'), 'true');
  assert.equal(external.title, 'Checked out in an unmanaged worktree: /elsewhere/ext');
  calls.length = 0;
  await act(async () => external.click());
  assert.equal(calls.filter((call) => call.capability === 'selectBranch').length, 0);
  await act(async () => items(menu)[1].click());
  assert.deepEqual(opened, []);
  assert.equal(calls.filter((call) => call.capability === 'selectBranch').length, 1);
  assert.equal(document.querySelector('.branch-menu'), null);
  menu = await openMenu(trigger);
  calls.length = 0;
  handlers.selectBranch = () => ({ revision: 4, workspace: workspace({ branch: 'next-patch', revision: 4 }) });
  await act(async () => items(menu)[2].click());
  assert.deepEqual(
    calls.filter((call) => call.capability === 'selectBranch'),
    [{ capability: 'selectBranch', args: [{ branch: 'next-patch', expectedRevision: 3 }], sessionId: 's1' }]
  );
  assert.ok(free);
});

test('large repository confirms once and resends with confirmLarge', async (t) => {
  setUiLanguagePreference('en');
  await initUiLanguage();
  menuReply = menuFor();
  const { trigger } = await mount(t);
  const prompts = [];
  overrideConfirmAction((text) => {
    prompts.push(text);
    return true;
  });
  let attempts = 0;
  handlers.requestWorktree = (request) => {
    attempts += 1;
    if (!request.args[0].confirmLarge) {
      const error = new Error('large');
      error.code = 'WORKTREE_LARGE_REPO_CONFIRM';
      error.details = { sizeBytes: 3 * 1024 ** 3 };
      throw error;
    }
    // A session's worktree is created and entered now.
    const bound = workspace({ worktreeId: 'w9', branch: 'mixdog/now', cwd: '/wt', revision: 4 });
    menuReply = menuFor({ workspace: bound });
    return { revision: 4, workspace: bound };
  };
  const menu = await openMenu(trigger);
  await act(async () => worktreeButton(menu).click());
  assert.equal(attempts, 2);
  assert.deepEqual(prompts, ['A worktree needs about 3.0 GB. Create it anyway?']);
  const sent = calls.filter((call) => call.capability === 'requestWorktree').map((call) => call.args[0]);
  assert.deepEqual(sent, [
    { expectedRevision: 3, provision: true },
    { expectedRevision: 3, provision: true, confirmLarge: true },
  ]);
  assert.equal(trigger.querySelector('.branch-chip-label').textContent, 'mixdog/now');
  assert.equal(model.getWorktreeIntent('s1'), false, 'a session keeps no client-side choice');
  menuReply = menuFor();
});

test('mid-session the chip follows the backend menu, never a stale client-side choice', async (t) => {
  setUiLanguagePreference('en');
  await initUiLanguage();
  // A worktree-bound session…
  menuReply = menuFor({
    workspace: workspace({ worktreeId: 'w1', branch: 'mixdog/fix', cwd: '/wt', revision: 5 }),
    retainedWorktree: { id: 'w1', branch: 'mixdog/fix', path: '/wt' },
  });
  // …with a leftover "Worktree" choice under its key (e.g. from a draft or an older build).
  model.setWorktreeIntent('s1', true);
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    model.setWorktreeIntent('s1', false);
  });
  const render = (refreshKey) =>
    act(async () =>
      root.render(
        React.createElement(BranchChip, {
          sessionId: 's1',
          draftId: '',
          projectPath: '/p',
          refreshKey,
        })
      )
    );
  await render('5:/wt');
  const chip = () => host.querySelector('.composer-branch-context');
  assert.equal(chip().getAttribute('data-state'), 'worktree');
  // removeWorktree returned the session to the project folder on main.
  menuReply = menuFor({ workspace: workspace({ revision: 6 }), pendingWorktree: null, retainedWorktree: null });
  await render('6:/p');
  assert.equal(chip().getAttribute('data-state'), 'branch');
  assert.equal(chip().querySelector('.branch-chip-label').textContent, 'main');
  // A choice the runtime holds for the next send shows as the intent.
  menuReply = menuFor({ pendingWorktree: { name: null } });
  await render('6:/p:pending');
  assert.equal(chip().getAttribute('data-state'), 'intent');
  menuReply = menuFor();
});

test('a declined large-repository prompt sends nothing more', async (t) => {
  menuReply = menuFor();
  const { trigger } = await mount(t);
  overrideConfirmAction(() => false);
  let attempts = 0;
  handlers.requestWorktree = () => {
    attempts += 1;
    const error = new Error('large');
    error.code = 'WORKTREE_LARGE_REPO_CONFIRM';
    throw error;
  };
  const menu = await openMenu(trigger);
  await act(async () => worktreeButton(menu).click());
  assert.equal(attempts, 1);
  assert.ok(document.querySelector('.branch-menu'));
});

test('uncommitted project files ask leave / carry / cancel and resend with carryChanges', async (t) => {
  setUiLanguagePreference('en');
  await initUiLanguage();
  menuReply = menuFor();
  const { trigger } = await mount(t);
  handlers.requestWorktree = (request) => {
    if (!request.args[0].carryChanges) {
      throw new Error(
        'Error invoking remote method: WORKTREE_DIRTY_CHOICE: dirty\n[worktree-details] {"count":3,"paths":["src/a.ts","b.md"]}'
      );
    }
    if (request.args[0].carryChanges === 'carry') {
      const error = new Error('busy');
      error.code = 'WORKTREE_BUSY_JOBS';
      throw error;
    }
    return { revision: 4, workspace: workspace({ revision: 4 }) };
  };
  const dialog = () => dialogTitled('Uncommitted files in the project folder: 3');
  const choice = (label) => footButton(label, dialog());
  const sent = () => calls.filter((call) => call.capability === 'requestWorktree').map((call) => call.args[0]);
  // The choice replaces the menu (nothing of it is drawn over the dialog);
  // Cancel sends nothing more and leaves both closed.
  let menu = await openMenu(trigger);
  await act(async () => worktreeButton(menu).click());
  assert.equal(document.querySelector('.branch-menu'), null, 'the menu closes before the dialog opens');
  assert.ok(dialog(), 'the choice opens');
  assert.deepEqual(
    footButtons(dialog()).map((node) => node.textContent),
    ['Bring changes', 'Cancel', 'Leave changes and move']
  );
  // A capped preview of the paths; the rest is marked.
  assert.deepEqual(
    [...dialog().querySelectorAll('.worktree-carry-paths li')].map((node) => node.textContent),
    ['src/a.ts', 'b.md', '…']
  );
  assert.match(dialog().querySelector('[data-choice="leave"] span').textContent, /without these edits/);
  assert.equal(document.activeElement, choice('Leave changes and move'), 'leaving the changes is the default');
  assert.ok(choice('Leave changes and move').classList.contains('is-primary'));
  await act(async () => choice('Cancel').click());
  assert.equal(dialog(), null);
  assert.deepEqual(sent(), [{ expectedRevision: 3, provision: true }]);
  assert.equal(document.querySelector('.branch-menu'), null);
  // Carry: the menu comes back with the refusal as its notice.
  calls.length = 0;
  menu = await openMenu(trigger);
  await act(async () => worktreeButton(menu).click());
  await act(async () => choice('Bring changes').click());
  assert.deepEqual(sent(), [
    { expectedRevision: 3, provision: true },
    { expectedRevision: 3, provision: true, carryChanges: 'carry' },
  ]);
  assert.equal(
    document.querySelector('.branch-menu [role="alert"]').textContent,
    'Background tasks are still running. Wait for them or stop them, then try again.'
  );
  assert.equal(dialog(), null);
  // Leave: the worktree is created and the menu stays closed.
  calls.length = 0;
  menu = document.querySelector('.branch-menu');
  await act(async () => worktreeButton(menu).click());
  await act(async () => choice('Leave changes and move').click());
  assert.deepEqual(sent().at(-1), { expectedRevision: 3, provision: true, carryChanges: 'leave' });
  assert.equal(document.querySelector('.branch-menu'), null);
});

test('busy jobs and revision conflicts become a notice; a conflict re-reads the menu', async (t) => {
  setUiLanguagePreference('en');
  await initUiLanguage();
  menuReply = menuFor();
  const { trigger } = await mount(t);
  handlers.selectBranch = () => {
    const error = new Error('busy');
    error.code = 'WORKTREE_BUSY_JOBS';
    throw error;
  };
  let menu = await openMenu(trigger);
  await act(async () => items(menu)[2].click());
  menu = document.querySelector('.branch-menu');
  assert.equal(
    menu.querySelector('[role="alert"]').textContent,
    'Background tasks are still running. Wait for them or stop them, then try again.'
  );
  handlers.selectBranch = () => {
    // The code survives IPC only inside the message text.
    throw new Error('Error invoking remote method: WORKTREE_REVISION_CONFLICT: stale');
  };
  const before = calls.filter((call) => call.capability === 'getBranchMenu').length;
  await act(async () => items(menu)[2].click());
  await settle();
  assert.equal(
    document.querySelector('.branch-menu [role="alert"]').textContent,
    'The workspace changed, so the menu was refreshed. Try again.'
  );
  assert.ok(calls.filter((call) => call.capability === 'getBranchMenu').length > before);
});

test('a missing worktree shows the recovery chip and notice', async (t) => {
  setUiLanguagePreference('en');
  await initUiLanguage();
  menuReply = menuFor({
    workspace: workspace({ worktreeId: 'w1', branch: 'mixdog/x', transition: { state: 'recovery', txId: null } }),
  });
  const { trigger } = await mount(t);
  assert.equal(trigger.querySelector('.branch-chip-label').textContent, 'Worktree missing');
  assert.equal(trigger.closest('.composer-branch-context').hasAttribute('data-recovery'), true);
});

test('a missing worktree whose project menu also fails keeps the last good menu and retries', async (t) => {
  setUiLanguagePreference('en');
  await initUiLanguage();
  // A mount adopts a menu another host read moments ago: start from no cache.
  clearBranchMenuCache();
  calls.length = 0;
  let branchMenuCalls = 0;
  handlers = {
    getBranchMenu: () => {
      branchMenuCalls += 1;
      if (branchMenuCalls === 2) throw new Error('Error invoking remote method: WORKTREE_MISSING: gone');
      return menuFor();
    },
    getProjectBranchMenu: () => {
      throw new Error('project menu failed');
    },
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    handlers = {};
  });
  const render = (refreshKey) =>
    act(async () =>
      root.render(
        React.createElement(BranchChip, {
          sessionId: 's1',
          draftId: '',
          projectPath: '/p',
          refreshKey,
        })
      )
    );
  await render('1');
  const chip = () => host.querySelector('.composer-branch-context');
  assert.equal(chip().querySelector('.branch-chip-label').textContent, 'main');
  t.mock.timers.enable({ apis: ['setTimeout'] });
  await render('2');
  assert.equal(branchMenuCalls, 2);
  assert.equal(chip().querySelector('.branch-chip-label').textContent, 'main');
  assert.equal(chip().hasAttribute('data-recovery'), false);
  // The failed fallback reports failure, so the backoff retry re-reads.
  await act(async () => t.mock.timers.tick(1000));
  assert.equal(branchMenuCalls, 3);
  assert.equal(chip().querySelector('.branch-chip-label').textContent, 'main');
});

test('a draft defers its branch selection until first send without changing the shared checkout', async (t) => {
  setUiLanguagePreference('en');
  await initUiLanguage();
  projectMenuReply = draftMenu();
  const { trigger, opened } = await mount(t, { sessionId: '', draftId: 'd-guard' });
  const menu = await openMenu(trigger);
  const rows = items(menu.querySelector('.branch-menu-list'));
  assert.deepEqual(
    rows.map((row) => Boolean(row.querySelector('svg[class*="lucide-folder-git"]'))),
    [false, true, false],
    'the real occupancy, not a guess from the branch list (the held branch leads as a worktree)'
  );
  assert.deepEqual(
    rows.map((row) => row.dataset.branch),
    ['main', 'mixdog/held', 'dev']
  );
  handlers.selectProjectBranch = () => {
    throw new Error("Error invoking remote method 'mixdog:invoke-capability': Error: WORKTREE_DIRTY: dirty");
  };
  await act(async () => menu.querySelector('[data-branch="dev"]').click());
  assert.deepEqual(
    calls.filter((call) => call.capability === 'selectProjectBranch'),
    []
  );
  assert.deepEqual(model.getBranchIntent('d-guard'), { branch: 'dev', create: false });
  assert.equal(document.querySelector('.branch-menu'), null);
  // This core does not read `newWorktree`: it opens every picked branch in a worktree, and the box says so.
  assert.equal(worktreeBox(await openMenu(trigger)).checked, true);
  await openMenu(trigger);
  let submitted;
  await act(async () => {
    await model.sendDraftWithWorktreeIntent('d-guard', async (worktree) => {
      submitted = worktree;
      return { accepted: true, sessionId: 'new-session' };
    });
  });
  assert.deepEqual(submitted, { branch: 'dev', create: false });
  assert.deepEqual(opened, []);
  assert.equal(model.getWorktreeIntent('d-guard'), false);
});

test("the box of a New Task's menu decides where the picked branch is worked on", async (t) => {
  setUiLanguagePreference('en');
  await initUiLanguage();
  projectMenuReply = { ...draftMenu(), acceptsNewWorktree: true };
  const { trigger } = await mount(t, { sessionId: '', draftId: 'd-box' });
  t.after(() => model.releaseWorktreeDraft('d-box'));
  const label = () => trigger.querySelector('.branch-chip-label').textContent;
  const labels = (menu) => [...menu.querySelectorAll('.branch-menu-label')].map((node) => node.textContent);
  const send = async (answer) => {
    let sent;
    let failure;
    await act(async () => {
      await model
        .sendDraftWithWorktreeIntent('d-box', async (worktree) => {
          sent = worktree;
          return answer();
        })
        .catch((reason) => {
          failure = reason;
        });
    });
    return { sent, failure };
  };
  const refuse = (code) => () => {
    throw new Error(`Error invoking remote method: ${code}: refused`);
  };

  // Off: the branch is worked on in the project folder, whose uncommitted changes refuse the send and keep the pick.
  let menu = await openMenu(trigger);
  assert.equal(worktreeButton(menu), null);
  assert.equal(worktreeBox(menu).checked, false);
  await act(async () => menu.querySelector('[data-branch="dev"]').click());
  assert.equal(label(), 'dev');
  assert.match(chipIcon(trigger), /git-branch/);
  const dirty = await send(refuse('WORKTREE_DIRTY'));
  assert.deepEqual(dirty.sent, { branch: 'dev', create: false, newWorktree: false });
  assert.equal(
    dirty.failure.message,
    'The project folder has uncommitted changes. Commit or stash them before switching branches.'
  );
  assert.equal(label(), 'dev');

  // On: the menu stays open, the branches are where the worktree starts, and the pick stands.
  menu = await openMenu(trigger);
  await act(async () => worktreeBox(menu).click());
  assert.equal(document.querySelector('.branch-menu'), menu);
  assert.equal(labels(menu)[0], 'Starting branch');
  assert.ok(menu.querySelector('[data-branch="dev"] [aria-label="Current"]'));
  assert.equal(label(), 'dev');
  assert.match(chipIcon(trigger), /folder-git/);
  assert.deepEqual((await send(refuse('WORKTREE_BUSY_JOBS'))).sent, {
    branch: 'dev',
    create: false,
    newWorktree: true,
  });

  // Off again, on a branch a worktree holds: the task joins that one.
  await act(async () => worktreeBox(menu).click());
  assert.equal(labels(menu).includes('Starting branch'), false);
  await act(async () => menu.querySelector('[data-branch="mixdog/held"]').click());
  assert.match(chipIcon(trigger), /folder-git/);
  assert.deepEqual((await send(() => ({ accepted: true, sessionId: 'started' }))).sent, {
    branch: 'mixdog/held',
    create: false,
    newWorktree: false,
  });
  assert.equal(label(), 'main', 'the next draft starts over');
  assert.equal((await send(() => ({ accepted: true, sessionId: 'next' }))).sent, undefined);
});

test("a New Task's choice is sent the same from the window it goes to, before that one has read a menu", async (t) => {
  t.after(() => model.releaseWorktreeDraft('d-moved'));
  /** Sent from another window: `core` answered the Project menu of the first alone. */
  const sentElsewhere = async (core, worktree) => {
    model.noteNewWorktreeSupport(core);
    model.chooseBranchIntent('d-moved', 'dev', false);
    model.chooseWorktreeIntent('d-moved', worktree);
    const choice = structuredClone(model.draftWorktreeChoice('d-moved'));
    model.releaseWorktreeDraft('d-moved');
    model.noteNewWorktreeSupport({});
    model.adoptWorktreeChoice('d-moved', choice);
    let sent;
    await model.sendDraftWithWorktreeIntent('d-moved', async (fields) => {
      sent = fields;
      return { accepted: true, sessionId: 'moved' };
    });
    return sent;
  };
  const core = { acceptsNewWorktree: true };
  assert.deepEqual(await sentElsewhere(core, false), { branch: 'dev', create: false, newWorktree: false });
  assert.deepEqual(await sentElsewhere(core, true), { branch: 'dev', create: false, newWorktree: true });
  assert.deepEqual(await sentElsewhere({}, true), { branch: 'dev', create: false }, 'an older core refuses the field');
});

test('the worktrees of past work wait behind one row with their count, and a search finds them', async (t) => {
  setUiLanguagePreference('en');
  await initUiLanguage();
  const held = (name, inUse) => ({ branch: name, kind: 'session', sessionId: `s-${name}`, inUse });
  menuReply = menuFor({
    branches: ['main', 'busy', 'old-a', 'mine', 'old-b'].map((name) => branch(name, name === 'main')),
    occupancy: [
      { branch: 'main', kind: 'current' },
      held('busy', true),
      held('old-a', false),
      { ...held('mine', false), sessionId: 's1' },
      held('old-b', false),
    ],
  });
  t.after(() => {
    menuReply = menuFor();
  });
  const { trigger } = await mount(t);
  const menu = await openMenu(trigger);
  const shown = () => [...menu.querySelectorAll('[data-branch]')].map((row) => row.dataset.branch);
  assert.deepEqual(shown(), ['main', 'busy', 'mine'], "in use, and this session's own");
  const fold = menu.querySelector('[data-group="past"] button');
  assert.equal(fold.textContent, 'Past worktrees: 2');
  await act(async () => fold.click());
  assert.deepEqual(shown(), ['main', 'busy', 'mine', 'old-a', 'old-b']);
  await act(async () => fold.click());
  await typeBranchName(menu.querySelector('input[type="search"]'), 'old');
  assert.deepEqual(shown(), ['old-a', 'old-b']);
});

test('a folder without Git offers no worktree box to press', async (t) => {
  setUiLanguagePreference('en');
  await initUiLanguage();
  projectMenuReply = menuFor({
    workspace: workspace({ repoCommonDir: null, branch: null }),
    branches: [],
    occupancy: [],
    acceptsNewWorktree: true,
  });
  const { trigger } = await mount(t, { sessionId: '', draftId: 'd-plain' });
  const box = worktreeBox(await openMenu(trigger));
  assert.equal(box.disabled, true);
  assert.equal(box.closest('[title]').title, 'This folder does not support worktrees.');
});

test('dock checkout and create go through the guarded project checkout with readable refusals', async () => {
  setUiLanguagePreference('en');
  await initUiLanguage();
  const { branchActions } = await import('./source-control-actions.ts');
  const runs = [];
  const errors = [];
  const ctx = {
    api: {
      gitCheckoutBranch: () => assert.fail('raw checkout bypasses the guard'),
      gitCreateBranch: () => assert.fail('raw create bypasses the guard'),
    },
    projectPath: '/p',
    run: (key, action) =>
      runs.push(
        Promise.resolve()
          .then(action)
          .catch((error) => errors.push([key, error.message]))
      ),
    setError: () => {},
  };
  const actions = branchActions(ctx, {
    branchQuery: 'feature/new',
    closePicker() {},
    exitMergeMode() {},
    currentBranch: 'main',
  });
  calls.length = 0;
  handlers = {
    selectProjectBranch: (request) => {
      const [input] = request.args;
      if (input.branch === 'dirty') throw new Error('Error invoking remote method: WORKTREE_DIRTY: dirty');
      if (input.branch === 'busy') throw new Error('Error invoking remote method: WORKTREE_BUSY_JOBS: busy');
      return { branch: input.branch.replace(/^origin\//, ''), changed: true };
    },
  };
  actions.checkoutBranch(branch('dev'));
  actions.checkoutBranch({ ...branch('origin/review'), remote: true });
  actions.createBranchFromFilter();
  actions.checkoutBranch(branch('dirty'));
  actions.checkoutBranch(branch('busy'));
  await Promise.all(runs);
  assert.deepEqual(
    calls.filter((call) => call.capability === 'selectProjectBranch').map((call) => call.args[0]),
    [
      { projectPath: '/p', branch: 'dev' },
      { projectPath: '/p', branch: 'origin/review', remote: true },
      { projectPath: '/p', branch: 'feature/new', create: true },
      { projectPath: '/p', branch: 'dirty' },
      { projectPath: '/p', branch: 'busy' },
    ]
  );
  assert.deepEqual(errors, [
    [
      'branch-checkout:dirty',
      'The project folder has uncommitted changes. Commit or stash them before switching branches.',
    ],
    ['branch-checkout:busy', 'Background tasks are still running. Wait for them or stop them, then try again.'],
  ]);
});

test('the dock merge goes through mergeProjectBranch with the confirmed target, never a raw git merge', async () => {
  setUiLanguagePreference('en');
  await initUiLanguage();
  const { branchActions } = await import('./source-control-actions.ts');
  const runs = [];
  const results = [];
  const ctx = {
    api: { gitMergeBranch: () => assert.fail('a raw merge bypasses the guard') },
    projectPath: '/p',
    run: (key, action) =>
      runs.push(
        Promise.resolve()
          .then(action)
          .then((value) => results.push([key, 'ok', value]))
          .catch((error) => results.push([key, 'error', error.message]))
      ),
    setError: () => {},
  };
  overrideConfirmAction(() => true);
  try {
    const actions = branchActions(ctx, {
      branchQuery: '',
      closePicker() {},
      exitMergeMode() {},
      currentBranch: 'main',
    });
    calls.length = 0;
    handlers = {
      mergeProjectBranch: (request) => {
        const [input] = request.args;
        if (input.branch === 'moved') {
          throw new Error(
            'Error invoking remote method: WORKTREE_TARGET_MISMATCH: moved\n[worktree-details] {"target":"main"}'
          );
        }
        if (input.branch === 'clash') return { merged: false, commit: null, target: 'main', conflicts: ['a.txt'] };
        return { merged: true, commit: 'abcdef0123456789', target: 'main' };
      },
    };
    actions.mergeIntoCurrent(branch('feature'));
    actions.mergeIntoCurrent(branch('moved'));
    actions.mergeIntoCurrent(branch('clash'));
    await new Promise((resolve) => setTimeout(resolve, 0));
    await Promise.all(runs);
  } finally {
    overrideConfirmAction(null);
  }
  assert.deepEqual(
    calls.filter((call) => call.capability === 'mergeProjectBranch').map((call) => call.args[0]),
    [
      { projectPath: '/p', branch: 'feature', target: 'main' },
      { projectPath: '/p', branch: 'moved', target: 'main' },
      { projectPath: '/p', branch: 'clash', target: 'main' },
    ]
  );
  assert.deepEqual(results, [
    ['branch-merge:feature', 'ok', 'Merged feature into main (abcdef01).'],
    ['branch-merge:moved', 'error', 'The project folder switched to another branch. Check the target and merge again.'],
    ['branch-merge:clash', 'error', 'Nothing was merged. Conflicting files: a.txt'],
  ]);
});

test('opening a history commit as a branch is the guarded checkout with a start commit; the remote shim has no raw path', async () => {
  setUiLanguagePreference('en');
  await initUiLanguage();
  const { historyCommitActions } = await import('./source-control-actions.ts');
  const runs = [];
  const results = [];
  const ctx = {
    api: {
      gitCreateBranchAtCommit: () => assert.fail('a raw create bypasses the guard'),
      gitCheckoutCommit: () => assert.fail('a raw detached checkout bypasses the guard'),
    },
    projectPath: '/p',
    run: (key, action) =>
      runs.push(
        Promise.resolve()
          .then(action)
          .then(() => results.push([key, 'ok']))
          .catch((error) => results.push([key, error.message]))
      ),
    setError: () => {},
  };
  const names = ['from-history', 'dirty-try'];
  overridePromptAction(() => names.shift());
  overrideConfirmAction(() => true);
  const entry = { hash: 'a'.repeat(40), shortHash: 'aaaaaaa', subject: 'Base' };
  try {
    const actions = historyCommitActions(ctx, { commitMessage: '', clearCommitDraft() {} });
    calls.length = 0;
    handlers = {
      selectProjectBranch: (request) => {
        const [input] = request.args;
        if (input.branch === 'dirty-try') throw new Error('Error invoking remote method: WORKTREE_DIRTY: dirty');
        if (input.detach) return { branch: null, changed: true, commit: input.detach, detached: true };
        return { branch: input.branch, changed: true };
      },
    };
    actions.createBranchAtCommit(entry);
    actions.createBranchAtCommit(entry);
    actions.checkoutCommit(entry);
    await new Promise((resolve) => setTimeout(resolve, 0));
    await Promise.all(runs);
    // A session working in the folder refuses the detached checkout readably.
    handlers.selectProjectBranch = () => {
      throw new Error('Error invoking remote method: WORKTREE_BUSY_JOBS: folder in use');
    };
    runs.length = 0;
    actions.checkoutCommit(entry);
    await new Promise((resolve) => setTimeout(resolve, 0));
    await Promise.all(runs);
  } finally {
    overridePromptAction(null);
    overrideConfirmAction(null);
  }
  assert.deepEqual(
    calls.filter((call) => call.capability === 'selectProjectBranch').map((call) => call.args[0]),
    [
      { projectPath: '/p', branch: 'from-history', create: true, startPoint: 'a'.repeat(40) },
      { projectPath: '/p', branch: 'dirty-try', create: true, startPoint: 'a'.repeat(40) },
      { projectPath: '/p', detach: 'a'.repeat(40) },
      { projectPath: '/p', detach: 'a'.repeat(40) },
    ]
  );
  assert.deepEqual(results, [
    [`branch-create-at:${'a'.repeat(40)}`, 'ok'],
    [
      `branch-create-at:${'a'.repeat(40)}`,
      'The project folder has uncommitted changes. Commit or stash them before switching branches.',
    ],
    [`checkout-commit:${'a'.repeat(40)}`, 'ok'],
    [
      `checkout-commit:${'a'.repeat(40)}`,
      'Background tasks are still running. Wait for them or stop them, then try again.',
    ],
  ]);
});

test('typed failures carry their details across IPC: disk sizes and the holder path', () => {
  const disk = model.worktreeFailure(
    new Error(
      'Error invoking remote method: WORKTREE_DISK_INSUFFICIENT: no space\n[worktree-details] {"requiredBytes":3221225472,"freeBytes":1073741824}'
    )
  );
  assert.equal(disk.code, 'WORKTREE_DISK_INSUFFICIENT');
  assert.equal(disk.message, 'Error invoking remote method: WORKTREE_DISK_INSUFFICIENT: no space');
  assert.equal(
    model.worktreeFailureText(disk),
    'Not enough free disk space to create the worktree (3.0 GB needed, 1.0 GB free).'
  );
  const none = model.worktreeFailure(
    new Error('WORKTREE_DISK_INSUFFICIENT: full\n[worktree-details] {"requiredBytes":3221225472,"freeBytes":0}')
  );
  assert.equal(
    model.worktreeFailureText(none),
    'Not enough free disk space to create the worktree (3.0 GB needed, 0 B free).'
  );
  const occupied = model.worktreeFailure(
    new Error('WORKTREE_BRANCH_OCCUPIED: taken\n[worktree-details] {"branch":"dev","path":"/elsewhere/dev"}')
  );
  assert.equal(model.worktreeFailureText(occupied), 'This branch is already checked out in /elsewhere/dev.');
  assert.equal(
    model.worktreeFailureText(model.worktreeFailure(new Error('WORKTREE_BRANCH_OCCUPIED: taken'))),
    'This branch is already checked out in another worktree.'
  );
  const missing = (text) => model.worktreeFailureText(model.worktreeFailure(new Error(`WORKTREE_MISSING: ${text}`)));
  assert.equal(missing('Branch does not exist.'), 'This branch no longer exists.');
  assert.equal(missing('The local branch no longer exists.'), 'This branch no longer exists.');
  assert.equal(
    missing('The managed worktree no longer exists.\n[worktree-details] {"path":"/wt"}'),
    'The worktree folder is missing. Pick a project branch to continue.'
  );
  const kept =
    "The worktree's branch feat no longer exists. Its uncommitted changes are kept in git, branch feat: refs/mixdog/archives/wt/a1";
  assert.equal(missing(`${kept}\n[worktree-details] {"path":"/wt"}`), kept);
  assert.equal(
    model.worktreeFailureText(model.worktreeFailure(new Error('WORKTREE_REMOVAL_INCOMPLETE: partly'))),
    'The worktree could not be removed completely because a file is still in use. Close it and remove the worktree again.'
  );
});

const codedNewTaskError = (code) =>
  new Error(`Error invoking remote method 'mixdog:submit-new-task': Error: ${code}: refused`);

test('a New Task first send to a large repository confirms once and resends with confirmLarge', async () => {
  const sent = [];
  const prompts = [];
  const result = await model.submitDraftWithWorktree(
    async (worktree) => {
      sent.push(worktree);
      if (!worktree.confirmLarge) throw codedNewTaskError('WORKTREE_LARGE_REPO_CONFIRM');
      return 'accepted';
    },
    true,
    (message) => {
      prompts.push(message);
      return true;
    }
  );
  assert.equal(result, 'accepted');
  assert.deepEqual(sent, [{}, { confirmLarge: true }]);
  assert.equal(prompts.length, 1);
});

test('a declined large-repository confirmation sends nothing again and the caller keeps the draft', async () => {
  const declined = [];
  assert.equal(
    await model.submitDraftWithWorktree(
      async (worktree) => {
        declined.push(worktree);
        throw codedNewTaskError('WORKTREE_LARGE_REPO_CONFIRM');
      },
      true,
      () => false
    ),
    null
  );
  assert.deepEqual(declined, [{}]);
});

test('a New Task first send rejects disk and busy refusals with their readable text', async () => {
  setUiLanguagePreference('en');
  await initUiLanguage();
  for (const [code, text] of [
    ['WORKTREE_DISK_INSUFFICIENT', 'Not enough free disk space to create the worktree.'],
    ['WORKTREE_BUSY_JOBS', 'Background tasks are still running. Wait for them or stop them, then try again.'],
  ]) {
    await assert.rejects(
      model.submitDraftWithWorktree(
        async () => {
          throw codedNewTaskError(code);
        },
        true,
        () => true
      ),
      { message: text }
    );
  }
});
