import assert from 'node:assert/strict';
import test from 'node:test';
import { hostsWorkingLine, paceWords } from './working-line.ts';

const words = (text) => ({ text });

/** Says each of `told` (`[at, words]`) in turn, waking as asked, and gives what stood from when to when. */
function said(told, until) {
  const pace = { shown: undefined, since: 0, silentSince: 0 };
  const shown = [];
  let next = 0;
  let current = null;
  for (let now = told[0][0]; now <= until; ) {
    while (next < told.length && told[next][0] <= now) {
      current = told[next][1];
      next += 1;
    }
    const wait = paceWords(pace, current, now);
    const text = pace.shown?.text ?? null;
    if (shown.length === 0 || shown.at(-1)[1] !== text) shown.push([now, text]);
    const wake = wait > 0 ? now + wait : Number.POSITIVE_INFINITY;
    now = Math.min(wake, told[next]?.[0] ?? Number.POSITIVE_INFINITY);
  }
  return shown;
}

test('the line changes its words at most about once a second, and skips what was gone by then', () => {
  assert.deepEqual(
    said(
      [
        [0, words('Reading A')],
        [200, words('Reading B')],
        [500, words('Reading C')],
        [1_400, words('Thinking it over')],
      ],
      5_000
    ),
    [
      [0, 'Reading A'],
      [1_000, 'Reading C'],
      [2_000, 'Thinking it over'],
    ]
  );
});

test('words told no more stand a second before the line says that the model thinks', () => {
  assert.deepEqual(
    said(
      [
        [0, words('Reading A')],
        [3_000, null],
        [3_400, words('Reading B')],
        [6_000, null],
      ],
      9_000
    ),
    [
      [0, 'Reading A'],
      [3_400, 'Reading B'],
      [7_000, null],
    ]
  );
});

test('a text that begins takes the words away at once', () => {
  const writing = { text: 'Writing', unseen: true };
  assert.deepEqual(
    said(
      [
        [0, words('Reading A')],
        [100, writing],
        [900, null],
      ],
      5_000
    ),
    [
      [0, 'Reading A'],
      [100, 'Writing'],
      [1_900, null],
    ]
  );
});

test('the line stands in the header of a group that stands folded over it, and under any other', () => {
  const call = (name, extra = {}) => ({ id: name, kind: 'tool', name, args: {}, ...extra });
  const group = (...items) => ({ _tag: 'ToolActivity', key: 'g', turnKey: 't', items });
  assert.equal(hostsWorkingLine(group(call('read')), 'collapsed'), true);
  assert.equal(hostsWorkingLine(group(), 'collapsed'), true, 'thoughts alone');
  assert.equal(hostsWorkingLine(group(call('shell')), 'collapsed'), true);
  assert.equal(hostsWorkingLine(group(call('ask_user')), 'collapsed'), false, 'a question stands under its round');
  assert.equal(hostsWorkingLine(group(call('read')), 'commands'), true);
  assert.equal(hostsWorkingLine(group(call('read'), call('shell')), 'commands'), false, 'a command stands open');
  assert.equal(hostsWorkingLine(group(), 'all'), false, 'thoughts stand open');
});
