import assert from 'node:assert/strict';
import test from 'node:test';
import { createElement as h, Fragment, memo } from 'react';
import { renderFlowRow } from './transcript-list-flow-row.tsx';
import { declareDrawnFromProps, drawsSame } from './transcript-list-row-equality.ts';
import { HeightSeat } from './transcript-height-motion.tsx';

const twice = (node) => drawsSame(node(), node());

test('a row draws the same again only where all of its content is made of the same values', () => {
  const item = { id: 'a' };
  const Memoized = memo(() => null);
  assert.ok(twice(() => null));
  assert.ok(twice(() => h('div', { className: 'gap', 'aria-hidden': 'true' })));
  assert.ok(twice(() => h(Memoized, { item, live: false, copyText: undefined })));
  assert.ok(
    twice(() => h(HeightSeat, { motionKey: 't' }, h(Fragment, null, h(Memoized, { item }), [h('p', { key: 1 }, 'x')])))
  );
  assert.ok(
    twice(() => h(Memoized, { targets: ['a.html', 'b.html'] })),
    'a list of the same values'
  );

  assert.ok(!drawsSame(h(Memoized, { item }), h(Memoized, { item: { ...item } })), 'another item');
  assert.ok(!drawsSame(h(Memoized, { item }), h(Memoized, { item, live: true })), 'one more prop');
  assert.ok(!drawsSame(h(Memoized, { a: undefined }), h(Memoized, { b: undefined })), 'other props');
  assert.ok(!drawsSame(h(Memoized, { key: 1, item }), h(Memoized, { key: 2, item })), 'another key');
  assert.ok(!drawsSame(h('div'), h('p')), 'another element');
  assert.ok(!drawsSame(h('div', null, 'one'), h('div', null, 'two')), 'other words');
  assert.ok(!drawsSame(null, h('div')), 'something where there was nothing');
  assert.ok(!twice(() => h(Memoized, { onOpen: () => {} })), 'another callback');
  assert.ok(!twice(() => h('div', { style: { height: 1 } })), 'an object that only looks the same');
});

test('a row with a component that does not say it draws from its props alone draws every time', () => {
  const Reads = () => null;
  assert.ok(!twice(() => h(Reads, { id: 1 })));
  assert.ok(!twice(() => h('div', null, h(Fragment, null, h(Reads)))), 'however deep it stands');
  const kept = h(Reads);
  assert.ok(
    drawsSame(h('div', null, kept), h('div', null, kept)),
    'React itself leaves an element it was given before'
  );
  declareDrawnFromProps(Reads);
  assert.ok(twice(() => h(Reads, { id: 1 })));
});

test('a mounted row draws again for any one of its inputs, and for none of them', () => {
  const rows = [{ _tag: 'UserMessage', key: 'u', item: { id: 'u', kind: 'user' } }];
  const nodes = {
    nodeAt: () => h('p', null, 'one'),
    among: (index) => ({ rows, index }),
    paintedAbove: () => -1,
    paintedBelow: () => 1,
  };
  const bind = () => {};
  const row = () => renderFlowRow(0, rows, () => bind, nodes, false, false, false, new Set(), 40, bind);
  const { type, props } = row();
  assert.ok(type.compare(props, row().props), 'drawn with the same');
  for (const input of Object.keys(props)) {
    assert.ok(!type.compare(props, { ...props, [input]: Symbol(input) }), `${input} is not compared`);
  }
});
