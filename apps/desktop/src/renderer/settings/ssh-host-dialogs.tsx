import { useEffect, useRef, useState } from 'react';

import type {
  DesktopSshCleanupProgress,
  DesktopSshFailure,
  DesktopSshHost,
  DesktopSshLocalForget,
  DesktopSshHostSettings,
  DesktopSshModelLogin,
  DesktopSshServerLogins,
} from '../../shared/contract-ssh';
import {
  sshCleanupHost,
  sshCleanupTarget,
  sshUpdateHostSettings,
  subscribeSshCleanupProgress,
} from '../connections-core-api';
import { t } from '../i18n';
import { record } from '../record-utils';
import { providerLabel, rows, type CapabilityApi } from './capability-data';
import { SshAskpassPrompt, useSshAskpass } from './ssh-askpass-prompt';
import { sshErrorText } from './ssh-error-text';
import { sshMessageText } from './ssh-message-text';
import { readOrHeld } from '../section-capabilities';
import { guidance, toGuidance } from './ssh-guidance';
import { SshServerLoginsDialog, useServerLogins } from './ssh-server-logins-dialog';
import { Checkbox } from '../ui/checkbox';
import { Choice, RadioGroup } from '../ui/choice';
import { Dialog } from '../ui/dialog';
import { NumberField, TextField } from '../ui/fields';
import { Group, Row } from '../ui/group';
import { Button } from '../ui/primitives';
import { Select } from '../ui/select';
import { Switch } from '../ui/switch';

const KEY_FILE_EXAMPLE = '~/.ssh/id_ed25519';

type Provider = { id: string; label: string };

/** The providers enabled on this PC (signed in); null while they load. */
function useEnabledProviders(api: CapabilityApi): Provider[] | null {
  const [providers, setProviders] = useState<Provider[] | null>(null);
  useEffect(() => {
    let live = true;
    void Promise.resolve(api.readCapabilities && readOrHeld(api, [{ capability: 'getProviderSetup', args: [] }]))
      .then((results) => {
        if (!live) return;
        const setup = record(results?.[0]?.ok ? results[0].value : null);
        const enabled = [...rows(setup.oauth), ...rows(setup.api)].filter(
          (provider) => provider.authenticated === true
        );
        setProviders(enabled.map((provider) => ({ id: String(provider.id), label: providerLabel(provider) })));
      })
      .catch(() => live && setProviders([]));
    return () => {
      live = false;
    };
  }, [api]);
  return providers;
}

/** Which of this PC's models the server may use. */
function useModelAccess(api: CapabilityApi, settings: DesktopSshHostSettings | undefined) {
  const providers = useEnabledProviders(api);
  const [allowAll, setAllowAll] = useState(settings?.allowedProviders == null);
  const [allowed, setAllowed] = useState<Set<string>>(() => new Set(settings?.allowedProviders ?? []));
  const toggleProvider = (id: string, on: boolean): void => {
    setAllowed((current) => {
      const next = new Set(current);
      if (on) next.add(id);
      else next.delete(id);
      return next;
    });
  };
  return { providers, allowAll, setAllowAll, allowed, setAllowed, toggleProvider };
}

type ModelAccess = ReturnType<typeof useModelAccess>;

const ALL_PROVIDERS = '';

/** "Claude and 2 more": the first chosen provider and how many follow it. */
function accessSummary(access: ModelAccess): string {
  if (access.allowAll) return t('Every provider enabled on this PC');
  const chosen = (access.providers ?? []).filter((provider) => access.allowed.has(provider.id));
  if (!chosen.length) return t('None');
  if (chosen.length === 1) return chosen[0].label;
  return `${chosen[0].label} ${t('and {{n}} more', { n: chosen.length - 1 })}`;
}

function providersNote(access: ModelAccess): string {
  if (access.allowAll) return '';
  if (access.providers === null) return t('Loading providers…');
  return access.providers.length === 0 ? t('No provider is enabled on this PC.') : '';
}

function ModelAccessRow({ access }: { access: ModelAccess }) {
  const providers = access.providers ?? [];
  return (
    <Row
      title={t('Models this server can use')}
      description={[
        providersNote(access),
        t('The server uses your accounts through this PC only while it is connected.'),
      ]
        .filter(Boolean)
        .join(' ')}
      layout="wide"
    >
      <Select
        multiple
        values={access.allowAll ? [ALL_PROVIDERS] : [...access.allowed]}
        displayValue={accessSummary(access)}
        options={[
          { value: ALL_PROVIDERS, label: t('Every provider enabled on this PC') },
          ...providers.map((provider, index) => ({
            value: provider.id,
            label: provider.label,
            separatorBefore: index === 0,
          })),
        ]}
        onChange={(id) => {
          if (id === ALL_PROVIDERS) {
            access.setAllowAll(!access.allowAll);
          } else if (access.allowAll) {
            access.setAllowAll(false);
            access.setAllowed(new Set([id]));
          } else {
            access.toggleProvider(id, !access.allowed.has(id));
          }
        }}
      />
    </Row>
  );
}

/** "2 server logins · Claude, OpenAI", or why the logins cannot be shown yet. */
function serverLoginsNote(host: DesktopSshHost, logins: DesktopSshServerLogins | null): string {
  if (!logins) return t('Loading…');
  if (logins.providers) {
    const signedIn = logins.providers.filter((provider) => provider.signedIn);
    if (!signedIn.length) return t('No server logins yet.');
    return t('{{count}} server logins · {{names}}', {
      count: signedIn.length,
      names: signedIn.map((provider) => provider.name).join(', '),
    });
  }
  if (logins.connected)
    return t('After saving, the server restarts with its own accounts and its logins can be managed here.');
  return t('Connect to {{name}} to manage its logins.', { name: host.name });
}

/** "Model login": this PC's accounts (the default, with the provider list
 *  this server may use) or the accounts signed in on the server. */
function ModelLoginGroup({
  host,
  value,
  onChange,
  access,
  logins,
  onManage,
}: {
  host: DesktopSshHost;
  value: DesktopSshModelLogin;
  onChange(value: DesktopSshModelLogin): void;
  access: ModelAccess;
  logins: DesktopSshServerLogins | null;
  onManage(): void;
}) {
  return (
    <Group title={t('Model login')}>
      <Row title={t('Model login')} titleHidden layout="wide">
        <RadioGroup
          value={value}
          options={[
            {
              value: 'pc',
              label: t('This PC’s accounts'),
              description: t('Model requests go out through this PC. They work only while it is connected.'),
            },
            {
              value: 'server',
              label: t('Server accounts'),
              description: t(
                'Requests go straight out with the accounts signed in on the server. This PC needs no account.'
              ),
            },
          ]}
          onChange={onChange}
        />
      </Row>
      {value === 'pc' ? (
        <ModelAccessRow access={access} />
      ) : (
        <Row title={t('Server accounts')} description={serverLoginsNote(host, logins)} layout="auto">
          <Button size="sm" disabled={!logins?.providers} onClick={onManage}>
            {t('Manage server logins')}
          </Button>
        </Row>
      )}
    </Group>
  );
}

/** Asked once when a save changes the model login: the server's Mixdog
 *  restarts in the other mode and its running sessions stop. */
function ModelLoginSwitchDialog({
  host,
  to,
  busySessions,
  onConfirm,
  onClose,
}: {
  host: DesktopSshHost;
  to: DesktopSshModelLogin;
  busySessions: number | null;
  onConfirm(): void;
  onClose(): void;
}) {
  const consequence =
    (busySessions ?? 0) > 0
      ? t('The app on the server restarts, and {{count}} running sessions stop.', { count: busySessions })
      : t('The app on the server restarts, and any running sessions stop.');
  return (
    <Dialog
      size="question"
      title={to === 'server' ? t('Switch to server accounts?') : t('Switch to this PC’s accounts?')}
      text={
        to === 'server'
          ? t('Sessions on {{name}} use the accounts signed in on the server for models.', { name: host.name })
          : t('Sessions on {{name}} use this PC’s accounts for models.', { name: host.name })
      }
      onClose={onClose}
      main={{ label: t('Change'), interrupts: true, onClick: onConfirm }}
    >
      <p className="ssh-warn">
        <b>{t('Running work stops.')}</b> {consequence}
      </p>
    </Dialog>
  );
}

const savedModelLogin = (host: DesktopSshHost): DesktopSshModelLogin =>
  host.settings?.modelLogin === 'server' ? 'server' : 'pc';

export function SshHostSettingsDialog({
  api,
  host,
  onSaved,
  onClose,
}: {
  api: CapabilityApi;
  host: DesktopSshHost;
  onSaved(): void;
  onClose(): void;
}) {
  const [remoteCwd, setRemoteCwd] = useState(host.settings?.remoteCwd ?? '');
  const [identityFile, setIdentityFile] = useState(host.settings?.identityFile ?? '');
  const [autoReconnect, setAutoReconnect] = useState(host.settings?.autoReconnect !== false);
  const [graceMinutes, setGraceMinutes] = useState(String(host.settings?.graceMinutes ?? 30));
  const [modelLogin, setModelLogin] = useState<DesktopSshModelLogin>(savedModelLogin(host));
  const access = useModelAccess(api, host.settings);
  const { logins, refresh: refreshLogins } = useServerLogins(host.id);
  const [view, setView] = useState<'settings' | 'confirm' | 'logins'>('settings');
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState('');
  const save = (): void => {
    setView('settings');
    setSaving(true);
    setError('');
    const { providers } = access;
    void Promise.resolve(
      sshUpdateHostSettings(host.id, {
        remoteCwd,
        identityFile,
        autoReconnect,
        graceMinutes: graceMinutes.trim() === '' ? undefined : Number(graceMinutes),
        // Only providers still enabled here stay allowed.
        allowedProviders: access.allowAll
          ? null
          : [...access.allowed].filter((id) => !providers || providers.some((provider) => provider.id === id)),
        modelLogin,
      })
    )
      .then(() => {
        onSaved();
        onClose();
      })
      .catch((reason: unknown) => {
        setError(sshErrorText(reason, host.name));
        setSaving(false);
      });
  };
  const requestSave = (): void => {
    if (modelLogin !== savedModelLogin(host)) setView('confirm');
    else save();
  };
  if (view === 'confirm') {
    return (
      <ModelLoginSwitchDialog
        host={host}
        to={modelLogin}
        busySessions={logins?.busySessions ?? null}
        onConfirm={save}
        onClose={() => setView('settings')}
      />
    );
  }
  if (view === 'logins') {
    return (
      <SshServerLoginsDialog
        host={host}
        onClose={() => {
          refreshLogins();
          setView('settings');
        }}
      />
    );
  }
  return (
    <Dialog
      size="small"
      title={t('{{name}} settings', { name: host.name })}
      text={t('Model logins apply when you save; other changes apply from the next connection.')}
      onClose={onClose}
      main={{ label: t('Save'), busy: saving, onClick: requestSave }}
      error={error}
    >
      <Group>
        <Row title={t('Default server folder')} layout="wide">
          <TextField placeholder="~" autoComplete="off" spellCheck={false} value={remoteCwd} onChange={setRemoteCwd} />
        </Row>
        <Row title={t('Login key file')} layout="wide">
          <TextField
            placeholder={KEY_FILE_EXAMPLE}
            autoComplete="off"
            spellCheck={false}
            value={identityFile}
            onChange={setIdentityFile}
          />
        </Row>
        <Row title={t('Reconnect automatically when the connection drops')} layout="auto">
          <Switch checked={autoReconnect} optimistic={false} onChange={setAutoReconnect} />
        </Row>
        <Row title={t('Keep the server’s work after the connection drops (minutes)')} layout="auto">
          <NumberField
            width={104}
            min={1}
            max={10080}
            step={1}
            inputMode="numeric"
            value={graceMinutes}
            onChange={setGraceMinutes}
          />
        </Row>
      </Group>
      <ModelLoginGroup
        host={host}
        value={modelLogin}
        onChange={setModelLogin}
        access={access}
        logins={logins}
        onManage={() => setView('logins')}
      />
    </Dialog>
  );
}

const CLEANUP_STEPS: Array<Exclude<DesktopSshCleanupProgress['phase'], 'done'>> = ['connect', 'stop', 'remove'];

function cleanupStepLabel(step: (typeof CLEANUP_STEPS)[number]): string {
  if (step === 'connect') return t('Reach the server');
  if (step === 'stop') return t('Stop what is running on the server');
  return t('Remove the app’s files');
}

function cleanupStepState(index: number, at: number): 'done' | 'now' | 'wait' {
  if (index < at) return 'done';
  if (index === at) return 'now';
  return 'wait';
}

type CleanupPhase = 'confirm' | 'running' | 'done' | { failure: DesktopSshFailure };

function CleanupRunningDialog({ host, step }: { host: DesktopSshHost; step: DesktopSshCleanupProgress['phase'] }) {
  const at = step === 'done' ? CLEANUP_STEPS.length : CLEANUP_STEPS.indexOf(step);
  return (
    <Dialog
      size="small"
      title={t('Cleaning up {{name}}', { name: host.name })}
      text={host.target}
      onClose={() => undefined}
      cancel={false}
      main={{ label: t('Cleaning up…'), busy: true, onClick() {} }}
    >
      <ol className="conn-steps">
        {CLEANUP_STEPS.map((key, index) => (
          <li key={key} data-n={index + 1} data-state={cleanupStepState(index, at)}>
            <span>{cleanupStepLabel(key)}</span>
          </li>
        ))}
      </ol>
      <div className="conn-field-msg conn-field-msg--busy" role="status">
        <span className="conn-spinner" aria-hidden="true" />
        {t('Removing the app from the server.')}
      </div>
    </Dialog>
  );
}

/** The words about the list: removed, kept because not asked, or the server was cleaned but the local forget failed (it stays in
 *  the list; "Forget" retries and does not clean the server again). */
function forgetNote(forget: boolean, local: DesktopSshLocalForget | undefined): { description: string; note: string } {
  if (!forget) return { description: t('The server is still in the list.'), note: '' };
  if (local && !local.ok) {
    return {
      description: t(
        'The server was cleaned up, but it could not be removed from this PC’s list. Click Forget to try again.'
      ),
      note: sshMessageText(local.notice, local.error ?? ''),
    };
  }
  return { description: t('The server was removed from the list.'), note: '' };
}

function CleanupDoneDialog({
  host,
  forget,
  local,
  detail,
  onClose,
}: {
  host: DesktopSshHost;
  forget: boolean;
  local: DesktopSshLocalForget | undefined;
  detail: string;
  onClose(): void;
}) {
  const { description, note } = forgetNote(forget, local);
  return (
    <Dialog
      size="small"
      title={t('Cleaned up {{name}}', { name: host.name })}
      text={description}
      onClose={onClose}
      cancel={false}
      main={{ label: t('Close'), onClick: onClose }}
    >
      {note && <p className="conn-note">{note}</p>}
      {detail && <p className="conn-note conn-note--raw">{detail}</p>}
    </Dialog>
  );
}

function CleanupFailedDialog({
  failure,
  name,
  onRetry,
  onClose,
}: {
  failure: DesktopSshFailure;
  name: string;
  onRetry(): void;
  onClose(): void;
}) {
  const { title, description, body } = guidance(toGuidance(failure), name);
  return (
    <Dialog
      size="small"
      title={title}
      text={description}
      onClose={onClose}
      cancel={t('Close')}
      main={{ label: t('Try again'), onClick: onRetry }}
    >
      {body}
    </Dialog>
  );
}

/** "Clean up Mixdog on the server…": remove what Mixdog put on the server, with
 *  the work history only when asked, then optionally forget the saved entry. */
export function SshCleanupDialog({
  host,
  unsavedTarget,
  onDone,
  onClose,
}: {
  host: DesktopSshHost;
  /** The address of a server that was never saved: the clean-up runs by it, and there is no entry to remove afterwards. */
  unsavedTarget?: string;
  onDone(): void;
  onClose(): void;
}) {
  const [phase, setPhase] = useState<CleanupPhase>('confirm');
  const [removeUserData, setRemoveUserData] = useState(false);
  const [forget, setForget] = useState(false);
  const [detail, setDetail] = useState('');
  const [local, setLocal] = useState<DesktopSshLocalForget | undefined>(undefined);
  const [step, setStep] = useState<DesktopSshCleanupProgress['phase']>('connect');
  const operationId = useRef(globalThis.crypto.randomUUID());
  const { question, answer } = useSshAskpass((id) => id === operationId.current);
  useEffect(() => {
    const unsubscribe = subscribeSshCleanupProgress((progress) => {
      if (progress.operationId === operationId.current) setStep(progress.phase);
    });
    return unsubscribe;
  }, []);

  const start = (): void => {
    setStep('connect');
    setPhase('running');
    const request = { operationId: operationId.current, removeUserData, forget };
    void Promise.resolve(unsavedTarget ? sshCleanupTarget(unsavedTarget, request) : sshCleanupHost(host.id, request))
      .then((result) => {
        if (!result) return;
        if (result.ok) {
          setDetail(sshMessageText(result.detailNotice, result.detail ?? ''));
          setLocal(result.forget);
          setPhase('done');
          onDone();
        } else if (result.failure.kind === 'cancelled') {
          onClose();
        } else {
          setPhase({ failure: result.failure });
        }
      })
      .catch((reason: unknown) => setPhase({ failure: { kind: 'failed', message: sshErrorText(reason, host.name) } }));
  };

  if (phase === 'confirm') {
    return (
      <Dialog
        size="question"
        title={t('Clean up {{name}}', { name: host.name })}
        text={t(
          'The app and its files are removed from the server. The server window closes first, and the work running in it stops.'
        )}
        onClose={onClose}
        main={{ label: t('Clean up'), danger: true, onClick: start }}
      >
        <div>
          <Choice control={<Checkbox checked={removeUserData} onChange={setRemoveUserData} />}>
            {t('Delete the work history too')}
          </Choice>
          {!unsavedTarget && (
            <Choice control={<Checkbox checked={forget} onChange={setForget} />}>
              {t('Remove this server from the list afterwards')}
            </Choice>
          )}
        </div>
      </Dialog>
    );
  }
  if (phase === 'running') {
    if (question && question.kind !== 'close') {
      return <SshAskpassPrompt question={{ ...question, kind: question.kind }} name={host.name} onAnswer={answer} />;
    }
    return <CleanupRunningDialog host={host} step={step} />;
  }
  if (phase === 'done')
    return <CleanupDoneDialog host={host} forget={forget} local={local} detail={detail} onClose={onClose} />;
  return <CleanupFailedDialog failure={phase.failure} name={host.name} onRetry={start} onClose={onClose} />;
}
