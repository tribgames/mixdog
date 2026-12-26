import assert from 'node:assert/strict';
import test from 'node:test';
import { runningCallWords } from './transcript-tool-core.ts';
import { hostsWorkingLine, paceFoldedWords, paceWords } from './working-line.ts';

const words = (text) => ({ text });

/** Says each of `told` (`[at, words]`) in turn, waking as asked, and gives what stood from when to when. */
function said(told, until, say = paceWords) {
  const pace = { shown: undefined, since: 0, silentSince: 0 };
  const shown = [];
  let next = 0;
  let current = null;
  for (let now = told[0][0]; now <= until; ) {
    while (next < told.length && told[next][0] <= now) {
      current = told[next][1];
      next += 1;
    }
    const wait = say(pace, current, now);
    const text = pace.shown === undefined ? 'the mark' : (pace.shown?.text ?? null);
    if (shown.length === 0 || shown.at(-1)[1] !== text) shown.push([now, text]);
    const wake = wait > 0 ? now + wait : Number.POSITIVE_INFINITY;
    now = Math.min(wake, told[next]?.[0] ?? Number.POSITIVE_INFINITY);
  }
  return shown;
}

test('words stand at least 650 ms on the line, and what was gone by then is skipped', () => {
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
      [650, 'Reading C'],
      [1_400, 'Thinking it over'],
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

/** The same over folded work: each told is what runs (`words`), what the stretch used (`rest`), or since when a thought goes on. */
const saidFolded = (told, until) =>
  said(told, until, (pace, now, at) =>
    paceFoldedWords(
      pace,
      { told: now?.words ?? null, rest: now?.rest, writing: now?.writing === true, thoughtAt: now?.thoughtAt ?? 0 },
      at
    )
  );

test('over folded work only the mark stands until something is told, and a thought is named once it has lasted 5 s', () => {
  assert.deepEqual(
    saidFolded(
      [
        [0, null],
        [1_000, { thoughtAt: 1_000 }],
        [7_000, { words: words('Reading A') }],
        [8_000, { thoughtAt: 8_000 }],
        [11_000, { rest: words('Read 1 file'), writing: true }],
      ],
      20_000
    ),
    [
      [0, 'the mark'],
      [6_000, null],
      [7_000, 'Reading A'],
      [11_000, 'Read 1 file'],
    ],
    'the words before stand through a thought shorter than that'
  );
});

test('a number changes in place at once, and other words wait their turn', () => {
  const many = (count) => ({ words: { text: `Reading ${count} files`, kind: 'many read' } });
  assert.deepEqual(
    saidFolded(
      [
        [0, many(2)],
        [100, many(3)],
        [200, many(4)],
        [300, { words: words('Reading A') }],
      ],
      3_000
    ),
    [
      [0, 'Reading 2 files'],
      [100, 'Reading 3 files'],
      [200, 'Reading 4 files'],
      [650, 'Reading A'],
    ]
  );
});

test('calls side by side are told by their number: one by its name, several of a kind by it, several kinds as tools', () => {
  const call = (name, args = {}) => ({ id: name, kind: 'tool', name, args });
  const present = ({ name }) => ({ verb: 'Working on', headerSubject: name === 'agent' ? '' : 'settings.tsx' });
  assert.deepEqual(runningCallWords([call('read', { file_path: 'settings.tsx' })], present), {
    text: 'Reading',
    detail: 'settings.tsx',
    after: '',
  });
  assert.equal(runningCallWords([call('read'), call('read'), call('read')], present).text, 'Reading 3 files');
  assert.equal(runningCallWords([call('shell'), call('shell')], present).text, 'Running 2 commands');
  assert.equal(runningCallWords([call('read'), call('shell')], present).text, 'Running 2 tools');
  assert.equal(runningCallWords([call('agent')], present).text, 'Working on', 'any other by the words it has');
});
