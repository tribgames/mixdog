import { ChevronRight } from 'lucide-react';
import { useId, useRef, useState } from 'react';
import type {
  DesktopUndoChoiceReason,
  DesktopUndoFileReason,
  DesktopUndoForce,
  DesktopUndoLimitation,
  DesktopUndoMode,
  DesktopUndoNotCoveredScope,
  DesktopUndoPreview,
  DesktopUndoTurnFile,
  DesktopUndoTurnFiles,
} from '../shared/contract';
import { emptyStateHost } from './empty-state-host';
import { t } from './i18n';
import type { UndoFailure } from './message-undo';
import { containDialogTab, PaneDialogLayer } from './sidebar-dialog';
import './desktop/message-undo.css';

const FILE_REASON: Record<DesktopUndoFileReason, string> = {
  recordMissing: 'No record of this change was kept',
  reviewUnsealed: 'The change record is still being written',
  reviewStateUnknown: 'The change record could not be read',
  outsideRoot: 'Outside the workspace',
  binaryOrOversized: 'Binary or too large to restore',
  changedByUser: 'Changed after the agent edited it',
  patchMismatch: 'Its contents no longer match the change',
  renameDestinationExists: 'A file already has its earlier name',
  missingFingerprint: 'Its earlier state was not recorded',
  inherited: 'Changed in an earlier session',
  rootUnavailable: 'The workspace folder is not available',
  rootMismatch: 'The workspace folder is a different one',
  unsupportedFilesystem: 'This filesystem does not support safe file restore',
  unsafeReplacement: 'Restoring it would overwrite other content',
  invalidOperation: 'The recorded change is not valid',
};

/** Why a file cannot be reverted, in one line. */
export function fileReasonText(reason: DesktopUndoFileReason): string {
  return t(FILE_REASON[reason]);
}

/** A file's or turn's state in the preview, as a tag of a few words. */
const FILE_TAG: Record<DesktopUndoFileReason, string> = {
  recordMissing: 'No record',
  reviewUnsealed: 'Record still being written',
  reviewStateUnknown: 'Record unreadable',
  outsideRoot: 'Outside the workspace',
  binaryOrOversized: 'Binary or too large',
  changedByUser: 'Changed by hand',
  patchMismatch: 'Contents differ',
  renameDestinationExists: 'Earlier name taken',
  missingFingerprint: 'No earlier state',
  inherited: 'Earlier session',
  rootUnavailable: 'Folder unavailable',
  rootMismatch: 'Different folder',
  unsupportedFilesystem: 'Unsupported filesystem',
  unsafeReplacement: 'Would overwrite other content',
  invalidOperation: 'Invalid record',
};

/** Why a choice is closed, as a tag; the file-level reasons are said by the files row and the file tags. */
const CHOICE_TAG: Partial<Record<DesktopUndoChoiceReason, string>> = {
  reviewUnsealed: 'Record still being written',
  pendingUndo: 'Another undo is running',
  storageIndeterminate: 'File state unknown',
  unsupportedFilesystem: 'Unsupported filesystem',
  unsupported: 'Not supported',
};

const LIMITATION_TAG: Record<DesktopUndoLimitation, string> = {
  shellSideEffects: 'Shell commands',
  externalSideEffects: 'External effects',
  gitHistory: 'Git history',
  outOfWorkspaceChanges: 'Outside the workspace',
};

const NOT_COVERED_TAG: Record<
  DesktopUndoNotCoveredScope['scope'],
  Record<DesktopUndoNotCoveredScope['reason'], string>
> = {
  commandChanges: { sharedFolder: 'Shared-folder command changes' },
};

const NOT_COVERED: Record<DesktopUndoNotCoveredScope['scope'], Record<DesktopUndoNotCoveredScope['reason'], string>> = {
  commandChanges: {
    sharedFolder: 'Command changes in a folder shared with another session were not tracked and are not undone.',
  },
};

/** What an undo did not reach because it was never recorded, one line per kind. */
export function notCoveredLines(scopes: readonly DesktopUndoNotCoveredScope[] | undefined): string[] {
  return [...new Set((scopes ?? []).map((entry) => t(NOT_COVERED[entry.scope][entry.reason])))];
}

/** The only obstacles restoring hand-edited files can overcome; any other reason keeps the files choice closed. */
const FORCEABLE_REASONS: ReadonlySet<DesktopUndoChoiceReason> = new Set([
  'someFilesNotRevertable',
  'noRevertableFiles',
]);

function filePath(file: DesktopUndoTurnFile): string {
  return file.oldPath ? `${file.oldPath} → ${file.path}` : file.path;
}

type DetailLine = { text: string; tag?: string };

function fileTag(file: DesktopUndoTurnFile): string | undefined {
  if (file.state === 'alreadyReverted') return t('Already reverted');
  if (file.state === 'notRevertable') return file.reason ? t(FILE_TAG[file.reason]) : t('Cannot be reverted');
  return undefined;
}

/** A turn's reason when it covers the whole turn: the core also copies a file's own refusal onto its turn. */
function turnWideReason(turn: DesktopUndoTurnFiles): DesktopUndoFileReason | undefined {
  return turn.reason !== undefined && !turn.files.some((file) => file.reason === turn.reason) ? turn.reason : undefined;
}

/** Everything behind the disclosure, a tag per line: each file (the core's final classification per path), a turn's
 *  turn-wide reason, the queued messages it discards and the work it stops. */
function previewDetails(preview: DesktopUndoPreview): DetailLine[] {
  const turnNotes = preview.turns.flatMap((turn, index) => {
    const reason = turnWideReason(turn);
    if (reason === undefined) return [];
    const name = turn.label || t('Turn {{number}}', { number: turn.ordinal ?? index + 1 });
    return [{ text: name, tag: t(FILE_TAG[reason]) }];
  });
  const work = preview.stoppedWork;
  // The running turn is its own field; the core's label for it is fixed English, so the field names it.
  const stopped = [
    ...(work.runningTurn ? [t('Running turn')] : []),
    ...[...work.agentTasks, ...work.shellJobs].map((item) => item.label || item.id),
  ];
  return [
    ...preview.files.map((file) => ({ text: filePath(file), tag: fileTag(file) })),
    ...turnNotes,
    ...preview.discardedQueuedMessages.texts.map((text) => ({ text, tag: t('Queued') })),
    ...stopped.map((text) => ({ text, tag: t('Will be stopped') })),
  ];
}

/** The tags of a closed choice's reasons the rows say themselves, once each. */
function choiceTags(reasons: readonly DesktopUndoChoiceReason[] | undefined): string[] {
  return [...new Set((reasons ?? []).flatMap((reason) => (CHOICE_TAG[reason] ? [t(CHOICE_TAG[reason])] : [])))];
}

/** The preview of an undo to one prompt as label/value rows: the turns removed, the queued messages discarded, the
 *  files reverted and kept, what was never tracked. The hand-edited files that may be restored anyway can be picked;
 *  every file, the work it stops and the queued texts stay behind one disclosure. */
export function MessageUndoDialog({
  anchor,
  preview,
  error,
  changed,
  onCancel,
  onConfirm,
}: {
  /** The control that asked for it; the dialog centres in that control's pane and gives focus back to it. */
  anchor: HTMLElement | null;
  preview?: DesktopUndoPreview;
  error?: UndoFailure;
  changed: boolean;
  onCancel(): void;
  onConfirm(mode: DesktopUndoMode, force?: DesktopUndoForce): void;
}) {
  const titleId = useId();
  const sentenceId = useId();
  const anchorRef = useRef(anchor);
  const choice = (mode: DesktopUndoMode) => preview?.choices.find((entry) => entry.mode === mode);
  const filesChoice = choice('conversationAndFiles');
  const conversationChoice = choice('conversationOnly');
  const refused = preview ? preview.files.filter((file) => file.state === 'notRevertable').length : 0;
  const discarded = preview?.discardedQueuedMessages.count ?? 0;
  const forceable =
    preview?.files.filter((file) => file.state === 'notRevertable' && file.forceRestorable === true) ?? [];
  const turnWide = preview?.turns.flatMap((turn) => turnWideReason(turn) ?? []) ?? [];
  // A closed files choice opens to them only when nothing but their own refusal closed it: no turn-wide refusal.
  const forceOffered =
    forceable.length > 0 &&
    filesChoice !== undefined &&
    (filesChoice.available ||
      (filesChoice.reasons.length > 0 &&
        filesChoice.reasons.every((reason) => FORCEABLE_REASONS.has(reason)) &&
        turnWide.length === 0));
  // A pick belongs to the preview it was made on: a new token starts with none.
  const [picks, setPicks] = useState<{ token?: string; paths: string[] }>({ paths: [] });
  const picked = forceOffered && picks.token === preview?.previewToken ? picks.paths : [];
  const forcePaths = forceable.map((file) => file.path);
  const pickedPaths = forcePaths.filter((path) => picked.includes(path));
  const force: DesktopUndoForce | undefined = pickedPaths.length ? { forcePaths: pickedPaths } : undefined;
  const pick = (paths: string[], on: boolean) =>
    setPicks({
      token: preview?.previewToken,
      paths: on ? [...new Set([...picked, ...paths])] : picked.filter((path) => !paths.includes(path)),
    });
  const pickedCount = pickedPaths.length;
  const filesGo = filesChoice?.available === true || force !== undefined;
  const kept = refused - pickedCount;
  const reverted = (preview?.files.filter((file) => file.state === 'revertable').length ?? 0) + pickedCount;
  const details = preview ? previewDetails(preview) : [];
  const limits = preview?.fixedLimitations.map((limitation) => t(LIMITATION_TAG[limitation])) ?? [];
  const conversationBlocked = conversationChoice?.available === false ? choiceTags(conversationChoice.reasons) : [];
  const blockedTags = [
    ...new Set([...choiceTags(filesChoice?.reasons), ...turnWide.map((reason) => t(FILE_TAG[reason]))]),
  ];
  const allAlreadyReverted =
    preview !== undefined &&
    preview.files.length > 0 &&
    preview.files.every((file) => file.state === 'alreadyReverted');
  // A running turn's files are known only once it stops; the files choice reverts what it changed by then.
  const filesValue = (): { text?: string; kept?: string } => {
    const keptText = kept > 0 ? t('{{count}} kept', { count: kept }) : undefined;
    if (filesGo && reverted > 0) return { text: t('{{count}} reverted', { count: reverted }), kept: keptText };
    if (filesGo && preview?.stoppedWork.runningTurn) return { text: t('Reverted once stopped'), kept: keptText };
    if (blockedTags.length === 0 && allAlreadyReverted) return { text: t('Already reverted') };
    if (blockedTags.length === 0 && preview?.files.length === 0) return { text: t('No changes') };
    return { kept: [t('Cannot be reverted'), ...blockedTags].join(' · ') };
  };
  const filesRow = preview ? filesValue() : undefined;
  const excluded = [
    ...new Set((preview?.notCoveredScopes ?? []).map((entry) => t(NOT_COVERED_TAG[entry.scope][entry.reason]))),
  ];
  return (
    <PaneDialogLayer anchor={anchorRef} onClose={onCancel}>
      <section
        className="mx-dialog message-undo-dialog"
        role="alertdialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-describedby={sentenceId}
        onKeyDown={containDialogTab}
      >
        <header>
          <h2 id={titleId}>{t('Action: Undo')}</h2>
        </header>
        <div className="mx-dialog-body">
          {error ? (
            <>
              <p id={sentenceId} className="message-undo-error" role="alert">
                {error.line}
              </p>
              {error.details && error.details.length > 0 && (
                <details className="message-undo-more">
                  <summary>
                    <ChevronRight size={12} aria-hidden="true" />
                    {t('More details')}
                  </summary>
                  <ul className="message-undo-details">
                    {error.details.map((line) => (
                      <li key={line}>{line}</li>
                    ))}
                  </ul>
                </details>
              )}
            </>
          ) : !preview ? (
            <p id={sentenceId} className="message-undo-loading mx-empty-state" ref={emptyStateHost} role="status">
              {t('Loading…')}
            </p>
          ) : (
            <>
              {changed && (
                <p className="message-undo-changed" role="status">
                  {t('Conversation changed')}
                </p>
              )}
              <dl id={sentenceId} className="message-undo-facts">
                <div>
                  <dt>{t('Conversation')}</dt>
                  <dd>
                    {t('{{count}} turns removed', { count: preview.removedTurns })}
                    {conversationBlocked.length > 0 && (
                      <span className="message-undo-kept"> · {conversationBlocked.join(' · ')}</span>
                    )}
                  </dd>
                </div>
                {discarded > 0 && (
                  <div>
                    <dt>{t('Queued messages')}</dt>
                    <dd>{t('{{count}} removed', { count: discarded })}</dd>
                  </div>
                )}
                <div>
                  <dt>{t('Files')}</dt>
                  <dd>
                    {filesRow?.text}
                    {filesRow?.text && filesRow.kept && ', '}
                    {filesRow?.kept && <span className="message-undo-kept">{filesRow.kept}</span>}
                  </dd>
                </div>
                {excluded.length > 0 && (
                  <div>
                    <dt>{t('Excluded')}</dt>
                    <dd>{excluded.join(' · ')}</dd>
                  </div>
                )}
              </dl>
              {forceOffered && (
                <fieldset className="message-undo-force">
                  <legend>{t('Files changed by hand')}</legend>
                  {forceable.length > 1 && (
                    <label>
                      <input
                        type="checkbox"
                        checked={pickedCount === forceable.length}
                        ref={(input) => {
                          if (input) input.indeterminate = pickedCount > 0 && pickedCount < forceable.length;
                        }}
                        onChange={(event) => pick(forcePaths, event.currentTarget.checked)}
                      />
                      <span>{t('All')}</span>
                    </label>
                  )}
                  <ul data-nested={forceable.length > 1 ? 'true' : undefined}>
                    {forceable.map((file) => (
                      <li key={file.path}>
                        <label>
                          <input
                            type="checkbox"
                            checked={picked.includes(file.path)}
                            onChange={(event) => pick([file.path], event.currentTarget.checked)}
                          />
                          <span>{filePath(file)}</span>
                        </label>
                      </li>
                    ))}
                  </ul>
                  {force && <p className="message-undo-force-note">{t('Reapply brings your edits back')}</p>}
                </fieldset>
              )}
              {details.length > 0 && (
                <details className="message-undo-more">
                  <summary>
                    <ChevronRight size={12} aria-hidden="true" />
                    {preview.files.length > 0
                      ? t('{{count}} files', { count: preview.files.length })
                      : t('More details')}
                  </summary>
                  <ul className="message-undo-details">
                    {details.map((line, index) => (
                      // biome-ignore lint/suspicious/noArrayIndexKey: queued texts may repeat; the list is rebuilt whole
                      <li key={index}>
                        {line.text}
                        {line.tag && (
                          <>
                            {' '}
                            <span className="message-undo-tag">{line.tag}</span>
                          </>
                        )}
                      </li>
                    ))}
                  </ul>
                </details>
              )}
              {limits.length > 0 && (
                <p className="message-undo-limit">{t('Not reverted: {{items}}', { items: limits.join(' · ') })}</p>
              )}
            </>
          )}
        </div>
        <footer>
          {/* biome-ignore lint/a11y/noAutofocus: a destructive confirmation opens on its safe choice */}
          <button type="button" className="secondary" autoFocus onClick={onCancel}>
            {t('Cancel')}
          </button>
          <button type="button" disabled={!conversationChoice?.available} onClick={() => onConfirm('conversationOnly')}>
            {t('Conversation only')}
          </button>
          <button
            type="button"
            className="danger"
            disabled={!filesGo}
            onClick={() => onConfirm('conversationAndFiles', force)}
          >
            {t('Conversation + files')}
          </button>
        </footer>
      </section>
    </PaneDialogLayer>
  );
}
