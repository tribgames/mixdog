import { type ComponentType, lazy, Suspense, useCallback, useEffect, useState } from 'react';

import type { SeparatePart } from '../../shared/separate-window';
import { SettingsView } from '../settings/SettingsView';
import { requestConnectionDialog } from '../settings/connection-intent';
import type { SettingsCategory } from '../settings/settings-items';
import { loadWorktreeSettings } from '../settings/worktree-settings-store';
import { useSettingsChangeSync } from '../setup-change-refresh';
import { useProviderModelsSync } from '../sidebar-reference-cache';
import {
  COMPOSE_EVENT,
  SETTINGS_EVENTS,
  SETTINGS_TOUR_ENDED_EVENT,
  type SettingsHandover,
  type SettingsTour,
} from './settings-window';
import type { SeparateSurface, SeparateSurfaceProps } from './surface';

type SettingsPart = Extract<SeparatePart, { kind: 'settings' }>;

void loadWorktreeSettings();

const Tour: ComponentType<{ tour: SettingsTour; onClose(finished: boolean, handedOff: boolean): void }> = lazy(() =>
  Promise.all([import('../StarterGuide'), import('../StarterTour')]).then(([{ starterTours }, { StarterTour }]) => ({
    default: ({ tour, onClose }: { tour: SettingsTour; onClose(finished: boolean, handedOff: boolean): void }) => (
      <StarterTour stops={starterTours()[tour]} onClose={onClose} />
    ),
  }))
);

let shown: SettingsCategory | undefined;
const show = (category: SettingsCategory): void => {
  shown = category;
};

const tell = (name: string, detail?: unknown, raise = false): void =>
  window.mixdogDesktop.separate?.self?.tell({ name, detail, ...(raise ? { raise } : {}) });
const compose = (text: string): void => tell(COMPOSE_EVENT, text, true);

const asked = new WeakSet<object>();
/** The Connection page takes the request as it mounts, or hears of it. */
function askDialog(handover: SettingsHandover): void {
  if (!handover.dialog || asked.has(handover)) return;
  asked.add(handover);
  requestConnectionDialog(handover.dialog, handover.sshHost);
}

function Surface({ handover, onClose }: SeparateSurfaceProps<SettingsPart>) {
  useSettingsChangeSync(window.mixdogDesktop);
  useProviderModelsSync(window.mixdogDesktop);
  useEffect(() => {
    const relay = (event: Event) => tell(event.type, (event as CustomEvent).detail, SETTINGS_EVENTS[event.type]);
    for (const name of Object.keys(SETTINGS_EVENTS)) window.addEventListener(name, relay);
    return () => {
      for (const name of Object.keys(SETTINGS_EVENTS)) window.removeEventListener(name, relay);
    };
  }, []);
  const { section = null, tour } = handover as SettingsHandover;
  useState(() => askDialog(handover));
  useEffect(() => askDialog(handover), [handover]);
  const [toured, setToured] = useState<unknown>(null);
  const endTour = useCallback(
    (finished: boolean, handedOff: boolean) => {
      setToured(handover);
      tell(SETTINGS_TOUR_ENDED_EVENT, { finished, handedOff });
    },
    [handover]
  );
  return (
    <>
      <SettingsView
        windowed
        initialSection={section}
        opening={handover}
        onCategory={show}
        onCompose={compose}
        onClose={onClose}
      />
      {tour && toured !== handover && (
        <Suspense fallback={null}>
          <Tour tour={tour} onClose={endTour} />
        </Suspense>
      )}
    </>
  );
}

export const settingsSurface: SeparateSurface<SettingsPart> = {
  kind: 'settings',
  Surface,
  collect: () => ({ section: shown }),
  // Settings have no place in the main window to go back to.
  restore: () => undefined,
};
