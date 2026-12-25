// Two panes, each with its composer, and a list beside them: who gets the focus while an approval card waits, and which
// key answers it.
import assert from 'node:assert/strict';
import test from 'node:test';
import { JSDOM } from 'jsdom';

const dom = new JSDOM('<!doctype html><body><div id="root"></div></body>', { url: 'https://mixdog.test/' });
const doc = dom.window.document;
let windowFocused = true;
doc.hasFocus = () => windowFocused;
dom.window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
for (const key of [
  'window',
  'document',
  'HTMLElement',
  'HTMLInputElement',
  'HTMLTextAreaElement',
  'HTMLButtonElement',
  'Element',
  'Node',
  'navigator',
]) {
  Object.defineProperty(globalThis, key, {
    configurable: true,
    value: key === 'window' ? dom.window : dom.window[key],
  });
}
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
dom.window.mixdogDesktop = {};

const { default: React, act, useRef } = await import('react');
const { createRoot } = await import('react-dom/client');
const { ApprovalPrompt } = await import('./approval-prompt.tsx');
const { useComposerFocus } = await import('./use-composer-focus.ts');
const h = React.createElement;

let skew = 0;
const realNow = Date.now;
Date.now = () => realNow() + skew;
test.after(() => {
  Date.now = realNow;
});
const settle = () =>
  act(async () => {
    skew += 450;
  });
// The composer asks for the focus in a timer of its own.
const turn = () => act(async () => new Promise((resolve) => setTimeout(resolve, 5)));

function Pane({ id, front, card, field, answered }) {
  const textarea = useRef(null);
  useComposerFocus({ textarea, transitioning: false, focusRequest: 0, paneActive: front });
  return h(
    'section',
    { className: 'pane-leaf', id },
    h(
      'section',
      { className: 'conversation' },
      h('button', { type: 'button', className: 'aside' }, 'Files'),
      h(
        'div',
        { className: 'composer-region' },
        h(
          'div',
          { className: 'composer-island-approval' },
          card &&
            h(ApprovalPrompt, {
              title: 'Run this command?',
              children: field && h('input', { className: 'code' }),
              focus: field ? 'card' : 'primary',
              enterAllows: true,
              onDeny: () => answered.push('deny'),
              buttons: [
                { label: 'Deny', deny: true },
                { label: 'Allow', tone: 'primary', onClick: () => answered.push('allow') },
              ],
            })
        ),
        h('div', { className: 'composer-input-row' }, h('textarea', { ref: textarea }))
      )
    )
  );
}

/** The two panes, `front` the one in use; `card` the one whose conversation has a card waiting. */
async function workspace(t) {
  const answered = [];
  const root = createRoot(doc.getElementById('root'));
  let state = { front: 'a', card: null, row: true };
  const show = async (next) => {
    state = { ...state, ...next };
    await act(async () =>
      root.render(
        h(
          React.Fragment,
          null,
          state.row && h('button', { type: 'button', className: 'session-row' }, 'Another conversation'),
          ['a', 'b'].map((id) =>
            h(Pane, { key: id, id, front: state.front === id, card: state.card === id, field: state.field, answered })
          )
        )
      )
    );
    await turn();
  };
  t.after(async () => {
    windowFocused = true;
    await act(async () => root.unmount());
  });
  await show({});
  return { answered, show };
}

const find = (selector) => doc.querySelector(selector);
const allow = (pane) => find(`#${pane} [data-initial]`);
const focus = (node) => act(async () => (node ? node.focus() : doc.activeElement.blur()));

/** The window left for another one, and come back to. */
const leave = () =>
  act(async () => {
    windowFocused = false;
    dom.window.dispatchEvent(new dom.window.Event('blur'));
  });
async function comeBack() {
  await act(async () => {
    windowFocused = true;
    dom.window.dispatchEvent(new dom.window.Event('focus'));
    // The browser tells the element that kept the focus as well.
    const event = new dom.window.FocusEvent('focusin', { bubbles: true, relatedTarget: null });
    if (doc.activeElement !== doc.body) doc.activeElement.dispatchEvent(event);
  });
  await turn();
}

async function send(type, key, more) {
  const event = new dom.window.KeyboardEvent(type, { key, bubbles: true, cancelable: true, ...more });
  await act(async () => doc.activeElement.dispatchEvent(event));
  return !event.defaultPrevented;
}
/** What the browser makes of a key on a focused button: Enter presses it as it goes down, Space as it is let go. */
const activate = () => act(async () => doc.activeElement.matches('button') && doc.activeElement.click());
async function down(key, more = {}) {
  if ((await send('keydown', key, more)) && key === 'Enter') await activate();
}
async function up(key) {
  if ((await send('keyup', key)) && key === ' ') await activate();
}
async function press(key) {
  await down(key);
  await up(key);
}

test('a key that comes with the return to the window answers no card, wherever the focus was', async (t) => {
  const { answered, show } = await workspace(t);
  await show({ card: 'a' });
  assert.equal(doc.activeElement, allow('a'));
  await settle();
  for (const holder of [allow('a'), null]) {
    await focus(holder);
    await settle();
    await leave();
    await settle();
    await comeBack();
    assert.equal(doc.activeElement, allow('a'));
    await press('Enter');
    await press(' ');
    await press('Escape');
    assert.deepEqual(answered, []);
  }
  await settle();
  await press(' ');
  await settle();
  await press('Enter');
  assert.deepEqual(answered, ['allow', 'allow']);
});

test('a card that came while the window was away takes no key until its time after the return', async (t) => {
  const { answered, show } = await workspace(t);
  await leave();
  await show({ card: 'a' });
  await settle();
  await comeBack();
  await press('Enter');
  await press(' ');
  assert.deepEqual(answered, []);
  await settle();
  await press('Enter');
  assert.deepEqual(answered, ['allow']);
});

test('a key held since before the card had the focus never answers it', async (t) => {
  const { answered, show } = await workspace(t);
  await show({ card: 'a' });
  await settle();
  // Space went down on the button, and was let go in another window.
  await down(' ');
  await leave();
  await comeBack();
  for (const key of ['Enter', ' ']) {
    await down(key, { repeat: true });
    await settle();
    await down(key, { repeat: true });
    await up(key);
  }
  assert.deepEqual(answered, []);
});

test('a card that waited in the other pane takes the focus as that pane is gone to, and no key that comes with it', async (t) => {
  const { answered, show } = await workspace(t);
  await show({ card: 'b' });
  assert.equal(doc.activeElement, find('#a textarea'), 'the composer in use keeps the focus');
  await settle();
  // A press on the bare pane.
  await focus(null);
  await show({ front: 'b' });
  assert.equal(doc.activeElement, allow('b'));
  await press('Enter');
  await press(' ');
  assert.deepEqual(answered, []);
  await settle();
  await press('Enter');
  assert.deepEqual(answered, ['allow']);
});

test('a control that has the focus keeps it, and its keys, across a return to the window and a change of pane', async (t) => {
  const { answered, show } = await workspace(t);
  await show({ card: 'a' });
  const controls = [
    find('.session-row'),
    find('#a .aside'),
    ...[
      ['a', { href: '#x' }],
      ['summary', { tabindex: '0' }],
      ...['tab', 'treeitem', 'button', 'switch', 'link'].map((role) => ['div', { role, tabindex: '0' }]),
    ].map(([tag, attributes]) => {
      const node = doc.createElement(tag);
      for (const [name, value] of Object.entries(attributes)) node.setAttribute(name, value);
      find('#a .conversation').append(node);
      t.after(() => node.remove());
      return node;
    }),
  ];
  for (const control of controls) {
    await focus(control);
    await settle();
    await leave();
    await comeBack();
    assert.equal(doc.activeElement, control, `${control.outerHTML} after the window`);
    await settle();
    await press('Enter');
    await press(' ');
    assert.deepEqual(answered, [], control.outerHTML);
  }
  // A press on a button of the other pane, which is gone to by it.
  await show({ card: 'b' });
  await focus(find('#b .aside'));
  await show({ front: 'b' });
  assert.equal(doc.activeElement, find('#b .aside'));
  await press('Enter');
  assert.deepEqual(answered, []);
});

test('the card takes the focus once the control that had it is gone; the key meant for that one does nothing', async (t) => {
  const { answered, show } = await workspace(t);
  await show({ card: 'a' });
  await focus(find('.session-row'));
  await settle();
  await show({ row: false });
  await press('Enter');
  assert.deepEqual(answered, []);
  await leave();
  await comeBack();
  assert.equal(doc.activeElement, allow('a'));
});

test("the user's own Tab to the card, or press on it, makes its keys count at once", async (t) => {
  const { answered, show } = await workspace(t);
  await show({ card: 'a' });
  await focus(find('#a .aside'));
  await settle();
  await leave();
  await comeBack();
  await down('Tab');
  await focus(allow('a'));
  await up('Tab');
  await press('Enter');
  assert.deepEqual(answered, ['allow']);
  await settle();
  await focus(find('#a .aside'));
  const card = find('#a .approval-prompt');
  await act(async () => card.dispatchEvent(new dom.window.Event('pointerdown', { bubbles: true })));
  await focus(card);
  await press('Enter');
  assert.deepEqual(answered, ['allow', 'allow']);
});

test('a draft the card came up over keeps the focus from it, also after the window was away; words typed on answer nothing', async (t) => {
  const { answered, show } = await workspace(t);
  find('#a textarea').value = 'half a sentence';
  await show({ card: 'a' });
  // The composer is not drawn while the card waits.
  await focus(null);
  await leave();
  await comeBack();
  assert.equal(doc.activeElement, doc.body);
  await settle();
  await press('Enter');
  assert.deepEqual(answered, []);
  find('#a textarea').value = '';
  await show({ card: null });
  await show({ card: 'a' });
  await settle();
  assert.equal(doc.activeElement, allow('a'));
  for (const key of ['y', 'e', ' ', 's', 'Enter']) await press(key);
  assert.deepEqual(answered, []);
});

test('the Enter that ends what is typed into a field of the card itself answers it at once', async (t) => {
  const { answered, show } = await workspace(t);
  await show({ card: 'a', field: true });
  await settle();
  await down('Tab');
  await focus(find('#a .code'));
  await up('Tab');
  for (const key of ['1', '2', 'Enter']) await press(key);
  assert.deepEqual(answered, ['allow']);
});
