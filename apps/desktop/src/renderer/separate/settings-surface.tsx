import { type ComponentType, lazy, Suspense, useEffect, useState } from 'react';

import type { SeparatePart } from '../../shared/separate-window';
import { RemoteClaimPrompt } from '../RemoteClaimPrompt';
import { SettingsView } from '../settings/SettingsView';
import { requestConnectionDialog } from '../settings/connection-intent';
import type { SettingsCategory } from '../settings/settings-items';
import { loadWorktreeSettings } from '../settings/worktree-settings-store';
import { askSettings, askUpdate } from './conversation-requests';
import {
  COMPOSE_EVENT,
  SETTINGS_EVENTS,
  SETTINGS_TOUR_EVENT,
  type SettingsHandover,
  type SettingsTour,
  type SettingsTourNews,
} from './settings-window';
import type { SeparateSurface, SeparateSurfaceProps } from './surface';

type SettingsPart = Extract<SeparatePart, { kind: 'settings' }>;

void loadWorktreeSettings();

/** The stop of the starter guide's tour that stands in settings; the main window walks the tour. */
type TourProps = { tour: SettingsTour; onNews(what: SettingsTourNews['what']): void };
const Tour: ComponentType<TourProps> = lazy(() =>
  Promise.all([import('../starter-stops'), import('../StarterTour')]).then(([{ starterStops }, { StarterTour }]) => ({
    default: ({ tour, onNews }: TourProps) => {
      const stop = starterStops().find(({ id }) => id === tour.stop);
      return stop ? (
        <StarterTour
          stop={stop}
          turn={tour.turn}
          total={tour.total}
          onSeen={() => onNews('seen')}
          onNext={() => onNews('next')}
          onBack={tour.turn > 1 ? () => onNews('back') : undefined}
          onSkip={() => onNews('skip')}
          onAbsent={() => onNews('absent')}
        />
      ) : null;
    },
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
  const tellTour = (what: SettingsTourNews['what']) => {
    if (what !== 'seen') setToured(handover);
    tell(SETTINGS_TOUR_EVENT, { stop: tour?.stop, what } satisfies SettingsTourNews);
  };
  return (
    <>
      <SettingsView
        windowed
        initialSection={section}
        opening={handover}
        onCategory={show}
        onCompose={compose}
        onOpenView={askSettings}
        onOpenUpdate={askUpdate}
        onClose={onClose}
      />
      <RemoteClaimPrompt />
      {tour && toured !== handover && (
        <Suspense fallback={null}>
          <Tour tour={tour} onNews={tellTour} />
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
