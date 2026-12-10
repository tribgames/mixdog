import { ArrowUpRight, Check, ChevronDown, ChevronRight, FileDiff, Redo2, Undo2, X } from 'lucide-react';
import {
  createContext,
  memo,
  type MouseEvent as ReactMouseEvent,
  type ReactNode,
  type RefObject,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { t } from './i18n';
import { errorMessageText, type ScreenNotice, screenNoticeProps } from './ErrorNotice';
import { useMessageUndo } from './message-undo';
import { turnChangesRefusal } from './turn-changes-refusal';
import { showDesktopToast, showErrorToast, showNoticeToast } from './desktop-toasts';
import { resolveAbsoluteLocalPath } from './local-link-resolver';
import { publishReviewInvalidation } from './review-invalidation';
import { SetiFileIcon } from './SetiFileIcon';
import { requestSessionDiffTurn } from './session-diff-focus';
import { DiffStats } from './diff-stats';
import { ownedFocus } from './own-scroll-writes';
import { isAbsolutePath } from './session-diff-model';
import { defaultSessionLaneStore, useSessionLane } from './session-lane-store';
import { MarkdownProjectContext } from './MarkdownLink';
import { transcriptDockInset } from './transcript-list-dock-inset';
import { HeightSeat } from './transcript-height-motion';
import type { TranscriptRowModel } from './transcript-rows';
import {
  decodeTurnEndChanges,
  fileIdentity,
  invokeTurnChanges,
  REAPPLY_TURN_CHANGES_CAPABILITY,
  REVERT_TURN_CHANGES_CAPABILITY,
  splitChangePath,
  turnChangeOpenPath,
  turnChangesTitle,
  turnChangesTotals,
  allChangesVisualized,
  type DrawnTurnChanges,
  listedTurnChanges,
  recordedTurnChanges,
  useDrawnTurnChanges,
  usePendingTurnChanges,
  turnCardHeld,
  useTurnChanges,
  visibleTurnChangeRows,
  type TurnChangesCapability,
  type TurnChangesFile,
  type TurnChangesRef,
  type TurnChangesReply,
  type TurnRecord,
  type TurnUndoSummary,
  turnUndoSummary,
  turnUndoToastText,
} from './turn-changes-model';

/** What the transcript hands every card: its session, whether that session is
 *  busy, whether its latest turn is still running, and the pane's routes. */
export type TurnChangesSurface = {
  sessionId: string;
  busy: boolean;
  /** The turn the transcript's last end closed still runs (the session has
   *  not been idle since, and nothing is past that end): the trailing card
   *  is its own and stays hidden. */
  turnRunning: boolean;
  /** Whether the trailing card's checkpoint has already stood while the session was idle. */
  trailingCheckpointShown?: boolean;
  /** Opens the pane's session diff (the composer files segment's route). */
  onOpenSessionDiff?: () => void;
  onOpenFile?: (project: string, rel: string, line?: number, accessToken?: string) => void;
};

export const TurnChangesContext = createContext<TurnChangesSurface | null>(null);

/** The cards (by checkpoint) of one session view whose read gave another height than the row was presented with,
 *  while the row was in view: the row keeps what it shows, also when it is mounted again, until it is out of view.
 *  The set is the view's own, and goes with it. */
export const TurnCardsWithheldContext = createContext<Set<string> | null>(null);

/** The reply each changes card of one session view draws, which the preview card beside it draws from too
 *  (`createDrawnTurnChanges`). The view's own, and goes with it. */
export const TurnCardsDrawnContext = createContext<DrawnTurnChanges | null>(null);

/** The rows of the transcript a card stands in: what its turn's own records say it changed (`recordedTurnChanges`). */
export const TurnRowsContext = createContext<(() => readonly TranscriptRowModel[]) | null>(null);

/** The recorded turn a tool round belongs to: its file links open that turn's
 *  changes, listed as its card lists them. `checkpointId` is '' while the turn
 *  runs, or without one. */
export type ToolTurn = TurnRecord & { visualized?: readonly string[] };

const ToolTurnContext = createContext<ToolTurn>({ checkpointId: '', boundary: '' });

export const useToolTurn = () => useContext(ToolTurnContext);

export function ToolTurnProvider({ checkpointId, boundary, visualized, children }: ToolTurn & { children: ReactNode }) {
  const turn = useMemo(() => ({ checkpointId, boundary, visualized }), [checkpointId, boundary, visualized]);
  return <ToolTurnContext.Provider value={turn}>{children}</ToolTurnContext.Provider>;
}

const NO_FILES: readonly TurnChangesFile[] = [];
type ActivateChange = (event: ReactMouseEvent, file: TurnChangesFile | null) => void;
type MutateChanges = (capability: TurnChangesCapability, file: string | null, success: string) => void;

/** A per-file action: revert an applied file, or reapply a reverted one. */
function fileActionOf(file: TurnChangesFile) {
  const target = { file: file.path };
  if (file.state === 'reverted') {
    return {
      reapply: true,
      capability: REAPPLY_TURN_CHANGES_CAPABILITY,
      success: t('Reapplied {{file}}', target),
      trigger: t('Reapply {{file}}', target),
      tooltip: t('Reapply file from this turn'),
      group: t('Confirm reapplying {{file}} from this turn', target),
      cancel: t('Cancel reapply'),
      confirm: t('Confirm reapply of {{file}}', target),
      confirmTooltip: t('Reapply file from this turn'),
    } as const;
  }
  return {
    reapply: false,
    capability: REVERT_TURN_CHANGES_CAPABILITY,
    success: t('Reverted {{file}}', target),
    trigger: t('Revert {{file}}', target),
    tooltip: t('Revert file to turn start'),
    group: t('Confirm reverting {{file}} to the start of this turn', target),
    cancel: t('Cancel revert'),
    confirm: t('Confirm revert of {{file}}', target),
    confirmTooltip: t('Revert to turn start'),
  } as const;
}

/** The cancel / confirm pair of the composer turn review's confirm step. */
function ConfirmControl({
  group,
  cancel,
  confirm,
  confirmTooltip,
  danger,
  groupRef,
  onCancel,
  onConfirm,
}: {
  group: string;
  cancel: string;
  confirm: string;
  confirmTooltip: string;
  danger: boolean;
  groupRef?: RefObject<HTMLSpanElement | null>;
  onCancel(): void;
  onConfirm(): void;
}) {
  return (
    // biome-ignore lint/a11y/useSemanticElements: inline span inside a row; a fieldset would change layout and DOM
    <span className="turn-review-confirm" role="group" aria-label={group} ref={groupRef}>
      <button
        type="button"
        className="turn-review-revert"
        aria-label={cancel}
        data-tooltip={t('Cancel')}
        onClick={onCancel}
      >
        <X size={12} />
      </button>
      <button
        type="button"
        className={danger ? 'turn-review-revert danger' : 'turn-review-revert'}
        aria-label={confirm}
        data-tooltip={confirmTooltip}
        onClick={onConfirm}
      >
        <Check size={12} />
      </button>
    </span>
  );
}

/** Per-file revert or reapply, behind the confirm step. */
function FileActionControl({
  file,
  confirming,
  blockedReason,
  pressable,
  setConfirmFile,
  onMutate,
}: {
  file: TurnChangesFile;
  confirming: boolean;
  blockedReason: string;
  /** The card takes a press on a blocked control (it updates the card): the control still sends it. */
  pressable: boolean;
  setConfirmFile(path: string): void;
  onMutate: MutateChanges;
}) {
  const action = fileActionOf(file);
  const disabled = Boolean(blockedReason) || !file.revertable;
  const showConfirm = confirming && !disabled;
  const triggerRef = useRef<HTMLButtonElement>(null);
  const groupRef = useRef<HTMLSpanElement>(null);
  const cardRef = useRef<Element | null>(null);
  // Focus follows the swap: into the confirm pair on entry, back to the
  // trigger once it leaves (the trigger is disabled while a mutation runs, so
  // the restore waits until it can take focus).
  const restoreFocus = useRef(false);
  useEffect(() => {
    cardRef.current = (triggerRef.current ?? groupRef.current)?.closest('.turn-changes-card') ?? cardRef.current;
    if (showConfirm) {
      restoreFocus.current = true;
      if (!groupRef.current?.contains(document.activeElement)) ownedFocus(groupRef.current?.querySelector('button'));
    } else if (restoreFocus.current && triggerRef.current && !triggerRef.current.disabled) {
      restoreFocus.current = false;
      ownedFocus(triggerRef.current);
    }
  });
  // The row went away (the file left the list) while focus was owed to it:
  // land on the card's header button instead of the document, without scrolling the reader up to a header above them.
  useEffect(
    () => () => {
      if (restoreFocus.current)
        cardRef.current?.querySelector<HTMLElement>('.turn-changes-summary')?.focus({ preventScroll: true });
    },
    []
  );
  if (showConfirm) {
    return (
      <ConfirmControl
        groupRef={groupRef}
        group={action.group}
        cancel={action.cancel}
        confirm={action.confirm}
        confirmTooltip={action.confirmTooltip}
        danger={!action.reapply}
        onCancel={() => setConfirmFile('')}
        onConfirm={() => onMutate(action.capability, file.path, action.success)}
      />
    );
  }
  const fileBlocked = blockedReason || (file.revertable ? '' : file.reason || '');
  return (
    <>
      {action.reapply && <span className="turn-changes-state">{t('Undone')}</span>}
      <button
        ref={triggerRef}
        type="button"
        className={action.reapply ? 'turn-review-revert turn-changes-reapply' : 'turn-review-revert'}
        aria-label={action.trigger}
        data-tooltip={fileBlocked || action.tooltip}
        disabled={disabled && !pressable}
        aria-disabled={disabled && pressable ? true : undefined}
        onClick={() => setConfirmFile(file.path)}
      >
        {action.reapply ? <Redo2 size={12} /> : <Undo2 size={12} />}
      </button>
    </>
  );
}

/** Why a turn's undo and reapply wait on its session; '' when nothing there holds them. */
function sessionBlockedReason(archived: boolean | undefined, undoLocked: boolean, busy: boolean): string {
  if (archived) return t('Conversation compacted');
  if (undoLocked) return t('Unavailable while undoing');
  return busy ? t('Unavailable while the session is busy') : '';
}

/** The card's state beside its action: every file undone, or how many of them. */
function undoneLabel(files: readonly TurnChangesFile[]): string {
  const undone = files.filter((file) => file.state === 'reverted').length;
  if (undone === 0) return '';
  return undone === files.length ? t('Undone') : t('{{count}} undone', { count: undone });
}

/** One line under the card: an undo or reapply the runtime refused, in the reader's language, with the runtime's own
 *  text behind details; or why the card waits while a message undo runs. */
function TurnChangesLine({ notice, onDismiss }: { notice: ScreenNotice; onDismiss(): void }) {
  const [open, setOpen] = useState(false);
  const { summary, failed, error } = screenNoticeProps(notice);
  const raw = error ? errorMessageText(error) : '';
  return (
    <HeightSeat motionKey={open}>
      <div className="turn-changes-line" data-tone="warn" role="alert">
        <div className="turn-changes-line-row">
          <span>{summary || failed || raw}</span>
          {raw && (summary || failed) && (
            <button
              type="button"
              className="turn-changes-line-more"
              aria-expanded={open}
              onClick={() => setOpen(!open)}
            >
              <ChevronRight size={11} aria-hidden="true" data-open={open} />
              {t('More details')}
            </button>
          )}
          <button type="button" className="turn-changes-line-close" aria-label={t('Dismiss')} onClick={onDismiss}>
            <X size={12} aria-hidden="true" />
          </button>
        </div>
        {open && raw && <p className="turn-changes-line-detail">{raw}</p>}
      </div>
    </HeightSeat>
  );
}

/** One line under the card after an undo or reapply: what it did, and behind a toggle the files it left alone and what
 *  undo never covers. */
function TurnUndoResultLine({ summary, onDismiss }: { summary: TurnUndoSummary; onDismiss(): void }) {
  const [open, setOpen] = useState(false);
  const hasDetail = summary.leftAlone.length > 0 || Boolean(summary.snapshotFailed || summary.notCovered);
  return (
    <HeightSeat motionKey={open}>
      <div
        className="turn-changes-line turn-changes-result"
        data-tone={summary.tone === 'warn' ? 'warn' : undefined}
        role="status"
      >
        <div className="turn-changes-line-row">
          <span>{summary.text}</span>
          {hasDetail && (
            <button
              type="button"
              className="turn-changes-line-more"
              aria-expanded={open}
              onClick={() => setOpen(!open)}
            >
              <ChevronRight size={11} aria-hidden="true" data-open={open} />
              {summary.leftAlone.length > 0 ? t('Show files') : t('More details')}
            </button>
          )}
          <button type="button" className="turn-changes-line-close" aria-label={t('Dismiss')} onClick={onDismiss}>
            <X size={12} aria-hidden="true" />
          </button>
        </div>
        {open && summary.snapshotFailed && <p className="turn-changes-result-scope">{summary.snapshotFailed}</p>}
        {open && summary.leftAlone.length > 0 && (
          <ul className="turn-changes-result-files">
            {summary.leftAlone.map((entry) => (
              <li key={entry.path}>
                <span className="turn-changes-result-path">{entry.path}</span>
                <span className="turn-changes-result-reason">{entry.reason}</span>
                {entry.detail && <span className="turn-changes-result-detail">{entry.detail}</span>}
              </li>
            ))}
          </ul>
        )}
        {open && summary.notCovered && <p className="turn-changes-result-scope">{summary.notCovered}</p>}
      </div>
    </HeightSeat>
  );
}

/** An undo or reapply's outcome as a toast, where no card shows its line. */
function showTurnUndoToast(summary: TurnUndoSummary): void {
  showDesktopToast(turnUndoToastText(summary), summary.tone === 'warn' ? 'warn' : 'success');
}

/** Whether a whole-turn Undo/Reapply on `read` would mutate any file not currently visible on the turn's card or
 *  visualize tiles. View-only (`revertable: false`) extra files do not trigger this because turn Undo skips them. */
function hasUnshownActionableFiles(
  read: TurnChangesReply,
  visibleFiles: readonly TurnChangesFile[],
  excluded: readonly string[] | undefined,
  fallbackRoot: string
): boolean {
  if (read.status !== 'ready') return false;
  const action = turnActionOf(read);
  if (!action.enabled) return false;
  const root = read.root || fallbackRoot;
  const visible = new Set<string>();
  for (const file of visibleFiles) visible.add(fileIdentity(root, file.path));
  if (excluded) {
    for (const target of excluded) visible.add(fileIdentity(root, target));
  }
  return read.files.some(
    (file) =>
      file.revertable &&
      (action.reapply ? file.state === 'reverted' : file.state !== 'reverted') &&
      !visible.has(fileIdentity(root, file.path))
  );
}

/** Whole-turn Undo, or Reapply once the turn is fully undone. */
function turnActionOf({ canUndo, canReapply, reason }: Pick<TurnChangesReply, 'canUndo' | 'canReapply' | 'reason'>) {
  if (canReapply && !canUndo) {
    return {
      reapply: true,
      enabled: true,
      capability: REAPPLY_TURN_CHANGES_CAPABILITY,
      label: t('Reapply'),
      tooltip: t('Reapply the changes from this turn'),
      success: t('Changes reapplied'),
    } as const;
  }
  return {
    reapply: false,
    enabled: canUndo,
    capability: REVERT_TURN_CHANGES_CAPABILITY,
    label: t('Action: Undo'),
    tooltip: (canUndo ? '' : reason) || t('Undo the changes from this turn'),
    success: t('Changes undone'),
  } as const;
}

function TurnActionButton({
  canUndo,
  canReapply,
  reason,
  blockedReason,
  pressable = false,
  readState,
  onMutate,
}: Pick<TurnChangesReply, 'canUndo' | 'canReapply' | 'reason'> & {
  blockedReason: string;
  /** The card takes a press on a blocked control (it retries a failed/stalled read): the control still sends it. */
  pressable?: boolean;
  readState?: 'failed' | 'stalled';
  onMutate: MutateChanges;
}) {
  const action = turnActionOf({ canUndo, canReapply, reason });
  const blocked = Boolean(blockedReason) || !action.enabled;
  return (
    <button
      type="button"
      className="turn-changes-action"
      disabled={blocked && !pressable}
      aria-disabled={blocked && pressable ? true : undefined}
      data-read={readState}
      data-tooltip={blockedReason || action.tooltip}
      aria-label={action.label}
      onClick={() => onMutate(action.capability, null, action.success)}
    >
      <span className="turn-changes-label">{action.label}</span>
      {action.reapply ? <Redo2 size={11} aria-hidden="true" /> : <Undo2 size={11} aria-hidden="true" />}
    </button>
  );
}

/** The header's summary button: icon, then title and totals on one line. */
function TurnChangesSummary({ files, activate }: { files: readonly TurnChangesFile[]; activate: ActivateChange }) {
  const totals = turnChangesTotals(files);
  return (
    <button type="button" className="turn-changes-summary" onClick={(event) => activate(event, null)}>
      <span className="turn-changes-icon" aria-hidden="true">
        <FileDiff size={14} />
      </span>
      <span className="turn-changes-title">
        <strong>{turnChangesTitle(files)}</strong>
        <DiffStats additions={totals.additions} deletions={totals.deletions} />
      </span>
    </button>
  );
}

function TurnChangesFileRow({
  file,
  activate,
  action,
}: {
  file: TurnChangesFile;
  activate: ActivateChange;
  action: ReactNode;
}) {
  const { base, directory } = splitChangePath(file.path);
  const outside = isAbsolutePath(file.path);
  return (
    <li
      className="turn-changes-file"
      data-reverted={file.state === 'reverted' ? 'true' : file.state === 'unknown' ? 'unknown' : 'false'}
      data-outside-tools={file.outsideTools ? 'true' : undefined}
    >
      <button
        type="button"
        className="turn-changes-file-main"
        title={file.path}
        onClick={(event) => activate(event, file)}
      >
        <SetiFileIcon name={base} className="turn-changes-file-icon" />
        {!outside && directory && <span className="turn-changes-prefix">{directory}</span>}
        <span className="turn-changes-base">{base}</span>
        <DiffStats additions={file.additions} deletions={file.deletions} />
      </button>
      <span className="turn-changes-file-actions">{action}</span>
    </li>
  );
}

function moreFilesLabel(expanded: boolean, hidden: number): string {
  if (expanded) return t('Collapse files');
  if (hidden === 1) return t('Show 1 more file');
  return t('Show {{count}} more files', { count: hidden });
}

/** The listed rows plus the Show more / Collapse toggle. The rows ease open and shut; the toggle sits under them, so
 *  a focused toggle stays in view as they move. */
function TurnChangesFileList({
  files,
  renderRow,
  trial,
}: {
  files: readonly TurnChangesFile[];
  renderRow(file: TurnChangesFile): ReactNode;
  /** Laid out only to be measured (a read tried on the card): no motion starts. */
  trial: boolean;
}) {
  const [expanded, setExpanded] = useState(false);
  const { rows, hidden } = visibleTurnChangeRows(files, expanded);
  if (rows.length === 0) return null;
  return (
    <div className="turn-changes-files">
      <HeightSeat motionKey={rows.length} trial={trial}>
        <ul className="turn-changes-file-rows">{rows.map((file) => renderRow(file))}</ul>
      </HeightSeat>
      {(hidden > 0 || expanded) && (
        <div className="turn-changes-more-row">
          <button
            type="button"
            className="turn-changes-more"
            aria-expanded={expanded}
            onClick={() => setExpanded((value) => !value)}
          >
            {moreFilesLabel(expanded, hidden)}
            <ChevronDown size={11} aria-hidden="true" data-open={expanded ? 'true' : 'false'} />
          </button>
        </div>
      )}
    </div>
  );
}

/** Undo / Reapply calls, their error, and the per-file confirm step. */
function useTurnChangesMutation({
  sessionId,
  checkpointId,
  busy,
  adopt,
  invalidate,
}: {
  sessionId: string;
  checkpointId: string;
  busy: boolean;
  adopt(next: TurnChangesReply): void;
  invalidate(): void;
}) {
  const [confirmFile, setConfirmFile] = useState('');
  const [mutating, setMutating] = useState(false);
  const [error, setError] = useState<ScreenNotice>('');
  const [result, setResult] = useState<TurnUndoSummary | null>(null);
  // An answer landing after the card that asked is gone (the session switched, the row left) still reaches the user.
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);
  const mutate = (revision: number, capability: TurnChangesCapability, file: string | null, success: string) => {
    if (mutating || busy) return;
    setMutating(true);
    setError('');
    setResult(null);
    setConfirmFile('');
    void invokeTurnChanges(capability, [checkpointId, file, revision], sessionId)
      .then((next) => {
        adopt(next);
        // The worktree moved: every Git surface (Source Control, the Changes chip) re-reads.
        window.dispatchEvent(new Event('mixdog:git-changed'));
        publishReviewInvalidation(sessionId);
        const summary = turnUndoSummary(next, capability === REAPPLY_TURN_CHANGES_CAPABILITY, success);
        if (mounted.current) setResult(summary);
        else showTurnUndoToast(summary);
      })
      .catch((reason: unknown) => {
        // The runtime refuses a stale revision (another client changed the
        // turn): keep the message and reread, so a retry uses the current one.
        setError(turnChangesRefusal(reason, capability !== REVERT_TURN_CHANGES_CAPABILITY));
        invalidate();
      })
      .finally(() => setMutating(false));
  };
  return { confirmFile, setConfirmFile, mutating, error, setError, result, setResult, mutate };
}

/** Ctrl/Cmd+click opens the file; a click opens the diff pane on this turn's
 *  own changes (on the file, or on every file for the header), or the file
 *  when there is no diff route. */
function activateTurnChange(
  event: ReactMouseEvent,
  file: TurnChangesFile | null,
  surface: TurnChangesSurface,
  record: TurnRecord,
  root: string,
  visualized: readonly string[] | undefined
) {
  const openFile = (target: TurnChangesFile) => {
    const onOpenFile = surface.onOpenFile;
    const path = turnChangeOpenPath(target);
    if (!onOpenFile || !path) return;
    if (isAbsolutePath(path)) {
      void resolveAbsoluteLocalPath(path, surface.sessionId)
        .then((resolved) => {
          if (resolved.directory) return;
          if (resolved.accessToken) onOpenFile(resolved.project, resolved.path, undefined, resolved.accessToken);
          else onOpenFile(resolved.project, resolved.path);
        })
        .catch((error: unknown) => {
          showErrorToast(t('Unable to open file'), error);
        });
      return;
    }
    if (root) onOpenFile(root, path);
  };
  if (file && (event.ctrlKey || event.metaKey)) {
    event.preventDefault();
    openFile(file);
    return;
  }
  if (!surface.onOpenSessionDiff) {
    if (file) openFile(file);
    return;
  }
  requestSessionDiffTurn(surface.sessionId, record, file?.path ?? '', { visualized });
  surface.onOpenSessionDiff();
}

function TurnChangesCardBody({
  surface,
  checkpointId,
  boundary,
  trailing,
  reclosed,
  archived,
  changes,
  frame,
  visualized,
  visualizedFor,
}: {
  surface: TurnChangesSurface;
  frame?: (card: ReactNode) => ReactNode;
  visualized?: readonly string[];
  visualizedFor?: (reply: TurnChangesReply) => readonly string[] | undefined;
} & TurnChangesRef) {
  const { sessionId } = surface;
  const undoLocked = useMessageUndo()?.locked === true;
  const running = turnCardHeld(
    { checkpointId, boundary, trailing, reclosed },
    surface.turnRunning,
    surface.trailingCheckpointShown
  );
  const {
    reply: answered,
    error,
    stalled,
    adopt,
    invalidate,
  } = useTurnChanges({
    sessionId,
    checkpointId,
    boundary,
    enabled: !running,
  });
  // When `turndone` carries the core's sealed change list (`changes`), frame 1 draws the complete card (including
  // shell-made changes) and `getTurnChanges` only enables Undo/Reapply in place at the exact same height. Until the
  // core delivers it (or for legacy turns), frame 1 draws from the turn's edit/write rows; if the read answers with
  // a different height while the row is in view, the row holds its height (zero shift), applies live Undo/file state
  // in place so the first press on Undo works, and shows a visible inline update control (in the card header, or in
  // the turn's footer when no card was drawn) so every changed file is reachable without scrolling.
  const rowsOf = useContext(TurnRowsContext);
  const project = useContext(MarkdownProjectContext) || '';
  const withheld = useContext(TurnCardsWithheldContext);
  // The turn end the row was first drawn from. The core amends a stored end later (a seal that completed late, an
  // undo on another device, cleared or evicted history): that is read again, so it lands under the same no-shift
  // rule as any other read instead of redrawing a row in view.
  const changesKey = useMemo(() => (changes === undefined ? '' : JSON.stringify(changes)), [changes]);
  const drawnEnd = useRef<{ key: string; changes: typeof changes } | null>(null);
  if (!running && drawnEnd.current === null) drawnEnd.current = { key: changesKey, changes };
  const endSource = drawnEnd.current ? drawnEnd.current.changes : changes;
  const amended = drawnEnd.current !== null && drawnEnd.current.key !== changesKey;
  const reread = useRef('');
  // biome-ignore lint/correctness/useExhaustiveDependencies: invalidate forgets this checkpoint's read, whichever render made it
  useEffect(() => {
    if (!amended || reread.current === changesKey) return;
    reread.current = changesKey;
    invalidate();
  }, [amended, changesKey]);
  const endChanges = useMemo(
    () => (endSource !== undefined ? decodeTurnEndChanges(checkpointId, endSource, project) : null),
    [checkpointId, endSource, project]
  );
  // The record is gone (its age or the session's budget) while the turn end still tells what the turn changed:
  // the card stays as the turn's history, with nothing left to undo.
  const read = useMemo(
    () =>
      answered?.status === 'missing' && endChanges
        ? {
            ...endChanges,
            files: endChanges.files.map((entry) => ({ ...entry, revertable: false })),
            canUndo: false,
            canReapply: false,
            reason: t('This turn\u2019s change record is no longer kept.'),
          }
        : answered,
    [answered, endChanges]
  );
  const records = useRef<TurnChangesReply | null | undefined>(undefined);
  if (
    endChanges === null &&
    records.current === undefined &&
    !running &&
    rowsOf &&
    (read === null || withheld?.has(checkpointId))
  ) {
    records.current = recordedTurnChanges(rowsOf(), checkpointId, project);
  }
  const recorded = endChanges ?? records.current ?? null;
  /** The read the row shows; null while it shows the turn-end / records' card (or none). */
  const [given, setGiven] = useState<TurnChangesReply | null>(() => (withheld?.has(checkpointId) ? null : read));
  /** The read kept back from the row. */
  const [held, setHeld] = useState<TurnChangesReply | null>(() => (withheld?.has(checkpointId) ? read : null));
  /** A read neither shown nor kept back: this render lays it out to be measured. */
  const trying = read !== null && read !== given && read !== held;
  const superseded = read !== null && read === held;
  const acted = useRef(false);
  const seat = useRef<HTMLElement | null>(null);
  const shownHeight = useRef<number | null>(null);
  const take = (next: TurnChangesReply): void => {
    acted.current = false;
    withheld?.delete(checkpointId);
    setHeld(null);
    setGiven(next);
  };
  /** Whether a change of this card's height would move rows the reader is looking at. `left`: the row was left
   *  with its read kept back, so a pane coming back shows it as it was. */
  const displaces = (left: boolean): boolean => {
    const row = seat.current?.closest<HTMLElement>('.transcript-virtual-row');
    const view = row?.closest<HTMLElement>('.transcript');
    if (!row || !view || acted.current) return false;
    if (!left && row.closest('[data-transcript-entering]')) return false;
    const box = row.getBoundingClientRect();
    const port = view.getBoundingClientRect();
    // A row with no box (its pane is not rendered) says nothing of where it is.
    if (box.height <= 0 || port.height <= 0) return true;
    // What the dock floating over the viewport's bottom covers is out of view.
    const bottom = port.bottom - transcriptDockInset(view);
    return box.bottom > port.top && box.top < bottom;
  };
  const seatHeight = (): number => seat.current?.getBoundingClientRect().height ?? 0;
  /** How many tiles the turn's preview card draws beside this card for `of` (the files it takes out of it). */
  const previewCount = (of: TurnChangesReply | null): number =>
    of?.status === 'ready' && visualizedFor ? (visualizedFor(of)?.length ?? 0) - (visualized?.length ?? 0) : 0;
  useLayoutEffect(() => {
    if (running) return;
    const height = seatHeight();
    if (!trying) {
      shownHeight.current = height;
      return;
    }
    const previews = previewCount(given ?? recorded);
    const same = height === shownHeight.current && previewCount(read) === previews;
    if (shownHeight.current === null || same || !displaces(false)) {
      shownHeight.current = height;
      take(read);
    } else {
      withheld?.add(checkpointId);
      setHeld(read);
    }
  });
  // biome-ignore lint/correctness/useExhaustiveDependencies: displaces and take read the row as it stands
  useLayoutEffect(() => {
    if (!superseded) return undefined;
    const row = seat.current?.closest('.transcript-virtual-row');
    const give = (): void => take(read);
    if (!row || typeof IntersectionObserver === 'undefined' || !displaces(true)) {
      give();
      return undefined;
    }
    withheld?.add(checkpointId);
    const leftView = new IntersectionObserver((entries) => {
      if (entries.some((entry) => !entry.isIntersecting && entry.boundingClientRect.height > 0)) give();
    });
    leftView.observe(row);
    // The reader scrolls the list back to its end: the card changes as the reader's own scroll lands.
    const view = row.closest<HTMLElement>('.transcript');
    const follows = view
      ? new MutationObserver(() => {
          if (view.dataset.following === 'true' || !displaces(true)) give();
        })
      : null;
    if (view && follows) follows.observe(view, { attributes: true, attributeFilter: ['data-following'] });
    // A row left with no box (its pane hidden) takes one again when the pane returns: where it is then decides.
    const boxed = new ResizeObserver(() => {
      if (!displaces(true)) give();
    });
    boxed.observe(row);
    return () => {
      leftView.disconnect();
      follows?.disconnect();
      boxed.disconnect();
    };
  }, [superseded, read, withheld, checkpointId]);
  const drawn = given ?? recorded;
  const drawnCards = useContext(TurnCardsDrawnContext);
  const drawer = useRef({});
  const reply = trying ? read : drawn;
  const fromRecords = !trying && given === null && recorded !== null;
  const mutation = useTurnChangesMutation({
    sessionId,
    checkpointId,
    busy: surface.busy || Boolean(archived),
    adopt: (next) => {
      // The reader acted on the card: its answer is the card's, whatever its height.
      acted.current = true;
      adopt(next);
    },
    invalidate,
  });
  // Old records kept no counts for an outside-root file: the transcript's own
  // edit completes them, as in the session pane and the island.
  const needsCounts = Boolean(
    reply?.files.some((file) => file.unmeasured) || read?.files.some((file) => file.unmeasured)
  );
  const lane = useSessionLane(sessionId, defaultSessionLaneStore, undefined, needsCounts);
  const unread = fromRecords && !superseded && Boolean(error || stalled);
  // Drawn classification never flips on a failed or stalled read: visible previews stay previews.
  useLayoutEffect(() => {
    if (!running && !trying) drawnCards?.note(sessionId, checkpointId, drawer.current, drawn);
  });
  useLayoutEffect(
    () => () => drawnCards?.release(sessionId, checkpointId, drawer.current),
    [drawnCards, sessionId, checkpointId]
  );
  // A file the turn showed as a visualize card stands as that card, not as a
  // diff; Undo still covers the whole turn from this card (or, when every
  // file was shown, from the visualize card: TurnChangesUndo).
  const excluded = useMemo(
    () => (reply && reply.status === 'ready' && visualizedFor ? visualizedFor(reply) : visualized),
    [reply, visualizedFor, visualized]
  );
  const countItems = needsCounts ? lane?.items : undefined;
  const listed = useMemo(
    () =>
      reply && reply.status === 'ready' ? listedTurnChanges(reply.files, countItems, excluded, reply.root) : NO_FILES,
    [reply, countItems, excluded]
  );
  const readExcluded = useMemo(
    () => (superseded && read.status === 'ready' && visualizedFor ? visualizedFor(read) : visualized),
    [superseded, read, visualizedFor, visualized]
  );
  const readListed = useMemo(
    () =>
      superseded && read.status === 'ready'
        ? listedTurnChanges(read.files, countItems, readExcluded, read.root)
        : NO_FILES,
    [superseded, read, countItems, readExcluded]
  );
  const readPreviewCount = superseded ? previewCount(read) : 0;
  const drawnPreviewCount = superseded ? previewCount(drawn) : 0;
  const needsFooterPill =
    !running && !trying && superseded && listed.length === 0 && (readListed.length > 0 || readPreviewCount > 0);
  useLayoutEffect(() => {
    if (running || trying) return;
    if (!needsFooterPill || !read) {
      drawnCards?.notePending(sessionId, checkpointId, drawer.current, null);
      return;
    }
    const label = readListed.length > 0 ? turnChangesTitle(readListed) : t('Previews {{n}}', { n: readPreviewCount });
    drawnCards?.notePending(sessionId, checkpointId, drawer.current, {
      label,
      count: readListed.length,
      previewCount: readPreviewCount,
      reveal: () => take(read),
    });
  });
  // Overlay live per-file counts and revert state from a held read onto the drawn rows without changing row count.
  const displayedListed = useMemo(() => {
    if (!superseded || !read || read.status !== 'ready' || listed.length === 0) return listed;
    const root = read.root || reply?.root || '';
    const byId = new Map<string, TurnChangesFile>();
    for (const entry of read.files) byId.set(fileIdentity(root, entry.path), entry);
    return listed.map((entry) => {
      const live = byId.get(fileIdentity(root, entry.path));
      if (!live) return entry;
      return {
        ...entry,
        additions: live.additions,
        deletions: live.deletions,
        state: live.state,
        revertable: live.revertable,
        ...(live.outsideTools ? { outsideTools: true as const } : {}),
        ...(live.reason ? { reason: live.reason } : { reason: undefined }),
      };
    });
  }, [superseded, read, listed, reply?.root]);
  // The card coming (revealed from its turn's footer), going, taking a read with more or fewer files, or gaining or
  // losing its undo line eases its row. A read laid out only to be measured is measured at its own height and moves
  // nothing; kept, it eases from the card painted before it.
  const shownLine = mutation.error ? 'error' : mutation.result ? 'result' : '';
  const shownKey = `${!running && reply ? displayedListed.length : 0}|${undoLocked}|${shownLine}`;
  const seated = (shown: ReactNode): ReactNode => (
    <HeightSeat motionKey={shownKey} trial={trying}>
      {shown}
    </HeightSeat>
  );
  if (running) return frame ? null : seated(null);
  // No card shown, and one that may come: the row is found from here.
  if (!reply || listed.length === 0) {
    const marker = superseded || trying ? <span hidden ref={seat} /> : null;
    return frame ? marker : seated(marker);
  }

  const actionReply = superseded && read ? read : reply;
  const { revision } = actionReply;
  const unshownActionable =
    superseded && read ? hasUnshownActionableFiles(read, displayedListed, excluded, reply.root) : false;
  // Why the card's actions wait: while reading/failed/stalled, or for whole-turn Undo/Reapply when a held read
  // includes actionable files not yet shown on the card (the user must reveal them first or act per-file).
  const waitingReason = superseded ? '' : turnChangesWaitingReason(false, fromRecords, error, stalled);
  const readState = turnChangesReadState(superseded, unread, error);
  const blockedReason =
    sessionBlockedReason(archived, undoLocked, Boolean(surface.busy || mutation.mutating)) || waitingReason;
  const turnBlockedReason =
    blockedReason || (unshownActionable ? turnChangesWaitingReason(true, fromRecords, error, stalled) : '');
  const undone = undoneLabel(displayedListed);
  const mutate: MutateChanges = (capability, file, success) => mutation.mutate(revision, capability, file, success);
  const activate: ActivateChange = (event, file) => {
    activateTurnChange(event, file, surface, { checkpointId, boundary }, actionReply.root || reply.root, excluded);
  };
  /** A press on a card whose read failed or stalled asks again; a press on a disabled control does only that. */
  const pressUnread = (event: ReactMouseEvent): void => {
    const blocked = (event.target as Element).closest?.('[aria-disabled="true"]');
    if (blocked) {
      event.preventDefault();
      event.stopPropagation();
    }
    invalidate();
  };
  const extraFiles = superseded ? readListed.length - listed.length : 0;
  const updateLabel =
    extraFiles > 0
      ? extraFiles === 1
        ? t('Show 1 more file')
        : t('Show {{count}} more files', { count: extraFiles })
      : readPreviewCount > drawnPreviewCount
        ? t('Previews {{n}}', { n: readPreviewCount })
        : t('Refresh');
  const card = (
    <section
      ref={seat}
      className="turn-changes-card"
      aria-label={t('Turn changes')}
      data-file-count={displayedListed.length}
      data-source={fromRecords ? 'records' : undefined}
      data-read={readState}
      title={
        unread ? waitingReason : superseded ? turnChangesWaitingReason(true, fromRecords, error, stalled) : undefined
      }
      onClickCapture={unread ? pressUnread : undefined}
    >
      <div className="turn-changes-head">
        <TurnChangesSummary files={displayedListed} activate={activate} />
        <span className="turn-changes-trail">
          {undone && <span className="turn-changes-state">{undone}</span>}
          {superseded && read ? (
            <button
              type="button"
              className="turn-changes-update"
              data-read="updating"
              title={turnChangesWaitingReason(true, fromRecords, error, stalled)}
              onClick={() => take(read)}
            >
              {updateLabel}
            </button>
          ) : unread ? (
            <button
              type="button"
              className="turn-changes-update"
              data-read={error ? 'failed' : 'stalled'}
              title={waitingReason}
              onClick={() => invalidate()}
            >
              {t('Retry')}
            </button>
          ) : null}
          <TurnActionButton
            canUndo={actionReply.canUndo}
            canReapply={actionReply.canReapply}
            reason={actionReply.reason}
            blockedReason={turnBlockedReason}
            pressable={unread}
            onMutate={mutate}
          />
          <button
            type="button"
            className="turn-changes-view"
            aria-label={t('View changes')}
            onClick={(event) => activate(event, null)}
          >
            <span className="turn-changes-label">{t('View changes')}</span>
            <ArrowUpRight size={12} aria-hidden="true" />
          </button>
        </span>
      </div>
      <TurnChangesFileList
        files={displayedListed}
        trial={trying}
        renderRow={(file) => (
          <TurnChangesFileRow
            key={file.path}
            file={file}
            activate={activate}
            action={
              <FileActionControl
                file={file}
                confirming={mutation.confirmFile === file.path}
                blockedReason={blockedReason}
                pressable={unread}
                setConfirmFile={mutation.setConfirmFile}
                onMutate={mutate}
              />
            }
          />
        )}
      />
      {undoLocked ? (
        <p className="turn-changes-line" role="status">
          {t('Unavailable while undoing')}
        </p>
      ) : mutation.error ? (
        <TurnChangesLine notice={mutation.error} onDismiss={() => mutation.setError('')} />
      ) : (
        mutation.result && <TurnUndoResultLine summary={mutation.result} onDismiss={() => mutation.setResult(null)} />
      )}
    </section>
  );
  return frame ? frame(card) : seated(card);
}

/** Inline 24px footer button shown inside `.response-footer` when a held read found changed files on a row that
 *  painted no changes card (e.g. shell-only turn before `turndone.changes` arrives): visible immediately, zero shift. */
export function TurnChangesFooterPill({ checkpointId }: { checkpointId: string }) {
  const surface = useContext(TurnChangesContext);
  const drawnCards = useContext(TurnCardsDrawnContext);
  const pending = usePendingTurnChanges(drawnCards, surface?.sessionId ?? '', checkpointId);
  if (!pending) return null;
  return (
    <button
      type="button"
      className="turn-changes-footer-pill"
      data-read="updating"
      data-file-count={pending.count}
      data-preview-count={pending.previewCount || undefined}
      onClick={pending.reveal}
    >
      <FileDiff size={12} aria-hidden="true" />
      <span>{pending.label}</span>
    </button>
  );
}

/** A turn's changed-files card; renders nothing outside a session surface, while its turn runs, or without recorded changes. `frame` seats a shown card. */
export const TurnChangesCard = memo(function TurnChangesCard({
  turnChanges,
  frame,
  visualized,
  visualizedFor,
}: {
  turnChanges: TurnChangesRef;
  frame?: (card: ReactNode) => ReactNode;
  /** The files the turn showed as visualize cards (not listed here). */
  visualized?: readonly string[];
  /** Synchronously resolves visualized + auto-previewed paths for the active reply before paint. */
  visualizedFor?: (reply: TurnChangesReply) => readonly string[] | undefined;
}) {
  const surface = useContext(TurnChangesContext);
  if (!surface?.sessionId) return null;
  return (
    <TurnChangesCardBody
      key={`${surface.sessionId}\u0000${turnChanges.checkpointId}`}
      surface={surface}
      checkpointId={turnChanges.checkpointId}
      boundary={turnChanges.boundary}
      trailing={turnChanges.trailing}
      reclosed={turnChanges.reclosed}
      archived={turnChanges.archived}
      changes={turnChanges.changes}
      frame={frame}
      visualized={visualized}
      visualizedFor={visualizedFor}
    />
  );
});

function turnChangesWaitingReason(superseded: boolean, fromRecords: boolean, error: string, stalled: boolean): string {
  if (superseded) {
    return t('This card is being updated with the turn\u2019s recorded changes. Click it to update it now.');
  }
  if (!fromRecords) return '';
  if (error)
    return t('Reading this turn\u2019s changes failed ({{error}}). Click the card to read them again.', { error });
  if (stalled) return t('This turn\u2019s changes are still being recorded. Click the card to read them again.');
  return t('Reading this turn\u2019s changes');
}

function turnChangesReadState(
  superseded: boolean,
  unread: boolean,
  error: string
): 'updating' | 'failed' | 'stalled' | undefined {
  if (superseded) return 'updating';
  if (!unread) return undefined;
  return error ? 'failed' : 'stalled';
}

function TurnChangesUndoBody({
  surface,
  checkpointId,
  boundary,
  trailing,
  reclosed,
  archived,
  changes,
  visualized,
}: { surface: TurnChangesSurface; visualized: readonly string[] } & TurnChangesRef) {
  const { sessionId } = surface;
  const undoLocked = useMessageUndo()?.locked === true;
  const running = turnCardHeld(
    { checkpointId, boundary, trailing, reclosed },
    surface.turnRunning,
    surface.trailingCheckpointShown
  );
  const {
    reply,
    error: readError,
    stalled: readStalled,
    adopt,
    invalidate,
  } = useTurnChanges({ sessionId, checkpointId, boundary, enabled: !running });
  const mutation = useTurnChangesMutation({
    sessionId,
    checkpointId,
    busy: surface.busy || Boolean(archived),
    adopt,
    invalidate,
  });
  const { error, setError, result, setResult } = mutation;
  useEffect(() => {
    if (!error) return;
    showNoticeToast(error);
    setError('');
  }, [error, setError]);
  useEffect(() => {
    if (!result) return;
    showTurnUndoToast(result);
    setResult(null);
  }, [result, setResult]);
  // Drawn with the preview card from the reply the turn's cards stand on: its turn-end / records' until the read
  // answers; once the read answers, its live revision enables Undo without waiting for card expansion.
  const drawnReply = useDrawnTurnChanges(useContext(TurnCardsDrawnContext), sessionId, checkpointId);
  const rowsOf = useContext(TurnRowsContext);
  const project = useContext(MarkdownProjectContext) || '';
  const endChanges = useMemo(
    () => (changes !== undefined ? decodeTurnEndChanges(checkpointId, changes, project) : null),
    [checkpointId, changes, project]
  );
  const records = useRef<TurnChangesReply | null | undefined>(undefined);
  if (
    endChanges === null &&
    drawnReply === undefined &&
    !reply &&
    records.current === undefined &&
    rowsOf &&
    !running &&
    checkpointId
  ) {
    records.current = recordedTurnChanges(rowsOf(), checkpointId, project);
  }
  const recordedFallback = endChanges ?? records.current ?? null;
  const shown = drawnReply !== undefined ? drawnReply : (reply ?? recordedFallback);
  if (running || !shown || shown.status !== 'ready' || !allChangesVisualized(shown.files, visualized, shown.root))
    return null;
  const actionReply = reply?.status === 'ready' ? reply : shown;
  const unshownActionable = Boolean(
    reply?.status === 'ready' && hasUnshownActionableFiles(reply, NO_FILES, visualized, shown.root)
  );
  const readUnread = !reply && Boolean(readError || readStalled);
  const readReason = reply
    ? unshownActionable
      ? turnChangesWaitingReason(true, true, readError, readStalled)
      : ''
    : readUnread
      ? turnChangesWaitingReason(false, true, readError, readStalled)
      : t('Reading this turn\u2019s changes');
  const blockedReason =
    sessionBlockedReason(archived, undoLocked, Boolean(surface.busy || mutation.mutating)) || readReason;
  const undone = undoneLabel(actionReply.files);
  return (
    <>
      {undone && <span className="turn-changes-state">{undone}</span>}
      <TurnActionButton
        canUndo={actionReply.canUndo}
        canReapply={actionReply.canReapply}
        reason={actionReply.reason}
        blockedReason={blockedReason}
        pressable={readUnread}
        readState={readUnread ? (readError ? 'failed' : 'stalled') : undefined}
        onMutate={(capability, file, success) => {
          if (readUnread) invalidate();
          else mutation.mutate(actionReply.revision, capability, file, success);
        }}
      />
    </>
  );
}

/** The turn's Undo / Reapply on its visualize card, when every changed file
 *  was shown as a visualize card and so the changes card is not drawn. */
export function TurnChangesUndo({
  turnChanges,
  visualized,
}: {
  turnChanges: TurnChangesRef;
  visualized: readonly string[];
}) {
  const surface = useContext(TurnChangesContext);
  if (!surface?.sessionId) return null;
  return (
    <TurnChangesUndoBody
      key={`${surface.sessionId}\u0000${turnChanges.checkpointId}`}
      surface={surface}
      checkpointId={turnChanges.checkpointId}
      boundary={turnChanges.boundary}
      trailing={turnChanges.trailing}
      reclosed={turnChanges.reclosed}
      archived={turnChanges.archived}
      changes={turnChanges.changes}
      visualized={visualized}
    />
  );
}
