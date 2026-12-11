// A change of the focused pane's shown tab with no gesture in the page behind it leaves one bounded line in the desktop
// log, written where the change is made; the page's user activation plays no part.
import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { usePushNotificationNavigation } from './use-push-notification-navigation.ts';
import { logViewChange, useShownView, viewLabel } from './view-change-log.ts';
import { normalizeRendererViewChangeDiagnostic } from '../main/renderer-recovery.ts';

/** The notification navigation over a pane that shows `first`: `focusDesktopSession` reveals an open tab (`open` lists
 *  them), `openSession` opens any other. `notify` is a desktop notification click, `link` an OS-handed session link,
 *  `clickLink` a session link clicked in the page. */
async function mountNavigation(t, first, open = []) {
  const { dom } = installTestDom(null, {
    jsdom: { url: 'https://mixdog.test/' },
    expose: ['navigator', 'HTMLElement', 'Event', 'CustomEvent'],
  });
  const lines = [];
  let notify;
  let link;
  window.mixdogDesktop = {
    rendererDiagnostic: (line) => lines.push(line),
    onNotificationOpenSession: (listener) => {
      notify = listener;
      return () => {};
    },
    onSessionLinkOpen: (listener) => {
      link = listener;
      return () => {};
    },
  };
  // The page was just clicked: a line must not hang on that.
  Object.defineProperty(dom.window.navigator, 'userActivation', {
    configurable: true,
    value: { isActive: true, hasBeenActive: true },
  });
  let show;
  function Harness() {
    const [selection, setSelection] = useState(first);
    show = setSelection;
    useShownView(viewLabel(selection));
    usePushNotificationNavigation({
      ready: true,
      openSession: (id) => setSelection({ kind: 'session', id }),
      focusDesktopSession: (id) => {
        if (!open.includes(id)) return false;
        setSelection({ kind: 'session', id });
        return true;
      },
      hasSession: (id) => id !== 'gone',
    });
    return null;
  }
  const root = createRoot(dom.window.document.getElementById('root'));
  await act(async () => root.render(React.createElement(Harness)));
  t.after(async () => {
    await act(async () => root.unmount());
    delete window.mixdogDesktop;
  });
  return {
    lines,
    show: (selection) => act(async () => show(selection)),
    notify: (id) => act(async () => notify(id)),
    link: (id) => act(async () => link(id)),
    clickLink: (id) =>
      act(async () =>
        window.dispatchEvent(new window.CustomEvent('mixdog:open-session-link', { detail: { sessionId: id } }))
      ),
  };
}

const room = { kind: 'session', id: 'room-planning' };

test('a notification click or an OS-handed link that changes the shown tab writes one line naming from, to and cause', async (t) => {
  const nav = await mountNavigation(t, room, ['lead-dev']);
  await nav.notify('lead-dev');
  await nav.link('bot-chat');
  assert.deepEqual(nav.lines, [
    { kind: 'view-change', from: 'session:room-planning', to: 'session:lead-dev', cause: 'notification-open' },
    { kind: 'view-change', from: 'session:lead-dev', to: 'session:bot-chat', cause: 'link-open' },
  ]);
});

test('a change the page made, a click on the shown session and one that opens nothing write no line', async (t) => {
  const nav = await mountNavigation(t, room);
  await nav.show({ kind: 'session', id: 'lead-dev' });
  await nav.clickLink('bot-chat');
  await nav.notify('bot-chat');
  await nav.notify('gone');
  assert.deepEqual(nav.lines, []);
});

test('two file tabs are told apart by a digest, and no path or title text reaches the line', (t) => {
  const notes = viewLabel({ kind: 'file', project: '/secret/project', rel: 'notes.md' });
  const plan = viewLabel({ kind: 'file', project: '/secret/project', rel: 'plan.md' });
  assert.notEqual(notes, plan);
  for (const label of [notes, plan]) assert.match(label, /^file:[0-9a-f]{8}$/);
  const lines = [];
  window.mixdogDesktop = { rendererDiagnostic: (line) => lines.push(line) };
  t.after(() => delete window.mixdogDesktop);
  logViewChange('link-open', plan, notes);
  assert.deepEqual(
    lines,
    [{ kind: 'view-change', from: notes, to: plan, cause: 'link-open' }],
    'a file-to-file change'
  );
  assert.deepEqual(normalizeRendererViewChangeDiagnostic(lines[0]), { from: notes, to: plan, cause: 'link-open' });
  // The main side keeps a label only in those shapes: a path, a title or an overlong id is no label.
  assert.deepEqual(
    normalizeRendererViewChangeDiagnostic({
      kind: 'view-change',
      from: `session:${'x'.repeat(400)}`,
      to: 'C:\\Users\\me\\file name.txt',
      cause: 'made-up',
    }),
    { from: '', to: '', cause: 'unknown' }
  );
  assert.deepEqual(
    normalizeRendererViewChangeDiagnostic({
      kind: 'view-change',
      from: 'file:notes.md',
      to: 'Quarterly plan',
      cause: 'link-open',
    }),
    { from: '', to: '', cause: 'link-open' }
  );
  assert.equal(normalizeRendererViewChangeDiagnostic({ kind: 'follow-release' }), null);
});

test('main keeps only real tab kinds and session ids the core accepts, up to their full length', () => {
  const kept = (label) =>
    normalizeRendererViewChangeDiagnostic({ kind: 'view-change', from: label, to: 'new', cause: 'link-open' }).from;
  const tabs = [
    { kind: 'new', draftId: 'd1' },
    { kind: 'project', path: 'C:\\secret' },
    { kind: 'file', project: '/p', rel: 'a.md' },
    { kind: 'studio', id: 's' },
    { kind: 'terminal', id: 't' },
    { kind: 'browser', id: 'b', url: 'https://x.test' },
    { kind: 'pull-request', project: '/p', number: 1, mode: 'overview' },
    { kind: 'diff', project: '/p', rel: 'a.md', source: 'staged' },
  ];
  for (const selection of tabs) assert.equal(kept(viewLabel(selection)), viewLabel(selection), selection.kind);
  const longest = `session:${'a'.repeat(256)}`;
  assert.equal(kept(longest), longest, 'a 256-character id');
  assert.equal(kept(`session:${'a'.repeat(200)}`), `session:${'a'.repeat(200)}`);
  for (const refused of [
    `session:${'a'.repeat(257)}`,
    'session:notes.md',
    'session:',
    'payroll:deadbeef',
    'session:a b',
  ]) {
    assert.equal(kept(refused), '', refused);
  }
});
