// What cmd.exe printed through a real Windows pseudoconsole (build 26300) while it was resized, played into xterm resized at the same
// places: nothing the shell printed is lost or stands twice, and what is typed stands behind the prompt.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

const { window } = installTestDom(null, { html: '<!doctype html><html><body></body></html>', expose: ['HTMLElement'] });
window.matchMedia = () => ({ matches: false, addListener() {}, removeListener() {} });
window.HTMLCanvasElement.prototype.getContext = () => null;

const { Terminal } = await import('@xterm/xterm');
const { followConptyResize } = await import('./terminal-conpty-resize.ts');

const BUILD = 26300;
const PROMPT = 'C:\\work\\a-project-folder\\with-a-name-that-wraps-in-a-narrow-panel>';
const printed = Array.from(
  { length: 24 },
  (_, index) => `line ${index + 1} of what the program printed, long enough to wrap once .${index + 1}.`
);
const recording = JSON.parse(
  readFileSync(new URL('./test-support/terminal-conpty-recording.json', import.meta.url), 'utf8')
);

const write = (term, data) => new Promise((resolve) => term.write(data, resolve));
const squeeze = (text) => text.replace(/\s/g, '');

function open(cols, rows, build) {
  const term = new Terminal({ cols, rows, scrollback: 1000, allowProposedApi: true });
  followConptyResize(term, build);
  return term;
}

/** All of the normal screen and its scrollback, without the blanks: where a line wraps is another matter. */
function textOf(term) {
  const { normal } = term.buffer;
  let text = '';
  for (let y = 0; y < normal.length; y += 1) text += normal.getLine(y).translateToString(true);
  return squeeze(text);
}

function beforeCursor(term) {
  const { active } = term.buffer;
  let y = active.baseY + active.cursorY;
  let text = active.getLine(y).translateToString(false, 0, active.cursorX);
  while (active.getLine(y).isWrapped) {
    y -= 1;
    text = active.getLine(y).translateToString(false) + text;
  }
  return text;
}

test('a terminal on a pseudoconsole keeps every line once through narrower, wider, lower and higher screens', async () => {
  const [[, cols, rows], ...events] = recording;
  const term = open(cols, rows, BUILD);
  let grid = `${cols}x${rows}`;
  let program = false;
  for (const [kind, ...value] of events) {
    if (kind === 'size') {
      term.resize(...value);
      grid = value.join('x');
      continue;
    }
    await write(term, value[0]);
    if (value[0].includes('\x1b[?1049h')) program = true;
    if (value[0].includes('\x1b[?1049l')) program = false;
    if (program) {
      assert.equal(term.buffer.active.type, 'alternate');
      const { active } = term.buffer;
      assert.match(
        active.getLine(0).translateToString(true),
        new RegExp(`^row1 of ${grid} `),
        `${grid}: the first row`
      );
      assert.match(active.getLine(term.rows - 1).translateToString(true), new RegExp(`^row${term.rows} of ${grid} `));
      continue;
    }
    if (!textOf(term).includes('line24of')) continue;
    assert.ok(textOf(term).includes(squeeze(printed.join(''))), `${grid}: every line once, in order`);
    assert.equal(textOf(term).split(squeeze(printed[0])).length, 2, `${grid}: the first line stands once`);
    assert.equal(textOf(term).split('.24.').length, 2, `${grid}: the last line stands once`);
    if (!textOf(term).includes('%ALT%'))
      assert.equal(beforeCursor(term), PROMPT, `${grid}: the cursor stands behind the prompt`);
  }
  assert.equal(beforeCursor(term), `${PROMPT}typed`);
  term.dispose();
});

test('blank rows a cleared line was wrapped over take their place on the narrower screen', async () => {
  const term = open(50, 12, BUILD);
  await write(term, `${Array.from({ length: 8 }, (_, index) => `line ${index + 1}`).join('\r\n')}\r\nPS>`);
  // Two rows wrapped on, a third one filled and left by a new line: 100 columns, three rows of 40.
  await write(term, `${' '.repeat(147)}\r\n\x1b[22X\x1b[9;5H`);
  term.resize(40, 10);

  const { active } = term.buffer;
  assert.equal(active.getLine(active.baseY).translateToString(true), 'line 2');
  assert.equal(active.cursorY, 7);
  term.dispose();
});

test('rows PSReadLine filled with spaces below the line take the rows the pseudoconsole gives them', async () => {
  // What PowerShell 7 and the pseudoconsole printed: a list of predictions shown under the line has just been taken away.
  const line = `${PROMPT} \x1b[93mecho \x1b[37mq`;
  const lines = Array.from({ length: 25 }, (_, index) => `L${index + 1}-line`);
  const cleared = '\r\n\x1b[K'.repeat(3);
  for (const steps of [
    [
      { cols: 83, rows: 20, first: 14, spaces: 249, cursor: '13;74' },
      { cols: 60, rows: 20, first: 16, spaces: 240, cursor: '12;14' },
      { cols: 90, rows: 20, first: 16, spaces: 180, cursor: '11;74' },
    ],
    [
      { cols: 83, rows: 15, first: 18, spaces: 166, cursor: '9;74' },
      { cols: 50, rows: 10, first: 24, spaces: 100, cursor: '4;24' },
      { cols: 100, rows: 24, first: 24, spaces: 0, cursor: '3;74' },
    ],
  ]) {
    const term = open(90, 20, BUILD);
    await write(term, `${lines.join('\r\n')}\r\n${line}\x1b[m${'\r\n'.repeat(6)}\x1b[14;74H`);
    await write(term, `${cleared}\r\n${' '.repeat(270)}\x1b[14;74H`);
    for (const { cols, rows, first, spaces, cursor } of steps) {
      term.resize(cols, rows);
      const { active } = term.buffer;
      assert.equal(
        active.getLine(active.baseY).translateToString(true),
        lines[first - 1],
        `${cols}x${rows}: the first row`
      );
      const below = '\r\n\x1b[K'.repeat(rows - Number.parseInt(cursor, 10) - 3 - Math.ceil(spaces / cols));
      const shown = lines.slice(first - 1).join('\x1b[K\r\n');
      await write(
        term,
        `\x1b[H${shown}\x1b[K\r\n${line}\x1b[K\x1b[m${cleared}${spaces ? '\r\n' : ''}${' '.repeat(spaces)}${below}\x1b[${cursor}H`
      );
      assert.equal(textOf(term), squeeze(`${lines.join('')}${PROMPT}echo q`), `${cols}x${rows}: every line once`);
      assert.equal(beforeCursor(term), `${PROMPT} echo q`, `${cols}x${rows}: the cursor stands behind the line`);
    }
    term.dispose();
  }
});
test('a terminal without a pseudoconsole is resized by xterm alone', async () => {
  const plain = new Terminal({ cols: 100, rows: 12, scrollback: 1000, allowProposedApi: true });
  const followed = open(100, 12, undefined);
  for (const term of [plain, followed]) {
    await write(term, printed.join('\r\n') + PROMPT);
    for (const [cols, rows] of [
      [39, 12],
      [100, 30],
      [60, 8],
    ])
      term.resize(cols, rows);
  }
  const state = ({ buffer: { active } }) => [
    active.baseY,
    active.cursorX,
    active.cursorY,
    ...Array.from({ length: active.length }, (_, y) => active.getLine(y).translateToString()),
  ];
  assert.deepEqual(state(followed), state(plain));
  plain.dispose();
  followed.dispose();
});
