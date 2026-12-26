// Settings → Storage: what the app's data takes on this PC, by kind, and deleting it by choice.
import { Check } from 'lucide-react';
import { type ReactNode, useEffect, useState } from 'react';
import type { StorageCleanRun } from '../../../../../packages/protocol/src/index.ts';
import { showDesktopToast } from '../desktop-toasts';
import { errorSummary, ErrorNotice } from '../ErrorNotice';
import { t } from '../i18n';
import { ProgressSpinner } from '../ProgressSpinner';
import { Group } from '../ui/group';
import { Button } from '../ui/primitives';
import { SlotProgress } from './built-in-install-progress';
import { SettingsPanelPlaceholder } from './capability-controls';
import type { PanelContext } from './capability-data';
import { StorageCleanDialog } from './storage-clean-dialog';
import { itemName, refusalText, storageKindLabel, storageSize } from './storage-model';
import {
  cancelStorageClean,
  cleanStorage,
  isCleaning,
  readStorage,
  type StoragePlace,
  type StorageState,
  useStorage,
} from './storage-store';
import './storage-panel.css';

const SEEN_RUN_KEY = 'mixdog.desktop.storage-clean-seen.v1';

const failed = (reason: unknown) => showDesktopToast(errorSummary(reason), 'error');

function seenRun(): string {
  try {
    return window.localStorage.getItem(SEEN_RUN_KEY) ?? '';
  } catch {
    return '';
  }
}

/** The run the page shows: the one at work, or the last one until the page that showed its end is left. */
function useShownRun(run: StorageCleanRun | null): StorageCleanRun | null {
  const [seenBefore] = useState(seenRun);
  const ended = run && !isCleaning(run) ? run.runId : '';
  useEffect(() => {
    if (!ended) return;
    try {
      window.localStorage.setItem(SEEN_RUN_KEY, ended);
    } catch {
      /* the end shows again on the next visit */
    }
  }, [ended]);
  return ended && ended === seenBefore ? null : run;
}

function StorageFailures({ run, busy, place }: { run: StorageCleanRun; busy: boolean; place: StoragePlace }) {
  const [asking, setAsking] = useState(false);
  const retry = () => {
    setAsking(true);
    cleanStorage(
      run.failures.map(({ id }) => id),
      place
    )
      .catch(failed)
      .finally(() => setAsking(false));
  };
  return (
    <div className="storage-failures" role="status">
      <div>
        <strong>{t('{{count}} items left', { count: run.failures.length })}</strong>
        <Button disabled={busy || asking} onClick={retry}>
          {t('Retry')}
        </Button>
      </div>
      <ul>
        {run.failures.map(({ id, name, kind, reason, message }) => (
          <li key={id} title={message}>
            <span>{itemName({ name, kind: kind ?? 'other' })}</span>
            <small>{refusalText(reason)}</small>
          </li>
        ))}
      </ul>
    </div>
  );
}

function StorageRow({
  place,
  label,
  bytes,
  working,
  cleanable,
  primary,
  shown,
  running,
  children,
  onClean,
}: {
  place: StoragePlace;
  label: string;
  bytes: number;
  /** The figure is not whole yet, or the popup waits for its first items. */
  working: string;
  cleanable: boolean;
  primary?: boolean;
  /** The run this row shows. */
  shown: StorageCleanRun | null;
  /** A run is at work, here or on another row. */
  running: boolean;
  children: ReactNode;
  onClean(): void;
}) {
  const active = shown && isCleaning(shown) ? shown : null;
  const ended = shown && !active ? shown : null;
  return (
    <div className="mixdog-settings__row storage-row">
      <span className="mixdog-settings__row-title">{label}</span>
      <span className="storage-size">{storageSize(bytes)}</span>
      <span className="storage-working">
        {working && <ProgressSpinner size={14} role="img" aria-label={working} />}
      </span>
      <div className="settings-row-control">
        {active && (
          <SlotProgress
            percent={active.total ? Math.round((active.done / active.total) * 100) : null}
            label={t('Cleaning up…')}
          />
        )}
        {ended && (ended.freedBytes > 0 || ended.state === 'interrupted' || ended.state === 'failed') && (
          <span className="storage-freed" role="status">
            {ended.state === 'interrupted' || ended.state === 'failed' ? (
              t('Cleanup stopped')
            ) : (
              <Check size={16} aria-hidden="true" />
            )}
            {ended.freedBytes > 0 && <span>{t('{{size}} freed', { size: storageSize(ended.freedBytes) })}</span>}
          </span>
        )}
        {/* One button through a run: the focus that started it stays on what ends it. */}
        <Button
          variant={primary && !active ? 'primary' : 'secondary'}
          aria-label={active || place === 'all' ? undefined : t('Clean up {{name}}', { name: label })}
          disabled={active ? active.state === 'stopping' : running || !cleanable}
          onClick={active ? () => void cancelStorageClean(active.runId).catch(failed) : onClean}
        >
          {active ? t('Cancel') : children}
        </Button>
      </div>
      {ended && ended.failures.length > 0 && <StorageFailures run={ended} busy={running} place={place} />}
    </div>
  );
}

function StorageRows({
  summary,
  run,
  started,
}: {
  summary: NonNullable<StorageState['summary']>;
} & Pick<StorageState, 'run' | 'started'>) {
  const shownRun = useShownRun(run);
  const running = isCleaning(run);
  const [asked, setAsked] = useState<{ place: StoragePlace; open: boolean } | null>(null);
  const shownAt = started && started.runId === shownRun?.runId ? started.place : 'all';
  const rowOf = (place: StoragePlace, measuring: boolean) => ({
    place,
    working: asked?.place === place && !asked.open ? t('Loading…') : measuring ? t('Measuring…') : '',
    shown: shownAt === place ? shownRun : null,
    running,
    onClean: () => setAsked({ place, open: false }),
  });
  return (
    <div className="storage-page">
      <Group>
        <StorageRow
          {...rowOf('all', summary.measuring)}
          label={t('Storage: Total')}
          bytes={summary.totalBytes}
          cleanable={summary.safeCount > 0}
          primary
        >
          {t('Clean up all')}
        </StorageRow>
      </Group>
      <Group title={t('By type')}>
        {summary.kinds.map(({ kind, bytes, measuring, cleanable }) => (
          <StorageRow
            key={kind}
            {...rowOf(kind, measuring)}
            label={storageKindLabel(kind)}
            bytes={bytes}
            cleanable={cleanable}
          >
            {t('Clean up')}
          </StorageRow>
        ))}
      </Group>
      {asked && (
        <StorageCleanDialog
          place={asked.place}
          measured={!summary.measuring}
          onReady={() => setAsked((held) => held && { ...held, open: true })}
          onClose={() => setAsked(null)}
        />
      )}
    </div>
  );
}

export function StoragePanel({ active = true }: Partial<Pick<PanelContext, 'active'>>) {
  const { summary, run, started, error } = useStorage(active);
  if (summary) return <StorageRows summary={summary} run={run} started={started} />;
  if (error)
    return <ErrorNotice failed={t("Couldn't load storage.")} error={error} onRetry={() => void readStorage()} alone />;
  return <SettingsPanelPlaceholder label={t('Loading…')} />;
}
