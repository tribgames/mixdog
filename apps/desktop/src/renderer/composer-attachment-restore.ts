import type { RecordValue } from './desktop-types';
import type { ComposerAttachment } from './composer-support';
import { discardReplacedPayloads } from './composer-draft';
import { mediaFormat } from '../shared/media-formats';
import { canonicalPromptFileMimeType, PDF_MIME_TYPE } from '../shared/prompt-limits';
import { withoutIslandGitRequests } from './island-git-request-text';
import { asRecord } from './text-format';

function createRestoredIdAllocator(reservedIds: Set<number>, sequence: { current: number }): RestoredIdAllocator {
  return (rawId: number) => {
    let id = rawId > 0 ? rawId : sequence.current;
    while (reservedIds.has(id)) id = Math.max(id + 1, sequence.current++);
    reservedIds.add(id);
    sequence.current = Math.max(sequence.current, id + 1);
    return id;
  };
}

const sourceOf = ({ sourcePath }: RecordValue): { sourcePath?: string } =>
  typeof sourcePath === 'string' && sourcePath ? { sourcePath } : {};

function tidyText(text: string): string {
  return text
    .replace(/ {2,}/g, ' ')
    .split('\n')
    .map((line) => line.trim())
    .join('\n')
    .trim();
}

type RestoredIdAllocator = (rawId: number) => number;

function restoreImageAttachments(
  value: RecordValue,
  text: string,
  uniqueId: RestoredIdAllocator,
  sequence: { current: number }
): { attachments: ComposerAttachment[]; text: string } {
  const attachments: ComposerAttachment[] = [];
  let textValue = text;
  const table = asRecord(value.pastedImages) || {};
  // An object keyed by ids lists them numerically: the images go back in the order they were sent (each entry's `order`),
  // an entry without one after them in the table's order.
  const at = (key: string): number => {
    const order = asRecord(table[key])?.order;
    return typeof order === 'number' && Number.isFinite(order) ? order : Number.POSITIVE_INFINITY;
  };
  for (const key of Object.keys(table).sort((a, b) => at(a) - at(b) || 0)) {
    const image = asRecord(table[key]);
    if (!image || typeof image.content !== 'string') continue;
    const rawId = Number(image.id || key) || 0;
    const name = String(image.filename || `Image ${rawId || sequence.current}`);
    const namedToken = `[Image #${rawId}: ${name}]`;
    const plainToken = `[Image #${rawId}]`;
    let sourceToken = '';
    if (textValue.includes(namedToken)) sourceToken = namedToken;
    else if (textValue.includes(plainToken)) sourceToken = plainToken;
    if (sourceToken) textValue = tidyText(textValue.replace(sourceToken, ' '));
    attachments.push({
      id: uniqueId(rawId),
      name,
      kind: 'image',
      mimeType: String(image.mediaType || 'image/png'),
      data: image.content,
      token: '',
      ...sourceOf(image),
      ...(typeof image.metadataText === 'string' && image.metadataText ? { metadataText: image.metadataText } : {}),
      ...(typeof image.originalRef === 'string' && /^[a-f0-9]{64}$/.test(image.originalRef)
        ? {
            originalRef: image.originalRef,
            ...(typeof image.originalMediaType === 'string' && image.originalMediaType
              ? { originalMimeType: image.originalMediaType }
              : {}),
          }
        : {}),
    });
  }
  return { attachments, text: textValue };
}

/** What each token of the restored text becomes. All are renamed in one pass once every attachment has its id: one
 *  rename never lands on another's token. */
type TokenNames = Map<string, string>;

function restorePastedTextAttachments(
  value: RecordValue,
  text: string,
  uniqueId: RestoredIdAllocator,
  names: TokenNames
): ComposerAttachment[] {
  const attachments: ComposerAttachment[] = [];
  for (const [key, raw] of Object.entries(asRecord(value.pastedTexts) || {})) {
    const pasted = asRecord(raw);
    if (!pasted || typeof pasted.text !== 'string') continue;
    const rawId = Number(pasted.id || key) || 0;
    const pastedMatch = text.match(new RegExp(`\\[Pasted text #${rawId}(?: \\+\\d+ lines)?\\]`));
    const fileMatch = text.match(new RegExp(`\\[File #${rawId}(?:: [^\\]\\r\\n]+)?\\]`));
    const source = pasted.source === 'file' || (!pastedMatch && Boolean(fileMatch)) ? 'file' : 'paste';
    const match = source === 'file' ? fileMatch : pastedMatch;
    if (!match) continue;
    const id = uniqueId(rawId);
    const token = id === rawId ? match[0] : match[0].replace(`#${rawId}`, () => `#${id}`);
    names.set(match[0], token);
    attachments.push({
      id,
      name: String(pasted.filename || (source === 'file' ? `File ${id}` : `Pasted text ${id}`)),
      kind: 'text',
      mimeType: String(pasted.mimeType || 'text/plain'),
      data: pasted.text,
      token,
      source,
      ...sourceOf(pasted),
    });
  }
  return attachments;
}

/**
 * Rebuild the composer's attachments from a stored draft/recovery record.
 * Image chips lose their inline token (it is stripped from the text); pasted
 * text/file chips keep the token found in the text, renumbered when the stored
 * id collided with a live attachment.
 */
export function restoreAttachmentsFromRecord(
  value: RecordValue,
  restoredText: string,
  ids: { reservedIds: Set<number>; sequence: { current: number } }
): { attachments: ComposerAttachment[]; text: string } {
  const uniqueId = createRestoredIdAllocator(ids.reservedIds, ids.sequence);
  const images = restoreImageAttachments(value, withoutIslandGitRequests(restoredText), uniqueId, ids.sequence);
  const names: TokenNames = new Map();
  const texts = restorePastedTextAttachments(value, images.text, uniqueId, names);
  const restored = [...images.attachments, ...texts];
  let textValue = images.text;
  if (restored.some((attachment) => attachment.kind === 'image') && textValue.includes('[Image]')) {
    textValue = textValue
      .split('\n')
      .filter((line) => line.trim() !== '[Image]')
      .join('\n')
      .trim();
  }
  textValue = restoreFileAttachments(value, textValue, restored, uniqueId, names);
  return { attachments: restored, text: textValue };
}

type StoredFile = { id: number; name: string; mimeType: string; data: string; sourcePath?: string };

/** File parts a record carries: the `pastedFiles` table (keyed by id) and any
 *  `file` parts of a structured `content` array (matched to a token by name). */
function storedFiles(value: RecordValue): StoredFile[] {
  const files: StoredFile[] = [];
  for (const [key, raw] of Object.entries(asRecord(value.pastedFiles) || {})) {
    const file = asRecord(raw);
    if (!file || typeof file.data !== 'string' || !file.data) continue;
    files.push({
      id: Number(file.id || key) || 0,
      name: String(file.filename || file.name || ''),
      mimeType: String(file.mimeType || ''),
      data: file.data,
      ...sourceOf(file),
    });
  }
  if (Array.isArray(value.content)) {
    for (const raw of value.content) {
      const part = asRecord(raw);
      if (part?.type !== 'file' || typeof part.data !== 'string' || !part.data) continue;
      files.push({
        id: 0,
        name: String(part.filename || ''),
        mimeType: String(part.mimeType || ''),
        data: part.data,
        ...sourceOf(part),
      });
    }
  }
  return files;
}

const FILE_TOKEN_SOURCE = String.raw`\[(PDF|File) #(\d+)(?:: [^\]\r\n]+)?\]`;

function escapeRegExp(text: string): string {
  return text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

function restoreFileAttachments(
  value: RecordValue,
  text: string,
  restored: ComposerAttachment[],
  uniqueId: RestoredIdAllocator,
  names: TokenNames
): string {
  for (const file of storedFiles(value)) {
    // A file of any type travels as a file part, a large text and an archive among them.
    const mimeType = canonicalPromptFileMimeType(file.mimeType) || file.mimeType || 'application/octet-stream';
    if (!file.name) continue;
    const idPattern = file.id > 0 ? String(file.id) : String.raw`\d+`;
    const tokens = new RegExp(`\\[(PDF|File) #(${idPattern}): ${escapeRegExp(file.name)}\\]`, 'g');
    // Files of one name have a token each.
    const match = [...text.matchAll(tokens)].find(([token]) => !names.has(token));
    if (!match) continue;
    const rawId = Number(match[2]);
    const id = uniqueId(rawId);
    const isPdf = mimeType === PDF_MIME_TYPE;
    const token = `[${isPdf ? 'PDF' : 'File'} #${id}: ${file.name}]`;
    names.set(match[0], token);
    restored.push({
      id,
      name: file.name,
      kind: isPdf ? 'pdf' : mediaFormat(mimeType) ? 'media' : 'office',
      mimeType,
      data: file.data,
      token,
      ...sourceOf(file),
    });
  }
  let dropped = false;
  const sources = [...[...names.keys()].map(escapeRegExp), FILE_TOKEN_SOURCE];
  const kept = text.replace(new RegExp(sources.join('|'), 'g'), (token) => {
    const name = names.get(token);
    if (name !== undefined) return name;
    dropped = true;
    return ' ';
  });
  return dropped ? tidyText(kept) : kept;
}

/**
 * Give restored attachments ids of the composer they join: an id no live chip
 * holds is kept (so a refused send restores under the same retry key) and the
 * composer's sequence moves past it; a taken one gets the next free id. Each
 * renumbered chip's `#n` token is rewritten, in the chip and in the text, in
 * one pass so one rename never lands on another's token.
 */
export function renumberRestoredAttachments(
  incoming: readonly ComposerAttachment[],
  text: string,
  liveIds: Iterable<number>,
  sequence: { current: number }
): { attachments: ComposerAttachment[]; text: string } {
  const allocate = createRestoredIdAllocator(new Set(liveIds), sequence);
  const renamed = new Map<string, string>();
  const attachments = incoming.map((attachment) => {
    const id = allocate(attachment.id);
    if (id === attachment.id) return attachment;
    const token = attachment.token ? attachment.token.replace(`#${attachment.id}`, () => `#${id}`) : '';
    if (attachment.token) renamed.set(attachment.token, token);
    return { ...attachment, id, token };
  });
  if (!renamed.size) return { attachments, text };
  const pattern = new RegExp([...renamed.keys()].map(escapeRegExp).join('|'), 'g');
  return { attachments, text: text.replace(pattern, (token) => renamed.get(token) ?? token) };
}

/** Lift every occurrence of each attachment's bracket token out of a restored
 *  draft and mark the attachment chip-only, so the draft shows the card
 *  instead of the raw token; the send path appends chip-only tokens again.
 *  A `[PDF #n …]`/`[File #n …]` token without an attachment (its bytes were
 *  not kept) is dropped rather than sent as literal text. */
export function foldAttachmentTokens(
  text: string,
  attachments: ComposerAttachment[]
): { text: string; attachments: ComposerAttachment[] } {
  const tokens = new Set(attachments.map((attachment) => attachment.token).filter(Boolean));
  const sources = [...[...tokens].map(escapeRegExp), FILE_TOKEN_SOURCE];
  const present = new Set<string>();
  const folded = text.replace(new RegExp(` ?(?:${sources.join('|')})`, 'g'), (match) => {
    const token = match.trimStart();
    if (tokens.has(token)) present.add(token);
    return '';
  });
  if (folded === text) return { text, attachments };
  return {
    text: folded.replace(/[ \t]+$/gm, '').trim(),
    attachments: attachments.map((attachment) =>
      present.has(attachment.token) ? { ...attachment, chipOnly: true } : attachment
    ),
  };
}

/**
 * Puts a restored message (text + attachments) into the composer. By default it
 * goes before the live draft and joins the live chips (a message taken back
 * from the transcript); `replace` swaps the whole draft and chip set for it
 * (editing a previous message). `ifEmpty` only acts on an empty composer.
 */
export function restoreDraftHandoff(
  deps: {
    draftRef: { current: string };
    attachmentsRef: { current: readonly ComposerAttachment[] };
    replaceAttachments(attachments: ComposerAttachment[]): void;
    restoredAttachments(value: RecordValue, text: string): { attachments: ComposerAttachment[]; text: string };
    mergeRestoredAttachments(attachments: ComposerAttachment[], text: string): string;
    setDraft(value: string): void;
  },
  value: RecordValue,
  { ifEmpty = false, replace = false }: { ifEmpty?: boolean; replace?: boolean } = {}
): boolean {
  if (ifEmpty && (deps.draftRef.current.trim() || deps.attachmentsRef.current.length > 0)) return false;
  if (replace) {
    discardReplacedPayloads(deps.attachmentsRef.current, []);
    deps.replaceAttachments([]);
  }
  const restored = deps.restoredAttachments(value, String(value.text || ''));
  const text = deps.mergeRestoredAttachments(restored.attachments, restored.text);
  const next = replace ? text : [text, deps.draftRef.current].filter(Boolean).join('\n');
  deps.draftRef.current = next;
  deps.setDraft(next);
  return true;
}

/** `@path` mentions for project-relative paths; drive letters and `..` are refused. */
export function projectMentionTokens(paths: string[]): string[] {
  return paths
    .map((path) => path.replace(/\\/g, '/').replace(/^\/+/, '').trim())
    .filter((path) => path && !path.split('/').includes('..') && !/^[a-z]:/i.test(path))
    .map((path) => `@${path}`);
}

/** Absolute paths as prompt tokens; paths with whitespace are quoted. */
export function absolutePathTokens(paths: string[]): string[] {
  return paths
    .map((path) => String(path || '').trim())
    .filter(Boolean)
    .map((path) => (/\s/.test(path) ? `"${path}"` : path));
}
