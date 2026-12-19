// The scroll-jump log keeps each view's own excuse: a move one view makes on purpose does not hide another view's jump.
import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, { html: '<!doctype html><html><body></body></html>' });

const { excuseScrollJump, setScrollJumpLogEnabled, watchScrollJumps } = await import('./transcript-scroll-jump-log.ts');

/** A view showing one row at `offset` under its top; `move` shifts it and fires the view's scroll. */
function view() {
  const root = document.createElement('div');
  const row = document.createElement('div');
  row.className = 'transcript-virtual-row';
  row.dataset.timelineKey = 'r1';
  root.append(row);
  document.body.append(root);
  let offset = 40;
  root.getBoundingClientRect = () => ({ top: 0, bottom: 500, height: 500, left: 0, right: 500, width: 500 });
  row.getBoundingClientRect = () => ({
    top: offset,
    bottom: offset + 100,
    height: 100,
    left: 0,
    right: 500,
    width: 500,
  });
  return {
    root,
    move(by) {
      offset += by;
      root.dispatchEvent(new window.Event('scroll'));
    },
  };
}

test("one view's excused move leaves another view's jump recorded", () => {
  const frames = [window.requestAnimationFrame, window.cancelAnimationFrame];
  window.requestAnimationFrame = () => 0;
  window.cancelAnimationFrame = () => {};
  setScrollJumpLogEnabled(true);
  const records = [];
  const watch = (session) => ({
    sessionKey: () => session,
    following: () => false,
    readerInput: () => false,
    write: (record) => records.push(record),
  });
  const a = view();
  const b = view();
  const detach = [watchScrollJumps(a.root, watch('a')), watchScrollJumps(b.root, watch('b'))];
  try {
    a.move(0);
    b.move(0);
    excuseScrollJump(a.root, 'reader-place');
    b.move(300);
    assert.deepEqual(
      records.map((record) => record.session),
      ['b'],
      "b's jump is recorded"
    );
    a.move(300);
    assert.deepEqual(
      records.map((record) => record.session),
      ['b'],
      "a's own move is excused"
    );
  } finally {
    for (const end of detach) end();
    setScrollJumpLogEnabled(false);
    [window.requestAnimationFrame, window.cancelAnimationFrame] = frames;
  }
});
