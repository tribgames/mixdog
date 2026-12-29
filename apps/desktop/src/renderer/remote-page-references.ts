import { resolvePageReference } from './page-fetch-bridge';
import { moduleSpecifiers, RELATIVE_SPECIFIER } from './remote-page-module-specifiers';

// CSS as its parser reads it, as far as files are named: a comment, a string and a whole `url()` with its body (parentheses
// in an unquoted one paired) are one piece each, so what stands inside one, like the `url(#id)` of a data: SVG, is no
// reference. A piece that names nothing matches with its address groups empty.
const COMMENT = String.raw`/\*[\s\S]*?(?:\*/|$)`;
const string = (group: '(' | '(?:'): string =>
  String.raw`"${group}[^"\\\n]*(?:\\[\s\S][^"\\\n]*)*)"|'${group}[^'\\\n]*(?:\\[\s\S][^'\\\n]*)*)'`;
const paired = (inside: string): string => String.raw`[^()\\]*(?:(?:\\[\s\S]|\(${inside}\))[^()\\]*)*`;
const url = (group: '(' | '(?:'): string =>
  String.raw`url\((?:\s*(?:${string(group)})\s*|${group}${paired(paired('[^()]*'))}))\)`;
// An escaped quote opens no string.
const pieces = (named: string): RegExp =>
  new RegExp(String.raw`${COMMENT}|${named}|${url('(?:')}|${string('(?:')}|\\["']`, 'gi');

const ESCAPE = String.raw`\\(?:[0-9a-f]{6}\s?|[0-9a-f]{1,5}(?![0-9a-f])\s?|[^0-9a-f])`;
/** An unquoted body a browser reads: only escaped quotes, parentheses and spaces. */
const BARE = new RegExp(String.raw`^\s*([^\\\s"'()]*(?:${ESCAPE}[^\\\s"'()]*)*)\s*$`, 'i');

const unescaped = (text: string): string =>
  text.replace(/\\(?:([0-9a-f]{1,6})\s?|\r?\n|([\s\S]))/gi, (_, hex?: string, char = '') => {
    if (hex === undefined) return char;
    const code = Number.parseInt(hex, 16);
    return code > 0 && code <= 0x10ffff ? String.fromCodePoint(code) : '\ufffd';
  });

/** The address in the three groups of a `url()` from `at` on, or else in the two of a string from `string` on, its escapes
 *  read; null for another piece, or for a body no browser reads. */
export function cssAddress(groups: ArrayLike<string | undefined>, at: number, string?: number): string | null {
  const bare = groups[at + 2];
  const address =
    groups[at] ??
    groups[at + 1] ??
    (bare === undefined ? undefined : BARE.exec(bare)?.[1]) ??
    (string === undefined ? undefined : (groups[string] ?? groups[string + 1]));
  return address === undefined ? null : unescaped(address);
}

/** An `@import`: its address as a `url()` in $1-$3 or a string in $4-$5, its conditions in $6. */
export const CSS_IMPORT = pieces(String.raw`@import\s*(?:${url('(')}|${string('(')})\s*([^;]*);`);
/** A `url()`: its address in $1-$3. */
export const CSS_URL = pieces(url('('));
/** A `url()`, its address in $1-$3, or the string ($5-$6) of an `@import` ($4). */
export const CSS_ADDRESS = pieces(String.raw`${url('(')}|(@import\s*)(?:${string('(')})`);

const FORMAT = String.raw`(?:\s*format\([^)]*\))?`;
/** Several sources, one after the other, in $1; and one of them, its address in $1-$3. */
const SOURCES = pieces(String.raw`(${url('(?:')}${FORMAT}(?:\s*,\s*${url('(?:')}${FORMAT})+)`);
const SOURCE = new RegExp(`${url('(')}${FORMAT}`, 'gi');

/** A part of a text. */
export type TextRange = { from: number; to: number };

/** The older formats that follow a font's WOFF2 source (at `address`), which every browser with this app reads instead. */
export function olderFontSources(css: string): (TextRange & { address: string })[] {
  const older: (TextRange & { address: string })[] = [];
  for (const list of css.matchAll(SOURCES)) {
    if (!list[1]) continue;
    for (const source of list[1].matchAll(SOURCE)) {
      const address = cssAddress(source, 1);
      if (!address || !/\.woff2/i.test(address)) continue;
      const from = list.index + source.index + source[0].length;
      const to = list.index + list[0].length;
      if (from < to) older.push({ address, from, to });
      break;
    }
  }
  return older;
}

export function withoutRanges(text: string, ranges: readonly TextRange[]): string {
  let out = '';
  let at = 0;
  for (const { from, to } of ranges) {
    out += text.slice(at, from);
    at = to;
  }
  return out + text.slice(at);
}

/** The media elements whose `src` the page builder fills in. */
export const MEDIA_SOURCES = 'img[src], source[src], audio[src], video[src], track[src], input[type="image"][src]';

/** The URL and descriptor of each `srcset` candidate (HTML's parsing rules:
 *  a URL runs to whitespace; a trailing comma ends the candidate). */
export function parseSrcset(value: string): { url: string; descriptor: string }[] {
  const out: { url: string; descriptor: string }[] = [];
  let at = 0;
  while (at < value.length) {
    while (at < value.length && /[\s,]/.test(value[at])) at += 1;
    if (at >= value.length) break;
    const gap = /\s|$/g;
    gap.lastIndex = at;
    const end = gap.exec(value)?.index ?? value.length;
    let url = value.slice(at, end);
    at = end;
    let descriptor = '';
    if (url.endsWith(',')) {
      url = url.replace(/,+$/, '');
    } else {
      const comma = value.indexOf(',', at);
      descriptor = value.slice(at, comma < 0 ? value.length : comma).trim();
      at = comma < 0 ? value.length : comma + 1;
    }
    out.push({ url, descriptor });
  }
  return out;
}

/** Whether `element` of the shown page itself may load after the page is shown: a picture drawn from its `src` alone, a
 *  sound or a video. */
export function loadsLate(element: Element): boolean {
  const picture = element.closest('picture');
  if (element.localName === 'img') return !element.hasAttribute('srcset') && !picture?.querySelector('source');
  return element.localName === 'audio' || element.localName === 'video' || (element.localName === 'source' && !picture);
}

/** `late`: a picture or sound that is only described before the page is shown. */
export type PageReference = { path: string; late: boolean };

/** Pictures by name alone: what a stylesheet or a poster names that may load after the page is shown. */
const PICTURE_FILE = /\.(?:png|jpe?g|webp|gif|avif|bmp|svg)(?:[?#]|$)/i;

const cssReferences = (text: string): string[] =>
  [...text.matchAll(CSS_IMPORT), ...withoutRanges(text, olderFontSources(text)).matchAll(CSS_URL)].map(
    (match) => cssAddress(match, 1, 4) ?? ''
  );

const scriptReferences = (text: string): string[] =>
  /\b(?:import|export)\b/.test(text)
    ? moduleSpecifiers(text)
        .map((match) => match[3])
        .filter((specifier) => RELATIVE_SPECIFIER.test(specifier))
    : [];

const named = (from: string, references: string[], late: boolean | 'pictures' = false): PageReference[] =>
  references
    .map((reference) => ({
      path: resolvePageReference(from, reference),
      late: late === 'pictures' ? PICTURE_FILE.test(reference) : late,
    }))
    .filter((reference) => reference.path);

/** The project files `doc`, the page at `page` or a frame in it, names, in the order the page builder asks for them.
 *  `lateMedia`: its pictures and sounds load after it is shown. */
export function documentReferences(doc: Document, page: string, lateMedia: boolean): PageReference[] {
  const values = (selector: string, name: string): string[] =>
    Array.from(doc.querySelectorAll(selector), (element) => element.getAttribute(name) || '');
  const texts = (selector: string): string[] =>
    Array.from(doc.querySelectorAll(selector), (el) => el.textContent || '');
  const media = Array.from(doc.querySelectorAll(MEDIA_SOURCES));
  const late = lateMedia ? media.filter(loadsLate) : [];
  const sources = (elements: Element[]): string[] => elements.map((element) => element.getAttribute('src') || '');
  const latePictures = lateMedia && 'pictures';
  return [
    ...named(page, values('link[rel~="stylesheet" i][href]', 'href')),
    ...named(page, texts('style').flatMap(cssReferences), latePictures),
    ...named(page, values('script[src]', 'src')),
    ...named(page, texts('script[type="module" i]:not([src])').flatMap(scriptReferences)),
    ...named(
      page,
      values('iframe[src]', 'src').filter((src) => /\.html?(?:[?#]|$)/i.test(src))
    ),
    ...named(page, values('[style]', 'style').flatMap(cssReferences), latePictures),
    ...named(page, sources(media.filter((element) => !late.includes(element)))),
    ...named(
      page,
      [...values('svg image[href]', 'href'), ...values('svg image:not([href])', 'xlink:href')],
      latePictures
    ),
    ...named(page, values('video[poster]', 'poster'), latePictures),
    ...named(
      page,
      values('img[srcset], source[srcset]', 'srcset').flatMap((srcset) => parseSrcset(srcset).map(({ url }) => url))
    ),
    ...named(page, sources(late), true),
  ];
}

/** The project files the text of `path`, a file of the page of type `mime`, names. `lateMedia` as of `documentReferences`. */
export function fileReferences(text: string, path: string, mime: string, lateMedia: boolean): PageReference[] {
  if (/css/i.test(mime)) return named(path, cssReferences(text), lateMedia && 'pictures');
  if (/javascript/i.test(mime)) return named(path, scriptReferences(text));
  if (/html/i.test(mime))
    return documentReferences(new DOMParser().parseFromString(text, 'text/html'), path, lateMedia);
  return [];
}
