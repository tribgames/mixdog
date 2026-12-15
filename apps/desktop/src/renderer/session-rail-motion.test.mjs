import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act, useRef, useState } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { useSessionRailMotion } from './session-rail-motion.ts';

const h = React.createElement;

/** A panel of `cards` for `session`, with the browser's animations stood in for: each is recorded and ends on demand. */
async function mountPanel(t, globals) {
  const view = installTestDom(t, { expose: ['HTMLElement', 'Node', 'Event'], rootId: 'root', globals });
  view.window.CSS = { supports: () => true };
  const animations = [];
  view.window.HTMLElement.prototype.animate = function animate(frames) {
    const animation = {
      card: this.dataset.category,
      target: this,
      frames,
      cancelled: false,
      onfinish: null,
      cancel() {
        this.cancelled = true;
      },
      end() {
        this.onfinish?.();
      },
    };
    animations.push(animation);
    return animation;
  };
  /** A card that shows or hides by itself, as the Git card does on a status refresh. */
  const own = {};
  function OwnCard() {
    const [shown, setShown] = useState(false);
    own.show = setShown;
    return shown ? h('section', { className: 'session-rail-sec', 'data-category': 'git' }) : null;
  }
  function Panel({ session, cards, settling = false }) {
    const content = useRef(null);
    useSessionRailMotion(content, session, settling);
    return h(
      'div',
      { ref: content, className: 'session-rail-content' },
      cards.map((category) =>
        category === 'git'
          ? h(OwnCard, { key: category })
          : h('section', { key: category, className: 'session-rail-sec', 'data-category': category })
      )
    );
  }
  const render = (session, cards, settling = false) =>
    act(async () => view.root.render(h(Panel, { session, cards, settling })));
  const shown = () =>
    [...view.document.querySelectorAll('.session-rail-sec')].map(
      (card) => `${card.dataset.category}${card.hasAttribute('data-leaving') ? ' (leaving)' : ''}`
    );
  const running = () => animations.filter((animation) => !animation.cancelled);
  const card = (category) => view.document.querySelector(`.session-rail-sec[data-category="${category}"]`);
  return {
    animations,
    running,
    render,
    shown,
    card,
    content: () => view.document.querySelector('.session-rail-content'),
    showOwn: (value) => act(async () => own.show(value)),
  };
}

test('a card that arrives while the panel is shown opens from nothing to its own height; the cards drawn with the panel stand at once', async (t) => {
  const panel = await mountPanel(t);
  await panel.render('s1', ['info', 'context']);
  assert.deepEqual(panel.animations, [], 'nothing moves at the first draw');
  await panel.render('s1', ['info', 'todo', 'context']);
  assert.deepEqual(
    panel.animations.map((animation) => animation.card),
    ['todo']
  );
  const [from, to] = panel.animations[0].frames;
  assert.equal(from.height, '0px');
  assert.equal(from.opacity, 0);
  assert.equal(to.height, 'auto', 'the height it has by then, not the one it had as it arrived');
  assert.equal(to.opacity, 1);
});

test('a retained section eases from its previous size as rows arrive and leave, never from another session', async (t) => {
  const watched = new Map();
  const panel = await mountPanel(t, {
    ResizeObserver: class {
      constructor(callback) {
        this.callback = callback;
      }
      observe(target) {
        watched.set(target, this.callback);
      }
      unobserve(target) {
        watched.delete(target);
      }
      disconnect() {
        watched.clear();
      }
    },
  });
  await panel.render('s1', ['info', 'context']);
  const target = panel.card('info');
  const resize = (blockSize) => watched.get(target)?.([{ target, borderBoxSize: [{ blockSize, inlineSize: 300 }] }]);
  resize(152);
  assert.deepEqual(panel.running(), []);
  resize(184);
  assert.equal(panel.running().length, 1, 'the usage row moves the section below smoothly');
  const [growth] = panel.running();
  assert.equal(growth.frames[0].height, '152px');
  assert.equal(growth.frames[1].height, '184px');
  resize(165);
  assert.deepEqual(panel.running(), [growth], 'the animation does not retrigger itself');
  growth.end();
  resize(152);
  assert.equal(panel.running().length, 1, 'a row removed during the fold eases back from its landing height');
  assert.equal(panel.running()[0].frames[0].height, '184px');
  await panel.render('s2', ['info', 'context']);
  resize(120);
  assert.deepEqual(panel.running(), []);
});

test('a Branch row entering or leaving moves the following rows without clipping the Info section', async (t) => {
  const watched = new Map();
  const panel = await mountPanel(t, {
    ResizeObserver: class {
      constructor(callback) {
        this.callback = callback;
      }
      observe(target) {
        watched.set(target, this.callback);
      }
      unobserve(target) {
        watched.delete(target);
      }
      disconnect() {
        watched.clear();
      }
    },
  });
  await panel.render('s1', ['info']);
  const info = panel.card('info');
  const slot = info.ownerDocument.createElement('div');
  slot.className = 'session-rail-branch';
  info.append(slot);
  const resize = (height) => {
    Object.defineProperty(slot, 'offsetHeight', { configurable: true, value: height });
    watched.get(info)?.([{ target: info, borderBoxSize: [{ blockSize: 184 + height, inlineSize: 300 }] }]);
  };
  resize(0);
  resize(32);
  assert.ok(panel.running()[0]?.target === slot, 'the row itself opens');
  assert.equal(info.style.overflow, '');
  panel.running()[0].end();
  resize(0);
  assert.ok(panel.running()[0]?.target === slot, 'the row itself closes');
  assert.deepEqual(
    panel.running()[0].frames.map((frame) => frame.height),
    ['32px', '0px']
  );
});

test('a card that leaves closes in its place and is gone once closed', async (t) => {
  const panel = await mountPanel(t);
  await panel.render('s1', ['info', 'todo', 'context']);
  await panel.render('s1', ['info', 'context']);
  assert.deepEqual(panel.shown(), ['info', 'todo (leaving)', 'context'], 'it stands where it was while it closes');
  assert.equal(panel.animations.at(-1).frames[1].height, '0px');
  // Another commit meanwhile leaves the closing card alone.
  await panel.render('s1', ['info', 'context']);
  assert.equal(panel.animations.length, 1);
  await act(async () => panel.animations[0].end());
  assert.deepEqual(panel.shown(), ['info', 'context']);
});

test('a card that shows and hides by itself, with no render of the panel, opens and closes once', async (t) => {
  const panel = await mountPanel(t);
  await panel.render('s1', ['info', 'git', 'context']);
  await panel.showOwn(true);
  assert.deepEqual(panel.shown(), ['info', 'git', 'context']);
  assert.equal(panel.animations.length, 1, 'it opens as it appears');
  await act(async () => panel.animations[0].end());
  await panel.render('s1', ['info', 'git', 'context']);
  assert.equal(panel.animations.length, 1, 'the panel’s next render opens nothing again');
  await panel.showOwn(false);
  assert.deepEqual(panel.shown(), ['info', 'git (leaving)', 'context']);
  await panel.render('s1', ['info', 'git', 'context']);
  assert.equal(panel.running().length, 1, 'and closes nothing twice');
});

test('a card turned round mid-way goes on from where it stands, whichever way', async (t) => {
  const panel = await mountPanel(t);
  await panel.render('s1', ['info', 'context']);
  await panel.render('s1', ['info', 'todo', 'context']);
  // Where the opening card stands as it is taken away (the fold's own state, stood in for by its style).
  panel.card('todo').style.height = '37px';
  await panel.render('s1', ['info', 'context']);
  assert.deepEqual(
    panel.running().map((animation) => animation.card),
    ['todo'],
    'the opening fold gives way to the closing one'
  );
  assert.equal(panel.running()[0].frames[0].height, '37px', 'it closes from there, not from its full height');
  assert.equal(panel.running()[0].frames[1].height, '0px');
  // Back again before it has closed: one card of the category, opening from where the closing one stood.
  panel.card('todo').style.height = '12px';
  await panel.render('s1', ['info', 'todo', 'context']);
  assert.deepEqual(panel.shown(), ['info', 'todo', 'context']);
  assert.equal(panel.running().length, 1);
  assert.equal(panel.running()[0].frames[0].height, '12px');
  assert.equal(panel.running()[0].frames[1].height, 'auto');
});

test('two cards leaving one after the other each close where they stood', async (t) => {
  const panel = await mountPanel(t);
  await panel.render('s1', ['agents', 'shells', 'changes']);
  await panel.render('s1', ['agents', 'changes']);
  await panel.render('s1', ['changes']);
  assert.deepEqual(panel.shown(), ['agents (leaving)', 'shells (leaving)', 'changes']);
  // Both at once keep their order too.
  await panel.render('s2', ['agents', 'shells', 'changes']);
  await panel.render('s2', ['changes']);
  assert.deepEqual(panel.shown(), ['agents (leaving)', 'shells (leaving)', 'changes']);
  // One of them back while the other still closes: it takes the place its closing card had.
  await panel.render('s2', ['agents', 'changes']);
  assert.deepEqual(panel.shown(), ['agents', 'shells (leaving)', 'changes']);
  // And the order React keeps still holds for what comes next.
  await panel.render('s2', ['agents', 'shells', 'changes']);
  assert.deepEqual(panel.shown(), ['agents', 'shells', 'changes']);
});

test('a card back after another has come to stand past its closing one opens where it belongs', async (t) => {
  const panel = await mountPanel(t);
  await panel.render('s1', ['shells', 'changes']);
  await panel.render('s1', ['changes']);
  await panel.render('s1', ['agents', 'changes']);
  await panel.render('s1', ['agents', 'shells', 'changes']);
  assert.deepEqual(
    panel.shown(),
    ['shells (leaving)', 'agents', 'shells', 'changes'],
    'the order of the panel’s own cards is kept'
  );
  assert.equal(panel.running().at(-1).frames[0].height, '0px', 'it opens from nothing, the old one closing on its own');
});

test('a card moved in the order neither opens nor closes', async (t) => {
  const panel = await mountPanel(t);
  await panel.render('s1', ['info', 'todo', 'context']);
  await panel.render('s1', ['todo', 'info', 'context']);
  assert.deepEqual(panel.animations, []);
  assert.deepEqual(panel.shown(), ['todo', 'info', 'context']);
});

test('another session’s cards stand at once: nothing opens or closes across a switch, and a card still closing is gone', async (t) => {
  const panel = await mountPanel(t);
  await panel.render('s1', ['info', 'todo', 'shells']);
  await panel.render('s1', ['info', 'todo']);
  assert.deepEqual(panel.shown(), ['info', 'todo', 'shells (leaving)']);
  await panel.render('s2', ['info', 'context', 'agents']);
  assert.deepEqual(panel.running(), []);
  assert.deepEqual(panel.shown(), ['info', 'context', 'agents']);
});

test('arriving and leaving cards never detach surviving sections or reset inner scrollTop', async (t) => {
  const panel = await mountPanel(t);
  await panel.render('s1', ['info', 'context']);
  const info = panel.card('info');
  info.scrollTop = 140;
  let infoDetached = 0;
  const origRemove = info.remove.bind(info);
  info.remove = () => {
    infoDetached += 1;
    return origRemove();
  };
  const root = panel.content();
  const origInsertBefore = root.insertBefore.bind(root);
  root.insertBefore = (node, ref) => {
    if (node === info) infoDetached += 1;
    return origInsertBefore(node, ref);
  };
  await panel.render('s1', ['todo', 'info', 'context']);
  assert.equal(infoDetached, 0, 'surviving section is never detached or re-inserted on sibling arrival');
  assert.equal(info.scrollTop, 140, 'inner scroll position is preserved');
  assert.equal(panel.animations.at(-1)?.frames[0]?.marginBottom, undefined, 'no marginBottom shift');
  await panel.render('s1', ['info', 'context']);
  assert.equal(infoDetached, 0, 'surviving section is never detached or re-inserted on sibling leave');
  assert.equal(info.scrollTop, 140);
});

test('async hydration arrivals while settling stand without animating; live arrivals after settling animate', async (t) => {
  const panel = await mountPanel(t);
  await panel.render('s1', ['info', 'context'], false);
  await panel.render('s2', ['info'], true);
  assert.deepEqual(panel.animations, [], 'initial switch render does not animate');
  await panel.render('s2', ['info', 'context', 'changes'], true);
  assert.deepEqual(panel.animations, [], 'async hydration arrivals while settling do not animate');
  await panel.render('s2', ['info', 'context', 'changes'], false);
  assert.deepEqual(panel.animations, [], 'completing settlement does not animate');
  await panel.render('s2', ['info', 'context', 'changes', 'shells'], false);
  assert.deepEqual(
    panel.animations.map((animation) => animation.card),
    ['shells'],
    'live arrivals after hydration settled animate normally'
  );
});
