import assert from 'node:assert/strict';
import test, { beforeEach } from 'node:test';
import {
  addReplyQuote,
  consumeReplyQuotes,
  draftWithReplyQuotes,
  MAX_REPLY_QUOTES,
  removeReplyQuote,
  replyQuotesFor,
  resetReplyQuotes,
  selectionMenuPosition,
  splitLeadingQuotes,
} from './reply-quotes.ts';

beforeEach(resetReplyQuotes);

test('a quoted passage leads the sent draft, every line of it marked', () => {
  assert.equal(draftWithReplyQuotes(['one\ntwo'], ' why? '), '> one\n> two\n\nwhy?');
  assert.equal(draftWithReplyQuotes(['one', 'two'], ''), '> one\n\n> two');
  assert.equal(draftWithReplyQuotes([], ' typed '), ' typed ');
});

test('a sent message gives back the passages it quoted and the text after them', () => {
  const sent = draftWithReplyQuotes(['one\ntwo', 'three'], 'why?\n> not a quote');
  assert.deepEqual(splitLeadingQuotes(sent), { quotes: ['one\ntwo', 'three'], rest: 'why?\n> not a quote' });
  assert.deepEqual(splitLeadingQuotes('plain\n> later'), { quotes: [], rest: 'plain\n> later' });
});

test('a passage with blank lines stays one quote', () => {
  addReplyQuote('s1', 'first\n\n  second  \n');
  assert.deepEqual(replyQuotesFor('s1'), ['first\nsecond']);
  assert.deepEqual(splitLeadingQuotes(draftWithReplyQuotes(replyQuotesFor('s1'), 'q')).quotes, ['first\nsecond']);
});

test('quotes are kept per session, once each, up to the limit', () => {
  assert.equal(addReplyQuote('s1', 'a'), true);
  assert.equal(addReplyQuote('s1', 'a'), true);
  assert.equal(addReplyQuote('s1', '   '), false);
  assert.deepEqual(replyQuotesFor('s1'), ['a']);
  assert.deepEqual(replyQuotesFor('s2'), []);
  for (let index = 1; index < MAX_REPLY_QUOTES; index += 1) addReplyQuote('s1', `q${index}`);
  assert.equal(addReplyQuote('s1', 'one too many'), false);
  assert.equal(replyQuotesFor('s1').length, MAX_REPLY_QUOTES);
});

test('sending drops the quotes it carried and keeps one added meanwhile', () => {
  addReplyQuote('s1', 'a');
  addReplyQuote('s1', 'b');
  const sent = replyQuotesFor('s1');
  addReplyQuote('s1', 'late');
  consumeReplyQuotes('s1', sent);
  assert.deepEqual(replyQuotesFor('s1'), ['late']);
  removeReplyQuote('s1', 0);
  assert.deepEqual(replyQuotesFor('s1'), []);
});

test('the selection menu sits over the first line, inside the viewport', () => {
  const menu = { width: 200, height: 40 };
  const view = { width: 400, height: 800 };
  const line = (left, right, top) => ({ left, right, top, bottom: top + 20 });
  assert.deepEqual(selectionMenuPosition([line(100, 300, 300), line(20, 80, 320)], menu, view, false), {
    left: 100,
    top: 252,
  });
  // A selection at the right edge keeps the menu on screen; one at the top puts it underneath.
  assert.deepEqual(selectionMenuPosition([line(360, 400, 10)], menu, view, false), { left: 192, top: 38 });
});

test('on a phone the menu sits under the last line, clear of the system copy menu', () => {
  const menu = { width: 200, height: 40 };
  const view = { width: 400, height: 800 };
  const line = (left, right, top) => ({ left, right, top, bottom: top + 20 });
  assert.deepEqual(selectionMenuPosition([line(100, 300, 300), line(20, 80, 320)], menu, view, true), {
    left: 8,
    top: 348,
  });
  // No room underneath: it goes above the last line instead of off screen.
  assert.equal(selectionMenuPosition([line(100, 300, 770)], menu, view, true).top, 722);
});
