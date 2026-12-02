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
import { absolutePathsForDragPayload, localFilesFromPaths } from './file-drag';
import {
  attachmentFromFile,
  attachmentPolicy,
  attachmentPolicyError,
  isSupportedComposerImagePath,
  OversizedComposerFileError,
  RejectedComposerFileError,
  UnsupportedComposerFileError,
} from './composer-attachments';
import { t } from './i18n';
import { MAX_COMPOSER_ATTACHMENTS, pastedTextFields, type ComposerAttachment } from './composer-support';
import { insertComposerToken, takeRejectedComposerSubmissionRecoveries, withContentDigest } from './composer-draft';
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

/** Insert a token at the caret, keep the draft mirror current, restore focus
 *  behind the caret and leave any history walk. */
function useCaretTokenInsert({
  draftRef,
  setDraft,
  textarea,
  historyNavigation,
}: {
  draftRef: RefObject<string>;
  setDraft: Dispatch<SetStateAction<string>>;
  textarea: RefObject<HTMLTextAreaElement | null>;
  historyNavigation: RefObject<{ index: number; seed: string }>;
}) {
  return useCallback(
    (token: string) => {
      const element = textarea.current;
      setDraft((current) => {
        const { next, caret } = insertComposerToken(current, element?.selectionStart, element?.selectionEnd, token);
        draftRef.current = next;
        window.setTimeout(() => {
          textarea.current?.focus();
          textarea.current?.setSelectionRange(caret, caret);
        }, 0);
        return next;
      });
      historyNavigation.current = { index: -1, seed: '' };
    },
    [draftRef, historyNavigation, setDraft, textarea]
  );
}

interface IngestContext {
  attachmentsRef: RefObject<ComposerAttachment[]>;
  attachmentSequence: RefObject<number>;
  recoveryScope: string;
  setAttachmentError: Dispatch<SetStateAction<string>>;
  /** What happened to a file that is no failure (it went by its path). */
  setAttachmentInfo: Dispatch<SetStateAction<string>>;
  insertAttachment(attachment: ComposerAttachment): boolean;
  insertAbsolutePaths(paths: string[]): void;
  reportDroppedFiles(files: File[]): void;
}

/** Turns picked, pasted or dropped files into chips; a file that cannot be
 *  attached falls back to inserting its path, and one the composer left
 *  behind (`abandoned`) is reported as dropped. `signal` aborts when the
 *  composer is reset: a server upload stops there. */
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
  const fallbackPaths: string[] = [];
  const appendError = (message: string) =>
    setAttachmentError((current) => [current, message].filter(Boolean).join('\n'));
  let list = files;
  const serverWindow = isSshConnectionWindow();
  const serverPaths = new Map<File, string>();
  if (serverWindow) {
    const fromThisPc = list.filter((file) => !sourcePaths?.has(file));
    if (fromThisPc.length) {
      const { uploaded, errors } = await uploadFilesToServer(fromThisPc, serverUploadScope(ctx.recoveryScope), signal);
      if (abandoned()) {
        reportDroppedFiles(list);
        return;
      }
      for (const [file, entry] of uploaded) serverPaths.set(file, entry.absolutePath);
      for (const message of errors) appendError(message);
      list = list.filter((file) => sourcePaths?.has(file) || serverPaths.has(file));
    }
  }
  for (const [index, file] of list.entries()) {
    if (abandoned()) {
      reportDroppedFiles(list.slice(index));
      return;
    }
    let unsupported = false;
    // The limit an attachable file is over, in words: with a path it goes by that path instead.
    let oversized = '';
    try {
      if (attachmentsRef.current.length >= MAX_COMPOSER_ATTACHMENTS) {
        throw new Error(`Attach up to ${MAX_COMPOSER_ATTACHMENTS} items at a time.`);
      }
      const inline = await attachmentFromFile(file, {
        id: attachmentSequence.current++,
        cancelled: abandoned,
      });
      if (!inline || abandoned()) {
        reportDroppedFiles(list.slice(index));
        return;
      }
      // The model sees the (possibly downscaled) inline image; the note
      // names the uploaded original the agent can open on the server.
      const serverPath = serverPaths.get(file);
      const attachment =
        serverPath && inline.kind === 'image'
          ? {
              ...inline,
              metadataText: [inline.metadataText, `[Uploaded to the server: ${serverPath}]`].filter(Boolean).join('\n'),
            }
          : inline;
      const policy = attachmentPolicy(attachmentsRef.current, attachment);
      if (policy.oversized) oversized = policy.error;
      else if (insertAttachment(attachment)) continue;
    } catch (reason) {
      if (abandoned()) {
        reportDroppedFiles(list.slice(index));
        return;
      }
      if (reason instanceof RejectedComposerFileError) {
        appendError(reason.message);
        continue;
      }
      if (reason instanceof UnsupportedComposerFileError) {
        unsupported = true;
      } else if (reason instanceof OversizedComposerFileError) {
        oversized = reason.message;
      } else {
        setAttachmentError(reason instanceof Error ? reason.message : String(reason));
      }
    }
    const name = file.name || 'Pasted file';
    // Native selections retain their OS path; materialized internal drops
    // need the source path carried separately from their in-memory File.
    const path =
      sourcePaths?.get(file) ||
      serverPaths.get(file) ||
      (serverWindow ? '' : window.mixdogDesktop?.folderPathForFile?.(file));
    if (path) {
      fallbackPaths.push(path);
      if (unsupported) {
        appendError(
          t(
            "{{name}}: this file type can't be attached. Its path was added, but the AI can't read this type directly.",
            {
              name,
            }
          )
        );
      } else if (oversized) {
        // Not a failure: the read tool opens these types from disk, whatever their size.
        ctx.setAttachmentInfo((current) =>
          [
            current,
            t('{{name}}: too large to attach, so its path was added. The AI reads the file from that path.', { name }),
          ]
            .filter(Boolean)
            .join('\n')
        );
      }
    } else if (unsupported) {
      appendError(t("{{name}}: this file type can't be attached.", { name }));
    } else if (oversized) {
      appendError(oversized);
    } else {
      setAttachmentError((current) => `${current} ${name}: local file path is unavailable.`);
    }
  }
  ctx.insertAbsolutePaths(fallbackPaths);
}

export function useComposerAttachments({
  draftRef,
  setDraft,
  textarea,
  historyNavigation,
  transitioningRef,
  projectScope,
  recoveryScope,
  submissionRecoveryVersion,
  dropTargetRef,
}: {
  draftRef: RefObject<string>;
  setDraft: Dispatch<SetStateAction<string>>;
  textarea: RefObject<HTMLTextAreaElement | null>;
  historyNavigation: RefObject<{ index: number; seed: string }>;
  transitioningRef: RefObject<boolean>;
  projectScope: string;
  recoveryScope: string;
  submissionRecoveryVersion: number;
  dropTargetRef: RefObject<HTMLElement | null>;
}) {
  const [attachments, setAttachments] = useState<ComposerAttachment[]>([]);
  const [attachmentError, setAttachmentError] = useState('');
  const [attachmentInfo, setAttachmentInfo] = useState('');
  const attachmentsRef = useRef<ComposerAttachment[]>([]);
  const attachmentSequence = useRef(1);
  const fileInput = useRef<HTMLInputElement>(null);
  const insertTokenAtCaret = useCaretTokenInsert({ draftRef, setDraft, textarea, historyNavigation });
  // Loads (file read, downscale, IPC read, server upload) still in flight for
  // the current composer. `loads` is aborted and replaced whenever the
  // composer is reset for another conversation, and aborted when it unmounts
  // (its conversation evicted or closed, a draft left), so a late completion
  // can tell it is stale and a server upload stops. A composer kept mounted
  // while another conversation shows keeps its loads.
  const loads = useRef(new AbortController());
  useEffect(() => () => loads.current.abort(), []);
  const pendingLoads = useRef(0);
  const [pendingLoadCount, setPendingLoadCount] = useState(0);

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

  const reportDroppedNames = useCallback((names: string[]) => {
    if (!names.length) return;
    const message = t('{{names}}: not attached — the conversation changed while it was loading.', {
      names: names.join(', '),
    });
    setAttachmentError((current) => [current, message].filter(Boolean).join('\n'));
  }, []);
  const reportDroppedFiles = useCallback(
    (files: File[]) => reportDroppedNames(files.map((file) => file.name || 'Pasted file')),
    [reportDroppedNames]
  );
  const reportDroppedPaths = useCallback(
    (paths: string[]) => reportDroppedNames(paths.map((path) => path.split(/[\\/]/).pop() || path)),
    [reportDroppedNames]
  );

  const replaceAttachments = useCallback((incoming: ComposerAttachment[]) => {
    // Every chip entering the composer starts its content digest once (the
    // send's retry identity); a chip that already has one is kept as is.
    const next = incoming.map(withContentDigest);
    for (const attachment of next) {
      attachmentSequence.current = Math.max(attachmentSequence.current, attachment.id + 1);
    }
    attachmentsRef.current = next;
    setAttachments(next);
  }, []);

  const insertAttachment = useCallback(
    (attachment: ComposerAttachment) => {
      const currentAttachments = attachmentsRef.current;
      const policyError = attachmentPolicyError(currentAttachments, attachment);
      if (policyError) {
        setAttachmentError(policyError);
        return false;
      }
      replaceAttachments([...currentAttachments, attachment]);
      if (!attachment.token || attachment.chipOnly === true) {
        window.setTimeout(() => {
          textarea.current?.focus();
        }, 0);
        historyNavigation.current = { index: -1, seed: '' };
        return true;
      }
      insertTokenAtCaret(attachment.token);
      return true;
    },
    [historyNavigation, insertTokenAtCaret, replaceAttachments, textarea]
  );

  const clearAttachments = useCallback(() => {
    replaceAttachments([]);
  }, [replaceAttachments]);

  const removeAttachments = useCallback(
    (ids: Set<number>) => {
      if (ids.size === 0) return;
      const next = attachmentsRef.current.filter((attachment) => !ids.has(attachment.id));
      replaceAttachments(next);
    },
    [replaceAttachments]
  );

  const removeAttachment = useCallback(
    (attachment: ComposerAttachment) => {
      removeAttachments(new Set([attachment.id]));
      if (attachment.token) {
        setDraft((current) => {
          const next = current.replace(attachment.token, '');
          draftRef.current = next;
          return next;
        });
      }
    },
    [draftRef, removeAttachments, setDraft]
  );

  /** Swap a paste chip's text in place (empty text drops the chip). Returns
   *  the budget refusal, or '' once applied. */
  const updatePastedText = useCallback(
    (attachment: ComposerAttachment, text: string) => {
      if (!text.trim()) {
        removeAttachment(attachment);
        return '';
      }
      const updated = { ...attachment, ...pastedTextFields(attachment.id, text) };
      const current = attachmentsRef.current;
      const policyError = attachmentPolicyError(
        current.filter((entry) => entry.id !== attachment.id),
        updated
      );
      if (policyError) return policyError;
      replaceAttachments(current.map((entry) => (entry.id === attachment.id ? updated : entry)));
      // A recalled prompt carries the token in its text even for chip-only
      // pastes, so every occurrence follows the new line count.
      if (updated.token !== attachment.token && draftRef.current.includes(attachment.token)) {
        setDraft((draft) => {
          const next = draft.replaceAll(attachment.token, () => updated.token);
          draftRef.current = next;
          return next;
        });
      }
      return '';
    },
    [draftRef, removeAttachment, replaceAttachments, setDraft]
  );

  const insertProjectMentions = useCallback(
    (paths: string[]) => {
      const mentions = projectMentionTokens(paths);
      if (mentions.length) insertTokenAtCaret(mentions.join(' '));
    },
    [insertTokenAtCaret]
  );

  const insertAbsolutePaths = useCallback(
    (paths: string[]) => {
      const tokens = absolutePathTokens(paths);
      if (tokens.length) insertTokenAtCaret(tokens.join(' '));
    },
    [insertTokenAtCaret]
  );

  const ingestFiles = useCallback(
    (
      files: File[],
      sourcePaths: ReadonlyMap<File, string> | undefined,
      abandoned: () => boolean,
      signal: AbortSignal
    ) =>
      ingestComposerFiles(
        {
          attachmentsRef,
          attachmentSequence,
          recoveryScope,
          setAttachmentError,
          setAttachmentInfo,
          insertAttachment,
          insertAbsolutePaths,
          reportDroppedFiles,
        },
        files,
        sourcePaths,
        abandoned,
        signal
      ),
    [insertAbsolutePaths, insertAttachment, recoveryScope, reportDroppedFiles]
  );

  const attachFiles = useCallback(
    (files: FileList | File[], sourcePaths?: ReadonlyMap<File, string>) => {
      const list = Array.from(files);
      return trackPending(list.length, (abandoned, signal) => ingestFiles(list, sourcePaths, abandoned, signal));
    },
    [ingestFiles, trackPending]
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
        [current, t("Folders from this PC can't be uploaded to the server. Attach the files inside instead.")]
          .filter(Boolean)
          .join('\n')
      );
    },
    [insertAbsolutePaths]
  );

  const attachLocalPaths = useCallback(
    (paths: string[]) =>
      trackPending(1, async (abandoned) => {
        if (abandoned()) {
          reportDroppedPaths(paths);
          return;
        }
        setAttachmentError('');
        const loaded = await localFilesFromPaths(window.mixdogDesktop, paths);
        if (abandoned()) {
          reportDroppedPaths(paths);
          return;
        }
        if (loaded.files.length) await attachFiles(loaded.files, loaded.sourcePaths);
        if (abandoned()) return;
        insertAbsolutePaths([...loaded.directories.map((entry) => entry.absolutePath), ...loaded.unattachedPaths]);
        if (loaded.errors.length) {
          setAttachmentError((current) => [...loaded.errors, current].filter(Boolean).join('\n'));
        }
      }),
    [attachFiles, insertAbsolutePaths, reportDroppedPaths, trackPending]
  );

  const attachProjectPaths = useCallback(
    async (projectPath: string, paths: string[]) => {
      const imagePaths = paths.filter(isSupportedComposerImagePath);
      insertProjectMentions(paths.filter((path) => !isSupportedComposerImagePath(path)));
      if (!imagePaths.length) return;
      await attachLocalPaths(
        absolutePathsForDragPayload({
          kind: 'project',
          projectPath,
          paths: imagePaths,
        })
      );
    },
    [attachLocalPaths, insertProjectMentions]
  );

  const { draggingFiles, setDraggingFiles } = useComposerFileDrop({
    dropTargetRef,
    transitioningRef,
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
          continue;
        }
        next.push(attachment);
      }
      if (firstError) setAttachmentError(firstError);
      const folded = foldAttachmentTokens(nextText, next);
      replaceAttachments(folded.attachments);
      return folded.text;
    },
    [replaceAttachments]
  );

  // biome-ignore lint/correctness/useExhaustiveDependencies: submissionRecoveryVersion is the trigger that re-drains rejected-submission recoveries
  useLayoutEffect(() => {
    const recoveries = takeRejectedComposerSubmissionRecoveries(recoveryScope);
    if (!recoveries.length) return;
    const restoredTexts = recoveries.map((recovery) => mergeRestoredAttachments(recovery.attachments, recovery.text));
    setDraft((current) => {
      const next = [...restoredTexts, current].filter(Boolean).join('\n');
      draftRef.current = next;
      return next;
    });
    historyNavigation.current = { index: -1, seed: '' };
  }, [draftRef, historyNavigation, mergeRestoredAttachments, recoveryScope, setDraft, submissionRecoveryVersion]);

  const resetAttachments = useCallback(() => {
    // Loads still running belong to the composer being left: the abort makes
    // them report themselves dropped instead of landing in the new one.
    loads.current.abort();
    loads.current = new AbortController();
    pendingLoads.current = 0;
    setPendingLoadCount(0);
    replaceAttachments([]);
    setAttachmentError('');
    setAttachmentInfo('');
    setDraggingFiles(false);
  }, [replaceAttachments, setDraggingFiles]);

  return {
    attachments,
    attachmentsRef,
    pendingLoads,
    pendingLoadCount,
    attachmentError,
    setAttachmentError,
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
