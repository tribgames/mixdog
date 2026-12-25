// Passages of a reply the user picked to answer: kept per session beside the
// composer until its next message carries them, as leading `> ` lines.
import { useSyncExternalStore } from 'react';
import { isPhoneSurfaceMarked } from './mobile-surface';
import { holdsUnsentInput } from './unsent-input';

export const MAX_REPLY_QUOTES = 8;

const NONE: readonly string[] = [];
const quotes = new Map<string, readonly string[]>();
/** What the card shows for the passages of a list that are Markdown. Kept by the list itself: the one a message carries
 *  brings them back when it was not sent. */
const cardWords = new WeakMap<readonly string[], ReadonlyMap<string, string>>();
const listeners = new Set<() => void>();
holdsUnsentInput(() => quotes.size > 0);

function publish(sessionId: string, next: readonly string[], words = cardWords.get(replyQuotesFor(sessionId))): void {
  if (next.length) {
    quotes.set(sessionId, next);
    if (words) cardWords.set(next, words);
  } else quotes.delete(sessionId);
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export function replyQuotesFor(sessionId: string | undefined): readonly string[] {
  return (sessionId && quotes.get(sessionId)) || NONE;
}

export function useReplyQuotes(sessionId: string | undefined): readonly string[] {
  return useSyncExternalStore(
    subscribe,
    () => replyQuotesFor(sessionId),
    () => NONE
  );
}

/** A held passage as its card reads: plain words for Markdown, else as picked. */
export function quoteCardText(held: readonly string[], passage: string): string {
  return cardWords.get(held)?.get(passage) || passage;
}

/** Whether the session's next message takes no more passages; its readers render again only as that changes. */
export function useReplyQuotesFull(sessionId: string | undefined): boolean {
  return useSyncExternalStore(
    subscribe,
    () => replyQuotesFor(sessionId).length >= MAX_REPLY_QUOTES,
    () => false
  );
}

/** Blank lines inside a quote would end its `> ` run, so a passage is kept as its non-empty lines (code keeps its indent). */
export function quotedPassage(text: string): string {
  return text
    .split('\n')
    .map((line) => line.trimEnd())
    .filter(Boolean)
    .join('\n')
    .trimStart();
}

/** Adds a passage; one already held is not added twice. False: nothing to add, or the list is full. `words`: the text of
 *  a passage that is Markdown, for its card alone. */
export function addReplyQuote(sessionId: string, text: string, words?: string): boolean {
  const passage = quotedPassage(text);
  const held = replyQuotesFor(sessionId);
  if (!passage || held.length >= MAX_REPLY_QUOTES) return false;
  if (held.includes(passage)) return true;
  const shown = cardWords.get(held);
  publish(
    sessionId,
    [...held, passage],
    words === undefined ? shown : new Map([...(shown ?? []), [passage, quotedPassage(words)]])
  );
  return true;
}

/** Typing goes on in the composer a passage was just quoted into. */
export function focusQuotedComposer(sessionId: string): void {
  // The phone's keyboard stays down: more passages may follow before the reply is typed.
  if (isPhoneSurfaceMarked()) return;
  document
    .querySelector<HTMLTextAreaElement>(`form.composer[data-composer-session-id="${CSS.escape(sessionId)}"] textarea`)
    ?.focus();
}

export function removeReplyQuote(sessionId: string, index: number): void {
  publish(
    sessionId,
    replyQuotesFor(sessionId).filter((_, at) => at !== index)
  );
}

/** Drops the passages a message carries as it leaves the composer; one added afterwards stays. */
export function consumeReplyQuotes(sessionId: string, sent: readonly string[]): void {
  publish(
    sessionId,
    replyQuotesFor(sessionId).filter((passage) => !sent.includes(passage))
  );
}

/** Puts back the passages of a message that was not sent, ahead of any added since. */
export function restoreReplyQuotes(sessionId: string, unsent: readonly string[]): void {
  const held = replyQuotesFor(sessionId);
  publish(
    sessionId,
    [...unsent.filter((passage) => !held.includes(passage)), ...held],
    new Map([...(cardWords.get(unsent) ?? []), ...(cardWords.get(held) ?? [])])
  );
}

/** The passages held for the session with what their cards show, for the window it moves to. */
export function heldReplyQuotes(sessionId: string): { passages: readonly string[]; words: [string, string][] } {
  const passages = replyQuotesFor(sessionId);
  return { passages, words: [...(cardWords.get(passages) ?? [])] };
}

export function adoptReplyQuotes(sessionId: string, held: ReturnType<typeof heldReplyQuotes>): void {
  publish(sessionId, held.passages, new Map(held.words));
}

export function forgetReplyQuotes(sessionId: string): void {
  if (quotes.has(sessionId)) publish(sessionId, NONE);
}

export function resetReplyQuotes(): void {
  quotes.clear();
  for (const listener of listeners) listener();
}

const quoteLines = (passage: string): string =>
  passage
    .split('\n')
    .map((line) => `> ${line}`)
    .join('\n');

/** The draft as it is sent: each passage as a `> ` block, then the typed text. */
export function draftWithReplyQuotes(passages: readonly string[], draft: string): string {
  if (!passages.length) return draft;
  return [...passages.map(quoteLines), draft.trim()].filter(Boolean).join('\n\n');
}

/** A sent message's leading `> ` blocks and the text after them. */
export function splitLeadingQuotes(text: string): { quotes: string[]; rest: string } {
  const lines = text.split('\n');
  const found: string[] = [];
  let at = 0;
  while (at < lines.length) {
    const block: string[] = [];
    while (at < lines.length && /^>\s?/.test(lines[at])) {
      block.push(lines[at].replace(/^>\s?/, ''));
      at += 1;
    }
    if (!block.length) break;
    found.push(block.join('\n'));
    while (at < lines.length && !lines[at].trim()) at += 1;
  }
  return { quotes: found, rest: lines.slice(at).join('\n') };
}

/** A side chat asked from a picked passage; the session's composer owns the card that answers it. */
export type SideChatRequest = { sessionId: string; question: string; quote: string };

const sideChatListeners = new Set<(request: SideChatRequest) => void>();

export function requestSideChat(request: SideChatRequest): void {
  for (const listener of sideChatListeners) listener(request);
}

export function onSideChatRequest(listener: (request: SideChatRequest) => void): () => void {
  sideChatListeners.add(listener);
  return () => sideChatListeners.delete(listener);
}

/** Where the menu sits for a selection's line boxes: centred over the first one, or under the last one when `below`
 *  (a phone draws its own copy menu above the selection), kept inside the viewport. */
export function selectionMenuPosition(
  rects: readonly { left: number; right: number; top: number; bottom: number }[],
  menu: { width: number; height: number },
  viewport: { width: number; height: number },
  below: boolean
): { left: number; top: number } {
  const gap = 8;
  const box = below ? rects[rects.length - 1] : rects[0];
  const centre = (box.left + box.right) / 2;
  const left = Math.max(gap, Math.min(centre - menu.width / 2, viewport.width - menu.width - gap));
  const above = box.top - menu.height - gap;
  const under = box.bottom + gap;
  const fitsUnder = under + menu.height <= viewport.height - gap;
  if (below) return { left, top: fitsUnder ? under : Math.max(gap, above) };
  return { left, top: above >= gap ? above : Math.min(under, viewport.height - menu.height - gap) };
}
