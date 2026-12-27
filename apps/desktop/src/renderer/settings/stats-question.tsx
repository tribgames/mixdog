import { Check } from 'lucide-react';
import { useState } from 'react';

import { caughtNotice, type ScreenNotice } from '../ErrorNotice';
import { t } from '../i18n';
import { usePhoneSurfaceMarked } from '../mobile-surface';
import { setStatsSharing } from '../shared-stats';
import { Dialog } from '../ui/dialog';
import './stats-question.css';

/** Whether to take part in the shared statistics, asked once (useStatsQuestion). */
export default function StatsQuestion({
  follows,
  onJoined,
  onClose,
}: {
  /** It takes the place of another popup. */
  follows: boolean;
  onJoined(): void;
  onClose(): void;
}) {
  // Nothing in it to fill in: on a phone it stays a card, not a page.
  const size = usePhoneSurfaceMarked() ? 'question' : 'small';
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<ScreenNotice>('');
  const join = async () => {
    setBusy(true);
    setError('');
    try {
      await setStatsSharing(true);
      onJoined();
    } catch (reason) {
      setError(caughtNotice(reason));
      setBusy(false);
    }
  };
  return (
    <Dialog
      size={size}
      title={t('Join statistics')}
      text={t(
        'Share usage data such as models, speed and plans anonymously, and help find the best-performing setups and the most efficient ways to work.'
      )}
      follows={follows}
      error={error}
      locked={busy}
      cancel={t('Later')}
      main={{ label: t('Join and view statistics'), busy, onClick: () => void join() }}
      onClose={onClose}
    >
      <ul className="stats-promises">
        {[
          t('Personal details, conversations, code and files are not collected.'),
          t('Your usage of the last 30 days is included right away.'),
          t('Everything collected can be seen in the statistics.'),
          t('You can turn it off in Settings at any time.'),
        ].map((promise) => (
          <li key={promise}>
            <Check size={16} aria-hidden="true" />
            <span>{promise}</span>
          </li>
        ))}
      </ul>
    </Dialog>
  );
}
