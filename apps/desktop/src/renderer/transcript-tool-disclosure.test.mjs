import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act, useRef } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { MOTION_MS, easedAt, installHeightMotion } from './test-support/height-motion.mjs';

const LINE = 20;
const OUTPUT_LINES = 12;
/** The round's boxes in px: its summary line, a call's line, a call's body (18px of insets, its output lines, and a
 *  live line of `#`s wrapping every 40 of them), and the call list's 8px + 2px of room around its frame. */
function roundLayout(element, stacked) {
  const classes = element.classList;
  if (classes.contains('tool-activity-header')) return 40;
  if (classes.contains('tool-activity-item-header')) return 34;
  if (classes.contains('tool-activity-item-body-inner')) {
    const live = element.textContent.match(/#+/)?.[0].length ?? 0;
    return 18 + LINE * (new Set(element.textContent.match(/out-line-\d+\b/g)).size + Math.ceil(live / 40));
  }
  if (classes.contains('tool-activity-reveal-clip')) return 10 + stacked();
  return undefined;
}
const shellCall = (id, status = 'done') => ({
  id,
  kind: 'tool',
  name: 'shell',
  args: { command: `npm test ${id}` },
  result: Array.from({ length: OUTPUT_LINES }, (_, index) => `out-line-${index + 1}`).join('\n'),
  status,
});

const assertNear = (actual, expected, message) =>
  assert.ok(Math.abs(actual - expected) < 0.01, `${message}: ${actual} is not ${expected}`);

/** A tool round in a page with a held frame clock and the round's layout. */
async function mountRound(t, { expansion = 'collapsed', reduced = false } = {}) {
  // Before the page's own teardown: the setting is put back while the page is still there.
  let cleanup = async () => {};
  t.after(() => cleanup());
  const { root, document, window } = installTestDom(t, {
    rootId: 'root',
    expose: ['Node', 'Element', 'HTMLElement', 'MouseEvent', 'Event', 'CustomEvent'],
  });
  const motion = installHeightMotion(window, roundLayout, { reduced });
  const { setToolActivityExpansion } = await import('./tool-activity-expansion.ts');
  const { ToolActivityGroup, resetToolDisclosureScope } = await import('./transcript-tool-ui.tsx');
  const { TRANSCRIPT_DISCLOSURE_TOGGLE_EVENT } = await import('./transcript-disclosure-toggle.ts');
  const scope = `test-round-${Math.random().toString(36).slice(2)}`;
  setToolActivityExpansion(expansion);
  const toggles = [];
  // The toggles whose change the round has said landed, as a transcript hears it (it lets go of the row then).
  const landed = [];
  document.addEventListener(TRANSCRIPT_DISCLOSURE_TOGGLE_EVENT, (event) => {
    const { detail } = event;
    toggles.push(detail.opening);
    detail.release = () => landed.push(detail.opening);
  });
  cleanup = async () => {
    await act(async () => setToolActivityExpansion('collapsed'));
    resetToolDisclosureScope(scope);
    motion.restore();
  };
  const height = (selector) => {
    const element = document.querySelector(selector);
    return element ? motion.heightOf(element) : null;
  };
  return {
    document,
    motion,
    toggles,
    landed,
    height,
    /** The height the open call's body content takes: where its body comes to rest. */
    content: () => height('.tool-activity-item-body-inner'),
    show: (items, props = {}) =>
      act(async () => root.render(React.createElement(ToolActivityGroup, { items, disclosureScope: scope, ...props }))),
    click: (selector) => act(async () => document.querySelector(selector).click()),
    /** Lets `ms` of the clock pass and paints the frame there. */
    run: (ms) => act(async () => motion.frame(ms)),
  };
}

test('a call opened by hand eases its body open from nothing; closed, it eases shut as it was, then goes', async (t) => {
  const round = await mountRound(t);
  await round.show([shellCall('c-open')]);
  await round.click('.tool-activity-header');
  await round.run(MOTION_MS);

  await round.click('.tool-activity-item-toggle');
  assert.ok(round.document.querySelector('.tool-activity-item-body'), 'the body is drawn at once');
  assert.match(round.document.querySelector('.tool-activity-item-body').textContent, /out-line-12\b/, 'in full');
  const full = round.content();
  assert.ok(full > LINE * OUTPUT_LINES);
  assert.equal(round.height('.tool-activity-item-body'), 0, 'from nothing');
  await round.run(45);
  assertNear(round.height('.tool-activity-item-body'), easedAt(0, full, 45), 'a quarter of the clock in');
  await round.run(45);
  assertNear(round.height('.tool-activity-item-body'), easedAt(0, full, 90), 'halfway');
  await round.run(MOTION_MS - 90);
  assert.equal(round.height('.tool-activity-item-body'), full, 'it lands open in full');
  assert.equal(round.document.querySelector('.tool-activity-item-body').getAttribute('style'), null, 'nothing held');
  assert.equal(round.motion.queued(), 0, 'no frame is asked for once it rests');
  assert.deepEqual(round.toggles, [true, true], 'the reader’s toggles are announced');

  await round.click('.tool-activity-item-toggle');
  assert.equal(round.height('.tool-activity-item-body'), full, 'closing starts where it stood');
  await round.run(60);
  assertNear(round.height('.tool-activity-item-body'), easedAt(full, 0, 60), 'a third of the way shut');
  assert.match(
    round.document.querySelector('.tool-activity-item-body').textContent,
    /out-line-12\b/,
    'drawn as it was'
  );
  await round.run(MOTION_MS - 60);
  assert.equal(round.document.querySelector('.tool-activity-item-body'), null, 'shut, the body goes');
  assert.equal(round.motion.queued(), 0);
});

for (const expansion of ['collapsed', 'all'])
  test(`a group of redacted thoughts alone is its line, with no button and no arrow (${expansion})`, async (t) => {
    const redacted = (id) => ({ kind: 'thought', id, text: '', redacted: true, startedAt: 5_000, at: 11_000 });
    const line = (said) => React.createElement('span', { className: 'live-activity', ref: said }, 'Thinking');
    const round = await mountRound(t, { expansion });
    const holds = () => ({
      text: round.document.querySelector('.tool-activity-header').textContent.trim(),
      buttons: round.document.querySelectorAll('.tool-activity button, .tool-activity [aria-expanded]').length,
      arrows: round.document.querySelectorAll('.tool-chevron').length,
      open: round.document.querySelector('.tool-activity').dataset.open,
      bodies: round.document.querySelectorAll('.tool-activity-reveal, .tool-activity-work').length,
    });
    const alone = { buttons: 0, arrows: 0, open: 'false', bodies: 0 };
    await round.show([redacted('r1')], { line, running: true });
    await round.click('.tool-activity-header');
    assert.deepEqual(holds(), { text: 'Thinking', ...alone }, 'at work');
    await round.show([redacted('r1'), redacted('r2')], { goesOn: true });
    await round.click('.tool-activity-header');
    assert.deepEqual(holds(), { text: 'Thought for 12s', ...alone });
    await round.show([redacted('r1'), shellCall('c1')]);
    const { buttons, arrows, open } = holds();
    assert.ok(buttons > 0 && arrows > 0, 'a call among them can be opened');
    assert.equal(open, String(expansion === 'all'));
    assert.equal(
      round.document.querySelectorAll('.thought-item').length,
      0,
      'the redacted thought is no row of its own'
    );
  });

test('a call toggled again mid-motion turns back from the height it had reached', async (t) => {
  const round = await mountRound(t);
  await round.show([shellCall('c-rapid')]);
  await round.click('.tool-activity-header');
  await round.run(MOTION_MS);

  await round.click('.tool-activity-item-toggle');
  const full = round.content();
  await round.run(60);
  const opened = easedAt(0, full, 60);
  assertNear(round.height('.tool-activity-item-body'), opened, 'part way open');
  await round.click('.tool-activity-item-toggle');
  assertNear(round.height('.tool-activity-item-body'), opened, 'closing starts where opening was');
  await round.run(45);
  const shutting = easedAt(opened, 0, 45);
  assertNear(round.height('.tool-activity-item-body'), shutting, 'it eases shut from there');
  await round.click('.tool-activity-item-toggle');
  await round.run(90);
  assertNear(round.height('.tool-activity-item-body'), easedAt(shutting, full, 90), 'and open again from there');
  await round.run(MOTION_MS - 90);
  assert.equal(round.height('.tool-activity-item-body'), full);
  assert.equal(round.motion.queued(), 0);
});

test('a round opened again while it closes keeps the reader’s row held until it is open again', async (t) => {
  const round = await mountRound(t);
  await round.show([shellCall('c-back')]);
  await round.click('.tool-activity-header');
  await round.run(MOTION_MS);
  assert.deepEqual(round.landed, [true], 'the opening lands once open');

  await round.click('.tool-activity-header');
  await round.run(60);
  assert.deepEqual(round.landed, [true], 'closing, part way');
  await round.click('.tool-activity-header');
  assert.deepEqual(round.toggles, [true, false, true]);
  assert.deepEqual(round.landed, [true, false], 'the closing gives way to the opening, which is not open yet');
  await round.run(60);
  assert.deepEqual(round.landed, [true, false], 'still on its way back');
  await round.run(MOTION_MS);
  assert.deepEqual(round.landed, [true, false, true], 'it lands once open again');
});

/** A running shell call's output that stands at `text`. */
const printed = (text) => ({ get: () => text, subscribe: () => () => {} });

test('a running command’s one line growing until it wraps eases the call’s body to the line’s new height', async (t) => {
  const round = await mountRound(t, { expansion: 'commands' });
  const call = { id: 'c-wrap', kind: 'tool', name: 'shell', args: { command: 'npm run build' }, status: 'running' };
  // The live line wraps every 40 characters.
  const tailLines = () => {
    const run = round.document.querySelector('.tool-activity-item-body-inner')?.textContent.match(/#+/);
    return run ? Math.ceil(run[0].length / 40) : 0;
  };
  const body = () => round.height('.tool-activity-item-body');
  await round.show([call], { liveOutput: printed('#'.repeat(30)) });
  await round.run(MOTION_MS);
  await round.run(MOTION_MS);
  assert.equal(tailLines(), 1);
  const oneLine = body();

  await round.show([call], { liveOutput: printed('#'.repeat(60)) });
  assert.equal(tailLines(), 2, 'the line has wrapped');
  assert.equal(body(), oneLine, 'from the height it had');
  await round.run(90);
  assertNear(body(), easedAt(oneLine, oneLine + LINE, 90), 'halfway');
  await round.run(MOTION_MS - 90);
  assert.equal(body(), oneLine + LINE);
});

/** The one output of a session, which names no call. It is told with every state the calls are drawn from. */
function runningOutput(round) {
  let text = '';
  const listeners = new Set();
  const print = (next, meanwhile) =>
    act(async () => {
      text = next;
      for (const listener of [...listeners]) listener();
      await meanwhile?.();
    });
  const liveOutput = {
    get: () => text,
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };
  const show = (...calls) => round.show(calls, { liveOutput });
  return {
    print,
    show: (...calls) => print(text, () => show(...calls)),
    printAs: (next, ...calls) => print(next, () => show(...calls)),
  };
}

const runs = (id) => ({ id, kind: 'tool', name: 'shell', args: { command: `run ${id}` } });

test('a command’s last output stays under it once the core lets it go, until its result, and is never another’s', async (t) => {
  const round = await mountRound(t, { expansion: 'commands' });
  const { print, show, printAs } = runningOutput(round);
  /** What stands under each call as live output. */
  const tails = () =>
    [...round.document.querySelectorAll('.tool-activity-item')].map(
      (call) => call.querySelector('[data-live-tail="true"]')?.textContent ?? ''
    );
  await show(runs('a'));
  await print('of a\n');
  await print('');
  assert.deepEqual(tails(), ['of a'], 'kept');
  await show(runs('a'), runs('b'));
  assert.deepEqual(tails(), ['of a', ''], 'and not the next call’s');
  await print('of b\n');
  assert.deepEqual(tails(), ['of a', 'of b'], 'what is printed anew is');
  await show(shellCall('a'), runs('b'));
  assert.deepEqual(tails(), ['', 'of b'], 'the result takes its place');

  await show(shellCall('a'), runs('b'), runs('c'));
  await show(shellCall('a'), shellCall('b'), runs('c'));
  assert.deepEqual(tails(), ['', '', ''], 'an output still told as its call ends does not pass on');
  await print('');
  await show(shellCall('a'), shellCall('b'), runs('c'), runs('d'));
  await print('of c or d\n');
  await print('');
  assert.deepEqual(tails(), ['', '', '', 'of c or d']);
  await show(shellCall('a'), shellCall('b'), shellCall('c'), runs('d'));
  assert.deepEqual(tails(), ['', '', '', ''], 'the call that ended with it had printed it');
  const done = ['a', 'b', 'c', 'd'].map((id) => shellCall(id));
  await printAs('of e\n', ...done, runs('e'));
  assert.equal(tails().at(-1), 'of e', 'a call that starts with its first output shows it');
  await show(...done, runs('e'), runs('f'));
  await printAs('last of f\n', ...done, runs('e'), shellCall('f'));
  assert.deepEqual(tails().slice(-2), ['of e', ''], 'nor does the last output of a call that ends with it pass on');
});

test('a closed command’s output is not shown under the next one, and a command that ends with no result keeps none', async (t) => {
  const round = await mountRound(t, { expansion: 'commands' });
  const { print, show } = runningOutput(round);
  const tail = () => round.document.querySelector('[data-live-tail="true"]')?.textContent;
  await show(runs('a'));
  await round.click('.tool-activity-item-toggle');
  await round.run(MOTION_MS);
  await print('of a\n');
  await show(runs('a'), runs('b'));
  await show(shellCall('a'), runs('b'));
  assert.equal(tail(), undefined);
  await print('of b\n');
  await print('');
  assert.equal(tail(), 'of b');
  // The turn that ran it is over: its round hears no output.
  await round.show([shellCall('a'), runs('b')]);
  assert.equal(tail(), undefined);
  await show(shellCall('a'), runs('b'));
  assert.equal(tail(), undefined, 'nor does it come back');
});

test('the round’s call list eases open, and eases on as the round gains a call', async (t) => {
  const round = await mountRound(t);
  await round.show([shellCall('c-list-1')]);
  assert.equal(round.document.querySelector('.tool-activity-reveal'), null);
  await round.click('.tool-activity-header');
  const list = 10 + 34;
  assert.equal(round.height('.tool-activity-reveal'), 0, 'the list opens from nothing');
  await round.run(90);
  assertNear(round.height('.tool-activity-reveal'), easedAt(0, list, 90), 'halfway');
  await round.run(MOTION_MS - 90);
  assert.equal(round.height('.tool-activity-reveal'), list);

  await round.show([shellCall('c-list-1'), shellCall('c-list-2', 'running')]);
  assert.equal(round.height('.tool-activity-reveal'), list, 'the new call’s line starts hidden');
  await round.run(90);
  assertNear(round.height('.tool-activity-reveal'), easedAt(list, list + 34, 90), 'the list grows to it');
  await round.run(MOTION_MS - 90);
  assert.equal(round.height('.tool-activity-reveal'), list + 34);
  assert.equal(round.motion.queued(), 0);
});

test('opening a session partway through a tool round keeps its last call visible as earlier calls load', async (t) => {
  const round = await mountRound(t, { expansion: 'commands' });
  const last = shellCall('last');
  await round.show([last]);
  const tail = round.height('.tool-activity-reveal');
  await round.show([shellCall('earlier'), last]);
  const full = round.height('.tool-activity-reveal-clip');
  assert.ok(full > tail, 'the older call joined the list');
  assert.equal(round.height('.tool-activity-reveal'), full, 'the last call is not clipped while history loads');
});

test('with reduced motion a call opens and closes at once', async (t) => {
  const round = await mountRound(t, { reduced: true });
  await round.show([shellCall('c-still')]);
  await round.click('.tool-activity-header');
  assert.equal(round.height('.tool-activity-reveal'), 10 + 34, 'the list is open at once');
  await round.click('.tool-activity-item-toggle');
  assert.equal(round.height('.tool-activity-item-body'), round.content(), 'the body is open at once');
  await round.click('.tool-activity-item-toggle');
  assert.equal(round.document.querySelector('.tool-activity-item-body'), null, 'and gone at once');
  assert.equal(round.motion.queued(), 0, 'no frame is asked for');
});

test('ToolActivityItem keeps header flex children invariant and places FullToolOutputButton inside body-inner', async (t) => {
  const { root, document, window } = installTestDom(t, {
    rootId: 'root',
    expose: ['Node', 'Element', 'HTMLElement', 'MouseEvent', 'Event'],
  });
  window.matchMedia = () => ({ matches: true });
  window.mixdogDesktop = {
    // Unanswered: the idle prefetch reads the full output by itself, and the button goes once it has it.
    readTranscriptItem: () => new Promise(() => {}),
  };

  const { ToolActivityGroup, resetToolDisclosureScope } = await import('./transcript-tool-ui.tsx');
  const scope = 'test-disclosure-item';
  resetToolDisclosureScope(scope);
  t.after(() => resetToolDisclosureScope(scope));

  const items = [
    {
      id: 'call-item-1',
      kind: 'tool',
      name: 'shell',
      args: { command: 'npm test', background: true },
      result: 'head\n[… 500 characters omitted …]\ntail',
      remoteOutputTruncated: 5000,
      status: 'done',
    },
  ];

  await act(async () => {
    root.render(React.createElement(ToolActivityGroup, { items, disclosureScope: scope }));
  });
  await act(async () => {
    document.querySelector('.tool-activity-header').click();
  });

  const item = document.querySelector('.tool-activity-item');
  const header = item.querySelector('.tool-activity-item-header');
  const snapshotHeader = () => ({
    children: [...header.children].map((node) => `${node.tagName}:${node.className}`),
    titleChildren: [...header.querySelector('.tool-activity-item-title').children].map((node) => node.tagName),
    text: header.textContent,
  });

  const closedHeader = snapshotHeader();
  assert.equal(header.querySelector('.tool-activity-item-meta'), null);

  await act(async () => {
    item.querySelector('.tool-activity-item-toggle').click();
  });

  assert.equal(item.dataset.open, 'true');
  assert.deepEqual(snapshotHeader(), closedHeader, 'header flex children stay invariant on expand');
  assert.equal(item.children.length, 2, 'item grid has only header and collapsing body (no 3rd implicit row)');
  assert.equal(item.children[0], header);
  assert.equal(item.children[1].className, 'tool-activity-item-body');

  const bodyInner = item.querySelector('.tool-activity-item-body-inner');
  assert.ok(bodyInner, 'body-inner is rendered');
  const fullButton = bodyInner.querySelector('button.tool-activity-preview-more');
  assert.ok(fullButton, 'FullToolOutputButton renders inside .tool-activity-item-body-inner');
  assert.equal(item.querySelector(':scope > button.tool-activity-preview-more'), null);
});

test('a thought cut short offers the rest only where the host can be asked for it', async (t) => {
  const { root, document, window } = installTestDom(t, {
    rootId: 'root',
    expose: ['Node', 'Element', 'HTMLElement', 'MouseEvent', 'Event'],
  });
  window.matchMedia = () => ({ matches: true });
  const { ToolActivityGroup, resetToolDisclosureScope } = await import('./transcript-tool-ui.tsx');
  const thought = { id: 'r1', kind: 'thought', text: 'One more look', remoteOutputTruncated: 9_000 };
  for (const [scope, host, offered] of [
    ['test-thought-asked', { readTranscriptItem: () => new Promise(() => {}) }, 1],
    ['test-thought-mute', {}, 0],
  ]) {
    window.mixdogDesktop = host;
    t.after(() => resetToolDisclosureScope(scope));
    const group = React.createElement(ToolActivityGroup, {
      key: scope,
      items: [thought],
      disclosureScope: scope,
    });
    await act(async () => root.render(group));
    await act(async () => document.querySelector('.tool-activity-header').click());
    await act(async () => document.querySelector('.thought-more').click());
    assert.equal(document.querySelectorAll('.thought-more').length, offered, scope);
  }
});

test('ceilRowHeight rounds up to device-pixel boundaries', async (t) => {
  const { window } = installTestDom(t, {
    rootId: 'root',
    expose: ['HTMLElement'],
  });
  const { ceilRowHeight } = await import('./transcript-list-geometry.ts');

  const setDpr = (dpr) => Object.defineProperty(window, 'devicePixelRatio', { configurable: true, value: dpr });

  setDpr(1);
  assert.equal(ceilRowHeight(100), 100);
  assert.equal(ceilRowHeight(100.2), 101);
  assert.equal(ceilRowHeight(100.5), 101);
  assert.equal(ceilRowHeight(0), 0);

  setDpr(2);
  assert.equal(ceilRowHeight(100), 100);
  assert.equal(ceilRowHeight(100.2), 100.5);
  assert.equal(ceilRowHeight(100.5), 100.5);
  assert.equal(ceilRowHeight(100.6), 101);

  setDpr(1.1);
  assert.equal(ceilRowHeight(100), 100, 'exact integer does not drift upward under non-binary DPR');
});

test('touch deviation quantizes translateY to device pixels and lands on explicit disclosure clicks', async (t) => {
  const { root, document, window } = installTestDom(t, {
    rootId: 'root',
    expose: ['Node', 'Element', 'HTMLElement', 'MouseEvent', 'Event'],
  });
  window.requestAnimationFrame = () => 1;
  window.cancelAnimationFrame = () => {};
  const setDpr = (dpr) => Object.defineProperty(window, 'devicePixelRatio', { configurable: true, value: dpr });

  const { createTouchScrollDeviation, useTouchScrollDeviation } = await import('./transcript-list-touch-deviation.ts');

  const viewport = document.createElement('div');
  const spacer = document.createElement('div');
  const button = document.createElement('button');
  button.className = 'tool-header tool-activity-header';
  button.setAttribute('aria-expanded', 'false');
  const plainText = document.createElement('p');
  spacer.append(button, plainText);
  viewport.append(spacer);
  document.body.append(viewport);

  let native = 200;
  Object.defineProperty(viewport, 'clientHeight', { configurable: true, get: () => 400 });
  Object.defineProperty(viewport, 'scrollHeight', { configurable: true, get: () => 2000 });
  Object.defineProperty(viewport, 'scrollTop', {
    configurable: true,
    get: () => native,
    set: (value) => {
      native = value;
    },
  });

  setDpr(2);
  const direct = createTouchScrollDeviation({
    getViewport: () => viewport,
    getSpacer: () => spacer,
    hasTouchScroll: () => true,
    clampAtEdge: () => false,
    markProgrammaticScroll() {},
  });
  assert.equal(direct.hold(212.3), true);
  assert.equal(spacer.style.transform, 'translateY(-12.5px)');
  assert.equal(spacer.style.marginBottom, '-12.5px');

  setDpr(1);
  assert.equal(direct.hold(212.3), true);
  assert.equal(spacer.style.transform, 'translateY(-12px)');
  assert.equal(spacer.style.marginBottom, '-12px');
  direct.drop();

  // Hook-managed disclosure click landing.
  let hookDeviation = null;
  function Harness() {
    hookDeviation = useTouchScrollDeviation({
      viewport: useRef(viewport),
      spacer: useRef(spacer),
      hasTouchScrollRef: useRef(() => true),
      touchHoldsRef: useRef(() => false),
      domTop: useRef(null),
      markProgrammaticScrollRef: useRef(undefined),
    });
    return null;
  }
  await act(async () => root.render(React.createElement(Harness)));
  setDpr(2);
  assert.equal(hookDeviation.hold(218.2), true);
  assert.equal(spacer.style.transform, 'translateY(-18px)');

  // Clicking non-disclosure text keeps the hold intact.
  await act(async () => {
    plainText.dispatchEvent(new window.MouseEvent('click', { bubbles: true }));
  });
  assert.equal(hookDeviation.amount() > 0, true);

  // Clicking a disclosure header lands the deviation immediately.
  await act(async () => {
    button.dispatchEvent(new window.MouseEvent('click', { bubbles: true }));
  });
  assert.equal(hookDeviation.amount(), 0);
  assert.equal(spacer.style.transform, '');
  // The held amount is the 18.2px correction on the 2x device grid.
  assert.equal(native, 218);
});

test('useTranscriptRowEstimates skips recording heights while a disclosure is mid-animation', async (t) => {
  const { root, document, window } = installTestDom(t, {
    rootId: 'root',
    expose: ['Node', 'Element', 'HTMLElement'],
  });
  window.requestAnimationFrame = () => 1;
  window.cancelAnimationFrame = () => {};
  const { useTranscriptRowEstimates } = await import('./transcript-list-estimates.ts');
  const { transcriptRowHeightStore } = await import('./transcript-row-estimates.ts');
  const { TRANSCRIPT_COLLAPSED_TOOL_ROW_PX, TRANSCRIPT_PART_STEP_PX } = await import('./transcript-virtual-cache.ts');

  const WIDTH = 749;
  const rows = [
    { _tag: 'ToolActivity', key: 'anim:1', turnKey: 't1', items: [{ id: 'a1', kind: 'tool', name: 'read' }] },
    { _tag: 'ToolActivity', key: 'anim:2', turnKey: 't2', items: [{ id: 'a2', kind: 'tool', name: 'read' }] },
  ];
  const rowsRef = { current: rows };
  let estimates;
  function Probe() {
    estimates = useTranscriptRowEstimates({
      rowsRef,
      viewport: { current: null },
      hasScrollGestureRef: { current: () => false },
      surfaceRef: { current: 'coding' },
    });
    return null;
  }
  await act(async () => root.render(React.createElement(Probe)));
  estimates.timelineWidth.current = WIDTH;

  const rowEl = document.createElement('div');
  rowEl.dataset.index = '0';
  const reveal = document.createElement('div');
  reveal.className = 'tool-activity-reveal';
  reveal.setAttribute('data-disclosure-animating', 'true');
  rowEl.append(reveal);

  // Mid-animation measurement must NOT teach the height store.
  estimates.learnRowSizeAt(rowEl, 0, 137);
  assert.equal(transcriptRowHeightStore().knows(rows[1], WIDTH, 'coding', ''), false);
  assert.equal(estimates.estimateRow(1), TRANSCRIPT_COLLAPSED_TOOL_ROW_PX + TRANSCRIPT_PART_STEP_PX);

  // Once transitionend clears the attribute, the settled height is recorded.
  reveal.removeAttribute('data-disclosure-animating');
  estimates.learnRowSizeAt(rowEl, 0, 210);
  assert.equal(transcriptRowHeightStore().knows(rows[1], WIDTH, 'coding', ''), true);
  assert.equal(transcriptRowHeightStore().estimate(rows[1], WIDTH, 'coding', ''), 210);
});

test('a previewed call closed by hand eases shut from its preview, and opens again in full', async (t) => {
  const round = await mountRound(t, { expansion: 'commands' });
  await round.show([shellCall('c-preview')]);
  const item = round.document.querySelector('article.tool-activity-item');
  const shown = () => item.textContent;
  assert.match(shown(), /out-line-5\b/, 'the preview shows the head of the output');
  assert.doesNotMatch(shown(), /out-line-6\b/, 'the preview stops after five lines');
  assert.match(shown(), /\+7 lines/, 'the preview says how much it leaves out');
  const preview = round.content();
  assert.equal(round.height('.tool-activity-item-body'), preview);

  await round.click('[aria-expanded="true"].tool-activity-item-toggle');
  assert.equal(item.querySelector('.tool-activity-item-toggle[aria-expanded="true"]'), null, 'it reads closed at once');
  await round.run(90);
  assertNear(round.height('.tool-activity-item-body'), easedAt(preview, 0, 90), 'the preview eases shut');
  assert.match(shown(), /out-line-5\b/, 'the closing body is still the preview');
  assert.doesNotMatch(shown(), /out-line-6\b/, 'not the full output');
  await round.run(MOTION_MS - 90);
  assert.doesNotMatch(shown(), /out-line-1\b/, 'the closed call draws no body');

  await round.click('.tool-activity-item-toggle');
  assert.match(shown(), /out-line-12\b/, 'a call opened by hand shows its whole output');
  assert.doesNotMatch(shown(), /\+7 lines/);
  const full = round.content();
  assert.ok(full > preview);
  await round.run(90);
  assertNear(round.height('.tool-activity-item-body'), easedAt(0, full, 90), 'and eases open to it');
  await round.run(MOTION_MS - 90);
  assert.equal(round.height('.tool-activity-item-body'), full);
});

test('a live call that opens its round eases the list open without taking the reader’s place', async (t) => {
  const round = await mountRound(t, { expansion: 'commands' });
  const readCall = { id: 'c1', kind: 'tool', name: 'read', args: { path: 'a.ts' }, result: 'ok', status: 'done' };
  const liveCall = { id: 'c2', kind: 'tool', name: 'shell', args: { command: 'echo hi' }, status: 'running' };
  await round.show([readCall]);
  assert.equal(round.document.querySelector('.tool-activity')?.getAttribute('data-open'), 'false');
  assert.equal(round.document.querySelector('.tool-activity-reveal'), null);

  await round.show([readCall, liveCall]);
  assert.ok(round.document.querySelector('.tool-activity-reveal'), 'the list is drawn at once');
  const open = round.height('.tool-activity-reveal-clip');
  assert.ok(open > 10, 'with its calls in it');
  assert.equal(round.height('.tool-activity-reveal'), 0, 'from nothing');
  await round.run(90);
  assertNear(round.height('.tool-activity-reveal'), easedAt(0, open, 90), 'halfway');
  await round.run(MOTION_MS - 90);
  assert.equal(round.height('.tool-activity-reveal'), open);
  assert.deepEqual(round.toggles, [], 'an opening the reader did not make holds no row for them');
});
