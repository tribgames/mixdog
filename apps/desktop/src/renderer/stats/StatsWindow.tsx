import { type Ref, useRef, useState } from 'react';

import { t, uiFormatLocale } from '../i18n';
import { useMobileBack } from '../mobile-back';
import { usePhoneSurfaceMarked } from '../mobile-surface';
import type { SettingsSection } from '../slash-commands';
import { Dialog } from '../ui/dialog';
import { useStatsContent } from './stats-content';
import { type PageId, StatsMenu } from './stats-menu';
import { told } from './stats-parts';
import { type StatsApi, useStatsRoutes } from './stats-routes';
import { useSharedFigures } from './use-shared-figures';

const EDGES = { beside: 80 };

/** The time of the figures while the server is out of reach; of another day, with the day. */
function timeOf(since: number): string {
  const time = new Date(since);
  const isToday = time.toDateString() === new Date().toDateString();
  return new Intl.DateTimeFormat(uiFormatLocale(), {
    ...(isToday ? {} : { month: 'short', day: 'numeric' }),
    hour: '2-digit',
    minute: '2-digit',
    hourCycle: 'h23',
  }).format(time);
}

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
  const name = useRef<HTMLElement>(null);
  const routes = useStatsRoutes(api);
  const { page, goTo, title, hint, since, head, below, room } = useStatsContent({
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
    name,
  });
  // The window's own way back closes it: on a page this one comes before it.
  useMobileBack(phone && !listing, () => setListing(true));
  const open = (next: PageId) => {
    goTo(next);
    setListing(false);
  };

  return (
    <Dialog
      size="large"
      flush
      title={listing ? t('Statistics') : title}
      badge={
        !listing &&
        (hint ? (
          <button
            ref={name as Ref<HTMLButtonElement>}
            type="button"
            className="pubstats-title"
            aria-label={`${title}, ${hint}`}
            {...told(hint)}
          >
            {title}
          </button>
        ) : (
          <span ref={name} className="pubstats-title" aria-hidden="true">
            {title}
          </span>
        ))
      }
      rail={<StatsMenu page={page} onPage={open} />}
      tools={!listing && head}
      closeLabel={phone && !listing ? t('Back') : undefined}
      onClose={() => (phone && !listing ? setListing(true) : onClose())}
    >
      {listing ? (
        <StatsMenu phone onPage={open} />
      ) : (
        <div className="pubstats-window">
          {since !== null && (
            <p className="pubstats-lost" role="status">
              {t('Not connected')}
              <small>{t('Statistics: As of {{time}}', { time: timeOf(since) })}</small>
            </p>
          )}
          {below}
          {room}
        </div>
      )}
    </Dialog>
  );
}
