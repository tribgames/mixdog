// Settings → Bots: whether the core writes a resting bot chat's compaction summary ahead
// (`desktop.botIdlePrecompute`, one global value).
import { useRef, useState } from 'react';

import type { DesktopApi } from '../../shared/contract';
import { t } from '../i18n';
import { ToggleRow } from './capability-controls';
import { desktopBridge } from './desktop-bridge';
import { writeDesktopStatus } from './desktop-status-cache';
import { useDesktopStatus } from './use-desktop-status';

export function BotIdleCompactRow({ disabled }: { disabled?: boolean }) {
  const api = desktopBridge<Partial<DesktopApi>>();
  const settings = useDesktopStatus(api, 'settings');
  const latestWrite = useRef(0);
  const [failed, setFailed] = useState(false);
  if (!settings || !api?.updateSetting) return null;
  return (
    <>
      <ToggleRow
        title={t('Compact ahead while resting')}
        description={t('Summarizes a resting bot chat ahead, so your next message does not wait.')}
        showDescription
        checked={settings.botIdlePrecompute !== false}
        disabled={disabled}
        onChange={(enabled) => {
          const write = ++latestWrite.current;
          setFailed(false);
          void writeDesktopStatus(api, 'settings', () => api.updateSetting?.('botIdlePrecompute', enabled), {
            botIdlePrecompute: enabled,
          }).catch(() => {
            if (write === latestWrite.current) setFailed(true);
          });
        }}
      />
      {failed && <p role="alert">{t('The setting could not be saved.')}</p>}
    </>
  );
}
