// The one box for a person's own words (own-words.tsx): its keys, and what it does to a card's answers.
import assert from 'node:assert/strict';
import test from 'node:test';

import {
  act,
  card,
  dom,
  loginDesktop,
  mount,
  React,
  secretRequest,
  settle,
} from './test-support/approval-card-env.mjs';

const { OwnWordsField } = await import('./own-words.tsx');
const { AskUserRecord } = await import('./ask-user-record.tsx');
const doc = dom.window.document;

test('Enter answers; Shift+Enter, a held key and an IME word stay in the box; the arrow leaves only from the first line', async () => {
  const heard = [];
  const say = (what) => () => heard.push(what);
  function Box() {
    const [value, setValue] = React.useState('');
    return React.createElement(OwnWordsField, {
      value,
      onChange: setValue,
      onEnter: say('enter'),
      onEscape: say('escape'),
      onArrowUp: say('up'),
    });
  }
  const ui = await mount(React.createElement(Box));
  try {
    const box = doc.querySelector('textarea');
    box.focus();
    await ui.key('Enter', { shiftKey: true });
    await ui.key('Enter', { repeat: true });
    await ui.key('Enter', { keyCode: 229 });
    await act(async () => box.dispatchEvent(new dom.window.CompositionEvent('compositionstart', { bubbles: true })));
    await ui.key('Enter');
    await ui.key('Escape');
    await act(async () => box.dispatchEvent(new dom.window.CompositionEvent('compositionend', { bubbles: true })));
    assert.deepEqual(heard, []);
    await ui.type(box, 'one\ntwo');
    box.setSelectionRange(5, 5);
    await ui.key('ArrowUp');
    box.setSelectionRange(2, 2);
    await ui.key('ArrowUp');
    await ui.key('Enter');
    await ui.key('Escape');
    assert.deepEqual(heard, ['up', 'enter', 'escape']);
  } finally {
    await ui.done();
  }
});

const step = (id, takeover = {}) => ({
  id,
  name: 'handoff_user',
  kind: 'takeover',
  sessionId: 'sess-step',
  takeover: { surface: 'browser', instructions: 'Check the price and save', target: 'shop', ...takeover },
});

test("a hand-over's words go in place of Done, which no stray Enter presses; Esc leaves the box, then cancels", async () => {
  dom.window.mixdogDesktop = {};
  const { element, decisions } = card(step('own-1'));
  const ui = await mount(element);
  try {
    await settle();
    await ui.key('Enter', {}, doc.body);
    assert.deepEqual(decisions, [], 'nothing focused presses nothing');
    assert.deepEqual(ui.rows(), ['Cancel', 'Done']);
    const box = doc.querySelector('textarea');
    box.focus();
    await ui.key('Enter');
    assert.deepEqual(decisions, [], 'an empty box says nothing');
    await ui.type(box, '  keep the price  ');
    assert.deepEqual(ui.rows(), ['Cancel', 'Send']);
    await ui.key('Escape');
    assert.equal(doc.activeElement, doc.querySelector('.approval-prompt'));
    assert.deepEqual(decisions, []);
    box.focus();
    await ui.key('Enter');
    assert.deepEqual(decisions, [{ approved: false, response: 'instead', reply: 'keep the price' }]);
  } finally {
    await ui.done();
  }
  const next = card(step('own-2'));
  const again = await mount(next.element);
  try {
    await settle();
    await again.key('Escape', {}, doc.body);
    assert.deepEqual(next.decisions, [{ approved: false }]);
  } finally {
    await again.done();
  }
});

test('a PC too old to take the words offers no box on a hand-over or a sign-in, and keeps it on an approval', async () => {
  dom.window.mixdogDesktop = { remoteInsteadRefused: true };
  const page = { form: 'password', origin: 'https://shop.example', url: 'https://shop.example/login', tab: 'p3' };
  for (const [request, rows, boxes] of [
    [step('own-old'), ['Cancel', 'Done'], 0],
    [secretRequest('own-old-secret', page), null, 0],
    [{ id: 'own-old-approval', name: 'shell', kind: 'approval', remember: ['once'], args: { command: 'ls' } }, null, 1],
  ]) {
    const ui = await mount(card(request).element);
    try {
      await settle();
      assert.equal(doc.querySelectorAll('textarea').length, boxes, request.id);
      if (rows) assert.deepEqual(ui.rows(), rows);
    } finally {
      await ui.done();
    }
  }
});

test('an approval sends the words with its refusal, and Enter no longer allows while they stand', async () => {
  dom.window.mixdogDesktop = {};
  const { element, decisions } = card({
    id: 'own-3',
    name: 'shell',
    kind: 'approval',
    remember: ['once'],
    args: { command: 'rm -r out' },
  });
  const ui = await mount(element);
  try {
    await settle();
    await ui.type(doc.querySelector('textarea'), 'use the trash');
    assert.deepEqual(ui.rows(), ['Deny', 'Send']);
    await ui.key('Enter', {}, doc.querySelector('.approval-prompt'));
    assert.deepEqual(decisions, [{ approved: false, reason: 'use the trash' }]);
  } finally {
    await ui.done();
  }
});

test('the value a hand-over ends in goes to the PC, then Done; it stays in its field until the PC has it, and leaves with any answer', async () => {
  const given = [];
  const notice = () => doc.querySelector('.error-notice')?.textContent ?? '';
  let reply = () => false;
  dom.window.mixdogDesktop = {
    provideHandoffValue: async (requestId, value) => {
      given.push([requestId, value]);
      return reply();
    },
  };
  const value = { requestId: 'secret_step-1', name: 'Token' };
  const { element, decisions } = card(step('own-4', { value }));
  const ui = await mount(element);
  try {
    await settle();
    const [field, box] = [doc.querySelector('.approval-controls input'), doc.querySelector('textarea')];
    assert.deepEqual([field.type, field.placeholder], ['password', 'Token']);
    assert.equal(box.placeholder, 'Message to the agent', 'two boxes are told apart');
    await ui.click(ui.button('Done'));
    assert.equal(doc.activeElement, field, 'Done without it goes to the field');
    await settle();
    await ui.type(field, 'tok-1');
    await ui.key('Enter');
    assert.match(notice(), /The PC could not take the value/);
    reply = () => Promise.reject(new Error('link lost'));
    await settle();
    await ui.key('Enter');
    assert.match(notice(), /Connection lost/);
    assert.deepEqual([decisions, field.value], [[], 'tok-1'], 'nothing is answered and nothing typed is lost');
    let arrive;
    reply = () =>
      new Promise((done) => {
        arrive = done;
      });
    await settle();
    await ui.key('Enter');
    await settle();
    await ui.key('Enter');
    assert.equal(ui.button('Done').disabled, true, 'one press sends it once');
    await act(async () => arrive(true));
    assert.deepEqual(given, Array(3).fill(['secret_step-1', 'tok-1']));
    assert.deepEqual([decisions, field.value], [[{ approved: true, response: 'done' }], '']);
  } finally {
    await ui.done();
  }
  const left = card(step('own-5', { value }));
  const again = await mount(left.element);
  try {
    await settle();
    const field = doc.querySelector('.approval-controls input');
    await again.type(field, 'tok-2');
    await again.click(again.button('Cancel'));
    assert.deepEqual([left.decisions, field.value], [[{ approved: false }], '']);
  } finally {
    await again.done();
  }
});

const press = (node, times = 1) =>
  act(async () => {
    node.dispatchEvent(new dom.window.Event('pointerdown', { bubbles: true }));
    for (let at = 0; at < times; at += 1)
      node.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true, detail: 1 }));
  });

test('a typed value leaves its field as the card is settled elsewhere or goes, and is masked while the field is off', async () => {
  dom.window.mixdogDesktop = { provideHandoffValue: async () => true };
  const request = step('own-8', { value: { requestId: 'secret_step-1', name: 'Token' } });
  for (const [next, type] of [
    [card(request, { settled: { approved: false, device: 'Pixel' } }).element, 'password'],
    [null, 'text'],
  ]) {
    const ui = await mount(card(request).element);
    try {
      const field = doc.querySelector('.approval-controls input');
      await ui.type(field, 'tok-3');
      await ui.click(doc.querySelector('[aria-label="Show password"]'));
      assert.equal(field.type, 'text');
      await ui.show(next);
      assert.deepEqual([field.value, field.type], ['', type]);
    } finally {
      await ui.done();
    }
  }
});

test('a value is given once however often Done is pressed, and answers nothing on a card that ended meanwhile', async () => {
  const given = [];
  let arrive;
  dom.window.mixdogDesktop = {
    provideHandoffValue: (_, value) => {
      given.push(value);
      return new Promise((done) => {
        arrive = done;
      });
    },
  };
  const request = step('own-9', { value: { requestId: 'secret_step-1', name: 'Token' } });
  for (const end of [(ui) => ui.show(null), (ui, element) => ui.show(element)]) {
    given.length = 0;
    const { element, decisions } = card(request);
    const ui = await mount(element);
    try {
      await settle();
      await ui.type(doc.querySelector('.approval-controls input'), 'tok-4');
      await press(ui.button('Done'), 2);
      assert.deepEqual(given, ['tok-4']);
      assert.ok(
        [0, 1].every((index) => ui.row(index).disabled),
        'nothing else is pressed while it is under way'
      );
      await end(ui, card(request, { settled: { approved: false, device: 'Pixel' } }).element);
      await act(async () => arrive(true));
      assert.deepEqual(decisions, []);
    } finally {
      await ui.done();
    }
  }
});

test('a tap meant for the card before does not press the page of a sign-in, which would answer it', async () => {
  const desktop = loginDesktop();
  dom.window.mixdogDesktop = { ...desktop.api, provideSecretInput: async () => true };
  const page = { form: 'password', origin: 'https://shop.example', url: 'https://shop.example/login', tab: 'p3' };
  const { element, decisions } = card(secretRequest('own-10', page));
  const ui = await mount(element);
  try {
    const address = doc.querySelector('button.approval-where');
    await press(address);
    assert.deepEqual(decisions, []);
    await settle();
    await press(address);
    assert.deepEqual(decisions, [{ approved: false, response: 'skip', reason: 'self' }]);
  } finally {
    desktop.close();
    await ui.done();
  }
});

test('a value says where the core puts it: an app, or a page whose long address loses its middle, never its host', async () => {
  dom.window.mixdogDesktop = { provideHandoffValue: async () => true };
  const host = 'a-rather-long-name.for-a-sign-in.example.com.login-check.example';
  for (const [destination, note] of [
    ['', 'The agent never sees this.'],
    ['notepad', 'Goes into notepad. The agent never sees it.'],
    ['https://a.com/in', 'Goes into a.com/in. The agent never sees it.'],
    [
      'https://github.com/organizations/mixdog/settings/personal-access-tokens/new',
      'Goes into github.com/…tings/personal-access-tokens/new. The agent never sees it.',
    ],
    [`https://${host}`, `Goes into ${host}. The agent never sees it.`],
    [`https://${host}/tokens/new`, `Goes into ${host}/…. The agent never sees it.`],
  ]) {
    const value = { requestId: 'secret_step-1', name: 'Token', destination };
    const ui = await mount(card(step('own-6', { value })).element);
    try {
      assert.equal(doc.querySelector('.approval-controls .approval-note').textContent, note);
    } finally {
      await ui.done();
    }
  }
});

test('Chrome is offered in the text of a hand-over whose page the core found signed out, and in no other', async () => {
  dom.window.mixdogDesktop = { browserProfileImportSources: async () => [] };
  for (const [signedOut, line] of [
    [{ signedOut: true }, 'Signed out? Import from Chrome'],
    [{}, undefined],
  ]) {
    const page = { target: '', tab: 'p1', url: 'https://shop.example/edit', pageTitle: 'Shop', ...signedOut };
    const ui = await mount(card(step('own-7', page), { hostSessionId: 'sess-step' }).element);
    try {
      assert.equal(doc.querySelector('.approval-way-line')?.textContent, line);
      assert.deepEqual(ui.rows(), ['Cancel', 'Done']);
    } finally {
      await ui.done();
    }
  }
});

test("a hand-over answered in the person's words stays in the talk as what was asked and those words", async () => {
  const lead =
    'The user answered this step with an instruction of their own; whether the step was done is not said. Follow it:\n';
  const item = {
    kind: 'tool',
    name: 'handoff_user',
    status: 'done',
    args: { handoff: { kind: 'takeover', surface: 'browser', url: 'https://shop.example/edit' } },
    result: `${lead}keep the price\nfix the text`,
  };
  const ui = await mount(React.createElement(AskUserRecord, { item }));
  try {
    assert.equal(doc.querySelector('.question-title strong').textContent, 'Please do this step yourself');
    assert.equal(doc.querySelector('.question-icon').dataset.tone, 'done');
    assert.equal(doc.querySelector('.ask-user-record-typed').textContent, 'keep the price\nfix the text');
  } finally {
    await ui.done();
  }
});
