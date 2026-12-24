import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const TITLES = { context: 'Context', todo: 'To-do', changes: 'Changes' };
const SECTION = 40;

/** Three categories in the stored order, each `SECTION` px tall, and one section without a category. */
async function mount(t) {
  const { root, document, window } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement', 'Element'] });
  window.localStorage.clear();
  const { RailSection } = await import('./session-rail-parts.tsx');
  const { useSessionRailOrder } = await import('./session-rail-folds.ts');
  const section = (category, title) =>
    React.createElement(
      RailSection,
      { key: title, category, title, open: false, onToggle() {} },
      React.createElement('p', null, title)
    );
  function Panel() {
    const shown = useSessionRailOrder().filter((category) => category in TITLES);
    return React.createElement(
      'div',
      { className: 'session-rail-content' },
      shown.map((category) => section(category, TITLES[category])),
      section(undefined, 'Fixed')
    );
  }
  await act(async () => root.render(React.createElement(Panel)));
  const sections = () => [...document.querySelectorAll('#root .session-rail-sec[data-category]')];
  window.HTMLElement.prototype.getBoundingClientRect = function box() {
    const top = sections().indexOf(this) * SECTION;
    return { top, bottom: top + SECTION, height: SECTION, left: 0, right: 300, width: 300 };
  };
  const fire = async (node, type, { clientY = 0, relatedTarget = null } = {}) => {
    const event = new window.Event(type, { bubbles: true, cancelable: true });
    const dataTransfer = {
      effectAllowed: 'none',
      dropEffect: 'none',
      setData() {},
      setDragImage() {},
    };
    Object.assign(event, { dataTransfer, clientX: 0, clientY, relatedTarget });
    await act(async () => node.dispatchEvent(event));
    return event;
  };
  const sec = (category) => document.querySelector(`.session-rail-sec[data-category="${category}"]`);
  return {
    document,
    fire,
    held: () => [...document.querySelectorAll('.drag-lift-item')].map((card) => card.dataset.category),
    sec,
    head: (category) => sec(category).querySelector('.session-rail-tg'),
    order: () => sections().map((node) => node.dataset.category),
    lines: () =>
      [...document.querySelectorAll('[data-drop-position]')].map(
        (node) => `${node.dataset.dropPosition} ${node.dataset.category}`
      ),
    dimmed: () => [...document.querySelectorAll('[data-reordering]')].map((node) => node.dataset.category),
  };
}

test('a dragged category follows the pointer whole and a line shows where it lands; the order moves on the drop', async (t) => {
  const { document, held, fire, sec, head, order, lines, dimmed } = await mount(t);
  assert.deepEqual(order(), ['context', 'todo', 'changes']);
  assert.equal(head('changes').dataset.dragHandle, '');
  assert.equal(
    document.querySelector('.session-rail-sec:not([data-category]) .session-rail-tg').hasAttribute('data-drag-handle'),
    false,
    'a section that stays where it is drawn has no handle'
  );
  const foreign = await fire(sec('todo'), 'dragover');
  assert.equal(foreign.defaultPrevented, false, 'a drag the panel did not start is refused');

  await fire(head('changes'), 'dragstart');
  assert.deepEqual(held(), ['changes']);
  assert.deepEqual(dimmed(), ['changes']);
  const over = await fire(sec('context'), 'dragover', { clientY: 5 });
  assert.equal(over.defaultPrevented, true);
  assert.equal(over.dataTransfer.dropEffect, 'move');
  assert.deepEqual(lines(), ['before context']);
  assert.deepEqual(order(), ['context', 'todo', 'changes'], 'the sections stand still under the pointer');
  await fire(sec('context'), 'dragover', { clientY: 35 });
  assert.deepEqual(lines(), ['after context'], 'one line, on the half the pointer is in');

  await fire(sec('context'), 'drop', { clientY: 35 });
  await fire(head('changes'), 'dragend');
  assert.deepEqual(order(), ['context', 'changes', 'todo']);
  assert.deepEqual([lines(), dimmed(), held()], [[], [], []]);
});

test('no line where the category would stay, once the pointer has left the panel, or after the drag ends elsewhere', async (t) => {
  const { document, fire, sec, head, order, lines, dimmed } = await mount(t);
  const before = order();
  const [first, second, third] = before;
  await fire(head(second), 'dragstart');
  for (const [category, clientY] of [
    [second, SECTION * 1.5],
    [first, SECTION - 5],
    [third, SECTION * 2 + 5],
  ]) {
    await fire(sec(first), 'dragover', { clientY: 5 });
    assert.deepEqual(lines(), [`before ${first}`]);
    const stays = await fire(sec(category), 'dragover', { clientY });
    assert.equal(stays.defaultPrevented, false, `${category}: the no-drop cursor`);
    assert.deepEqual(lines(), []);
  }
  await fire(sec(first), 'dragover', { clientY: 5 });
  await fire(sec(first), 'dragleave', { relatedTarget: head(first) });
  assert.deepEqual(lines(), [`before ${first}`], 'still inside the section');
  await fire(sec(first), 'dragleave', { relatedTarget: document.body });
  assert.deepEqual(lines(), []);

  await fire(sec(first), 'dragover', { clientY: 5 });
  await fire(head(second), 'dragend');
  assert.deepEqual([lines(), dimmed()], [[], []]);
  assert.deepEqual(order(), before);
  await fire(sec(first), 'dragover', { clientY: 5 });
  assert.deepEqual(lines(), [], 'the drag is over');
});
