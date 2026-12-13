import { type ReactNode, useLayoutEffect, useRef } from 'react';
import type { CodeOnUse, MarkdownCopyControl } from './markdown-components';
import { codeBlockRead, type FenceRead, readCodeOn, readPieces } from './markdown-document';
import { escapedAt } from './markdown-plugins';

/** Prose as written, or a fenced code block as read (markdown-document's read: its lines as the parser gives them, line
 *  endings and indentation alike). */
type MarkdownSourcePart = { kind: 'text'; text: string } | { kind: 'code'; read: FenceRead; language: string };

const OPEN_FENCE = /^ {0,3}(`{3,}|~{3,})([^\r\n]*)/gm;
const FENCE_PROBE = /(?:^|\n) {0,3}(?:`{3,}|~{3,})[^\r\n]*(?:\r?\n|$)/;

export function containsFencedCodeMarkdown(text: string): boolean {
  return FENCE_PROBE.test(String(text ?? ''));
}

/** The parts `text` shows. `before`: the parts of the text it grew from, whose open code block reads on from where it
 *  stopped, so the work goes with the text added. */
function sourceParts(text: string, before: readonly MarkdownSourcePart[] | null): MarkdownSourcePart[] {
  const value = String(text ?? '');
  const last = before?.[before.length - 1];
  if (before && last?.kind === 'code' && !last.read.closed) {
    const read = readCodeOn(last.read, value);
    if (!read.closed) return [...before.slice(0, -1), { ...last, read }];
  }
  const parts: MarkdownSourcePart[] = [];
  let cursor = 0;
  OPEN_FENCE.lastIndex = 0;
  for (let opening = OPEN_FENCE.exec(value); opening; opening = OPEN_FENCE.exec(value)) {
    if (opening.index < cursor) continue;
    const start = codeBlockRead(value, opening.index + opening[0].length - opening[0].trimStart().length);
    if (!start) continue;
    if (opening.index > cursor) parts.push({ kind: 'text', text: value.slice(cursor, opening.index) });
    const read = readCodeOn(start, value);
    parts.push({ kind: 'code', read, language: opening[2].trim().split(/\s+/, 1)[0] || '' });
    if (!read.closed) {
      cursor = value.length;
      break;
    }
    cursor = read.line;
    OPEN_FENCE.lastIndex = cursor;
  }
  if (cursor < value.length) parts.push({ kind: 'text', text: value.slice(cursor) });
  if (parts.length === 0) parts.push({ kind: 'text', text: value });
  return parts;
}

/** The code `read` read, whole. */
const codeText = (read: FenceRead): string => readPieces(read).join('');

const SOURCE_HEADING = /^ {0,3}(#{1,6})\s+(.+?)\s*#*\s*$/;
const SOURCE_BULLET = /^ {0,3}[-*+]\s+(.*)$/;
const SOURCE_ORDERED = /^ {0,3}\d+[.)]\s+(.*)$/;

function sourceBlockNodes(block: string, key: string): ReactNode[] {
  const nodes: ReactNode[] = [];
  let prose: string[] = [];
  let list: { ordered: boolean; items: string[] } | null = null;
  const flushProse = () => {
    const text = prose.join('\n');
    prose = [];
    if (!text.trim()) return;
    const proseKey = `${key}-p-${nodes.length}`;
    nodes.push(
      <p className="markdown-plain" key={proseKey}>
        {sourceInlineNodes(text, proseKey)}
      </p>
    );
  };
  const flushList = () => {
    if (!list) return;
    const current = list;
    list = null;
    const listKey = `${key}-list-${nodes.length}`;
    const items = current.items.map((item, index) => (
      // biome-ignore lint/suspicious/noArrayIndexKey: list items are positional text lines of a static source and never reorder.
      <li key={`${listKey}-${index}`}>{sourceInlineNodes(item, `${listKey}-${index}`)}</li>
    ));
    nodes.push(current.ordered ? <ol key={listKey}>{items}</ol> : <ul key={listKey}>{items}</ul>);
  };
  for (const line of block.split(/\r?\n/)) {
    const heading = SOURCE_HEADING.exec(line);
    if (heading) {
      flushProse();
      flushList();
      const Heading = `h${heading[1].length}` as 'h1';
      const headingKey = `${key}-h-${nodes.length}`;
      nodes.push(<Heading key={headingKey}>{sourceInlineNodes(heading[2], headingKey)}</Heading>);
      continue;
    }
    const bullet = SOURCE_BULLET.exec(line);
    const ordered = bullet ? null : SOURCE_ORDERED.exec(line);
    if (bullet || ordered) {
      flushProse();
      const isOrdered = Boolean(ordered);
      if (list && list.ordered !== isOrdered) flushList();
      list ??= { ordered: isOrdered, items: [] };
      list.items.push(bullet?.[1] ?? ordered?.[1] ?? '');
      continue;
    }
    if (list) {
      // A continuation line belongs to the item it follows.
      if (line.trim()) list.items[list.items.length - 1] += `\n${line.trim()}`;
      else flushList();
      continue;
    }
    prose.push(line);
  }
  flushProse();
  flushList();
  return nodes;
}

function sourceTextNodes(text: string, key: string): ReactNode[] {
  return text
    .split(/(?:\r?\n){2,}/)
    .map((paragraph) => paragraph.replace(/^\r?\n+|\r?\n+$/g, ''))
    .filter((paragraph) => paragraph.trim())
    .flatMap((paragraph, index) => sourceBlockNodes(paragraph, `${key}-paragraph-${index}`));
}

// Longest marker first: "**" must win over "*" at the same offset.
const INLINE_MARKERS = ['**', '__', '~~', '*', '_'] as const;
type InlineMarker = (typeof INLINE_MARKERS)[number];

function markerAt(text: string, index: number): InlineMarker | null {
  for (const marker of INLINE_MARKERS) {
    if (text.startsWith(marker, index)) return marker;
  }
  return null;
}

function markerElement(marker: InlineMarker): 'strong' | 'em' | 'del' {
  if (marker === '**' || marker === '__') return 'strong';
  if (marker === '~~') return 'del';
  return 'em';
}

function inlineCodeEnd(text: string, index: number): number {
  let runEnd = index + 1;
  while (text[runEnd] === '`') runEnd += 1;
  const marker = text.slice(index, runEnd);
  const closing = text.indexOf(marker, runEnd);
  return closing < 0 ? -1 : closing + marker.length;
}

function emphasisMarkerEnd(text: string, marker: InlineMarker, from: number): number {
  for (let index = from; index < text.length; index += 1) {
    if (text[index] === '`' && !escapedAt(text, index)) {
      const codeEnd = inlineCodeEnd(text, index);
      if (codeEnd >= 0) {
        index = codeEnd - 1;
        continue;
      }
    }
    if (!text.startsWith(marker, index) || escapedAt(text, index)) continue;
    if (!text[index - 1] || /\s/.test(text[index - 1])) continue;
    if (marker[0] === '_' && /[\p{L}\p{N}_]/u.test(text[index + marker.length] || '')) continue;
    return index;
  }
  return -1;
}

function sourceInlineNodes(text: string, key: string): ReactNode[] {
  const nodes: ReactNode[] = [];
  let plainStart = 0;
  let index = 0;
  const pushPlain = (end: number) => {
    if (end > plainStart) nodes.push(text.slice(plainStart, end));
  };
  while (index < text.length) {
    if (text[index] === '`' && !escapedAt(text, index)) {
      const end = inlineCodeEnd(text, index);
      if (end >= 0) {
        pushPlain(index);
        let markerLength = 1;
        while (text[index + markerLength] === '`') markerLength += 1;
        nodes.push(<code key={`${key}-code-${index}`}>{text.slice(index + markerLength, end - markerLength)}</code>);
        index = end;
        plainStart = end;
        continue;
      }
    }
    const marker = markerAt(text, index);
    const before = text[index - 1] || '';
    const after = marker ? text[index + marker.length] || '' : '';
    const canOpen =
      marker &&
      !escapedAt(text, index) &&
      Boolean(after) &&
      !/\s/.test(after) &&
      (marker[0] !== '_' || !/[\p{L}\p{N}_]/u.test(before));
    if (canOpen && marker) {
      const closing = emphasisMarkerEnd(text, marker, index + marker.length);
      if (closing >= 0) {
        const Emphasis = markerElement(marker);
        const emphasisKey = `${key}-${Emphasis}-${index}`;
        pushPlain(index);
        nodes.push(
          <Emphasis key={emphasisKey}>
            {sourceInlineNodes(text.slice(index + marker.length, closing), emphasisKey)}
          </Emphasis>
        );
        index = closing + marker.length;
        plainStart = index;
        continue;
      }
    }
    index += 1;
  }
  pushPlain(text.length);
  return nodes;
}

/** The code blocks each fallback rendered (no fence lines), by what it was told to publish them for: a live reply's unit
 *  waiting for its parse. Find reads them; prose shown as written is not rendered text and is left out. */
const fallbackCode = new WeakMap<object, readonly FenceRead[]>();

/** The code the fallback rendered for `unit`; null when none rendered for it. */
export function renderedFallbackCode(unit: object): readonly string[] | null {
  return fallbackCode.get(unit)?.map(codeText) ?? null;
}

/** A fallback rendered the code blocks `code` reads (none: no code block) for `unit` (null: for nothing that
 *  publishes). */
export function usePublishedFallbackCode(unit: object | null, code: readonly FenceRead[]): void {
  useLayoutEffect(() => {
    if (unit) fallbackCode.set(unit, code);
  }, [unit, code]);
}

const NO_CODE: readonly FenceRead[] = [];

/** What a block's copy control copies of `read`, read only when used. */
const copiedCode = (read: FenceRead): CodeOnUse => ({
  revision: read,
  empty: read.length === 0,
  text: () => codeText(read),
});

/** Source-shaped Markdown shown while the rich parser settles; fenced code already uses its code-block grammar. What
 *  code it renders is published for `unit` (renderedFallbackCode). `grows`: what its text is of; while it stays, a
 *  longer text grew the one before. */
export function MarkdownSourceFallback({
  text,
  copyControl: CopyControl,
  unit = null,
  grows,
}: {
  text: string;
  copyControl?: MarkdownCopyControl;
  unit?: object | null;
  grows?: unknown;
}) {
  const last = useRef<{ text: string; grows: unknown; parts: MarkdownSourcePart[] } | null>(null);
  const before = last.current;
  let parts = before?.parts ?? null;
  if (!before || before.text !== text || before.grows !== grows) {
    const grew = before !== null && grows !== undefined && before.grows === grows && text.length >= before.text.length;
    parts = sourceParts(text, grew ? before.parts : null);
    last.current = { text, grows, parts };
  }
  const shown = parts as MarkdownSourcePart[];
  const code = shown.flatMap((part) => (part.kind === 'code' ? [part.read] : NO_CODE));
  usePublishedFallbackCode(unit, code);
  return (
    <>
      {shown.map((part, index) => {
        if (part.kind === 'text') return sourceTextNodes(part.text, `text-${index}`);
        return (
          // biome-ignore lint/suspicious/noArrayIndexKey: parts are positional segments of a static source text and never reorder.
          <div className="markdown-code markdown-code-fallback" key={`code-${index}`}>
            <header>
              <span>{part.language}</span>
              {CopyControl ? (
                <CopyControl value={copiedCode(part.read)} label="Copy code" className="markdown-code-copy" />
              ) : null}
            </header>
            <pre data-scrollable>
              <code className={part.language ? `language-${part.language}` : undefined}>{readPieces(part.read)}</code>
            </pre>
          </div>
        );
      })}
    </>
  );
}
