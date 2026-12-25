// A terminal that moves between two windows, each with its own connection to the core: what the first had shown and what the
// second reads after it are the program's output, once and in order.
import assert from 'node:assert/strict';
import test from 'node:test';
import { fakeTerminalCore } from '../test-support/fake-terminal-core.mjs';
import { waitFor } from '../test-support/wait-for.mjs';
import { createTerminalApi } from './api-terminal.ts';

const ID = 'session-terminal:s';

function openWindow(core, name) {
  const listeners = new Set();
  const wire = core.connect(name, (event) => {
    for (const listener of listeners) listener(event);
  });
  const api = createTerminalApi({
    connection: {
      onEvent: (listener) => listeners.add(listener),
      onReplaced() {},
      onStoreChange() {},
      notify: wire.notify,
      protocolClient: () => undefined,
    },
    call: wire.call,
  });
  const view = {
    text: '',
    async show() {
      const session = await api.termEnsure(ID);
      view.text = session.replay;
      view.carried = session.carried === true;
      view.stop = api.subscribeTabTermData(ID, (event, gen) => {
        view.text = event.reset ? event.data : view.text + event.data;
        api.termAcknowledge(ID, event.data.length, gen);
      });
    },
    hide() {
      view.stop();
      api.termDetach(ID);
    },
    collect: () =>
      api.handOverTerminal(ID, (position) => ({ position, replay: `[screen]${view.text}`, cols: 80, rows: 24 })),
  };
  return { api, view };
}

test('a printing program loses and repeats nothing on its way out and back', async () => {
  const core = fakeTerminalCore({ id: ID, replayChars: 10 });
  const main = openWindow(core, 'main');
  const separate = openWindow(core, 'separate');
  let expected = '';
  let line = 0;
  const print = () => {
    line += 1;
    const text = `${line},`;
    expected += text;
    core.print(text);
  };
  await main.view.show();
  for (let index = 0; index < 20; index += 1) print();
  // Collected while output is still on its way to the page.
  const out = main.view.collect();
  print();
  const carry = await out;
  assert.deepEqual([...core.pausedBy], ['main'], 'the shell waits for the window it moves to');
  for (let index = 0; index < 5; index += 1) print();
  main.view.hide();
  assert.deepEqual([...core.pausedBy], ['main'], 'also once the first window let go of the feed');

  separate.api.carryTerminal(ID, carry);
  await separate.view.show();
  assert.equal(separate.view.carried, true);
  await waitFor(() => core.pausedBy.size === 0);
  for (let index = 0; index < 5; index += 1) print();
  await waitFor(() => separate.view.text === `[screen]${expected}`);

  const back = await separate.view.collect();
  print();
  separate.view.hide();
  main.api.carryTerminal(ID, back);
  await main.view.show();
  await waitFor(() => main.view.text === `[screen][screen]${expected}`);
  assert.equal(core.pausedBy.size, 0);
});

test('a terminal whose missed output the core no longer has is drawn from its replay', async () => {
  const core = fakeTerminalCore({ id: ID, ring: 2 });
  const main = openWindow(core, 'main');
  const separate = openWindow(core, 'separate');
  await main.view.show();
  core.print('a');
  await waitFor(() => main.view.text === 'a');
  const carry = await main.view.collect();
  main.api.keepTerminal(ID);
  for (const text of ['b', 'c', 'd', 'e']) core.print(text);
  separate.api.carryTerminal(ID, carry);
  await separate.view.show();
  assert.equal(separate.view.carried, false);
  assert.equal(separate.view.text, 'abcde');
});

test('a program goes on when the other window never opens', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const core = fakeTerminalCore({ id: ID });
  const main = openWindow(core, 'main');
  await main.view.show();
  core.print('a');
  assert.ok(await main.view.collect());
  assert.equal(core.pausedBy.size, 1);
  t.mock.timers.tick(5_000);
  assert.equal(core.pausedBy.size, 0);
  assert.equal(
    await openWindow(core, 'other').view.collect(),
    null,
    'a window that does not read it has nothing to hand over'
  );
});
