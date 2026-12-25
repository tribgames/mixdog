import { useMemo } from 'react';

import { isSshConnectionWindow } from '../desktop-connection';
import { useMobileRemoteSurface } from '../mobile-surface';
import { useRemoteHostOpenAccess } from '../remote-host-access';
import { isRemoteHostRenderer } from '../remote-ui-projection';
import { type SettingsCategory, settingsPagesFor } from './settings-items';

/** The settings pages of the surface this renderer runs on. */
export function useSettingsPages() {
  const remote = isRemoteHostRenderer();
  // A host that announces open access serves the Providers and Developer pages;
  // an older one refuses their calls, so they stay hidden.
  const hostOpenAccess = useRemoteHostOpenAccess();
  const serverWindow = isSshConnectionWindow();
  const phone = useMobileRemoteSurface();
  return useMemo(() => {
    const lists = settingsPagesFor({ remote, hostOpenAccess, serverWindow, phone });
    const values = new Set<string>([...lists.pages, ...lists.devicePages].map(({ value }) => value));
    const has = (page: string): page is SettingsCategory => values.has(page);
    return { ...lists, remote, hostOpenAccess, serverWindow, has };
  }, [remote, hostOpenAccess, serverWindow, phone]);
}
