// Save / Discard / Cancel before unsaved files lose their place.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

test('a save that breaks off unlocks the question, tells why, and can be tried again', async (t) => {
  const { root } = installTestDom(t, { rootId: 'root' });
  const { useUnsavedQuestion } = await import('./use-unsaved-question.ts');
  const saves = [() => Promise.reject(new Error('the editor is gone')), () => Promise.resolve(true)];
  const editorSaveHandles = { current: new Map([['a', { save: () => saves.shift()(), discard: async () => {} }]]) };
  let question;
  const Host = () => {
    question = useUnsavedQuestion({ editorSaveHandles, handleFileDirty() {} });
    return null;
  };
  await act(async () => root.render(React.createElement(Host)));
  let proceeded = 0;
  await act(async () => question.askUnsaved([{ key: 'a', title: 'a.md' }], () => (proceeded += 1)));
  await act(async () => assert.rejects(question.saveAndClosePendingTab(), /the editor is gone/));
  assert.equal(question.unsavedCloseBusy, false);
  assert.match(question.unsavedCloseError, /could not be saved/);
  assert.equal(proceeded, 0);
  await act(async () => question.saveAndClosePendingTab());
  assert.equal(proceeded, 1);
  assert.equal(question.pendingUnsavedClose, null);
});
