import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type Dispatch,
  type RefObject,
  type SetStateAction,
} from 'react';
import type { RecordValue } from './desktop-types';
import { claimedMediaFormat, mediaFormatOfName } from '../shared/media-formats';
import { absolutePathsForDragPayload, localFilesFromPaths } from './file-drag';
import {
  assertAttachable,
  attachmentFromFile,
  attachmentPolicy,
  attachmentPolicyError,
  cancelPendingPageCount,
  claimOriginalUploadError,
  isSupportedComposerImagePath,
  maxAttachmentReservation,
  notifyPendingAttachmentRemoved,
  OversizedComposerFileError,
  RejectedComposerFileError,
  UnreadableComposerFileError,
  UnsupportedComposerFileError,
} from './composer-attachments';
import { t } from './i18n';
import {
  MAX_COMPOSER_ATTACHMENTS,
  MAX_INLINE_FILE_BASE64_TOTAL,
  MAX_INLINE_IMAGE_BASE64_TOTAL,
  MAX_INLINE_TEXT_TOTAL,
  pastedTextFields,
  attachmentDataLength,
  attachmentUnread,
  type ComposerAttachment,
} from './composer-support';
import {
  discardParkedPayloads,
  insertComposerToken,
  readParkedPayload,
  subscribeComposerRefusals,
  takeRejectedComposerSubmissionRecoveries,
  withContentDigest,
} from './composer-draft';
import { leavePromptHistory, type PromptHistoryNavigation } from './use-composer-history';
import {
  absolutePathTokens,
  foldAttachmentTokens,
  projectMentionTokens,
  renumberRestoredAttachments,
  restoreAttachmentsFromRecord,
} from './composer-attachment-restore';
import { useComposerFileDrop } from './use-composer-file-drop';
import { isSshConnectionWindow } from './desktop-connection';
import { serverUploadScope } from './server-file-transfer';
import { uploadFilesToServer } from './server-transfers';
import { useUnsentInput } from './use-unsent-input';

/** Insert a token at the caret, keep the draft mirror current, restore focus
 *  behind the caret and leave any history walk. `landing`: a load writes it as it ends (the path of a file it could not
 *  attach), and the text it leaves is recorded in `landedDraft`. */
function useCaretTokenInsert({
  draftRef,
  setDraft,
  textarea,
  historyNavigation,
  attachmentsRef,
  landedDraft,
}: {
  draftRef: RefObject<string>;
  setDraft: Dispatch<SetStateAction<string>>;
  textarea: RefObject<HTMLTextAreaElement | null>;
  historyNavigation: RefObject<PromptHistoryNavigation>;
  attachmentsRef: RefObject<ComposerAttachment[]>;
  landedDraft: RefObject<string | null>;
}) {
  return useCallback(
    (token: string, landing = false) => {
      const element = textarea.current;
      setDraft((current) => {
        const { next, caret } = insertComposerToken(current, element?.selectionStart, element?.selectionEnd, token);
        draftRef.current = next;
        if (landing) landedDraft.current = next;
        window.setTimeout(() => {
          textarea.current?.focus();
          textarea.current?.setSelectionRange(caret, caret);
        }, 0);
        return next;
      });
      leavePromptHistory(historyNavigation, attachmentsRef.current);
    },
    [attachmentsRef, draftRef, historyNavigation, landedDraft, setDraft, textarea]
  );
}

/** What the user gave the composer and is no chip yet: files being read, paths being looked up. */
export interface UnlandedInput {
  files: Set<File>;
  sourcePaths?: ReadonlyMap<File, string>;
  paths: readonly string[];
}

interface IngestContext {
  /** The file is a chip, or was refused with its reason told. */
  landed(file: File): void;
  attachmentsRef: RefObject<ComposerAttachment[]>;
  attachmentSequence: RefObject<number>;
  recoveryScope: string;
  setAttachmentError: Dispatch<SetStateAction<string>>;
  /** Adds why a file was refused, in the app's own words, to the attachment error. */
  refuseAttachment(reason: string): void;
  /** What happened to a file that is no failure (it went by its path). */
  setAttachmentInfo: Dispatch<SetStateAction<string>>;
  insertAttachment(attachment: ComposerAttachment, beforeIds?: ReadonlySet<number>): boolean;
  insertAbsolutePaths(paths: string[]): void;
  reportDroppedFiles(files: File[]): void;
}

/** Each chip a load settled (a parked payload read back, an original uploaded, a page count worked out), to the chip it
 *  replaced. */
const settledFrom = new WeakMap<ComposerAttachment, ComposerAttachment>();

/** Whether `live` is `chip`, or what loads have made of it since: no edit of the chip. */
export function settledFromChip(live: ComposerAttachment, chip: ComposerAttachment): boolean {
  for (let at: ComposerAttachment | undefined = live; at; at = settledFrom.get(at)) if (at === chip) return true;
  return false;
}

function settleChipAt(live: ComposerAttachment[], index: number, updated: ComposerAttachment): ComposerAttachment[] {
  settledFrom.set(updated, live[index]);
  return [...live.slice(0, index), updated, ...live.slice(index + 1)];
}

export function withOriginalUpload(
  chip: ComposerAttachment,
  result: Awaited<NonNullable<ComposerAttachment['pendingOriginal']>>
): ComposerAttachment {
  const { pendingOriginal: _done, ...rest } = chip;
  return result.originalRef
    ? { ...rest, originalRef: result.originalRef, originalMimeType: result.originalMimeType ?? chip.mimeType }
    : rest;
}

export function withPageCount(chip: ComposerAttachment, pages: number): ComposerAttachment {
  const { pendingPageCount: _done, ...rest } = chip;
  return { ...rest, pageCount: pages };
}

const withLine = (current: string, line: string) => [current, line].filter(Boolean).join('\n');

/** The combined inline size limit each kind counts toward. */
const INLINE_BUDGET_OF = {
  image: 'image',
  pdf: 'file',
  office: 'file',
  media: 'file',
  text: 'text',
} as const satisfies Record<ComposerAttachment['kind'], string>;
const INLINE_BUDGET_LIMIT = {
  image: MAX_INLINE_IMAGE_BASE64_TOTAL,
  file: MAX_INLINE_FILE_BASE64_TOTAL,
  text: MAX_INLINE_TEXT_TOTAL,
};

/** The composer already holds as many attachments as a message takes. */
class ComposerFileCountError extends Error {}

function overCountLine(names: string[], asPaths: boolean): string {
  const values = { count: MAX_COMPOSER_ATTACHMENTS, names: names.join(', ') };
  return asPaths
    ? t('Attach up to {{count}} items at a time. Added as paths instead: {{names}}.', values)
    : t('Attach up to {{count}} items at a time. Not attached: {{names}}.', values);
}

// Not a failure: the read tool opens documents, images and text from disk, whatever their size. Sound and video it
// cannot play: their path only lets the AI work on the file with a program.
const tooLargeLine = (name: string, mimeType = '') =>
  claimedMediaFormat(name, mimeType)
    ? t("{{name}}: too large to attach, so only its path was added. The AI can't hear or watch it directly.", { name })
    : t('{{name}}: too large to attach, so its path was added. The AI reads the file from that path.', { name });

const fileLabel = (file: File) => file.name || 'Pasted file';

/** Turns picked, pasted or dropped files into chips; files run concurrently
 *  and each chip appears as soon as its own file is ready while keeping the
 *  order the user gave them. In an SSH window a file is checked before it is
 *  uploaded, and attaches as soon as its own upload commits. A file that cannot
 *  be attached says why and, when that is not its contents, goes by its path;
 *  one the composer left behind (`abandoned`) is reported as dropped. `signal`
 *  aborts when the composer is reset: a server upload stops there. */
async function ingestComposerFiles(
  ctx: IngestContext,
  files: File[],
  sourcePaths: ReadonlyMap<File, string> | undefined,
  abandoned: () => boolean,
  signal: AbortSignal
): Promise<void> {
  const { attachmentsRef, attachmentSequence, setAttachmentError, insertAttachment, reportDroppedFiles } = ctx;
  if (abandoned()) {
    reportDroppedFiles(files);
    return;
  }
  setAttachmentError('');
  ctx.setAttachmentInfo('');
  const fallbackPathsByIndex: (string | undefined)[] = new Array(files.length);
  const droppedByIndex: (File | undefined)[] = new Array(files.length);
  const overCountByIndex: ('path' | 'left out' | undefined)[] = new Array(files.length);
  let unsupportedType = false;
  const serverWindow = isSshConnectionWindow();
  const appendError = (message: string) => setAttachmentError((current) => withLine(current, message));
  const appendRefusal = ctx.refuseAttachment;
  const ids = files.map(() => attachmentSequence.current++);
  const slotState: Array<'pending' | 'attached' | 'failed'> = new Array(files.length).fill('pending');
  const pendingBudgets = files.map((file) => maxAttachmentReservation(file));
  const slotWaiters = new Set<() => void>();
  const wakeSlotWaiters = () => {
    for (const wake of [...slotWaiters]) wake();
  };
  const settleSlot = (index: number, outcome: 'attached' | 'failed') => {
    if (slotState[index] !== 'pending') return;
    slotState[index] = outcome;
    pendingBudgets[index] = null;
    wakeSlotWaiters();
  };
  const mustWaitForEarlier = (index: number, attachment?: ComposerAttachment): boolean => {
    const current = attachmentsRef.current;
    const bucket = attachment && INLINE_BUDGET_OF[attachment.kind];
    let earlierPendingSlots = 0;
    let earlierInBucket = 0;
    for (let i = 0; i < index; i++) {
      if (slotState[i] !== 'pending') continue;
      earlierPendingSlots += 1;
      const budget = pendingBudgets[i];
      if (budget && INLINE_BUDGET_OF[budget.kind] === bucket) earlierInBucket += budget.maxDataLength;
    }
    if (
      earlierPendingSlots > 0 &&
      current.length < MAX_COMPOSER_ATTACHMENTS &&
      current.length + earlierPendingSlots >= MAX_COMPOSER_ATTACHMENTS
    ) {
      return true;
    }
    if (!attachment || !bucket || earlierInBucket === 0) return false;
    const used = current.reduce(
      (sum, item) => sum + (INLINE_BUDGET_OF[item.kind] === bucket ? attachmentDataLength(item) : 0),
      0
    );
    const limit = INLINE_BUDGET_LIMIT[bucket];
    return used + attachment.data.length <= limit && used + earlierInBucket + attachment.data.length > limit;
  };
  // Reserve slots and combined size budgets in the user's order: a file
  // attaches immediately whenever enough room remains for every earlier pending
  // file too; otherwise it waits until earlier files settle so a fast later
  // file cannot push an earlier one over any limit. Without `attachment` only the slots count.
  const waitForBudget = async (index: number, attachment?: ComposerAttachment): Promise<void> => {
    while (!abandoned() && mustWaitForEarlier(index, attachment)) {
      await new Promise<void>((resolve) => {
        const wake = () => {
          slotWaiters.delete(wake);
          resolve();
        };
        slotWaiters.add(wake);
      });
    }
  };
  signal.addEventListener('abort', wakeSlotWaiters, { once: true });

  /** Says why a file did not become a chip, and keeps its `path` when that can stand in for it. */
  const leaveOut = (index: number, file: File, reason: unknown, path = ''): void => {
    if (reason instanceof RejectedComposerFileError) {
      appendRefusal(reason.message);
      ctx.landed(file);
      return;
    }
    const name = fileLabel(file);
    if (path) fallbackPathsByIndex[index] = path;
    else ctx.landed(file);
    if (reason instanceof ComposerFileCountError) {
      overCountByIndex[index] = path ? 'path' : 'left out';
    } else if (reason instanceof UnsupportedComposerFileError) {
      unsupportedType = true;
      appendRefusal(
        path
          ? t(
              "{{name}}: this file type can't be attached. Its path was added, but the AI can't read this type directly.",
              { name }
            )
          : t("{{name}}: this file type can't be attached.", { name })
      );
    } else if (reason instanceof OversizedComposerFileError) {
      if (path) ctx.setAttachmentInfo((current) => withLine(current, tooLargeLine(name, file.type)));
      else appendRefusal(reason.message);
    } else if (reason instanceof UnreadableComposerFileError) {
      appendRefusal(
        path ? t('{{name}}: the file could not be read, so its path was added instead.', { name }) : reason.message
      );
    } else {
      appendError(reason instanceof Error ? reason.message : String(reason));
    }
  };

  const attachOne = async (index: number, file: File, serverPath?: string): Promise<void> => {
    // Native selections retain their OS path; materialized internal drops
    // need the source path carried separately from their in-memory File.
    const path =
      sourcePaths?.get(file) ||
      serverPath ||
      (serverWindow ? '' : window.mixdogDesktop?.folderPathForFile?.(file)) ||
      '';
    try {
      // A file no slot may be left for is not read before the earlier ones took theirs.
      await waitForBudget(index);
      if (abandoned()) {
        droppedByIndex[index] = file;
        return;
      }
      if (attachmentsRef.current.length >= MAX_COMPOSER_ATTACHMENTS) throw new ComposerFileCountError();
      const inline = await attachmentFromFile(file, {
        id: ids[index],
        cancelled: abandoned,
      });
      if (!inline || abandoned()) {
        if (inline?.pendingPageCount) cancelPendingPageCount(inline.pendingPageCount);
        droppedByIndex[index] = file;
        return;
      }
      pendingBudgets[index] = { kind: inline.kind, maxDataLength: inline.data.length };
      wakeSlotWaiters();
      await waitForBudget(index, inline);
      if (abandoned()) {
        if (inline.pendingPageCount) cancelPendingPageCount(inline.pendingPageCount);
        droppedByIndex[index] = file;
        return;
      }
      // The model sees the (possibly downscaled) inline image; the note
      // names the uploaded original the agent can open on the server.
      const attachment =
        serverPath && inline.kind === 'image'
          ? {
              ...inline,
              metadataText: [inline.metadataText, `[Uploaded to the server: ${serverPath}]`].filter(Boolean).join('\n'),
            }
          : path
            ? { ...inline, sourcePath: path }
            : inline;
      const policy = attachmentPolicy(attachmentsRef.current, attachment);
      if (!policy.error && insertAttachment(attachment, new Set(ids.slice(index + 1)))) {
        settleSlot(index, 'attached');
        ctx.landed(file);
        return;
      }
      if (inline.pendingPageCount) cancelPendingPageCount(inline.pendingPageCount);
      throw policy.oversized ? new OversizedComposerFileError(policy.error) : new ComposerFileCountError();
    } catch (reason) {
      if (abandoned()) {
        droppedByIndex[index] = file;
        return;
      }
      leaveOut(index, file, reason, path);
    } finally {
      settleSlot(index, 'failed');
    }
  };

  const tasks: Promise<void>[] = [];
  if (serverWindow) {
    const toUpload: { index: number; file: File }[] = [];
    const indexByFile = new Map<File, number[]>();
    const refusals = await Promise.all(
      files.map(async (file) => {
        if (sourcePaths?.has(file)) return undefined;
        return assertAttachable(file).catch((reason: unknown) => reason);
      })
    );
    if (abandoned()) {
      signal.removeEventListener('abort', wakeSlotWaiters);
      reportDroppedFiles(files);
      return;
    }
    let room = MAX_COMPOSER_ATTACHMENTS - attachmentsRef.current.length;
    files.forEach((file, index) => {
      // A file over its size limit takes no slot: it goes by the path it is uploaded to.
      const oversized = refusals[index] instanceof OversizedComposerFileError;
      let refusal = oversized ? undefined : refusals[index];
      if (!refusal && !oversized) {
        if (room > 0) room -= 1;
        else if (!sourcePaths?.has(file)) refusal = new ComposerFileCountError();
      }
      if (refusal) {
        leaveOut(index, file, refusal);
        settleSlot(index, 'failed');
      } else if (sourcePaths?.has(file)) {
        tasks.push(attachOne(index, file));
      } else {
        toUpload.push({ index, file });
        const queue = indexByFile.get(file);
        if (queue) queue.push(index);
        else indexByFile.set(file, [index]);
      }
    });
    if (toUpload.length) {
      const uploadedIndices = new Set<number>();
      const reportedUploadErrors = new Set<number>();
      await uploadFilesToServer(
        toUpload.map((item) => item.file),
        serverUploadScope(ctx.recoveryScope),
        signal,
        {
          onUploaded: (file, entry) => {
            const index = indexByFile.get(file)?.shift();
            if (index === undefined) return;
            uploadedIndices.add(index);
            tasks.push(attachOne(index, file, entry.absolutePath));
          },
          onSkipped: (file) => {
            const index = indexByFile.get(file)?.shift();
            if (index !== undefined) settleSlot(index, 'failed');
          },
          onError: (message, file) => {
            if (abandoned()) return;
            appendError(message);
            const index = file ? indexByFile.get(file)?.[0] : undefined;
            if (index !== undefined) reportedUploadErrors.add(index);
          },
        }
      );
      for (const item of toUpload) {
        if (uploadedIndices.has(item.index)) continue;
        settleSlot(item.index, 'failed');
        if (abandoned() && !reportedUploadErrors.has(item.index)) droppedByIndex[item.index] = item.file;
      }
    }
  } else {
    for (let index = 0; index < files.length; index++) {
      tasks.push(attachOne(index, files[index]));
    }
  }

  await Promise.all(tasks);
  signal.removeEventListener('abort', wakeSlotWaiters);
  const dropped = droppedByIndex.filter((file): file is File => Boolean(file));
  if (dropped.length) {
    reportDroppedFiles(dropped);
    return;
  }
  if (unsupportedType) {
    appendRefusal(t('You can attach images (PNG, JPEG, GIF, WebP), PDFs, Office files, audio, video and text files.'));
  }
  for (const outcome of ['path', 'left out'] as const) {
    const names = files.filter((_file, index) => overCountByIndex[index] === outcome).map(fileLabel);
    if (names.length) appendRefusal(overCountLine(names, outcome === 'path'));
  }
  const fallbackPaths = fallbackPathsByIndex.filter((path): path is string => Boolean(path));
  ctx.insertAbsolutePaths(fallbackPaths);
}

export function useComposerAttachments({
  draftRef,
  setDraft,
  textarea,
  historyNavigation,
  transitioningRef,
  heldRef,
  projectScope,
  recoveryScope,
  submissionRecoveryVersion,
  dropTargetRef,
}: {
  draftRef: RefObject<string>;
  setDraft: Dispatch<SetStateAction<string>>;
  textarea: RefObject<HTMLTextAreaElement | null>;
  historyNavigation: RefObject<PromptHistoryNavigation>;
  /** The conversation is being switched: a load still running is dropped. */
  transitioningRef: RefObject<boolean>;
  /** The composer takes no input: a drop is refused, a load that runs lands. */
  heldRef: RefObject<boolean>;
  projectScope: string;
  recoveryScope: string;
  submissionRecoveryVersion: number;
  dropTargetRef: RefObject<HTMLElement | null>;
}) {
  const [attachments, setAttachments] = useState<ComposerAttachment[]>([]);
  const [attachmentError, setAttachmentErrorState] = useState('');
  // Every attachment error raised (a failed read, a refused file): a send waiting on loads is dropped by one.
  const attachmentErrorCount = useRef(0);
  // The error holds a failure other than a refused file's own sentence: its toast is worded by its classification.
  const [attachmentErrorClassified, setAttachmentErrorClassified] = useState(false);
  const setAttachmentError = useCallback<Dispatch<SetStateAction<string>>>((update) => {
    const raised = typeof update === 'function' || Boolean(update);
    if (raised) attachmentErrorCount.current += 1;
    setAttachmentErrorClassified(raised);
    setAttachmentErrorState(update);
  }, []);
  const refuseAttachment = useCallback((reason: string) => {
    attachmentErrorCount.current += 1;
    setAttachmentErrorState((current) => withLine(current, reason));
  }, []);
  const [attachmentInfo, setAttachmentInfo] = useState('');
  const attachmentsRef = useRef<ComposerAttachment[]>([]);
  const attachmentSequence = useRef(1);
  const fileInput = useRef<HTMLInputElement>(null);
  // The draft as the last load to write into it (a path it added) left it.
  const landedDraft = useRef<string | null>(null);
  const insertTokenAtCaret = useCaretTokenInsert({
    draftRef,
    setDraft,
    textarea,
    historyNavigation,
    attachmentsRef,
    landedDraft,
  });
  // Edits of the chips (by the user, history, a restore, an attach started), never a load landing: a send that waits on
  // loads goes only while none was made since it was pressed.
  const chipEdits = useRef(0);
  // Loads (file read, downscale, IPC read, server upload) still in flight for
  // the current composer. `loads` is aborted and replaced whenever the
  // composer is reset for another conversation, and aborted when it unmounts
  // (its conversation evicted or closed, a draft left), so a late completion
  // can tell it is stale and a server upload stops. A composer kept mounted
  // while another conversation shows keeps its loads.
  const loads = useRef(new AbortController());
  useEffect(() => () => loads.current.abort(), []);
  const watchedPending = useRef(new WeakSet<Promise<unknown>>());
  // Parked payloads being read back into this composer's chips, and those whose read failed (until the composer is reset).
  const hydrating = useRef(new Set<string>());
  const unreadable = useRef(new Set<string>());
  const unlanded = useRef(new Set<UnlandedInput>());
  const pendingLoads = useRef(0);
  const [pendingLoadCount, setPendingLoadCount] = useState(0);
  useUnsentInput(
    () =>
      attachmentsRef.current.length > 0 ||
      pendingLoads.current > 0 ||
      Boolean(historyNavigation.current.seedAttachments?.length) ||
      (historyNavigation.current.index >= 0 && Boolean(historyNavigation.current.seed.trim()))
  );

  const trackPending = useCallback(
    async (count: number, run: (abandoned: () => boolean, signal: AbortSignal) => Promise<void>) => {
      const { signal } = loads.current;
      pendingLoads.current += count;
      setPendingLoadCount(pendingLoads.current);
      try {
        await run(() => signal.aborted || transitioningRef.current, signal);
      } finally {
        if (!signal.aborted) {
          pendingLoads.current -= count;
          setPendingLoadCount(pendingLoads.current);
        }
      }
    },
    [transitioningRef]
  );

  const reportDroppedNames = useCallback(
    (names: string[]) => {
      if (!names.length) return;
      const message = t('{{names}}: not attached — the conversation changed while it was loading.', {
        names: names.join(', '),
      });
      setAttachmentError((current) => withLine(current, message));
    },
    [setAttachmentError]
  );
  const reportDroppedFiles = useCallback(
    (files: File[]) => reportDroppedNames(files.map(fileLabel)),
    [reportDroppedNames]
  );
  const reportDroppedPaths = useCallback(
    (paths: string[]) => reportDroppedNames(paths.map((path) => path.split(/[\\/]/).pop() || path)),
    [reportDroppedNames]
  );

  const showAttachments = useCallback(
    (incoming: ComposerAttachment[]) => {
      // Every chip entering the composer starts its content digest once (the
      // send's retry identity); a chip that already has one is kept as is.
      const next = incoming.map((attachment) =>
        attachmentUnread(attachment) ? attachment : withContentDigest(attachment)
      );
      for (const attachment of next) {
        attachmentSequence.current = Math.max(attachmentSequence.current, attachment.id + 1);
      }
      attachmentsRef.current = next;
      setAttachments(next);
      const { signal } = loads.current;
      for (const attachment of next) {
        const id = attachment.parked?.id;
        // Every descriptor that enters (a return to its scope, a history seed, a refused command) is read back.
        if (id && attachmentUnread(attachment) && !hydrating.current.has(id) && !unreadable.current.has(id)) {
          const reads = hydrating.current;
          reads.add(id);
          // A load like a file read: a send waits for it.
          void trackPending(1, async (_abandoned, loadSignal) => {
            let data: string;
            try {
              data = await readParkedPayload(id);
            } catch {
              if (!loadSignal.aborted) {
                unreadable.current.add(id);
                setAttachmentError((existing) =>
                  withLine(
                    existing,
                    t('{{name}} could not be read back. Remove it and attach it again.', { name: attachment.name })
                  )
                );
              }
              return;
            } finally {
              reads.delete(id);
            }
            // The composer moved on: the chip went back into the stash it left with.
            if (loadSignal.aborted) return;
            const live = attachmentsRef.current;
            if (!live.some((entry) => entry.parked?.id === id && attachmentUnread(entry))) return;
            const settled = live.map((entry) => {
              if (entry.parked?.id !== id || !attachmentUnread(entry)) return entry;
              const read = withContentDigest({ ...entry, data });
              settledFrom.set(read, entry);
              return read;
            });
            attachmentsRef.current = settled;
            setAttachments(settled);
          });
        }
        const original = attachment.pendingOriginal;
        if (original && !watchedPending.current.has(original)) {
          watchedPending.current.add(original);
          void original.then((result) => {
            if (signal.aborted) return;
            const live = attachmentsRef.current;
            const index = live.findIndex((entry) => entry.pendingOriginal === original);
            if (index === -1) return;
            const settled = settleChipAt(live, index, withOriginalUpload(live[index], result));
            attachmentsRef.current = settled;
            setAttachments(settled);
            const { error } = result;
            if (error && claimOriginalUploadError(original)) {
              setAttachmentError((existing) => withLine(existing, error));
            }
          });
        }
        const pageCount = attachment.pendingPageCount;
        if (pageCount && !watchedPending.current.has(pageCount)) {
          watchedPending.current.add(pageCount);
          void pageCount.then((pages) => {
            if (signal.aborted) return;
            const live = attachmentsRef.current;
            const index = live.findIndex((entry) => entry.pendingPageCount === pageCount);
            if (index === -1) return;
            const settled = settleChipAt(live, index, withPageCount(live[index], pages));
            attachmentsRef.current = settled;
            setAttachments(settled);
          });
        }
      }
    },
    [setAttachmentError, trackPending]
  );
  const replaceAttachments = useCallback(
    (incoming: ComposerAttachment[]) => {
      chipEdits.current += 1;
      showAttachments(incoming);
    },
    [showAttachments]
  );

  /** `landing`: the chip is a load's own result (a file read the user started earlier), no edit. */
  const insertAttachment = useCallback(
    (attachment: ComposerAttachment, beforeIds?: ReadonlySet<number>, landing = false) => {
      const currentAttachments = attachmentsRef.current;
      const policyError = attachmentPolicyError(currentAttachments, attachment);
      if (policyError) {
        setAttachmentError(policyError);
        return false;
      }
      const insertAt = beforeIds?.size ? currentAttachments.findIndex((existing) => beforeIds.has(existing.id)) : -1;
      const next =
        insertAt === -1
          ? [...currentAttachments, attachment]
          : [...currentAttachments.slice(0, insertAt), attachment, ...currentAttachments.slice(insertAt)];
      if (landing) showAttachments(next);
      else replaceAttachments(next);
      if (!attachment.token || attachment.chipOnly === true) {
        window.setTimeout(() => {
          textarea.current?.focus();
        }, 0);
        leavePromptHistory(historyNavigation, attachmentsRef.current);
        return true;
      }
      insertTokenAtCaret(attachment.token);
      return true;
    },
    [historyNavigation, insertTokenAtCaret, replaceAttachments, showAttachments, textarea, setAttachmentError]
  );

  const clearAttachments = useCallback(() => {
    for (const attachment of attachmentsRef.current) {
      if (attachment.pendingOriginal) {
        watchedPending.current.delete(attachment.pendingOriginal);
        notifyPendingAttachmentRemoved(attachment.pendingOriginal);
      }
      if (attachment.pendingPageCount) {
        watchedPending.current.delete(attachment.pendingPageCount);
        notifyPendingAttachmentRemoved(attachment.pendingPageCount);
        cancelPendingPageCount(attachment.pendingPageCount);
      }
    }
    // The user cleared the draft: its chips are discarded.
    discardParkedPayloads(attachmentsRef.current);
    replaceAttachments([]);
    leavePromptHistory(historyNavigation, attachmentsRef.current);
  }, [historyNavigation, replaceAttachments]);

  const removeAttachments = useCallback(
    (ids: Set<number>) => {
      if (ids.size === 0) return;
      for (const attachment of attachmentsRef.current) {
        if (!ids.has(attachment.id)) continue;
        if (attachment.pendingOriginal) {
          watchedPending.current.delete(attachment.pendingOriginal);
          notifyPendingAttachmentRemoved(attachment.pendingOriginal);
        }
        if (attachment.pendingPageCount) {
          watchedPending.current.delete(attachment.pendingPageCount);
          notifyPendingAttachmentRemoved(attachment.pendingPageCount);
        }
      }
      const next = attachmentsRef.current.filter((attachment) => !ids.has(attachment.id));
      replaceAttachments(next);
    },
    [replaceAttachments]
  );

  /** The user removes a chip: an edit of the draft (a recalled prompt included, whose walk it ends). */
  const removeAttachment = useCallback(
    (attachment: ComposerAttachment) => {
      if (attachment.pendingPageCount) cancelPendingPageCount(attachment.pendingPageCount);
      removeAttachments(new Set([attachment.id]));
      discardParkedPayloads([attachment]);
      if (attachment.token) {
        setDraft((current) => {
          const next = current.replace(attachment.token, '');
          draftRef.current = next;
          return next;
        });
      }
      leavePromptHistory(historyNavigation, attachmentsRef.current);
    },
    [draftRef, historyNavigation, removeAttachments, setDraft]
  );

  /** Swap a paste chip's text in place (empty text drops the chip): an edit of the draft, as a text edit is (a recalled
   *  prompt included, whose walk it ends). Returns the budget refusal, or '' once applied. */
  const updatePastedText = useCallback(
    (attachment: ComposerAttachment, text: string) => {
      if (!text.trim()) {
        removeAttachment(attachment);
        return '';
      }
      // Saving the text as it was changes nothing: the chip keeps its stored copy and a history walk goes on.
      if (!attachment.parked && text === attachment.data) return '';
      // New text is a new payload: the chip no longer has a stored copy.
      const { parked: _copy, ...held } = attachment;
      const updated = { ...held, ...pastedTextFields(attachment.id, text) };
      const current = attachmentsRef.current;
      const policyError = attachmentPolicyError(
        current.filter((entry) => entry.id !== attachment.id),
        updated
      );
      if (policyError) return policyError;
      replaceAttachments(current.map((entry) => (entry.id === attachment.id ? updated : entry)));
      discardParkedPayloads([attachment]);
      // A recalled prompt carries the token in its text even for chip-only
      // pastes, so every occurrence follows the new line count.
      if (updated.token !== attachment.token && draftRef.current.includes(attachment.token)) {
        setDraft((draft) => {
          const next = draft.replaceAll(attachment.token, () => updated.token);
          draftRef.current = next;
          return next;
        });
      }
      leavePromptHistory(historyNavigation, attachmentsRef.current);
      return '';
    },
    [draftRef, historyNavigation, removeAttachment, replaceAttachments, setDraft]
  );

  const insertProjectMentions = useCallback(
    (paths: string[]) => {
      const mentions = projectMentionTokens(paths);
      if (mentions.length) insertTokenAtCaret(mentions.join(' '));
    },
    [insertTokenAtCaret]
  );

  /** `landing`: a load adds the paths as it ends, no edit. */
  const insertAbsolutePaths = useCallback(
    (paths: string[], landing = false) => {
      const tokens = absolutePathTokens(paths);
      if (tokens.length) insertTokenAtCaret(tokens.join(' '), landing);
    },
    [insertTokenAtCaret]
  );

  const ingestFiles = useCallback(
    (
      files: File[],
      sourcePaths: ReadonlyMap<File, string> | undefined,
      landed: (file: File) => void,
      abandoned: () => boolean,
      signal: AbortSignal
    ) =>
      ingestComposerFiles(
        {
          landed,
          attachmentsRef,
          attachmentSequence,
          recoveryScope,
          setAttachmentError,
          refuseAttachment,
          setAttachmentInfo,
          insertAttachment: (attachment, beforeIds) => insertAttachment(attachment, beforeIds, true),
          insertAbsolutePaths: (paths) => insertAbsolutePaths(paths, true),
          reportDroppedFiles,
        },
        files,
        sourcePaths,
        abandoned,
        signal
      ),
    [insertAbsolutePaths, insertAttachment, recoveryScope, refuseAttachment, reportDroppedFiles, setAttachmentError]
  );

  const ingestTracked = useCallback(
    (files: FileList | File[], sourcePaths?: ReadonlyMap<File, string>) => {
      const list = Array.from(files);
      const input: UnlandedInput = { files: new Set(list), sourcePaths, paths: [] };
      const inputs = unlanded.current;
      inputs.add(input);
      const landed = (file: File) => void input.files.delete(file);
      return trackPending(list.length, (abandoned, signal) =>
        ingestFiles(list, sourcePaths, landed, abandoned, signal)
      ).finally(() => inputs.delete(input));
    },
    [ingestFiles, trackPending]
  );
  const attachFiles = useCallback(
    (files: FileList | File[], sourcePaths?: ReadonlyMap<File, string>) => {
      chipEdits.current += 1;
      return ingestTracked(files, sourcePaths);
    },
    [ingestTracked]
  );

  /** Folders dropped from this PC: their path in a local window; a server
   *  window cannot upload a whole folder, so it says so instead. */
  const insertLocalFolderPaths = useCallback(
    (paths: string[]) => {
      if (!paths.length) return;
      if (!isSshConnectionWindow()) {
        insertAbsolutePaths(paths);
        return;
      }
      setAttachmentError((current) =>
        withLine(current, t("Folders from this PC can't be uploaded to the server. Attach the files inside instead."))
      );
    },
    [insertAbsolutePaths, setAttachmentError]
  );

  const attachLocalPaths = useCallback(
    (paths: string[]) => {
      chipEdits.current += 1;
      const input: UnlandedInput = { files: new Set(), paths };
      const inputs = unlanded.current;
      inputs.add(input);
      return trackPending(1, async (abandoned) => {
        if (abandoned()) {
          reportDroppedPaths(paths);
          return;
        }
        setAttachmentError('');
        setAttachmentInfo('');
        const leftOut = { count: [] as string[], size: [] as string[] };
        const loaded = await localFilesFromPaths(
          window.mixdogDesktop,
          paths,
          MAX_COMPOSER_ATTACHMENTS,
          (entry, limit) => leftOut[limit].push(entry.name)
        );
        if (abandoned()) {
          reportDroppedPaths(paths);
          return;
        }
        input.paths = [...loaded.directories.map((entry) => entry.absolutePath), ...loaded.unattachedPaths];
        if (loaded.files.length) await ingestTracked(loaded.files, loaded.sourcePaths);
        if (abandoned()) return;
        insertAbsolutePaths([...input.paths], true);
        if (loaded.errors.length) {
          setAttachmentError((current) => [...loaded.errors, current].filter(Boolean).join('\n'));
        }
        if (leftOut.count.length) refuseAttachment(overCountLine(leftOut.count, true));
        if (leftOut.size.length) {
          const lines = leftOut.size.map((name) => tooLargeLine(name)).join('\n');
          setAttachmentInfo((current) => withLine(current, lines));
        }
      }).finally(() => inputs.delete(input));
    },
    [ingestTracked, insertAbsolutePaths, refuseAttachment, reportDroppedPaths, trackPending, setAttachmentError]
  );

  const attachProjectPaths = useCallback(
    async (projectPath: string, paths: string[]) => {
      // What the read tool cannot show the model from a mention: pictures, sound and video.
      const attaches = (path: string) => isSupportedComposerImagePath(path) || Boolean(mediaFormatOfName(path));
      const attached = paths.filter(attaches);
      insertProjectMentions(paths.filter((path) => !attaches(path)));
      if (!attached.length) return;
      await attachLocalPaths(
        absolutePathsForDragPayload({
          kind: 'project',
          projectPath,
          paths: attached,
        })
      );
    },
    [attachLocalPaths, insertProjectMentions]
  );

  const { draggingFiles, setDraggingFiles } = useComposerFileDrop({
    dropTargetRef,
    transitioningRef: heldRef,
    projectScope,
    attachFiles,
    attachLocalPaths,
    attachProjectPaths,
    insertAbsolutePaths,
    insertLocalFolderPaths,
  });

  const restoredAttachments = useCallback(
    (value: RecordValue, restoredText: string) =>
      restoreAttachmentsFromRecord(value, restoredText, {
        reservedIds: new Set(attachmentsRef.current.map((attachment) => attachment.id)),
        sequence: attachmentSequence,
      }),
    []
  );

  const mergeRestoredAttachments = useCallback(
    (restored: ComposerAttachment[], restoredText: string) => {
      if (!restored.length) return restoredText;
      const next = [...attachmentsRef.current];
      // Restored chips join this composer's ids: none takes over a live chip
      // or an id its sequence hands out later; their tokens follow.
      const renumbered = renumberRestoredAttachments(
        restored,
        restoredText,
        next.map((attachment) => attachment.id),
        attachmentSequence
      );
      let nextText = renumbered.text;
      let firstError = '';
      for (const attachment of renumbered.attachments) {
        const policyError = attachmentPolicyError(next, attachment);
        if (policyError) {
          firstError ||= policyError;
          nextText = nextText.replace(attachment.token, '').replace(/ {2,}/g, ' ').trim();
          discardParkedPayloads([attachment]);
          continue;
        }
        next.push(attachment);
      }
      if (firstError) setAttachmentError(firstError);
      const folded = foldAttachmentTokens(nextText, next);
      replaceAttachments(folded.attachments);
      return folded.text;
    },
    [replaceAttachments, setAttachmentError]
  );

  // biome-ignore lint/correctness/useExhaustiveDependencies: submissionRecoveryVersion is the trigger that re-drains rejected-submission recoveries
  useLayoutEffect(() => {
    const drain = () => {
      const recoveries = takeRejectedComposerSubmissionRecoveries(recoveryScope);
      if (!recoveries.length) return;
      const restoredTexts = recoveries.map((recovery) => mergeRestoredAttachments(recovery.attachments, recovery.text));
      setDraft((current) => {
        const next = [...restoredTexts, current].filter(Boolean).join('\n');
        draftRef.current = next;
        return next;
      });
      leavePromptHistory(historyNavigation, attachmentsRef.current);
    };
    drain();
    return subscribeComposerRefusals((scope) => {
      if (scope === recoveryScope) drain();
    });
  }, [draftRef, historyNavigation, mergeRestoredAttachments, recoveryScope, setDraft, submissionRecoveryVersion]);

  const resetAttachments = useCallback(() => {
    // Wake any in-flight send awaiting pending promises without cancelling
    // pending PDF counts so chips parked across tab switches keep counting.
    for (const attachment of attachmentsRef.current) {
      if (attachment.pendingOriginal) notifyPendingAttachmentRemoved(attachment.pendingOriginal);
      if (attachment.pendingPageCount) notifyPendingAttachmentRemoved(attachment.pendingPageCount);
    }
    // Loads still running belong to the composer being left: the abort makes
    // them report themselves dropped instead of landing in the new one.
    loads.current.abort();
    loads.current = new AbortController();
    watchedPending.current = new WeakSet();
    hydrating.current = new Set();
    unreadable.current = new Set();
    unlanded.current = new Set();
    pendingLoads.current = 0;
    setPendingLoadCount(0);
    replaceAttachments([]);
    setAttachmentError('');
    setAttachmentInfo('');
    setDraggingFiles(false);
  }, [replaceAttachments, setDraggingFiles, setAttachmentError]);

  return {
    attachments,
    attachmentsRef,
    unlanded,
    pendingLoads,
    pendingLoadCount,
    attachmentErrorCount,
    chipEdits,
    landedDraft,
    attachmentError,
    setAttachmentError,
    attachmentErrorClassified,
    refuseAttachment,
    attachmentInfo,
    setAttachmentInfo,
    draggingFiles,
    setDraggingFiles,
    attachmentSequence,
    fileInput,
    insertAttachment,
    clearAttachments,
    removeAttachments,
    removeAttachment,
    updatePastedText,
    replaceAttachments,
    attachFiles,
    attachLocalPaths,
    restoredAttachments,
    mergeRestoredAttachments,
    resetAttachments,
  };
}
