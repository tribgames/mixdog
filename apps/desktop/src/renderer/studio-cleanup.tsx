import { CalendarClock, Download, ImageOff, LayoutGrid, type LucideIcon, Trash2, X } from 'lucide-react';
import { useCallback, useEffect, useRef, useState } from 'react';

import { t } from './i18n';
import { useMobileBack } from './mobile-back';
import { usePhoneSurfaceMarked } from './mobile-surface';
import { OpenSelect } from './OpenSelect';
import type { StudioBoard } from './studio-boards';
import { Button } from './ui/primitives';

/** A bulk-delete request; the Studio adds the current kind. */
interface StudioCleanupFilter {
  ids?: string[];
  before?: number;
  missing?: boolean;
  all?: boolean;
}

export type StudioCleanupRequest = (filter: StudioCleanupFilter, confirmText: (total: number) => string) => void;

const DAY_MS = 24 * 60 * 60 * 1_000;
const AGE_PRESETS = [7, 30, 90] as const;
/** The board select's value: no board is checked, the trigger only names the action. */
const MOVE_PROMPT = '\u0000move';
/** The board select's "New board…": a name is asked for first. */
const NEW_BOARD = '\u0000new';

/** The bulk deletions of the tab: by age, missing files, everything. */
export function studioCleanups(onCleanUp: StudioCleanupRequest) {
  const cleanups: { id: string; icon: LucideIcon; label: string; run(): void }[] = AGE_PRESETS.map((days) => ({
    id: `older-${days}`,
    icon: CalendarClock,
    label: t('Delete items older than {{days}} days', { days }),
    run: () =>
      onCleanUp({ before: Date.now() - days * DAY_MS }, (total) =>
        t("Delete {{total}} items older than {{days}} days? This can't be undone.", { total, days })
      ),
  }));
  cleanups.push(
    {
      id: 'missing',
      icon: ImageOff,
      label: t('Remove missing items'),
      run: () => onCleanUp({ missing: true }, (total) => t('Remove {{total}} missing items?', { total })),
    },
    {
      id: 'all',
      icon: Trash2,
      label: t('Delete all in tab'),
      run: () =>
        onCleanUp({ all: true }, (total) =>
          t("Delete all {{total}} items in this tab? This can't be undone.", { total })
        ),
    }
  );
  return cleanups;
}

/** The selection's actions, in the composer's place while selecting: leave, how many, select all, then
 *  move to a board, download and delete. */
export function StudioSelectionBar({
  boards,
  selectedCount,
  visibleCount,
  allSelected = false,
  ownsPage,
  onSelectAll,
  onDeselectAll,
  onMoveToBoard,
  onNewBoard,
  onDownload,
  onDelete,
  onExit,
}: {
  boards: readonly StudioBoard[];
  selectedCount: number;
  visibleCount: number;
  /** Every result in the tab is checked: Select all turns into Deselect all. */
  allSelected?: boolean;
  /** Whether this Studio pane is active and focused, so page-level Escape and Ctrl+A belong to it. */
  ownsPage?: boolean;
  onSelectAll: () => void;
  onDeselectAll?: () => void;
  /** '' takes the selection out of its boards. */
  onMoveToBoard: (boardId: string) => void;
  /** Asks for a new board's name and moves the selection into it. */
  onNewBoard?: () => void;
  onDownload: () => void;
  onDelete: () => void;
  onExit: () => void;
}) {
  const barRef = useRef<HTMLElement | null>(null);
  const holdBar = useCallback((node: HTMLElement | null) => {
    barRef.current = node;
  }, []);
  const phone = usePhoneSurfaceMarked();
  const ownsPageRef = useRef(ownsPage);
  ownsPageRef.current = ownsPage;
  const selectAllRef = useRef(onSelectAll);
  selectAllRef.current = onSelectAll;
  useMobileBack(true, onExit);
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      const selectAllKey =
        (event.ctrlKey || event.metaKey) && !event.altKey && !event.shiftKey && event.key.toLowerCase() === 'a';
      if ((event.key !== 'Escape' && !selectAllKey) || event.isComposing || event.defaultPrevented) return;
      // Ctrl+A in a field selects its text.
      const field = event.target as Partial<HTMLElement> | null;
      if (selectAllKey && (field?.isContentEditable || field?.tagName === 'INPUT' || field?.tagName === 'TEXTAREA')) {
        return;
      }
      const bar = barRef.current;
      const pane = bar?.closest('.studio-root') ?? bar;
      if (pane?.querySelector('.studio-detail')) return;
      const target = event.target;
      const isNode = target !== null && typeof target === 'object' && 'nodeType' in target;
      const inPane = Boolean(pane && isNode && pane.contains(target as Node));
      const onPage =
        target === window || target === document || target === document.documentElement || target === document.body;
      const paneOwnsPage =
        ownsPageRef.current ??
        Boolean(
          pane &&
            !pane.closest('[inert]') &&
            pane.getAttribute('data-surface-active') !== 'false' &&
            (!pane.closest('.pane-cell') || pane.closest('.pane-cell.is-focused'))
        );
      if (!inPane && !(onPage && paneOwnsPage)) return;
      event.preventDefault();
      event.stopPropagation();
      if (selectAllKey) selectAllRef.current();
      else onExit();
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [onExit]);
  const none = selectedCount === 0;
  const count = t('{{total}} selected', { total: selectedCount });
  const all =
    allSelected && onDeselectAll
      ? { word: t('Deselect all'), disabled: false, onClick: onDeselectAll }
      : { word: t('Select all'), disabled: !visibleCount, onClick: onSelectAll };
  const toBoard = (boards.length > 0 || onNewBoard) && (
    <OpenSelect
      className="studio-selection-board"
      ariaLabel={t('Move to board')}
      leading={<LayoutGrid size={14} aria-hidden="true" />}
      value={MOVE_PROMPT}
      displayValue={t('Move to board')}
      disabled={none}
      options={[
        ...boards.map((board) => ({ value: board.id, label: board.name })),
        ...(onNewBoard ? [{ value: NEW_BOARD, label: t('New board…'), separatorBefore: boards.length > 0 }] : []),
        ...(boards.length ? [{ value: '', label: t('Remove from board'), separatorBefore: true }] : []),
      ]}
      onChange={(value) => (value === NEW_BOARD ? onNewBoard?.() : onMoveToBoard(value))}
    />
  );
  // A phone keeps the composer's own card: how many and Select all where the prompt was, the actions in its row.
  if (phone) {
    return (
      <form
        ref={holdBar}
        className="composer studio-selection-card"
        data-card=""
        role="toolbar"
        aria-label={t('Selection')}
      >
        <div className="composer-input-row">
          <span className="studio-selection-count">{count}</span>
          <Button size="sm" variant="quiet" disabled={all.disabled} onClick={all.onClick}>
            {all.word}
          </Button>
        </div>
        <div className="composer-footer">
          <button type="button" className="composer-tool" aria-label={t('Cancel')} onClick={onExit}>
            <X size={16} aria-hidden="true" />
          </button>
          <span className="composer-primary-actions">
            {toBoard}
            <button
              type="button"
              className="composer-tool"
              aria-label={t('Download')}
              disabled={none}
              onClick={onDownload}
            >
              <Download size={16} aria-hidden="true" />
            </button>
            <button
              type="button"
              className="composer-tool studio-cleanup-danger"
              aria-label={t('Delete')}
              disabled={none}
              onClick={onDelete}
            >
              <Trash2 size={16} aria-hidden="true" />
            </button>
          </span>
        </div>
      </form>
    );
  }
  return (
    <div ref={holdBar} className="studio-selection-bar" role="toolbar" aria-label={t('Selection')}>
      <button
        type="button"
        className="studio-selection-exit"
        aria-label={t('Cancel')}
        data-tooltip={t('Cancel')}
        onClick={onExit}
      >
        <X size={16} aria-hidden="true" />
      </button>
      <span className="studio-selection-count">{count}</span>
      <button type="button" className="studio-selection-all" disabled={all.disabled} onClick={all.onClick}>
        {all.word}
      </button>
      <span className="studio-selection-gap" aria-hidden="true" />
      {toBoard}
      <button type="button" aria-label={t('Download')} disabled={none} onClick={onDownload}>
        <Download size={14} aria-hidden="true" />
        <span className="studio-selection-word">{t('Download')}</span>
      </button>
      <span className="studio-selection-rule" aria-hidden="true" />
      <button
        type="button"
        className="studio-cleanup-danger"
        aria-label={t('Delete')}
        disabled={none}
        onClick={onDelete}
      >
        <Trash2 size={14} aria-hidden="true" />
        <span className="studio-selection-word">{t('Delete')}</span>
      </button>
    </div>
  );
}

/** Gallery top-right on a PC: the cleanup menu; hidden while selecting. */
export function StudioCleanupBar({
  selecting,
  visibleCount,
  onCleanUp,
}: {
  selecting: boolean;
  visibleCount: number;
  onCleanUp: StudioCleanupRequest;
}) {
  const [open, setOpen] = useState(false);
  const menuNode = useRef<HTMLDivElement>(null);
  useMobileBack(open, () => setOpen(false));

  useEffect(() => {
    if (!open) return undefined;
    const dismiss = (event: PointerEvent) => {
      if (!menuNode.current?.contains(event.target as Node)) setOpen(false);
    };
    const onEscape = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      event.stopPropagation();
      setOpen(false);
    };
    window.addEventListener('pointerdown', dismiss, true);
    window.addEventListener('keydown', onEscape, true);
    return () => {
      window.removeEventListener('pointerdown', dismiss, true);
      window.removeEventListener('keydown', onEscape, true);
    };
  }, [open]);

  if (selecting) return null;

  return (
    <div className="studio-cleanup" ref={menuNode}>
      {/* Icon-only trash trigger; the name rides the tooltip and the accessible label. */}
      <button
        type="button"
        className="mx-icon-button studio-cleanup-trigger"
        aria-label={t('Clean up')}
        data-tooltip={t('Clean up')}
        aria-haspopup="menu"
        aria-expanded={open}
        disabled={!visibleCount}
        onClick={() => setOpen((current) => !current)}
      >
        <Trash2 size={16} aria-hidden="true" />
      </button>
      {open && (
        <div className="studio-cleanup-menu" role="menu">
          {studioCleanups(onCleanUp).map(({ id, icon: Icon, label, run }) => (
            <button
              key={id}
              type="button"
              role="menuitem"
              className="studio-cleanup-danger"
              onClick={() => {
                setOpen(false);
                run();
              }}
            >
              <Icon size={14} aria-hidden="true" />
              {label}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}
