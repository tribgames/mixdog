import { Check } from 'lucide-react';
import { useState } from 'react';

import { caughtNotice, type ScreenNotice } from '../ErrorNotice';
import { t, uiFormatLocale } from '../i18n';
import { usePhoneSurfaceMarked } from '../mobile-surface';
import { setStatsSharing } from '../shared-stats';
import { Dialog } from '../ui/dialog';
import { openExternalUrl } from './desktop-bridge';
import './stats-question.css';

const privacyPolicyUrl = () => `https://mixdog.ai/${uiFormatLocale() === 'ko' ? 'ko/' : ''}privacy/`;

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
          t(
            "The figures of everyone taking part are added up and shown in the app's statistics and on a public web page."
          ),
          t(
            'Your last 30 days of usage are included from the start, and the figures you sent are deleted after 60 days.'
          ),
          t('You can turn it off in Settings at any time, and nothing more is sent from then on.'),
        ].map((promise) => (
          <li key={promise}>
            <Check size={16} aria-hidden="true" />
            <span>{promise}</span>
          </li>
        ))}
      </ul>
      <button type="button" className="stats-privacy" onClick={() => openExternalUrl(privacyPolicyUrl())}>
        {t('View the privacy policy ↗')}
      </button>
    </Dialog>
  );
}
