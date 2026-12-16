// Settings → General → Sessions: auto-archive of unused sessions and
// auto-delete of archived ones (the core's session auto-retention cycle runs the pass:
// native/core/crates/mixdog-core-session/src/session/auto_retention.rs).
import { useState } from 'react';

import {
  SESSION_AUTO_ARCHIVE_DAY_CHOICES,
  SESSION_AUTO_DELETE_DAY_CHOICES,
  type DesktopApi,
  type DesktopSettings,
  type SessionRetentionSettingKey,
} from '../../shared/contract';
import { t } from '../i18n';
import { OpenSelect } from '../OpenSelect';
import { Group, SelectRow, ToggleRow } from './capability-controls';
import type { PanelContext } from './capability-data';
import { writeDesktopStatus } from './desktop-status-cache';
import { desktopBridge } from './desktop-bridge';
import { useConfirmedDesktopStatus } from './use-desktop-status';

const DAY_LABELS: Readonly<Record<number, string>> = {
  1: '1 day',
  7: '7 days',
  14: '14 days',
  30: '30 days',
  90: '90 days',
};

function dayOptions(choices: readonly number[]) {
  return choices.map((days) => ({ value: String(days), label: t(days === 0 ? 'Never' : DAY_LABELS[days]) }));
}

export function SessionRetentionSettings({ pending }: Pick<PanelContext, 'pending'>) {
  const api = desktopBridge<Partial<DesktopApi>>();
  const settings = useConfirmedDesktopStatus(api, 'settings', Boolean(api?.setSessionRetention));
  const [error, setError] = useState('');
  if (!api?.setSessionRetention || !settings) return null;
  const save = (write: () => Promise<DesktopSettings> | undefined) => {
    setError('');
    void writeDesktopStatus(api, 'settings', write).catch(() => setError(t('The setting could not be saved.')));
  };
  const saveDays = (key: SessionRetentionSettingKey, value: string) => {
    const days = Number(value);
    if (days !== settings[key]) save(() => api.setSessionRetention?.(key, days));
  };
  const busy = Boolean(pending);
  const deleteEnabled = settings.sessionAutoDeleteDays > 0;
  const deleteTitle = t('Delete archived sessions after');
  return (
    <>
      <Group title={t('Sessions')}>
        <SelectRow
          title={t('Auto-archive inactive sessions')}
          description={t('Moves idle sessions to the archive; restore anytime.')}
          showDescription
          value={String(settings.sessionAutoArchiveDays)}
          disabled={busy}
          options={dayOptions(SESSION_AUTO_ARCHIVE_DAY_CHOICES)}
          onChange={(next) => saveDays('sessionAutoArchiveDays', next)}
        />
        <div className="mixdog-settings__row">
          <div className="mixdog-settings__copy">
            <span className="mixdog-settings__row-title">{deleteTitle}</span>
            <span className="mixdog-settings__row-desc">
              {t('Counted from archive date (or when this turned on).')}
            </span>
            <span className="mixdog-settings__row-desc session-retention-warning">
              {t('Deleted sessions cannot be restored.')}
            </span>
          </div>
          <div className="settings-row-control">
            <OpenSelect
              className="settings-select"
              ariaLabel={deleteTitle}
              value={String(settings.sessionAutoDeleteDays)}
              disabled={busy}
              options={dayOptions(SESSION_AUTO_DELETE_DAY_CHOICES)}
              onChange={(next) => saveDays('sessionAutoDeleteDays', next)}
            />
          </div>
        </div>
        {api.updateSetting && (
          <ToggleRow
            title={t('Clean up checkpoints when sessions are auto-deleted')}
            description={
              deleteEnabled
                ? t('Only checkpoints no longer needed by other sessions are removed.')
                : t('Set a deletion period for archived sessions to enable cleanup.')
            }
            showDescription
            checked={settings.sessionAutoDeleteCheckpoints !== false}
            disabled={busy || !deleteEnabled}
            optimistic={false}
            onChange={(enabled) => save(() => api.updateSetting?.('sessionAutoDeleteCheckpoints', enabled))}
          />
        )}
        {error && <p role="alert">{error}</p>}
      </Group>
      <p className="session-retention-note">
        {t('Favorites, bots, active, scheduled, and unread sessions aren’t archived.')}
      </p>
    </>
  );
}
