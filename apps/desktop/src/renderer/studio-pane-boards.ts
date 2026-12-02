import { useEffect, useMemo, useRef, useState } from 'react';
import type { useStudioAssetGallery } from './studio-asset-gallery';
import { onStudioAssetsMoved, refreshStudioBoards, type StudioBoard } from './studio-boards';
import type { StudioMediaJob } from './studio-media-types';
import { MEDIA_KINDS, type MediaAsset, type StudioApi } from './studio-support';
import { rawNotice, type ScreenNotice } from './ErrorNotice';

type AssetGallery = ReturnType<typeof useStudioAssetGallery>;

/** Keeps the gallery and the board counts in step with the open board and the
 *  runs landing in it; returns the runs that belong to the open board, and
 *  whether that board's first read is still on its way. */
export function useStudioBoardSync({
  active,
  allCount,
  api,
  boardId,
  boards,
  boardsLoaded,
  exitSelection,
  jobs,
  kindTotals,
  loadedTotal,
  moveAssets,
  refreshAssetKind,
  runningKey,
  setError,
  setSelected,
  syncAssetKind,
}: {
  active: boolean;
  allCount: number;
  api: StudioApi;
  boardId: string;
  boards: StudioBoard[];
  boardsLoaded: boolean;
  exitSelection: () => void;
  jobs: StudioMediaJob[];
  /** Each kind's count behind its loaded pages: first pages that land after the board's count let it be checked again. */
  kindTotals: AssetGallery['kindTotals'];
  loadedTotal: AssetGallery['loadedTotal'];
  moveAssets: AssetGallery['moveAssets'];
  refreshAssetKind: AssetGallery['refreshAssetKind'];
  runningKey: string;
  setError: (notice: ScreenNotice) => void;
  setSelected: (asset: MediaAsset | null) => void;
  syncAssetKind: AssetGallery['syncAssetKind'];
}): { boardJobs: StudioMediaJob[]; boardReading: boolean } {
  // Another board opened: the gallery reads that board from its first page, and until then its blank says
  // nothing about what the board holds.
  const shownBoardRef = useRef(boardId);
  const [readBoard, setReadBoard] = useState(boardId);
  // biome-ignore lint/correctness/useExhaustiveDependencies: the board id is the trigger
  useEffect(() => {
    if (shownBoardRef.current === boardId) return;
    shownBoardRef.current = boardId;
    exitSelection();
    setSelected(null);
    if (!active) {
      setReadBoard(boardId);
      return;
    }
    Promise.all(MEDIA_KINDS.map((assetKind) => refreshAssetKind(assetKind)))
      .catch((reason) => setError(rawNotice(reason)))
      .finally(() => {
        if (shownBoardRef.current === boardId) setReadBoard(boardId);
      });
  }, [boardId, active]);
  useEffect(() => onStudioAssetsMoved(moveAssets), [moveAssets]);
  // A finished run changes its board's count and thumbnail.
  // biome-ignore lint/correctness/useExhaustiveDependencies: runningKey is the trigger
  useEffect(() => {
    if (active) void refreshStudioBoards(api).catch(() => {});
  }, [active, api, runningKey]);
  // A board view lists only the runs that land in it.
  const boardJobs = useMemo(
    () => (boardId ? jobs.filter((entry) => (entry.request?.boardId ?? entry.boardId ?? '') === boardId) : jobs),
    [jobs, boardId]
  );
  // The count the panel shows for this view; when it moves away from what the
  // loaded pages were counted at, results came from elsewhere (the agent media
  // tool, another window or device) or landed independently of an unrelated
  // pending run: fold them in immediately, keeping loaded pages.
  const shownCount = boardId ? boards.find((board) => board.id === boardId)?.count : allCount;
  // biome-ignore lint/correctness/useExhaustiveDependencies: the shown count and the loaded pages' totals are the triggers
  useEffect(() => {
    if (!active || !boardsLoaded || shownCount === undefined) return;
    const known = loadedTotal();
    if (known === null || known === shownCount) return;
    for (const assetKind of MEDIA_KINDS) void syncAssetKind(assetKind).catch(() => {});
  }, [active, boardsLoaded, shownCount, kindTotals]);
  return { boardJobs, boardReading: readBoard !== boardId };
}
