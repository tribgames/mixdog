// Toolbar and header pieces of the dock's Changes view: the Push/Fetch
// buttons with their ahead/behind badges, the in-progress operation banner,
// and the select-all row that is also the list's action header.
import { Archive, ArchiveRestore, ArrowDown, ArrowUp, ArrowUpDown, Check, Minus, Undo2 } from 'lucide-react';
import type React from 'react';
import { useRef } from 'react';
import type { DesktopGitFile } from '../shared/contract';
import { confirmAction } from './app-confirm';
import { t } from './i18n';
import { useImmediateOverlayClickGuard } from './immediate-overlay';
import { ProgressSpinner } from './ProgressSpinner';
import { elementMenuPoint, type ScmContextMenuItem } from './ScmContextMenu';
import type { sourceControlRemoteActions } from './source-control-remote-actions';
import type { MenuPoint } from './source-control-history-list';
import type { ScmSortKey } from './source-control-support';
import { Checkbox } from './ui/checkbox';
import { Button, IconButton } from './ui/primitives';

type RemoteEntry = ReturnType<typeof sourceControlRemoteActions>['pushEntry'];

export function RemoteActionButtons({
  entries,
  aheadCount,
  behindCount,
  hasUpstream,
  busy,
  operation,
}: {
  entries: RemoteEntry[];
  aheadCount: number;
  behindCount: number;
  hasUpstream: boolean;
  busy: string;
  operation: string | undefined;
}) {
  return (
    <>
      {entries.map((entry) => {
        const count = entry.key === 'push' ? aheadCount : behindCount;
        const direction = entry.key === 'push' ? 'ahead' : 'behind';
        const badged = hasUpstream && count > 0;
        return (
          <div key={entry.key} className={`dock-scm-toolbar-section dock-scm-toolbar-${entry.key}`}>
            <button
              type="button"
              className="dock-scm-remote-button"
              data-remote-action={entry.key}
              title={badged ? `${entry.reason || entry.label} (${count} ${direction})` : entry.reason || entry.label}
              aria-label={entry.label}
              disabled={Boolean(busy) || Boolean(operation) || entry.blocked}
              onClick={entry.perform}
            >
              {busy === entry.runKey ? <ProgressSpinner size={14} aria-hidden="true" /> : entry.icon}
              <span className="dock-scm-remote-label">
                <span className="dock-scm-remote-verb">{entry.verb}</span>
                {entry.target ? <span className="dock-scm-remote-target">{` ${entry.target}`}</span> : null}
              </span>
            </button>
            {/* The button clips its own content, so the badge is the SECTION's
                child and overlaps the corner from OUTSIDE that clip. It keeps
                its direction arrow even though it sits on the matching button:
                a bare number on a hovered button would read as part of it. A
                three-digit count would stretch the badge across its own
                button's label, so it caps instead. */}
            {badged && (
              <span className="dock-scm-ahead-behind" data-direction={direction} aria-hidden="true">
                {entry.key === 'push' ? (
                  <ArrowUp size={8} aria-hidden="true" />
                ) : (
                  <ArrowDown size={8} aria-hidden="true" />
                )}
                {count > 99 ? '99+' : count}
              </span>
            )}
          </div>
        );
      })}
    </>
  );
}

export function OperationBanner({
  operation,
  conflictCount,
  busy,
  onContinue,
  onAbort,
}: {
  operation: string;
  conflictCount: number;
  busy: string;
  onContinue: () => void;
  onAbort: () => void;
}) {
  const label = operation.replace('-', ' ');
  return (
    <div className="dock-scm-operation" role="status">
      <div>
        <b>{t('{{operation}} in progress', { operation: label })}</b>
        <small>
          {conflictCount ? t('{{count}} unresolved conflicts', { count: conflictCount }) : t('All conflicts resolved')}
        </small>
      </div>
      <Button size="sm" disabled={Boolean(busy) || conflictCount > 0} onClick={onContinue}>
        {t('Continue')}
      </Button>
      <Button
        size="sm"
        disabled={Boolean(busy)}
        onClick={() => {
          void confirmAction(t('Abort the {{operation}} operation?', { operation: label }), {
            danger: true,
            confirmLabel: t('Abort'),
          }).then((approved) => {
            if (approved) onAbort();
          });
        }}
      >
        {t('Abort')}
      </Button>
    </div>
  );
}

export type SortKey = ScmSortKey;

// ONE flat changed-files list leaves ordering as the only view choice (the
// deleted menu's View & Sort group).
export function viewSortMenuItems(sortKey: string, chooseSortKey: (key: SortKey) => void): ScmContextMenuItem[] {
  return [
    { id: 'sort-path', label: t('Sort by Path'), checked: sortKey === 'path', onSelect: () => chooseSortKey('path') },
    { id: 'sort-name', label: t('Sort by Name'), checked: sortKey === 'name', onSelect: () => chooseSortKey('name') },
    {
      id: 'sort-status',
      label: t('Sort by Status'),
      checked: sortKey === 'status',
      onSelect: () => chooseSortKey('status'),
    },
  ];
}

export function ChangedFilesHeader({
  files,
  unlistedCount,
  busy,
  includedVisible,
  includableVisible,
  checkAllLabel,
  stashReason,
  popStashReason,
  viewSortOpen,
  onSetAllIncluded,
  onDiscardAll,
  onStash,
  onPopStash,
  onToggleViewSort,
}: {
  files: DesktopGitFile[];
  /** Untracked files the status did not list; Discard All cannot reach them. */
  unlistedCount: number;
  busy: string;
  includedVisible: number;
  includableVisible: number;
  checkAllLabel: string;
  stashReason: string;
  popStashReason: string;
  viewSortOpen: boolean;
  onSetAllIncluded: (included: boolean, files?: DesktopGitFile[]) => void;
  onDiscardAll: () => void;
  onStash: () => void;
  onPopStash: () => void;
  onToggleViewSort: (point: MenuPoint) => void;
}) {
  const viewSortMenuPoint = useRef<MenuPoint | null>(null);
  const viewSortClickGuard = useImmediateOverlayClickGuard();
  const rememberPoint = (event: React.SyntheticEvent<HTMLButtonElement>) => {
    viewSortMenuPoint.current = elementMenuPoint(event.currentTarget);
  };
  const disabled = Boolean(busy) || files.length === 0;
  return (
    <div className="dock-scm-list-header">
      <div className="dock-scm-check-all">
        <Checkbox
          checked={includableVisible > 0 && includedVisible === includableVisible}
          mixed={includedVisible > 0 && includedVisible < includableVisible}
          disabled={files.length === 0 || Boolean(busy)}
          label={checkAllLabel}
          title={checkAllLabel}
          onChange={(checked) => onSetAllIncluded(checked)}
        />
        <span className="dock-scm-list-actions">
          <IconButton
            size="xs"
            icon={<Check size={14} aria-hidden="true" />}
            label={t('Stage All')}
            disabled={disabled}
            onClick={() => onSetAllIncluded(true, files)}
          />
          <IconButton
            size="xs"
            icon={<Minus size={14} aria-hidden="true" />}
            label={t('Unstage All')}
            disabled={disabled}
            onClick={() => onSetAllIncluded(false, files)}
          />
          <IconButton
            size="xs"
            icon={<Undo2 size={14} aria-hidden="true" />}
            label={t('Discard All')}
            disabled={disabled || unlistedCount > 0}
            onClick={onDiscardAll}
          />
          <IconButton
            size="xs"
            icon={<Archive size={14} aria-hidden="true" />}
            label={t('Stash Changes')}
            data-tooltip={stashReason || t('Stash Changes')}
            disabled={Boolean(stashReason)}
            onClick={onStash}
          />
          <IconButton
            size="xs"
            icon={<ArchiveRestore size={14} aria-hidden="true" />}
            label={t('Pop Stash')}
            data-tooltip={popStashReason || t('Pop Stash')}
            disabled={Boolean(popStashReason)}
            onClick={onPopStash}
          />
          <IconButton
            size="xs"
            icon={<ArrowUpDown size={14} aria-hidden="true" />}
            label={t('View & Sort')}
            aria-haspopup="menu"
            aria-expanded={viewSortOpen}
            onPointerEnter={rememberPoint}
            onFocus={rememberPoint}
            onPointerDown={(event) => {
              if (event.button !== 0) return;
              viewSortClickGuard.markPointerActivation();
              onToggleViewSort(viewSortMenuPoint.current ?? elementMenuPoint(event.currentTarget));
            }}
            onClick={(event) => {
              if (viewSortClickGuard.consumePointerClick()) return;
              if (event.detail !== 0) return;
              onToggleViewSort(viewSortMenuPoint.current ?? elementMenuPoint(event.currentTarget));
            }}
            onPointerCancel={viewSortClickGuard.clearPointerActivation}
          />
        </span>
      </div>
    </div>
  );
}
