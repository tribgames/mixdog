// A conversation's unsent message as it moves between windows: the text with the caret, the chips with their payloads,
// the tagged members, and the id a send that may have landed went out under.
import { type RefObject, useLayoutEffect, useRef } from 'react';
import {
  composerScopeLent,
  discardParkedPayloads,
  lendComposerScope,
  readParkedPayload,
  reclaimComposerScope,
  stashComposerAttachments,
  stashComposerDraft,
  stashComposerTags,
  stashedComposerDraft,
  takeStashedComposerAttachments,
  takeStashedComposerTags,
} from './composer-draft';
import { type ComposerAttachment, attachmentUnread } from './composer-support';

type SubmissionRetry = { key: string; id: string };

interface LiveComposer {
  text: string;
  attachments: readonly ComposerAttachment[];
  tags: readonly string[];
  retry: SubmissionRetry | null;
}

export interface ComposerHandover extends LiveComposer {
  caret: { start: number; end: number; focused: boolean } | null;
}

const composers = new Map<string, () => LiveComposer & Pick<ComposerHandover, 'caret'>>();
/** What a composer takes once it is mounted: its text and chips wait in the drafts' own stash. */
const arrivals = new Map<string, Pick<ComposerHandover, 'caret' | 'retry'>>();

export function useComposerHandover(
  scope: string,
  textarea: RefObject<HTMLTextAreaElement | null>,
  composer: { read(): LiveComposer; takeRetry(retry: SubmissionRetry): void }
): void {
  const latest = useRef(composer);
  latest.current = composer;
  useLayoutEffect(() => {
    const answer = () => {
      const field = textarea.current;
      const caret = field && {
        start: field.selectionStart,
        end: field.selectionEnd,
        focused: field.ownerDocument.activeElement === field,
      };
      return { ...latest.current.read(), caret };
    };
    composers.set(scope, answer);
    const arrival = arrivals.get(scope);
    if (arrival) {
      arrivals.delete(scope);
      if (arrival.retry) latest.current.takeRetry(arrival.retry);
      if (arrival.caret) {
        textarea.current?.setSelectionRange(arrival.caret.start, arrival.caret.end);
        if (arrival.caret.focused) textarea.current?.focus({ preventScroll: true });
      }
    }
    return () => {
      if (composers.get(scope) === answer) composers.delete(scope);
    };
  }, [scope, textarea]);
}

/** The chip as data alone, once what it still waits for is in; null for one whose payload is lost. */
export async function carriedChip(chip: ComposerAttachment): Promise<ComposerAttachment | null> {
  const { pendingOriginal, pendingPageCount, contentDigest: _digest, parked, ...rest } = chip;
  try {
    const data = attachmentUnread(chip) && parked ? await readParkedPayload(parked.id) : chip.data;
    const { error: _error, ...original } = (await pendingOriginal?.catch(() => null)) ?? {};
    const pageCount = await pendingPageCount?.catch(() => undefined);
    return { ...rest, data, ...original, ...(pageCount === undefined ? {} : { pageCount }) };
  } catch {
    return null;
  }
}

const isChip = (chip: ComposerAttachment | null): chip is ComposerAttachment => chip !== null;

/** Takes the unsent message out of this window: from now until it is given back nothing here keeps, stores or sends it. */
export function lendComposer(scope: string): Promise<ComposerHandover> {
  const mounted = composers.get(scope)?.();
  const held = mounted ?? {
    text: stashedComposerDraft(scope),
    attachments: takeStashedComposerAttachments(scope),
    tags: takeStashedComposerTags(scope),
    ...(arrivals.get(scope) ?? { caret: null, retry: null }),
  };
  arrivals.delete(scope);
  const chips = Promise.all(held.attachments.map(carriedChip));
  lendComposerScope(scope, chips);
  return chips.then((carried) => {
    if (!mounted) discardParkedPayloads(held.attachments);
    return { ...held, attachments: carried.filter(isChip) };
  });
}

/** The unsent message is this window's again. A composer that stood here all along never lost it. */
export function returnComposer(scope: string, message: ComposerHandover | undefined): void {
  const stayed = composers.has(scope) && composerScopeLent(scope);
  if (!message) {
    // Its window ended without giving it back: the next composer reads what that window stored.
    if (stayed) reclaimComposerScope(scope, false);
    return;
  }
  reclaimComposerScope(scope, true);
  if (stayed) return;
  stashComposerDraft(scope, message.text);
  stashComposerAttachments(scope, message.attachments);
  stashComposerTags(scope, message.tags);
  arrivals.set(scope, { caret: message.caret, retry: message.retry });
}
