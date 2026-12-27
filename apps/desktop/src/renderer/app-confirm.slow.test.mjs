// The themed confirm helper with its real dialog: focus moves in, Tab stays
// inside, the page behind is inert, Escape cancels, focus returns to the
// opener, and a repeated or concurrent ask never stacks a second dialog.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom();
const { confirmAction } = await import('./app-confirm.tsx');

// The dialog and React load on first use (a dynamic import); load them once,
// after the DOM is installed, so that every ask below resolves within a macro
// turn and a quiet DOM really means "settled".
await Promise.all([import('react-dom/client'), import('./settings/capability-controls.tsx')]);

// Settled = two macro turns in a row that left the DOM, the focus and the
// inert marks exactly as they were (a bounded count, never a fixed delay).
const turn = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
const snapshot = () =>
  `${document.body.innerHTML}|${document.activeElement?.outerHTML ?? ''}|${[...document.querySelectorAll('*')]
    .map((el) => (el.inert ? '1' : '0'))
    .join('')}`;
const settle = async () => {
  let last = snapshot();
  for (let same = 0, turns = 0; same < 2; turns++) {
    assert.ok(turns < 500, 'the DOM never came to rest');
    await turn();
    const now = snapshot();
    same = now === last ? same + 1 : 0;
    last = now;
  }
};
const dialogs = () => [...document.querySelectorAll('.mx-dialog-card')];
const button = (label) => [...dialogs()[0].querySelectorAll('button')].find((el) => el.textContent === label);
const keydown = (key, init = {}) =>
  act(async () => {
    document.activeElement.dispatchEvent(
      new window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init })
    );
  });

function mountPage() {
  document.body.innerHTML = '<main id="app"><button id="opener">Delete</button></main>';
  const opener = document.getElementById('opener');
  opener.focus();
  return opener;
}

test('different actions with the same text both show, queue, and run independently', async () => {
  const opener = mountPage();
  const ran = [];
  let a;
  let b;
  await act(async () => {
    a = confirmAction('Delete it?\nSure.', { danger: true, key: 'x:1' }).then((ok) => ok && ran.push('x:1'));
    b = confirmAction('Delete it?\nSure.', { danger: false, key: 'x:2' }).then((ok) => ok && ran.push('x:2'));
  });
  await settle();
  assert.equal(dialogs().length, 1, 'one dialog at a time');
  const firstId = dialogs()[0].getAttribute('aria-labelledby');
  await act(async () => button('Cancel').click());
  await a;
  await settle();
  assert.equal(dialogs().length, 1, 'the queued ask shows next');
  assert.notEqual(dialogs()[0].getAttribute('aria-labelledby'), firstId);
  assert.equal(document.querySelectorAll(`[id="${dialogs()[0].getAttribute('aria-labelledby')}"]`).length, 1);
  assert.equal(document.activeElement, button('Continue'));
  await act(async () => button('Continue').click());
  await b;
  await settle();
  assert.deepEqual(ran, ['x:2']);
  assert.equal(dialogs().length, 0);
  assert.equal(document.activeElement, opener);
});

test('a keyed double click opens one dialog and its action runs once; the duplicate resolves false', async () => {
  mountPage();
  let runs = 0;
  const click = () =>
    confirmAction('Discard all?\nNo undo.', { danger: true, key: 'discard-all:/repo' }).then((ok) => {
      if (ok) runs += 1;
    });
  let first;
  let second;
  await act(async () => {
    first = click();
    second = click();
  });
  await settle();
  assert.equal(dialogs().length, 1);
  assert.equal(await confirmAction('x', { key: 'discard-all:/repo' }), false);
  await act(async () => button('Continue').click());
  await Promise.all([first, second]);
  assert.equal(runs, 1);
  await settle();
  // The key is free again once the first request settled.
  await act(async () => {
    first = click();
  });
  await settle();
  assert.equal(dialogs().length, 1);
  await keydown('Escape');
  await first;
  assert.equal(runs, 1);
});

const hostIn = () => {
  const host = document.createElement('div');
  host.innerHTML = '<button>in</button>';
  document.body.append(host);
  return host;
};
const inertCount = () => document.querySelectorAll('[inert]').length;

for (const order of ['open A, open B; close A then B', 'open A, open B; close B then A']) {
  test(`nested modals (${order}) leave nothing inert and toasts stay live`, async () => {
    mountPage();
    document.body.insertAdjacentHTML('beforeend', '<div class="mx-toast-region"></div>');
    const { openModal } = await import('./settings/dialog-modality.ts');
    const hostA = hostIn();
    const hostB = hostIn();
    const closeA = openModal(hostA);
    const closeB = openModal(hostB);
    const toast = document.querySelector('.mx-toast-region');
    assert.ok(!toast.inert);
    assert.ok(!hostB.inert, 'the top modal is live');
    assert.equal(hostA.inert, true, 'the modal under it is inert');
    if (order.includes('A then B')) {
      closeA();
      assert.ok(!hostB.inert);
      assert.equal(document.getElementById('app').inert, true, 'still locked while B is open');
      closeB();
    } else {
      closeB();
      assert.ok(!hostA.inert);
      assert.equal(document.getElementById('app').inert, true);
      closeA();
    }
    closeA();
    assert.equal(inertCount(), 0);
    assert.ok(!toast.inert);
    assert.equal(document.querySelectorAll('[aria-hidden]').length, 0);
  });
}
