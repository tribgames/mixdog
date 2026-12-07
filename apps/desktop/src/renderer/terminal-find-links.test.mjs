import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['Element', 'HTMLElement', 'KeyboardEvent', 'MouseEvent', 'Event', 'navigator'],
});
// react-dom reads input-event support from the DOM it finds when it loads.
const { createRoot } = await import('react-dom/client');

const { TerminalFindBar, isTerminalFindChord } = await import('./TerminalFindBar.tsx');
const { terminalLinksIn, terminalSessionId, openTerminalPath, registerTerminalPathOpener } = await import(
  './terminal-links.ts'
);

function fakeSearch() {
  const calls = [];
  let listener = () => {};
  return {
    calls,
    results: (index, count) => listener({ index, count }),
    search: {
      find: (query, options, step) => calls.push(['find', query, { ...options }, step]),
      clear: () => calls.push(['clear']),
      onResults: (next) => {
        listener = next;
        return () => {
          listener = () => {};
        };
      },
    },
  };
}

const type = (input, value) => {
  const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
  setter.call(input, value);
  input.dispatchEvent(new window.Event('input', { bubbles: true }));
};
const key = (target, name, init = {}) =>
  target.dispatchEvent(new window.KeyboardEvent('keydown', { key: name, bubbles: true, ...init }));

test('the find bar searches as you type, counts matches, steps with Enter / Shift+Enter, toggles case and regex, and closes on Esc', async () => {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const fake = fakeSearch();
  let closed = 0;
  try {
    await act(async () =>
      root.render(React.createElement(TerminalFindBar, { search: fake.search, focusNonce: 1, onClose: () => closed++ }))
    );
    const bar = host.querySelector('[role="search"]');
    const input = bar.querySelector('input');
    const count = bar.querySelector('.terminal-find-count');
    const button = (label) => bar.querySelector(`button[aria-label="${label}"]`);
    assert.equal(document.activeElement, input, 'Ctrl+F puts the caret in the field');
    assert.equal(button('Next match').disabled, true);

    await act(async () => type(input, 'error'));
    assert.deepEqual(fake.calls.at(-1), ['find', 'error', { caseSensitive: false, regex: false }, 0]);
    await act(async () => fake.results(0, 3));
    assert.equal(count.textContent, '1 of 3');
    assert.equal(button('Previous match').disabled, false);

    await act(async () => key(input, 'Enter'));
    assert.deepEqual(fake.calls.at(-1)[3], 1);
    await act(async () => key(input, 'Enter', { shiftKey: true }));
    assert.deepEqual(fake.calls.at(-1)[3], -1);

    await act(async () => button('Match case').click());
    await act(async () => button('Use regular expression').click());
    assert.equal(button('Match case').getAttribute('aria-pressed'), 'true');
    assert.equal(button('Use regular expression').getAttribute('aria-pressed'), 'true');
    assert.deepEqual(fake.calls.at(-1), ['find', 'error', { caseSensitive: true, regex: true }, 0]);

    await act(async () => fake.results(-1, 0));
    assert.equal(count.textContent, 'No results');
    assert.ok(bar.classList.contains('is-none'));
    assert.equal(button('Next match').disabled, true);
    assert.equal(button('Previous match').disabled, true);

    await act(async () => key(input, 'Escape'));
    assert.deepEqual(fake.calls.at(-1), ['clear']);
    assert.equal(closed, 1);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('find opens on Cmd+F on macOS, where Ctrl+F stays the shell cursor-forward, and on Ctrl+F elsewhere', () => {
  const chord = (modifiers, isMac) =>
    isTerminalFindChord(
      { key: 'f', ctrlKey: false, metaKey: false, shiftKey: false, altKey: false, isComposing: false, ...modifiers },
      isMac
    );
  assert.equal(chord({ metaKey: true }, true), true);
  assert.equal(chord({ ctrlKey: true }, true), false, 'Ctrl+F reaches the shell on macOS');
  assert.equal(chord({ ctrlKey: true }, false), true);
  assert.equal(chord({ metaKey: true }, false), false);
  assert.equal(chord({ ctrlKey: true, shiftKey: true }, false), false);
  assert.equal(chord({ ctrlKey: true, isComposing: true }, false), false);
});

const linkTexts = (text) => terminalLinksIn(text).map((link) => [link.kind, link.text]);

test('terminal output links web addresses and absolute path:line:column locations', () => {
  const line =
    'C:\\work\\shop\\src\\cart\\total.ts:42:5 - error TS2322 see https://example.com/docs, Preview: http://localhost:5173/.';
  const links = terminalLinksIn(line);
  assert.deepEqual(
    links.map((link) => [link.kind, link.text, line.slice(link.start, link.end)]),
    [
      ['path', 'C:\\work\\shop\\src\\cart\\total.ts:42:5', 'C:\\work\\shop\\src\\cart\\total.ts:42:5'],
      ['url', 'https://example.com/docs', 'https://example.com/docs'],
      ['url', 'http://localhost:5173/', 'http://localhost:5173/'],
    ]
  );
  assert.deepEqual(
    { path: links[0].path, line: links[0].line, column: links[0].column },
    { path: 'C:\\work\\shop\\src\\cart\\total.ts', line: 42, column: 5 }
  );
  const node = terminalLinksIn('    at run (C:/work/app.js:10:3)')[0];
  assert.deepEqual([node.path, node.line, node.column], ['C:/work/app.js', 10, 3]);
  const unix = terminalLinksIn('/home/me/shop/vite.config.ts:7')[0];
  assert.deepEqual([unix.path, unix.line, unix.column], ['/home/me/shop/vite.config.ts', 7, undefined]);
  assert.deepEqual(linkTexts('\\\\build-01\\share\\log.txt:12'), [['path', '\\\\build-01\\share\\log.txt:12']]);
  // A time, a version or a path inside a URL is no location of its own.
  assert.deepEqual(linkTexts('14:32:10 v5.4.2'), []);
  assert.deepEqual(linkTexts('https://x.dev/a/b.ts:3'), [['url', 'https://x.dev/a/b.ts:3']]);
});

test('a relative path is not linked: the shell reports no working folder, and the one the tab opened in may be stale', () => {
  // After `cd packages/a && npx tsc`, this names packages/a/src/index.ts, not <root>/src/index.ts.
  assert.deepEqual(linkTexts('src/index.ts:10:5 - error TS2322'), []);
  assert.deepEqual(linkTexts('./src/index.ts:10:5 ../lib/a.ts:3'), []);
  assert.deepEqual(linkTexts('vite.config.ts:7'), []);
});

test('a host and port is not a path', () => {
  assert.deepEqual(linkTexts('connecting to api.example.com:443'), []);
  assert.deepEqual(linkTexts('ssh deploy@build-01.example.com:22'), []);
  assert.deepEqual(linkTexts('proxy //api.example.com:443 and C://cache.example.com:80'), []);
  assert.deepEqual(linkTexts('wss://api.example.com:443/socket'), []);
});

test('a session terminal opens linked paths through the dock showing it', () => {
  assert.equal(terminalSessionId('session-terminal:sess-1'), 'sess-1');
  assert.equal(terminalSessionId('session-terminal:sess-1:3'), 'sess-1');
  assert.equal(terminalSessionId('terminal:abc'), '');
  const opened = [];
  const request = { path: 'C:/work/src/a.ts', line: 42, column: 5 };
  assert.equal(openTerminalPath('session-terminal:sess-1:2', request), false, 'no dock shows it');
  const stop = registerTerminalPathOpener('sess-1', (next) => opened.push(next));
  try {
    assert.equal(openTerminalPath('session-terminal:sess-1:2', request), true);
    assert.deepEqual(opened, [request]);
  } finally {
    stop();
  }
});
