import assert from 'node:assert/strict';
import test from 'node:test';

import { installTestDom } from './test-support/test-dom.mjs';

/** Counts document-wide discovery (a query on the document, <html> or <body>)
 *  while `run` runs. */
function countDocumentQueries(window, run) {
  const { document } = window;
  const wide = (self) => self === document || self === document.documentElement || self === document.body;
  let count = 0;
  const restore = [];
  for (const proto of [window.Document.prototype, window.Element.prototype]) {
    for (const name of ['querySelectorAll', 'querySelector', 'getElementsByTagName', 'getElementsByClassName']) {
      const original = proto[name];
      if (!original) continue;
      proto[name] = function (...args) {
        if (wide(this)) count += 1;
        return original.apply(this, args);
      };
      restore.push(() => {
        proto[name] = original;
      });
    }
  }
  try {
    run();
  } finally {
    for (const undo of restore) undo();
  }
  return count;
}

const element = (document, html) => {
  const host = document.createElement('div');
  host.innerHTML = html.trim();
  return host.firstElementChild;
};

test('a modal dialog counts from the moment it mounts or flips aria-modal, with no await between', async (t) => {
  const { document } = installTestDom(t);
  const { presentedModalDialog, modalDialogPresented } = await import('./surface-input-focus.ts');
  assert.equal(presentedModalDialog(), null);
  const dialog = element(document, '<section role="dialog" aria-modal="true"></section>');
  document.body.append(dialog);
  assert.equal(presentedModalDialog(), dialog, 'mounted: presented at once');
  dialog.setAttribute('aria-modal', 'false');
  assert.equal(modalDialogPresented(), false, 'aria-modal off: closed');
  dialog.setAttribute('aria-modal', 'true');
  assert.equal(presentedModalDialog(), dialog, 'aria-modal back on');
  dialog.remove();
  assert.equal(presentedModalDialog(), null, 'unmounted');
  // A dialog that arrives inside an inserted wrapper (a portal) counts too.
  const portal = element(document, '<div><div><section aria-modal="true"></section></div></div>');
  document.body.append(portal);
  assert.equal(presentedModalDialog(), portal.querySelector('section'));
  portal.remove();
  assert.equal(presentedModalDialog(), null);
});

test('nested and stacked dialogs: the last presented one in document order owns the keyboard', async (t) => {
  const { document } = installTestDom(t);
  const { presentedModalDialog } = await import('./surface-input-focus.ts');
  const outer = element(document, '<section id="outer" aria-modal="true"><div class="body"></div></section>');
  document.body.append(outer);
  const inner = element(document, '<section id="inner" aria-modal="true"></section>');
  outer.querySelector('.body').append(inner);
  assert.equal(presentedModalDialog(), inner, 'a confirmation inside a dialog is on top');
  inner.setAttribute('aria-modal', 'false');
  assert.equal(presentedModalDialog(), outer, 'the confirmation closed: the dialog again');
  inner.setAttribute('aria-modal', 'true');
  const sibling = element(document, '<section id="sibling" aria-modal="true"></section>');
  document.body.append(sibling);
  assert.equal(presentedModalDialog(), sibling, 'a later portal stacks above');
  // Moved to the end of the body (re-portaled): the order follows the move.
  document.body.append(outer);
  assert.equal(presentedModalDialog(), inner, 'the moved dialog is last again');
  outer.remove();
  assert.equal(presentedModalDialog(), sibling, 'the subtree removed with its nested dialog');
  sibling.remove();
  assert.equal(presentedModalDialog(), null);
});

test('after the first read, typing-time checks run no document-wide query', async (t) => {
  const { window, document } = installTestDom(t, { expose: ['Element'] });
  const { modalDialogPresented, shouldFocusComposerFromWindowKey } = await import('./surface-input-focus.ts');
  document.body.innerHTML = '<main><form class="composer"><textarea></textarea></form></main>';
  const parked = element(document, '<div inert><section aria-modal="true"></section></div>');
  document.body.append(parked);
  modalDialogPresented();
  const form = document.querySelector('form');
  const queries = countDocumentQueries(window, () => {
    for (let index = 0; index < 40; index += 1) {
      // Unrelated mutations between keystrokes (the composer re-rendering).
      form.append(document.createElement('span'));
      assert.equal(modalDialogPresented(), false);
      const event = new window.KeyboardEvent('keydown', { key: 'a' });
      Object.defineProperty(event, 'target', { value: document.body });
      assert.equal(shouldFocusComposerFromWindowKey(event), true);
    }
  });
  assert.equal(queries, 0);
});

test('a registry lists exactly what querySelectorAll lists, in document order, through mounts, moves and attribute flips', async (t) => {
  const { document } = installTestDom(t);
  const { registerElements } = await import('./element-registry.ts');
  const selector = '[role="menu"], [role="listbox"], .mx-menu, .pane-side-dock';
  const registry = registerElements(selector, ['role', 'class']);
  let seed = 7;
  const random = (n) => {
    seed = (seed * 1103515245 + 12345) % 2147483648;
    return seed % n;
  };
  const roles = [null, 'menu', 'listbox', 'option', 'dialog'];
  const classes = ['', 'mx-menu', 'pane-side-dock', 'row', 'mx-menu open'];
  const nodes = () => Array.from(document.body.querySelectorAll('*'));
  for (let step = 0; step < 400; step += 1) {
    const all = nodes();
    const pick = () => all[random(all.length)] ?? document.body;
    switch (random(6)) {
      case 0: {
        const fresh = document.createElement('div');
        fresh.innerHTML = '<div role="menu"><span class="mx-menu"></span></div><p></p>';
        pick().append(fresh);
        break;
      }
      case 1:
        if (all.length) pick().remove();
        break;
      case 2: {
        const node = pick();
        const role = roles[random(roles.length)];
        if (node !== document.body) {
          if (role) node.setAttribute('role', role);
          else node.removeAttribute('role');
        }
        break;
      }
      case 3: {
        const node = pick();
        if (node !== document.body) node.className = classes[random(classes.length)];
        break;
      }
      case 4: {
        // A move: append an existing node somewhere else (not into itself).
        const node = pick();
        const target = pick();
        if (node !== document.body && !node.contains(target)) target.prepend(node);
        break;
      }
      default:
        document.body.append(document.createElement('section'));
    }
    if (step % 3 === 0) {
      assert.deepEqual(registry.list(), Array.from(document.querySelectorAll(selector)), `step ${step}`);
    }
  }
  assert.deepEqual(registry.list(), Array.from(document.querySelectorAll(selector)));
});
