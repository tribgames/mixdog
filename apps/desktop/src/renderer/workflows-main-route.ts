import { type Dispatch, type SetStateAction, useEffect, useState } from 'react';
import type { DesktopApi, DesktopModelSelection, SessionSnapshot } from '../shared/contract';
import { modelRouteWrite } from '../shared/model-route-write';
import type { RecordValue } from './desktop-types';
import { draftModelSelectionFromSnapshot, leadRouteFrom } from './draft-pane-prefs-store';
import { record } from './record-utils';
import { acknowledgeLeadRoute, listPresetsShared, newestOnly, subscribePresetsPushes } from './sidebar-reference-cache';
import { subscribeSetupChanges } from './setup-change-refresh';

export { leadFallbacksOf, leadRouteFrom } from './draft-pane-prefs-store';

/** Saves the user's choice as the Lead's model, whatever it was before. Answers the route the host confirmed; the
 *  caller announces the change. */
export async function saveLeadRoute(
  api: Partial<Pick<DesktopApi, 'invokeCapability'>> | undefined,
  selection: DesktopModelSelection
): Promise<RecordValue | null> {
  if (!api?.invokeCapability) throw new Error('Desktop bridge is unavailable.');
  // setModelRoute discards route/set's value. Read the preset from the
  // write itself, including the chain retained when fallbacks were omitted.
  const result = await api.invokeCapability<RecordValue>({
    capability: 'setRoute',
    args: [modelRouteWrite(selection)],
  });
  const preset = record(result.value?.preset);
  const saved = leadRouteFrom(record(result.value), [preset]);
  if (preset.id !== 'workflow-lead' || !saved.provider || !saved.model) return null;
  const confirmed = { ...saved, fallbacks: preset.fallbacks ?? [] };
  acknowledgeLeadRoute(api, confirmed);
  return confirmed;
}

/** The Lead's model is the Main route: what a new coding session starts on.
 *  Nothing is stored here; it is read from, and written back to, the host. */
export function useLeadMainRoute(
  active: boolean,
  api: Partial<Pick<DesktopApi, 'invokeCapability' | 'getSnapshot'>> | undefined
): [RecordValue, Dispatch<SetStateAction<RecordValue>>] {
  const [mainRoute, setMainRoute] = useState<RecordValue>({});
  useEffect(() => {
    if (!active || !api?.getSnapshot) return;
    let live = true;
    let shown = false;
    const newest = newestOnly();
    const routeOf = (snapshot: SessionSnapshot | undefined, presets: unknown) =>
      leadRouteFrom({ ...draftModelSelectionFromSnapshot(snapshot) }, presets);
    const read = () => {
      const snapshot = Promise.resolve(api.getSnapshot?.());
      void newest(Promise.all([snapshot, listPresetsShared(api)]))
        .then(({ current, value: [snapshotValue, presets] }) => {
          if (!live || !current) return;
          shown = true;
          setMainRoute(routeOf(snapshotValue, presets?.value));
        })
        // A preset read that fails before any route showed: the host's own route
        // stands in, without counting as applied, so a pending full read still lands.
        .catch(() =>
          snapshot.then((snapshotValue) => {
            if (live && !shown) setMainRoute(routeOf(snapshotValue, undefined));
          })
        )
        .catch(() => {});
    };
    read();
    // A setup or settings change (or a first-run New task pick) rewrites the Lead preset.
    const unsubscribe = subscribeSetupChanges(read);
    // The core publishes a saved Lead after the save answers: the first re-read can still see the old preset.
    const unfollow = subscribePresetsPushes(api, read);
    return () => {
      live = false;
      unsubscribe();
      unfollow();
    };
  }, [active, api]);
  return [mainRoute, setMainRoute];
}
