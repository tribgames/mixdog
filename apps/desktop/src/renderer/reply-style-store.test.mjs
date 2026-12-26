import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

/** Two windows' worth of one PC: what the core keeps, and who hears a change. */
function core(style) {
  const heard = new Set();
  return {
    style,
    api: {
      async readReplyStyle() {
        return this.core.style;
      },
      async writeReplyStyle(next) {
        if (this.core.refuses) throw new Error('refused');
        this.core.style = next;
        return next;
      },
      subscribeSettingsChanged(listener) {
        heard.add(listener);
        return () => heard.delete(listener);
      },
    },
    announce: (scope) => {
      for (const listener of heard) listener({ scope });
    },
  };
}

test('the reply style shown is the core’s, follows a change made elsewhere, and a refused choice goes back', async (t) => {
  const { root, window } = installTestDom(t, { rootId: 'root', replyStyle: '' });
  const pc = core('full');
  pc.api.core = pc;
  window.mixdogDesktop = pc.api;
  const { saveReplyStyle, useReplyStyle } = await import('./reply-style-store.ts');
  const shown = [];
  const Reader = () => {
    shown.push(useReplyStyle());
    return null;
  };
  await act(async () => root.render(React.createElement(Reader)));
  assert.equal(shown[0], 'concise', 'the short one until the core answers');
  assert.equal(shown.at(-1), 'full');
  pc.style = 'answer';
  await act(async () => pc.announce('git'));
  assert.equal(shown.at(-1), 'full');
  await act(async () => pc.announce('desktop'));
  assert.equal(shown.at(-1), 'answer');
  await act(async () => saveReplyStyle('concise'));
  assert.equal(pc.style, 'concise');
  assert.equal(shown.at(-1), 'concise');
  pc.refuses = true;
  await act(async () => assert.rejects(saveReplyStyle('full')));
  assert.equal(shown.at(-1), 'concise');
  assert.equal(window.localStorage.getItem('mixdog.desktop.reply-style-heard.v1'), 'concise');
});

test('two choices in a row, both refused, go back to the one the core keeps', async (t) => {
  const { root, window } = installTestDom(t, { rootId: 'root', replyStyle: '' });
  const refusals = [];
  window.mixdogDesktop = {
    readReplyStyle: async () => 'answer',
    writeReplyStyle: () => new Promise((_resolve, reject) => refusals.push(reject)),
  };
  const { getReplyStyle, saveReplyStyle, useReplyStyle } = await import('./reply-style-store.ts');
  const Reader = () => {
    useReplyStyle();
    return null;
  };
  await act(async () => root.render(React.createElement(Reader)));
  assert.equal(getReplyStyle(), 'answer');
  const saves = [];
  await act(async () => {
    saves.push(saveReplyStyle('full'), saveReplyStyle('concise'));
  });
  assert.equal(getReplyStyle(), 'concise');
  await act(async () => {
    for (const refuse of refusals) refuse(new Error('refused'));
    await Promise.allSettled(saves);
  });
  assert.equal(getReplyStyle(), 'answer');
});
