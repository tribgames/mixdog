// The questions of running commands in a conversation's dock: what the card shows and offers, how each reply goes out, what
// stays behind of a private one, and how a card leaves.
import assert from 'node:assert/strict';
import test from 'node:test';

import { act, dom, mount, React, settle } from './test-support/approval-card-env.mjs';

const { useConversationApprovals } = await import('./use-conversation-approvals.tsx');
const { ConversationReleaseContext, createConversationReleaseGate } = await import('./conversation-release.ts');

const HOME = 'sess_home';
const doc = dom.window.document;
let asked = 0;

const prompt = (extra = {}) => ({
  promptId: `p${++asked}`,
  threadId: HOME,
  taskId: 'task_1',
  command: 'npm init',
  cwd: 'C:\\work',
  question: 'package name:',
  kind: 'text',
  certainty: 'asked',
  interactive: true,
  canRunInteractively: false,
  askedAt: 1,
  ...extra,
});

/** A window over the core's section: `calls` is every reply it sent, `reply` what the core answers. */
function host({ output = 'Welcome\nReady\n', secrets = true } = {}) {
  const pushes = new Set();
  const calls = [];
  let revision = 1;
  let value = { prompts: [] };
  const entry = () => ({ section: 'shellPrompts', key: null, revision, value });
  const state = { calls, reads: [], reply: { outcome: 'accepted' } };
  const answered = (name) => async (promptId, given) => {
    calls.push([name, promptId, given]);
    if (state.reply instanceof Error) throw state.reply;
    return state.reply;
  };
  dom.window.mixdogDesktop = {
    sections: {
      snapshot: async () => ({ status: 'ready', entries: [entry()] }),
      subscribe: (listener) => {
        pushes.add(listener);
        return () => pushes.delete(listener);
      },
    },
    viewerDevice: async () => 'DESKTOP-7',
    readShellJobOutput: async (sessionId, taskId, offset) => {
      state.reads.push([sessionId, taskId, offset]);
      const from = Math.min(offset, output.length);
      return { found: true, text: output.slice(from), nextOffset: output.length };
    },
    answerShellPrompt: answered('answer'),
    actOnShellPrompt: answered('act'),
    ...(secrets && { provideShellPromptSecret: answered('secret') }),
  };
  state.publish = (prompts, lastEnded) =>
    act(async () => {
      revision += 1;
      value = { prompts, lastEnded };
      const change = { section: 'shellPrompts', key: null, entry: entry() };
      for (const listener of pushes) listener({ kind: 'sections', changes: [change] });
    });
  return state;
}

function Dock({ snapshot = {}, docked = true }) {
  const route = React.useRef(HOME);
  const approvals = useConversationApprovals({ sessionId: HOME, items: [], ...snapshot }, route, { docked });
  return React.createElement(
    React.Fragment,
    null,
    approvals.approvalDock,
    approvals.commandInput,
    React.createElement('output', null, approvals.shellPromptFlash?.text ?? '')
  );
}

async function open(options, snapshot) {
  const core = host(options);
  const ui = await mount(React.createElement(Dock, { snapshot }));
  return Object.assign(ui, {
    core,
    field: () => doc.querySelector('.approval-prompt input'),
    lock: () => doc.querySelector('.approval-prompt [aria-label="Private"]'),
    stop: () => doc.querySelector('.approval-way'),
    words: () => doc.querySelector('.approval-prompt textarea'),
    queue: () => doc.querySelector('.approval-queue')?.textContent,
    lines: () => [...doc.querySelectorAll('.approval-detail')].at(-1).textContent,
    more: () => ui.click(doc.querySelector('.approval-more')),
    asks: () => doc.getElementById(doc.querySelector('.approval-prompt').getAttribute('aria-describedby')).textContent,
    flash: () => doc.querySelector('output').textContent,
    /** The card's place without the prompt, as the core tells every window once it has ended. */
    end: (promptId, reason, device) => core.publish([], { promptId, reason, device }),
  });
}

test('a yes-or-no question shows its own words and what the command is for, and is answered by a press or a key', async () => {
  const ui = await open({ output: 'one\ntwo\n' });
  try {
    const first = prompt({
      kind: 'yesNo',
      question: 'Remove 3 files? [y/N]',
      command: 'rm-old --all',
      description: 'Clears old logs',
    });
    await ui.core.publish([first]);
    assert.equal(ui.title(), 'Answer yes or no');
    assert.equal(ui.asks(), 'Remove 3 files? [y/N]', "the program's own words, whole");
    assert.equal(doc.querySelector('.approval-text').textContent, 'Clears old logs');
    assert.deepEqual(ui.rows(), ['No', 'Yes']);
    assert.equal(doc.activeElement, ui.button('Yes'));
    assert.equal(ui.queue(), '', 'alone it counts nothing');
    await settle();
    await ui.click(ui.button('Yes'));
    assert.deepEqual(ui.core.calls, [['answer', first.promptId, 'y']]);
    assert.ok(ui.button('Yes').disabled, 'one reply; the card stands until the core lets it go');
    await ui.end(first.promptId, 'answered');
    assert.equal(doc.querySelector('.approval-prompt'), null);
    assert.equal(ui.flash(), 'Terminal input · Done');

    // Each types the word as the question spells it.
    for (const [question, yes, no] of [
      ['Continue? (y/n)', 'y', 'n'],
      ['Are you sure you want to continue connecting (yes/no)?', 'yes', 'no'],
      ['Copy (new, 2 files)? [Yes|No]', 'Yes', 'No'],
    ]) {
      const refused = prompt({ kind: 'yesNo', question });
      await ui.core.publish([refused]);
      await settle();
      await ui.click(ui.button('No'));
      assert.deepEqual(ui.core.calls.at(-1), ['answer', refused.promptId, no]);
      const accepted = prompt({ kind: 'yesNo', question });
      await ui.core.publish([accepted]);
      await settle();
      await ui.click(ui.button('Yes'));
      assert.deepEqual(ui.core.calls.at(-1), ['answer', accepted.promptId, yes]);
    }
  } finally {
    await ui.done();
  }
});

test('the answers a program lists stand over its question; the command and what else it wrote are one press away', async () => {
  const ui = await open({ output: 'Creating\nReady\n1) React\n2) Vue\n' });
  try {
    await ui.core.publish([prompt({ question: 'Select a framework [1-2]:' })]);
    assert.equal(ui.asks(), '1) React\n2) Vue\nSelect a framework [1-2]:');
    assert.equal(doc.querySelector('.approval-quiet').textContent, 'npm init', 'a command its agent said nothing of');
    await settle();
    await ui.more();
    assert.equal(ui.lines(), 'C:\\work\nnpm init\n\nCreating\nReady\n1) React\n2) Vue');
    assert.deepEqual(ui.core.calls, []);
  } finally {
    await ui.done();
  }
});

test('a command that may be asking leaves the composer alone until it surely asks or the person takes it up', async () => {
  const ui = await open();
  try {
    const maybe = prompt({ certainty: 'maybe', question: 'Name:', description: 'Sets up the project' });
    const notice = () => doc.querySelector('.composer-notice');
    const words = () => [...notice().querySelectorAll('.composer-notice-text > *')].map((part) => part.textContent);
    const openNotice = () => ui.click(notice().querySelector('button'));
    await ui.core.publish([maybe]);
    assert.equal(doc.querySelector('.approval-prompt'), null);
    assert.deepEqual(words(), ['May be waiting for input', '· Sets up the project']);
    await openNotice();
    assert.equal(ui.asks(), 'Name:');
    assert.equal(notice(), null);
    const asked = prompt();
    const second = prompt({ certainty: 'maybe', command: 'npm init\nnpm test' });
    await ui.core.publish([second, asked]);
    assert.equal(ui.asks(), asked.question, 'what surely asks comes first');
    assert.equal(ui.queue(), '');
    assert.equal(notice(), null, 'a docked card has the place');
    await ui.core.publish([second]);
    assert.deepEqual(words(), ['May be waiting for input', '· npm init'], 'a command its agent said nothing of');
    await ui.core.publish([{ ...second, certainty: 'asked' }]);
    assert.ok(ui.field(), 'it turned out to ask');
    assert.equal(notice(), null);
    const unsure = prompt({ certainty: 'maybe', kind: 'yesNo', question: 'Continue? [y/n]' });
    await ui.core.publish([unsure]);
    assert.ok(notice());
    await ui.core.publish([]);
    assert.equal(notice(), null, 'it leaves with the prompt');
    await ui.core.publish([unsure]);
    await openNotice();
    assert.deepEqual(ui.rows(), ['No', 'Yes']);
    await settle();
    await ui.key('Escape');
    assert.deepEqual(ui.core.calls, [['act', unsure.promptId, 'dismiss']], 'put away, nothing is typed');
  } finally {
    await ui.done();
  }
});

test('a key press is one button', async () => {
  const ui = await open();
  try {
    const key = prompt({ kind: 'key', question: 'Press any key to continue' });
    await ui.core.publish([key]);
    assert.deepEqual(ui.rows(), ['Continue']);
    assert.equal(doc.activeElement, ui.button('Continue'), 'Enter presses it');
    await settle();
    await ui.click(ui.button('Continue'), 0);
    assert.deepEqual(ui.core.calls, [['answer', key.promptId, '']]);
  } finally {
    await ui.done();
  }
});

test('any other question has a field: what is typed goes on Enter, an empty line too', async () => {
  const ui = await open();
  try {
    const first = prompt();
    await ui.core.publish([first]);
    assert.equal(ui.title(), "Answer the command's question");
    assert.deepEqual(ui.rows(), ['Enter']);
    assert.equal(doc.activeElement, ui.field(), 'the field has the keyboard');
    assert.equal(ui.field().type, 'text');
    await settle();
    await ui.type(ui.field(), 'my-app');
    await ui.key('Enter');
    assert.deepEqual(ui.core.calls, [['answer', first.promptId, 'my-app']]);
    const second = prompt({ question: 'version: (1.0.0)' });
    await ui.core.publish([second]);
    await settle();
    assert.equal(ui.field().value, '', 'nothing of the last answer');
    await ui.key('Enter');
    assert.deepEqual(ui.core.calls.at(-1), ['answer', second.promptId, ''], "the program's own default");
    // Closed, the command waits on; stopped, it ends.
    const third = prompt();
    await ui.core.publish([third]);
    await settle();
    await ui.key('Escape');
    assert.equal(doc.activeElement, doc.querySelector('.approval-prompt'), 'Esc leaves the field first');
    await ui.key('Escape');
    assert.deepEqual(ui.core.calls.at(-1), ['act', third.promptId, 'dismiss']);
    await ui.end(third.promptId, 'dismissed');
    assert.equal(ui.flash(), '', 'closing it says nothing');
    const fourth = prompt();
    await ui.core.publish([fourth]);
    const answered = ui.core.calls.length;
    const pressStop = async () => {
      await act(async () => ui.stop().dispatchEvent(new dom.window.Event('pointerdown', { bubbles: true })));
      await ui.click(ui.stop());
    };
    await pressStop();
    assert.equal(ui.core.calls.length, answered, 'a press meant for the card before stops nothing');
    await settle();
    await pressStop();
    assert.deepEqual(ui.core.calls.at(-1), ['act', fourth.promptId, 'stop']);
    await ui.end(fourth.promptId, 'stopped');
    assert.equal(ui.flash(), 'Terminal input · Stopped');
  } finally {
    await ui.done();
  }
});

test('the lock hides an ordinary answer, sends it privately and leaves nothing of it', async () => {
  const ui = await open();
  try {
    const first = prompt();
    await ui.core.publish([first]);
    await settle();
    assert.equal(ui.lock().getAttribute('aria-pressed'), 'false');
    await ui.type(ui.field(), 'tok-1');
    await ui.click(ui.lock());
    assert.equal(ui.lock().getAttribute('aria-pressed'), 'true');
    assert.equal(ui.field().type, 'password');
    assert.equal(doc.activeElement, ui.field(), 'typing goes on');
    const field = ui.field();
    await ui.key('Enter');
    assert.deepEqual(ui.core.calls, [['secret', first.promptId, 'tok-1']]);
    assert.equal(field.value, '', 'gone as it was sent');
    assert.doesNotMatch(doc.body.innerHTML, /tok-1/);
    const second = prompt();
    await ui.core.publish([second]);
    await settle();
    await ui.click(ui.lock());
    // Taken away while typed in: the field that leaves keeps nothing.
    await ui.type(ui.field(), 'tok-2');
    const leaving = ui.field();
    await ui.end(second.promptId, 'withdrawn');
    assert.equal(leaving.value, '');
  } finally {
    await ui.done();
  }
});

test('a plain answer begun keeps the conversation mounted, a private one does not', async () => {
  const ui = await open();
  try {
    const gate = createConversationReleaseGate();
    await ui.show(React.createElement(ConversationReleaseContext.Provider, { value: gate }, React.createElement(Dock)));
    await ui.core.publish([prompt()]);
    assert.equal(gate.mustStay(), false);
    await ui.type(ui.field(), 'my-app');
    assert.equal(gate.mustStay(), true);
    await settle();
    await ui.click(ui.lock());
    assert.equal(gate.mustStay(), false);
  } finally {
    await ui.done();
  }
});

test('a password and a code are private by themselves and go as typed, once the person sends them', async () => {
  const ui = await open();
  try {
    const password = prompt({ kind: 'password', question: 'Password:', reply: 'wrong password' });
    await ui.core.publish([password]);
    assert.equal(ui.title(), 'Enter the password');
    assert.equal(ui.asks(), 'Password:');
    assert.equal(ui.field().type, 'password');
    assert.equal(ui.lock().getAttribute('aria-pressed'), 'true');
    assert.ok(ui.lock().disabled, 'the core takes it in no other way');
    assert.match(doc.querySelector('.approval-note').textContent, /^Goes to this command only/);
    await settle();
    await ui.type(ui.field(), 'hunter2');
    await ui.click(ui.button('Enter'));
    assert.deepEqual(ui.core.calls, [['secret', password.promptId, 'hunter2']]);

    const code = prompt({ kind: 'code', question: 'Enter the 6-digit code:' });
    await ui.core.publish([code]);
    assert.equal(ui.title(), 'Enter the verification code');
    await settle();
    await ui.type(ui.field(), '123-456');
    assert.equal(ui.core.calls.length, 1);
    await ui.key('Enter');
    assert.deepEqual(ui.core.calls.at(-1), ['secret', code.promptId, '123-456']);
    const passphrase = prompt({ kind: 'password', question: 'Enter passphrase (empty for no passphrase):' });
    await ui.core.publish([passphrase]);
    await settle();
    await ui.key('Enter');
    assert.deepEqual(ui.core.calls.at(-1), ['secret', passphrase.promptId, '']);
  } finally {
    await ui.done();
  }
});

test('where no private answer can go, a secret is left to the PC and ordinary answers have no lock', async () => {
  const ui = await open({ secrets: false });
  try {
    await ui.core.publish([prompt({ kind: 'password', question: 'Password:' })]);
    assert.equal(ui.title(), 'Enter it on your PC');
    assert.equal(ui.field(), null);
    assert.deepEqual(ui.rows(), []);
    const plain = prompt();
    await ui.core.publish([plain]);
    assert.equal(ui.lock(), null);
    await settle();
    await ui.type(ui.field(), 'my-app');
    await ui.click(ui.button('Enter'));
    assert.deepEqual(ui.core.calls, [['answer', plain.promptId, 'my-app']]);
  } finally {
    await ui.done();
  }
});

test('an ordinary command found waiting is stopped, or run again so that it can ask', async () => {
  const ui = await open({ output: 'Checking\nPassword: ' });
  try {
    const waiting = { interactive: false, kind: 'password', question: 'Password:' };
    const first = prompt({ ...waiting, canRunInteractively: true });
    await ui.core.publish([first]);
    assert.equal(ui.title(), 'Command waiting for input');
    await ui.more();
    assert.match(ui.lines(), /\n\nChecking$/);
    assert.equal(ui.field(), null);
    assert.equal(
      doc.querySelector('.approval-note').textContent,
      "It can't take an answer as it runs now. Run again, and it asks here."
    );
    assert.deepEqual(ui.rows(), ['Run again']);
    await settle();
    await ui.click(ui.button('Run again'));
    assert.deepEqual(ui.core.calls, [['act', first.promptId, 'runInteractively']]);
    await ui.core.publish([prompt(waiting)]);
    assert.deepEqual(ui.rows(), []);
    assert.equal(doc.querySelector('.approval-note').textContent, "It can't take an answer as it runs now.");
  } finally {
    await ui.done();
  }
});

test("the person's own words go to the agent as a message and put the question away; unsent, both stay", async () => {
  const ui = await open();
  try {
    const asking = prompt({ kind: 'yesNo', question: 'Continue? [y/n]' });
    const sent = [];
    let taken = false;
    dom.window.mixdogDesktop.submitToSession = async (sessionId, words) => {
      sent.push([sessionId, words]);
      return taken;
    };
    await ui.core.publish([asking]);
    await settle();
    await ui.type(ui.words(), 'try the other template');
    assert.deepEqual(ui.rows(), ['Send'], 'no answer to the command is pressed by mistake');
    await ui.click(ui.button('Send'));
    assert.match(doc.querySelector('.approval-body').textContent, /Input was not sent\./);
    assert.equal(ui.words().value, 'try the other template');
    assert.deepEqual(ui.core.calls, []);
    taken = true;
    await settle();
    await ui.click(ui.button('Send'));
    assert.deepEqual(sent.at(-1), [HOME, 'try the other template']);
    assert.deepEqual(ui.core.calls, [['act', asking.promptId, 'dismiss']]);
  } finally {
    await ui.done();
  }
});

test('several waiting things queue: the first to stand stays, and every one counts', async () => {
  const ui = await open();
  try {
    const first = prompt({ question: 'first:' });
    const second = prompt({ question: 'second:', originThreadId: 'sess_worker' });
    await ui.core.publish([first, second]);
    assert.equal(ui.queue(), '1/2');
    assert.equal(ui.asks(), 'first:');
    await ui.type(ui.field(), 'half');
    const approval = { id: 'a1', name: 'shell', kind: 'approval', args: { command: 'npm test' }, remember: ['once'] };
    await ui.show(React.createElement(Dock, { snapshot: { toolApproval: approval } }));
    assert.equal(ui.queue(), '1/3');
    assert.equal(ui.field().value, 'half', 'an approval does not take the place of what is typed in');
    await ui.core.publish([second], { promptId: first.promptId, reason: 'answered' });
    assert.equal(ui.field(), null, 'the approval waited before the second question stood');
    assert.equal(ui.queue(), '1/2');
    await ui.show(React.createElement(Dock));
    assert.equal(ui.asks(), 'second:');
    assert.equal(ui.queue(), '1/1', "a sub-agent's counts even alone");
    assert.ok(doc.querySelector('.approval-link'), 'its session is one press away');
    assert.deepEqual(ui.core.reads.at(-1).slice(0, 2), ['sess_worker', 'task_1'], 'its output is read where it runs');
  } finally {
    await ui.done();
  }
});

test('a reply from another device closes the card with the word for it', async () => {
  const ui = await open();
  try {
    for (const [reason, device, text] of [
      ['answered', 'Pixel 9', 'Terminal input · Done on Pixel 9'],
      ['stopped', 'Pixel 9', 'Terminal input · Stopped · from Pixel 9'],
      ['dismissed', 'Pixel 9', 'Terminal input · Resolved on another device · from Pixel 9'],
      ['runInteractively', undefined, 'Terminal input · Run again'],
      ['withdrawn', undefined, ''],
    ]) {
      const asking = prompt();
      await ui.core.publish([asking]);
      assert.ok(doc.querySelector('.approval-prompt'));
      await ui.end(asking.promptId, reason, device);
      assert.equal(doc.querySelector('.approval-prompt'), null);
      assert.equal(ui.flash(), text, reason);
    }
  } finally {
    await ui.done();
  }
});

test('an answer that did not go out can be sent again; one that came too late is told', async () => {
  const toasts = [];
  const onToast = (event) => toasts.push(event.detail);
  dom.window.addEventListener('mixdog:desktop-toast', onToast);
  const ui = await open();
  try {
    const first = prompt();
    await ui.core.publish([first]);
    await settle();
    await ui.type(ui.field(), 'my-app');
    ui.core.reply = new Error('no connection');
    await ui.key('Enter');
    assert.match(doc.querySelector('.approval-body').textContent, /Input was not sent\./);
    assert.equal(doc.activeElement, ui.field(), 'the keyboard stays for another try');
    assert.equal(ui.field().value, 'my-app');
    ui.core.reply = { outcome: 'ended', ended: { promptId: first.promptId, reason: 'withdrawn' } };
    await settle();
    await ui.key('Enter');
    assert.equal(ui.core.calls.length, 2);
    assert.equal(toasts.length, 1);
    assert.match(JSON.stringify(toasts), /Input was not sent\./);
  } finally {
    dom.window.removeEventListener('mixdog:desktop-toast', onToast);
    await ui.done();
  }
});
