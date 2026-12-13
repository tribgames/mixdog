import { Check, Redo2, Undo2, X } from 'lucide-react';
import { type RefObject, useEffect, useRef } from 'react';
import { t } from './i18n';
import { ownedFocus } from './own-scroll-writes';
import {
  fileIdentity,
  REAPPLY_TURN_CHANGES_CAPABILITY,
  REVERT_TURN_CHANGES_CAPABILITY,
  type TurnChangesCapability,
  type TurnChangesFile,
  type TurnChangesReply,
} from './turn-changes-model';

export type MutateChanges = (capability: TurnChangesCapability, file: string | null, success: string) => void;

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
export function FileActionControl({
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
export function sessionBlockedReason(archived: boolean | undefined, undoLocked: boolean, busy: boolean): string {
  if (archived) return t('Conversation compacted');
  if (undoLocked) return t('Unavailable while undoing');
  return busy ? t('Unavailable while the session is busy') : '';
}

/** The card's state beside its action: every file undone, or how many of them. */
export function undoneLabel(files: readonly TurnChangesFile[]): string {
  const undone = files.filter((file) => file.state === 'reverted').length;
  if (undone === 0) return '';
  return undone === files.length ? t('Undone') : t('{{count}} undone', { count: undone });
}

/** Whether a whole-turn Undo/Reapply on `read` would mutate any file not currently visible on the turn's card or
 *  visualize tiles. View-only (`revertable: false`) extra files do not trigger this because turn Undo skips them. */
export function hasUnshownActionableFiles(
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

export function TurnActionButton({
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
