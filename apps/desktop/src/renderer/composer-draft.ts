import type { ParkedPayload, ParkedPayloadStore } from './composer-parked-payloads';
import type { ComposerAttachment } from './composer-support';
import type { PendingPromptItem } from './conversation-prompt-items';
import { withoutIslandGitRequests } from './island-git-request-text';
import { enforceRendererCacheBudget, registerBudgetedCache } from './renderer-cache-budget';
import { forgetReplyQuotes } from './reply-quotes';
import type { DesktopPromptContent, DesktopSubmitOptions } from '../shared/contract';
import { sha256Hex } from '../shared/sha256';
import { transcriptRowNamespace } from './transcript-virtual-cache';
import { holdsKeptInput, holdsUnsentInput } from './unsent-input';
import type { VisualizeFeedback } from './visualize-feedback-store';

let submissionSequence = 0;
let recoverySequence = 0;

type ComposerSubmissionRecovery = {
  id: string;
  scope: string;
  text: string;
  attachments: ComposerAttachment[];
  /** What the send took from beside the editor, which a refusal puts back there. */
  beside?: { quotes: readonly string[]; feedback: VisualizeFeedback; skill: string };
  /** Sent again for a conversation that came from another window: a composer's own call of before it left is not its
   *  answer. */
  resumed?: true;
};

/** What was handed to the core of a submission it has not answered yet. */
type SubmittedMessage = {
  prompt: PendingPromptItem;
  content: DesktopPromptContent;
  options: DesktopSubmitOptions & { id: string };
};

export type SendingSubmission = Omit<ComposerSubmissionRecovery, 'scope' | 'resumed'> & SubmittedMessage;

type StoredComposerSubmissionRecovery = ComposerSubmissionRecovery & {
  sessionId?: string;
  rejected: boolean;
  sequence: number;
  sending?: SubmittedMessage & { result: Promise<unknown> };
};

const composerSubmissionRecoveries = new Map<string, StoredComposerSubmissionRecovery>();
const refusalListeners = new Set<(scope: string) => void>();

export function subscribeComposerRefusals(listener: (scope: string) => void): () => void {
  refusalListeners.add(listener);
  return () => refusalListeners.delete(listener);
}

// Payloads of chips nobody shows go to disk once written there; null keeps them in memory (the remote surface). The
// composer module installs this window's store.
let parkedPayloads: ParkedPayloadStore | null = null;

export function setParkedPayloadStore(store: ParkedPayloadStore | null): void {
  parkedPayloads = store;
}

// A stored payload is its draft's for as long as the draft exists: reading it back into a chip keeps it, so a
// descriptor anywhere (a parked scope, a history seed, a refused command, a refused submission) can always be read
// again. It goes only at its draft's owner events: sent and acknowledged, discarded, or its session deleted.
// The ids this window stored and has not deleted.
const storedPayloads = new Set<string>();
const payloadReads = new Map<string, Promise<string>>();

/** The owner event of these chips' draft (sent and acknowledged, discarded, its session deleted): their stored
 *  payloads are deleted. */
export function discardParkedPayloads(chips: readonly ComposerAttachment[]): void {
  for (const chip of chips) {
    const id = chip.parked?.id;
    if (id && storedPayloads.delete(id)) void parkedPayloads?.remove(id).catch(() => undefined);
  }
}

/** The owner event "draft replaced": the chips of `previous` that `next` no longer carries are discarded. Every path
 *  that drops a draft's descriptors for others (a scope parking new chips, a resent submission, a history seed left
 *  behind, a draft swapped for another) goes through it. */
export function discardReplacedPayloads(
  previous: readonly ComposerAttachment[],
  next: readonly ComposerAttachment[]
): void {
  const kept = new Set(next.map((chip) => chip.parked?.id).filter(Boolean));
  discardParkedPayloads(previous.filter((chip) => !kept.has(chip.parked?.id)));
}

async function writeParkedPayload(store: ParkedPayloadStore, chip: ComposerAttachment): Promise<ParkedPayload> {
  const preview = await store.preview(chip);
  const id = await store.write(chip.data);
  return { id, length: chip.data.length, preview };
}

function descriptorOf(chip: ComposerAttachment, parked: ParkedPayload): ComposerAttachment {
  // The digest keeps the data it was computed for; the chip works it out again once read back.
  const { contentDigest: _digest, ...rest } = chip;
  return { ...rest, data: '', parked };
}

/** The chip's stored copy, confirmed present in the store now; else (never stored, or lost to a store cleared or
 *  evicted outside this window) a new copy written. */
async function storedCopy(store: ParkedPayloadStore, chip: ComposerAttachment): Promise<ParkedPayload> {
  const known = chip.parked;
  if (known && storedPayloads.has(known.id)) {
    if (await store.has(known.id)) return known;
    storedPayloads.delete(known.id);
  }
  return writeParkedPayload(store, chip);
}

/** Swaps each chip of `chips` that holds its payload for its descriptor once the store has confirmed, in this park, that
 *  the payload is stored, while `chips` is still held (`held`) and the chip unchanged. A failed write or check leaves the
 *  payload where it is. */
function parkPayloads(chips: ComposerAttachment[], held: () => boolean, swapped: () => void = () => {}): void {
  const store = parkedPayloads;
  if (!store) return;
  chips.forEach((chip, index) => {
    if (!chip.data) return;
    void storedCopy(store, chip).then(
      (parked) => {
        if (held() && chips[index] === chip) {
          storedPayloads.add(parked.id);
          chips[index] = descriptorOf(chip, parked);
          swapped();
        } else if (parked !== chip.parked) {
          // No chip ever named this copy: the chip left before its write landed, and holds its bytes.
          void store.remove(parked.id).catch(() => undefined);
        }
      },
      () => undefined
    );
  });
}

/** The payload of a parked chip, read back from the store; one read serves every caller while it runs. */
export function readParkedPayload(id: string): Promise<string> {
  let read = payloadReads.get(id);
  if (!read) {
    read = parkedPayloads ? parkedPayloads.read(id) : Promise.reject(new Error('No parked attachment store.'));
    payloadReads.set(id, read);
    void read.then(
      () => payloadReads.delete(id),
      () => payloadReads.delete(id)
    );
  }
  return read;
}

/** Payload characters parked chips keep in memory: those not written to the store (yet). */
export function parkedPayloadChars(): number {
  let total = 0;
  const count = (chips: readonly ComposerAttachment[]) => {
    for (const chip of chips) total += chip.data.length;
  };
  for (const chips of composerAttachmentsByScope.values()) count(chips);
  for (const recovery of composerSubmissionRecoveries.values()) if (recovery.rejected) count(recovery.attachments);
  return total;
}

export function retainComposerSubmissionRecovery(recovery: ComposerSubmissionRecovery, sessionId?: string): void {
  const previous = composerSubmissionRecoveries.get(recovery.id);
  composerSubmissionRecoveries.set(recovery.id, {
    ...recovery,
    sessionId,
    attachments: [...recovery.attachments],
    rejected: false,
    sequence: ++recoverySequence,
  });
  if (previous) discardReplacedPayloads(previous.attachments, recovery.attachments);
}

export function trackSendingPrompt(message: SubmittedMessage, result: Promise<unknown>): void {
  const recovery = composerSubmissionRecoveries.get(message.options.id);
  if (recovery?.sessionId) recovery.sending = { ...message, result };
}

/** The sends a pane shows until the core answers them; one behind a running turn stands in the core's queue. */
export function sendingPromptsFor(sessionId: string) {
  return [...composerSubmissionRecoveries.values()].flatMap((entry) =>
    entry.sessionId === sessionId && entry.sending && !entry.sending.prompt.queuedBehindTurn ? [entry.sending] : []
  );
}

/** Takes the sends of `sessionId` the core has not answered: the window the conversation moves to sends each again under its
 *  id, which the core runs once, and hears the answer. */
export function takeSendingSubmissions(sessionId: string): SendingSubmission[] {
  return [...composerSubmissionRecoveries.values()].flatMap(({ id, text, attachments, beside, sending, ...entry }) => {
    if (entry.sessionId !== sessionId || !sending) return [];
    composerSubmissionRecoveries.delete(id);
    const { prompt, content, options } = sending;
    return [{ id, text, attachments, beside, prompt, content, options }];
  });
}

/** Whether a composer waits for the answer to this submission and takes it back when it is refused. */
export const submissionHasComposer = (id: string): boolean => composerSubmissionRecoveries.has(id);

/** A refused submission waits for its conversation to be shown again: its payloads go to the store meanwhile. */
export function rejectComposerSubmissionRecovery(id: string, resumed = false): boolean {
  const recovery = composerSubmissionRecoveries.get(id);
  if (!recovery || recovery.rejected || Boolean(recovery.resumed) !== resumed) return false;
  delete recovery.sending;
  recovery.rejected = true;
  parkPayloads(recovery.attachments, () => composerSubmissionRecoveries.get(id) === recovery);
  for (const listener of refusalListeners) listener(recovery.scope);
  return true;
}

/** The submission was acknowledged (or a Stop took it, whose hand-back carries the content): its attachments' stored
 *  copies go. */
export function resolveComposerSubmissionRecovery(id: string): void {
  const recovery = composerSubmissionRecoveries.get(id);
  composerSubmissionRecoveries.delete(id);
  if (recovery) discardParkedPayloads(recovery.attachments);
}

export function takeRejectedComposerSubmissionRecoveries(scope: string): ComposerSubmissionRecovery[] {
  return takeRecoveries((recovery) => recovery.scope === scope && !lentComposerScopes.has(recovery.sessionId ?? ''));
}

/** The refused submissions of `sessionId` nobody has taken back yet, for the window the conversation moves to. */
export function takeRejectedSessionRecoveries(sessionId: string): ComposerSubmissionRecovery[] {
  return takeRecoveries((recovery) => recovery.sessionId === sessionId);
}

function takeRecoveries(taken: (recovery: StoredComposerSubmissionRecovery) => boolean): ComposerSubmissionRecovery[] {
  const recoveries = [...composerSubmissionRecoveries.values()]
    .filter((recovery) => recovery.rejected && taken(recovery))
    .sort((left, right) => left.sequence - right.sequence);
  for (const recovery of recoveries) composerSubmissionRecoveries.delete(recovery.id);
  return recoveries.map(({ id, scope: recoveryScope, text, attachments }) => ({
    id,
    scope: recoveryScope,
    text,
    attachments: [...attachments],
  }));
}

/** A composer identity that belongs to a freshly opened New Task pane.
 *  Pressing New task mints a distinct draft identity, and a fresh draft
 *  ALWAYS opens clean, never carrying the previous pane's text and
 *  attachments. */
export function composerScopeOpensFreshDraft(nextScope: string): boolean {
  return nextScope.startsWith('draft:');
}

/** In-flight text per composer identity. Switching tabs swaps the identity
 *  scope on ONE mounted composer, so the text typed in a tab is parked here
 *  and handed back when that tab is shown again. Empty text drops the entry. */
const composerDraftsByScope = new Map<string, string>();

const PERSISTED_DRAFTS_KEY = 'mixdog.composer-drafts';
const PERSISTED_DRAFTS_LIMIT = 50;
let persistedDraftsLoaded = false;
/** The key is every window's. One writes the drafts parked in it and takes away those it dropped; the ones it only read
 *  stay as the window that holds them left them. */
const parkedDraftScopes = new Set<string>();
const droppedDraftScopes = new Set<string>();
/** Conversations that stand in another window, each with the reading of its chips' payloads for that window: their unsent
 *  content is that window's, and nothing of it is kept, stored or sent here until it comes back. */
const lentComposerScopes = new Map<string, Promise<unknown>>();

function storedDrafts(): [string, string][] {
  const stored: unknown = JSON.parse(globalThis.localStorage?.getItem(PERSISTED_DRAFTS_KEY) ?? '[]');
  if (!Array.isArray(stored)) return [];
  return stored.filter(
    (entry): entry is [string, string] =>
      Array.isArray(entry) && typeof entry[0] === 'string' && typeof entry[1] === 'string'
  );
}

function loadPersistedDrafts(): void {
  if (persistedDraftsLoaded) return;
  persistedDraftsLoaded = true;
  try {
    for (const [scope, text] of storedDrafts()) {
      if (!composerDraftsByScope.has(scope)) composerDraftsByScope.set(scope, text);
    }
  } catch {
    /* unreadable storage: start with the in-memory stash only */
  }
}

/** Puts `drafts` in the place of the stored ones that are `replaced`, newest last. */
function writeStoredDrafts(replaced: (scope: string) => boolean, drafts: [string, string][]): void {
  let others: [string, string][] = [];
  try {
    others = storedDrafts().filter(([scope]) => !replaced(scope));
  } catch {
    /* unreadable storage holds nobody's draft */
  }
  globalThis.localStorage.setItem(
    PERSISTED_DRAFTS_KEY,
    JSON.stringify([...others, ...drafts].slice(-PERSISTED_DRAFTS_LIMIT))
  );
}

/** The text of a conversation whose window was closed: it stays lent until the conversation is opened again, and an app that
 *  ends before that has it in storage alone. */
export function storeLentDraft(scope: string, text: string): void {
  if (forgottenComposerScopes.has(scope)) return;
  try {
    writeStoredDrafts((other) => other === scope, text.trim() ? [[scope, text]] : []);
  } catch {
    /* storage full or blocked: it waits for as long as this window does */
  }
}

/** Writes this window's parked drafts to storage, newest last, bounded. False when some text could not be stored. */
export function persistComposerDrafts(): boolean {
  loadPersistedDrafts();
  const parkedDrafts = [...composerDraftsByScope].filter(([scope]) => parkedDraftScopes.has(scope));
  try {
    writeStoredDrafts((scope) => parkedDraftScopes.has(scope) || droppedDraftScopes.has(scope), parkedDrafts);
    droppedDraftScopes.clear();
    return true;
  } catch {
    /* storage full or blocked: the in-memory stash still serves tab switches */
    return parkedDrafts.length === 0;
  }
}

/** The conversation leaves for another window with its unsent content; `read` settles once its chips' payloads are read. */
export function lendComposerScope(scope: string, read: Promise<unknown> = Promise.resolve()): void {
  loadPersistedDrafts();
  lentComposerScopes.set(scope, read);
  composerDraftsByScope.delete(scope);
  parkedDraftScopes.delete(scope);
  droppedDraftScopes.delete(scope);
  discardParkedPayloads(dropParkedAttachments(scope) ?? []);
  dropParkedTags(scope);
}

/** `superseded`: the draft came back, and what a window stored of it before no longer stands. */
export function reclaimComposerScope(scope: string, superseded: boolean): void {
  loadPersistedDrafts();
  lentComposerScopes.delete(scope);
  if (!superseded) return;
  composerDraftsByScope.delete(scope);
  noteDraftDropped(scope);
}

export function composerScopeLent(scope: string): boolean {
  return lentComposerScopes.has(scope);
}

/** Scopes whose text changed in this window: what storage says of them later is older. */
const touchedDraftScopes = new Set<string>();
const lateDraftListeners = new Set<(scope: string, text: string) => void>();

/** Hears a draft that reached storage after this window had read it. */
export function subscribeLateDrafts(listener: (scope: string, text: string) => void): () => void {
  lateDraftListeners.add(listener);
  return () => lateDraftListeners.delete(listener);
}

export function noteDraftTyped(scope: string): void {
  touchedDraftScopes.add(scope);
}

function adoptLateDrafts(event: StorageEvent): void {
  if (event.key !== PERSISTED_DRAFTS_KEY || !persistedDraftsLoaded) return;
  let stored: [string, string][] = [];
  try {
    stored = storedDrafts();
  } catch {
    /* unreadable storage: nothing came late */
  }
  for (const [scope, text] of stored) {
    if (composerDraftsByScope.has(scope) || touchedDraftScopes.has(scope)) continue;
    if (lentComposerScopes.has(scope) || forgottenComposerScopes.has(scope)) continue;
    composerDraftsByScope.set(scope, text);
    for (const listener of lateDraftListeners) listener(scope, text);
  }
}

if (typeof window !== 'undefined') {
  // A mounted composer stores its text as the page goes; text parked by one since closed goes with none mounted.
  window.addEventListener('pagehide', persistComposerDrafts);
  // A page that replaces another can start before the one that goes has stored its drafts. Once this page has been left
  // itself, what comes is another open page's.
  window.addEventListener('storage', adoptLateDrafts);
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'hidden') window.removeEventListener('storage', adoptLateDrafts);
  });
}

const forgottenComposerScopes = new Set<string>();
const FORGOTTEN_SCOPES_LIMIT = 500;

export function stashComposerDraft(scope: string, text: string): void {
  loadPersistedDrafts();
  if (lentComposerScopes.has(scope)) return;
  const held = composerDraftsByScope.delete(scope);
  if (!forgottenComposerScopes.has(scope) && text.trim()) {
    composerDraftsByScope.set(scope, text);
    parkedDraftScopes.add(scope);
    droppedDraftScopes.delete(scope);
  } else if (held) noteDraftDropped(scope);
}

function noteDraftDropped(scope: string): void {
  parkedDraftScopes.delete(scope);
  droppedDraftScopes.add(scope);
  touchedDraftScopes.add(scope);
}

/** A composer opens with it. One lent to a window that ended without giving it back is read from storage again, where
 *  that window left it. */
export function stashedComposerDraft(scope: string): string {
  loadPersistedDrafts();
  if (lentComposerScopes.delete(scope)) {
    try {
      const stored = storedDrafts().find((entry) => entry[0] === scope);
      if (stored) composerDraftsByScope.set(scope, stored[1]);
    } catch {
      /* unreadable storage: nothing came back */
    }
  }
  return composerDraftsByScope.get(scope) ?? '';
}

/** Text that was sent or cleared, or that a draft held when it became a session,
 *  stays parked nowhere. Storage is rewritten now: a restart may come before any hide. */
export function dropComposerDraft(scope: string): void {
  loadPersistedDrafts();
  if (!composerDraftsByScope.delete(scope)) return;
  noteDraftDropped(scope);
  persistComposerDrafts();
}

const composerAttachmentsByScope = new Map<string, ComposerAttachment[]>();
const composerAttachmentCharsByScope = new Map<string, number>();
let parkedAttachmentChars = 0;

function measureComposerAttachments(scope: string, attachments: readonly ComposerAttachment[]): number {
  let total = scope.length;
  for (const attachment of attachments) {
    const parked = attachment.parked;
    total +=
      attachment.data.length +
      attachment.name.length +
      attachment.mimeType.length +
      (attachment.token?.length ?? 0) +
      (attachment.metadataText?.length ?? 0) +
      (attachment.sourcePath?.length ?? 0) +
      (attachment.originalRef?.length ?? 0) +
      (attachment.originalMimeType?.length ?? 0) +
      (parked ? parked.id.length + parked.preview.chars : 0);
  }
  return total;
}

function measureParkedAttachments(scope: string, attachments: readonly ComposerAttachment[]): void {
  const chars = measureComposerAttachments(scope, attachments);
  parkedAttachmentChars += chars - (composerAttachmentCharsByScope.get(scope) ?? 0);
  composerAttachmentCharsByScope.set(scope, chars);
}

function dropParkedAttachments(scope: string): ComposerAttachment[] | undefined {
  const parked = composerAttachmentsByScope.get(scope);
  const chars = composerAttachmentCharsByScope.get(scope) ?? 0;
  composerAttachmentCharsByScope.delete(scope);
  parkedAttachmentChars -= chars;
  composerAttachmentsByScope.delete(scope);
  return parked;
}

// Never trimmed: an unsent chip is the user's input. Its payload leaves memory by being written to the store.
registerBudgetedCache({
  name: 'composer-parked-attachments',
  chars: () => parkedAttachmentChars,
  pinned: () => parkedAttachmentChars,
  trim: () => {},
});

export function stashComposerAttachments(scope: string, attachments: readonly ComposerAttachment[]): void {
  const lending = lentComposerScopes.get(scope);
  if (lending) {
    void lending.then(() => discardParkedPayloads(attachments));
    return;
  }
  const previous = dropParkedAttachments(scope) ?? [];
  if (forgottenComposerScopes.has(scope)) {
    discardParkedPayloads(attachments);
  } else if (attachments.length) {
    const copy = [...attachments];
    composerAttachmentsByScope.set(scope, copy);
    parkPayloads(
      copy,
      () => composerAttachmentsByScope.get(scope) === copy,
      () => measureParkedAttachments(scope, copy)
    );
    measureParkedAttachments(scope, copy);
    enforceRendererCacheBudget();
  }
  // Chips the scope parked before that it no longer parks are gone from the draft.
  discardReplacedPayloads(previous, forgottenComposerScopes.has(scope) ? [] : attachments);
}

/** Hands the parked chips back once; the live composer owns them again. A chip whose payload is in the store comes back
 *  as its descriptor (`parked`, empty `data`), and the composer reads the payload back. */
export function takeStashedComposerAttachments(scope: string): ComposerAttachment[] {
  return [...(dropParkedAttachments(scope) ?? [])];
}

/** Room members tagged with `@` per composer identity, parked the same way
 *  so returning to an agent room keeps who answers the unsent message. */
const composerTagsByScope = new Map<string, string[]>();
const composerTagCharsByScope = new Map<string, number>();
let parkedTagChars = 0;

function measureComposerTags(scope: string, memberIds: readonly string[]): number {
  let total = scope.length;
  for (const id of memberIds) total += id.length;
  return total;
}

function dropParkedTags(scope: string): void {
  const chars = composerTagCharsByScope.get(scope) ?? 0;
  composerTagCharsByScope.delete(scope);
  parkedTagChars -= chars;
  composerTagsByScope.delete(scope);
}

registerBudgetedCache({
  name: 'composer-parked-tags',
  chars: () => parkedTagChars,
  pinned: () => parkedTagChars,
  trim: () => {},
});

export function stashComposerTags(scope: string, memberIds: readonly string[]): void {
  dropParkedTags(scope);
  if (!memberIds.length || forgottenComposerScopes.has(scope) || lentComposerScopes.has(scope)) return;
  const copy = [...memberIds];
  const chars = measureComposerTags(scope, copy);
  composerTagsByScope.set(scope, copy);
  composerTagCharsByScope.set(scope, chars);
  parkedTagChars += chars;
  enforceRendererCacheBudget();
}

/** The prompt hand-backs each session's composer applied, by session id, one id per source because their lifetimes differ:
 *  `offer` is the session state's offer last seen as applied (the state's one current offer, all it can replay on a revisit
 *  or reconnect; the next offer replaces it), `reply` the id last applied from a Stop reply (the next reply replaces it).
 *  An id equal to either was applied. The session's deletion drops both (forgetComposerScope). */
export const appliedPromptRestores = new Map<string, { offer?: string; reply?: string }>();
const appliedPromptRestoreSubmissionIds = new WeakMap<
  typeof appliedPromptRestores,
  Map<string, { offer?: string[]; reply?: string[] }>
>();

/** Records which local submission ids backed an applied restore so its dedup entry leaves once none of those ids remain in `ownSubmissionIds`. */
export function noteAppliedPromptRestoreIds(
  sessionId: string,
  slot: 'offer' | 'reply',
  ids: readonly string[],
  applied: typeof appliedPromptRestores = appliedPromptRestores
): void {
  if (!ids.length) return;
  let bySession = appliedPromptRestoreSubmissionIds.get(applied);
  if (!bySession) {
    bySession = new Map();
    appliedPromptRestoreSubmissionIds.set(applied, bySession);
  }
  const current = bySession.get(sessionId) ?? {};
  bySession.set(sessionId, { ...current, [slot]: [...ids] });
}

function pruneAppliedPromptRestores(): void {
  const bySession = appliedPromptRestoreSubmissionIds.get(appliedPromptRestores);
  if (!bySession?.size) return;
  for (const [sessionId, tracked] of [...bySession]) {
    const entry = appliedPromptRestores.get(sessionId);
    if (!entry) {
      bySession.delete(sessionId);
      continue;
    }
    const nextEntry = { ...entry };
    const nextTracked = { ...tracked };
    let changed = false;
    for (const slot of ['offer', 'reply'] as const) {
      if (!tracked[slot] || tracked[slot].some(wasSubmittedHere)) continue;
      delete nextEntry[slot];
      delete nextTracked[slot];
      changed = true;
    }
    if (!changed) continue;
    if (!nextEntry.offer && !nextEntry.reply) {
      appliedPromptRestores.delete(sessionId);
      bySession.delete(sessionId);
    } else {
      appliedPromptRestores.set(sessionId, nextEntry);
      if (!nextTracked.offer && !nextTracked.reply) bySession.delete(sessionId);
      else bySession.set(sessionId, nextTracked);
    }
  }
}

/** A conversation whose deletion the host CONFIRMED never comes back: drop
 *  everything parked for it. Call it only from the delete action — a session
 *  merely missing from a catalog push may reappear with its parked content. */
export function forgetComposerScope(scope: string): void {
  if (!scope) return;
  loadPersistedDrafts();
  const lent = lentComposerScopes.delete(scope);
  if (composerDraftsByScope.delete(scope) || lent) noteDraftDropped(scope);
  forgetReplyQuotes(scope);
  discardParkedPayloads(dropParkedAttachments(scope) ?? []);
  // A send can outlive both its session and the cached draft-to-transcript namespace.
  const recoveryScopes = new Set([scope, transcriptRowNamespace(scope)]);
  for (const [id, recovery] of composerSubmissionRecoveries) {
    if (recovery.sessionId === scope || recoveryScopes.has(recovery.scope)) resolveComposerSubmissionRecovery(id);
  }
  dropParkedTags(scope);
  appliedPromptRestores.delete(scope);
  appliedPromptRestoreSubmissionIds.get(appliedPromptRestores)?.delete(scope);
  forgottenComposerScopes.add(scope);
  if (forgottenComposerScopes.size > FORGOTTEN_SCOPES_LIMIT) {
    forgottenComposerScopes.delete(forgottenComposerScopes.values().next().value as string);
  }
}

export function takeStashedComposerTags(scope: string): string[] {
  const parked = composerTagsByScope.get(scope) ?? [];
  dropParkedTags(scope);
  return parked;
}

/** Mounted composers that hold text or attachments, by identity. With the
 *  stashes above it answers whether a New Task tab is still untouched. */
const composerScopesWithContent = new Set<string>();

export function noteComposerContent(scope: string, hasContent: boolean): void {
  if (hasContent) composerScopesWithContent.add(scope);
  else composerScopesWithContent.delete(scope);
}

export function composerScopeHasContent(scope: string): boolean {
  return (
    composerScopesWithContent.has(scope) ||
    (!lentComposerScopes.has(scope) && Boolean(stashedComposerDraft(scope).trim())) ||
    composerAttachmentsByScope.has(scope)
  );
}

// The rest of a draft is in memory alone on the remote surface.
holdsUnsentInput(
  () => composerAttachmentsByScope.size > 0 || composerTagsByScope.size > 0 || composerSubmissionRecoveries.size > 0
);
// Text is stored as the page goes, unless storage refuses it. A mounted composer's own is asked of that composer, as are
// the attachments that share its entry.
holdsUnsentInput(() => !persistComposerDrafts());
holdsKeptInput(() => composerScopesWithContent.size > 0);

export function composerDraftAfterScopeChange({
  currentDraft,
  liveDomDraft,
  typingLive,
  stashedDraft = '',
  sameConversation = false,
}: {
  currentDraft: string;
  liveDomDraft: string;
  typingLive: boolean;
  /** Text the target tab parked when the user left it; it wins because the
   *  user is RETURNING to that tab, not opening a new one. */
  stashedDraft?: string;
  /** The identity moved within one conversation: a New Task draft became its
   *  session. Any other move opens another conversation, which never shows
   *  the text of the one left, focused, typed live or loaded or not. */
  sameConversation?: boolean;
}): string {
  if (stashedDraft.trim()) return stashedDraft;
  if (!sameConversation) return '';
  return typingLive ? liveDomDraft : currentDraft;
}

const promotedDraftSessions = new Map<string, string>();
// The same record, kept for the side docks: the composer spends its own.
const draftSessions = new Map<string, string>();
const PROMOTED_DRAFT_LIMIT = 64;

function remember(record: Map<string, string>, scope: string, sessionId: string): void {
  record.delete(scope);
  record.set(scope, sessionId);
  if (record.size > PROMOTED_DRAFT_LIMIT) record.delete(record.keys().next().value as string);
}

export function noteDraftPromotion(draftId: string, sessionId: string): void {
  if (!sessionId) return;
  const scope = `draft:${draftId || 'default'}`;
  dropComposerDraft(scope);
  remember(promotedDraftSessions, scope, sessionId);
  remember(draftSessions, scope, sessionId);
}

/** The session the draft `scope` (`draft:<id>`) became on its first message; '' for none. */
export function sessionOfPromotedDraft(scope: string): string {
  return draftSessions.get(scope) ?? '';
}

/** The promotions one pass over the side docks reads (draft scope to session). A promotion has landed once the
 *  draft's tab is gone and its session's tab stands (`tabbed`): it ends with this reading, so a draft opened later
 *  under the same scope is not that session's. */
export function takeLandedDraftPromotions(tabbed: (owner: string) => boolean): ReadonlyMap<string, string> {
  const read = new Map(draftSessions);
  for (const [scope, sessionId] of read) {
    if (!tabbed(scope) && tabbed(sessionId)) draftSessions.delete(scope);
  }
  return read;
}

/** Whether `nextScope` is the session `previousScope`'s draft became, until `takeDraftPromotion` spends that. */
export function isDraftPromotion(previousScope: string, nextScope: string): boolean {
  return promotedDraftSessions.get(previousScope) === nextScope;
}

/** Whether `nextScope` is the session `previousScope`'s draft became. The
 *  record is spent on the match, so a revisited draft cannot reuse it. */
export function takeDraftPromotion(previousScope: string, nextScope: string): boolean {
  if (!isDraftPromotion(previousScope, nextScope)) return false;
  promotedDraftSessions.delete(previousScope);
  return true;
}

/** Whether the chips on screen stay with the composer across a scope change.
 *  Like the in-flight text, chips parked by the target tab win and a fresh New
 *  Task opens clean. Unlike the text, focus is no signal: a tab switch from a
 *  focused composer must park them, so only the session a draft was promoted
 *  into (`promotingDraft`, see takeDraftPromotion) takes its chips along. */
export function composerAttachmentsCarryOver({
  freshDraft,
  promotingDraft,
  parkedCount,
}: {
  freshDraft: boolean;
  promotingDraft: boolean;
  parkedCount: number;
}): boolean {
  return parkedCount === 0 && !freshDraft && promotingDraft;
}

// Submissions THIS device minted. Another device cancelling a turn hands the
// prompt back through the session state; only the device that sent it applies it.
const ownSubmissionIds = new Set<string>();
const OWN_SUBMISSION_LIMIT = 128;

export function nextComposerSubmissionId(): string {
  const uuid = globalThis.crypto?.randomUUID?.();
  const id = `desktop-submit-${uuid || `${Date.now()}-${++submissionSequence}`}`;
  ownSubmissionIds.add(id);
  if (ownSubmissionIds.size > OWN_SUBMISSION_LIMIT) {
    ownSubmissionIds.delete(ownSubmissionIds.values().next().value as string);
    pruneAppliedPromptRestores();
  }
  return id;
}

export function wasSubmittedHere(id: string): boolean {
  return ownSubmissionIds.has(id);
}

/** The ids minted here, for the window a conversation moves to: a prompt handed back is applied by who sent it. */
export function ownSubmissionIdsNow(): string[] {
  return [...ownSubmissionIds];
}

export function adoptSubmissionIds(ids: readonly string[]): void {
  for (const id of ids) ownSubmissionIds.add(id);
  while (ownSubmissionIds.size > OWN_SUBMISSION_LIMIT) {
    ownSubmissionIds.delete(ownSubmissionIds.values().next().value as string);
  }
}

/** Prompt text handed back to the composer of the device that sent it: it is
 *  placed beside whatever is already typed there, never replacing it. */
export function draftWithRestoredPrompt(current: string, restored: string): string {
  return [withoutIslandGitRequests(restored), current].filter(Boolean).join('\n');
}

/** The chip with the SHA-256 of its data started: the same chip when its
 *  digest is already for this data, so a digest is worked out once per chip
 *  (copies made by renumbering or folding keep it). */
export function withContentDigest(attachment: ComposerAttachment): ComposerAttachment {
  if (attachment.contentDigest?.of === attachment.data) return attachment;
  return { ...attachment, contentDigest: { of: attachment.data, sha256: sha256Hex(attachment.data) } };
}

function contentDigest(attachment: ComposerAttachment): Promise<string> {
  return attachment.contentDigest?.of === attachment.data
    ? attachment.contentDigest.sha256
    : sha256Hex(attachment.data);
}

/**
 * Identity of a send's content for "Send again": the same message resent
 * keeps its submission id, so a send that failed ambiguously (it may have
 * arrived) is never posted twice, and a changed one never takes the old id.
 * Chip ids are not part of it — a restored chip may be renumbered — so each
 * attachment token in the text stands as its place in the attachment list,
 * and each attachment as what it holds: its SHA-256 and length (awaited when
 * the chip's digest is still being worked out).
 */
export async function submissionRetryKey(
  texts: readonly string[],
  attachments: readonly ComposerAttachment[]
): Promise<string> {
  return retryKeyOf(texts, attachments, await Promise.all(attachments.map(contentDigest)));
}

/** `submissionRetryKey` of a send without attachments: it waits on no digest, so it is known at once. */
export function textRetryKey(texts: readonly string[]): string {
  return retryKeyOf(texts, [], []);
}

function retryKeyOf(
  texts: readonly string[],
  attachments: readonly ComposerAttachment[],
  digests: readonly string[]
): string {
  const places = new Map<string, number>();
  attachments.forEach((attachment, place) => {
    if (attachment.token && !places.has(attachment.token)) places.set(attachment.token, place);
  });
  const pattern = places.size
    ? new RegExp([...places.keys()].map((token) => token.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('|'), 'g')
    : null;
  return JSON.stringify([
    pattern ? texts.map((text) => text.replace(pattern, (token) => `\u0000${places.get(token)}\u0000`)) : texts,
    attachments.map((attachment, place) => [
      attachment.kind,
      attachment.name,
      attachment.mimeType,
      attachment.source ?? '',
      attachment.metadataText ?? '',
      attachment.data.length,
      digests[place],
    ]),
  ]);
}

export function insertComposerToken(
  current: string,
  rawStart: number | undefined,
  rawEnd: number | undefined,
  token: string
): { next: string; caret: number } {
  const start = Math.max(0, Math.min(rawStart ?? current.length, current.length));
  const end = Math.max(start, Math.min(rawEnd ?? start, current.length));
  const before = current.slice(0, start);
  const after = current.slice(end);
  const leading = before && !/\s$/.test(before) ? ' ' : '';
  const trailing = ' ';
  const inserted = `${leading}${token}${trailing}`;
  return {
    next: `${before}${inserted}${after}`,
    caret: before.length + inserted.length,
  };
}
