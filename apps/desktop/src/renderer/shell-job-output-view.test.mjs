import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import i18n from './i18n.ts';
import {
  appendViewerText,
  countOutputLines,
  EMPTY_VIEWER_TEXT,
  formatShellOutputState,
  ShellJobOutputView,
} from './ShellJobOutputView.tsx';
import { liveTailLines, ToolActivityGroup } from './transcript-tool-ui.tsx';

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

test('countOutputLines and liveTailLines rewrite lone CR onto the current line and cap live output to five lines', () => {
  assert.equal(countOutputLines(''), 0);
  assert.equal(countOutputLines('one\n'), 1);
  assert.equal(countOutputLines('a\nb\nc'), 3);
  assert.equal(countOutputLines('a\nb\nc\n'), 3);

  assert.equal(liveTailLines(''), '');
  // Lone \r rewrites the current line instead of creating stale lines.
  assert.equal(liveTailLines('compiling 10%\rcompiling 20%\rcompiling 30%\r'), 'compiling 30%');
  assert.equal(liveTailLines('a\r\nold\rnew\nc\nd\ne\nf\ng\n\n'), 'c\nd\ne\nf\ng');
  assert.equal(liveTailLines('step 1\r\n10%\r20%\r30%\nstep 3\n', 5), 'step 1\n30%\nstep 3');
  assert.equal(liveTailLines('only-two\nlines\n', 5), 'only-two\nlines');
});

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

test('formatShellOutputState formats failed exit code in English and Korean per mockup §6c', async () => {
  try {
    await i18n.changeLanguage('en');
    assert.deepEqual(formatShellOutputState({ status: 'failed', exitCode: 1 }), {
      state: 'failed',
      label: 'Failed · exit code 1',
    });
    assert.deepEqual(formatShellOutputState({ status: 'completed', exitCode: 0 }), {
      state: 'done',
      label: 'Exited · code 0',
    });
    assert.equal(formatShellOutputState({ status: 'cancelled', exitCode: 1 }).state, 'cancelled');

    await i18n.changeLanguage('ko');
    assert.deepEqual(formatShellOutputState({ status: 'failed', exitCode: 1 }), {
      state: 'failed',
      label: '실패 · 종료 코드 1',
    });
    assert.deepEqual(formatShellOutputState({ status: 'completed', exitCode: 0 }), {
      state: 'done',
      label: '종료됨 · 코드 0',
    });
  } finally {
    await i18n.changeLanguage('en');
  }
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
        clock: Date.now(),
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
        clock: Date.now(),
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
        clock: Date.now(),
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

/** A running shell call's output that stands at `text`. */
const printed = (text) => ({ get: () => text, subscribe: () => () => {} });

test('ToolActivityGroup shows live last-five output lines inside an expanded running shell row', async (t) => {
  const { root, document } = mountDom(t);
  const runningItem = {
    kind: 'tool',
    id: 'sh-live',
    name: 'shell',
    args: { command: 'npm test -- --run' },
    at: Date.now() - 2_000,
  };
  await act(async () => {
    root.render(
      React.createElement(ToolActivityGroup, {
        disclosureScope: 'live-shell-tail',
        items: [runningItem],
        running: true,
        liveOutput: printed('l1\nl2\nl3\nl4\nl5\nl6\nl7\n'),
      })
    );
  });
  // Expand the group and the shell row.
  await act(async () => {
    document.querySelector('.tool-activity-header')?.click();
  });
  await act(async () => {
    document.querySelector('.tool-activity-item-header')?.click();
  });
  const tail = document.querySelector('.tool-terminal-output[data-live-tail="true"]');
  assert.ok(tail, 'live tail pre renders beneath the command box');
  assert.equal(tail.textContent, 'l3\nl4\nl5\nl6\nl7');

  // Once the shell finishes with its final result, the live tail attribute disappears and final output renders.
  await act(async () => {
    root.render(
      React.createElement(ToolActivityGroup, {
        disclosureScope: 'live-shell-tail',
        items: [{ ...runningItem, result: 'all 12 tests passed' }],
        running: false,
        liveOutput: printed('l3\nl4\nl5\nl6\nl7'),
      })
    );
  });
  assert.equal(document.querySelector('.tool-terminal-output[data-live-tail="true"]'), null);
  assert.match(document.querySelector('.tool-terminal-output').textContent, /all 12 tests passed/);
});

test('ShellJobOutputView rewrites progress lines on incremental lone CR deltas without growing line count', async (t) => {
  const { root, document, window } = mountDom(t);
  let resolveSecond;
  let calls = 0;
  window.mixdogDesktop = {
    readShellJobOutput: async () => {
      calls += 1;
      if (calls === 1) {
        return {
          found: true,
          running: true,
          status: 'running',
          exitCode: null,
          text: 'building\n10%',
          offset: 0,
          nextOffset: 12,
          truncated: false,
        };
      }
      return await new Promise((resolve) => {
        resolveSecond = resolve;
      });
    },
  };
  const row = {
    key: 'job-cr',
    taskId: 'job-cr',
    label: 'cargo build',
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
        clock: Date.now(),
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
  const meta = document.querySelector('.composer-island-output-meta');
  assert.equal(pre.textContent, 'building\n10%');
  assert.equal(meta.textContent, '2 lines');

  await act(async () => {
    resolveSecond({
      found: true,
      running: false,
      status: 'completed',
      exitCode: 0,
      text: '\r100%\n',
      offset: 12,
      nextOffset: 18,
      truncated: false,
    });
    await flush();
  });
  assert.equal(pre.textContent, 'building\n100%\n');
  assert.equal(meta.textContent, '2 lines');
});

test('without the Clipboard API, Copy goes through the copy command and says Copied only when it succeeds', async (t) => {
  const { root, document, window } = mountDom(t);
  assert.equal(window.navigator.clipboard, undefined, 'this DOM has no Clipboard API');
  window.mixdogDesktop = {
    readShellJobOutput: async () => ({
      found: true,
      running: false,
      status: 'completed',
      exitCode: 0,
      text: 'built ok\n',
      offset: 0,
      nextOffset: 9,
      truncated: false,
    }),
  };
  const commands = [];
  let copySucceeds = false;
  document.execCommand = (command) => {
    commands.push([command, document.querySelector('textarea[readonly]')?.value]);
    return copySucceeds;
  };
  const row = {
    key: 'job-copy',
    taskId: 'job-copy',
    label: 'npm run build',
    cwd: '/work',
    startedAt: Date.now() - 1_000,
    finished: true,
    status: 'completed',
    exitCode: 0,
  };
  await act(async () => {
    root.render(
      React.createElement(ShellJobOutputView, {
        sessionId: 'sess-1',
        row,
        clock: Date.now(),
        stop: { phase: 'idle' },
        releasing: false,
        onBack: () => {},
        onStop: () => {},
        onDismiss: () => {},
      })
    );
    await flush();
  });
  const copy = document.querySelector('.composer-island-output-copy');
  await act(async () => {
    copy.click();
    await flush();
  });
  assert.deepEqual(commands, [['copy', 'built ok\n']]);
  assert.equal(copy.textContent, 'Copy', 'a refused copy does not claim it was copied');

  copySucceeds = true;
  await act(async () => {
    copy.click();
    await flush();
  });
  assert.equal(commands.length, 2);
  assert.equal(copy.textContent, 'Copied');
});
