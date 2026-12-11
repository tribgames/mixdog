import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><body><main></main></body>',
  jsdom: { pretendToBeVisual: true },
  expose: ['navigator', 'Node', 'Element', 'HTMLElement', 'MutationObserver', 'KeyboardEvent'],
});
test.after(() => restore());

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { setHistoryPositions } = await import('../../../../packages/protocol-client/src/rows.ts');
const { findMatches, stepMatch } = await import('./conversation-find-model.ts');
const { ConversationFindQueryContext } = await import('./conversation-find-hint.tsx');
const { SentPasteBlock } = await import('./transcript-row.tsx');
const { isConversationFindChord } = await import('./ConversationFindBar.tsx');
const { registerSentAttachments } = await import('./attachment-menu.ts');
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

test('a match only in a long paste past its shown lines or in a folded tool round is found as folded', () => {
  const lines = Array.from({ length: 30 }, (_, index) => `line ${index}`);
  lines[25] = 'Error: ENOENT no such file';
  const token = '[Pasted text #1 +30 lines]';
  registerSentAttachments('paste-1', [
    { token, kind: 'text', name: 'Pasted text', mimeType: 'text/plain', data: lines.join('\n'), paste: true },
  ]);
  const tools = {
    _tag: 'ToolActivity',
    key: 'tools',
    turnKey: 't',
    items: [
      stored({ kind: 'tool', id: 'c1', name: 'shell', args: { command: 'ls out' }, result: 'ls: ENOENT' }, 'p-c1'),
    ],
  };
  const rows = [user('paste', token, 'paste-1'), tools, reply('a1', 'enoent shows in the reply')];
  assert.deepEqual(
    findMatches(rows, 'enoent').map((match) => [match.key, match.folded]),
    [
      ['paste', true],
      ['tools', true],
      ['a1', false],
    ]
  );
  // A query in the paste's shown lines is a plain match.
  assert.deepEqual(
    findMatches(rows, 'line 3').map((match) => [match.key, match.folded]),
    [['paste', false]]
  );
});

test('the folded paste says it holds the match and stays folded', async () => {
  const lines = Array.from({ length: 30 }, (_, index) => `line ${index}`);
  lines[25] = 'Error: ENOENT no such file';
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const render = (query) =>
    act(async () =>
      root.render(
        React.createElement(
          ConversationFindQueryContext.Provider,
          { value: query },
          React.createElement(SentPasteBlock, { text: lines.join('\n') })
        )
      )
    );
  try {
    await render('enoent');
    const hint = host.querySelector('.conversation-find-fold-hint');
    assert.ok(hint, 'the hint shows');
    const paste = host.querySelector('.message-pasted-text');
    assert.ok(paste.classList.contains('message-pasted-text-collapsed'), 'the paste is not opened for the match');
    assert.ok(!paste.textContent.includes('ENOENT'));
    // A query in the shown lines, or none, leaves no hint.
    await render('line 3');
    assert.equal(host.querySelector('.conversation-find-fold-hint'), null);
    await render('');
    assert.equal(host.querySelector('.conversation-find-fold-hint'), null);
    // The hint opens the paste in place.
    await render('enoent');
    await act(async () => host.querySelector('.conversation-find-fold-hint').click());
    assert.ok(!host.querySelector('.message-pasted-text').classList.contains('message-pasted-text-collapsed'));
    assert.ok(host.querySelector('.message-pasted-text').textContent.includes('ENOENT'));
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('next and previous wrap at either end; with none current they start from the reader’s view', () => {
  const matches = [
    { key: 'a', position: 'pa', folded: false, index: 2 },
    { key: 'b', position: 'pb', folded: false, index: 10 },
    { key: 'c', position: 'pc', folded: false, index: 30 },
  ];
  assert.equal(stepMatch(matches, 'b', 1, null)?.key, 'c');
  assert.equal(stepMatch(matches, 'c', 1, null)?.key, 'a');
  assert.equal(stepMatch(matches, 'a', -1, null)?.key, 'c');
  assert.equal(stepMatch(matches, 'b', -1, null)?.key, 'a');
  assert.equal(stepMatch(matches, null, 1, { from: 8, to: 14 })?.key, 'b');
  assert.equal(stepMatch(matches, null, -1, { from: 8, to: 14 })?.key, 'b');
  assert.equal(stepMatch(matches, null, 1, { from: 31, to: 40 })?.key, 'a');
  assert.equal(stepMatch([], null, 1, null), null);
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

let isolated = 0;
/** The find hook and bar alone over `rows`, in a pane, with no list: what a keystroke reads and moves. */
async function mountFindHook(initial, surface = { shown: true }, session = '') {
  const { useConversationFind, ConversationFindBar } = await import('./ConversationFindBar.tsx');
  const { PaneKeyContext } = await import('./pane-key-context.ts');
  const { SurfaceActiveContext } = await import('./surface-activity.ts');
  isolated += 1;
  const sessionId = session || `iso-${isolated}`;
  const host = document.createElement('div');
  const viewport = document.createElement('div');
  document.body.append(host, viewport);
  const state = { find: null, moves: 0, ends: 0 };
  function Pane({ rows }) {
    const find = useConversationFind({
      rows,
      sessionKey: sessionId,
      sessionId,
      viewport: { current: viewport },
      pauseFollow: () => {
        state.moves += 1;
      },
      toEnd: () => {
        state.ends += 1;
      },
      older: null,
      offered: false,
    });
    state.find = find;
    return find.open ? React.createElement(ConversationFindBar, { find }) : null;
  }
  const root = createRoot(host);
  let rows = initial;
  const render = (next = rows) =>
    act(async () => {
      rows = next;
      root.render(
        React.createElement(
          SurfaceActiveContext.Provider,
          { value: surface.shown },
          React.createElement(PaneKeyContext.Provider, { value: 'iso-pane' }, React.createElement(Pane, { rows }))
        )
      );
    });
  await render();
  await act(async () => state.find.openFind());
  const input = () => host.querySelector('.conversation-find-input');
  const setValue = (value) => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set.call(input(), value);
    input().dispatchEvent(new window.Event('input', { bubbles: true }));
  };
  return {
    state,
    viewport,
    render,
    input,
    count: () => host.querySelector('.conversation-find-count')?.textContent ?? null,
    type: (value) => act(async () => setValue(value)),
    compose: (phase, value) =>
      act(async () => {
        if (phase === 'update') setValue(value);
        else input().dispatchEvent(new window.CompositionEvent(`composition${phase}`, { bubbles: true, data: value }));
      }),
    key: (key, init = {}) =>
      act(async () =>
        input().dispatchEvent(new window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init }))
      ),
    dispose: async () => {
      await act(async () => root.unmount());
      host.remove();
      viewport.remove();
    },
  };
}

test('a keystroke reads the loaded rows once', async () => {
  let reads = 0;
  const hit = reply('hit', 'the needle is here');
  Object.defineProperty(hit, 'key', {
    get: () => {
      reads += 1;
      return 'hit';
    },
  });
  const rows = [reply('a', 'one'), hit, reply('b', 'two')];
  const view = await mountFindHook(rows);
  try {
    for (const [query, expected] of [
      ['n', 1],
      ['ne', 1],
      ['nee', 1],
    ]) {
      const before = reads;
      await view.type(query);
      assert.equal(reads - before, expected, `one pass over the rows for "${query}"`);
    }
    assert.equal(view.count(), '1/1 messages');
  } finally {
    await view.dispose();
  }
});

test('an IME composing a query moves nothing and steps nothing until it commits', async () => {
  const view = await mountFindHook([reply('a', '앞 문단'), reply('k', '한국어 검색 결과')]);
  try {
    await view.compose('start', '');
    await view.compose('update', '하');
    await view.compose('update', '한');
    assert.equal(view.count(), '1/1 messages', 'the count follows the composition');
    assert.equal(view.state.moves, 0, 'no move while it composes');
    await view.key('Enter', { isComposing: true });
    assert.equal(view.state.moves, 0, "the IME's own Enter steps nothing");
    await view.compose('end', '한');
    assert.equal(view.state.moves, 1, 'the committed text takes the reader to its match once');
    // The commit's Enter arrives as keyCode 229 after isComposing has cleared.
    await view.key('Enter', { keyCode: 229 });
    assert.equal(view.state.moves, 1, 'the commit Enter steps nothing');
    await view.key('Enter');
    assert.equal(view.state.moves, 2, 'a plain Enter steps');
  } finally {
    await view.dispose();
  }
});

test('a first match arriving after none becomes current where it is, without moving the reader', async () => {
  const rows = [reply('a', 'one'), reply('b', 'two')];
  const view = await mountFindHook(rows);
  try {
    await view.type('needle');
    assert.equal(view.count(), 'No matching messages');
    await view.render([
      ...rows,
      {
        _tag: 'AssistantPart',
        key: 'live',
        turnKey: 'live',
        active: true,
        live: true,
        item: { kind: 'assistant', text: 'a needle streams in' },
      },
    ]);
    assert.equal(view.count(), '1/1 messages');
    assert.deepEqual([view.state.moves, view.state.ends], [0, 0]);
    // Stepping to it takes the reader to the live end, where a row not stored yet stands.
    await view.key('Enter');
    assert.deepEqual([view.state.moves, view.state.ends], [0, 1]);
  } finally {
    await view.dispose();
  }
});

test('the current match rewound away while another survives: the survivor is current, never 0 of 1', async () => {
  const rows = [reply('a', 'needle one'), reply('b', 'needle two')];
  const view = await mountFindHook(rows);
  try {
    await view.type('needle');
    await view.key('Enter');
    assert.equal(view.count(), '2/2 messages');
    const moves = view.state.moves;
    // A rewind takes the current row away.
    await view.render([rows[0]]);
    assert.equal(view.count(), '1/1 messages');
    assert.equal(view.state.moves, moves, 'the reader is not moved');
  } finally {
    await view.dispose();
  }
});

test('a word streamed into a live reply is counted as its row shows it', async () => {
  const { defaultSessionLaneStore } = await import('./session-lane-store.ts');
  const session = 'find-stream';
  const tail = (text) =>
    act(async () => {
      defaultSessionLaneStore.setShownSessionIds([session]);
      defaultSessionLaneStore.apply({
        sessionId: session,
        frameSource: 'live',
        snapshot: {
          sessionId: session,
          busy: true,
          items: [],
          streamingTail: { kind: 'assistant', id: 'tail-1', text, streaming: true },
        },
      });
      await new Promise((resolve) => window.requestAnimationFrame(resolve));
    });
  // The shell's row holds the text it had when the reply began; later tokens reach the row through the lane.
  const live = {
    _tag: 'AssistantPart',
    key: 'live',
    turnKey: 'live',
    active: true,
    live: true,
    item: { kind: 'assistant', id: 'tail-1', text: 'Looking' },
  };
  await tail('Looking');
  const view = await mountFindHook([reply('a', 'one'), live], { shown: true }, session);
  try {
    await view.type('needle');
    assert.equal(view.count(), 'No matching messages');
    await tail('Looking for the needle');
    assert.equal(view.count(), '1/1 messages');
    assert.equal(view.state.ends, 0, 'a match streaming in moves no one');
    // A query first typed for a word already streamed is taken to it, as to any first match.
    await view.type('');
    await view.type('looking');
    assert.equal(view.count(), '1/1 messages');
    assert.equal(view.state.ends, 1, 'the reader is taken to the live end, where the reply stands');
  } finally {
    await view.dispose();
    await act(async () => defaultSessionLaneStore.clear());
  }
});

test('a long paste read back from the store after a restart is counted where its row shows the folded hint', async () => {
  const { TranscriptRow } = await import('./transcript-row.tsx');
  const { MarkdownSessionContext } = await import('./MarkdownLink.tsx');
  const session = 'find-restart';
  const id = 'c'.repeat(64);
  const lines = Array.from({ length: 30 }, (_, index) => `line ${index}`);
  lines[25] = 'Error: ENOENT no such file';
  const body = Buffer.from(lines.join('\n')).toString('base64');
  const previous = window.mixdogDesktop;
  window.mixdogDesktop = {
    readSessionAttachment: async () => ({ dataUrl: `data:text/plain;base64,${body}` }),
  };
  // Sent in an earlier run: this run's sent cache does not hold it.
  const item = stored(
    {
      kind: 'user',
      id: 'restart-1',
      text: '[Pasted text #1 +30 lines]',
      attachments: [{ id, name: 'Pasted text · 30 lines', kind: 'text' }],
    },
    'p-restart'
  );
  const row = { _tag: 'UserMessage', key: 'restart', turnKey: 'restart', attachedUser: false, item };
  const view = await mountFindHook([row], { shown: true }, session);
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const { subscribeStoredPastes } = await import('./transcript-attachments.tsx');
  const readBack = new Promise((resolve) => {
    const off = subscribeStoredPastes(() => {
      off();
      resolve();
    });
  });
  try {
    await view.type('enoent');
    // The row is not mounted: the search reads its paste back itself.
    await act(async () => readBack);
    assert.equal(view.count(), '1/1 messages', 'a loaded row is searched whether or not it was ever drawn');
    await act(async () =>
      root.render(
        React.createElement(
          MarkdownSessionContext.Provider,
          { value: session },
          React.createElement(
            ConversationFindQueryContext.Provider,
            { value: 'enoent' },
            React.createElement(TranscriptRow, { item })
          )
        )
      )
    );
    assert.ok(host.querySelector('.conversation-find-fold-hint'), 'the row shows the folded hit');
    assert.equal(view.count(), '1/1 messages');
  } finally {
    await act(async () => root.unmount());
    host.remove();
    await view.dispose();
    window.mixdogDesktop = previous;
  }
});

test('the find opener is in the pane strip on a touch-first device, whatever its layout', async () => {
  const { PaneDockToggles } = await import('./pane-dock-toggles.tsx');
  const { offerConversationFind } = await import('./conversation-find-store.ts');
  const previous = window.matchMedia;
  let coarse = true;
  window.matchMedia = (query) => ({
    matches: query === '(pointer: coarse)' && coarse,
    addEventListener() {},
    removeEventListener() {},
  });
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  let toggles = 0;
  const withdraw = offerConversationFind('leaf-touch', {
    open: false,
    toggle: () => {
      toggles += 1;
    },
  });
  const render = () =>
    act(async () =>
      root.render(
        React.createElement(PaneDockToggles, {
          groups: [],
          descriptors: new Map(),
          activeRoot: null,
          sessionBound: true,
          leafId: 'leaf-touch',
          onSelect() {},
          onClose() {},
        })
      )
    );
  try {
    // A landscape tablet: the desktop layout, a touch-first pointer.
    await render();
    const opener = host.querySelector('[data-view="conversation-find"]');
    assert.ok(opener, 'the strip offers the find bar');
    await act(async () => opener.click());
    assert.equal(toggles, 1);
    // A mouse-first desktop has Ctrl+F.
    coarse = false;
    await act(async () => root.unmount());
    const again = createRoot(host);
    await act(async () =>
      again.render(
        React.createElement(PaneDockToggles, {
          groups: [],
          descriptors: new Map(),
          activeRoot: null,
          sessionBound: true,
          leafId: 'leaf-touch',
          onSelect() {},
          onClose() {},
        })
      )
    );
    assert.equal(host.querySelector('[data-view="conversation-find"]'), null);
    await act(async () => again.unmount());
  } finally {
    withdraw();
    window.matchMedia = previous;
    host.remove();
  }
});

test('a hidden pane reads no rows and marks nothing while its bar stays open', async () => {
  class FakeHighlight extends Set {}
  globalThis.CSS = { highlights: new Map() };
  globalThis.Highlight = FakeHighlight;
  let reads = 0;
  const counted = (row) => {
    const key = row.key;
    Object.defineProperty(row, 'key', {
      get: () => {
        reads += 1;
        return key;
      },
    });
    return row;
  };
  const surface = { shown: true };
  const rows = [counted(reply('hit', 'the needle'))];
  const view = await mountFindHook(rows, surface);
  const marks = () => [
    ...(globalThis.CSS.highlights.get('conversation-find') ?? []),
    ...(globalThis.CSS.highlights.get('conversation-find-current') ?? []),
  ];
  try {
    // A mounted row of the list, as the transcript draws it.
    view.viewport.innerHTML =
      '<div class="transcript-virtual-row" data-timeline-key="hit"><article class="message assistant"><div class="message-body"><p>the needle</p></div></article></div>';
    await view.type('needle');
    assert.equal(marks().length, 1);
    surface.shown = false;
    await view.render();
    assert.equal(marks().length, 0, 'a pane off screen is unmarked');
    reads = 0;
    await view.render([...rows, counted(reply('more', 'another needle'))]);
    await act(async () => {
      view.viewport.querySelector('p').firstChild.data = 'the needle, needle';
    });
    assert.equal(reads, 0, 'its rows are not read');
    assert.equal(marks().length, 0, 'its rows are not marked');
    surface.shown = true;
    await view.render();
    assert.equal(view.count(), '1/2 messages', 'shown again, it reads what came meanwhile');
    assert.equal(marks().length, 2);
  } finally {
    await view.dispose();
    delete globalThis.CSS;
    delete globalThis.Highlight;
  }
});
