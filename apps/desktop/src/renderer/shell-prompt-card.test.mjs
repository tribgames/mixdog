// The questions of running commands in a conversation's dock: what the card shows and offers, how each reply goes out, what
// stays behind of a private one, and how a card leaves.
import assert from 'node:assert/strict';
import test from 'node:test';

import { act, dom, mount, React, settle } from './test-support/approval-card-env.mjs';

const { useConversationApprovals } = await import('./use-conversation-approvals.tsx');
const { sessionAttentionIndex, sessionAttentionOf } = await import('./session-attention-index.ts');
const { shellPromptOutput, shellPromptSessionIds, subscribeShellPrompts } = await import('./shell-prompts.ts');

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
    React.createElement('output', null, approvals.shellPromptFlash?.text ?? '')
  );
}

async function open(options, snapshot) {
  const core = host(options);
  const ui = await mount(React.createElement(Dock, { snapshot }));
  return Object.assign(ui, {
    core,
    field: () => doc.querySelector('.approval-prompt input'),
    lock: () => doc.querySelector('.approval-lock'),
    queue: () => doc.querySelector('.approval-queue')?.textContent,
    lines: () => doc.querySelector('.approval-detail')?.textContent ?? '',
    asks: () => doc.getElementById(doc.querySelector('.approval-prompt').getAttribute('aria-describedby')).textContent,
    flash: () => doc.querySelector('output').textContent,
    /** The card's place without the prompt, as the core tells every window once it has ended. */
    end: (promptId, reason, device) => core.publish([], { promptId, reason, device }),
  });
}

test('a yes-or-no question shows the last lines and its own words, and is answered by a press or a key', async () => {
  const ui = await open({ output: 'one\ntwo\nthree\nfour\nfive\nsix\n' });
  try {
    const first = prompt({ kind: 'yesNo', question: 'Remove 3 files? [y/N]', command: 'rm-old --all' });
    await ui.core.publish([first]);
    assert.equal(ui.title(), 'Answer yes or no');
    assert.equal(ui.lines(), 'two\nthree\nfour\nfive\nsix');
    assert.equal(ui.asks(), 'Remove 3 files?');
    assert.match(doc.querySelector('.approval-quiet').textContent, /C:\\work · rm-old --all/);
    assert.deepEqual(ui.rows(), ['Stop command', 'No', 'Yes']);
    assert.equal(doc.activeElement, ui.button('Yes'));
    assert.equal(ui.queue(), '', 'alone it counts nothing');
    await settle();
    await ui.click(ui.button('Yes'));
    assert.deepEqual(ui.core.calls, [['answer', first.promptId, 'y']]);
    assert.ok(ui.button('Yes').disabled, 'one reply; the card stands until the core lets it go');
    await ui.end(first.promptId, 'answered');
    assert.equal(doc.querySelector('.approval-prompt'), null);
    assert.equal(ui.flash(), 'Terminal input · Done');

    const second = prompt({ kind: 'yesNo', question: 'Continue? (y/n)' });
    await ui.core.publish([second]);
    await settle();
    await ui.key('Escape');
    assert.deepEqual(ui.core.calls.at(-1), ['answer', second.promptId, 'n'], 'Esc is the no');
    await ui.end(second.promptId, 'answered');
  } finally {
    await ui.done();
  }
});

test('a key press is one button; the numbers of a list are a button each', async () => {
  const output = 'Pick a template\n1) Empty\n2) Web app\n3) Library\n';
  const ui = await open({ output });
  try {
    const key = prompt({ kind: 'key', question: 'Press any key to continue' });
    await ui.core.publish([key]);
    assert.deepEqual(ui.rows(), ['Stop command', 'Close', 'Continue']);
    assert.equal(doc.activeElement, ui.button('Continue'), 'Enter presses it');
    await settle();
    await ui.click(ui.button('Continue'), 0);
    assert.deepEqual(ui.core.calls, [['answer', key.promptId, '']]);

    const pick = prompt({ question: 'Select an option:' });
    await ui.core.publish([pick]);
    assert.equal(ui.lines(), 'Pick a template', 'the list stands on the buttons');
    assert.deepEqual(ui.rows(), ['Stop command', 'Close', '1) Empty', '2) Web app', '3) Library']);
    assert.equal(ui.field(), null);
    await settle();
    await ui.click(ui.button('2) Web app'));
    assert.deepEqual(ui.core.calls.at(-1), ['answer', pick.promptId, '2']);
  } finally {
    await ui.done();
  }
});

test('a list becomes buttons only under a question that asks for one number of it', () => {
  const list = '1. a\n2. b\n';
  const choices = (question, text = list, kind = 'text') =>
    shellPromptOutput(text, { question, kind }).choices.map(({ answer }) => answer);
  assert.deepEqual(choices('Enter a number:'), ['1', '2']);
  assert.deepEqual(choices('번호를 선택하세요:'), ['1', '2']);
  assert.deepEqual(choices('Choice [1-2]:'), ['1', '2']);
  assert.deepEqual(choices('package name:'), [], 'another question keeps its field');
  assert.deepEqual(choices('Select one or multiple:'), []);
  assert.deepEqual(choices('Select:', '2. b\n3. c\n'), [], 'its beginning is cut off');
  assert.deepEqual(choices('Select:', '1. a\n3. c\n'), []);
  assert.deepEqual(choices('Select:', '1. a\n2. b\nor type a name\n'), [], 'the list does not end the output');
  // An ordinary command's output ends with the question itself.
  assert.deepEqual(shellPromptOutput('hello\nName: ', { question: 'Name:', kind: 'text' }).lines, ['hello']);
});

test('any other question has a field: what is typed goes on Enter, an empty line too', async () => {
  const ui = await open();
  try {
    const first = prompt();
    await ui.core.publish([first]);
    assert.equal(ui.title(), "Answer the command's question");
    assert.deepEqual(ui.rows(), ['Stop command', 'Close', 'Enter']);
    assert.equal(doc.activeElement, ui.field(), 'the field has the keyboard');
    assert.equal(ui.field().type, 'text');
    assert.equal(ui.field().getAttribute('aria-describedby'), doc.querySelector('.approval-text').id);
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
    // Closed, the command waits on and no card comes back; stopped, it ends.
    const third = prompt();
    await ui.core.publish([third]);
    await settle();
    await ui.key('Escape');
    assert.deepEqual(ui.core.calls.at(-1), ['act', third.promptId, 'dismiss']);
    await ui.end(third.promptId, 'dismissed');
    assert.equal(ui.flash(), '', 'closing it says nothing');
    const fourth = prompt();
    await ui.core.publish([fourth]);
    await settle();
    await ui.click(ui.button('Stop command'));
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
    // An empty private answer is none.
    const second = prompt();
    await ui.core.publish([second]);
    await settle();
    await ui.click(ui.lock());
    await ui.key('Enter');
    assert.equal(ui.core.calls.length, 1);
    // Taken away while typed in: the field that leaves keeps nothing.
    await ui.type(ui.field(), 'tok-2');
    const leaving = ui.field();
    await ui.end(second.promptId, 'expired');
    assert.equal(leaving.value, '');
    assert.equal(ui.flash(), 'Terminal input · Expired');
  } finally {
    await ui.done();
  }
});

test('a password is private by itself; a code goes as its last digit is typed', async () => {
  const ui = await open();
  try {
    const password = prompt({ kind: 'password', question: 'Password:', reply: 'wrong password' });
    await ui.core.publish([password]);
    assert.equal(ui.title(), 'Enter the password');
    assert.equal(ui.asks(), 'Password');
    assert.equal(ui.field().type, 'password');
    assert.equal(ui.lock().getAttribute('aria-pressed'), 'true');
    assert.ok(ui.lock().disabled, 'the core takes it in no other way');
    assert.match(doc.querySelector('.approval-quiet').textContent, /The agent never sees this\./);
    await settle();
    await ui.type(ui.field(), 'hunter2');
    await ui.click(ui.button('Enter'));
    assert.deepEqual(ui.core.calls, [['secret', password.promptId, 'hunter2']]);

    const code = prompt({ kind: 'code', digits: 6, question: 'Enter the 6-digit code:' });
    await ui.core.publish([code]);
    assert.equal(ui.title(), 'Enter the verification code');
    await settle();
    await ui.type(ui.field(), '123 4');
    assert.equal(ui.field().value, '1234');
    await ui.key('Enter');
    assert.equal(ui.core.calls.length, 1, 'half a code is not sent');
    await ui.type(ui.field(), '123456');
    assert.deepEqual(ui.core.calls.at(-1), ['secret', code.promptId, '123456']);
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
    assert.deepEqual(ui.rows(), ['Stop command', 'Close']);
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
    assert.equal(ui.lines(), 'Checking');
    assert.equal(ui.field(), null);
    assert.equal(
      doc.querySelector('.approval-note').textContent,
      "It can't take an answer as it runs now. Run again, and it asks here."
    );
    assert.deepEqual(ui.rows(), ['Stop command', 'Close', 'Run again']);
    await settle();
    await ui.click(ui.button('Run again'));
    assert.deepEqual(ui.core.calls, [['act', first.promptId, 'runInteractively']]);
    await ui.core.publish([prompt(waiting)]);
    assert.deepEqual(ui.rows(), ['Stop command', 'Close']);
    assert.equal(doc.querySelector('.approval-note').textContent, "It can't take an answer as it runs now.");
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
    assert.equal(ui.asks(), 'first');
    await ui.type(ui.field(), 'half');
    const approval = { id: 'a1', name: 'shell', kind: 'approval', args: { command: 'npm test' }, remember: ['once'] };
    await ui.show(React.createElement(Dock, { snapshot: { toolApproval: approval } }));
    assert.equal(ui.queue(), '1/3');
    assert.equal(ui.field().value, 'half', 'an approval does not take the place of what is typed in');
    await ui.core.publish([second], { promptId: first.promptId, reason: 'answered' });
    assert.equal(ui.field(), null, 'the approval waited before the second question stood');
    assert.equal(ui.queue(), '1/2');
    await ui.show(React.createElement(Dock));
    assert.equal(ui.asks(), 'second');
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

test('the conversation and the sub-agent whose command asks are marked as waiting for an answer', async () => {
  const core = host();
  const stop = subscribeShellPrompts(() => {});
  try {
    await core.publish([prompt({ originThreadId: 'sess_worker' })]);
    const index = sessionAttentionIndex([], new Set(), new Set(), new Set(), shellPromptSessionIds());
    assert.deepEqual([...index.needsUser], [HOME, 'sess_worker']);
    assert.deepEqual([...index.asking], [HOME, 'sess_worker']);
    assert.equal(sessionAttentionOf(index, HOME), 'asking');
    // An approval in the same conversation is the louder of the two.
    const both = sessionAttentionIndex([], new Set([HOME]), new Set(), new Set(), shellPromptSessionIds());
    assert.equal(sessionAttentionOf(both, HOME), 'needs-you');
    await core.publish([]);
    assert.equal(shellPromptSessionIds().size, 0);
  } finally {
    stop();
  }
});
