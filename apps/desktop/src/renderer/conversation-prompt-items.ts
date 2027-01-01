import type { DesktopPromptContent, DesktopSubmitOptions } from '../shared/contract';
import type { Snapshot, TranscriptItem } from './desktop-types';
import { t } from './i18n';
import { carriedFirsts } from './list-carry';
import { asRecord } from './text-format';
// @ts-expect-error The shared TUI module is plain ESM and has no declaration file.
import { recognisedSlashToken } from '../../../../src/tui/app/slash-commands.mjs';
import { stripAgentMessageEnvelope } from '../shared/core-src/runtime/shared/agent-message-envelope.mjs';
import {
  type RoutineTrigger,
  normalizeRoutineTrigger,
  stripRoutineTriggerHeader,
} from '../shared/core-src/runtime/shared/routine-trigger.mjs';
// @ts-expect-error The shared runtime module is plain ESM and has no declaration file.
import { transcriptSourceFields } from '../shared/core-src/runtime/shared/transcript-metadata.mjs';

export type PendingPromptItem = TranscriptItem & {
  id: string | number;
  kind: 'user';
  text: string;
  pending: boolean;
  accepted: boolean;
  submittedAt: number;
  queuedBehindTurn?: boolean;
  /** A message sent behind a running turn that could not be sent: what
   *  "Send again" submits (same id, so a late arrival is not posted twice). */
  retry?: { content: DesktopPromptContent; options?: DesktopSubmitOptions };
  /** The session runtime's queue entry this message waits as. */
  queueEntry?: unknown;
  /** Submitted from this pane, not (or no longer) in the session runtime's
   *  queue, its row not landed yet. */
  steerLocal?: boolean;
  /** Queued by the app (a routine, another bot or session), not the person's words: never put in the editor. */
  appAuthored?: boolean;
  /** The routine whose fire it is, as a core that names one tells. */
  routineTrigger?: RoutineTrigger;
  /** Snapshot revision and non-authoritative state captured synchronously when
   *  the host accepted this submit, so a restore/snapshot batched into the same
   *  React commit cannot be mistaken for a pre-accept baseline. */
  acceptedSnapshotRevision?: string | number | null;
  acceptedWhileRestoring?: boolean;
};

/** The bubble text of a prompt sent from this pane. Attachments are never
 *  spelled out as placeholder words: an image draws from the row's `images`
 *  (`pendingPromptImages`), and a file part becomes the `[PDF #n: name]` /
 *  `[File #n: name]` token the row folds into its file chip. */
export function desktopPromptDisplayText(content: DesktopPromptContent, options?: DesktopSubmitOptions): string {
  const explicit = String(options?.displayText || '').trim();
  if (explicit) return explicit;
  if (typeof content === 'string') return content.trim();
  let files = 0;
  const text = content
    .map((part) => {
      if (part.type === 'text') return part.text;
      if (part.type === 'image') return '';
      files += 1;
      const name = part.filename || 'attachment';
      const pdf = part.mimeType === 'application/pdf' || /\.pdf$/i.test(name);
      return `[${pdf ? 'PDF' : 'File'} #${files}: ${name}]`;
    })
    .filter(Boolean)
    .join('\n')
    .trim();
  if (text) return text;
  return content.some((part) => part.type === 'image') ? '' : t('Attached prompt');
}

const hasImages = (item: { images?: unknown } | undefined) => Array.isArray(item?.images) && item.images.length > 0;

export function pendingPromptImages(options?: DesktopSubmitOptions): NonNullable<TranscriptItem['images']> {
  return Object.values(options?.pastedImages || {}).map((image) => ({
    id: image.id,
    name: image.filename || 'Image',
    mimeType: image.mediaType,
    bytes: Number(image.sizeBytes) || String(image.content || '').length,
  }));
}

const NO_PENDING_PROMPTS: PendingPromptItem[] = [];

/** Where each id first stands among a list's items, and among its prompts alone: carried on from the list a frame made
 *  it from (list-carry.ts), so a list is read from the rows it did not keep. */
export const itemPlacesById = carriedFirsts((item: TranscriptItem) =>
  item?.id === undefined || item.id === null ? undefined : String(item.id)
);
const promptPlacesById = carriedFirsts((item: TranscriptItem) =>
  item?.kind === 'user' && item.id !== undefined && item.id !== null ? String(item.id) : undefined
);

/** The prompts sent from this pane still waiting for their rows. A prompt's
 *  own row carries its submission id (the core's `clientSubmissionId`, which
 *  protocol-client `userRow` makes the row's id, for a turn it started and
 *  for one that took it from the queue; a room posts the row under it): only
 *  that row releases the bubble, never another surface's row. */
export function pendingPromptTranscriptItems(
  optimistic: PendingPromptItem[],
  settled: TranscriptItem[]
): PendingPromptItem[] {
  // No prompt waits: the settled rows are not read.
  if (optimistic.length === 0) return NO_PENDING_PROMPTS;
  const settledIds = itemPlacesById(settled);
  const byId = new Map<string, PendingPromptItem>();
  for (const item of optimistic) {
    if (item?.id === undefined || item.id === null) continue;
    // An image-only message has no words; its thumbnails are the bubble.
    if (!String(item.text || '').trim() && !hasImages(item)) continue;
    byId.set(String(item.id), item);
  }
  const rows: PendingPromptItem[] = [];
  const ordered = [...byId.values()].sort((left, right) => left.submittedAt - right.submittedAt);
  for (const item of ordered) {
    if (settledIds.has(String(item.id))) continue;
    // A message that could not be sent has no durable row to wait for: it
    // stays until it is sent again or cancelled.
    if (item.steer === 'failed') {
      rows.push(item);
      continue;
    }
    rows.push({ ...item, pending: true });
  }
  return rows;
}

/** Whether the runtime holds this queued text for after the turn: a prompt
 *  queued at `later` priority ("Run after this task"), or a slash command,
 *  which never steers a running turn (the runtime's own rules). */
function heldForTurnEnd(text: string, entry: Record<string, unknown> | null): boolean {
  if (entry?.priority === 'later' && (entry.mode ?? 'prompt') === 'prompt') return true;
  return entry?.skipSlashCommands !== true && recognisedSlashToken(text) !== null;
}

/** A held message the core can still deliver now: a prompt queued for after the turn. A slash command waits for the
 *  composer it came from, and one not yet in the session queue has nothing to send. */
export function heldSendableNow(item: PendingPromptItem): boolean {
  return item.steer === 'held' && !item.steerLocal && asRecord(item.queueEntry)?.priority === 'later';
}

/** A queued message whose hand-off to an ACP agent could not be confirmed: the core holds it and does not send it again. */
export function deliveryUncertain(item: PendingPromptItem): boolean {
  return asRecord(item.queueEntry)?.deliveryUncertain === true;
}

/** A session runtime queue entry's id: the submission id of the prompt it holds. */
const queueEntryId = (entry: unknown) => String(asRecord(entry)?.id ?? '').trim();

/** This pane's prompts that open a turn of their own: those not sent behind a
 *  running turn, less any the session runtime's queue holds. A New task
 *  draft's follow-up is submitted before its session exists, so its submit
 *  cannot know it will wait; the queue entry is its bubble. */
export function turnPromptItems(
  pending: readonly PendingPromptItem[],
  sessionQueue: readonly unknown[]
): PendingPromptItem[] {
  const queued = new Set(sessionQueue.map(queueEntryId));
  return pending.filter((item) => !item.queuedBehindTurn && !queued.has(String(item.id)));
}

/**
 * The messages sent while a turn runs that the model has not read yet, in
 * order: the runtime queue with unsettled entries in their last published
 * places, then this pane's submits the runtime has not published yet.
 */
export function steerPromptItems(
  sessionQueue: readonly unknown[],
  pending: readonly PendingPromptItem[],
  previous: readonly PendingPromptItem[] = []
) {
  const twins = new Map(pending.map((item) => [String(item.id), item]));
  const local = new Map([...twins].filter(([, item]) => item.queuedBehindTurn));
  const rows: PendingPromptItem[] = [];
  for (const entry of sessionQueue) {
    const record = asRecord(entry);
    const id = queueEntryId(entry);
    if (!record || !id) continue;
    const twin = twins.get(id);
    local.delete(id);
    const sent = String(record.displayText || record.text || twin?.text || '').trim();
    const typed = record.typed === true;
    // The runtime's own prompts: a core that still publishes them names neither a waiting message.
    if (!typed && (sent.startsWith('[mixdog-runtime]') || String(record.mode).startsWith('goal-'))) continue;
    // A core without `routineTrigger` publishes the fire's prompt, header and all.
    const instructions = typed ? sent : stripRoutineTriggerHeader(sent).trim();
    const routineTrigger = normalizeRoutineTrigger(record.routineTrigger);
    const routine = Boolean(routineTrigger) || instructions !== sent;
    // A core that marks no item `typed: false` is read by its routine header, `lead` sender and sending bot.
    const appAuthored =
      record.typed === false || routine || (!typed && (record.sender === 'lead' || !!record.fromAgent));
    const text = record.fromAgent ? stripAgentMessageEnvelope(instructions).trim() : instructions;
    const images = Array.isArray(record.images) && record.images.length ? record.images : twin?.images;
    if (!text && !images?.length && !routine) continue;
    const enqueuedAt = Number(record.submittedAt);
    const submittedAt = Number.isFinite(enqueuedAt) && enqueuedAt > 0 ? enqueuedAt : (twin?.submittedAt ?? 0);
    rows.push({
      id,
      kind: 'user',
      text,
      pending: true,
      accepted: true,
      submittedAt,
      // A chat lays the waiting bubble out with its time line, as its durable row will be (agent-chat-place.ts).
      ...(submittedAt > 0 ? { at: submittedAt } : {}),
      queuedBehindTurn: true,
      // A routine is always its own turn, also once moved up the queue.
      steer: routine || heldForTurnEnd(text, record) ? 'held' : 'pending',
      ...(appAuthored ? { appAuthored } : {}),
      ...(routineTrigger ? { routineTrigger } : {}),
      queueEntry: entry,
      // The projection already carries the entry's sender/device/sending bot
      // as row fields; a queued bot message wears its tag like a delivered one.
      ...transcriptSourceFields(record),
      ...(typed ? { typed } : {}),
      ...(images?.length ? { images: images as NonNullable<TranscriptItem['images']> } : {}),
    });
  }
  // The queue can drain ahead of the durable rows. Keep its last published
  // order and priority, not the order in which the prompts were typed.
  if (local.size && previous.length) {
    let place = 0;
    for (const item of previous) {
      if (!item.queueEntry) continue;
      const id = String(item.id);
      if (local.delete(id)) {
        rows.splice(place, 0, item.steerLocal ? item : { ...item, steerLocal: true });
        place += 1;
      } else {
        place = Math.max(place, rows.findIndex((row) => row.id === id) + 1);
      }
    }
  }
  for (const item of local.values()) {
    rows.push({
      ...item,
      steer: item.steer ?? (heldForTurnEnd(item.text, null) ? 'held' : 'pending'),
      steerLocal: true,
    });
  }
  return rows;
}

export function promptWaitsBehindActiveTurn(draftMode: boolean, snapshot: Pick<Snapshot, 'busy' | 'queued'>): boolean {
  // A new thread's first prompt belongs to the new thread, never to the
  // active or queued state of the previously viewed
  // session. Existing sessions still expose follow-ups through the queue.
  return !draftMode && (Boolean(snapshot.busy) || (Array.isArray(snapshot.queued) && snapshot.queued.length > 0));
}

export function unsettledQueueEntries(queued: unknown, settled: readonly TranscriptItem[]): unknown[] {
  if (!Array.isArray(queued) || queued.length === 0) return [];
  const settledUserIds = promptPlacesById(settled);
  if (settledUserIds.size === 0) return queued;
  // One owner per submission: once the durable user row exists, it wins over
  // a delayed queue projection carrying the same id. Text is deliberately not
  // compared because identical follow-ups with distinct ids are valid.
  return queued.filter((entry) => {
    const id = asRecord(entry)?.id;
    return id === undefined || id === null || !settledUserIds.has(String(id));
  });
}
