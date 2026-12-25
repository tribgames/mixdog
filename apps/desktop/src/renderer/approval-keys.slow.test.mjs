import assert from 'node:assert/strict';
import test from 'node:test';

import {
  act,
  card,
  comment,
  createRoot,
  dom,
  mount,
  React,
  settle,
  setWindowFocus,
} from './test-support/approval-card-env.mjs';

test('keys: Enter allows once and Esc denies, never while typing, never a held or immediate key', async () => {
  const c = card({ ...comment, id: 'k1' });
  const ui = await mount(c.element);
  try {
    const allow = ui.button('Allow just once');
    assert.equal(ui.doc.activeElement, allow);
    await ui.key('Enter', {}, allow);
    assert.deepEqual(c.decisions, [], 'a key right after the card appears does nothing');
    await settle();
    allow.blur();
    await ui.key('Enter', { repeat: true }, ui.doc.body);
    assert.deepEqual(c.decisions, [], 'a held (repeating) key does nothing');
    const box = ui.doc.querySelector('.approval-edit textarea');
    box.focus();
    await ui.key('Enter', {}, box);
    await ui.key('Escape', {}, box);
    assert.deepEqual(c.decisions, [], 'shortcuts are off while typing');
    assert.equal(ui.doc.querySelector('.approval-deny'), null);
    box.blur();
    ui.doc.querySelector('.approval-prompt').focus();
    await settle();
    await ui.key('Enter', {}, ui.doc.querySelector('.approval-prompt'));
    assert.deepEqual(c.decisions, [{ approved: true }], 'Enter inside the card allows once');
  } finally {
    await ui.done();
  }
});

test('Esc with focus inside the card denies at once with no reason, once', async () => {
  const c = card({ ...comment, id: 'k2' });
  const ui = await mount(c.element);
  try {
    await settle();
    const section = ui.doc.querySelector('.approval-prompt');
    section.focus();
    await ui.key('Escape', {}, section);
    assert.deepEqual(c.decisions, [{ approved: false }]);
    assert.equal(ui.doc.querySelector('.approval-deny'), null, 'no reason screen');
    await ui.key('Escape', {}, section);
    assert.equal(c.decisions.length, 1, 'a second Esc does not deny again');
  } finally {
    await ui.done();
  }
});

test('the composer caret is never taken: a card that appears while typing leaves focus there', async () => {
  const input = dom.window.document.createElement('textarea');
  dom.window.document.querySelector('.conversation').append(input);
  input.focus();
  const c = card({ ...comment, id: 'f1' });
  const ui = await mount(c.element);
  try {
    assert.equal(ui.doc.activeElement, input);
    await settle();
    await ui.key('Enter', {}, input);
    await ui.key('Escape', {}, input);
    assert.deepEqual(c.decisions, []);
    assert.equal(ui.doc.querySelector('.approval-deny'), null);
  } finally {
    await ui.done();
    input.remove();
  }
});

// Focus on a stray, non-editable element of the card's own conversation (a
// transcript row), or of another pane.
function strayElement(parent) {
  const node = dom.window.document.createElement('div');
  node.tabIndex = 0;
  parent.append(node);
  return node;
}
const focusOn = (node) => act(async () => node.focus());
const blurAll = () => act(async () => dom.window.document.activeElement?.blur());

test('keys answer while focus is on a non-editable element of the same conversation; Esc denies', async () => {
  const doc = dom.window.document;
  const stray = strayElement(doc.querySelector('.conversation'));
  const c = card({ ...comment, id: 'sk1' });
  const ui = await mount(c.element);
  try {
    await settle();
    await focusOn(stray);
    await setWindowFocus(false);
    await ui.key('Enter', {}, stray);
    await ui.key('Escape', {}, stray);
    assert.deepEqual(c.decisions, [], 'a window that lost focus answers no key: a dispatched Enter / Esc does nothing');
    await setWindowFocus(true);
    await ui.key('Escape', {}, stray);
    assert.deepEqual(c.decisions, [], 'nor does the key that comes with its return');
    await settle();
    await ui.key('Escape', {}, stray);
    assert.deepEqual(c.decisions, [{ approved: false }], 'Esc denies once');
  } finally {
    await ui.done();
    stray.remove();
  }
});

test('Enter allows from a non-editable element of the same conversation, and when nothing holds focus', async () => {
  const doc = dom.window.document;
  const stray = strayElement(doc.querySelector('.conversation'));
  try {
    for (const focusFirst of [true, false]) {
      const c = card({ ...comment, id: `se${focusFirst}` });
      const ui = await mount(c.element);
      try {
        await settle();
        if (focusFirst) await focusOn(stray);
        else await blurAll();
        await ui.key('Enter', {}, focusFirst ? stray : doc.body);
        assert.deepEqual(c.decisions, [{ approved: true }]);
      } finally {
        await ui.done();
      }
    }
  } finally {
    stray.remove();
  }
});

test('a focused button, link or widget elsewhere in the pane keeps its own Enter: no approval, its click runs', async () => {
  const doc = dom.window.document;
  const pane = doc.querySelector('.conversation');
  const make = (tag, attrs = {}) => {
    const node = doc.createElement(tag);
    for (const [name, value] of Object.entries(attrs)) node.setAttribute(name, value);
    pane.append(node);
    return node;
  };
  const controls = [
    make('button', { type: 'button' }),
    make('a', { href: '#row' }),
    make('div', { role: 'button', tabindex: '0' }),
    make('div', { role: 'menuitem', tabindex: '0' }),
    make('span', { role: 'tab', tabindex: '0' }),
  ];
  const plain = [make('div', { role: 'log', tabindex: '0' }), make('div', { tabindex: '0' })];
  const c = card({ ...comment, id: 'ctl1' });
  const ui = await mount(c.element);
  try {
    await settle();
    for (const control of controls) {
      let clicks = 0;
      control.addEventListener('click', () => clicks++);
      control.addEventListener('keydown', (event) => {
        // What the browser does for Enter on a button or link, unless the keydown was cancelled.
        if (!event.defaultPrevented && event.key === 'Enter') control.click();
      });
      await focusOn(control);
      await ui.key('Enter', {}, control);
      assert.deepEqual(c.decisions, [], 'Enter does not approve');
      assert.equal(clicks, 1, 'the control still gets its Enter');
    }
    await focusOn(controls[0]);
    await ui.key('Escape', {}, controls[0]);
    assert.deepEqual(c.decisions, [], 'nor does Esc deny');
    await focusOn(plain[0]);
    await settle();
    await ui.key('Enter', {}, plain[0]);
    assert.deepEqual(c.decisions, [{ approved: true }], 'a non-interactive element still hands Enter to the card');
  } finally {
    await ui.done();
    for (const node of [...controls, ...plain]) node.remove();
  }
});

test('a focused keyboard-owning composite widget or embedded surface keeps its keys: no approval', async () => {
  const doc = dom.window.document;
  const pane = doc.querySelector('.conversation');
  const make = (tag, attrs = {}, parent = pane) => {
    const node = doc.createElement(tag);
    for (const [name, value] of Object.entries(attrs)) node.setAttribute(name, value);
    parent.append(node);
    return node;
  };
  const inner = (host) => make('span', { tabindex: '0' }, host);
  const widgets = [
    make('div', { role: 'listbox', tabindex: '0' }),
    make('div', { role: 'menu', tabindex: '0' }),
    make('div', { role: 'menubar', tabindex: '0' }),
    make('div', { role: 'tablist', tabindex: '0' }),
    make('div', { role: 'tree', tabindex: '0' }),
    make('div', { role: 'treegrid', tabindex: '0' }),
    make('div', { role: 'grid', tabindex: '0' }),
    make('div', { role: 'radiogroup', tabindex: '0' }),
    make('div', { role: 'toolbar', tabindex: '0' }),
    make('div', { role: 'spinbutton', tabindex: '0' }),
    make('div', { role: 'slider', tabindex: '0' }),
    make('div', { role: 'textbox', tabindex: '0' }),
    make('div', { role: 'searchbox', tabindex: '0' }),
    make('div', { role: 'someFutureWidget', tabindex: '0' }),
    make('div', { 'aria-activedescendant': 'x', tabindex: '0' }),
    make('div', { contenteditable: 'true', tabindex: '0' }),
    make('iframe', { tabindex: '0' }),
    inner(make('div', { class: 'monaco-editor' })),
    inner(make('div', { class: 'xterm' })),
    inner(make('div', { role: 'listbox' })),
    // A role-less focusable child of a keyboard-owning role the list does not name.
    inner(make('div', { role: 'application' })),
    inner(make('div', { role: 'someFutureWidget' })),
  ];
  const c = card({ ...comment, id: 'cw1' });
  const ui = await mount(c.element);
  try {
    await settle();
    for (const widget of widgets) {
      await focusOn(widget);
      assert.equal(doc.activeElement, widget, `${widget.outerHTML} takes focus`);
      await ui.key('Enter', {}, widget);
      await ui.key('Escape', {}, widget);
      assert.deepEqual(c.decisions, [], `no decision from ${widget.outerHTML}`);
    }
  } finally {
    await ui.done();
    for (const node of pane.querySelectorAll(
      '[role], [aria-activedescendant], [contenteditable], iframe, .monaco-editor, .xterm'
    )) {
      if (!node.closest('.approval-prompt')) node.remove();
    }
  }
});

test('the conversation scope itself with an unknown role closes the keys; a passive descendant keeps them', async () => {
  const doc = dom.window.document;
  const pane = doc.querySelector('.conversation');
  const child = doc.createElement('div');
  child.setAttribute('tabindex', '0');
  pane.append(child);
  const c = card({ ...comment, id: 'sr1' });
  const ui = await mount(c.element);
  try {
    await settle();
    await focusOn(child);
    await ui.key('Enter', {}, child);
    assert.deepEqual(c.decisions, [{ approved: true }], 'no role on the scope: Enter answers');
  } finally {
    await ui.done();
  }
  const c2 = card({ ...comment, id: 'sr2' });
  const ui2 = await mount(c2.element);
  pane.setAttribute('role', 'application');
  try {
    await settle();
    await focusOn(child);
    await ui2.key('Enter', {}, child);
    await ui2.key('Escape', {}, child);
    assert.deepEqual(c2.decisions, [], 'an unknown role on the scope closes the keys');
  } finally {
    pane.removeAttribute('role');
    await ui2.done();
    child.remove();
  }
});

test('a modal inserted in a nested portal, with no focus change, takes the keys; once removed they answer again', async () => {
  const doc = dom.window.document;
  const c = card({ ...comment, id: 'np1' });
  const ui = await mount(c.element);
  const pause = () => act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  const host = doc.createElement('div');
  const layer = doc.createElement('div');
  const dialog = doc.createElement('section');
  dialog.setAttribute('role', 'dialog');
  dialog.setAttribute('aria-modal', 'true');
  doc.body.append(host);
  try {
    await act(async () => settle());
    // Unrelated streaming inserts under the body's subtree change nothing.
    host.append(doc.createElement('p'));
    await pause();
    // A dialog three levels down, inside a wrapper that is itself inserted.
    layer.append(doc.createElement('div'));
    layer.firstChild.append(dialog);
    host.append(layer);
    await pause();
    await ui.key('Escape', {}, doc.activeElement);
    assert.deepEqual(c.decisions, [], 'a nested modal arrived: no key answers the card');
    layer.remove();
    await pause();
    // A dialog node nested directly under an existing element.
    host.append(dialog);
    await pause();
    await ui.key('Escape', {}, doc.activeElement);
    assert.deepEqual(c.decisions, []);
    dialog.remove();
    await pause();
    await ui.key('Escape', {}, doc.activeElement);
    assert.deepEqual(c.decisions, [{ approved: false }], 'the modal is gone: Esc denies');
  } finally {
    host.remove();
    await ui.done();
  }
});

test('the keys follow focus when the focused element is removed from the pane', async () => {
  const doc = dom.window.document;
  const control = doc.createElement('button');
  doc.querySelector('.conversation').append(control);
  const c = card({ ...comment, id: 'rm1' });
  const ui = await mount(c.element);
  try {
    await settle();
    await focusOn(control);
    await act(async () => {
      control.remove();
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    assert.equal(doc.activeElement, doc.body);
    await ui.key('Enter', {}, doc.body);
    assert.deepEqual(c.decisions, [], 'the Enter that was meant for it does nothing');
    await settle();
    await ui.key('Enter', {}, doc.body);
    assert.deepEqual(c.decisions, [{ approved: true }], 'nothing holds focus any more, so the keys are back');
  } finally {
    await ui.done();
  }
});

test('Shift+Enter and Shift+Esc are not Enter and Esc: no approval from the body or a plain pane element', async () => {
  const doc = dom.window.document;
  const stray = strayElement(doc.querySelector('.conversation'));
  const c = card({ ...comment, id: 'sh1' });
  const ui = await mount(c.element);
  try {
    await settle();
    await focusOn(stray);
    await ui.key('Enter', { shiftKey: true }, stray);
    await ui.key('Escape', { shiftKey: true }, stray);
    await blurAll();
    await ui.key('Enter', { shiftKey: true }, doc.body);
    await ui.key('Escape', { shiftKey: true }, doc.body);
    assert.deepEqual(c.decisions, []);
    await ui.key('Enter', {}, doc.body);
    assert.deepEqual(c.decisions, [{ approved: true }], 'plain Enter still allows');
  } finally {
    await ui.done();
    stray.remove();
  }
});

test('the keys wait out the settle window after mount and after any decision, then answer', async () => {
  const { noteApprovalDecision } = await import('./approval-prompt.tsx');
  const doc = dom.window.document;
  const c = card({ ...comment, id: 'st1' });
  const ui = await mount(c.element);
  try {
    assert.equal(doc.activeElement, ui.row(2), 'focus is in the card');
    await ui.key('Escape', {}, doc.activeElement);
    assert.deepEqual(c.decisions, [], 'no key right after mount');
    await act(async () => settle());
    await act(async () => noteApprovalDecision());
    await ui.key('Escape', {}, doc.activeElement);
    assert.deepEqual(c.decisions, [], 'another card was decided: settling again');
    await act(async () => settle());
    await ui.key('Escape', {}, doc.activeElement);
    assert.deepEqual(c.decisions, [{ approved: false }], 'Esc answers once it ends');
  } finally {
    await ui.done();
  }
});

test('an open modal dialog takes the keys away; a parked one does not', async () => {
  const doc = dom.window.document;
  const c = card({ ...comment, id: 'md1' });
  const ui = await mount(c.element);
  const pause = () => act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  const dialog = doc.createElement('section');
  dialog.setAttribute('role', 'dialog');
  try {
    await act(async () => settle());
    // Parked (static aria-modal inside an inert / hidden layer) until it opens without any focus change.
    const parked = doc.createElement('div');
    parked.setAttribute('aria-hidden', 'true');
    dialog.setAttribute('aria-modal', 'true');
    parked.append(dialog);
    doc.body.append(parked);
    await pause();
    parked.removeAttribute('aria-hidden');
    await pause();
    await ui.key('Escape', {}, doc.activeElement);
    assert.deepEqual(c.decisions, [], 'a presented modal takes the keys');
    dialog.setAttribute('aria-modal', 'false');
    await pause();
    // A modal layer mounted and removed with no attribute change or focus move.
    const portal = doc.createElement('div');
    const modal = doc.createElement('section');
    modal.setAttribute('role', 'dialog');
    modal.setAttribute('aria-modal', 'true');
    portal.append(modal);
    doc.body.append(portal);
    await pause();
    await ui.key('Escape', {}, doc.activeElement);
    assert.deepEqual(c.decisions, [], 'a mounted modal layer takes them too');
    portal.remove();
    dialog.setAttribute('aria-modal', 'true');
    parked.setAttribute('aria-hidden', 'true');
    await pause();
    await ui.key('Escape', {}, doc.activeElement);
    assert.deepEqual(c.decisions, [{ approved: false }], 'a parked dialog does not count');
  } finally {
    dialog.parentElement?.remove();
    await ui.done();
  }
});

test('the buttons read the same whether or not the composer has the caret', async () => {
  const doc = dom.window.document;
  const { row, input } = composerRow(doc);
  const c = card({ ...comment, id: 'sf1' });
  const ui = await mount(c.element);
  const read = () => [0, 1, 2].map((index) => ui.row(index).textContent);
  try {
    await settle();
    await focusOn(ui.row(2));
    const unfocused = read();
    assert.deepEqual(unfocused, ['Deny', 'Allow for this agent', 'Allow just once'], 'only the labels show');
    await focusOn(input);
    assert.equal(doc.activeElement, input);
    assert.deepEqual(read(), unfocused, 'the composer taking the caret changes nothing on the card');
    await blurAll();
    assert.deepEqual(read(), unfocused, 'nor does it letting go');
  } finally {
    await ui.done();
    row.remove();
  }
});

test('the composer keeps Enter: a draft there turns the keys off', async () => {
  const doc = dom.window.document;
  const { row, input } = composerRow(doc);
  const c = card({ ...comment, id: 'sc1' });
  const ui = await mount(c.element);
  try {
    await settle();
    input.value = 'half a thought';
    await focusOn(input);
    await ui.key('Enter', {}, input);
    await ui.key('Escape', {}, input);
    assert.deepEqual(c.decisions, []);
  } finally {
    await ui.done();
    row.remove();
  }
});

test('focus in another pane gives this pane no key', async () => {
  const doc = dom.window.document;
  const paneA = doc.createElement('section');
  paneA.className = 'pane-leaf conversation';
  const elsewhere = strayElement(paneA);
  doc.body.append(paneA);
  const c = card({ ...comment, id: 'sp1' });
  const ui = await mount(c.element);
  try {
    await settle();
    await focusOn(elsewhere);
    await ui.key('Enter', {}, elsewhere);
    await ui.key('Escape', {}, elsewhere);
    assert.deepEqual(c.decisions, []);
    const sidebar = strayElement(doc.body);
    await focusOn(sidebar);
    await ui.key('Escape', {}, sidebar);
    assert.deepEqual(c.decisions, [], 'nor with focus outside every pane');
    sidebar.remove();
  } finally {
    await ui.done();
    paneA.remove();
  }
});

test('Enter never allows a payment from the pane; Esc still denies it', async () => {
  const doc = dom.window.document;
  const stray = strayElement(doc.querySelector('.conversation'));
  const pay = card({
    ...comment,
    id: 'sy1',
    remember: ['once'],
    outbound: {
      category: 'payment',
      target: 'Notion Labs',
      payload: '',
      editable: [],
      details: { merchant: 'Notion Labs', amount: '12900', currency: 'KRW' },
    },
  });
  const ui = await mount(pay.element);
  try {
    await settle();
    await focusOn(stray);
    await ui.key('Enter', {}, stray);
    assert.deepEqual(pay.decisions, []);
    await ui.key('Escape', {}, stray);
    assert.deepEqual(pay.decisions, [{ approved: false }]);
  } finally {
    await ui.done();
    stray.remove();
  }
});

test('two undecided cards in one pane: one key makes one decision, by the newest card', async () => {
  const doc = dom.window.document;
  const stray = strayElement(doc.querySelector('.conversation'));
  const first = card({ ...comment, id: 'tw1' });
  const second = card({ ...comment, id: 'tw2' });
  const ui = await mount(React.createElement(React.Fragment, null, first.element, second.element));
  try {
    await focusOn(stray);
    await settle();
    await ui.key('Enter', {}, stray);
    assert.equal(first.decisions.length + second.decisions.length, 1, 'one decision from one key');
    assert.deepEqual(second.decisions, [{ approved: true }]);
  } finally {
    await ui.done();
    stray.remove();
  }
  const a = card({ ...comment, id: 'tw3' });
  const b = card({ ...comment, id: 'tw4' });
  const both = await mount(React.createElement(React.Fragment, null, a.element, b.element));
  const stray2 = strayElement(doc.querySelector('.conversation'));
  try {
    await focusOn(stray2);
    await settle();
    await both.key('Escape', {}, stray2);
    assert.equal(a.decisions.length + b.decisions.length, 1, 'Esc decides once as well');
  } finally {
    await both.done();
    stray2.remove();
  }
});

test('phone: a card arriving while the composer holds no draft closes the keyboard (also right after Send); unsent text keeps the caret', async () => {
  const doc = dom.window.document;
  doc.documentElement.setAttribute('data-mixdog-mobile-tabs', '');
  const row = doc.createElement('div');
  row.className = 'composer-input-row';
  const input = doc.createElement('textarea');
  row.append(input);
  doc.querySelector('.conversation').append(row);
  try {
    input.focus();
    let ui = await mount(card({ ...comment, id: 'kb1' }).element);
    try {
      assert.notEqual(doc.activeElement, input, 'the idle composer gave up focus');
      assert.equal(doc.activeElement, ui.button('Allow just once'));
    } finally {
      await ui.done();
    }
    // Just sent: a keystroke a moment ago, the draft now empty.
    input.focus();
    input.value = 'hi';
    input.dispatchEvent(new dom.window.Event('input', { bubbles: true }));
    input.value = '';
    input.dispatchEvent(new dom.window.Event('input', { bubbles: true }));
    ui = await mount(card({ ...comment, id: 'kb2' }).element);
    try {
      assert.notEqual(doc.activeElement, input, 'right after Send the keyboard closes');
    } finally {
      await ui.done();
    }
    input.focus();
    input.value = 'half a thought';
    ui = await mount(card({ ...comment, id: 'kb3' }).element);
    try {
      assert.equal(doc.activeElement, input, 'unsent text keeps the caret');
    } finally {
      await ui.done();
    }
    input.value = '';
  } finally {
    doc.documentElement.removeAttribute('data-mixdog-mobile-tabs');
    row.remove();
  }
});

function composerRow(doc) {
  const row = doc.createElement('div');
  row.className = 'composer-input-row';
  const input = doc.createElement('textarea');
  row.append(input);
  doc.querySelector('.conversation').append(row);
  return { row, input };
}

test('desktop: a card arriving while the composer is empty takes focus (keys answer) and gives it back once decided', async () => {
  const doc = dom.window.document;
  const { row, input } = composerRow(doc);
  try {
    input.focus();
    const c = card({ ...comment, id: 'df1' });
    const ui = await mount(c.element);
    try {
      assert.equal(doc.activeElement, ui.button('Allow just once'), 'the empty composer let go; the allow has focus');
      await act(async () => settle());
      await ui.key('Escape');
      assert.deepEqual(c.decisions, [{ approved: false }], 'Esc answers the card');
    } finally {
      await ui.done();
    }
    assert.equal(doc.activeElement, input, 'the composer has focus again for typing');
    const again = card({ ...comment, id: 'df2' });
    const ui2 = await mount(again.element);
    await settle();
    await ui2.click(ui2.button('Allow just once'));
    assert.deepEqual(again.decisions, [{ approved: true }]);
    // The host drops the answered card.
    await ui2.done();
    assert.equal(doc.activeElement, input, 'after a click decision the composer has focus again');
  } finally {
    row.remove();
  }
});

test('desktop: a card arriving mid-IME-composition on an empty composer does not steal focus', async () => {
  const { useComposerIme } = await import('./use-composer-ime.ts');
  const doc = dom.window.document;
  const row = doc.createElement('div');
  row.className = 'composer-input-row';
  doc.querySelector('.conversation').append(row);
  const host = doc.createElement('div');
  row.append(host);
  dom.window.cancelAnimationFrame ??= () => {};
  dom.window.requestAnimationFrame ??= (fn) => setTimeout(fn, 0);
  const composerRoot = createRoot(host);
  function Composer() {
    const textarea = React.useRef(null);
    useComposerIme({
      textarea,
      composingRef: React.useRef(false),
      suppressImeLineBreakRef: React.useRef(false),
      draftRef: React.useRef(''),
      setDraft: () => {},
      setCaretOffset: () => {},
    });
    return React.createElement('textarea', { ref: textarea });
  }
  try {
    await act(async () => composerRoot.render(React.createElement(Composer)));
    const input = host.querySelector('textarea');
    input.focus();
    await act(async () => input.dispatchEvent(new dom.window.Event('compositionstart', { bubbles: true })));
    const c = card({ ...comment, id: 'ime1' });
    const ui = await mount(c.element);
    try {
      assert.equal(doc.activeElement, input, 'the composing composer keeps focus');
    } finally {
      await ui.done();
    }
  } finally {
    await act(async () => composerRoot.unmount());
    row.remove();
  }
});

test('desktop: a composer holding a draft keeps focus and the card answers no key', async () => {
  const doc = dom.window.document;
  const { row, input } = composerRow(doc);
  try {
    input.focus();
    input.value = 'half a thought';
    const c = card({ ...comment, id: 'df3' });
    const ui = await mount(c.element);
    try {
      assert.equal(doc.activeElement, input, 'the draft keeps the caret');
      await settle();
      await ui.key('Escape', {}, input);
      assert.deepEqual(c.decisions, []);
    } finally {
      await ui.done();
    }
    assert.equal(doc.activeElement, input);
  } finally {
    row.remove();
  }
});

test('desktop: a card in another pane leaves the focused empty composer of the typing pane alone', async () => {
  const doc = dom.window.document;
  const paneA = doc.createElement('section');
  paneA.className = 'pane-leaf conversation';
  const row = doc.createElement('div');
  row.className = 'composer-input-row';
  const input = doc.createElement('textarea');
  row.append(input);
  paneA.append(row);
  doc.body.append(paneA);
  try {
    input.focus();
    // The card mounts in the harness root, inside pane B's .conversation.
    const c = card({ ...comment, id: 'tp1' });
    const ui = await mount(c.element);
    try {
      assert.equal(doc.activeElement, input, 'pane A keeps the caret');
      await settle();
      await ui.key('Escape', {}, input);
      assert.deepEqual(c.decisions, [], 'the card answers no key from there');
    } finally {
      await ui.done();
    }
    assert.equal(doc.activeElement, input);
  } finally {
    paneA.remove();
  }
});

test('a press on the card body does not pull focus to the composer (which took the keys right after the click)', async () => {
  const { shouldFocusSurfaceInput } = await import('./surface-input-focus.ts');
  const doc = dom.window.document;
  const ui = await mount(card({ ...comment, id: 'fl1' }).element);
  try {
    const press = (target) => shouldFocusSurfaceInput({ button: 0, defaultPrevented: false, target }, '.transcript');
    assert.equal(press(doc.querySelector('.approval-title')), false, 'the title text keeps focus on the card');
    assert.equal(press(doc.querySelector('.approval-prompt')), false, 'the card itself too');
    assert.equal(press(doc.querySelector('.conversation')), true, 'the empty pane still focuses the composer');
  } finally {
    await ui.done();
  }
});
