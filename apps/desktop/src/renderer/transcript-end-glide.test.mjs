import assert from 'node:assert/strict';
import test from 'node:test';
import { easeGlide, moveGlide } from './transcript-list-end-glide.ts';

const LINE = 26;
/** `lines` coming `apart` ms from each other, at 60 frames a second: how far behind and how fast each frame shows it. */
function played(lines, apart, px = LINE) {
  const glide = { x: 0, v: 0 };
  const frames = [];
  let came = 0;
  for (let at = 0; at < lines * apart + 1200; at += 1000 / 60) {
    let place = 0;
    while (came < lines && came * apart <= at) {
      const before = glide.x;
      moveGlide(glide, px);
      place += px - (glide.x - before);
      came += 1;
    }
    easeGlide(glide, 1000 / 60);
    frames.push({ at, x: glide.x, v: glide.v, atOnce: place });
  }
  return frames;
}

test('a line glides to its place without passing it, and rests there', () => {
  const frames = played(1, 200);
  assert.ok(frames.every(({ x }, at) => x >= 0 && x <= (frames[at - 1]?.x ?? LINE)));
  assert.deepEqual(frames.at(-1), { ...frames.at(-1), x: 0, v: 0 });
});

test('lines a quarter of a second apart go on as one scroll that never stands and never lags past a line and a half', () => {
  for (const apart of [150, 250, 300]) {
    const under = played(12, apart).filter(({ at }) => at > apart * 2 && at < apart * 11);
    assert.ok(Math.max(...under.map(({ x }) => x)) <= LINE * 1.5 + 0.01, `${apart} ms apart: a line and a half behind`);
    assert.ok(Math.max(...under.map(({ v }) => v)) < -0.01, `${apart} ms apart: it never stands still`);
    assert.ok(
      under.every(({ atOnce }) => atOnce < 0.01),
      `${apart} ms apart: no part of a line lands at once`
    );
  }
});

test('more than it may lag behind is taken at once, either way', () => {
  for (const way of [1, -1]) {
    const glide = { x: 0, v: 0 };
    moveGlide(glide, way * 400);
    assert.equal(glide.x, way * 60);
    for (let at = 0; at < 80; at += 1) {
      easeGlide(glide, 1000 / 60);
      assert.ok(way * glide.x >= 0, 'it does not pass its place');
    }
    assert.equal(glide.x, 0);
  }
});
