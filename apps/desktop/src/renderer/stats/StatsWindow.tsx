import { useState } from 'react';

import { t } from '../i18n';
import { useMobileBack } from '../mobile-back';
import { usePhoneSurfaceMarked } from '../mobile-surface';
import type { SettingsSection } from '../slash-commands';
import { Dialog } from '../ui/dialog';
import { StatsTools, useStatsContent } from './stats-content';
import { type PageId, StatsMenu } from './stats-menu';
import { told } from './stats-parts';
import { type StatsApi, useStatsRoutes } from './stats-routes';
import { useSharedFigures } from './use-shared-figures';

const EDGES = { beside: 88 };

/** The statistics everybody who takes part shares: a menu, and a page to each entry. */
export default function StatsWindow({
  api = window.mixdogDesktop,
  onOpenSettings,
  onClose,
}: {
  api?: StatsApi;
  onOpenSettings?(section: SettingsSection): void;
  onClose(): void;
}) {
  const phone = usePhoneSurfaceMarked();
  const [listing, setListing] = useState(false);
  const routes = useStatsRoutes(api);
  const { page, goTo, title, hint, isOffered, choices, choose, size, room } = useStatsContent({
    phone,
    useFigures: useSharedFigures,
    person: {
      api,
      routes,
      onLeave: (section) => {
        onClose();
        if (section) onOpenSettings?.(section);
      },
    },
    edges: EDGES,
  });
  // The window's own way back closes it: on a page this one comes before it.
  useMobileBack(phone && !listing, () => setListing(true));
  const open = (next: PageId) => {
    goTo(next);
    setListing(false);
  };

  const count = choices.length;
  const views = choices.includes('view');
  // The choices take a line of their own where the title leaves them no room.
  const ownLine = count > (phone || size === 'tight' ? 1 : size === 'full' ? 4 : 3);
  // On that line two share it, and more have what their words need; four stand in pairs on a phone.
  const shared = ownLine && (views ? phone : count < 3 || (phone && count > 3));
  const width = shared ? undefined : ownLine && count > 2 ? 72 : phone ? 88 : count > 3 ? 132 : 148;
  const tools = (
    <StatsTools line={ownLine} many={count > 3}>
      {choices.map((one) => choose(one, { width: one === 'period' && width === 132 ? 96 : width }))}
    </StatsTools>
  );

  return (
    <Dialog
      size="large"
      flush
      title={listing ? t('Statistics') : title}
      badge={
        !listing &&
        hint && (
          <button
            type="button"
            className="pubstats-hint pubstats-title"
            aria-label={`${title}, ${hint}`}
            {...told(hint)}
          >
            {title}
          </button>
        )
      }
      rail={<StatsMenu page={page} offered={isOffered} onPage={open} />}
      tools={!listing && !ownLine && tools}
      closeLabel={phone && !listing ? t('Back') : undefined}
      onClose={() => (phone && !listing ? setListing(true) : onClose())}
    >
      {listing ? (
        <StatsMenu phone offered={isOffered} onPage={open} />
      ) : (
        <div className="pubstats-window">
          {ownLine && tools}
          {room}
        </div>
      )}
    </Dialog>
  );
}
