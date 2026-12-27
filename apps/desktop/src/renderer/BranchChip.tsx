import { ChevronDown, FolderGit2, GitBranch, GitFork, TriangleAlert } from 'lucide-react';
import {
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
  type RefObject,
  useId,
  useRef,
  useState,
} from 'react';

import { BranchMenuLayer, useBranchMenuActions, useBranchMenuData, useBranchMenuOverlay } from './branch-menu';
import { t } from './i18n';
import { commitImmediateOverlay, useImmediateOverlayClickGuard } from './immediate-overlay';
import { ProgressSpinner } from './ProgressSpinner';
import { branchChipState, branchInWorktree, branchRows, useWorktreeIntent } from './worktree-branch-model';

/** What the chip's trigger carries, whichever host draws it. */
export type BranchChipTriggerProps = {
  ref: RefObject<HTMLButtonElement | null>;
  'aria-haspopup': 'dialog';
  'aria-expanded': boolean;
  'aria-controls': string | undefined;
  disabled: boolean;
  onPointerDown(event: ReactPointerEvent<HTMLButtonElement>): void;
  onClick(event: ReactMouseEvent<HTMLButtonElement>): void;
  onPointerCancel(): void;
};

export function BranchChip({
  sessionId,
  draftId = '',
  projectPath,
  disabled = false,
  refreshKey = '',
  emptyTrigger,
  renderTrigger,
}: {
  /** The pane's session; '' for a New Task draft. */
  sessionId: string;
  draftId?: string;
  projectPath: string;
  disabled?: boolean;
  /** Changes whenever the session may have moved (turn start/end): re-reads the menu. */
  refreshKey?: string;
  emptyTrigger?: ReactNode;
  /** Another host's trigger (the session panel's Branch row): `button` carries
   *  the chip's wiring, and the menu is that row's popup. */
  renderTrigger?: (
    button: BranchChipTriggerProps,
    view: { label: string; worktree: boolean; open(): void }
  ) => ReactNode;
}) {
  const draft = !sessionId;
  const intentKey = draftId || 'default';
  const draftIntent = useWorktreeIntent(intentKey);
  const { menu, recovery, loading, notice, setNotice, load } = useBranchMenuData({
    draft,
    projectPath,
    sessionId,
    intentKey,
    refreshKey,
  });
  const intent = draft ? draftIntent : Boolean(menu?.pendingWorktree);
  const [namingBranch, setNamingBranch] = useState(false);
  const trigger = useRef<HTMLButtonElement>(null);
  const { open, setOpen, visible, close, reopen, position, setPosition, measure, root, panel } = useBranchMenuOverlay(
    disabled,
    namingBranch,
    trigger
  );
  const [query, setQuery] = useState('');
  const clickGuard = useImmediateOverlayClickGuard();
  const panelId = useId();
  const actions = useBranchMenuActions({
    draft,
    intent,
    intentKey,
    sessionId,
    projectPath,
    menu,
    query,
    menuOpen: open,
    load,
    setNotice,
    close,
    reopen,
    trigger,
  });

  const toggle = () => {
    if (open) {
      commitImmediateOverlay(close);
      return;
    }
    const next = measure();
    commitImmediateOverlay(() => {
      setPosition(next);
      setNamingBranch(false);
      setQuery('');
      setNotice('');
      setOpen(true);
    });
    void load();
  };

  if (!menu) return loading ? (emptyTrigger ?? null) : null;
  const workspace = menu.workspace;
  const joins = draft && branchInWorktree(menu);
  const state = branchChipState(workspace, intent || joins, draft);
  const rows = branchRows(menu, sessionId, query);
  const base = workspace.mergeTarget || workspace.branch || '';
  const forked = state.kind !== 'branch';
  const label = recovery ? t('Worktree missing') : state.label;
  const button: BranchChipTriggerProps = {
    ref: trigger,
    'aria-haspopup': 'dialog',
    'aria-expanded': visible,
    'aria-controls': visible ? panelId : undefined,
    disabled,
    onPointerDown: (event) => {
      if (event.button !== 0) return;
      clickGuard.markPointerActivation();
      toggle();
    },
    onClick: (event) => {
      if (clickGuard.consumePointerClick()) return;
      if (event.detail !== 0) return;
      toggle();
    },
    onPointerCancel: clickGuard.clearPointerActivation,
  };
  return (
    <div
      className={renderTrigger ? 'session-rail-branch' : 'composer-branch-context'}
      ref={(node) => {
        root.current = node;
      }}
      data-state={state.kind}
      data-recovery={recovery || undefined}
    >
      {renderTrigger ? (
        renderTrigger(button, { label, worktree: forked, open: () => !open && toggle() })
      ) : (
        <button
          {...button}
          type="button"
          className="branch-chip-trigger"
          aria-label={t('Branch and worktree')}
          data-tooltip={draft && intent ? t('Starting branch') : t('Select branch')}
          data-tooltip-side="top"
        >
          <ChipIcon recovery={recovery} forked={forked} draft={draft} pending={Boolean(actions.pending)} />
          <span className="branch-chip-label">{label}</span>
          <ChevronDown size={12} aria-hidden="true" />
        </button>
      )}
      <BranchMenuLayer
        visible={visible}
        hosted={Boolean(renderTrigger)}
        namingBranch={namingBranch}
        setNamingBranch={setNamingBranch}
        panelId={panelId}
        trigger={trigger}
        panel={panel}
        position={position}
        query={query}
        setQuery={setQuery}
        notice={notice}
        setNotice={setNotice}
        draft={draft}
        intent={intent}
        base={base}
        rows={rows}
        worktreeBound={joins || Boolean(workspace.worktreeId)}
        actions={actions}
        close={close}
      />
    </div>
  );
}

function ChipIcon({
  recovery,
  forked,
  draft,
  pending,
}: {
  recovery: boolean;
  forked: boolean;
  draft: boolean;
  pending: boolean;
}) {
  if (pending) return <ProgressSpinner size={14} aria-hidden="true" />;
  if (recovery) return <TriangleAlert size={14} aria-hidden="true" />;
  const Icon = draft ? FolderGit2 : GitFork;
  if (forked) return <Icon size={14} className="branch-chip-fork" aria-hidden="true" />;
  return <GitBranch size={14} aria-hidden="true" />;
}
