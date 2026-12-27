import assert from 'node:assert/strict';
import test from 'node:test';
import { JSDOM } from 'jsdom';
import { attachTranscriptSelectionDrag } from './transcript-selection-drag.ts';

function selectionFixture(t) {
  const dom = new JSDOM(
    '<!doctype html><html><body><div id="root">' +
      '<div class="transcript-virtual-row" data-index="0">top</div>' +
      '<div class="transcript-virtual-row" data-index="1">middle</div>' +
      '<div class="transcript-virtual-row" data-index="2">bottom</div>' +
      '</div><p id="other">other text</p></body></html>'
  );
  const { window } = dom;
  const { document } = window;
  const globals = ['window', 'document', 'Element', 'HTMLElement', 'DOMRect'];
  const previous = new Map(globals.map((key) => [key, Object.getOwnPropertyDescriptor(globalThis, key)]));
  for (const key of globals) {
    Object.defineProperty(globalThis, key, { configurable: true, value: window[key] });
  }
  const frames = new Map();
  let nextFrame = 0;
  window.requestAnimationFrame = (callback) => {
    frames.set(++nextFrame, callback);
    return nextFrame;
  };
  window.cancelAnimationFrame = (id) => frames.delete(id);
  const flushFrame = () => {
    for (const [id, callback] of [...frames]) {
      if (frames.delete(id)) callback(0);
    }
  };
  const root = document.getElementById('root');
  root.getBoundingClientRect = () => new window.DOMRect(100, 100, 400, 400);
  Object.defineProperties(root, {
    clientWidth: { value: 384 }, // The rightmost 16px is the scrollbar gutter.
    clientHeight: { value: 400 },
  });
  const rows = [...root.children];
  const boxes = [
    new window.DOMRect(112, 112, 372, 60),
    new window.DOMRect(112, 210, 372, 100),
    new window.DOMRect(112, 400, 372, 98),
  ];
  rows.forEach((row, index) => {
    row.getBoundingClientRect = () => boxes[index];
  });
  const hitRow = (x, y) =>
    rows.find((_, index) => {
      const box = boxes[index];
      return x >= box.left && x < box.right && y >= box.top && y < box.bottom;
    });
  document.elementFromPoint = (x, y) => hitRow(x, y) ?? (x >= 100 && x < 500 && y >= 100 && y < 500 ? root : null);
  const caretReads = [];
  document.caretPositionFromPoint = (x, y) => {
    caretReads.push({ x, y });
    const row = hitRow(x, y);
    if (!row) return { offsetNode: root, offset: 0 };
    const box = row.getBoundingClientRect();
    return {
      offsetNode: row.firstChild,
      offset: x < (box.left + box.right) / 2 ? 0 : row.textContent.length,
    };
  };
  // Count the reads that force style/layout, to prove a touch scroll skips them.
  const reads = { selection: 0, scrollTop: 0 };
  const nativeGetSelection = window.getSelection.bind(window);
  window.getSelection = () => {
    reads.selection += 1;
    return nativeGetSelection();
  };
  let scrollTop = 0;
  Object.defineProperty(root, 'scrollTop', {
    configurable: true,
    get: () => {
      reads.scrollTop += 1;
      return scrollTop;
    },
    set: (value) => {
      scrollTop = value;
    },
  });
  const pins = [];
  const scrolls = [];
  const holds = [];
  let detach = attachTranscriptSelectionDrag({
    root,
    rowKeyAt: (index) => (rows[index] ? `row-${index}` : undefined),
    setPin: (pin) => pins.push(pin),
    onAutoScroll: (delta) => scrolls.push(delta),
    onHold: (held) => holds.push(held),
  });
  // Attaching reads the selection once, for one the transcript comes back to; the reads counted are a gesture's.
  reads.selection = 0;
  const dispose = () => {
    detach?.();
    detach = null;
  };
  t.after(() => {
    dispose();
    window.close();
    for (const [key, descriptor] of previous) {
      if (descriptor) Object.defineProperty(globalThis, key, descriptor);
      else delete globalThis[key];
    }
  });
  const selection = nativeGetSelection();
  // jsdom ships no PointerEvent; a MouseEvent carrying pointerType stands in.
  const emit = (type, x, y, buttons = 1, target = document, button = 0, pointerType = 'mouse') => {
    const event = new window.MouseEvent(type, {
      bubbles: true,
      clientX: x,
      clientY: y,
      buttons,
      button,
    });
    Object.defineProperty(event, 'pointerType', { value: pointerType });
    target.dispatchEvent(event);
  };
  const begin = () => {
    emit('pointerdown', 200, 240, 1, rows[1]);
    // Native selection runs after the capture listener.
    selection.collapse(rows[1].firstChild, 2);
    // The drag's first move past the click slop, still inside the press row.
    emit('pointermove', 206, 240);
  };
  const nativeFallback = () => selection.extend(rows[0].firstChild, 0);
  const snapshot = () => ({
    anchorRow: selection.anchorNode?.parentElement?.dataset.index ?? null,
    anchorOffset: selection.anchorOffset,
    focusRow: selection.focusNode?.parentElement?.dataset.index ?? null,
    focusOffset: selection.focusOffset,
    text: selection.toString(),
  });
  return {
    window,
    document,
    root,
    rows,
    selection,
    frames,
    flushFrame,
    caretReads,
    pins,
    scrolls,
    holds,
    reads,
    emit,
    begin,
    nativeFallback,
    snapshot,
    dispose,
  };
}

const bottomSelection = {
  anchorRow: '1',
  anchorOffset: 2,
  focusRow: '2',
  focusOffset: 6,
  text: 'ddlebottom',
};

for (const correctedBeforeRelease of [false, true]) {
  test(`bottom-right release settles after the native write (prior frame: ${correctedBeforeRelease})`, (t) => {
    const f = selectionFixture(t);
    f.begin();
    f.emit('pointermove', 900, 700);
    f.nativeFallback();
    if (correctedBeforeRelease) {
      f.flushFrame();
      assert.deepEqual(f.snapshot(), bottomSelection);
    }
    f.emit('pointerup', 900, 700, 0);
    // Model Chromium's final write AFTER the capture-phase pointerup listener.
    f.nativeFallback();
    const pinsBeforeCorrection = f.pins.length;
    f.document.dispatchEvent(new f.window.Event('selectionchange'));
    assert.equal(f.pins.length, pinsBeforeCorrection);
    f.flushFrame();
    assert.deepEqual(f.snapshot(), bottomSelection);
    assert.deepEqual(f.pins.at(-1), {
      anchor: { key: 'row-1', index: 1 },
      focus: { key: 'row-2', index: 2 },
    });
    assert.equal(f.root.dataset.transcriptSelectionRoot, undefined);
    assert.equal(f.document.documentElement.dataset.transcriptSelecting, undefined);
    assert.equal(f.frames.size, 0);

    f.emit('pointermove', 110, 110, 0);
    f.root.scrollTop = 40;
    f.root.dispatchEvent(new f.window.Event('scroll'));
    f.flushFrame();
    assert.deepEqual(f.snapshot(), bottomSelection);
    assert.deepEqual(f.scrolls, []);
  });
}
