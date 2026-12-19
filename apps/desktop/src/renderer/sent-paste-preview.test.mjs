import assert from 'node:assert/strict';
import test from 'node:test';
import { SENT_PASTE_PREVIEW_LINES, sentPastePreview } from './transcript-row';

// A sent paste folds past its first lines: the preview cuts it where splitting it into lines would.
function bySplit(text) {
  const lines = text.split('\n');
  return {
    head: lines.slice(0, SENT_PASTE_PREVIEW_LINES).join('\n'),
    rest: lines.length > SENT_PASTE_PREVIEW_LINES ? lines.slice(SENT_PASTE_PREVIEW_LINES).join('\n') : null,
  };
}

const lines = (count, end = '\n') => Array.from({ length: count }, (_, index) => `line ${index}`).join(end);

test('a paste is cut where splitting it into lines cuts it', () => {
  const cases = {
    empty: '',
    'no line break': 'one line',
    'one under the limit': lines(SENT_PASTE_PREVIEW_LINES - 1),
    'exactly the limit': lines(SENT_PASTE_PREVIEW_LINES),
    'the limit and a trailing line break': `${lines(SENT_PASTE_PREVIEW_LINES)}\n`,
    'one over the limit': lines(SENT_PASTE_PREVIEW_LINES + 1),
    'over the limit with a trailing line break': `${lines(SENT_PASTE_PREVIEW_LINES + 5)}\n`,
    'CRLF line breaks': lines(SENT_PASTE_PREVIEW_LINES + 3, '\r\n'),
    'CRLF at the limit': `${lines(SENT_PASTE_PREVIEW_LINES, '\r\n')}\r\n`,
    'only line breaks': '\n'.repeat(SENT_PASTE_PREVIEW_LINES + 2),
  };
  for (const [name, text] of Object.entries(cases)) assert.deepEqual(sentPastePreview(text), bySplit(text), name);
});

test('exactly the limit is not folded; one trailing line break more is', () => {
  assert.equal(sentPastePreview(lines(SENT_PASTE_PREVIEW_LINES)).rest, null);
  assert.equal(sentPastePreview(`${lines(SENT_PASTE_PREVIEW_LINES)}\n`).rest, '');
});
