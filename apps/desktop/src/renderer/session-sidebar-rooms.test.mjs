// The Sessions 봇 section lists group rooms right under the bots; a click
// opens the room through the same callback as a bot row.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const AVATAR = { kind: 'mascot', species: 'dog', accessory: 'none', expression: 'calm', color: 'blue' };
const member = (id) => ({ id, name: id, avatar: AVATAR });
const room = (sessionId, name, indicator) => ({
  sessionId,
  name,
  indicator,
  room: { id: `room_${sessionId}`, members: ['a', 'b'] },
  members: [member('a'), member('b')],
});
const CONTACT = { agentId: 'watcher', name: 'Watcher', avatar: AVATAR, session: { id: 'sess_w' } };

test('rooms render after the bots, with indicators, and a click opens the room', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement', 'CustomEvent'] });
  const { agentsSection } = await import('./session-sidebar-sections.tsx');
  const opened = [];
  const render = (rooms) =>
    act(async () =>
      root.render(
        agentsSection({
          contacts: [CONTACT],
          rooms,
          open: true,
          onToggleOpen() {},
          selectedSessionId: 'sess_r1',
          onOpenAgent() {},
          onOpenRoom: (row) => opened.push(row.sessionId),
        })
      )
    );
  await render([room('sess_r1', 'Alpha', undefined), room('sess_r2', 'Beta', { kind: 'unread' })]);
  const rows = [...document.querySelectorAll('.sidebar-agents .agent-session-row')];
  assert.deepEqual(
    rows.map((row) => row.textContent.trim()),
    ['Watcher', 'Alpha', 'Beta']
  );
  assert.ok(rows[1].classList.contains('selected'));
  assert.ok(rows[1].querySelector('.session-row-slot-room svg'), 'a room leads with the people glyph');
  assert.ok(rows[2].querySelector('.session-row-unread-dot'));
  await act(async () => rows[2].querySelector('button').click());
  assert.deepEqual(opened, ['sess_r2']);
  await render([]);
  assert.equal(document.querySelectorAll('[data-agent-room]').length, 0);
});

test('Bots render as one row per bot: avatar, name and status, click opens it', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement', 'CustomEvent'] });
  const { agentsSection } = await import('./session-sidebar-sections.tsx');
  const opened = [];
  const contact = (agentId, name) => ({ agentId, name, avatar: AVATAR, session: { id: `sess_${agentId}` } });
  const contacts = [contact('a', 'Alpha'), contact('b', 'Beta'), contact('c', 'Gamma'), contact('d', 'Delta')];
  const status = { sess_b: 'running', sess_c: 'needs-you', sess_d: 'unread' };
  await act(async () =>
    root.render(
      agentsSection({
        contacts,
        open: true,
        onToggleOpen() {},
        selectedSessionId: 'sess_a',
        attentionOf: (id) => status[id] ?? '',
        onOpenAgent: (c) => opened.push(c.agentId),
      })
    )
  );
  const items = [...document.querySelectorAll('.agent-session-list > .agent-session-row')];
  assert.equal(items.length, 4, 'one row per bot');
  assert.equal(document.querySelectorAll('.agent-strip-item').length, 0, 'no avatar strip');
  assert.deepEqual(
    items.map((item) => item.querySelector('.session-row-copy b').textContent),
    ['Alpha', 'Beta', 'Gamma', 'Delta']
  );
  assert.ok(items[0].classList.contains('selected'));
  assert.ok(!items[1].classList.contains('selected'));
  assert.ok(items[1].querySelector('.session-row-spinner'), 'running mark');
  assert.ok(items[2].querySelector('.session-attention-glyph[data-status="needs-you"]'), 'needs-you mark');
  assert.ok(items[3].querySelector('.session-row-unread-dot'), 'unread mark');
  await act(async () => items[2].querySelector('.session-row-main').click());
  assert.deepEqual(opened, ['c']);
});
