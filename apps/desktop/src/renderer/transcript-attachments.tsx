import { useCallback, useContext, useEffect, useReducer, useState, useSyncExternalStore } from 'react';
import { submissionIdentity } from './transcript-rows';
import {
  fitImageThumbnail,
  onSessionPreviewsDeleted,
  persistentImagePreviews,
  previewKey,
} from './image-preview-store';
import { AttachmentCard, composerCardMeta } from './attachment-card';
import {
  extractFileMarkers,
  sentAttachmentIdentity,
  sentFileMimeType,
  sentFileSource,
  sentPastedTextSource,
  type StoredAttachment,
  storedFileSource,
} from './attachment-menu';
import { useAttachmentContextMenu } from './attachment-context-menu';
import { MarkdownOpenFileContext, MarkdownSessionContext } from './MarkdownLink';
import type { TranscriptItem } from './desktop-types';
import { t } from './i18n';
import { VISUALIZE_TWEAKS_MARK } from './visualize-feedback-store';
import { imagePreviewCache, imagePreviewKey, sentImagePreview, sentImageSlot } from './transcript-metrics';
import { registerIdleReclaim } from './idle-reclaim';
import { RendererLruCache } from './renderer-lru-cache';
import { enforceRendererCacheBudget, RENDERER_CACHE_BUDGET_CHARS } from './renderer-cache-budget';
import { useThumbnailRetry } from './thumbnail-retry';

export function stripImageTokens(text: string): string {
  return text
    .replace(/ ?\[Image #\d+(?::[^\]]*)?\] ?/g, ' ')
    .replace(/ {2,}/g, ' ')
    .trim();
}

/** The runtime spells an image part as a bare `[Image]` line in a prompt's
 *  display text (the model and the terminal read it so). A row that draws the
 *  images as thumbnails drops those lines instead of repeating them as words. */
export function stripImagePlaceholders(text: string): string {
  if (!text.includes('[Image]')) return text;
  return text
    .split(/\r?\n/)
    .filter((line) => line.trim() !== '[Image]')
    .join('\n')
    .trim();
}

export interface PastedTextChip {
  name: string;
  token: string;
  /** Null when the count is unknown. */
  lines: number | null;
}

const PASTE_INLINE_OPEN = '\uE000';
const PASTE_INLINE_CLOSE = '\uE001';
const PASTE_INLINE_RE = /\uE000(\d+)\uE001/;

// The user's own text may hold the marker characters. `extractPastedTextMarkers`
// escapes them (each becomes PASTE_INLINE_ESCAPE + its offset digit) before it
// writes any marker, so a marker in its output is always one it wrote.
const PASTE_INLINE_ESCAPE = '\uE002';

function escapeInlineSentinels(text: string): string {
  return text.replace(/[\uE000-\uE002]/g, (char) => PASTE_INLINE_ESCAPE + (char.charCodeAt(0) - 0xe000));
}

function unescapeInlineSentinels(text: string): string {
  return text.replace(/\uE002([012])/g, (_match, offset) => String.fromCharCode(0xe000 + Number(offset)));
}

/** `extractFileMarkers` for the text `extractPastedTextMarkers` returned: the
 *  body stays escaped, while the chips (token, name) are the user's own. */
export function extractEscapedFileMarkers(text: string): ReturnType<typeof extractFileMarkers> {
  const folded = extractFileMarkers(text);
  return {
    text: folded.text,
    chips: folded.chips.map((chip) => ({
      ...chip,
      token: unescapeInlineSentinels(chip.token),
      name: unescapeInlineSentinels(chip.name),
    })),
  };
}

/** Splits display text that went through `extractPastedTextMarkers` into plain
 *  text parts (the user's own characters restored) and the index of each
 *  inlined paste. */
export function splitInlinePastes(text: string): Array<{ text: string } | { paste: number }> {
  return text
    .split(new RegExp(PASTE_INLINE_RE.source, 'g'))
    .flatMap((part, index): Array<{ text: string } | { paste: number }> => {
      if (index % 2) return [{ paste: Number(part) }];
      return part.trim() ? [{ text: unescapeInlineSentinels(part) }] : [];
    });
}

/** Strips `[Pasted text #N +K lines]` tokens into cards. A token whose
 *  original text is in `inlineTexts` (by order) stays in the text as an
 *  inline marker instead (see `splitInlinePastes`) and makes no card. */
export function extractPastedTextMarkers(
  text: string,
  inlineTexts: readonly (string | undefined)[] = []
): { text: string; chips: PastedTextChip[] } {
  const chips: PastedTextChip[] = [];
  let order = 0;
  // A restored paste whose line count was not worked out reads `[Pasted text #n]`.
  const source = escapeInlineSentinels(String(text || ''));
  const stripped = source.replace(/ ?(\[Pasted text #\d+(?: \+(\d+) lines)?\]) ?/g, (_match, token, lines) => {
    const at = order++;
    if (inlineTexts[at] !== undefined) return `\n${PASTE_INLINE_OPEN}${at}${PASTE_INLINE_CLOSE}\n`;
    chips.push(
      lines === undefined
        ? { name: 'Pasted text', token, lines: null }
        : { name: `Pasted text · ${lines} lines`, token, lines: Number(lines) }
    );
    return ' ';
  });
  if (order === 0) return { text: source, chips };
  const cleaned = stripped
    .split(/\r?\n/)
    .map((line) => line.replace(/ {2,}/g, ' ').trim())
    .join('\n')
    .replace(/\n{3,}/g, '\n\n')
    .trim();
  return { text: cleaned, chips };
}

/** Tweaks lines of a feedback message (`<mark> accent: #fff (was #000)`) come out of the text, to be drawn with an icon.
 *  The text is the escaped body from `extractPastedTextMarkers`: it stays
 *  escaped for `splitInlinePastes`, the extracted lines are the user's own. */
export function extractTweaksLines(text: string): { text: string; lines: string[] } {
  const lines: string[] = [];
  const kept: string[] = [];
  for (const line of String(text || '').split('\n')) {
    if (line.startsWith(`${VISUALIZE_TWEAKS_MARK} `)) {
      lines.push(unescapeInlineSentinels(line.slice(VISUALIZE_TWEAKS_MARK.length + 1).trim()));
    } else kept.push(line);
  }
  return lines.length ? { text: kept.join('\n').trim(), lines } : { text, lines };
}

export interface ImageMarkerChip {
  name: string;
  dims: string;
  title: string;
  /** The `[Image: …]` line the chip comes from: restored rows name each
   *  image's stored original by it. */
  line?: string;
}

/** Each marker chip's image slot and stored original: the next unused
 *  `imageRefs` entry drawn by the chip's line. Chips with no such entry
 *  (omitted images, bare `#N` references) get none. */
function markerChipRefs(
  chips: readonly ImageMarkerChip[],
  refs: TranscriptItem['imageRefs']
): Array<{ ref?: string; slot: number } | undefined> {
  const slots = Array.isArray(refs) ? refs : [];
  const taken = new Set<number>();
  return chips.map((chip) => {
    const slot = chip.line ? slots.findIndex((entry, at) => !taken.has(at) && entry?.line === chip.line) : -1;
    if (slot < 0) return undefined;
    taken.add(slot);
    return { ref: slots[slot]?.ref, slot };
  });
}

const inflightThumbnails = new Map<string, Promise<string | undefined>>();
/** How often the host is asked for a picture it answers it has none of: its decoder being busy reads the same as none. */
const THUMBNAIL_ASKS = 3;
/** The asks each picture not had has left in this run. */
const thumbnailAsksLeft = new Map<string, number>();

onSessionPreviewsDeleted((session) => {
  const prefix = previewKey(session, '');
  for (const key of inflightThumbnails.keys()) if (key.startsWith(prefix)) inflightThumbnails.delete(key);
  for (const key of thumbnailAsksLeft.keys()) if (key.startsWith(prefix)) thumbnailAsksLeft.delete(key);
  storedPastes.deletePrefix(storedPasteKey(session, ''));
});

/** The cached thumbnail of a stored attachment; on a miss it is rebuilt from
 *  the stored original through the host (one host call per ref at a time). A
 *  ref the host has no picture for is asked `THUMBNAIL_ASKS` times in this run,
 *  one whose picture does not decode once; a failed call (host unreachable)
 *  does not count. */
export function loadAttachmentThumbnail(
  session: string,
  ref: string,
  fit: (dataUrl: string) => Promise<string> = fitImageThumbnail
): Promise<string | undefined> {
  const key = previewKey(session, `attachment:${ref}`);
  const pending = inflightThumbnails.get(key);
  if (pending) return pending;
  const load = async () => {
    const cached = await persistentImagePreviews.get(key).catch(() => undefined);
    if (inflightThumbnails.get(key) !== request) return undefined;
    if (cached) return cached;
    const asksLeft = thumbnailAsksLeft.get(key) ?? THUMBNAIL_ASKS;
    if (asksLeft <= 0) return undefined;
    const read = window.mixdogDesktop?.readAttachmentThumbnail;
    if (!read) return undefined;
    let picture: string | null;
    try {
      picture = await read(ref);
    } catch {
      return undefined;
    }
    // A phone gets the original: fit it to thumbnail size before it is cached.
    const url = picture ? await fit(picture).catch(() => undefined) : undefined;
    if (inflightThumbnails.get(key) !== request) return undefined;
    if (!url) {
      thumbnailAsksLeft.set(key, picture ? 0 : asksLeft - 1);
      return undefined;
    }
    thumbnailAsksLeft.delete(key);
    await persistentImagePreviews.put(key, session, url).catch(() => undefined);
    return url;
  };
  const request: Promise<string | undefined> = load().finally(() => {
    if (inflightThumbnails.get(key) === request) inflightThumbnails.delete(key);
  });
  inflightThumbnails.set(key, request);
  return request;
}

/** The thumbnail of a sent image, by its stored attachment ref. Loaded async;
 *  the card keeps its size meanwhile. `needed`: the card has no other picture. */
function useStoredImagePreview(
  session: string,
  attachmentRef: string | undefined,
  needed: boolean
): string | undefined {
  const key = attachmentRef ? previewKey(session, `attachment:${attachmentRef}`) : '';
  const sync = key ? persistentImagePreviews.peek(key) : undefined;
  const [loaded, setLoaded] = useState<{ key: string; url: string | undefined } | null>(null);
  const [retry, askAgain] = useReducer((count: number) => count + 1, 0);
  const stored = sync ?? (loaded?.key === key ? loaded.url : undefined);
  useThumbnailRetry(needed && key !== '' && loaded?.key === key && !stored, askAgain);
  // biome-ignore lint/correctness/useExhaustiveDependencies: retry only re-triggers the load.
  useEffect(() => {
    if (!key || !attachmentRef) return;
    let active = true;
    void loadAttachmentThumbnail(session, attachmentRef).then((url) => {
      if (active) setLoaded({ key, url });
    });
    return () => {
      active = false;
    };
  }, [key, session, attachmentRef, retry]);
  return stored;
}

/** The host file behind a sent image: its store reference in this session. */
function storedAttachmentRef(session: string, ref: string | undefined): StoredAttachment | undefined {
  return session && ref && /^[a-f0-9]{64}$/.test(ref) ? { sessionId: session, id: ref } : undefined;
}

export type SentAttachmentRecord = NonNullable<TranscriptItem['attachments']>[number];

/** The message-metadata attachment each file / pasted chip stands for: files
 *  by their name first, then pasted texts by name or, failing that, in order. */
function chipAttachments(
  records: TranscriptItem['attachments'],
  fileChips: readonly { name: string }[],
  pastedChips: readonly { name: string }[]
): { files: Array<SentAttachmentRecord | undefined>; pasted: Array<SentAttachmentRecord | undefined> } {
  const pool = Array.isArray(records) ? [...records] : [];
  const take = (match: (record: SentAttachmentRecord) => boolean) => {
    const at = pool.findIndex(match);
    return at < 0 ? undefined : pool.splice(at, 1)[0];
  };
  const files = fileChips.map((chip) => take((record) => record.name === chip.name && record.kind !== 'image'));
  const pasted = pastedChips.map(
    (chip) =>
      take((record) => record.name === chip.name && record.kind === 'text') ?? take((record) => record.kind === 'text')
  );
  return { files, pasted };
}

/** How many rows and finds read each stored paste now, by session and attachment id: those are not let go. */
const storedPasteReaders = new Map<string, number>();
/** The stored pastes read back, by session and attachment id: those no row or find reads go first (read back again on
 *  return). */
const storedPastes = new RendererLruCache<string, string>({
  name: 'stored-pastes',
  maxEntries: 64,
  maxChars: Number.POSITIVE_INFINITY,
  measure: (text, key) => text.length + key.length,
  isPinned: (key) => storedPasteReaders.has(key),
});
registerIdleReclaim(() => storedPastes.trim(0));
const storedPasteKey = (session: string, id: string): string => `${session}\n${id}`;
/** A stored paste as a reader asks for it: its attachment id, and after a colon its stored size in bytes when known. */
const storedPasteEntry = (id: string, size: number | undefined): string =>
  Number.isFinite(size) ? `${id}:${size}` : id;
const storedPasteEntries = (ids: string): Array<{ id: string; size: number }> =>
  ids
    ? ids.split(',').map((entry) => {
        const at = entry.indexOf(':');
        return at < 0 ? { id: entry, size: Number.NaN } : { id: entry.slice(0, at), size: Number(entry.slice(at + 1)) };
      })
    : [];
const storedPasteKeys = (session: string, ids: string): string[] =>
  storedPasteEntries(ids).map(({ id }) => storedPasteKey(session, id));

/** Whether the stored paste `id` of `session` is read back and kept now. */
export function storedPasteRead(session: string, id: string): boolean {
  return storedPastes.peek(storedPasteKey(session, id)) !== undefined;
}

let storedPasteTrimQueued = false;

function holdStoredPastes(keys: readonly string[]): () => void {
  for (const key of keys) storedPasteReaders.set(key, (storedPasteReaders.get(key) ?? 0) + 1);
  let held = true;
  return () => {
    if (!held) return;
    held = false;
    let freed = false;
    for (const key of keys) {
      const left = (storedPasteReaders.get(key) ?? 1) - 1;
      if (left > 0) storedPasteReaders.set(key, left);
      else {
        storedPasteReaders.delete(key);
        freed = true;
      }
    }
    if (!freed || storedPasteTrimQueued) return;
    // After the commit: a reader whose ids changed lets go of them just before it holds the new ones.
    storedPasteTrimQueued = true;
    queueMicrotask(() => {
      storedPasteTrimQueued = false;
      storedPastes.trim(Number.POSITIVE_INFINITY);
      enforceRendererCacheBudget();
    });
  };
}
let storedPastesRead = 0;
const storedPasteListeners = new Set<() => void>();
const storedPasteKeyListeners = new Map<string, Set<() => void>>();

export function subscribeStoredPastes(listener: () => void): () => void {
  storedPasteListeners.add(listener);
  return () => void storedPasteListeners.delete(listener);
}

/** Moves each time a stored paste is read back. */
export function storedPastesVersion(): number {
  return storedPastesRead;
}

/** `listener` is told when one of `keys` is read back. */
function subscribeStoredPasteKeys(keys: readonly string[], listener: () => void): () => void {
  for (const key of keys) {
    let listeners = storedPasteKeyListeners.get(key);
    if (!listeners) {
      listeners = new Set();
      storedPasteKeyListeners.set(key, listeners);
    }
    listeners.add(listener);
  }
  return () => {
    for (const key of keys) {
      const listeners = storedPasteKeyListeners.get(key);
      listeners?.delete(listener);
      if (listeners?.size === 0) storedPasteKeyListeners.delete(key);
    }
  };
}

function keepStoredPaste(session: string, id: string, text: string): void {
  const key = storedPasteKey(session, id);
  storedPastes.set(key, text);
  storedPastesRead += 1;
  for (const listener of [...(storedPasteKeyListeners.get(key) ?? [])]) listener();
  for (const listener of [...storedPasteListeners]) listener();
}

/** The original of each pasted-text token of a sent user message, in token order, as far as it is known now; the id
 *  and stored size of the attachment each token not in the sent cache stands for. */
export function sentPastes(
  item: TranscriptItem,
  session: string
): Array<{ text: string | undefined; sent: boolean; id: string; size: number | undefined }> {
  if (item.kind !== 'user') return [];
  const records = sentPastedRecords(item);
  return extractPastedTextMarkers(String(item.text || '')).chips.map((chip, index) => {
    const cached = sentPastedTextSource(chip.token, chip.name, item.id);
    const id = records[index]?.id ?? '';
    const sent = cached.kind === 'pasted-text' ? cached.text : undefined;
    const text = sent ?? (id ? storedPastes.get(storedPasteKey(session, id)) : undefined);
    return { text, sent: sent !== undefined, id, size: records[index]?.size };
  });
}

/** The original text of each pasted-text token of a sent user message, in token order, as its row shows it and the
 *  conversation's find reads it; undefined where it is not known (yet). */
export function sentPastedTexts(item: TranscriptItem, session: string): Array<string | undefined> {
  return sentPastes(item, session).map((paste) => paste.text);
}

/** The original text of each pasted-text token in a sent user message, in
 *  token order; undefined where it is unavailable (the card stays).
 *  Source: this run's in-memory sent cache first, else the stored attachment
 *  the message metadata names (`item.attachments`), read through the host, so
 *  it survives an app restart. */
export function useSentPastedTexts(
  item: TranscriptItem,
  session: string
): { texts: Array<string | undefined>; records: Array<SentAttachmentRecord | undefined> } {
  const records = item.kind === 'user' ? sentPastedRecords(item) : [];
  const wanted = sentPastes(item, session);
  // Every id the sent cache lacks, whether or not it has been read back yet: a completed read must not change the
  // key, or it would restart the reads still in flight.
  const requiredKey = wanted
    .filter((paste) => !paste.sent && paste.id)
    .map((paste) => storedPasteEntry(paste.id, paste.size))
    .join(',');
  // Told only of this row's own pastes arriving.
  const subscribe = useCallback(
    (listener: () => void) => subscribeStoredPasteKeys(storedPasteKeys(session, requiredKey), listener),
    [session, requiredKey]
  );
  const arrived = useCallback(
    () =>
      storedPasteKeys(session, requiredKey)
        .map((key) => (storedPastes.peek(key) === undefined ? '0' : '1'))
        .join(''),
    [session, requiredKey]
  );
  useSyncExternalStore(subscribe, arrived, arrived);
  useEffect(() => readBackStoredPastes(session, requiredKey), [session, requiredKey]);
  return { texts: wanted.map((paste) => paste.text), records };
}

/** The stored pastes of `items` the sent cache lacks, read back or not: what a find reads back for the rows not
 *  mounted, joined so that a completed read never changes it. */
export function storedPasteIds(items: readonly TranscriptItem[], session: string): string {
  const entries = new Map<string, string>();
  for (const item of items) {
    for (const paste of sentPastes(item, session)) {
      if (!paste.sent && paste.id) entries.set(paste.id, storedPasteEntry(paste.id, paste.size));
    }
  }
  return [...entries.values()].join(',');
}

/** Reads back those of `ids` (as `storedPasteIds` joins them) not read yet, for every row and find of the session, and
 *  keeps those pastes until the returned function drops the reads still outstanding. */
export function readBackStoredPastes(session: string, ids: string): (() => void) | undefined {
  const read = window.mixdogDesktop?.readSessionAttachment;
  if (!session || !ids || !read) return undefined;
  const release = holdStoredPastes(storedPasteKeys(session, ids));
  const missing = storedPasteEntries(ids).filter(
    ({ id }) => storedPastes.peek(storedPasteKey(session, id)) === undefined
  );
  const drop =
    missing.length > 0
      ? readStoredPastes(read, session, missing, (id, text) => keepStoredPaste(session, id, text))
      : undefined;
  const unsubscribe =
    drop &&
    onSessionPreviewsDeleted((deleted) => {
      if (deleted === session) drop();
    });
  return () => {
    unsubscribe?.();
    drop?.();
    release();
  };
}

/** The record of each pasted token of a sent message, in token order. Pairs
 *  once over all tokens, after the message's file chips reserved theirs, so a
 *  later filter of the tokens never shifts which record a token has. */
export function sentPastedRecords(item: TranscriptItem): Array<SentAttachmentRecord | undefined> {
  const { text, chips } = extractPastedTextMarkers(String(item.text || ''));
  return chipAttachments(item.attachments, extractEscapedFileMarkers(text).chips, chips).pasted;
}

/** Characters the reads in flight may hold together: each holds its payload, as base64 (4/3 of its bytes) and decoded
 *  (at most its bytes), until it lands in the stored-paste cache, which counts against the renderer budget. A read of
 *  unknown size counts as the whole budget, and one larger than it runs alone. */
let pasteReadChars = 0;
const queuedPasteReads: Array<{ owner: object; chars: number; run: () => Promise<void> }> = [];

const readCharsOf = (size: number): number =>
  Number.isFinite(size) && size >= 0 ? Math.ceil((size * 4) / 3) + size : RENDERER_CACHE_BUDGET_CHARS;

function pumpPasteReads(): void {
  for (let next = queuedPasteReads[0]; next; next = queuedPasteReads[0]) {
    if (pasteReadChars > 0 && pasteReadChars + next.chars > RENDERER_CACHE_BUDGET_CHARS) return;
    queuedPasteReads.shift();
    const { chars } = next;
    pasteReadChars += chars;
    void next.run().finally(() => {
      pasteReadChars -= chars;
      pumpPasteReads();
    });
  }
}

/** Reads each stored paste and hands its text over as it arrives. The returned function drops every result still
 *  outstanding: those not asked for yet are not asked for, those arriving are not decoded. */
function readStoredPastes(
  read: (session: string, id: string) => Promise<{ dataUrl: string }>,
  session: string,
  pastes: ReadonlyArray<{ id: string; size: number }>,
  onText: (id: string, text: string) => void
): () => void {
  const owner = {};
  let active = true;
  for (const { id, size } of pastes) {
    queuedPasteReads.push({
      owner,
      chars: readCharsOf(size),
      run: () => {
        // Read back meanwhile for another row or find.
        if (storedPastes.peek(storedPasteKey(session, id)) !== undefined) return Promise.resolve();
        let request: Promise<{ dataUrl: string }>;
        try {
          request = read(session, id);
        } catch {
          return Promise.resolve();
        }
        return request
          .then((attachment) => {
            if (!active) return;
            const base64 = attachment.dataUrl.slice(attachment.dataUrl.indexOf(',') + 1);
            onText(id, new TextDecoder().decode(Uint8Array.from(atob(base64), (c) => c.charCodeAt(0))));
          })
          .catch(() => undefined);
      },
    });
  }
  pumpPasteReads();
  return () => {
    active = false;
    for (let index = queuedPasteReads.length - 1; index >= 0; index -= 1) {
      if (queuedPasteReads[index]?.owner === owner) queuedPasteReads.splice(index, 1);
    }
    pumpPasteReads();
  };
}

type AttachmentMenu = ReturnType<typeof useAttachmentContextMenu>;

function SentImageCard({
  session,
  attachmentRef,
  live,
  name,
  dims,
  tooltip,
  queued,
  menuProps,
  pressOf,
}: {
  session: string;
  /** Reference of the stored original, from which the host rebuilds the thumbnail. */
  attachmentRef?: string;
  live?: string;
  name: string;
  dims?: string;
  tooltip?: string;
  /** The message is not in the session's transcript yet (queued behind a turn). */
  queued?: boolean;
  menuProps: AttachmentMenu['menuProps'];
  pressOf: AttachmentMenu['pressOf'];
}) {
  const stored = useStoredImagePreview(session, attachmentRef, !live);
  const preview = live || stored;
  // The host serves an attachment by id only once the session's transcript
  // names it, which a queued message's does not yet: it opens from the
  // picture on hand instead of a read that would fail.
  const hostFile = queued ? undefined : storedAttachmentRef(session, attachmentRef);
  // Without this pane's own full-size picture, a queued image has only the
  // reduced cached thumbnail: it can be viewed, but not copied or saved as the image.
  const viewOnly = queued && !live;
  const source = preview
    ? ({ kind: 'image', name, dataUrl: preview, stored: hostFile, viewOnly } as const)
    : ({ kind: 'image-marker', name, stored: hostFile } as const);
  return (
    <AttachmentCard
      kind="image"
      name={name}
      imageUrl={preview || undefined}
      tooltip={tooltip}
      meta={preview ? undefined : dims}
      menu={menuProps(source)}
      onOpen={pressOf(() => source)}
    />
  );
}

// Chip for an `[Image: …]` / `[Image source: …]` metadata line: the file name
// from its source path and its dimensions.
function imageMetaChip(meta: string, line: string): ImageMarkerChip {
  // A visualize pin's crop (`[Image: visualize pin N · label, WxH]`): named
  // like its composer card (number · label; history written before the emoji went still reads this way). Restored history has no crop thumbnail to show.
  const pin = /^visualize pin (\d+) · (.+), (\d+)x(\d+)$/.exec(meta);
  if (pin) return { name: `${pin[1]} · ${pin[2]}`, dims: `${pin[3]}\u00D7${pin[4]}`, title: line, line };
  const parts = meta.split(/,\s*/);
  const source =
    (parts.find((part) => part.startsWith('source: ')) || '').slice(8).trim() ||
    (line.startsWith('[Image source:') ? meta.trim() : '');
  const dims = parts.find((part) => /^\d+x\d+$/.test(part)) || '';
  const name = source
    ? source
        .replace(/[\\/]+$/, '')
        .split(/[\\/]/)
        .pop() || 'Image'
    : 'Image';
  return { name, dims: dims.replace('x', '\u00D7'), title: source || line, line };
}

export function extractImageMarkers(text: string): { text: string; chips: ImageMarkerChip[] } {
  const chips: ImageMarkerChip[] = [];
  const kept: string[] = [];
  let pendingRefs = 0;
  let lastWasMeta = false;
  for (const rawLine of String(text || '').split(/\r?\n/)) {
    const line = rawLine.trim();
    if (/^\[Image #\d+(?::[^\]]*)?\]$/.test(line)) {
      pendingRefs += 1;
      lastWasMeta = false;
      continue;
    }
    const meta = /^\[Image(?::| source:) ([^\]]+)\]$/.exec(line);
    if (meta && !/^omitted\b/i.test(meta[1])) {
      chips.push(imageMetaChip(meta[1], line));
      if (pendingRefs > 0) pendingRefs -= 1;
      lastWasMeta = true;
      continue;
    }
    if (/^\[Image omitted from stored history[^\]]*\]$/.test(line)) {
      if (!lastWasMeta) {
        chips.push({ name: 'Image', dims: '', title: line });
        if (pendingRefs > 0) pendingRefs -= 1;
      }
      lastWasMeta = false;
      continue;
    }
    lastWasMeta = false;
    const inlineRefs = rawLine.match(/\[Image #\d+(?::[^\]]*)?\]/g);
    if (inlineRefs && inlineRefs.length > 0) {
      pendingRefs += inlineRefs.length;
      const strippedLine = stripImageTokens(rawLine);
      if (strippedLine) kept.push(strippedLine);
      continue;
    }
    kept.push(rawLine);
  }
  for (let index = 0; index < pendingRefs; index += 1) {
    chips.push({ name: t('Image'), dims: '', title: t('Attached image') });
  }
  return { text: kept.join('\n').trim(), chips };
}

/** The cards above a sent prompt: its images, pasted text and files. */
export function SentAttachments({
  item,
  session,
  images,
  markerChips,
  pastedChips,
  pastedRecords,
  fileChips,
  menuProps,
  pressOf,
}: {
  item: TranscriptItem;
  session: string;
  images: NonNullable<TranscriptItem['images']>;
  markerChips: readonly ImageMarkerChip[];
  pastedChips: readonly PastedTextChip[];
  /** The record of each pasted chip (parallel), paired once over all tokens. */
  pastedRecords: ReadonlyArray<SentAttachmentRecord | undefined>;
  fileChips: ReturnType<typeof extractFileMarkers>['chips'];
  menuProps: AttachmentMenu['menuProps'];
  pressOf: AttachmentMenu['pressOf'];
}) {
  const markerSlots = markerChipRefs(markerChips, item.imageRefs);
  const imageSlots = Array.isArray(item.imageRefs) ? item.imageRefs.length : 0;
  const submission = submissionIdentity(String(item.id ?? ''));
  // In the order of the content this window sent (the stored row's), not of `images` (by id); any it did not send after.
  const sentImages = images
    .map((image, index) => ({ image, index, slot: sentImageSlot(submission, image.id, image.bytes) }))
    .sort((a, b) => (a.slot ?? images.length + a.index) - (b.slot ?? images.length + b.index));
  const records = chipAttachments(item.attachments, fileChips, []);
  const queued = item.pending === true;
  const hostFileOf = (record: SentAttachmentRecord | undefined) =>
    queued ? undefined : storedAttachmentRef(session, record?.id);
  return (
    // biome-ignore lint/a11y/useSemanticElements: a <fieldset> brings its own border, padding and min-width into the card row.
    <div className="message-attachments" role="group" aria-label={t('Attachments')}>
      {/* One list, each image keyed by its place in the content this window sent: the pending row draws it from
          `images`, the stored row from the `[Image: …]` line its `imageRefs` slot names, and the swap keeps the card
          and its picture. */}
      {[
        ...sentImages.map(({ image, index, slot }) => {
          const preview = imagePreviewCache.peek(imagePreviewKey(submission, image.id, image.bytes));
          const name = image.name || t('Attached image');
          return (
            <SentImageCard
              key={slot === undefined ? `listed-${index}` : `image-${slot}`}
              session={session}
              attachmentRef={image.attachmentRef}
              live={preview || undefined}
              name={preview ? name : image.name || 'Image'}
              queued={queued}
              menuProps={menuProps}
              pressOf={pressOf}
            />
          );
        }),
        ...markerChips.map((chip, index) => {
          const slot = markerSlots[index]?.slot;
          return (
            <SentImageCard
              key={slot === undefined ? `marker-${index}` : `image-${slot}`}
              session={session}
              attachmentRef={markerSlots[index]?.ref}
              live={slot === undefined ? undefined : sentImagePreview(submission, slot, imageSlots)}
              name={chip.name}
              tooltip={chip.title}
              dims={chip.dims}
              queued={queued}
              menuProps={menuProps}
              pressOf={pressOf}
            />
          );
        }),
      ]}
      {pastedChips.map((chip, index) => {
        const stored = sentPastedTextSource(chip.token, chip.name, item.id);
        const hostFile = hostFileOf(pastedRecords[index]);
        const source = () => ({ ...sentPastedTextSource(chip.token, chip.name, item.id), stored: hostFile });
        return (
          <AttachmentCard
            // biome-ignore lint/suspicious/noArrayIndexKey: chips are parsed from a sent message and never reorder.
            key={`pasted-${index}`}
            kind="pasted"
            name={chip.name}
            content={stored.kind === 'pasted-text' ? stored.text : undefined}
            meta={chip.lines === null ? undefined : t('{{count}} lines', { count: chip.lines })}
            menu={menuProps(source)}
            onOpen={pressOf(source)}
          />
        );
      })}
      {fileChips.map((chip, index) => {
        const record = records.files[index];
        const stored = sentFileSource(chip, item.id, record);
        const hostFile = hostFileOf(record);
        const source = () => ({ ...sentFileSource(chip, item.id, record), stored: hostFile });
        let meta = '';
        let content: string | undefined;
        if (stored.kind === 'text-file' && stored.text !== undefined) {
          content = stored.text;
          meta = composerCardMeta({ kind: 'text', data: stored.text });
        } else if ((stored.kind === 'pdf' || stored.kind === 'office' || stored.kind === 'media') && stored.dataUrl) {
          content = stored.dataUrl.split(',')[1] || '';
          meta = composerCardMeta({ kind: stored.kind, data: content });
        }
        return (
          <AttachmentCard
            // biome-ignore lint/suspicious/noArrayIndexKey: chips are parsed from a sent message and never reorder.
            key={`file-${index}`}
            kind={stored.kind === 'text-file' ? 'text' : stored.kind}
            name={chip.name}
            mimeType={sentFileMimeType(chip, item.id, record)}
            content={content}
            contentId={content ? sentAttachmentIdentity(item.id, chip.token) || undefined : undefined}
            meta={meta}
            menu={menuProps(source)}
            onOpen={pressOf(source)}
          />
        );
      })}
    </div>
  );
}

/** The files a bot's or agent's turn returned (a task report, a member's room
 *  speech), from the row's stored attachment records: images as thumbnails,
 *  the rest as file cards that open from the store. */
export function ReturnedAttachments({ records }: { records: TranscriptItem['attachments'] }) {
  const session = useContext(MarkdownSessionContext);
  const { menuProps, menuElement, pressOf } = useAttachmentContextMenu(useContext(MarkdownOpenFileContext));
  const list = Array.isArray(records) ? records : [];
  if (!list.length) return null;
  return (
    // biome-ignore lint/a11y/useSemanticElements: a <fieldset> brings its own border, padding and min-width into the card row.
    <div className="message-attachments" role="group" aria-label={t('Attachments')}>
      {list.map((record) => {
        // A record is one name its bytes were returned under: the same bytes under two names are two cards.
        const key = `${record.id}\n${record.name}`;
        if (record.kind === 'image') {
          return (
            <SentImageCard
              key={key}
              session={session}
              attachmentRef={record.id}
              name={record.name}
              menuProps={menuProps}
              pressOf={pressOf}
            />
          );
        }
        const source = { ...storedFileSource(record.name, record), stored: storedAttachmentRef(session, record.id) };
        return (
          <AttachmentCard
            key={key}
            kind={source.kind === 'text-file' ? 'text' : source.kind}
            name={record.name}
            mimeType={record.mimeType}
            menu={menuProps(source)}
            onOpen={pressOf(() => source)}
          />
        );
      })}
      {menuElement}
    </div>
  );
}
