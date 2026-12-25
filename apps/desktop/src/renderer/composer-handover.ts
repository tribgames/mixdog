// A conversation's unsent message as it moves between windows: the text with the caret, the chips with their payloads,
// the tagged members, and the id a send that may have landed went out under.
import { type RefObject, useEffect, useLayoutEffect, useRef } from 'react';
import { base64Payload, originalFileOf, pendingOriginalOf, pendingPageCountOf } from './composer-attachments';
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
import type { UnlandedInput } from './use-composer-attachments';

type CarriedFile = { name: string; type: string; data: string };
/** What was given to the composer and is no chip yet: it is read where it arrives. */
type CarriedLoads = { files: CarriedFile[]; paths: string[] };
type CarriedChip = Omit<ComposerAttachment, 'pendingOriginal' | 'pendingPageCount' | 'contentDigest'> & {
  /** Its original, still on its way to the core. */
  original?: CarriedFile;
  /** Its pages were not counted yet. */
  countPages?: true;
};

type SubmissionRetry = { key: string; id: string };

interface LiveComposer {
  text: string;
  attachments: readonly ComposerAttachment[];
  tags: readonly string[];
  retry: SubmissionRetry | null;
}

type Caret = { start: number; end: number; focused: boolean };

export interface ComposerHandover extends Omit<LiveComposer, 'attachments'> {
  attachments: readonly CarriedChip[];
  loads: CarriedLoads;
  caret: Caret | null;
}

const composers = new Map<string, () => LiveComposer & { caret: Caret | null; unlanded: UnlandedInput[] }>();
/** What a composer takes once it is mounted: its text and chips wait in the drafts' own stash. */
const arrivals = new Map<string, Pick<ComposerHandover, 'caret' | 'retry'>>();
const arrivedLoads = new Map<string, CarriedLoads>();

export function useComposerHandover(
  scope: string,
  textarea: RefObject<HTMLTextAreaElement | null>,
  composer: {
    read(): LiveComposer;
    unlanded: RefObject<ReadonlySet<UnlandedInput>>;
    takeRetry(retry: SubmissionRetry): void;
    /** The composer takes no input now: loads that came along wait. */
    held: boolean;
    attachFiles(files: File[]): unknown;
    attachLocalPaths(paths: string[]): unknown;
  }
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
      return { ...latest.current.read(), caret, unlanded: [...latest.current.unlanded.current] };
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
  const { held } = composer;
  useEffect(() => {
    const loads = held ? undefined : arrivedLoads.get(scope);
    if (!loads) return;
    arrivedLoads.delete(scope);
    if (loads.files.length) void latest.current.attachFiles(loads.files.map(fileOf));
    if (loads.paths.length) void latest.current.attachLocalPaths(loads.paths);
  }, [scope, held]);
}

const carriedFile = async (file: File): Promise<CarriedFile> => ({
  name: file.name,
  type: file.type,
  data: await base64Payload(file, file.name),
});

function bytesOf(base64: string): Uint8Array<ArrayBuffer> {
  return Uint8Array.from(atob(base64), (char) => char.charCodeAt(0));
}

const fileOf = ({ name, type, data }: CarriedFile): File => new File([bytesOf(data)], name, { type });

/** A chip in place of what could not be read to be carried: it says so, and no message goes without it unnoticed. */
function lostChip(chip: Omit<CarriedChip, 'data'>): CarriedChip {
  const { meta = '', chars = 0, ...preview } = chip.parked?.preview ?? {};
  const id = `lost:${globalThis.crypto.randomUUID()}`;
  return { ...chip, data: '', parked: { id, length: 0, preview: { ...preview, meta, chars }, lost: true } };
}

/** The chip as data alone. What it still waits for (its original's upload, its page count) starts again where it arrives. */
export async function carriedChip(chip: ComposerAttachment): Promise<CarriedChip> {
  const { pendingOriginal, pendingPageCount, contentDigest: _digest, ...rest } = chip;
  const { parked, ...bare } = rest;
  if (parked?.lost) return rest;
  let data: string;
  try {
    data = attachmentUnread(chip) && parked ? await readParkedPayload(parked.id) : chip.data;
  } catch {
    return lostChip(rest);
  }
  const picked = pendingOriginal && originalFileOf(pendingOriginal);
  // The chip has its picture without it.
  const original = picked && (await carriedFile(picked).catch(() => undefined));
  return { ...bare, data, ...(original ? { original } : {}), ...(pendingPageCount ? { countPages: true } : {}) };
}

export function arrivedChip({ original, countPages, ...chip }: CarriedChip): ComposerAttachment {
  return {
    ...chip,
    ...(original ? { pendingOriginal: pendingOriginalOf(fileOf(original), chip.name) } : {}),
    ...(countPages ? { pendingPageCount: pendingPageCountOf(bytesOf(chip.data)) } : {}),
  };
}

/** The files as they are, those of this PC by their path; one that cannot be read any more leaves its chip. */
async function carriedLoads(
  inputs: readonly UnlandedInput[],
  firstId: number
): Promise<{ loads: CarriedLoads; lost: CarriedChip[] }> {
  const loads: CarriedLoads = { files: [], paths: [] };
  const lost: CarriedChip[] = [];
  for (const { files, sourcePaths, paths } of inputs) {
    loads.paths.push(...paths);
    for (const file of files) {
      const path = sourcePaths?.get(file);
      if (path) {
        loads.paths.push(path);
        continue;
      }
      try {
        loads.files.push(await carriedFile(file));
      } catch {
        const kind = file.type.startsWith('image/') ? 'image' : 'text';
        lost.push(lostChip({ id: firstId + lost.length, name: file.name, mimeType: file.type, kind, token: '' }));
      }
    }
  }
  return { loads, lost };
}

/** Takes the unsent message out of this window: from now until it is given back nothing here keeps, stores or sends it. */
export function lendComposer(scope: string): Promise<ComposerHandover> {
  const mounted = composers.get(scope)?.();
  const { attachments, unlanded, ...held } = mounted ?? {
    text: stashedComposerDraft(scope),
    attachments: takeStashedComposerAttachments(scope),
    unlanded: [],
    tags: takeStashedComposerTags(scope),
    ...(arrivals.get(scope) ?? { caret: null, retry: null }),
  };
  const waiting = arrivedLoads.get(scope);
  arrivals.delete(scope);
  arrivedLoads.delete(scope);
  const chips = Promise.all(attachments.map(carriedChip));
  lendComposerScope(scope, chips);
  const nextId = Math.max(0, ...attachments.map((chip) => chip.id)) + 1;
  return Promise.all([chips, carriedLoads(unlanded, nextId)]).then(([carried, { loads, lost }]) => {
    if (!mounted) discardParkedPayloads(attachments);
    return {
      ...held,
      attachments: [...carried, ...lost],
      loads: {
        files: [...(waiting?.files ?? []), ...loads.files],
        paths: [...(waiting?.paths ?? []), ...loads.paths],
      },
    };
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
  stashComposerAttachments(scope, message.attachments.map(arrivedChip));
  stashComposerTags(scope, message.tags);
  arrivals.set(scope, { caret: message.caret, retry: message.retry });
  if (message.loads.files.length || message.loads.paths.length) arrivedLoads.set(scope, message.loads);
}
