// A terminal drawn again from its snapshot, with the rest of its output after it, is the terminal that got all of the output:
// checked with xterm itself, cut at every place of what a program prints.
import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

const { window } = installTestDom(null, { html: '<!doctype html><html><body></body></html>', expose: ['HTMLElement'] });
window.matchMedia = () => ({ matches: false, addListener() {}, removeListener() {} });
window.HTMLCanvasElement.prototype.getContext = () => null;

const { Terminal } = await import('@xterm/xterm');
const { trackTerminalScreen } = await import('./terminal-snapshot.ts');

const ESC = '\x1b';
const GRID = { cols: 20, rows: 6 };

function open(grid = GRID) {
  const term = new Terminal({ ...grid, scrollback: 50, allowProposedApi: true });
  const screen = trackTerminalScreen(term);
  return {
    term,
    screen,
    write(data) {
      screen.wrote(data);
      return new Promise((resolve) => term.write(data, resolve));
    },
  };
}

function bufferOf(buffer) {
  const lines = [];
  for (let y = 0; y < buffer.length; y += 1) {
    const line = buffer.getLine(y);
    const cells = [];
    for (let x = 0; x < line.length; x += 1) {
      const cell = line.getCell(x);
      const style = [
        cell.isBold(),
        cell.isDim(),
        cell.isItalic(),
        cell.isUnderline(),
        cell.isInverse(),
        cell.isStrikethrough(),
      ].map((on) => (on ? 1 : 0));
      const colors = [cell.getFgColorMode(), cell.getFgColor(), cell.getBgColorMode(), cell.getBgColor()];
      cells.push(`${cell.getChars() || ' '}|${cell.getWidth()}|${style.join('')}|${colors}`);
    }
    lines.push(`${line.isWrapped ? '~' : ''}${cells.join(' ')}`);
  }
  return { lines, cursor: [buffer.cursorX, buffer.cursorY], baseY: buffer.baseY };
}

const stateOf = ({ term }) => ({
  type: term.buffer.active.type,
  normal: bufferOf(term.buffer.normal),
  active: bufferOf(term.buffer.active),
  modes: { ...term.modes },
});

async function sameAtEveryCut(output) {
  const whole = open();
  await whole.write(output);
  const expected = stateOf(whole);
  // Every write is queued at once: xterm parses them in turn, and each callback runs right after its own.
  const source = open();
  const snapshots = [source.screen.read()];
  for (const unit of output.split('')) {
    source.term.write(unit, () => {
      source.screen.wrote(unit);
      snapshots.push(source.screen.read());
    });
  }
  await source.write('');
  assert.equal(snapshots.length, output.length + 1);
  const moved = open();
  const states = [];
  snapshots.forEach((snapshot, at) => {
    moved.term.write(snapshot);
    moved.term.write(output.slice(at), () => {
      states.push(stateOf(moved));
      moved.term.reset();
    });
  });
  await moved.write('');
  states.forEach((state, at) => {
    assert.deepEqual(state, expected, `cut at ${at}: ${JSON.stringify(output.slice(Math.max(0, at - 12), at))}`);
  });
  assert.equal(states.length, snapshots.length);
}

test('a shell session with colours, wrapped and wide text and scrollback goes on from any place', async () => {
  await sameAtEveryCut(
    [
      `${ESC}[?2004h${ESC}[32mPS C:\\>${ESC}[0m dir\r\n`,
      `${ESC}[1;38;5;208morange and long enough to wrap over the line${ESC}[22m still\r\n`,
      `${ESC}[48;2;10;20;30mfill${ESC}[K${ESC}[0m\r\n`,
      `한글 단어가 줄 끝에서 넘어갑니다 😀 끝\r\n`,
      `${ESC}]0;window title\x07a\tb\r\n${ESC}[4:3munder${ESC}[4:0m plain\r\n`,
      `12345678901234567890next\r\nx${ESC}[5Cgap\r\n\r\nlast ${ESC}[7mline`,
    ].join('')
  );
});

test('a full-screen program with a scroll region is drawn as it is, and leaves the shell behind it as it was', async () => {
  const program = [
    `$ one\r\n$ two\r\n$ vim\r\n${ESC}[?1049h${ESC}[?1h${ESC}=${ESC}[?25l${ESC}[?1002h${ESC}[?1006h`,
    `${ESC}[2J${ESC}[2;5r${ESC}[1;1H${ESC}[44;97m top bar            ${ESC}[0m`,
    `${ESC}[2;1Hrow a\r\nrow b\r\nrow c\r\nrow d\r\nrow e scrolls`,
    `${ESC}[6;1H${ESC}(0lqqk${ESC}(B ok${ESC}[3;4H${ESC}[4hin${ESC}[4l`,
  ].join('');
  await sameAtEveryCut(program);
  await sameAtEveryCut(`${program}${ESC}[r${ESC}[?1006l${ESC}[?1002l${ESC}[?25h${ESC}>${ESC}[?1l${ESC}[?1049l$ back`);
});

test('the cursor and mouse reports a program chose are chosen again', async () => {
  const source = open();
  await source.write(`${ESC}[?1000h${ESC}[?1006h${ESC}[?25l${ESC}[5 q`);
  const drawn = source.screen.read();
  assert.ok(drawn.includes(`${ESC}[?1000h${ESC}[?1006h${ESC}[?25l`));
  assert.ok(drawn.endsWith(`${ESC}[5 q`));
  source.term.reset();
  assert.equal(source.screen.read(), open().screen.read());
});

test('a long scrollback comes along whole, also at the limit of what xterm keeps', async () => {
  const source = open();
  await source.write(Array.from({ length: 200 }, (_, line) => `${ESC}[3${line % 8}mline ${line}`).join('\r\n'));
  const moved = open();
  await moved.write(source.screen.read());
  assert.deepEqual(stateOf(moved), stateOf(source));
});
