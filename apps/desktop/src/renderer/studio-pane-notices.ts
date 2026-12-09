import { useState, type Dispatch, type SetStateAction } from 'react';

import { type ScreenNotice, screenNoticeText } from './ErrorNotice';
import { openDreaminaSettings } from './connector-connect';
import { t } from './i18n';
import { openProviderSettings } from './open-provider-settings-event';
import {
  type StudioNotice,
  studioNoProviderText,
  studioNoticeText,
  studioSpendNotice,
} from './studio-composer-notice';
import type { StudioLoadPart } from './studio-pane-catalog';
import type { MediaKind, MediaLane } from './studio-support';

export function useStudioPaneNotices({
  availableCount,
  balance,
  catalogErrorText,
  catalogSettled,
  creditLimit,
  error,
  failure,
  galleryLoading,
  kind,
  lane,
  lanes,
  loading,
  missing,
  pendingJobsCount,
  priceCredits,
  retry,
  setError,
  visibleAssetsCount,
}: {
  availableCount: number;
  balance: number | string | null;
  catalogErrorText: string;
  catalogSettled: boolean;
  creditLimit: number | null;
  error: ScreenNotice;
  failure: { notice: ScreenNotice; parts: readonly StudioLoadPart[] } | null;
  galleryLoading: boolean;
  kind: MediaKind;
  lane: MediaLane | null;
  lanes: readonly MediaLane[];
  loading: boolean;
  missing: string;
  pendingJobsCount: number;
  priceCredits: number | null;
  retry: (parts?: readonly StudioLoadPart[]) => void;
  setError: Dispatch<SetStateAction<ScreenNotice>>;
  visibleAssetsCount: number;
}) {
  // One line on the composer's top edge: why Generate cannot run, or what went wrong.
  const spend =
    lane?.authType === 'connector' ? studioSpendNotice(priceCredits, creditLimit, balance, openDreaminaSettings) : null;
  const noProvider = studioNoProviderText(kind);
  const anyCatalogPending = lanes.some(
    (entry) => entry.authenticated && entry.catalogPending && entry.supportedKinds?.includes(kind)
  );
  const catalogReady = catalogSettled && !anyCatalogPending;
  let block: StudioNotice | null = null;
  if (!lane) {
    if (!catalogReady) {
      block = { tone: 'info', text: t('Loading models…') };
    } else if (availableCount > 0) {
      block = { tone: 'info', text: t('Select model'), onAsk: true };
    } else {
      block = {
        tone: 'warning',
        text: noProvider,
        action: { label: t('Connect providers'), onPress: openProviderSettings },
        // An empty gallery already says so over its blank.
        onAsk: visibleAssetsCount === 0 && pendingJobsCount === 0 && !galleryLoading,
      };
    }
  } else if (missing) {
    block = { tone: 'warning', text: missing };
  } else {
    block = spend;
  }
  const catalogFailed = Boolean(catalogErrorText) && screenNoticeText(error) === catalogErrorText;
  const loadFailed = error && failure?.notice === error ? failure.parts : null;
  const reload: readonly StudioLoadPart[] | null = loadFailed ?? (catalogFailed ? ['models'] : null);
  let reloadLabel = t('Reload gallery');
  if (reload?.length === 2) reloadLabel = t('Reload all');
  else if (reload?.[0] === 'models') reloadLabel = t('Reload models');
  const errorNotice: StudioNotice | null = error
    ? {
        tone: 'danger',
        // A catalog failure reads as the runtime wrote it (lane, auth, reason).
        ...(catalogFailed ? { text: catalogErrorText } : studioNoticeText(error)),
        action: reload ? { label: reloadLabel, disabled: loading, onPress: () => retry(reload) } : undefined,
        onDismiss: () => setError(''),
      }
    : null;
  const [dismissedWarnings, setDismissedWarnings] = useState<ReadonlySet<string>>(() => new Set());
  const warned = lanes.find(
    (entry) => entry.catalogWarning && !dismissedWarnings.has(`${entry.id}:${entry.catalogWarning}`)
  );
  const warningNotice: StudioNotice | null = warned
    ? {
        tone: 'warning',
        text: `${warned.label}: ${warned.catalogWarning}`,
        onDismiss: () =>
          setDismissedWarnings((current) => new Set(current).add(`${warned.id}:${warned.catalogWarning}`)),
      }
    : null;
  const modelEmptyText = catalogReady ? noProvider : t('Loading models…');
  const selectingNotice = errorNotice ?? warningNotice;

  return { block, errorNotice, modelEmptyText, selectingNotice, spend, warningNotice };
}
