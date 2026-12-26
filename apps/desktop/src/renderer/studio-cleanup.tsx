import { CalendarClock, Download, ImageOff, LayoutGrid, Trash2, X } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';

import { t } from './i18n';
import { useMobileBack } from './mobile-back';
import { OpenSelect } from './OpenSelect';
import { PhoneSheetHead, usePhoneSheet } from './phone-sheet';
import type { StudioBoard } from './studio-boards';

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
  const barRef = useRef<HTMLDivElement>(null);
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
  return (
    <div ref={barRef} className="studio-selection-bar" role="toolbar" aria-label={t('Selection')}>
      <button
        type="button"
        className="studio-selection-exit"
        aria-label={t('Cancel')}
        data-tooltip={t('Cancel')}
        onClick={onExit}
      >
        <X size={16} aria-hidden="true" />
      </button>
      <span className="studio-selection-count">{t('{{total}} selected', { total: selectedCount })}</span>
      {allSelected && onDeselectAll ? (
        <button type="button" className="studio-selection-all" onClick={onDeselectAll}>
          {t('Deselect all')}
        </button>
      ) : (
        <button type="button" className="studio-selection-all" disabled={!visibleCount} onClick={onSelectAll}>
          {t('Select all')}
        </button>
      )}
      <span className="studio-selection-gap" aria-hidden="true" />
      {boards.length > 0 || onNewBoard ? (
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
      ) : null}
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

/** Gallery top-right: the cleanup menu (by age, missing files, everything); hidden while selecting. */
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
  const sheetNode = useRef<HTMLDivElement>(null);
  useMobileBack(open, () => setOpen(false));
  const sheet = usePhoneSheet(open, () => setOpen(false));

  useEffect(() => {
    if (!open) return undefined;
    const dismiss = (event: PointerEvent) => {
      const target = event.target as Node;
      if (!menuNode.current?.contains(target) && !sheetNode.current?.contains(target)) setOpen(false);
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

  const run = (action: () => void) => {
    setOpen(false);
    action();
  };
  const menu = (
    <div ref={sheetNode} className="studio-cleanup-menu" role="menu" data-phone-sheet={sheet ? '' : undefined}>
      {sheet && <PhoneSheetHead title={t('Clean up')} />}
      {AGE_PRESETS.map((days) => (
        <button
          key={days}
          type="button"
          role="menuitem"
          className="studio-cleanup-danger"
          onClick={() =>
            run(() =>
              onCleanUp({ before: Date.now() - days * DAY_MS }, (total) =>
                t("Delete {{total}} items older than {{days}} days? This can't be undone.", {
                  total,
                  days,
                })
              )
            )
          }
        >
          <CalendarClock size={14} aria-hidden="true" />
          {t('Delete items older than {{days}} days', { days })}
        </button>
      ))}
      <button
        type="button"
        role="menuitem"
        className="studio-cleanup-danger"
        onClick={() =>
          run(() => onCleanUp({ missing: true }, (total) => t('Remove {{total}} missing items?', { total })))
        }
      >
        <ImageOff size={14} aria-hidden="true" />
        {t('Remove missing items')}
      </button>
      <button
        type="button"
        role="menuitem"
        className="studio-cleanup-danger"
        onClick={() =>
          run(() =>
            onCleanUp({ all: true }, (total) =>
              t("Delete all {{total}} items in this tab? This can't be undone.", { total })
            )
          )
        }
      >
        <Trash2 size={14} aria-hidden="true" />
        {t('Delete all in tab')}
      </button>
    </div>
  );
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
      {open && (sheet ? createPortal(menu, document.body) : menu)}
    </div>
  );
}
