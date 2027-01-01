// Settings → General: whether finished background commands and settled agents
// leave the composer status bar by themselves (ComposerIsland useAutoCleanup).
import { type ReactNode, useRef, useState } from 'react';

import type { DesktopApi } from '../../shared/contract';
import { t } from '../i18n';
import { ToggleRow } from './capability-controls';
import type { PanelContext } from './capability-data';
import { writeDesktopStatus } from './desktop-status-cache';
import { desktopBridge } from './desktop-bridge';
import { useDesktopStatus } from './use-desktop-status';
import { Group } from '../ui/group';

/** `children`: more rows of its card. */
export function AutoCleanupSetting({ pending, children }: Pick<PanelContext, 'pending'> & { children?: ReactNode }) {
  const api = desktopBridge<Partial<DesktopApi>>();
  // Hidden only while unknown; a late or failed first read is corrected by the next settings announcement.
  const settings = useDesktopStatus(api, 'settings');
  const latestWrite = useRef(0);
  const [failed, setFailed] = useState(false);
  if (!settings || !api?.updateSetting) return children ? <Group>{children}</Group> : null;
  return (
    <Group>
      <ToggleRow
        title={t('Auto cleanup')}
        description={t('Clears finished commands and agents from the status bar.')}
        showDescription
        checked={settings.autoCleanupFinished !== false}
        disabled={Boolean(pending)}
        onChange={(enabled) => {
          const write = ++latestWrite.current;
          setFailed(false);
          // The choice shows while the write is in flight; a failed write leaves the confirmed value.
          void writeDesktopStatus(api, 'settings', () => api.updateSetting?.('autoCleanupFinished', enabled), {
            autoCleanupFinished: enabled,
          }).catch(() => {
            if (write === latestWrite.current) setFailed(true);
          });
        }}
      />
      {failed && (
        <p className="settings-error" role="alert">
          {t('The setting could not be saved.')}
        </p>
      )}
      {children}
    </Group>
  );
}
