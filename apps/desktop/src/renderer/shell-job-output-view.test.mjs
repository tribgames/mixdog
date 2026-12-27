import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import i18n from './i18n.ts';
import { appendViewerText, countOutputLines, EMPTY_VIEWER_TEXT, ShellJobOutputView } from './ShellJobOutputView.tsx';

const koCatalog = JSON.parse(readFileSync(new URL('./locales/ko.json', import.meta.url), 'utf8'));
i18n.addResourceBundle('ko', 'translation', koCatalog);

function mountDom(t) {
  const dom = installTestDom(null, {
    html: '<!doctype html><body><div id="root"></div></body>',
    jsdom: { url: 'https://mixdog.test' },
    expose: [
      'Node',
      'Element',
      'HTMLElement',
      'HTMLInputElement',
      'HTMLTextAreaElement',
      'MutationObserver',
      'navigator',
    ],
    globals: { React },
    rootId: 'root',
  });
  t.after(async () => {
    await act(async () => dom.root.unmount());
    dom.restore();
  });
  return dom;
}

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

test('appendViewerText enforces the 512 KiB UTF-8 cap on line boundaries, folds lone CR, and tracks lines incrementally', () => {
  // Lone \r rewrites the active line without increasing line count.
  let state = appendViewerText(EMPTY_VIEWER_TEXT, 'header\nprogress 10%', false, 64);
  assert.equal(state.text, 'header\nprogress 10%');
  assert.equal(state.lineCount, 2);
  state = appendViewerText(state, '\rprogress 20%', false, 64);
  assert.equal(state.text, 'header\nprogress 20%');
  assert.equal(state.lineCount, 2);
  assert.equal(state.byteLen, Buffer.byteLength(state.text, 'utf8'));

  // Streaming past capBytes (without truncated=true) trims older head lines on newline boundaries
  // and keeps incremental lineCount exact across multibyte UTF-8 characters.
  let capped = EMPTY_VIEWER_TEXT;
  for (let i = 0; i < 40; i += 1) {
    capped = appendViewerText(capped, `줄-${String(i).padStart(2, '0')} ok\n`, false, 48);
    assert.ok(capped.byteLen <= 48, `byteLen ${capped.byteLen} exceeded cap 48`);
    assert.equal(capped.byteLen, Buffer.byteLength(capped.text, 'utf8'));
    assert.equal(capped.lineCount, countOutputLines(capped.text));
  }
  assert.ok(capped.text.endsWith('줄-39 ok\n'));
  assert.ok(!capped.text.includes('줄-00'), 'head lines dropped once buffer passed cap');
});

test('ShellJobOutputView streams live output, stays pinned to bottom, and exposes Jump to latest when scrolled up', async (t) => {
  const { root, document, window } = mountDom(t);
  let resolveSecond;
  const calls = [];
  window.mixdogDesktop = {
    readShellJobOutput: async (sessionId, taskId, offset, waitMs) => {
      calls.push([sessionId, taskId, offset, waitMs]);
      if (calls.length === 1) {
        return {
          found: true,
          running: true,
          status: 'running',
          exitCode: null,
          text: 'line 1\nline 2\n',
          offset: 0,
          nextOffset: 14,
          truncated: false,
        };
      }
      if (calls.length === 2) {
        return await new Promise((resolve) => {
          resolveSecond = resolve;
        });
      }
      return {
        found: true,
        running: false,
        status: 'completed',
        exitCode: 0,
        text: '',
        offset: 21,
        nextOffset: 21,
        truncated: false,
      };
    },
  };

  let backed = 0;
  const row = {
    key: 'job-1',
    taskId: 'job-1',
    label: 'npm run dev -- --port 5173',
    cwd: '/work/shop',
    startedAt: Date.now() - 5_000,
    finished: false,
    status: 'running',
    exitCode: null,
  };

  await act(async () => {
    root.render(
      React.createElement(ShellJobOutputView, {
        sessionId: 'sess-1',
        row,
        stop: { phase: 'idle' },
        releasing: false,
        onBack: () => {
          backed += 1;
        },
        onStop: () => {},
        onDismiss: () => {},
      })
    );
    await flush();
  });

  const pre = document.querySelector('.composer-island-output-log');
  assert.equal(pre.textContent, 'line 1\nline 2\n');
  assert.equal(calls[0][2], 0);
  assert.equal(calls[0][3], 0);
  assert.equal(calls[1][2], 14);
  assert.ok(calls[1][3] > 0);

  // Simulate a tall scrollable log and scroll up from the bottom.
  Object.defineProperty(pre, 'clientHeight', { configurable: true, value: 200 });
  Object.defineProperty(pre, 'scrollHeight', { configurable: true, value: 1200 });
  pre.scrollTop = 300;
  await act(async () => {
    pre.dispatchEvent(new window.Event('scroll'));
  });
  const jump = document.querySelector('.composer-island-output-jump');
  assert.equal(jump.hidden, false, 'scrolling up reveals Jump to latest');

  // Stream a second chunk while scrolled up: text appends without forcing scrollTop down.
  await act(async () => {
    resolveSecond({
      found: true,
      running: false,
      status: 'failed',
      exitCode: 1,
      text: 'line 3\n',
      offset: 14,
      nextOffset: 21,
      truncated: false,
    });
    await flush();
  });
  assert.equal(pre.textContent, 'line 1\nline 2\nline 3\n');
  assert.equal(pre.scrollTop, 300);
  assert.equal(jump.hidden, false);
  const stateEl = document.querySelector('.composer-island-output-state');
  assert.equal(stateEl.dataset.state, 'failed');
  assert.equal(stateEl.textContent, 'Failed · exit code 1');

  // Clicking Jump to latest scrolls to bottom and hides the button.
  await act(async () => {
    jump.click();
  });
  assert.equal(pre.scrollTop, 1200);
  assert.equal(jump.hidden, true);

  // Back button invokes onBack.
  await act(async () => {
    document.querySelector('[data-back]').click();
  });
  assert.equal(backed, 1);
});

test('a failed read keeps a running job open: no re-read until the link recovers, then output resumes and the error clears', async (t) => {
  const { root, document, window } = mountDom(t);
  const calls = [];
  window.mixdogDesktop = {
    readShellJobOutput: async (_sessionId, _taskId, offset) => {
      calls.push(offset);
      if (calls.length === 1) throw new Error('link down');
      if (calls.length === 2) {
        return {
          found: true,
          running: true,
          status: 'running',
          exitCode: null,
          text: 'serving on :5173\n',
          offset: 0,
          nextOffset: 17,
          truncated: false,
        };
      }
      return await new Promise(() => {});
    },
  };
  const row = {
    key: 'job-down',
    taskId: 'job-down',
    label: 'npm run dev',
    cwd: '/work',
    startedAt: Date.now() - 1_000,
    finished: false,
    status: 'running',
    exitCode: null,
  };
  await act(async () => {
    root.render(
      React.createElement(ShellJobOutputView, {
        sessionId: 'sess-1',
        row,
        stop: { phase: 'idle' },
        releasing: false,
        onBack: () => {},
        onStop: () => {},
        onDismiss: () => {},
      })
    );
    await flush();
  });
  const pre = document.querySelector('.composer-island-output-log');
  assert.equal(pre.textContent, "Couldn't load output.");
  assert.equal(document.querySelector('.composer-island-output-state').dataset.state, 'running');
  assert.deepEqual(calls, [0], 'a failed read is not retried on a timer');

  await act(async () => {
    window.dispatchEvent(new window.Event('mixdog:remote-reconnected'));
    await flush();
  });
  assert.deepEqual(calls, [0, 0, 17]);
  assert.equal(pre.textContent, 'serving on :5173\n');
  assert.doesNotMatch(document.querySelector('.composer-island-output-meta').textContent, /Couldn't load/);
});

test('a read that fails with the link up offers Retry, which reads again from the same offset', async (t) => {
  const { root, document, window } = mountDom(t);
  const calls = [];
  const running = (text, offset, nextOffset) => ({
    found: true,
    running: true,
    status: 'running',
    exitCode: null,
    text,
    offset,
    nextOffset,
    truncated: false,
  });
  window.mixdogDesktop = {
    readShellJobOutput: async (_sessionId, _taskId, offset) => {
      calls.push(offset);
      if (calls.length === 1) return running('serving on :5173\n', 0, 17);
      if (calls.length === 2) return { ...running('', offset, offset), error: 'request deadline exceeded' };
      if (calls.length === 3) return running('GET /\n', 17, 23);
      return await new Promise(() => {});
    },
  };
  const row = {
    key: 'job-deadline',
    taskId: 'job-deadline',
    label: 'npm run dev',
    cwd: '/work',
    startedAt: Date.now() - 1_000,
    finished: false,
    status: 'running',
    exitCode: null,
  };
  await act(async () => {
    root.render(
      React.createElement(ShellJobOutputView, {
        sessionId: 'sess-1',
        row,
        stop: { phase: 'idle' },
        releasing: false,
        onBack: () => {},
        onStop: () => {},
        onDismiss: () => {},
      })
    );
    await flush();
  });
  const retry = () =>
    [...document.querySelectorAll('.composer-island-output-foot button')].find((node) => node.textContent === 'Retry');
  assert.deepEqual(calls, [0, 17], 'the failed read waits instead of polling again');
  assert.ok(retry(), 'the failed state offers Retry');

  await act(async () => {
    retry().click();
    await flush();
  });
  assert.deepEqual(calls, [0, 17, 17, 23], 'Retry reads from where the output stopped');
  assert.equal(document.querySelector('.composer-island-output-log').textContent, 'serving on :5173\nGET /\n');
  assert.equal(retry(), undefined, 'Retry leaves once a read succeeds');
});
