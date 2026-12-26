import assert from 'node:assert/strict';
import test from 'node:test';
import { thoughtParts, thoughtReader, thoughtTitle } from './thought-text.ts';

test('a heading starts a part of a thought, and paragraphs without one go on with the part before', () => {
  const text =
    '**Reading the store**\n\nThe rows come\nin two lists.\n\nOne is live.\n\n## Next step ##\nI open the file.';
  assert.deepEqual(thoughtParts(text), [
    { title: 'Reading the store', paragraphs: ['The rows come\nin two lists.', 'One is live.'] },
    { title: 'Next step', paragraphs: ['I open the file.'] },
  ]);
  assert.deepEqual(thoughtParts('No heading here.'), [{ title: '', paragraphs: ['No heading here.'] }]);
  assert.deepEqual(thoughtParts('  \n '), []);
});

test('a comment in fenced code is no heading of a thought', () => {
  const text = 'I run:\n\n```sh\n# build\n\nmake\n```';
  assert.deepEqual(thoughtParts(text), [{ title: '', paragraphs: ['I run:', '```sh\n# build\n\nmake\n```'] }]);
});

test('a heading still being written is shown neither as a paragraph nor as the title', () => {
  const text = '**Reading the store**\n\nThe rows come.\n\n**Check';
  assert.deepEqual(thoughtParts(text, true), [{ title: 'Reading the store', paragraphs: ['The rows come.'] }]);
  assert.equal(thoughtTitle(text, true), 'Reading the store');
  assert.equal(thoughtTitle(`${text}ing the order**`, true), 'Checking the order');
});

test('a thought without headings is named by the first sentence of its newest paragraph that has a whole one', () => {
  assert.equal(thoughtTitle('The user wants v1.2.', true), '', 'the number may go on');
  assert.equal(thoughtTitle('The user wants v1.2. So', true), 'The user wants v1.2');
  assert.equal(thoughtTitle('First I read it. Then more.\n\nNow the second', true), 'First I read it');
  assert.equal(thoughtTitle('First I read it.\n\n- `list` comes next! And on.', true), 'list comes next!');
  assert.equal(thoughtTitle('먼저 파일을 읽는다。다음은 표다。', true), '먼저 파일을 읽는다');
  assert.equal(thoughtTitle('one line with no stop'), 'one line with no stop', 'a thought that has ended is whole');
  const long = thoughtTitle('word '.repeat(200));
  assert.ok(long.length <= 161 && long.endsWith('…'), long);
});

test('a thought read as it comes gives at every step what it gives read whole, and keeps the parts already whole', () => {
  const text =
    'First words.\r\n\r\n**Reading the store**\n\nThe rows come  \nin two lists.\n\n```sh\n# build\n\nmake\n```\n## Next step ##\nI open the file.\n\n**Done';
  const read = thoughtReader();
  let before = [];
  for (let end = 0; end <= text.length; end += 1) {
    const parts = read(text.slice(0, end), true);
    assert.deepEqual(parts, thoughtParts(text.slice(0, end), true), `at ${end}`);
    for (const [at, part] of before.slice(0, -1).entries()) assert.equal(parts[at], part, `part ${at} at ${end}`);
    before = parts;
  }
  assert.deepEqual(read(text), thoughtParts(text), 'and once it is over');
  assert.deepEqual(read('Another.'), thoughtParts('Another.'), 'a text that does not go on is read anew');
});
