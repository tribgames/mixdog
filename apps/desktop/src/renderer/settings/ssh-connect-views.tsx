import type { DesktopSshConfigSummary, DesktopSshPhase } from '../../shared/contract-ssh';
import { t } from '../i18n';
import { Dialog } from '../ui/dialog';
import { Button } from '../ui/primitives';
import { SettingsConfirmDialog } from './capability-controls';
import type { View } from './ssh-connect-view';
import { guidance } from './ssh-guidance';

type StepKey = 'connect' | 'check' | 'install' | 'link';
type StepState = 'done' | 'now' | 'wait';

const PHASE_STEP: Record<DesktopSshPhase, number> = { connect: 0, check: 1, install: 2, start: 3, ready: 3 };

/** The progress list (C1). The Mixdog install step is shown only when the
 *  server actually installs; later connections skip it. */
export function sshProgressSteps(
  phase: DesktopSshPhase,
  sawInstall: boolean
): Array<{ key: StepKey; state: StepState }> {
  const at = PHASE_STEP[phase];
  const keys: StepKey[] =
    at >= 3 && !sawInstall ? ['connect', 'check', 'link'] : ['connect', 'check', 'install', 'link'];
  const order: Record<StepKey, number> = { connect: 0, check: 1, install: 2, link: 3 };
  return keys.map((key) => {
    let state: StepState = 'wait';
    if (order[key] < at || phase === 'ready') state = 'done';
    else if (order[key] === at) state = 'now';
    return { key, state };
  });
}

function stepLabel(key: StepKey): string {
  if (key === 'connect') return t('Reach the server');
  if (key === 'check') return t('Check the server');
  if (key === 'install') return t('Install the app');
  return t('Connect');
}

function ProgressSteps({ view }: { view: Extract<View, { kind: 'steps' }> }) {
  return (
    <ol className="conn-steps">
      {sshProgressSteps(view.phase, view.sawInstall).map(({ key, state }, index) => {
        let small = '';
        if (key === 'check' && state !== 'wait' && view.details.check) small = `Node.js ${view.details.check}`;
        else if (key === 'install' && state !== 'wait') small = t('First time only');
        return (
          <li key={key} data-n={index + 1} data-state={state}>
            <span>
              {stepLabel(key)}
              {small && <small>{small}</small>}
            </span>
          </li>
        );
      })}
    </ol>
  );
}

/** What `ssh -G` resolved the address to. */
export function SummaryRows({ summary }: { summary: DesktopSshConfigSummary | null }) {
  if (!summary) return null;
  return (
    <dl className="conn-kv">
      <dt>{t('Server')}</dt>
      <dd>{summary.hostName}</dd>
      {summary.user && (
        <>
          <dt>{t('User')}</dt>
          <dd>{summary.user}</dd>
        </>
      )}
      <dt>{t('Port')}</dt>
      <dd>{summary.port}</dd>
      {(summary.proxyJump || summary.proxyCommand) && (
        <>
          <dt>{t('Via')}</dt>
          <dd>{summary.proxyJump ?? t('Proxy command')}</dd>
        </>
      )}
    </dl>
  );
}

/** Back to the address field. */
function EditAddressButton({ onEdit }: { onEdit(): void }) {
  return (
    <Button variant="quiet" onClick={onEdit}>
      {t('Edit address')}
    </Button>
  );
}

/** C1: the connection in progress. */
export function SshStepsDialog({
  view,
  shown,
  summary,
  onEdit,
  onCancel,
}: {
  view: Extract<View, { kind: 'steps' }>;
  shown: { target: string; name: string };
  summary: DesktopSshConfigSummary | null;
  onEdit(): void;
  onCancel(): void;
}) {
  return (
    <Dialog
      size="small"
      title={t('Connecting to {{name}}', { name: shown.name })}
      text={shown.target}
      mustAnswer
      onClose={onCancel}
      locked={false}
      left={<EditAddressButton onEdit={onEdit} />}
      main={{ label: t('Connecting…'), busy: true, onClick() {} }}
    >
      <ProgressSteps view={view} />
      <SummaryRows summary={summary} />
      <div className="conn-field-msg conn-field-msg--busy" role="status">
        {view.phase === 'install' ? (
          <>
            <span className="conn-spinner" aria-hidden="true" />
            {t('The first time takes about a minute.')}
          </>
        ) : (
          '\u00a0'
        )}
      </div>
    </Dialog>
  );
}

/** The ssh config's own port forwards, shown once before the connection goes on. */
export function SshForwardsDialog({
  forwards,
  name,
  onContinue,
  onCancel,
}: {
  forwards: string[];
  name: string;
  onContinue(): void;
  onCancel(): void;
}) {
  return (
    <Dialog
      size="small"
      title={t('Port forwards in your ssh config')}
      text={t(
        'Your ssh config forwards ports for {{name}}, and the app could not set them aside for this connection. If you continue, these forwards also run while connected:',
        { name }
      )}
      mustAnswer
      onClose={onCancel}
      main={{ label: t('Continue'), onClick: onContinue }}
    >
      <ul className="ssh-forwards">
        {forwards.map((line) => (
          <li key={line}>
            <code>{line}</code>
          </li>
        ))}
      </ul>
    </Dialog>
  );
}

/** Another Mixdog is running on the server: the user confirms stopping (or restarting) it. */
export function SshDaemonDialog({
  view,
  name,
  onConfirm,
  onDismiss,
}: {
  view: Extract<View, { kind: 'daemon' }>;
  name: string;
  onConfirm(): void;
  onDismiss(): void;
}) {
  return (
    <SettingsConfirmDialog
      options={{
        title: view.busy ? t('Restart the app on the server?') : t('Stop the app on the server?'),
        description: view.busy
          ? t(
              '{{name}} runs another version of the app that is working or has other PCs connected. To connect from this PC it must be restarted, and its running work stops and other PCs are disconnected.',
              { name }
            )
          : t(
              'Another copy of the app (process {{pid}}) is running on its own on {{name}}. To connect from this PC it must be stopped, and the work running in it stops too.',
              { pid: view.pid ?? 0, name }
            ),
        confirmLabel: view.busy ? t('Restart and connect') : t('Stop and connect'),
        danger: true,
        onConfirm,
      }}
      onClose={onDismiss}
    />
  );
}

/** The failures a clean-up of the server resolves: an older version that is there and cannot be replaced or stopped. */
const CLEANABLE = new Set(['protocol-mismatch', 'daemon-stop', 'daemon-replace']);

/** Why the connection stopped, with what to run to fix it. */
export function SshFailureDialog({
  view,
  name,
  hasLog,
  onEdit,
  onViewLog,
  onClose,
  onRetry,
  onCleanUp,
}: {
  view: Extract<View, { kind: 'failure' }>;
  name: string;
  hasLog: boolean;
  onEdit(): void;
  onViewLog(): void;
  onClose(): void;
  onRetry(): void;
  /** Offered when an older version is left on the server that clearing it can resolve. */
  onCleanUp?(): void;
}) {
  const { title, description, body } = guidance(view.failure, name);
  return (
    <Dialog
      size="small"
      title={title}
      text={description}
      onClose={onClose}
      left={
        <>
          <EditAddressButton onEdit={onEdit} />
          {hasLog && (
            <Button variant="quiet" onClick={onViewLog}>
              {t('View log')}
            </Button>
          )}
          {onCleanUp && CLEANABLE.has(view.failure.kind) && (
            <Button variant="quiet" onClick={onCleanUp}>
              {t('Clean up the server…')}
            </Button>
          )}
        </>
      }
      cancel={t('Close')}
      main={view.failure.kind === 'already-connected' ? undefined : { label: t('Try again'), onClick: onRetry }}
    >
      {body}
      {view.failure.code && (
        <p className="conn-note ssh-error-code">{t('Error code: {{code}}', { code: view.failure.code })}</p>
      )}
    </Dialog>
  );
}
