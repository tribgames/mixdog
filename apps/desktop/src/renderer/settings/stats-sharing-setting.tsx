import { useEffect, useState } from 'react';

import { t } from '../i18n';
import { readStatsSharing, setStatsSharing, useStatsSharing } from '../shared-stats';
import { atNextConnection } from '../shown-once';
import { Group } from '../ui/group';
import { ToggleRow } from './capability-controls';
import type { PanelContext } from './capability-data';

/** Settings → General: taking part in the shared statistics; nothing where the core has no server for them. */
export function StatsSharingSetting({ pending }: Pick<PanelContext, 'pending'>) {
  const sharing = useStatsSharing();
  const unread = !sharing;
  const [failed, setFailed] = useState(false);
  useEffect(() => void readStatsSharing(), []);
  useEffect(() => (unread ? atNextConnection(() => void readStatsSharing()) : undefined), [unread]);
  if (!sharing?.offered) return null;
  return (
    <Group title={t('Statistics')}>
      <ToggleRow
        title={t('Join statistics')}
        description={t('Personal details, conversations, code and files are not collected.')}
        showDescription
        checked={sharing.joined}
        disabled={Boolean(pending)}
        onChange={(enabled) => {
          setFailed(false);
          return setStatsSharing(enabled).then(
            () => true,
            () => {
              setFailed(true);
              return false;
            }
          );
        }}
      />
      {failed && (
        <p className="settings-error" role="alert">
          {t('The setting could not be saved.')}
        </p>
      )}
    </Group>
  );
}
