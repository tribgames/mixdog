import assert from 'node:assert/strict';
import test from 'node:test';

import { checkBanners, checkLocaleText } from '../../../../../scripts/check-changelog-locales.mjs';

const ENGLISH = [
  '# Changelog',
  '',
  'All notable changes.',
  '',
  '## Unreleased',
  '',
  '- Pending `thing`.',
  '',
  '## v1.0.1 - 2026-10-08',
  '',
  '### Fixed',
  '',
  '- Fixed `foo --bar` crash, see #8 and https://example.com/a (v1.0.0).',
  '- `only-code`',
  '',
  '```sh',
  'npm test',
  '```',
  '',
  '## v1.0.0 - 2026-10-01',
  '',
  '- First release.',
  '',
].join('\n');

const GOOD = [
  '# Änderungen',
  '',
  'Alle wichtigen Änderungen.',
  '',
  '## Unreleased',
  '',
  '- Ausstehend `thing`.',
  '',
  '## v1.0.1 - 2026-10-08',
  '',
  '### Fixed',
  '',
  '- Absturz bei `foo --bar` behoben, siehe #8 und https://example.com/a (v1.0.0).',
  '- `only-code`',
  '',
  '```sh',
  'npm test',
  '```',
  '',
  '## v1.0.0 - 2026-10-01',
  '',
  '- Erste Version.',
  '',
].join('\n');

const check = (locale, options) => checkLocaleText(ENGLISH, locale, options);
const edit = (from, to) => {
  assert.ok(GOOD.includes(from), from);
  return GOOD.replace(from, to);
};

test('a faithful translation passes, with and without Unreleased', () => {
  assert.deepEqual(check(GOOD), []);
  assert.deepEqual(check(GOOD, { includeUnreleased: true }), []);
});

test('CRLF line endings are tolerated', () => {
  assert.deepEqual(check(GOOD.replace(/\n/g, '\r\n')), []);
});

test('missing, extra, reordered and re-dated versions fail', () => {
  assert.match(check(GOOD.replace(/## v1\.0\.0[\s\S]*/, '')).join('\n'), /v1\.0\.0 - 2026-10-01: section missing/);
  assert.match(check(`${GOOD}\n## v0.9.0 - 2026-09-01\n\n- Alt.\n`).join('\n'), /v0\.9\.0.*not in CHANGELOG/);
  assert.match(check(edit('2026-10-08', '2026-10-09')).join('\n'), /section missing/);
  const swapped = [
    GOOD.slice(0, GOOD.indexOf('## v1.0.1')),
    GOOD.slice(GOOD.indexOf('## v1.0.0')),
    GOOD.slice(GOOD.indexOf('## v1.0.1'), GOOD.indexOf('## v1.0.0')),
  ].join('');
  assert.match(check(swapped).join('\n'), /section order differs/);
});

test('list item count and heading skeleton must match', () => {
  assert.match(check(edit('- Erste Version.', '- Erste Version.\n- Zweite.')).join('\n'), /top-level list items/);
  assert.match(check(edit('### Fixed', '#### Fixed')).join('\n'), /structure differs/);
});

test('inline code, code blocks, links, issue refs and versions must be preserved', () => {
  assert.match(check(edit('`foo --bar`', '`foo --baz`')).join('\n'), /inline code: differs/);
  assert.match(check(edit('npm test', 'npm tests')).join('\n'), /fenced code blocks: differs/);
  assert.match(check(edit('https://example.com/a', 'https://example.com/b')).join('\n'), /link targets: differs/);
  assert.match(check(edit('#8', '#9')).join('\n'), /issue references: differs/);
  assert.match(check(edit('(v1.0.0)', '(v1.0.2)')).join('\n'), /version strings: differs/);
});

test('an inline code span wrapped at a different place still matches', () => {
  const english = [
    '# Changelog',
    '',
    'Intro.',
    '',
    '## v1.0.0 - 2026-10-01',
    '',
    '- Run `npm run build --workspace desktop` now.',
    '',
  ].join('\n');
  const wrapped = [
    '# Änderungen',
    '',
    'Einleitung.',
    '',
    '## v1.0.0 - 2026-10-01',
    '',
    '- Jetzt `npm run',
    '  build   --workspace desktop` ausführen.',
    '',
  ].join('\n');
  assert.deepEqual(checkLocaleText(english, wrapped), []);
  const changed = wrapped.replace('--workspace', '--workspaces');
  assert.match(checkLocaleText(english, changed).join('\n'), /inline code: differs/);
});

test('untranslated list items and intros fail, code-only items pass', () => {
  const english = 'Fixed `foo --bar` crash, see #8 and https://example.com/a (v1.0.0).';
  assert.match(
    check(edit('Absturz bei `foo --bar` behoben, siehe #8 und https://example.com/a (v1.0.0).', english)).join('\n'),
    /list item 1 is not translated/
  );
  assert.match(
    check(edit('Alle wichtigen Änderungen.', 'All notable changes.').replace('# Änderungen', '# Changelog')).join('\n'),
    /intro: not translated/
  );
  assert.doesNotMatch(check(GOOD).join('\n'), /only-code/);
});

test('Unreleased is checked only when requested', () => {
  const broken = edit('- Ausstehend `thing`.', '- Ausstehend `other`.');
  assert.deepEqual(check(broken), []);
  assert.match(check(broken, { includeUnreleased: true }).join('\n'), /Unreleased: inline code: differs/);
  const noUnreleased = GOOD.replace(/## Unreleased\n\n- Ausstehend `thing`\.\n\n/, '');
  assert.deepEqual(check(noUnreleased), []);
  assert.match(check(noUnreleased, { includeUnreleased: true }).join('\n'), /Unreleased: section missing/);
});

const ITEM = [
  'title: Your own composer',
  'text: Drag buttons where you want them.',
  'picture: composer.png',
  'alt: A button being dragged',
  'open: settings:composer',
];
const GERMAN_ITEM = [
  'title: Ihr Eingabefeld',
  'text: Ziehen Sie Knöpfe an die gewünschte Stelle.',
  'picture: composer.png',
  'alt: Ein Knopf wird gezogen',
  'open: settings:composer',
];
const block = (...items) =>
  ['<!-- release banner', items.map((item) => item.join('\n')).join('\n\n'), '-->'].join('\n');
/** As much of a .png as tells its size. */
const png = (width, height) => {
  const bytes = Buffer.from('89504e470d0a1a0a0000000d494844520000000000000000', 'hex');
  bytes.writeUInt32BE(width, 16);
  bytes.writeUInt32BE(height, 20);
  return bytes;
};
const PICTURES = { 'composer.png': png(1024, 768) };
/** `text` with `banner` at the top of the section under `heading`. */
const withBanner = (text, banner, heading = '## v1.0.1 - 2026-10-08') =>
  text.replace(`${heading}\n`, () => `${heading}\n\n${banner}\n`);
const bannerProblems = (banner, options) =>
  checkBanners(withBanner(ENGLISH, banner), { readPicture: (file) => PICTURES[file], ...options }).join('\n');
const without = (item, field) => item.filter((line) => !line.startsWith(`${field}:`));
const replaced = (item, field, value) =>
  item.map((line) => (line.startsWith(`${field}:`) ? `${field}: ${value}` : line));

test('a banner whose items are complete passes, in English and translated', () => {
  assert.equal(bannerProblems(block(ITEM)), '');
  assert.equal(bannerProblems(block(...Array(4).fill(ITEM))), '');
  assert.equal(
    bannerProblems(block(['title: Panels', 'text: Drag panels too.'])),
    '',
    'picture and shortcut are optional'
  );
  assert.deepEqual(checkLocaleText(withBanner(ENGLISH, block(ITEM)), withBanner(GOOD, block(GERMAN_ITEM))), []);
});

test('a missing picture, alt text or sentence, an unknown shortcut, a fifth item and too long a text are named', () => {
  const says = (banner, pattern) => assert.match(bannerProblems(banner), pattern);
  says(
    block(replaced(ITEM, 'picture', 'gone.png')),
    /v1\.0\.1 .*banner item 1: changelog\/pictures\/gone\.png does not exist/
  );
  says(
    block(replaced(ITEM, 'picture', '../Composer.PNG')),
    /banner item 1: picture "\.\.\/Composer\.PNG" is not a file name/
  );
  says(block(without(ITEM, 'alt')), /banner item 1: the picture has no alt text/);
  says(block(without(ITEM, 'picture')), /banner item 1: alt text without a picture/);
  says(block(ITEM, without(ITEM, 'text')), /banner item 2: no text/);
  says(
    block(replaced(ITEM, 'open', 'settings:nowhere')),
    /banner item 1: unknown shortcut "settings:nowhere".*settings:composer/
  );
  says(block(...Array(5).fill(ITEM)), /5 banner items, at most 4/);
  says(block(replaced(ITEM, 'title', 'a'.repeat(41))), /banner item 1: title is 41 wide, at most 40/);
  says(block(replaced(ITEM, 'text', '가'.repeat(51))), /banner item 1: text is 102 wide, at most 100/);
});

test('a picture the app draws needs no file, and an item can lead to a panel or a window', () => {
  const drawn = (name) => replaced(ITEM, 'picture', `drawn:${name}`);
  const items = [drawn('composer'), replaced(drawn('panels'), 'open', 'panel:files')];
  assert.equal(bannerProblems(block(...items, replaced(drawn('windows'), 'open', 'window:conversation'))), '');
  assert.match(
    bannerProblems(block(drawn('nothing'))),
    /item 1: the app draws no picture "drawn:nothing".*drawn:composer/
  );
  assert.match(bannerProblems(block(without(drawn('panels'), 'alt'))), /banner item 1: the picture has no alt text/);
});

test('a picture that is not 4:3 in 1024 x 768 is named with its size, whatever its format', () => {
  const webp = (kind, ...fields) => {
    const bytes = Buffer.alloc(30);
    bytes.write(`RIFF    WEBP${kind}`, 'latin1');
    for (const [method, value, at, length] of fields) bytes[method](value, at, length);
    return bytes;
  };
  // The three ways a .webp says 1024 x 768.
  const right = {
    'lossy.webp': webp('VP8 ', ['writeUInt16LE', 1024, 26], ['writeUInt16LE', 768, 28]),
    'lossless.webp': webp('VP8L', ['writeUInt32LE', 1023 | (767 << 14), 21]),
    'extended.webp': webp('VP8X', ['writeUIntLE', 1023, 24, 3], ['writeUIntLE', 767, 27, 3]),
  };
  const wrong = { 'wide.png': [png(1024, 576), '1024 x 576'], 'text.png': [Buffer.from('not a picture'), 'unknown'] };
  const problems = (picture, bytes) =>
    bannerProblems(block(replaced(ITEM, 'picture', picture)), { readPicture: () => bytes });
  for (const [file, bytes] of Object.entries(right)) assert.equal(problems(file, bytes), '', file);
  for (const [file, [bytes, size]] of Object.entries(wrong)) {
    const told = `banner item 1: changelog/pictures/${file} must be 1024 x 768, its size is ${size}`;
    assert.ok(problems(file, bytes).endsWith(told), problems(file, bytes));
  }
});

test('a field left empty is refused by its name', () => {
  assert.match(bannerProblems(block(ITEM, replaced(ITEM, 'title', ''))), /banner item 2: no title/);
  assert.match(bannerProblems(block(ITEM, replaced(ITEM, 'text', ''))), /banner item 2: no text/);
  for (const field of ['picture', 'alt', 'open']) {
    assert.match(
      bannerProblems(block(ITEM, replaced(ITEM, field, ''))),
      new RegExp(`banner item 2: ${field} is empty`)
    );
    assert.match(
      checkLocaleText(
        withBanner(ENGLISH, block(ITEM)),
        withBanner(GOOD, block(replaced(GERMAN_ITEM, field, '  ')))
      ).join('\n'),
      new RegExp(`banner item 1: ${field} is empty`)
    );
  }
});

test('what would end the comment before its last line is refused in every field and language', () => {
  for (const end of ['-->', '--!>']) {
    for (const field of ['title', 'text', 'alt']) {
      const says = new RegExp(`banner item 1: ${field} has "${end}", which ends the comment there on GitHub`);
      assert.match(bannerProblems(block(replaced(ITEM, field, `A ${end} B`))), says);
      const german = withBanner(GOOD, block(replaced(GERMAN_ITEM, field, `Ein ${end} Zeichen`)));
      assert.match(checkLocaleText(withBanner(ENGLISH, block(ITEM)), german).join('\n'), says);
    }
  }
  assert.equal(bannerProblems(block(replaced(ITEM, 'text', 'Drag A -> B -- and back.'))), '');
});

test('a banner the app could not read is named', () => {
  assert.match(bannerProblems(block()), /banner without an item/);
  assert.match(bannerProblems(block([...ITEM, 'link: x'])), /banner line not understood: "link: x"/);
  assert.match(bannerProblems(block(ITEM).replace('release banner', 'banner')), /comment the app does not read/);
  assert.match(bannerProblems(`${block(ITEM)}\n\n${block(ITEM)}`), /comment the app does not read/);
  const bannerOnly = `# Changelog\n\n## v1.0.0 - 2026-10-01\n\n${block(ITEM)}\n`;
  assert.match(checkBanners(bannerOnly, { readPicture: (file) => PICTURES[file] }).join('\n'), /banner but no notes/);
});

test('an Unreleased banner is checked only when requested', () => {
  const text = withBanner(ENGLISH, block(replaced(ITEM, 'picture', 'gone.png')), '## Unreleased');
  const readPicture = () => undefined;
  assert.deepEqual(checkBanners(text, { readPicture }), []);
  assert.match(checkBanners(text, { readPicture, includeUnreleased: true }).join('\n'), /^Unreleased: banner item 1/);
});

test('a translation without the banner, short of an item or left in English fails', () => {
  const english = withBanner(ENGLISH, block(ITEM, ITEM));
  const problems = (...items) =>
    checkLocaleText(english, items.length ? withBanner(GOOD, block(...items)) : GOOD).join('\n');
  assert.equal(problems(GERMAN_ITEM, GERMAN_ITEM), '');
  assert.match(problems(), /v1\.0\.1 .*0 banner items, English has 2/);
  assert.match(problems(GERMAN_ITEM), /1 banner items, English has 2/);
  assert.match(
    problems(GERMAN_ITEM, replaced(GERMAN_ITEM, 'text', ITEM[1].slice(6))),
    /banner item 2: text is not translated/
  );
  assert.match(
    problems(GERMAN_ITEM, replaced(GERMAN_ITEM, 'alt', ITEM[3].slice(5))),
    /banner item 2: alt is not translated/
  );
  assert.match(problems(GERMAN_ITEM, without(GERMAN_ITEM, 'alt')), /banner item 2: the picture has no alt text/);
  assert.match(
    problems(GERMAN_ITEM, replaced(GERMAN_ITEM, 'open', 'settings:theme')),
    /banner item 2: open differs from English/
  );
  assert.match(
    problems(GERMAN_ITEM, replaced(GERMAN_ITEM, 'text', 'ä'.repeat(101))),
    /banner item 2: text is 101 wide/
  );
});
