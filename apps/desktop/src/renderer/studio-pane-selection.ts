import { type Dispatch, type SetStateAction, useCallback, useRef, useState } from 'react';
import { alertAction, confirmAction } from './app-confirm';
import { t } from './i18n';
import type { StudioCleanupRequest } from './studio-cleanup';
import type { StudioReferenceStore } from './studio-draft-cache';
import { mediaJobHostFor, removeHostResults } from './studio-media-job-host';
import type { StudioMediaJob } from './studio-media-types';
import { callCapability, type MediaAsset, type MediaKind, type StudioApi } from './studio-support';
import { rawNotice, type ScreenNotice } from './ErrorNotice';

// Selection mode for bulk delete: a tile click toggles its check instead of
// opening the detail.
export function useStudioSelection({
  api,
  boardId,
  initialChecked = null,
  kind,
  referenceStore,
  reloadAssetKind,
  selected,
  setError,
  setHoverId,
  setJobs,
  setSelected,
}: {
  api: StudioApi | undefined;
  /** The open board: selection and cleanup stay inside it ('' = every result). */
  boardId: string;
  /** The works checked as the pane opens, already selecting; null: not selecting. */
  initialChecked?: readonly string[] | null;
  kind: MediaKind;
  referenceStore: StudioReferenceStore | undefined;
  reloadAssetKind: (assetKind: MediaKind, removedIds: readonly string[]) => Promise<unknown>;
  selected: MediaAsset | null;
  setError: (notice: ScreenNotice) => void;
  setHoverId: (id: string) => void;
  setJobs: Dispatch<SetStateAction<StudioMediaJob[]>>;
  setSelected: (asset: MediaAsset | null) => void;
}) {
  const [selecting, setSelecting] = useState(initialChecked !== null);
  const [checkedIds, setCheckedIds] = useState<ReadonlySet<string>>(() => new Set(initialChecked));
  // The work a Shift-click checks a range from: the last one clicked without Shift.
  const anchorId = useRef('');
  // Moves on whenever the selection is changed by hand or left: a Select all answered after that is stale.
  const epoch = useRef(0);
  const scope = useRef({ kind, boardId });
  scope.current = { kind, boardId };
  const exitSelection = useCallback(() => {
    epoch.current += 1;
    setSelecting(false);
    setCheckedIds(new Set());
    anchorId.current = '';
  }, []);
  /** Checks or unchecks `asset`; with `range` (the works in gallery order), checks every work from the last
   *  one clicked to it. */
  const toggleChecked = (asset: MediaAsset, range?: readonly MediaAsset[]) => {
    epoch.current += 1;
    const from = range ? range.findIndex((entry) => entry.id === anchorId.current) : -1;
    const to = range ? range.findIndex((entry) => entry.id === asset.id) : -1;
    if (range && from >= 0 && to >= 0) {
      const span = range.slice(Math.min(from, to), Math.max(from, to) + 1);
      setCheckedIds((current) => new Set([...current, ...span.map((entry) => entry.id)]));
      return;
    }
    anchorId.current = asset.id;
    setCheckedIds((current) => {
      const next = new Set(current);
      if (!next.delete(asset.id)) next.add(asset.id);
      return next;
    });
  };
  /** Starts selecting with `asset` already checked (a work's menu → Select). */
  const selectFrom = (asset: MediaAsset) => {
    epoch.current += 1;
    setSelecting(true);
    anchorId.current = asset.id;
    setCheckedIds(new Set([asset.id]));
  };
  const deselectAll = () => {
    epoch.current += 1;
    setCheckedIds(new Set());
  };
  const previewDeletion = async (filter: Parameters<StudioCleanupRequest>[0]): Promise<string[]> => {
    const preview = (await callCapability(api, 'deleteMediaAssets', [
      { ...filter, kind, ...(boardId ? { boardId } : {}), dryRun: true },
    ])) as { ids?: string[] } | undefined;
    return Array.isArray(preview?.ids) ? preview.ids : [];
  };
  /** Select all means the whole tab, not just the pages scrolled in so far:
   *  deleting a loaded-only selection let the next page refill the grid. Its answer counts only for the tab
   *  and board it was asked for, and only while nothing was picked or left since. */
  const selectAll = async () => {
    const asked = ++epoch.current;
    try {
      const ids = await previewDeletion({ all: true });
      if (asked !== epoch.current || scope.current.kind !== kind || scope.current.boardId !== boardId) return;
      setCheckedIds(new Set(ids));
    } catch (reason) {
      setError(rawNotice(reason));
    }
  };
  /** Bulk cleanup: the runtime names the matching ids first, the user confirms
   *  that exact count, and only those ids are deleted. */
  const cleanUp: StudioCleanupRequest = async (filter, confirmText) => {
    setHoverId('');
    try {
      const ids = await previewDeletion(filter);
      if (!ids.length) {
        await alertAction(t('No items to delete.'));
        return;
      }
      if (!(await confirmAction(confirmText(ids.length), { danger: true, confirmLabel: t('Delete') }))) return;
      const result = (await callCapability(api, 'deleteMediaAssets', [{ ids }])) as { ids?: string[] } | undefined;
      const removed = Array.isArray(result?.ids) ? result.ids : [];
      const gone = new Set(removed);
      if (api) await removeHostResults(mediaJobHostFor(api), removed, referenceStore);
      if (selected && gone.has(selected.id)) setSelected(null);
      setJobs((current) => current.filter((entry) => !(entry.assetId && gone.has(entry.assetId))));
      exitSelection();
      await reloadAssetKind(kind, removed);
    } catch (reason) {
      setError(rawNotice(reason));
    }
  };
  return {
    checkedIds,
    cleanUp,
    deselectAll,
    exitSelection,
    selectAll,
    selectFrom,
    selecting,
    setSelecting,
    toggleChecked,
  };
}
