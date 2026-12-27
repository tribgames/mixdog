import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><body><main></main></body>',
  jsdom: { pretendToBeVisual: true },
  expose: ['navigator', 'Node', 'Element', 'HTMLElement', 'MutationObserver', 'KeyboardEvent'],
});
test.after(() => restore());

const { setHistoryPositions } = await import('../../../../packages/protocol-client/src/rows.ts');
const { findMatches } = await import('./conversation-find-model.ts');
const { isConversationFindChord } = await import('./ConversationFindBar.tsx');
const { preloadSyncMarkdownParser } = await import('./markdown-worker-client.ts');
// The resident parser a reply's text is read through, as the transcript loads it.
await preloadSyncMarkdownParser();

const stored = (item, position) => setHistoryPositions(item, position, position);
const user = (key, text, id = key) => ({
  _tag: 'UserMessage',
  key,
  turnKey: key,
  attachedUser: false,
  item: stored({ kind: 'user', id, text }, `p-${key}`),
});
const reply = (key, text) => ({
  _tag: 'AssistantPart',
  key,
  turnKey: key,
  item: stored({ kind: 'assistant', id: key, text }, `p-${key}`),
});

test('find counts the messages that hold the query as typed, whatever its case, with no pattern syntax', () => {
  const rows = [
    user('u1', 'Why does the virtual scroll jump?'),
    reply('a1', 'The Virtual Scroll pins its end twice; virtual scroll measures once.'),
    reply('a2', 'Nothing to see here'),
    reply('a3', 'virtualXscroll is not a match for a literal dot'),
    // A reply still streaming has no stored record yet: it is found all the same, at the live end.
    {
      _tag: 'AssistantPart',
      key: 'live',
      turnKey: 'live',
      active: true,
      live: true,
      item: { kind: 'assistant', text: 'virtual scroll' },
    },
  ];
  const matches = findMatches(rows, 'VIRTUAL SCROLL');
  assert.deepEqual(
    matches.map((match) => [match.key, match.position, match.folded]),
    [
      ['u1', 'p-u1', false],
      ['a1', 'p-a1', false],
      ['live', undefined, false],
    ]
  );
  assert.deepEqual(findMatches(rows, 'virtual.scroll'), []);
  assert.deepEqual(findMatches(rows, ''), []);
});

test('a reply is searched as it shows: its markdown rendered, not its source', () => {
  const rows = [reply('code', 'run `foo` now'), reply('link', 'see [the docs](https://example.com/x) **today**')];
  assert.deepEqual(
    findMatches(rows, 'run foo now').map((match) => match.key),
    ['code']
  );
  assert.deepEqual(findMatches(rows, 'run `foo`'), [], 'the backticks are not shown');
  assert.deepEqual(
    findMatches(rows, 'the docs today').map((match) => match.key),
    ['link']
  );
  assert.deepEqual(findMatches(rows, 'example.com'), [], 'a link shows its text, not its address');
});

test('Ctrl+F (Cmd+F on macOS) opens the conversation find, never over a terminal or an editor', () => {
  const main = document.querySelector('main');
  main.innerHTML =
    '<textarea id="composer"></textarea><div class="xterm"><textarea id="term"></textarea></div>' +
    '<div class="monaco-editor"><textarea id="code"></textarea></div><div class="rich-markdown"><p id="doc" tabindex="0"></p></div>';
  const press = (id, init, isMac) => {
    const event = new KeyboardEvent('keydown', { key: 'f', bubbles: true, ...init });
    let seen = null;
    const listener = (e) => {
      seen = isConversationFindChord(e, isMac);
    };
    document.addEventListener('keydown', listener);
    document.getElementById(id).dispatchEvent(event);
    document.removeEventListener('keydown', listener);
    return seen;
  };
  assert.equal(press('composer', { ctrlKey: true }, false), true);
  assert.equal(press('composer', { metaKey: true }, true), true);
  // macOS Ctrl+F is the text field's cursor-forward.
  assert.equal(press('composer', { ctrlKey: true }, true), false);
  assert.equal(press('composer', { ctrlKey: true, shiftKey: true }, false), false);
  assert.equal(press('term', { ctrlKey: true }, false), false);
  assert.equal(press('code', { ctrlKey: true }, false), false);
  assert.equal(press('doc', { ctrlKey: true }, false), false);
});
