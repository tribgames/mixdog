// A deleted bot's chat in Sessions → 보관됨: listed under the bot's name and
// face, restored with its bot, and deleted again only for good, after a plain
// question. The Sessions 봇 section rows carry the 봇 page's contact menu.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 20)));

/** window.mixdogDesktop with a bot catalog; every capability call recorded. */
function stubDesktop(view, agents = []) {
  const invoked = [];
  view.mixdogDesktop = {
    invokeCapability: async ({ capability, args }) => {
      invoked.push([capability, args]);
      if (capability === 'listAgents') return { value: agents };
      if (capability === 'getLeadStatus') return { value: { created: true } };
      return { value: null };
    },
    openAgentHome: async (agentId) => ({ sessionId: `sess_home_${agentId}` }),
  };
  return invoked;
}

const BOT = {
  id: 'sess_home_probe',
  title: 'Probe',
  preview: '',
  updatedAt: 1,
  activityAt: 1,
  messageCount: 2,
  cwd: '',
  classification: 'task',
  projectPath: null,
  agentHome: 'probe',
  agentDeleted: true,
  archived: true,
};

async function mountDeletedBot(t) {
  const { root, document } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement', 'CustomEvent'] });
  const { SessionSidebar } = await import('./session-sidebar.tsx');
  const calls = [];
  const view = document.defaultView;
  const invoked = stubDesktop(view);
  // The app's themed confirm dialog (never a native window.confirm).
  view.confirm = () => assert.fail('a native confirm box must not open');
  await act(async () =>
    root.render(
      React.createElement(SessionSidebar, {
        open: true,
        sessions: [BOT],
        sessionsReady: true,
        selection: { kind: 'new' },
        workingSessionIds: new Set(),
        onNewTask() {},
        onResumeSession() {},
        async onRenameSession() {},
        async onFavoriteSession() {},
        async onArchiveSession(id, archived) {
          calls.push(`archive:${id}:${archived}`);
        },
        async onDeleteSession(id) {
          calls.push(`delete:${id}`);
        },
      })
    )
  );
  await act(async () => document.querySelector('.sidebar-archived-toggle').click());
  const row = document.querySelector('.session-row[data-session-id="sess_home_probe"]');
  return { document, view, row, calls, invoked };
}

test("a deleted bot's archived chat shows the face and name it left and restores with its bot, from the row button and from its menu", async (t) => {
  const { document, view, row, calls, invoked } = await mountDeletedBot(t);
  assert.ok(row.querySelector('.session-row-bot-face'), 'the face the bot left');
  assert.match(row.textContent, /Probe/);
  const restores = () => invoked.filter(([name]) => name === 'restoreAgentDefinition');
  await act(async () => row.querySelector('.session-row-restore').click());
  await settle();
  assert.deepEqual(restores(), [['restoreAgentDefinition', ['probe']]]);
  assert.deepEqual(calls, [], 'not a plain unarchive');

  await act(async () =>
    row.dispatchEvent(new view.MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 5, clientY: 5 }))
  );
  const items = [...document.querySelectorAll('[role^="menuitem"]')];
  assert.ok(items.some((el) => el.textContent === 'Delete'));
  await act(async () => items.find((el) => el.textContent === 'Restore').click());
  await settle();
  assert.equal(restores().length, 2);
  assert.deepEqual(calls, []);
});

test("Restore all restores a deleted bot's archived chat with its bot, like its row does", async (t) => {
  const { document, calls, invoked } = await mountDeletedBot(t);
  await act(async () => document.querySelector('.sidebar-archived .row-overflow-trigger').click());
  await act(async () => document.querySelector('[data-action-id="restore-all"]').click());
  await settle();
  assert.deepEqual(
    invoked.filter(([name]) => name === 'restoreAgentDefinition'),
    [['restoreAgentDefinition', ['probe']]]
  );
  assert.deepEqual(calls, [], 'not a plain unarchive');
});

test("a deleted bot's archived chat is deleted only for good, after a plain question", async (t) => {
  const { document, row, calls } = await mountDeletedBot(t);
  const dialog = () => document.querySelector('.mx-dialog-card[role="alertdialog"]');
  const press = (label) =>
    act(async () => [...dialog().querySelectorAll('button')].find((el) => el.textContent === label).click());
  await act(async () => row.querySelector('.session-row-delete').click());
  await settle();
  assert.equal(dialog().querySelector('h2').textContent, 'Delete Probe for good?');
  assert.match(
    dialog().querySelector('p').textContent,
    /^Its conversation history, its schedules and webhooks, and the bot's remaining data are deleted/
  );
  await press('Cancel');
  await settle();
  assert.equal(dialog(), null);
  assert.deepEqual(calls, [], 'declined: nothing deleted');
  await act(async () => row.querySelector('.session-row-delete').click());
  await settle();
  assert.equal(
    dialog().querySelector('button.is-danger').textContent,
    'Delete',
    'destructive confirm is danger-styled'
  );
  await press('Delete');
  await settle();
  assert.equal(dialog(), null);
  assert.deepEqual(calls, ['delete:sess_home_probe']);
});
