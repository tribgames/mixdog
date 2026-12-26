import { t, tExisting } from './i18n';
import type { StudioModelEntry } from './studio-route-menu-model';
import { laneCatalogStatus, laneSpec, type MediaKind, type MediaLane } from './studio-support';

/** Why a lane is listed without models: its catalog is loading or failed, or it makes the kind but cannot be
 *  used (signed out, or the cause it names); '' when it is not listed that way. */
function unlistedStatus(lane: MediaLane, kind: MediaKind): string {
  if (lane.authenticated) return laneCatalogStatus(lane, kind);
  if (!lane.supportedKinds?.includes(kind)) return '';
  const reason = lane.unavailableReason;
  return reason ? tExisting(reason, reason) : t('Sign-in required');
}

/** The model picker's rows (Studio and Settings): every authenticated lane's models for the
 *  active kind, grouped by provider, then each lane whose catalog is still loading or failed,
 *  or that is signed out, listed with that state and not choosable. */
export function studioModelEntries(
  available: readonly MediaLane[],
  kind: MediaKind,
  lanes: readonly MediaLane[]
): StudioModelEntry[] {
  return [
    ...available.flatMap((entry) => {
      const kindSpec = laneSpec(entry, kind);
      return (kindSpec?.models || []).map((option) => ({
        lane: entry.id,
        laneLabel: entry.label,
        authType: entry.authType,
        model: option.id,
        label: option.label,
        description: option.description,
        brand: option.brand,
      }));
    }),
    ...lanes.flatMap((entry) => {
      const status = unlistedStatus(entry, kind);
      return status
        ? [
            {
              lane: entry.id,
              laneLabel: entry.label,
              authType: entry.authType,
              model: '',
              label: entry.label,
              unavailable: status,
            },
          ]
        : [];
    }),
  ];
}
