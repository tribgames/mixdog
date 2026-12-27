import { useMemo } from 'react';
import { t, uiFormatLocale } from './i18n';
import {
  type JustifiedTile,
  justifiedRows,
  mediaFrameRatio,
  STUDIO_GRID_GAP,
  STUDIO_GRID_MAX_WIDTH,
} from './studio-gallery-layout';
import type { StudioMediaJob } from './studio-media-types';
import { type MediaAsset, type MediaKind, mediaJobCount, shouldKeepMediaJobSlot } from './studio-support';

export interface StudioGalleryGroup {
  id: string;
  label: string;
  assets: MediaAsset[];
}

/** Works (newest first) grouped by local calendar day for the last seven days
 *  (Today, Yesterday, This week) and by calendar month for anything older.
 *  Empty groups are left out. */
export function groupStudioGalleryAssets(
  assets: readonly MediaAsset[],
  now = Date.now(),
  locale = uiFormatLocale()
): StudioGalleryGroup[] {
  const startOfToday = new Date(now);
  startOfToday.setHours(0, 0, 0, 0);
  const today = startOfToday.getTime();
  const yesterday = new Date(startOfToday.getFullYear(), startOfToday.getMonth(), startOfToday.getDate() - 1).getTime();
  const weekStart = new Date(startOfToday.getFullYear(), startOfToday.getMonth(), startOfToday.getDate() - 6).getTime();

  const todayGroup: StudioGalleryGroup = { id: 'today', label: t('Today'), assets: [] };
  const yesterdayGroup: StudioGalleryGroup = { id: 'yesterday', label: t('Yesterday'), assets: [] };
  const weekGroup: StudioGalleryGroup = { id: 'week', label: t('This week'), assets: [] };
  const months = new Map<string, { sortKey: number; group: StudioGalleryGroup }>();
  const earlier: StudioGalleryGroup = { id: 'earlier', label: t('Earlier'), assets: [] };
  let monthFormatter: Intl.DateTimeFormat | null = null;
  const formatMonth = (date: Date) => {
    monthFormatter ??= new Intl.DateTimeFormat(locale, { year: 'numeric', month: 'long' });
    return monthFormatter.format(date);
  };

  for (const asset of assets) {
    const created = Number(asset.createdAt);
    if (Number.isFinite(created) && created >= today) {
      todayGroup.assets.push(asset);
    } else if (Number.isFinite(created) && created >= yesterday) {
      yesterdayGroup.assets.push(asset);
    } else if (Number.isFinite(created) && created >= weekStart) {
      weekGroup.assets.push(asset);
    } else if (Number.isFinite(created) && created > 0) {
      const date = new Date(created);
      const year = date.getFullYear();
      const month = date.getMonth();
      const id = `month-${year}-${String(month + 1).padStart(2, '0')}`;
      let entry = months.get(id);
      if (!entry) {
        entry = {
          sortKey: year * 12 + month,
          group: { id, label: formatMonth(new Date(year, month, 1)), assets: [] },
        };
        months.set(id, entry);
      }
      entry.group.assets.push(asset);
    } else {
      earlier.assets.push(asset);
    }
  }

  const monthlyGroups = [...months.values()].sort((a, b) => b.sortKey - a.sortKey).map((entry) => entry.group);

  return [
    ...[todayGroup, yesterdayGroup, weekGroup].filter((group) => group.assets.length > 0),
    ...monthlyGroups,
    ...(earlier.assets.length > 0 ? [earlier] : []),
  ];
}

// Pending run slots plus gallery tiles, solved into justified rows.
export function useStudioGridRows({
  frameRatiosSource,
  gridWidth,
  jobs,
  kind,
  phone,
  rowHeight,
  visibleAssets,
}: {
  frameRatiosSource: Record<string, number>;
  gridWidth: number;
  jobs: StudioMediaJob[];
  kind: MediaKind;
  /** The rows are solved for the phone's own width instead of the PC column's. */
  phone: boolean;
  rowHeight: number;
  visibleAssets: MediaAsset[];
}) {
  // Every queued run holds its own slot in the grid, sized from its REQUESTED
  // aspect ratio so the finished asset lands without the tile changing shape.
  const pendingJobs = useMemo(
    () => jobs.filter((entry) => shouldKeepMediaJobSlot(entry, visibleAssets, kind)),
    [jobs, visibleAssets, kind]
  );
  // Requested metadata is available before image/video thumbnail hydration.
  // Use it as the first-frame authority so poster decode never resizes a tile.
  const frameRatios = useMemo(() => {
    const next = { ...frameRatiosSource };
    for (const asset of visibleAssets) {
      if (!next[asset.id]) next[asset.id] = mediaFrameRatio(asset);
    }
    return next;
  }, [frameRatiosSource, visibleAssets]);
  // Results are grouped by day (Today, Yesterday, This week) and by month for
  // older works, runs in flight leading Today. Each section's rows are solved
  // against the MEASURED width so the last tile lands exactly on the right edge at every size.
  const layoutSections = useMemo((): StudioGridSection[] => {
    const tileRatios = { ...frameRatios };
    // A run returning several results holds one slot as wide as all of them side by side.
    for (const entry of pendingJobs) tileRatios[entry.id] = mediaFrameRatio(entry) * mediaJobCount(entry);
    const groups = groupStudioGalleryAssets(visibleAssets);
    if (pendingJobs.length) {
      const pending = pendingJobs.map((entry) => ({ id: entry.id, kind: entry.kind }) as unknown as MediaAsset);
      const today = groups[0]?.id === 'today' ? groups[0] : null;
      if (today) today.assets.unshift(...pending);
      else groups.unshift({ id: 'today', label: t('Today'), assets: pending });
    }
    return groups.map((group) => ({
      id: group.id,
      label: group.label,
      rows: justifiedRows(
        group.assets,
        tileRatios,
        gridWidth,
        rowHeight,
        STUDIO_GRID_GAP,
        phone ? gridWidth : STUDIO_GRID_MAX_WIDTH,
        phone
      ),
    }));
  }, [pendingJobs, visibleAssets, frameRatios, gridWidth, phone, rowHeight]);
  return { layoutSections, pendingJobs };
}

export interface StudioGridSection {
  id: string;
  label: string;
  rows: JustifiedTile[][];
}
