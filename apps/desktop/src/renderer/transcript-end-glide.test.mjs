import assert from 'node:assert/strict';
import test from 'node:test';
import { easeGlide, glideFrames, moveGlide, reaches } from './transcript-list-end-glide.ts';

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

/** What the browser draws of `frames` at `at` ms: straight from one to the next. */
function drawnAt({ ms, frames }, at) {
  const next = frames.findIndex(({ offset }) => offset * ms >= at);
  const [a, b] = [frames[Math.max(0, next - 1)], frames[next]];
  const [from, to] = [a, b].map(({ transform }) => Number.parseFloat(/\((.*)px/.exec(transform)[1]));
  const share = a === b ? 0 : (at / ms - a.offset) / (b.offset - a.offset);
  return from + (to - from) * share;
}

test('what the browser is told of a glide goes as the glide does, from any place at any speed', () => {
  for (const start of [
    { x: 26, v: 0 },
    { x: 60, v: -1 },
    { x: 39, v: -0.2 },
    { x: -40, v: 0.1 },
    { x: 12, v: 0.3 },
  ]) {
    const told = glideFrames(start);
    const last = told.frames.at(-2).offset * told.ms;
    for (let at = 0; at < last; at += 1) {
      const glide = { ...start };
      easeGlide(glide, at);
      const off = Math.abs(drawnAt(told, at) - glide.x);
      assert.ok(off < 0.05, `${JSON.stringify(start)} after ${at} ms: ${off}px off`);
    }
    assert.equal(drawnAt(told, told.ms), 0, 'it ends at its place');
  }
});

test('a row is cut when it reaches over another at any time of its way, and not when it only comes near', () => {
  assert.equal(reaches({ over: 0, glide: { x: 26, v: 0 } }), true);
  assert.equal(reaches({ over: -30, glide: { x: 26, v: 0 } }), false);
  assert.equal(reaches({ over: 0, glide: { x: 0, v: 0 } }), false);
  assert.equal(reaches({ over: 4, glide: { x: -26, v: 0 } }), true, 'once it has come up');
  assert.equal(reaches({ over: -5, glide: { x: 0, v: 0.3 } }), true, 'on its way');
  assert.equal(reaches({ over: -9, glide: { x: 0, v: 0.3 } }), false);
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
