import { Square } from 'lucide-react';
import { type ReactNode, type RefObject, useEffect, useLayoutEffect, useRef, useState } from 'react';
import type {
  LocalRuntimeUpdate as RuntimeUpdate,
  LocalRuntimeUpdateErrorCode,
  LocalRuntimeUpdateOperation,
} from '../../../../../packages/protocol/src/index';
import { ErrorNotice } from '../ErrorNotice';
import { t } from '../i18n';
import { record } from '../record-utils';
import type { RecordValue } from './capability-data';
import { ExtensionAction } from './extension-detail';
import type { LocalProviderActions, LocalRuntimeCommand } from './local-provider-actions';
import {
  installationActive,
  installationPercent,
  localProviderInstallations,
  runtimeLineJob,
} from './local-provider-status';

const ERROR_LINES: Record<LocalRuntimeUpdateErrorCode, () => string> = {
  no_asset_for_platform: () => t('This release has no runtime build for this PC.'),
  hash_mismatch: () => t("The downloaded runtime didn't match its published hash."),
  extract_failed: () => t("The downloaded runtime couldn't be unpacked."),
  smoke_check_failed: () => t('The new runtime failed its test run, so the current one is kept.'),
  download_failed: () => t("The runtime couldn't be downloaded."),
  busy: () => t('Local models are busy. Try again when the current work finishes.'),
  nothing_to_revert: () => t('There is no previous runtime to go back to.'),
};

const INSTALL_CODES: ReadonlySet<LocalRuntimeUpdateErrorCode> = new Set([
  'no_asset_for_platform',
  'hash_mismatch',
  'extract_failed',
  'smoke_check_failed',
  'download_failed',
  'busy',
]);

/** Per operation, the codes whose own line reads true for it; any other code reads as the operation's failure
 *  (`download_failed` is any fetch or write: a check's request, a revert's saved state). */
const OPERATION_LINES: Record<
  LocalRuntimeUpdateOperation,
  { codes: ReadonlySet<LocalRuntimeUpdateErrorCode>; failed: () => string }
> = {
  check: { codes: new Set(['no_asset_for_platform', 'busy']), failed: () => t("Couldn't check for updates") },
  install: { codes: INSTALL_CODES, failed: () => t("Couldn't install the runtime.") },
  update: { codes: INSTALL_CODES, failed: () => t("Couldn't update the runtime.") },
  pin_migration: { codes: INSTALL_CODES, failed: () => t("Couldn't update the runtime.") },
  revert: {
    codes: new Set(['nothing_to_revert', 'busy']),
    failed: () => t("Couldn't switch back to the previous runtime."),
  },
};

function failureLine(operation: unknown, code: unknown): string {
  const known = typeof operation === 'string' && Object.hasOwn(OPERATION_LINES, operation);
  const rule = OPERATION_LINES[known ? (operation as LocalRuntimeUpdateOperation) : 'update'];
  return typeof code === 'string' && rule.codes.has(code as LocalRuntimeUpdateErrorCode)
    ? ERROR_LINES[code as LocalRuntimeUpdateErrorCode]()
    : rule.failed();
}

// A refused command carries its code, not its operation: the command names it.
function commandFailureLine(command: LocalRuntimeCommand, failure: unknown): string {
  if (command === 'stop') return t("Couldn't stop the update.");
  return failureLine(command === 'resume' ? 'update' : command, (failure as { code?: unknown } | null)?.code);
}

/** A line this surface set from a command's answer, with the core's view when it was set. */
type Outcome = ({ failed: LocalRuntimeCommand; failure: unknown } | { reverted: string }) & { view: string };

/** The control a click replaces (disabled while it runs, then swapped) hands focus to what takes its place: the
 *  first enabled action inside `root`, else `status`. */
function useFocusHandoff(rootRef: RefObject<HTMLDivElement | null>, statusRef: RefObject<HTMLDivElement | null>) {
  const hadFocus = useRef(false);
  useLayoutEffect(() => {
    const root = rootRef.current;
    if (!root || !hadFocus.current) return;
    const active = document.activeElement;
    const next = root.querySelector<HTMLButtonElement>('.local-runtime-actions button:not(:disabled)');
    const lost =
      !active || active === document.body
        ? true
        : root.contains(active) && ((active as HTMLButtonElement).disabled === true || active === statusRef.current);
    if (lost && active !== (next ?? statusRef.current)) (next ?? statusRef.current)?.focus();
  });
  useEffect(() => {
    const root = rootRef.current;
    if (!root) return undefined;
    const enter = () => {
      hadFocus.current = true;
    };
    const leave = (event: FocusEvent) => {
      const to = event.relatedTarget as Node | null;
      if (to && !root.contains(to)) hadFocus.current = false;
      else if (!to) {
        const from = event.target as HTMLButtonElement;
        // Focus dropped by a click elsewhere, not by its control being disabled or replaced.
        queueMicrotask(() => {
          if (from.isConnected && !from.disabled && document.activeElement !== from) hadFocus.current = false;
        });
      }
    };
    root.addEventListener('focusin', enter);
    root.addEventListener('focusout', leave);
    return () => {
      root.removeEventListener('focusin', enter);
      root.removeEventListener('focusout', leave);
    };
  }, [rootRef]);
}

/** The installed runtime's line in Info: its version, the update or revert
 *  action on the trailing edge, and one status line under it. */
export function LocalRuntimeUpdate({
  label,
  status,
  actions,
}: {
  label: string;
  status: RecordValue;
  actions: LocalProviderActions;
}) {
  const runtime = record(status.runtime);
  const update = record(runtime.update) as Partial<RuntimeUpdate>;
  const job = localProviderInstallations(status).find(runtimeLineJob);
  const updating = update.state === 'updating';
  const checking = update.state === 'checking';
  // Moving to the pinned build is Mixdog's own step, not the user's update.
  const migrating = !updating && job?.kind === 'pin_migration' && installationActive(job);
  const paused = !updating && job?.kind === 'user_update' && job.state === 'paused';
  const running = updating || checking || migrating;
  const lastError = update.state === 'failed' ? update.lastError : null;
  const failed = lastError ? JSON.stringify([lastError.operation, lastError.code, lastError.detail]) : '';
  const view = `${running}\n${failed}`;
  const latestView = useRef(view);
  latestView.current = view;
  const [outcome, setOutcome] = useState<Outcome | null>(null);
  // A newer core state replaces a line this surface set; a revert clearing a settled failure is its own effect.
  useEffect(() => {
    setOutcome((current) =>
      !current || current.view === view || ('reverted' in current && !running && failed === '') ? current : null
    );
  }, [view, running, failed]);
  const rootRef = useRef<HTMLDivElement>(null);
  const statusRef = useRef<HTMLDivElement>(null);
  useFocusHandoff(rootRef, statusRef);
  const command = async (name: LocalRuntimeCommand, jobId?: string) => {
    setOutcome(null);
    const answer = await actions.runtime(name, jobId);
    if (!answer) return;
    if (!answer.ok) setOutcome({ failed: name, failure: answer.failure, view: latestView.current });
    else if (name === 'revert')
      setOutcome({ reverted: String(record(answer.result).activeVersion || ''), view: latestView.current });
  };
  const updateJob = updating && job?.kind === 'user_update' && installationActive(job) ? job : null;
  const percent = updateJob ? installationPercent(updateJob) : null;
  const updatingText = update.latestVersion
    ? t('Updating to {{version}}…', { version: update.latestVersion })
    : t('Updating the runtime…');
  // A failure keeps its raw cause for "Show details".
  let line: { text: string } | { text: string; error: unknown } | null = null;
  if (outcome && 'failed' in outcome)
    line = { text: commandFailureLine(outcome.failed, outcome.failure), error: outcome.failure };
  else if (outcome) line = { text: t('Switched back to {{version}}.', { version: outcome.reverted }) };
  else if (updating) line = { text: updatingText };
  else if (checking) line = { text: t('Checking for update…') };
  else if (migrating)
    line = { text: t('Switching to the tested build {{version}}…', { version: runtime.pinnedVersion }) };
  else if (paused) line = { text: t('Paused · downloaded files are kept') };
  else if (lastError) line = { text: failureLine(lastError.operation, lastError.code), error: lastError.detail };
  else if (update.state === 'available')
    line = { text: t('{{version}} is available.', { version: update.latestVersion }) };
  else if (update.state === 'up_to_date') line = { text: t('Already up to date.') };
  const revert = runtime.canRevert === true && (
    <ExtensionAction disabled={actions.busy} onClick={() => void command('revert')}>
      {t('Use previous version')}
    </ExtensionAction>
  );
  let controls: ReactNode = null;
  if (updating) {
    controls = updateJob?.jobId ? (
      <span className="local-provider-actions">
        <ExtensionAction
          ariaLabel={t('Stop')}
          tooltip={t('Stop')}
          disabled={actions.busy || updateJob.state === 'cancelling'}
          onClick={() => void command('stop', String(updateJob.jobId))}
        >
          <Square aria-hidden="true" />
        </ExtensionAction>
      </span>
    ) : null;
  } else if (paused) {
    controls = (
      <>
        <ExtensionAction disabled={actions.busy} onClick={() => void command('resume')}>
          {t('Resume')}
        </ExtensionAction>
        {revert}
      </>
    );
  } else if (!checking && !migrating) {
    controls = (
      <>
        {update.available === true ? (
          <ExtensionAction disabled={actions.busy} onClick={() => void command('update')}>
            {t('Update')}
          </ExtensionAction>
        ) : (
          <ExtensionAction disabled={actions.busy} onClick={() => void command('check')}>
            {t('Check for update')}
          </ExtensionAction>
        )}
        {revert}
      </>
    );
  }
  return (
    <div className="local-runtime" ref={rootRef}>
      <div className="local-runtime-head">
        <span>{label}</span>
        {controls && <span className="local-runtime-actions">{controls}</span>}
      </div>
      {(updating || checking) && (
        <div
          className="local-provider-progress"
          role="progressbar"
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={percent ?? undefined}
          aria-valuetext={updating ? updatingText : t('Checking for update…')}
          data-indeterminate={percent === null ? 'true' : undefined}
        >
          <i style={percent === null ? undefined : { width: `${percent}%` }} />
        </div>
      )}
      {line && (
        <div className="local-runtime-status" tabIndex={-1} ref={statusRef}>
          {'error' in line ? (
            <ErrorNotice role="none" summary={line.text} error={line.error} />
          ) : (
            <p className="local-runtime-line">{line.text}</p>
          )}
        </div>
      )}
      {/* Out of the layout and present while empty, so the first line put in it is announced. */}
      <span className="sr-only" role="status">
        {line?.text}
      </span>
    </div>
  );
}
