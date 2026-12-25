import assert from 'node:assert/strict';
import test, { mock } from 'node:test';
import { JSDOM } from 'jsdom';

// The find bar and an approval card in one conversation: Esc is the bar's while the reader works in it, whatever
// became of the control they last used, and the card keeps its own Esc rule otherwise.
const dom = new JSDOM(
  '<!doctype html><section class="conversation"><div class="transcript" id="transcript"></div><div id="root"></div></section>',
  { url: 'https://mixdog.test/' }
);
dom.window.Element.prototype.scrollIntoView = () => {};
dom.window.document.hasFocus = () => true;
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
  'MutationObserver',
]) {
  Object.defineProperty(globalThis, key, {
    configurable: true,
    value: key === 'window' ? dom.window : dom.window[key],
  });
}
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { ApprovalCard } = await import('./ApprovalCard.tsx');
const { ConversationFindBar, useConversationFind } = await import('./ConversationFindBar.tsx');

mock.timers.enable({ apis: ['Date'] });
const doc = dom.window.document;
const h = React.createElement;

const approval = {
  id: 'a1',
  name: 'github',
  kind: 'outbound',
  agentId: 'github-watcher',
  remember: ['once', 'agent'],
  outbound: {
    category: 'comment',
    target: '22nsuk/mixdog#120',
    account: 'github.com',
    payload: 'LGTM',
    editable: ['body'],
    details: {},
  },
};

async function mount() {
  const decisions = [];
  const state = { find: null, loads: 0 };
  const viewport = { current: doc.getElementById('transcript') };
  function Pane({ older }) {
    const find = useConversationFind({
      rows: [],
      sessionKey: 's1',
      sessionId: 's1',
      viewport,
      pauseFollow() {},
      toEnd() {},
      older,
      offered: false,
    });
    state.find = find;
    return h(
      React.Fragment,
      null,
      find.open ? h(ConversationFindBar, { find }) : null,
      h(ApprovalCard, {
        approval,
        resolve: async (decision) => {
          decisions.push(decision);
          return true;
        },
      })
    );
  }
  const root = createRoot(doc.getElementById('root'));
  const older = {
    load: () => {
      state.loads += 1;
    },
    reading: false,
  };
  const render = (withOlder) => act(async () => root.render(h(Pane, { older: withOlder ? older : null })));
  await render(true);
  // The card's first moment, when no key is taken as meant for it, has passed.
  await act(async () => {
    mock.timers.tick(450);
    dom.window.dispatchEvent(new dom.window.Event('focus'));
  });
  await act(async () => state.find.openFind());
  return {
    state,
    decisions,
    render,
    loadButton: () => doc.querySelector('.conversation-find-scope button'),
    barOpen: () => doc.querySelector('.conversation-find-input') !== null,
    /** A pointer press: the button takes focus unless its press says otherwise. */
    press: (node) =>
      act(async () => {
        const down = new dom.window.MouseEvent('mousedown', { bubbles: true, cancelable: true });
        node.dispatchEvent(down);
        if (!down.defaultPrevented) node.focus();
        node.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true, detail: 1 }));
      }),
    esc: () =>
      act(async () =>
        (doc.activeElement ?? doc.body).dispatchEvent(
          new dom.window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })
        )
      ),
    done: () => act(async () => root.unmount()),
  };
}

test('loading earlier history with a pointer keeps focus in the bar, and Esc closes the bar, not the approval', async () => {
  const ui = await mount();
  try {
    await ui.press(ui.loadButton());
    assert.equal(ui.state.loads, 1);
    // The page brought the conversation's start: the scope line goes away under the reader.
    await ui.render(false);
    assert.equal(doc.activeElement, doc.querySelector('.conversation-find-input'), 'focus stayed in the field');
    await ui.esc();
    assert.equal(ui.barOpen(), false, 'Esc closed the bar');
    assert.deepEqual(ui.decisions, [], 'the approval was not answered');
  } finally {
    await ui.done();
  }
});

test('a control of the bar going away under focus leaves Esc with the bar; the card keeps its own Esc after', async () => {
  const ui = await mount();
  try {
    // Reached by keyboard, then the history became whole: focus falls to the page.
    ui.loadButton().focus();
    await ui.render(false);
    assert.equal(doc.activeElement, doc.body);
    await ui.esc();
    assert.equal(ui.barOpen(), false, 'Esc closed the bar');
    assert.deepEqual(ui.decisions, [], 'the approval was not answered');
    // With the bar closed, Esc on the page is the card's, as it always was.
    doc.activeElement?.blur?.();
    await act(async () => mock.timers.tick(450));
    await ui.esc();
    assert.deepEqual(ui.decisions, [{ approved: false }]);
  } finally {
    await ui.done();
  }
});
