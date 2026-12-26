import { useEffect, useState } from 'react';
import { createPortal } from 'react-dom';

import { t } from './i18n';
import { enqueueRemoteClientClaim, normalizeRemoteClientClaim, pruneRemoteClientClaims } from './remote-claim-queue';
import { OPEN_CONNECTION_SETTINGS_EVENT } from './remote-claim-events';
import { isRemoteClaimPromptActive, subscribeRemoteClaimPromptActive } from './remote-claim-prompt-state';
import { claimDisplay, claimQueueSnapshot, updateClaimQueue, useClaimQueue } from './remote-claim-store';
import { sectionStoreFor } from './section-store';
import { requestConnectionDialog } from './settings/connection-intent';
import { startSettingsReadRecovery } from './settings/read-recovery';

/** Keeps the waiting requests of its window (remote-claim-store) and shows the notice. Each window that can answer one mounts it. */
export function RemoteClaimPrompt() {
  const queue = useClaimQueue();
  const [dialogOpen, setDialogOpen] = useState(isRemoteClaimPromptActive);
  const api = window.mixdogDesktop;

  // biome-ignore lint/correctness/useExhaustiveDependencies: api is window.mixdogDesktop; keeping it as a dependency re-subscribes if the bridge object is replaced.
  useEffect(() => {
    if (typeof api?.subscribeRemoteClientClaim !== 'function') return undefined;
    return api.subscribeRemoteClientClaim((claim) => {
      const normalized = normalizeRemoteClientClaim(claim);
      // A reloaded copy of the same container replaces its stale card instead
      // of stacking another approval behind it.
      if (normalized) updateClaimQueue((current) => enqueueRemoteClientClaim(current, normalized));
    });
  }, [api]);

  useEffect(() => subscribeRemoteClaimPromptActive(setDialogOpen), []);

  // biome-ignore lint/correctness/useExhaustiveDependencies: api is window.mixdogDesktop; keeping it as a dependency reloads the claims if the bridge object is replaced.
  useEffect(() => {
    if (!api?.listRemoteClientClaims) return undefined;
    let live = true;
    const recovery = startSettingsReadRecovery(async () => {
      const before = claimQueueSnapshot();
      const state = await api.getRemoteConnectionState?.();
      const claims = state?.claims ?? (await api.listRemoteClientClaims?.());
      if (!live || !claims) return;
      // The list moved on while this was read: what it says is read again.
      if (before !== claimQueueSnapshot()) return recovery.refresh();
      updateClaimQueue((current) =>
        claims.reduce(
          (next, value) => {
            const normalized = normalizeRemoteClientClaim(value);
            return normalized ? enqueueRemoteClientClaim(next, normalized) : next;
          },
          state?.claims ? [] : current
        )
      );
    }, 10_000);
    // The subscription tells new requests only; one answered in another window or on another device leaves with the section.
    const unfollow = sectionStoreFor(api)?.subscribe('remote', recovery.refresh);
    return () => {
      live = false;
      unfollow?.();
      recovery.stop();
      updateClaimQueue(() => []);
    };
  }, [api]);

  const claim = queue[0];

  useEffect(() => {
    if (!claim) return undefined;
    const remaining = claim.expiresAt - Date.now();
    const expire = () => updateClaimQueue((current) => pruneRemoteClientClaims(current));
    if (remaining <= 0) {
      expire();
      return undefined;
    }
    const timer = window.setTimeout(expire, remaining);
    return () => window.clearTimeout(timer);
  }, [claim]);

  if (!claim || dialogOpen) return null;
  // Same lane as the toasts: just below the main panel's tab strip, clear
  // of the title-bar controls.
  const strip = document.querySelector('.main-panel .workspace-tabs-shell')?.getBoundingClientRect();
  return createPortal(
    <div
      className="remote-claim-notice"
      data-modal-background
      role="status"
      style={strip?.height ? { top: Math.round(strip.bottom + 16) } : undefined}
    >
      <div className="remote-claim-notice-text">
        <b>{t('Device connection request')}</b>
        <span>{claimDisplay(claim).name}</span>
      </div>
      <button
        type="button"
        onClick={() => {
          requestConnectionDialog('connect');
          window.dispatchEvent(new Event(OPEN_CONNECTION_SETTINGS_EVENT));
        }}
      >
        {t('View')}
      </button>
    </div>,
    document.body
  );
}
