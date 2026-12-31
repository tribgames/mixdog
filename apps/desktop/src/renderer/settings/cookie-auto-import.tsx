import { useEffect, useRef, useState } from 'react';

import type { DesktopApi, DesktopBrowserImportProfile, DesktopCookieAutoImportStatus } from '../../shared/contract';
import { ErrorNotice } from '../ErrorNotice';
import { t, uiFormatLocale } from '../i18n';
import { momentText } from '../time-format-preference';
import { SelectRow, ToggleRow } from './capability-controls';
import { watchSettingsRead } from './read-recovery';
import { Group, Row } from '../ui/group';
import { Button } from '../ui/primitives';

type CookieAutoImportApi = Partial<
  Pick<
    DesktopApi,
    | 'browserCookieAutoImportStatus'
    | 'browserCookieAutoImportConfigure'
    | 'browserCookieAutoImportForgetKey'
    | 'browserProfileImportSources'
    | 'sections'
  >
>;

/** How the last run went; empty until there is one to report. */
function cookieAutoImportSummary(status: DesktopCookieAutoImportStatus): string {
  if (status.running) return t('In progress');
  // A skip is reported only while it is the latest attempt, so it outranks an earlier recorded failure.
  if (!status.needsManualImport && !status.skippedChromeRunning && status.lastError) {
    return t('Last import failed: {{error}}', { error: status.lastError });
  }
  let state = '';
  if (status.needsManualImport) {
    state = status.keySaved
      ? t('Press Import once.')
      : t('Needs one manual import: use Import to approve once and save the Chrome key.');
  } else if (status.skippedChromeRunning) {
    state = t('Last import skipped: Chrome was running. Close Chrome to import cookies.');
  }
  const last =
    status.lastImportAt === undefined
      ? ''
      : t('Imported {{total}} cookies on {{time}}', {
          time: momentText(status.lastImportAt, uiFormatLocale()),
          total: (status.lastCount ?? 0).toLocaleString(uiFormatLocale()),
        });
  return [state, last].filter(Boolean).join(' ');
}

export function CookieAutoImportGroup({
  api,
  active,
  revision,
}: {
  api: CookieAutoImportApi;
  active: boolean;
  /** Changes when a manual import finished, which may have saved the key. */
  revision: number;
}) {
  const [status, setStatus] = useState<DesktopCookieAutoImportStatus | null>(null);
  const [profiles, setProfiles] = useState<DesktopBrowserImportProfile[]>([]);
  const [error, setError] = useState('');
  const writing = useRef(false);
  const [busy, setBusy] = useState(false);
  const version = useRef(0);
  const refreshStatus = useRef<(() => void) | null>(null);
  const refreshProfiles = useRef<(() => void) | null>(null);

  useEffect(() => {
    const read = api.browserCookieAutoImportStatus;
    if (!active || !read) return undefined;
    let live = true;
    const watch = watchSettingsRead(
      api,
      async (signal) => {
        if (writing.current) return;
        const stamp = version.current;
        const next = await read();
        if (live && !signal.aborted && stamp === version.current && !writing.current) setStatus(next);
      },
      5_000
    );
    refreshStatus.current = watch.replace;
    return () => {
      live = false;
      refreshStatus.current = null;
      watch.stop();
    };
  }, [active, api]);

  useEffect(() => {
    const sources = api.browserProfileImportSources;
    if (!active || !sources || !api.browserCookieAutoImportStatus) return undefined;
    let live = true;
    const watch = watchSettingsRead(
      api,
      async (signal) => {
        const next = await sources();
        if (live && !signal.aborted) setProfiles(next.find((source) => source.supports.cookies)?.profiles ?? []);
      },
      30_000
    );
    refreshProfiles.current = watch.replace;
    return () => {
      live = false;
      refreshProfiles.current = null;
      watch.stop();
    };
  }, [active, api]);

  const seenRevision = useRef(revision);
  useEffect(() => {
    if (revision === seenRevision.current) return;
    seenRevision.current = revision;
    refreshStatus.current?.();
    refreshProfiles.current?.();
  }, [revision]);

  if (!status || (!status.profileId && profiles.length === 0) || !api.browserCookieAutoImportConfigure) return null;
  const summary = status.enabled || status.lastImportAt !== undefined ? cookieAutoImportSummary(status) : '';

  const run = async (work: () => Promise<DesktopCookieAutoImportStatus> | undefined) => {
    if (writing.current) return;
    writing.current = true;
    version.current += 1;
    setBusy(true);
    setError('');
    await Promise.resolve()
      .then(work)
      .then((next) => {
        if (next) setStatus(next);
      })
      .catch((reason) => setError(reason instanceof Error ? reason.message : String(reason)))
      .finally(() => {
        writing.current = false;
        setBusy(false);
      });
  };
  // The profile the runs use, even when Chrome no longer lists it (shown as missing, never replaced).
  // Until one is bound, the first listed is what a toggle or choice here binds.
  const bound = status.profileId;
  const missing = bound !== '' && !profiles.some((profile) => profile.id === bound);
  const selected = bound !== '' ? bound : (profiles[0]?.id ?? '');

  return (
    <Group>
      <ToggleRow
        title={t('Import cookies automatically')}
        description={
          status.keyStorageAvailable
            ? t('Imports again when the app starts or Chrome closes. Sites you signed out of are left out.')
            : t('This PC can’t protect a saved key; imports need approval (auto off).')
        }
        showDescription
        disabled={busy}
        checked={status.enabled}
        onChange={(next) => run(() => api.browserCookieAutoImportConfigure?.({ enabled: next, profileId: selected }))}
      />
      <SelectRow
        title={t('Chrome profile')}
        description={summary && <span role="status">{summary}</span>}
        showDescription
        disabled={busy}
        value={selected}
        options={[
          ...(missing ? [{ value: bound, label: t('{{id}} (profile not found)', { id: bound }) }] : []),
          ...profiles.map((profile) => ({
            value: profile.id,
            label: profile.accountEmail ? `${profile.name} (${profile.accountEmail})` : profile.name,
          })),
        ]}
        onChange={(value) => {
          void run(() => api.browserCookieAutoImportConfigure?.({ enabled: status.enabled, profileId: value }));
        }}
      />
      {status.keySaved && (
        <Row
          title={t('Saved Chrome key')}
          description={t('Kept encrypted on this PC. If you forget it, you need to import once by hand.')}
          layout="auto"
        >
          <Button
            variant="quiet-danger"
            size="sm"
            disabled={busy}
            onClick={() => void run(() => api.browserCookieAutoImportForgetKey?.())}
          >
            {t('Forget')}
          </Button>
        </Row>
      )}
      {error && <ErrorNotice error={error} />}
    </Group>
  );
}
