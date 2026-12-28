import { decodeString } from 'micromark-util-decode-string';
import { filePreviewTypeForPath } from '../shared/file-preview';
import { isOsDocumentExtension, parseLocalFileLocation } from '../shared/local-files';
import { sessionIdFromLink } from '../shared/session-link';
import { isLocalMarkdownLink, localMarkdownPath } from './markdown-url';
import { windowsPathLengthAt, windowsPathSpans } from './markdown-windows-path';

interface SourcePoint {
  line: number;
  column: number;
  offset: number;
}

interface HastLikeNode {
  type?: string;
  value?: unknown;
  tagName?: unknown;
  properties?: Record<string, unknown>;
  children?: HastLikeNode[];
  url?: unknown;
  position?: { start: { offset?: number }; end?: { offset?: number } };
}

/** The markdown a plugin runs on (the file the processor was run with). */
interface SourceFile {
  value?: unknown;
}

/** A character escape or reference where it starts (micromark's syntax). */
const ESCAPE_OR_REFERENCE = /\\[!-/:-@[-`{-~]|&(?:#(?:\d{1,7}|x[\da-f]{1,6})|[\da-z]{1,31});/iy;

/** Where each character of text `value`, parsed from `source` [start, end),
 *  sits in `source`. The source between characters holds what the parser
 *  dropped (container markers, indentation, the spaces trimmed at line ends,
 *  line ends a code span turned into spaces); outside code (`code` false) an
 *  escape or a reference decodes, and its characters sit where it starts,
 *  while a Windows path reads as written.
 *  null: `value` does not read off that source. */
export function sourceOffsets(
  source: string,
  start: number,
  end: number,
  value: string,
  code: boolean
): number[] | null {
  const offsets: number[] = [];
  if (end - start === value.length && source.startsWith(value, start)) {
    for (let index = 0; index < value.length; index += 1) offsets.push(start + index);
    return offsets;
  }
  let at = start;
  for (let index = 0; index < value.length; ) {
    let found = -1;
    let width = 1;
    let span = 1;
    for (; at < end && found === -1; at += found === -1 ? 1 : 0) {
      if (!code) {
        const path = source[at] === '\\' ? Math.min(windowsPathLengthAt(source, at), end - at) : 0;
        if (path > 0 && value.startsWith(source.slice(at, at + path), index)) {
          found = at;
          width = path;
          span = path;
          continue;
        }
        ESCAPE_OR_REFERENCE.lastIndex = at;
        const construct = ESCAPE_OR_REFERENCE.exec(source)?.[0];
        const decoded = construct === undefined ? '' : decodeString(construct);
        if (construct !== undefined && decoded !== construct && value.startsWith(decoded, index)) {
          found = at;
          width = decoded.length;
          span = construct.length;
          continue;
        }
      }
      const char = source[at];
      if (char === value[index] || (code && value[index] === ' ' && (char === '\n' || char === '\r'))) found = at;
    }
    if (found === -1) return null;
    for (let part = 0; part < width; part += 1) offsets.push(width === span ? found + part : found);
    index += width;
    at = found + span;
  }
  return offsets;
}

/** The place of an offset of `source`, for offsets that mostly grow. */
function pointReader(source: string): (offset: number) => SourcePoint {
  let line = 1;
  let lineStart = 0;
  let lineEnd = source.indexOf('\n');
  return (offset) => {
    if (offset < lineStart) {
      line = 1;
      lineStart = 0;
      lineEnd = source.indexOf('\n');
    }
    while (lineEnd !== -1 && lineEnd < offset) {
      line += 1;
      lineStart = lineEnd + 1;
      lineEnd = source.indexOf('\n', lineStart);
    }
    return { line, column: offset - lineStart + 1, offset };
  };
}

/** Text nodes holding [from, to) of text node `node`'s value, each placed at the
 *  source of those characters (`source`: the markdown parsed; without it, or
 *  for a node with no place, unplaced, as the node was). */
function textSlicer(node: HastLikeNode, source: string | undefined): (from: number, to: number) => HastLikeNode {
  const value = String(node.value ?? '');
  const start = node.position?.start.offset;
  const end = node.position?.end?.offset;
  const placed = source !== undefined && start !== undefined && end !== undefined;
  const offsets = placed ? sourceOffsets(source, start, end, value, false) : null;
  const pointAt = pointReader(source ?? '');
  return (from, to) => {
    const slice: HastLikeNode = { type: 'text', value: value.slice(from, to) };
    if (!offsets || end === undefined || from >= to) return slice;
    slice.position = { start: pointAt(offsets[from]), end: pointAt(to < value.length ? offsets[to] : end) };
    return slice;
  };
}

function textSlice(node: HastLikeNode, from: number, to: number, source: string | undefined): HastLikeNode {
  return textSlicer(node, source)(from, to);
}
function sourceOf(file: SourceFile | undefined): string | undefined {
  return typeof file?.value === 'string' ? file.value : undefined;
}

const adjacentStrongPunctuation =
  /(\*\*(?!\s)([^*\n]*?[^\s\p{L}\p{N}*])\*\*|__(?!\s)([^_\n]*?[^\s\p{L}\p{N}_])__)(?=[\p{L}\p{N}])/gu;

/** Whether an odd run of backslashes escapes the character at `index`. */
export function escapedAt(value: string, index: number): boolean {
  let slashes = 0;
  for (let cursor = index - 1; cursor >= 0 && value[cursor] === '\\'; cursor -= 1) {
    slashes += 1;
  }
  return slashes % 2 === 1;
}

// CommonMark does not close `**0.118%**이며` because punctuation immediately
// precedes the closing delimiter and a Korean suffix immediately follows it.
// Inline code or math can split that span across several text nodes. Match a
// projection with one backtick per such node, then wrap the original nodes: their
// content is never searched or re-parsed. Other node kinds form a boundary, so already
// parsed emphasis stays untouched. Both markdown pipelines share the result.
type ChildSpan = { child: HastLikeNode; start: number; end: number };

// The children projected onto one string (text verbatim, inline code or math as a
// backtick, anything else as a newline) with each child's span in it.
function projectChildren(
  children: HastLikeNode[],
  visit: (node: HastLikeNode) => void
): { projection: string; spans: ChildSpan[] } {
  let projection = '';
  const spans = children.map((child) => {
    visit(child);
    const start = projection.length;
    if (child.type === 'text' && typeof child.value === 'string') projection += child.value;
    else projection += child.type === 'inlineCode' || child.type === 'inlineMath' ? '`' : '\n';
    return { child, start, end: projection.length };
  });
  return { projection, spans };
}

// The children covering [start, end) of the projection, text nodes cut to
// the range (placed at their source) and other nodes kept whole.
function sliceSpans(spans: ChildSpan[], start: number, end: number, source: string | undefined): HastLikeNode[] {
  const result: HastLikeNode[] = [];
  for (const span of spans) {
    if (span.end <= start || span.start >= end) continue;
    if (span.child.type === 'text' && typeof span.child.value === 'string') {
      result.push(textSlice(span.child, Math.max(0, start - span.start), Math.min(end, span.end) - span.start, source));
    } else {
      result.push(span.child);
    }
  }
  return result;
}

export function repairAdjacentStrongPunctuation() {
  return (tree: HastLikeNode, file?: SourceFile) => {
    const source = sourceOf(file);
    const visit = (node: HastLikeNode) => {
      if (node.type === 'strong' || node.type === 'code' || node.type === 'inlineCode') return;
      const children = node.children;
      if (!children) return;
      const { projection, spans } = projectChildren(children, visit);
      const repaired: HastLikeNode[] = [];
      let cursor = 0;
      adjacentStrongPunctuation.lastIndex = 0;
      for (
        let match = adjacentStrongPunctuation.exec(projection);
        match;
        match = adjacentStrongPunctuation.exec(projection)
      ) {
        if (escapedAt(projection, match.index)) continue;
        const end = match.index + match[0].length;
        repaired.push(...sliceSpans(spans, cursor, match.index, source), {
          type: 'strong',
          children: sliceSpans(spans, match.index + 2, end - 2, source),
        });
        cursor = end;
      }
      if (cursor > 0) {
        repaired.push(...sliceSpans(spans, cursor, projection.length, source));
        node.children = repaired;
      }
    };
    visit(tree);
  };
}

// GFM extends a bare URL through every non-space character, so Korean prose
// glued to a link (`페이지(https://a.io/x/)와`) ended up inside the href and
// opened a 404. Cut a literal autolink at its first CJK character, then drop
// the trailing punctuation and unbalanced `)` that cut exposes, returning the
// remainder to prose. Only literal autolinks are cut: their label starts where
// the link starts, while `[..](..)` and `<..>` carry a delimiter first.
const CJK_CHARACTER =
  /[\p{Script=Hangul}\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\u3000-\u303f\uff00-\uffef]/u;
const TRAILING_URL_PUNCTUATION = /[?!.,:*_~]$/;

function autolinkCut(label: string): number {
  const found = label.search(CJK_CHARACTER);
  if (found <= 0) return -1;
  let end = found;
  for (;;) {
    const head = label.slice(0, end);
    if (TRAILING_URL_PUNCTUATION.test(head)) end -= 1;
    else if (head.endsWith(')') && head.split(')').length > head.split('(').length) end -= 1;
    else return end;
  }
}

/** The URL and sole text label of a literal autolink: the label is the URL's
 *  tail and starts where the link starts. Null for any other node. */
function literalAutolink(link: HastLikeNode): { url: string; label: HastLikeNode & { value: string } } | null {
  const url = link.url;
  const label = link.children?.[0];
  if (link.type !== 'link' || typeof url !== 'string' || link.children?.length !== 1) return null;
  if (label?.type !== 'text' || typeof label.value !== 'string' || !url.endsWith(label.value)) return null;
  const start = link.position?.start.offset;
  if (start === undefined || start !== label.position?.start.offset) return null;
  return { url, label: label as HastLikeNode & { value: string } };
}

export function trimAutolinkCjkSuffix() {
  return (tree: HastLikeNode, file?: SourceFile) => {
    const source = sourceOf(file);
    const visit = (node: HastLikeNode) => {
      const children = node.children;
      if (!children) return;
      const repaired: HastLikeNode[] = [];
      for (const child of children) {
        visit(child);
        repaired.push(child);
        const autolink = literalAutolink(child);
        if (!autolink) continue;
        const { url, label } = autolink;
        const end = autolinkCut(label.value);
        if (end <= 0) continue;
        const tail = textSlice(label, end, label.value.length, source);
        const head = textSlice(label, 0, end, source);
        child.url = url.slice(0, url.length - String(tail.value).length);
        label.value = String(head.value);
        label.position = head.position;
        delete child.position;
        repaired.push(tail);
      }
      node.children = repaired;
    };
    visit(tree);
  };
}

const HTML_COMMENT = /<!--[\s\S]*?-->/g;

export function stripHtmlComments() {
  return (tree: HastLikeNode) => {
    const visit = (node: HastLikeNode) => {
      const children = node.children;
      if (!children) return;
      const kept: HastLikeNode[] = [];
      for (const child of children) {
        if (child.type === 'html' && typeof child.value === 'string') {
          HTML_COMMENT.lastIndex = 0;
          const value = child.value.replace(HTML_COMMENT, '');
          if (!value.trim()) continue;
          kept.push({ ...child, value });
          continue;
        }
        visit(child);
        kept.push(child);
      }
      node.children = kept;
    };
    visit(tree);
  };
}

const HTML_LINE_BREAK = /^<br\s*\/?>$/i;

export function htmlLineBreaksToBreaks() {
  return (tree: HastLikeNode) => {
    const visit = (node: HastLikeNode) => {
      const children = node.children;
      if (!children) return;
      for (let index = 0; index < children.length; index += 1) {
        const child = children[index];
        if (child.type === 'html' && typeof child.value === 'string' && HTML_LINE_BREAK.test(child.value.trim())) {
          children[index] = { type: 'break' };
          continue;
        }
        visit(child);
      }
    };
    visit(tree);
  };
}

// A fenced block's line endings, normalized in this one place before highlighting (which may or may not run): a
// carriage return before a line break is no character of the code, as the live reader of a growing block reads it
// (markdown-document readOn); and mdast-util-to-hast ends every block with "\n".
export function trimTrailingCodeNewline() {
  return (tree: HastLikeNode) => {
    const visit = (node: HastLikeNode) => {
      for (const child of node.children ?? []) visit(child);
      if (node.type !== 'element' || node.tagName !== 'pre') return;
      const code = (node.children ?? []).find((child) => child.type === 'element' && child.tagName === 'code');
      const children = code?.children;
      if (!children) return;
      for (const child of children) {
        if (child.type === 'text' && typeof child.value === 'string') child.value = child.value.replace(/\r\n/g, '\n');
      }
      const last = children[children.length - 1];
      if (last?.type !== 'text' || typeof last.value !== 'string') return;
      last.value = last.value.replace(/\n$/, '');
      if (!last.value) children.pop();
    };
    visit(tree);
  };
}

export const PATH_LINK_CLASS = 'markdown-path-link';
/** Element standing in for a previewable local image (see markdown-local-image). */
export const LOCAL_IMAGE_TAG = 'mx-local-image';
const SEGMENT = '[\\p{L}\\p{N}_.@+-]+';
const PATH_PREFIX = '(?:\\.{1,2}[\\\\/]|\\\\{2}(?=[\\p{L}\\p{N}])|[\\\\/](?![\\\\/]))';
const DRIVE_PREFIX = '[A-Za-z]:[\\\\/]';
/** A drive path is unambiguous: its names hold what inline code allows them (codeMention), brackets in pairs. */
const DRIVE_SEGMENT = "(?:[\\p{L}\\p{N}_.@+~&'!-]|\\([^\\s()\\[\\]\\\\/]*\\)|\\[[^\\s()\\[\\]\\\\/]*\\])+";
const EXTENSION = '\\.[A-Za-z][A-Za-z0-9]{0,11}';
/** A folder of names like `segment` and its separator; a space in its name as markdown-windows-path reads one. */
function spacedFolder(segment: string): string {
  return `(?:${segment}[\\\\/]|${segment}(?<![_~.!']|${EXTENSION}) (?![_~])${segment}\\\\)`;
}
const DRIVE_FOLDER = spacedFolder(DRIVE_SEGMENT);
/** A share's names hold what inline code allows them, brackets in pairs. */
const SHARE_SEGMENT = `(?:[\\p{L}\\p{N}_.@+-]|\\([\\p{L}\\p{N}_.@+-]*\\))+`;
const SHARE_PREFIX = `\\\\{2}(?=[\\p{L}\\p{N}])${SEGMENT}\\\\`;
const SHARE_FOLDER = spacedFolder(SHARE_SEGMENT);
const LOCATION =
  '(?::(?<line>\\d+)(?::(?<column>\\d+))?(?:-\\d+)?' +
  '|#L(?<hashLine>\\d+)(?:C(?<hashColumn>\\d+))?(?:-L?\\d+(?:C\\d+)?)?)?';
// Prose: a file needs an extension plus a folder or a ./ ../ / X:\ prefix; a
// folder needs a trailing separator and must end the word, because "입력/출력"
// is a slash in running text, not a folder.
const PROSE_PATH = new RegExp(
  `(?<![\\p{L}\\p{N}_./\\\\:@-])(?:` +
    `(?<file>(?:${DRIVE_PREFIX}${DRIVE_FOLDER}*(?:${DRIVE_SEGMENT})?` +
    `|${SHARE_PREFIX}${SHARE_FOLDER}*(?:${SHARE_SEGMENT})?` +
    `|(?:${PATH_PREFIX}(?:${SEGMENT}[\\\\/])*|(?:${SEGMENT}[\\\\/])+)(?:${SEGMENT})?)${EXTENSION})` +
    `${LOCATION}(?![A-Za-z0-9_/\\\\])` +
    `|(?<folder>(?:${DRIVE_PREFIX}${DRIVE_FOLDER}+|${SHARE_PREFIX}${SHARE_FOLDER}+|${PATH_PREFIX}?(?:${SEGMENT}[\\\\/])+))` +
    `(?![\\p{L}\\p{N}_/\\\\]))`,
  'gu'
);
const CODE_LOCATION = new RegExp(`^(?<path>[\\s\\S]*?)${LOCATION}$`, 'u');
// Line references that trail a mention: `src/a.ts`:42, "(line 269, col 5)",
// "(269줄)", "269번 줄". A bare "12줄" is a line count, so the unparenthesised
// Korean form needs 번/번째.
const TRAILING_LOCATIONS = [
  /^:(?<line>\d+)(?::(?<column>\d+))?(?:-\d+)?(?![\p{L}\p{N}])/u,
  /^\s*\((?:line|ln|l)\.?\s*(?<line>\d+)(?:\s*[,:]\s*(?:col(?:umn)?\.?\s*)?(?<column>\d+))?\)/iu,
  /^\s*\(\s*(?<line>\d+)\s*(?:번째|번)?\s*(?:줄|행)\s*\)/u,
  /^\s+(?<line>\d+)\s*(?:번째|번)\s*(?:줄|행)(?![\p{L}\p{N}])/u,
];
// A bare name (no folder) is only a file when its extension or name says so;
// "node.js" in prose must not become a link, so bare names count inside
// inline code only.
const BARE_FILE_EXTENSIONS = new Set([
  'mjs',
  'cjs',
  'js',
  'jsx',
  'ts',
  'tsx',
  'mts',
  'cts',
  'py',
  'rs',
  'go',
  'java',
  'kt',
  'kts',
  'swift',
  'c',
  'cc',
  'cpp',
  'cxx',
  'h',
  'hh',
  'hpp',
  'cs',
  'rb',
  'php',
  'sh',
  'bash',
  'zsh',
  'ps1',
  'bat',
  'cmd',
  'md',
  'markdown',
  'mdx',
  'json',
  'jsonl',
  'yaml',
  'yml',
  'toml',
  'xml',
  'css',
  'scss',
  'sass',
  'less',
  'html',
  'htm',
  'vue',
  'svelte',
  'sql',
  'txt',
  'log',
  'csv',
  'tsv',
  'env',
  'ini',
  'cfg',
  'conf',
  'lock',
  'pdf',
  'pptx',
  'docx',
  'xlsx',
  'png',
  'jpg',
  'jpeg',
  'gif',
  'webp',
  'svg',
  'mp4',
  'mp3',
  // Files the OS opens (archives, other documents, media, installers): linked
  // like the formats above and routed to openLocalFileLink on click.
  'zip',
  '7z',
  'rar',
  'tar',
  'gz',
  'tgz',
  'iso',
  'exe',
  'msi',
  'dmg',
  'doc',
  'ppt',
  'xls',
  'rtf',
  'odt',
  'ods',
  'odp',
  'hwp',
  'hwpx',
  'bmp',
  'ico',
  'avif',
  'tif',
  'tiff',
  'jfif',
  'wav',
  'ogg',
  'flac',
  'm4a',
  'm4v',
  'mov',
  'webm',
  'mkv',
]);
const BARE_FILE_NAMES = new Set([
  'dockerfile',
  'makefile',
  'license',
  'readme',
  'changelog',
  'contributing',
  'codeowners',
  'procfile',
  'jenkinsfile',
  'vagrantfile',
  'gemfile',
  'rakefile',
  'brewfile',
  'justfile',
  'pipfile',
  // Dotfiles by name only: `.workspace` or `.main-panel` in chat is a CSS
  // selector far more often than a file, so a leading dot proves nothing.
  '.gitignore',
  '.gitattributes',
  '.gitmodules',
  '.gitkeep',
  '.dockerignore',
  '.npmignore',
  '.npmrc',
  '.nvmrc',
  '.node-version',
  '.python-version',
  '.ruby-version',
  '.tool-versions',
  '.editorconfig',
  '.prettierrc',
  '.prettierignore',
  '.eslintrc',
  '.eslintignore',
  '.babelrc',
  '.env',
  '.htaccess',
  '.bashrc',
  '.zshrc',
  '.profile',
  '.vimrc',
  '.mailmap',
]);

function pathLink(href: string, children: HastLikeNode[]): HastLikeNode {
  return {
    type: 'element',
    tagName: 'a',
    properties: { href, className: [PATH_LINK_CLASS] },
    children,
  };
}

interface MentionLocation {
  line?: number;
  column?: number;
}

function locationHref(path: string, { line, column }: MentionLocation): string {
  if (!line) return path;
  return `${path}:${line}${column ? `:${column}` : ''}`;
}

function matchedLocation(groups: Record<string, string | undefined> | undefined): MentionLocation {
  return {
    line: Number(groups?.line || groups?.hashLine) || undefined,
    column: Number(groups?.column || groups?.hashColumn) || undefined,
  };
}

function trailingLocation(text: string): (MentionLocation & { consumed: number }) | null {
  for (const pattern of TRAILING_LOCATIONS) {
    const match = pattern.exec(text);
    if (match?.groups?.line) {
      return {
        consumed: match[0].length,
        line: Number(match.groups.line),
        column: Number(match.groups.column) || undefined,
      };
    }
  }
  return null;
}

/** Inline code that names one path: `src/a.ts:12`, `Dockerfile`, `output/`,
 *  `output/제안서 최종.pptx` (spaces only in document names or drive paths
 *  such as `C:\Users\me\바탕 화면\새 폴더 (3)\out`). */
function codeMention(
  text: string,
  allowIncompletePath = false
): (MentionLocation & { path: string; bare: boolean }) | null {
  const match = CODE_LOCATION.exec(text.trim());
  const path = match?.groups?.path?.trim() || '';
  const drive = /^[A-Za-z]:[\\/]/.test(path);
  const body = drive ? path.slice(3) : path;
  if (
    !path ||
    !/\p{L}/u.test(path) ||
    /\s{2,}/.test(path) ||
    /^\.{1,2}$/.test(path) ||
    !(drive ? /^[\p{L}\p{N}_.@+\-\\/ ()&',[\]~!]*$/u : /^[\p{L}\p{N}_.@+\-\\/ ()]*$/u).test(body)
  ) {
    return null;
  }
  const folder = /[\\/]$/.test(path);
  const hasSeparator = drive || /[\\/]/.test(body);
  const name = folder ? '' : body.split(/[\\/]/).at(-1) || '';
  const dot = name.lastIndexOf('.');
  const extension = dot >= 0 ? name.slice(dot + 1).toLowerCase() : '';
  // A drive path is unambiguous, and Windows folders carry spaces
  // (`바탕 화면`); a relative one with spaces is usually a command.
  if (/\s/.test(path) && !drive && !isOsDocumentExtension(extension)) return null;
  if (folder) return hasSeparator ? { path, bare: false } : null;
  // Without an extension only well-known names count (`scripts/Dockerfile`,
  // `.gitignore`, `.env.local`): `owner/repo` and `@scope/package` are not files.
  const knownName = BARE_FILE_NAMES.has(name.toLowerCase()) || /^\.env\./i.test(name);
  // A drive path without an extension names a folder whose trailing separator
  // was left off (`C:\Temp\refs`); `owner/repo` never carries a drive.
  if (drive && !extension && !knownName) return { path: `${path}${path[2]}`, bare: false };
  if (!extension && !knownName && !(allowIncompletePath && hasSeparator)) return null;
  if (!hasSeparator && !knownName && !BARE_FILE_EXTENSIONS.has(extension)) return null;
  return { path, bare: !hasSeparator, ...matchedLocation(match?.groups) };
}

/** Use the same path grammar for an unfinished explicit link's caption. */
export function localPathMentionHref(text: string): string | null {
  const mention = codeMention(text);
  if (!mention) return null;
  return locationHref(mention.bare ? `./${mention.path}` : mention.path, mention);
}

/** An unfinished qualified path may still gain its filename/extension.
 * Display-only: incomplete paths must never become link targets. */
export function isPendingLocalPathMention(text: string): boolean {
  const mention = codeMention(text, true);
  return Boolean(mention && (/[\\/]$/.test(mention.path) || !codeMention(text)));
}

function skipsPathLinks(node: HastLikeNode): boolean {
  if (node.type !== 'element') return false;
  if (['a', 'pre', 'script', 'style'].includes(String(node.tagName))) return true;
  const className = node.properties?.className;
  const names = Array.isArray(className) ? className.map(String) : [String(className || '')];
  return names.some((name) => /katex|math/.test(name));
}

/** The PROSE_PATH matches of `text` that name a path. A share's path is one only where it is in inline code, and whole:
 *  no part of it is a path of its own. */
function* prosePaths(text: string): Generator<RegExpExecArray> {
  const shares = text.includes('\\\\') ? windowsPathSpans(text) : [].values();
  let share = shares.next();
  let linkedShare = -1;
  PROSE_PATH.lastIndex = 0;
  for (let match = PROSE_PATH.exec(text); match; match = PROSE_PATH.exec(text)) {
    while (!share.done && (share.value[1] <= match.index || text[share.value[0] + 1] !== '\\')) share = shares.next();
    if (!share.done && share.value[0] <= match.index && share.value[0] !== linkedShare) {
      const [from, to] = share.value;
      const path = match.groups?.file || match.groups?.folder || '';
      const cut = !match.groups?.file && text.slice(PROSE_PATH.lastIndex, to).includes('\\');
      if (match.index > from || cut || !codeMention(path)) {
        PROSE_PATH.lastIndex = to;
        continue;
      }
      linkedShare = from;
    }
    yield match;
  }
}
/** Text node `node` with its path mentions linked, its pieces placed at
 *  their source (null: none). */
function linkifyText(node: HastLikeNode, source: string | undefined): HastLikeNode[] | null {
  const value = String(node.value);
  const out: HastLikeNode[] = [];
  let last = 0;
  let slice: ((from: number, to: number) => HastLikeNode) | undefined;
  for (const match of prosePaths(value)) {
    slice ??= textSlicer(node, source);
    const path = match.groups?.file || match.groups?.folder || '';
    let end = match.index + match[0].length;
    let location = matchedLocation(match.groups);
    if (!location.line && match.groups?.file) {
      const trailing = trailingLocation(value.slice(end));
      if (trailing) {
        location = trailing;
        end += trailing.consumed;
      }
    }
    if (match.index > last) out.push(slice(last, match.index));
    out.push(pathLink(locationHref(path, location), [slice(match.index, end)]));
    last = end;
  }
  if (!slice) return null;
  if (last < value.length) out.push(slice(last, value.length));
  return out;
}

function inlineCodeLink(
  code: HastLikeNode,
  next: HastLikeNode | undefined,
  source: string | undefined
): HastLikeNode | null {
  if (code.type !== 'element' || code.tagName !== 'code' || skipsPathLinks(code)) return null;
  const only = code.children?.length === 1 ? code.children[0] : null;
  if (only?.type !== 'text' || typeof only.value !== 'string') return null;
  const mention = codeMention(only.value);
  if (!mention) return null;
  let location: MentionLocation = mention;
  const children: HastLikeNode[] = [code];
  if (!location.line && !/[\\/]$/.test(mention.path) && next?.type === 'text' && typeof next.value === 'string') {
    const trailing = trailingLocation(next.value);
    if (trailing) {
      location = trailing;
      const rest = textSlice(next, trailing.consumed, next.value.length, source);
      children.push(textSlice(next, 0, trailing.consumed, source));
      next.value = rest.value;
      next.position = rest.position;
    }
  }
  return pathLink(locationHref(mention.bare ? `./${mention.path}` : mention.path, location), children);
}

function localImageLink(node: HastLikeNode): HastLikeNode | null {
  if (node.type !== 'element' || node.tagName !== 'img') return null;
  const src = String(node.properties?.src || '').trim();
  if (!src || !isLocalMarkdownLink(src)) return null;
  const link = pathLink(src, [{ type: 'text', value: src }]);
  if (filePreviewTypeForPath(parseLocalFileLocation(src).path)?.kind !== 'image') return link;
  // The renderer turns this into a thumbnail and falls back to its child, the
  // path link. The path travels in a data property: `src` is stripped from
  // local targets when the tree is sanitized.
  return {
    type: 'element',
    tagName: LOCAL_IMAGE_TAG,
    properties: { dataSrc: src, alt: String(node.properties?.alt || '') },
    children: [link],
  };
}

/** The local file paths a reply's markdown renders as links (what the
 *  transcript makes clickable): explicit `[text](path)` links and images,
 *  inline-code paths and prose paths, by the grammar `linkifyLocalPaths`
 *  applies. Fenced code stays plain text. Paths are decoded, `/`-separated,
 *  without a line suffix, as written (relative or absolute). */
export function linkedLocalPaths(markdown: string): string[] {
  const found = new Set<string>();
  const add = (href: string) => {
    const path = localMarkdownPath(parseLocalFileLocation(href).path);
    if (path) found.add(path);
  };
  const text = String(markdown || '')
    .replace(/(^|\n)[ \t]*(`{3,}|~{3,})[\s\S]*?(?:\n[ \t]*\2[`~]*[ \t]*(?=\n|$)|$)/g, ' ')
    .replace(/!?\[[^\]\n]*\]\(\s*<?([^)\s>]+)>?(?:\s+(?:"[^"]*"|'[^']*'))?\s*\)/g, (_all, href: string) => {
      if (isLocalMarkdownLink(href)) add(href);
      return ' ';
    })
    .replace(/`([^`\n]+)`/g, (_all, code: string) => {
      const mention = codeMention(code);
      if (mention) add(mention.path);
      return ' ';
    });
  for (const match of prosePaths(text)) {
    if (match.groups?.file) add(match.groups.file);
  }
  return [...found];
}

/** A bare `mixdog://session/…` in prose (GFM links only web addresses), up to whitespace, `<`
 *  or non-ASCII text (a particle written straight after it). It is linked only when, less
 *  trailing sentence punctuation, it is a session link as a whole. */
const PROSE_SESSION_LINK = /(?<![\w-])mixdog:\/\/session\/[\x21-\x3b\x3d-\x7e]*/gi;
const TRAILING_PUNCTUATION = /[?!.,:;'")\]]+$/;

/** Links the session links written as plain text, each piece placed at its source. Code and
 *  existing links stay as they are. */
export function linkifySessionLinks() {
  return (tree: HastLikeNode, file?: SourceFile) => {
    const source = sourceOf(file);
    const visit = (node: HastLikeNode) => {
      if (!node.children || skipsPathLinks(node) || node.tagName === 'code') return;
      node.children = node.children.flatMap((child) => {
        if (child.type !== 'text' || typeof child.value !== 'string') {
          visit(child);
          return [child];
        }
        const value = child.value;
        const out: HastLikeNode[] = [];
        let last = 0;
        for (const match of value.matchAll(PROSE_SESSION_LINK)) {
          const link = match[0].replace(TRAILING_PUNCTUATION, '');
          if (!sessionIdFromLink(link)) continue;
          const end = match.index + link.length;
          if (match.index > last) out.push(textSlice(child, last, match.index, source));
          out.push({
            type: 'element',
            tagName: 'a',
            properties: { href: link },
            children: [textSlice(child, match.index, end, source)],
          });
          last = end;
        }
        if (!out.length) return [child];
        if (last < value.length) out.push(textSlice(child, last, value.length, source));
        return out;
      });
    };
    visit(tree);
  };
}

export function linkifyLocalPaths() {
  return (tree: HastLikeNode, file?: SourceFile) => {
    const source = sourceOf(file);
    const visit = (node: HastLikeNode) => {
      const children = node.children;
      if (!children || skipsPathLinks(node)) return;
      const linked: HastLikeNode[] = [];
      for (let index = 0; index < children.length; index += 1) {
        const child = children[index];
        const link = inlineCodeLink(child, children[index + 1], source) || localImageLink(child);
        if (link) {
          linked.push(link);
          continue;
        }
        // Inline code is a single mention or nothing: `python scripts/run.py`
        // must not sprout a link around its argument.
        if (child.type === 'element' && child.tagName === 'code') {
          linked.push(child);
          continue;
        }
        if (child.type === 'text' && typeof child.value === 'string') {
          const parts = linkifyText(child, source);
          if (parts) linked.push(...parts);
          else if (child.value) linked.push(child);
          continue;
        }
        visit(child);
        linked.push(child);
      }
      node.children = linked;
    };
    visit(tree);
  };
}
