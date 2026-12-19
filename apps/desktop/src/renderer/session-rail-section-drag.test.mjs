import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

test("a category's head is a grab handle, its section dims while held, and only a held section is taken", async (t) => {
  const { root, document, window } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement', 'Element'] });
  const { RailSection, sessionRailDragging } = await import('./session-rail-parts.tsx');
  const section = (category, title) =>
    React.createElement(
      RailSection,
      { category, title, open: false, onToggle() {} },
      React.createElement('p', null, title)
    );
  await act(async () =>
    root.render(
      React.createElement(
        'div',
        { className: 'session-rail-content' },
        section('changes', 'Changes'),
        section('todo', 'To-do'),
        section(undefined, 'Fixed')
      )
    )
  );
  const dataTransfer = {
    effectAllowed: 'none',
    dropEffect: 'none',
    setData() {},
    setDragImage() {},
  };
  const dragEvent = (type) => {
    const event = new window.Event(type, { bubbles: true, cancelable: true });
    Object.defineProperty(event, 'dataTransfer', { value: dataTransfer });
    Object.defineProperty(event, 'clientX', { value: 0 });
    Object.defineProperty(event, 'clientY', { value: 0 });
    return event;
  };
  const sec = (category) => document.querySelector(`.session-rail-sec[data-category="${category}"]`);
  const head = (category) => sec(category).querySelector('.session-rail-tg');
  assert.equal(head('changes').dataset.dragHandle, '');
  assert.equal(
    document.querySelector('.session-rail-sec:not([data-category]) .session-rail-tg').hasAttribute('data-drag-handle'),
    false,
    'a section that stays where it is drawn has no handle'
  );

  const foreign = dragEvent('dragover');
  await act(async () => sec('todo').dispatchEvent(foreign));
  assert.equal(foreign.defaultPrevented, false, 'a drag the panel did not start is refused');

  await act(async () => head('changes').dispatchEvent(dragEvent('dragstart')));
  assert.equal(sessionRailDragging(), true);
  await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  assert.equal(sec('changes').dataset.reordering, 'true', 'the held section dims in place');
  for (const category of ['todo', 'changes']) {
    dataTransfer.dropEffect = 'none';
    const over = dragEvent('dragover');
    await act(async () => sec(category).dispatchEvent(over));
    assert.equal(over.defaultPrevented, true, category);
    assert.equal(dataTransfer.dropEffect, 'move', category);
  }
  await act(async () => head('changes').dispatchEvent(dragEvent('dragend')));
  assert.equal(sessionRailDragging(), false);
  assert.equal(document.querySelector('[data-reordering]'), null);
});
