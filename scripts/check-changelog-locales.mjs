// node scripts/check-changelog-locales.mjs [--unreleased]
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

import { parseEncodedImageDimensions } from '../apps/desktop/src/main/capture-image-worker.ts';
import {
  DRAWN_PICTURES,
  drawnName,
  postSlug,
  RELEASE_PLACES,
  readBanner,
  SITE_PAGES,
} from '../apps/desktop/src/renderer/settings/changelog.ts';
import { settingsCategoriesForSurface } from '../apps/desktop/src/renderer/settings/settings-items.ts';

/** Non-English UI languages (the keys of CATALOGS in the desktop i18n.ts). */
export const LOCALES = ['de', 'es', 'fr', 'it', 'ja', 'ko', 'pt-BR', 'ru', 'vi', 'zh-CN', 'zh-TW'];

const RELEASE_HEADING = /^v\d\S*(?:\s+-\s+\S+)?$/;

export function splitChangelog(text) {
  const [intro, ...parts] = text.replace(/\r\n/g, '\n').split(/^## /m);
  const sections = parts.map((part) => {
    const newline = part.indexOf('\n');
    const heading = (newline === -1 ? part : part.slice(0, newline)).trim();
    return { heading, body: newline === -1 ? '' : part.slice(newline + 1) };
  });
  return { intro, sections };
}

const isUnreleased = (heading) => /^Unreleased\b/.test(heading);
const keyOf = (heading) => (isUnreleased(heading) ? 'Unreleased' : heading);

function selectSections(sections, includeUnreleased) {
  return sections
    .filter(({ heading }) => RELEASE_HEADING.test(heading) || (includeUnreleased && isUnreleased(heading)))
    .map((section) => ({ ...section, key: keyOf(section.heading) }));
}

function analyze(body) {
  const fences = [];
  const prose = [];
  const skeleton = [];
  const items = [];
  let fence = null;
  let current = null;
  for (const line of body.split('\n')) {
    if (/^\s*(```|~~~)/.test(line)) {
      current = null;
      if (fence) {
        fence.push(line);
        fences.push(fence.join('\n'));
        fence = null;
      } else {
        fence = [line];
        skeleton.push('F');
      }
      continue;
    }
    if (fence) {
      fence.push(line);
      continue;
    }
    prose.push(line);
    const heading = /^(#{1,6})\s/.exec(line);
    const item = /^(\s*)(?:[-*+]|\d+[.)])\s+(.*)$/.exec(line);
    if (heading) {
      skeleton.push(`H${heading[1].length}`);
      current = null;
    } else if (item) {
      skeleton.push(`L${item[1].length}`);
      current = { top: item[1].length === 0, lines: [item[2].trim()] };
      items.push(current);
    } else if (!line.trim()) {
      current = null;
    } else if (current) {
      current.lines.push(line.trim());
    }
  }
  if (fence) fences.push(fence.join('\n'));
  return {
    fences,
    skeleton,
    items: items.map((item) => ({ top: item.top, text: item.lines.join(' ') })),
    prose: prose.join('\n'),
  };
}

const CODE_SPAN = /(`+)([^`]|[^`][\s\S]*?[^`])\1(?!`)/g;
const URL = /https?:\/\/[A-Za-z0-9\-._~:/?#@!$&'*+,;=%]+/g;
const LINK_TARGET = /\]\(\s*<?([^)\s>]+)/g;
const ISSUE_REF = /(?<![\w&/])#\d+\b/g;
const VERSION = /(?<![\w.])v?\d+\.\d+\.\d+(?:-[\w.]+)?(?!\w)/g;

function tokens(prose) {
  const code = [...prose.matchAll(CODE_SPAN)].map((match) => match[2].replace(/\s+/g, ' ').trim());
  const bare = prose.replace(CODE_SPAN, ' ');
  const urls = [...bare.matchAll(URL)].map((match) => match[0].replace(/[.,;:!?']+$/, ''));
  const targets = [...bare.matchAll(LINK_TARGET)].map((match) => match[1]);
  const rest = bare.replace(URL, ' ');
  return {
    'inline code': code,
    'link targets': [...urls, ...targets],
    'issue references': rest.match(ISSUE_REF) ?? [],
    'version strings': rest.match(VERSION) ?? [],
  };
}

function multisetDiff(expected, actual) {
  const counts = new Map();
  for (const value of expected) counts.set(value, (counts.get(value) ?? 0) + 1);
  const extra = [];
  for (const value of actual) {
    const left = counts.get(value) ?? 0;
    if (left > 0) counts.set(value, left - 1);
    else extra.push(value);
  }
  const missing = [...counts].flatMap(([value, left]) => Array(left).fill(value));
  return { missing, extra };
}

function compareMultiset(label, expected, actual, problems) {
  const { missing, extra } = multisetDiff(expected, actual);
  if (!missing.length && !extra.length) return;
  problems.push(`${label}: differs (missing: ${JSON.stringify(missing)}; unexpected: ${JSON.stringify(extra)})`);
}

const codeOnly = (text) => !/\p{L}/u.test(text.replace(CODE_SPAN, ' '));

function checkSection(label, englishBody, localeBody, problems) {
  const english = analyze(englishBody);
  const locale = analyze(localeBody);
  const topCount = (analysis) => analysis.items.filter((item) => item.top).length;
  if (topCount(english) !== topCount(locale)) {
    problems.push(`${label}: ${topCount(locale)} top-level list items, English has ${topCount(english)}`);
  }
  const structureMatches = english.skeleton.join(' ') === locale.skeleton.join(' ');
  if (!structureMatches) {
    problems.push(
      `${label}: structure differs (headings/lists/code blocks): expected [${english.skeleton.join(' ')}], got [${locale.skeleton.join(' ')}]`
    );
  }
  compareMultiset(`${label}: fenced code blocks`, english.fences, locale.fences, problems);
  const englishTokens = tokens(english.prose);
  const localeTokens = tokens(locale.prose);
  for (const kind of Object.keys(englishTokens)) {
    compareMultiset(`${label}: ${kind}`, englishTokens[kind], localeTokens[kind], problems);
  }
  if (structureMatches) {
    english.items.forEach((item, index) => {
      if (item.text === locale.items[index].text && !codeOnly(item.text)) {
        problems.push(`${label}: list item ${index + 1} is not translated: ${JSON.stringify(item.text.slice(0, 80))}`);
      }
    });
  }
}

export const PICTURES_DIR = 'changelog/pictures';
const PICTURE_SIZE = '1024 x 768';
const PICTURE_NAME = /^[a-z0-9][a-z0-9.-]*\.(?:png|jpg|webp)$/;
const BANNER_ITEMS_MAX = 4;
/** Widths in the banner's narrow panel: a Hangul, Han or kana character takes two. */
const BANNER_WIDTHS = { title: 40, text: 119 };
const WIDE = /[\p{Script=Hangul}\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}]/gu;
const widthOf = (text) => [...text].length + (text.match(WIDE)?.length ?? 0);
/** What an item's `open` can name besides a post: the pages Settings lists on the PC, a panel, a window, a page of the website. */
const PLACES = [
  ...settingsCategoriesForSurface(false).map(({ value }) => `settings:${value}`),
  ...RELEASE_PLACES,
  ...SITE_PAGES.map((page) => `site:${page}`),
];

/** The banner's own rules, alike in every language. */
function checkBannerWords(label, { notes, items, unread }, problems) {
  for (const { item, line } of unread) {
    const empty = item && /^(picture|alt|open):$/.exec(line)?.[1];
    if (empty) problems.push(`${label}: banner item ${item}: ${empty} is empty`);
    // An empty sentence is named below, with a missing one.
    else if (!item || line !== 'text:') {
      problems.push(`${label}: banner line not understood: ${JSON.stringify(line)}`);
    }
  }
  if (/^<!--/m.test(notes)) {
    problems.push(`${label}: a comment the app does not read; a version has one block "<!-- release banner" ... "-->"`);
  }
  items.forEach((item, index) => {
    const at = `${label}: banner item ${index + 1}`;
    for (const [field, most] of Object.entries(BANNER_WIDTHS)) {
      const width = widthOf(item[field]);
      if (!width) problems.push(`${at}: no ${field}`);
      if (width > most) problems.push(`${at}: ${field} is ${width} wide, at most ${most}`);
    }
    for (const [field, value] of Object.entries(item)) {
      const end = /--!?>/.exec(value)?.[0];
      if (end) problems.push(`${at}: ${field} has "${end}", which ends the comment there on GitHub`);
    }
    if (item.picture && !item.alt) problems.push(`${at}: the picture has no alt text`);
    if (item.alt && !item.picture) problems.push(`${at}: alt text without a picture`);
  });
}

/** The size a .webp names in its first chunk, which is one of three kinds. */
function webpSize(bytes) {
  if (bytes.length < 30 || bytes.toString('latin1', 8, 12) !== 'WEBP') return null;
  const kind = bytes.toString('latin1', 12, 16);
  if (kind === 'VP8X') return { width: bytes.readUIntLE(24, 3) + 1, height: bytes.readUIntLE(27, 3) + 1 };
  if (kind === 'VP8L') {
    const bits = bytes.readUInt32LE(21);
    return { width: (bits & 0x3fff) + 1, height: ((bits >> 14) & 0x3fff) + 1 };
  }
  return { width: bytes.readUInt16LE(26) & 0x3fff, height: bytes.readUInt16LE(28) & 0x3fff };
}

function sizeOf(bytes) {
  const size = parseEncodedImageDimensions(bytes) ?? webpSize(bytes);
  return size ? `${size.width} x ${size.height}` : 'unknown';
}

/** Problems of the banners in CHANGELOG.md; `readPicture` gives the bytes of a file of changelog/pictures/, if it is there. */
export function checkBanners(englishText, { includeUnreleased = false, readPicture }) {
  const problems = [];
  for (const { key, body } of selectSections(splitChangelog(englishText).sections, includeUnreleased)) {
    const banner = readBanner(body);
    checkBannerWords(key, banner, problems);
    const { items, notes } = banner;
    if (notes !== body && !items.length) problems.push(`${key}: a banner without an item`);
    if (notes !== body && !notes.trim()) problems.push(`${key}: a banner but no notes`);
    if (items.length > BANNER_ITEMS_MAX) {
      problems.push(`${key}: ${items.length} banner items, at most ${BANNER_ITEMS_MAX}`);
    }
    items.forEach(({ picture, open }, index) => {
      const at = `${key}: banner item ${index + 1}`;
      const drawn = drawnName(picture);
      if (drawn !== null) {
        if (!DRAWN_PICTURES.includes(drawn)) {
          const known = DRAWN_PICTURES.map((name) => `drawn:${name}`).join(', ');
          problems.push(`${at}: the app draws no picture ${JSON.stringify(picture)}, expected one of ${known}`);
        }
      } else if (picture && !PICTURE_NAME.test(picture)) {
        problems.push(`${at}: picture ${JSON.stringify(picture)} is not a file name (lower case, .png, .jpg or .webp)`);
      } else if (picture) {
        const bytes = readPicture(picture);
        const size = bytes && sizeOf(bytes);
        if (!bytes) problems.push(`${at}: ${PICTURES_DIR}/${picture} does not exist`);
        else if (size !== PICTURE_SIZE) {
          problems.push(`${at}: ${PICTURES_DIR}/${picture} must be ${PICTURE_SIZE}, its size is ${size}`);
        }
      }
      if (open && !PLACES.includes(open) && !postSlug(open)) {
        problems.push(
          `${at}: unknown shortcut ${JSON.stringify(open)}, expected blog:<slug> (a-z, 0-9 and single hyphens) or one of ${PLACES.join(', ')}`
        );
      }
    });
  }
  return problems;
}

function checkBannerTranslation(label, english, locale, problems) {
  checkBannerWords(label, locale, problems);
  if (english.items.length !== locale.items.length) {
    problems.push(`${label}: ${locale.items.length} banner items, English has ${english.items.length}`);
    return;
  }
  english.items.forEach((item, index) => {
    const at = `${label}: banner item ${index + 1}`;
    const words = locale.items[index];
    for (const field of ['picture', 'open']) {
      if (words[field] !== item[field])
        problems.push(`${at}: ${field} differs from English (${item[field] ?? 'none'})`);
    }
    // A title may be a name that stays as it is.
    for (const field of ['text', 'alt']) {
      if (item[field] && words[field] === item[field]) problems.push(`${at}: ${field} is not translated`);
    }
  });
}

/** Problems found in one locale file's text against the English changelog text. */
export function checkLocaleText(englishText, localeText, { includeUnreleased = false } = {}) {
  const problems = [];
  const english = splitChangelog(englishText);
  const locale = splitChangelog(localeText);
  if (english.intro.trim() === locale.intro.trim()) problems.push('intro: not translated (identical to English)');
  const englishSections = selectSections(english.sections, includeUnreleased);
  const localeSections = selectSections(locale.sections, includeUnreleased);
  const englishKeys = englishSections.map((section) => section.key);
  const localeKeys = localeSections.map((section) => section.key);
  const missing = englishKeys.filter((key) => !localeKeys.includes(key));
  const extra = localeKeys.filter((key) => !englishKeys.includes(key));
  for (const key of missing) problems.push(`${key}: section missing`);
  for (const key of extra) problems.push(`${key}: section not in CHANGELOG.md`);
  if (!missing.length && !extra.length && englishKeys.join('\n') !== localeKeys.join('\n')) {
    problems.push(`section order differs: expected [${englishKeys.join(', ')}], got [${localeKeys.join(', ')}]`);
  }
  for (const section of englishSections) {
    const match = localeSections.find((candidate) => candidate.key === section.key);
    if (!match) continue;
    const banners = [section, match].map(({ body }) => readBanner(body));
    checkSection(section.key, banners[0].notes, banners[1].notes, problems);
    checkBannerTranslation(section.key, ...banners, problems);
  }
  return problems;
}

/** Problems of CHANGELOG.md's banners and of every locale file under `<root>/changelog/`, prefixed with the file. */
export function checkChangelogLocales({
  root = join(dirname(fileURLToPath(import.meta.url)), '..'),
  includeUnreleased = false,
  locales = LOCALES,
} = {}) {
  const englishText = readFileSync(join(root, 'CHANGELOG.md'), 'utf8');
  const readPicture = (file) => {
    try {
      return readFileSync(join(root, PICTURES_DIR, file));
    } catch {
      return undefined;
    }
  };
  const banners = checkBanners(englishText, { includeUnreleased, readPicture });
  const translations = locales.flatMap((language) => {
    const file = `changelog/${language}.md`;
    let text;
    try {
      text = readFileSync(join(root, file), 'utf8');
    } catch {
      return [`${file}: file is missing`];
    }
    return checkLocaleText(englishText, text, { includeUnreleased }).map((problem) => `${file}: ${problem}`);
  });
  return [...banners.map((problem) => `CHANGELOG.md: ${problem}`), ...translations];
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const problems = checkChangelogLocales({ includeUnreleased: process.argv.includes('--unreleased') });
  if (problems.length) {
    console.error(problems.join('\n'));
    process.exit(1);
  }
  console.log(`check-changelog-locales: OK (${LOCALES.length} locales)`);
}
