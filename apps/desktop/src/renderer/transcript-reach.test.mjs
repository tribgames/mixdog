import assert from 'node:assert/strict';
import test from 'node:test';

const { TranscriptFlowModel, transcriptReach } = await import('./transcript-flow-virtualizer.ts');

const rowsOf = (sizes) => sizes.map((_, n) => ({ _tag: 'UserMessage', key: `r${n}`, turnKey: `t${n}` }));

/** The least of the view's height rows are mounted for on either side of it, over a scroll through all of `sizes` by
 *  `step` px and back, where rows are left to mount. */
function leastReach(sizes, viewportHeight, step, scrolled = 0) {
  const model = new TranscriptFlowModel();
  model.setRows(rowsOf(sizes), (index) => sizes[index]);
  const end = Math.max(0, model.totalRowsHeight() - viewportHeight);
  const last = sizes.length - 1;
  let window = null;
  let least = Number.POSITIVE_INFINITY;
  const look = (scrollTop) => {
    window = model.computeWindow({
      scrollTop,
      scrollInset: 0,
      viewportHeight,
      bottomInset: 0,
      following: false,
      selectionPinned: [],
      activeIndexes: [],
      previous: window,
      useHysteresis: true,
      ...transcriptReach(viewportHeight, scrolled),
    });
    if (window.start > 0) least = Math.min(least, scrollTop - model.rowStart(window.start));
    if (window.end < last) least = Math.min(least, model.rowEnd(window.end) - scrollTop - viewportHeight);
  };
  for (let top = 0; top < end; top += step) look(top);
  for (let top = end; top > 0; top -= step) look(top);
  return least;
}

test('rows stand mounted for the farthest step a frame takes, whatever rows are met on the way', () => {
  const cases = {
    'rows of a line': Array.from({ length: 2_000 }, () => 28),
    'thin rows': Array.from({ length: 4_000 }, () => 6),
    'tall rows': Array.from({ length: 200 }, (_, n) => 200 + ((n * 977) % 3_000)),
    'runs of rows that draw nothing': Array.from({ length: 3_000 }, (_, n) => (n % 400 < 340 ? 0 : 40)),
  };
  for (const [name, sizes] of Object.entries(cases)) {
    for (const height of [320, 900]) {
      for (const step of [40, 470, height * 1.2]) {
        const reach = leastReach(sizes, height, step);
        assert.ok(reach >= height * 1.25, `${name}, a view of ${height}, steps of ${step}: ${reach} px`);
      }
      const wheel = leastReach(sizes, height, 1_900, height / 2);
      assert.ok(wheel >= 2_000, `${name}, a view of ${height}, a wheel under way: ${wheel} px`);
    }
  }
});
