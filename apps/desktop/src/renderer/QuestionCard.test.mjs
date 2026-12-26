import assert from 'node:assert/strict';
import test from 'node:test';
import { JSDOM } from 'jsdom';

// react-dom decides at import time whether a DOM exists, so the globals come first.
const dom = new JSDOM('<!doctype html><div id="root"></div>', { url: 'https://mixdog.test/' });
dom.window.Element.prototype.scrollIntoView = () => {};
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
    value: key === 'window' ? dom.window : key === 'document' ? dom.window.document : dom.window[key],
  });
}
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { QuestionCard } = await import('./QuestionCard.tsx');
const { setQuestionConfirm } = await import('./question-confirm-preference.ts');
const { hasUnsentInput } = await import('./unsent-input.ts');

const questions = [
  {
    question: 'Which?',
    header: 'W',
    multi_select: true,
    recommended: 0,
    options: [
      { label: 'A', description: 'da' },
      { label: 'B', description: '' },
    ],
  },
  {
    question: 'Keep?',
    header: 'K',
    options: [
      { label: 'Yes', description: '' },
      { label: 'No', description: '' },
    ],
  },
];

const now = Date.now;
let skew = 0;
Date.now = () => now() + skew;
/** The keys have been a new card's long enough to answer it. */
const settle = () => {
  skew += 450;
};

async function mount(render) {
  const doc = dom.window.document;
  const root = createRoot(doc.getElementById('root'));
  await act(async () => root.render(render));
  return {
    doc,
    button: (name) => [...doc.querySelectorAll('button')].find((b) => b.dataset.action === name),
    click: (node) => act(async () => node.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true }))),
    type: (input, value) =>
      act(async () => {
        Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype, 'value').set.call(input, value);
        input.dispatchEvent(new dom.window.Event('input', { bubbles: true }));
      }),
    done: () => act(async () => root.unmount()),
  };
}

test('an answer picked but not sent holds a reload until it is taken back or its question is gone', async () => {
  const ui = await mount(React.createElement(QuestionCard, { questions, resolve: async () => true }));
  const option = ui.doc.querySelector('.question-option');
  assert.equal(hasUnsentInput(), false);
  await ui.click(option);
  assert.equal(hasUnsentInput(), true);
  await ui.click(option);
  assert.equal(hasUnsentInput(), false);
  await ui.click(option);
  await ui.done();
  assert.equal(hasUnsentInput(), false);
});

test('step buttons: a multi-select advances by click, Previous goes back, the last question sends', async () => {
  const decisions = [];
  const draftsRef = { current: [] };
  const ui = await mount(
    React.createElement(QuestionCard, {
      questions,
      draftsRef,
      resolve: async (d) => {
        decisions.push(d);
        return true;
      },
    })
  );
  try {
    const options = () => [...ui.doc.querySelectorAll('.question-option')];
    const hint = () => ui.doc.querySelector('.question-hint').textContent;
    assert.equal(ui.doc.querySelector('.question-title strong').textContent, 'W');
    assert.equal(ui.doc.querySelector('.question-meta').textContent, '1/2 · Multiple');
    assert.equal(ui.button('skip').textContent, 'Skip');
    assert.equal(ui.button('previous'), undefined);
    await ui.click(options()[0]);
    await ui.click(options()[1]);
    assert.equal(options()[0].getAttribute('role'), 'checkbox');
    assert.equal(hint(), '2 selected · Enter Next');
    assert.deepEqual(draftsRef.current[0].selected, [0, 1], 'picks are exposed for a composer reply');
    await ui.click(ui.button('next'));
    assert.equal(ui.doc.querySelector('.question-text').textContent, 'Keep?');
    assert.equal(ui.doc.querySelector('.question-title strong').textContent, 'K');
    assert.equal(ui.doc.querySelector('.question-meta').textContent, '2/2');
    assert.equal(hint(), 'Enter Send · ← Previous question');
    await ui.click(ui.button('previous'));
    assert.equal(ui.doc.querySelector('.question-text').textContent, 'Which?');
    assert.equal(options()[0].getAttribute('aria-checked'), 'true', 'picks survive going back');
    await ui.click(ui.button('next'));
    await ui.type(ui.doc.querySelector('.question-other input'), 'mine');
    assert.equal(ui.button('send').textContent, 'Send');
    await ui.click(ui.button('send'));
    assert.deepEqual(decisions, [
      { approved: true, answers: [{ selected: ['A', 'B'] }, { selected: [], text: 'mine' }] },
    ]);
  } finally {
    await ui.done();
  }
});

test('a single-choice pick answers at once, or waits for Send when this device asks to confirm', async (t) => {
  const single = [questions[1]];
  const run = async () => {
    const decisions = [];
    const ui = await mount(
      React.createElement(QuestionCard, {
        questions: single,
        draftsRef: { current: [] },
        resolve: async (d) => {
          decisions.push(d);
          return true;
        },
      })
    );
    const options = () => [...ui.doc.querySelectorAll('.question-option')];
    return { ui, decisions, options };
  };
  t.after(() => setQuestionConfirm(false));

  const instant = await run();
  try {
    await instant.ui.click(instant.options()[1]);
    assert.deepEqual(instant.decisions, [{ approved: true, answers: [{ selected: ['No'] }] }]);
  } finally {
    await instant.ui.done();
  }

  setQuestionConfirm(true);
  const confirm = await run();
  try {
    await confirm.ui.click(confirm.options()[1]);
    await confirm.ui.click(confirm.options()[0]);
    assert.deepEqual(confirm.decisions, [], 'a pick alone does not answer');
    await confirm.ui.click(confirm.ui.button('send'));
    assert.deepEqual(confirm.decisions, [{ approved: true, answers: [{ selected: ['Yes'] }] }]);
  } finally {
    await confirm.ui.done();
  }
});

test('a QuestionCard inside a scrolled-away transcript neither steals focus nor answers document shortcuts until focused or followed', async () => {
  const doc = dom.window.document;
  const rootEl = doc.getElementById('root');
  rootEl.className = 'transcript';
  rootEl.setAttribute('data-following', 'false');
  doc.activeElement?.blur();
  const decisions = [];
  const single = [questions[1]];
  const ui = await mount(
    React.createElement(QuestionCard, {
      questions: single,
      resolve: async (d) => {
        decisions.push(d);
        return true;
      },
    })
  );
  const press = (target, key) =>
    act(async () => {
      target.dispatchEvent(new dom.window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
    });
  try {
    assert.equal(doc.activeElement, doc.body, 'scrolled-away QuestionCard does not steal idle focus');
    settle();
    await press(doc.body, 'Enter');
    await press(doc.body, '1');
    await press(doc.body, 'Escape');
    assert.deepEqual(decisions, [], 'shortcuts from body do not answer an off-screen QuestionCard');

    // Focusing the card (click/Tab) lets it answer even while scrolled away.
    const card = doc.querySelector('.question-card');
    await act(async () => card.focus());
    settle();
    await press(card, '1');
    assert.deepEqual(decisions, [{ approved: true, answers: [{ selected: ['Yes'] }] }]);
  } finally {
    await ui.done();
    rootEl.removeAttribute('class');
    rootEl.removeAttribute('data-following');
  }

  // While following the tail, the card takes focus on mount and answers Enter from body.
  rootEl.className = 'transcript';
  rootEl.setAttribute('data-following', 'true');
  doc.activeElement?.blur();
  const followedDecisions = [];
  const followed = await mount(
    React.createElement(QuestionCard, {
      questions: single,
      resolve: async (d) => {
        followedDecisions.push(d);
        return true;
      },
    })
  );
  try {
    const card = doc.querySelector('.question-card');
    assert.equal(doc.activeElement, card, 'followed QuestionCard takes focus on mount');
    card.blur();
    settle();
    await press(doc.body, 'Enter');
    assert.deepEqual(followedDecisions, [{ approved: false, reason: 'dismissed by user' }]);
  } finally {
    await followed.done();
    rootEl.removeAttribute('class');
    rootEl.removeAttribute('data-following');
  }
});

test('a QuestionCard still fully in sight after a small scroll up answers document shortcuts; one out of sight does not', async () => {
  const doc = dom.window.document;
  const rootEl = doc.getElementById('root');
  rootEl.className = 'transcript';
  rootEl.setAttribute('data-following', 'true');
  doc.activeElement?.blur();
  const rect = (top, bottom) => () => ({ top, bottom, height: bottom - top, left: 0, right: 100, width: 100 });
  rootEl.getBoundingClientRect = rect(0, 600);
  const decisions = [];
  const ui = await mount(
    React.createElement(QuestionCard, {
      questions: [questions[1]],
      resolve: async (d) => {
        decisions.push(d);
        return true;
      },
    })
  );
  const press = (key) =>
    act(async () => {
      doc.body.dispatchEvent(new dom.window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
    });
  try {
    const card = doc.querySelector('.question-card');
    card.blur();
    settle();
    rootEl.setAttribute('data-following', 'false');
    card.getBoundingClientRect = rect(700, 900);
    await press('1');
    assert.deepEqual(decisions, [], 'a card below the viewport ignores shortcuts from body');

    card.getBoundingClientRect = rect(300, 500);
    await press('1');
    assert.deepEqual(decisions, [{ approved: true, answers: [{ selected: ['Yes'] }] }]);
  } finally {
    await ui.done();
    delete rootEl.getBoundingClientRect;
    rootEl.removeAttribute('class');
    rootEl.removeAttribute('data-following');
  }
});
