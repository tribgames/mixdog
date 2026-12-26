import { ExternalLink, Plus } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';

import { acpAgentGroups } from '../acp-agent-status';
import { PROVIDER_PREFIX, providerOrder, UNCONNECTED_PROVIDER_PREFIX, useBotOrder } from '../bot-order-store';
import { isSshConnectionWindow } from '../desktop-connection';
import { t } from '../i18n';
import { ErrorNotice, screenNoticeProps, verificationUrlOf } from '../ErrorNotice';
import { OpenSelect } from '../OpenSelect';
import { record } from '../record-utils';
import { sectionStoreFor, useSection } from '../section-store';
import { invalidateSidebarReferenceForMutation } from '../sidebar-reference-cache';
import { AcpProviders } from './acp-agents';
import { OAuthLoginDialog, pasteErrorNotice, useOAuthLoginFlow } from './oauth-login-flow';
import { useOAuthUsageRefresh } from './use-oauth-usage-refresh';
import {
  ProviderAccountsList,
  PROVIDER_ACCOUNTS_CHANGED,
  preloadProviderAccounts,
  useProviderPoolsReady,
  useProvidersWithoutAccounts,
} from '../ProviderAccountsList';
import { ProviderIcon } from '../provider-display';
import { useProviderReorder } from '../provider-reorder';
import { subscriptionOrder } from '../subscription-providers';
import { Row } from '../ui/group';
import { Button } from '../ui/primitives';
import { ActionButton, Group, ListEmpty, ResourceRow, SettingsPanelPlaceholder } from './capability-controls';
import { ClientManagedProviders } from './client-managed-providers';
import { QuotaAutoResumeToggle } from './quota-auto-resume-toggle';
import { CustomProvidersSection, providerPageGroups } from './custom-provider-section';
import {
  preloadCapabilitySettings,
  providerLabel,
  rows,
  sectionLoaded,
  type PanelContext,
  type RecordValue,
} from './capability-data';
import { desktopBridge, openExternalOn, openExternalUrl } from './desktop-bridge';

export function preloadProviderPanel(api: PanelContext['api']): Promise<unknown> {
  return preloadCapabilitySettings(api).then((next) =>
    record(next.data.providerSetup).managedByClient === true
      ? undefined
      : preloadProviderAccounts(
          api,
          rows(record(next.data.providerSetup).oauth).map((provider) => String(provider.id))
        )
  );
}

// A Vertex AI location id, shown as-is (never translated).
const VERTEX_DEFAULT_LOCATION = 'global';
// The Vertex AI authentication modes: the service-account key file, the gcloud
// login or a metadata server (nothing stored), and an express-mode API key.
const VERTEX_SERVICE_ACCOUNT = 'service-account';
const VERTEX_ADC = 'adc';
const VERTEX_API_KEY = 'api-key';

/** Keep the draft in the uncontrolled form, not in settings data or in an error message. */
function useProviderKeySave(run: PanelContext['run'], providerId: unknown, onClose: () => void) {
  const formRef = useRef<HTMLFormElement>(null);
  const [error, setError] = useState('');
  const save = async (secret: string, options?: Record<string, string>) => {
    setError('');
    const args = options ? [providerId, secret, options] : [providerId, secret];
    const saved = await run(
      'saveProviderApiKey',
      args,
      `provider-key-${String(providerId)}`,
      true,
      false,
      'throw'
    ).catch(() => undefined);
    if (!formRef.current) return;
    if (!saved) {
      setError(t('Could not save the provider credentials. Try again.'));
      return;
    }
    formRef.current.reset();
    onClose();
  };
  return { formRef, error, setError, save };
}

function ApiKeyForm({
  provider,
  busy,
  run,
  onClose,
}: {
  provider: RecordValue;
  busy: boolean;
  run: PanelContext['run'];
  onClose(): void;
}) {
  const { formRef, error, save } = useProviderKeySave(run, provider.id, onClose);
  return (
    <>
      <form
        ref={formRef}
        className="settings-provider-secret"
        onSubmit={(event) => {
          event.preventDefault();
          if (!busy) void save(String(new FormData(event.currentTarget).get('secret') ?? ''));
        }}
      >
        <input
          name="secret"
          data-provider-key={String(provider.id)}
          type="password"
          autoComplete="off"
          placeholder={t('API key')}
          aria-label={`${providerLabel(provider)} ${t('API key')}`}
          required
          disabled={busy}
        />
        <button type="submit" disabled={busy}>
          {t('Save')}
        </button>
      </form>
      {error && (
        <p className="settings-error" role="alert">
          {error}
        </p>
      )}
      <ActionButton onClick={onClose}>{t('Cancel')}</ActionButton>
    </>
  );
}

/** The location the user saved ('' when the row's location is only the environment's or the default). */
function vertexSavedLocation(provider: RecordValue): string {
  if (provider.locationSource === 'environment' || provider.locationSource === 'default') return '';
  return String(provider.location || '');
}

/** The Vertex AI gcloud-login status line, from the setup's detected login. */
function vertexAdcNote(provider: RecordValue): string | undefined {
  const adc = record(provider.adc);
  if (adc.state === 'ready') {
    const account = typeof adc.account === 'string' && adc.account ? adc.account : t('gcloud user account');
    // The region shows here too: once connected, the form with the location field is gone.
    const location = String(provider.location || VERTEX_DEFAULT_LOCATION);
    if (adc.type === 'metadata') {
      return t('Metadata server credentials found: project {{project}} · {{location}}', {
        project: String(adc.projectId || ''),
        location,
      });
    }
    return typeof adc.projectId === 'string' && adc.projectId
      ? t('gcloud login found: {{account}} · project {{project}} · {{location}}', {
          account,
          project: adc.projectId,
          location,
        })
      : t(
          'gcloud login found: {{account}} · {{location}}. No project is set: enter a project ID override or run gcloud config set project.',
          { account, location }
        );
  }
  if (adc.state === 'missing')
    return t('No gcloud login found. Run gcloud auth application-default login in a terminal.');
  if (adc.state === 'unsupported') {
    return t(
      '{{type}} credentials are not supported. Use a service-account key or gcloud auth application-default login.',
      {
        type: String(adc.type || ''),
      }
    );
  }
  if (typeof adc.message === 'string' && adc.message) {
    return t('The gcloud login could not be read: {{message}}', { message: adc.message });
  }
  return undefined;
}

/** The open Vertex AI key form: the authentication mode picker and the fields of the chosen mode. */
function VertexKeyForm({
  provider,
  mode,
  busy,
  run,
  onMode,
  onClose,
}: {
  provider: RecordValue;
  mode: string;
  busy: boolean;
  run: PanelContext['run'];
  onMode(mode: string): void;
  onClose(): void;
}) {
  const { formRef, error: keyError, setError: setKeyError, save } = useProviderKeySave(run, provider.id, onClose);
  return (
    <>
      <div className="settings-vertex-key">
        <OpenSelect
          className="settings-select"
          ariaLabel={t('Vertex AI authentication')}
          value={mode}
          disabled={busy}
          options={[
            { value: VERTEX_SERVICE_ACCOUNT, label: t('Service account key') },
            { value: VERTEX_ADC, label: t('gcloud login (ADC)') },
            { value: VERTEX_API_KEY, label: t('API key (express mode)') },
          ]}
          onChange={(next) => {
            setKeyError('');
            onMode(next);
          }}
        />
        <form
          ref={formRef}
          className="settings-provider-secret"
          onSubmit={(event) => {
            event.preventDefault();
            if (busy) return;
            const fields = new FormData(event.currentTarget);
            // Empty: unset, so the runtime follows the environment's region (then global).
            const location = String(fields.get('location') || '').trim();
            const projectId = String(fields.get('projectId') || '').trim();
            // The gcloud login sends no secret.
            if (mode === VERTEX_ADC) {
              void save('', { authMode: VERTEX_ADC, location, projectId });
              return;
            }
            // Express mode: the key alone (it serves the global location only).
            if (mode === VERTEX_API_KEY) {
              const secret = String(fields.get('secret') || '').trim();
              if (!secret) {
                setKeyError(t('API key required'));
                return;
              }
              setKeyError('');
              void save(secret, { authMode: VERTEX_API_KEY });
              return;
            }
            const currentFile = () =>
              formRef.current?.querySelector<HTMLInputElement>('input[name="secretFile"]')?.files?.[0];
            const file = currentFile();
            if (!file) return;
            void file.text().then(
              (secret) => {
                if (currentFile() === file) return save(secret, { location, projectId });
              },
              () => {
                if (currentFile() === file) setKeyError(t('Could not read the service-account key file.'));
              }
            );
          }}
        >
          {mode === VERTEX_SERVICE_ACCOUNT && (
            <input
              name="secretFile"
              data-provider-key={String(provider.id)}
              type="file"
              accept="application/json,.json"
              aria-label={t('Vertex AI service-account JSON key')}
              required
            />
          )}
          {mode === VERTEX_API_KEY ? (
            <input
              name="secret"
              data-provider-key={String(provider.id)}
              type="password"
              autoComplete="off"
              placeholder={t('API key')}
              aria-label={t('Vertex AI express mode API key')}
              aria-invalid={keyError ? true : undefined}
            />
          ) : (
            <>
              {/* A saved location fills the field; the environment's region
                (or global) is only a hint, saved when the user enters it. */}
              <input
                name="location"
                data-provider-key={mode === VERTEX_ADC ? String(provider.id) : undefined}
                type="text"
                defaultValue={vertexSavedLocation(provider)}
                placeholder={String(provider.location || VERTEX_DEFAULT_LOCATION)}
                aria-label={t('Vertex AI location')}
              />
              <input
                name="projectId"
                type="text"
                defaultValue={String(provider.projectId || '')}
                placeholder={t('Project ID override (optional)')}
                aria-label={t('Vertex AI project ID override')}
              />
            </>
          )}
          <button type="submit" disabled={busy}>
            {t('Save')}
          </button>
        </form>
      </div>
      {keyError && (
        <p className="settings-error" role="alert">
          {keyError}
        </p>
      )}
      <ActionButton onClick={onClose}>{t('Cancel')}</ActionButton>
    </>
  );
}

/** The storage note of an API-key row, from the setup's structured credential source. */
export function credentialNote(provider: RecordValue): string | undefined {
  if (provider.credentialSource === 'private-file') return t('Stored in a private file');
  if (provider.credentialSource === 'environment') {
    const name = typeof provider.envName === 'string' && provider.envName ? ` · ${provider.envName}` : '';
    return `${t('From an environment variable')}${name}`;
  }
  return undefined;
}

/** Follow the pushed provider setup while mounted: the alert appears/disappears
 *  live, including when the keyring locks or is unlocked while this page is open. */
function useKeychainRefresh(run: PanelContext['run']) {
  const runRef = useRef(run);
  runRef.current = run;
  useEffect(() => {
    const refresh = (recheckKeychain: boolean) => () =>
      void runRef.current(
        'getProviderSetup',
        [recheckKeychain ? { recheckKeychain } : {}],
        'keychain-refresh',
        true,
        true
      );
    const poll = refresh(false);
    const onFocus = refresh(true);
    // The core publishes the `providerSetup` section whenever the setup (keyring state included) changes
    // (desktop-services.md §15 P8); a change reads it into the panel. No timer.
    const sections = sectionStoreFor(window.mixdogDesktop);
    const stopCadence = sections?.subscribe('providerSetup', poll) ?? (() => undefined);
    // Ask the owning daemon for a passive keyring check when returning to the window.
    window.addEventListener('focus', onFocus);
    return () => {
      stopCadence();
      window.removeEventListener('focus', onFocus);
    };
  }, []);
}

function KeychainAlert({ issue, busy, run }: { issue: RecordValue; busy: boolean; run: PanelContext['run'] }) {
  const state = String(issue.state || '');
  return (
    <p className="settings-error" role="alert" data-keychain-state={state}>
      {t(String(issue.message))}
      {typeof issue.path === 'string' && issue.path !== '' && (
        <>
          {' '}
          <code>{issue.path}</code>{' '}
        </>
      )}
      {(state === 'locked' || state === 'error' || state === 'unreachable') && (
        <ActionButton
          disabled={busy}
          onClick={() => void run('getProviderSetup', [{ force: true, unlockKeychain: true }])}
        >
          {t('Unlock keyring')}
        </ActionButton>
      )}
    </p>
  );
}

/** `providers` as `order` arranges their ids. */
function arranged(providers: RecordValue[], order: (ids: string[]) => string[]): RecordValue[] {
  const ids = order(providers.map((provider) => String(provider.id)));
  const place = (provider: RecordValue) => ids.indexOf(String(provider.id));
  return [...providers].sort((left, right) => place(left) - place(right));
}

/** One card PER connected provider: sharing a single card ran "OpenAI's
 *  accounts → Anthropic header" as one continuous list. Providers without an account share one compact card
 *  after them. */
function OAuthProvidersCard({
  api,
  providers,
  withoutAccounts,
  busy,
  run,
  confirm,
}: Pick<PanelContext, 'api' | 'run' | 'confirm'> & {
  providers: RecordValue[];
  withoutAccounts: ReadonlySet<string>;
  busy: boolean;
}) {
  const stored = useBotOrder();
  const unlisted = (provider: RecordValue) => withoutAccounts.has(String(provider.id));
  const connected = arranged(
    providers.filter((provider) => !unlisted(provider)),
    (ids) => subscriptionOrder(ids, stored)
  );
  const unconnected = arranged(providers.filter(unlisted), (ids) =>
    providerOrder(UNCONNECTED_PROVIDER_PREFIX, ids, stored)
  );
  const cards = useProviderReorder<HTMLElement>(connected.map((provider) => String(provider.id)));
  const emptyRows = useProviderReorder<HTMLDivElement>(
    unconnected.map((provider) => String(provider.id)),
    UNCONNECTED_PROVIDER_PREFIX
  );
  return (
    <section className="settings-group settings-provider-cards" ref={cards.listRef}>
      <header>
        <h3>{t('OAuth providers')}</h3>
      </header>
      {connected.map((provider) => (
        <div className="settings-group-body" key={String(provider.id)} {...cards.blockProps(String(provider.id))}>
          <ProviderAccountsList
            api={api}
            provider={String(provider.id)}
            title={providerLabel(provider)}
            headingProps={cards.lineProps(String(provider.id))}
            onChange={() => void run('getProviderSetup', [{ force: true }])}
            renderActions={(account) => (
              <>
                {(!account.authenticated || account.reauthRequired) && (
                  <OAuthControl api={api} provider={provider} disabled={busy} run={run} accountId={account.id} />
                )}
                <ActionButton
                  danger
                  disabled={busy}
                  onClick={() => {
                    confirm({
                      title: t('Disconnect account?'),
                      description: t('Remove the saved authentication for {{name}}.', { name: account.label }),
                      confirmLabel: t('Disconnect'),
                      danger: true,
                      onConfirm: async () => {
                        await run('forgetProviderAuth', [provider.id, account.id]);
                        window.dispatchEvent(new window.Event(PROVIDER_ACCOUNTS_CHANGED));
                      },
                    });
                  }}
                >
                  {t('Disconnect')}
                </ActionButton>
              </>
            )}
            headerAction={<OAuthControl api={api} provider={provider} disabled={busy} run={run} addAccount />}
          />
        </div>
      ))}
      {unconnected.length > 0 && (
        <>
          <p className="provider-accounts-sublabel">{t('Providers without a connected account')}</p>
          <div className="settings-group-body provider-accounts-empty-card" ref={emptyRows.listRef}>
            {unconnected.map((provider) => (
              <div
                className="provider-accounts-empty-row"
                key={String(provider.id)}
                {...emptyRows.blockProps(String(provider.id))}
                {...emptyRows.lineProps(String(provider.id))}
              >
                <span className="provider-accounts-icon">
                  <ProviderIcon provider={String(provider.id)} />
                </span>
                <b>{providerLabel(provider)}</b>
                <OAuthControl api={api} provider={provider} disabled={busy} run={run} addAccount />
              </div>
            ))}
          </div>
        </>
      )}
      {providers.length === 0 && (
        <div className="settings-group-body">
          <ListEmpty text={t('No OAuth providers available.')} />
        </div>
      )}
    </section>
  );
}

export function ProvidersPanel({ api, data, pending, run, confirm }: PanelContext) {
  const host = desktopBridge();
  const openKeyConsole = (url: string) => openExternalOn(host, url);
  const setup = record(data.providerSetup);
  const { custom, otherApi, oauth: oauthProviders } = providerPageGroups(setup);
  const stored = useBotOrder();
  const inUserOrder = (ids: string[]) => providerOrder(PROVIDER_PREFIX, ids, stored);
  const customProviders = arranged(custom, inUserOrder);
  const otherApiProviders = arranged(otherApi, inUserOrder);
  const apiRows = useProviderReorder<HTMLDivElement>(otherApiProviders.map((provider) => String(provider.id)));
  const busy = Boolean(pending);
  // The one API-key row whose key form is open.
  const [openKeyId, setOpenKeyId] = useState<string | null>(null);
  // The open Vertex AI form's authentication mode; null follows the saved one.
  const [vertexMode, setVertexMode] = useState<string | null>(null);
  // Where focus goes once the row has re-rendered: the revealed key input, or
  // the row's Connect button after the form closes.
  const pendingFocus = useRef<{ id: string; target: 'key' | 'connect' } | null>(null);
  const openKeyForm = (id: string) => {
    pendingFocus.current = { id, target: 'key' };
    setVertexMode(null);
    setOpenKeyId(id);
  };
  // Vertex AI's authentication mode: the open form's chosen one, else the saved one.
  const vertexModeFor = (provider: RecordValue) => {
    const mode =
      (!provider.authenticated && openKeyId === String(provider.id) ? vertexMode : null) ?? provider.authMode;
    return mode === VERTEX_ADC || mode === VERTEX_API_KEY ? mode : VERTEX_SERVICE_ACCOUNT;
  };
  const vertexAdcFor = (provider: RecordValue) => provider.id === 'vertex-ai' && vertexModeFor(provider) === VERTEX_ADC;
  const rowMeta = (provider: RecordValue) => {
    if (vertexAdcFor(provider)) return vertexAdcNote(provider);
    if (provider.id === 'vertex-ai' && !provider.authenticated && vertexModeFor(provider) === VERTEX_API_KEY) {
      return t('Express API keys support global Gemini models only.');
    }
    return credentialNote(provider);
  };
  const closeKeyForm = (id: string) => {
    if (openKeyId !== id) return;
    pendingFocus.current = { id, target: 'connect' };
    setOpenKeyId(null);
  };
  useEffect(() => {
    const next = pendingFocus.current;
    if (!next) return;
    pendingFocus.current = null;
    const attribute = next.target === 'key' ? 'data-provider-key' : 'data-provider-connect';
    document.querySelector<HTMLElement>(`[${attribute}="${next.id}"]`)?.focus();
  });
  const loading = !sectionLoaded(data, 'providerSetup');
  const secretsPending = setup.pendingSecrets === true;
  const providerStatus = (provider: RecordValue) => {
    if (secretsPending && !provider.authenticated) return 'Checking…';
    const status = String(provider.status || '');
    if (provider.reauthRequired === true) return status || 'Reauth required';
    if (provider.authenticated && /^(valid|set|access only)$/i.test(status)) return 'Connected';
    return status || (provider.authenticated ? 'Connected' : 'Not connected');
  };
  const renderApiProvider = (provider: RecordValue) => {
    const id = String(provider.id);
    const keyFormOpen = !provider.authenticated && openKeyId === id;
    return (
      <ResourceRow
        key={id}
        rowProps={{ ...apiRows.blockProps(id), ...apiRows.lineProps(id) }}
        title={providerLabel(provider)}
        // Where the effective key comes from (a private file when there is no OS
        // keychain, or an environment variable) is shown as the row's secondary text.
        meta={rowMeta(provider)}
        status={providerStatus(provider)}
        actions={
          <>
            {!provider.authenticated && openKeyId !== id && (
              <button
                type="button"
                className="settings-action"
                data-provider-connect={id}
                disabled={busy}
                onClick={() => openKeyForm(id)}
              >
                {t('Connect')}
              </button>
            )}
            {typeof provider.url === 'string' &&
              /^https:\/\//.test(provider.url) &&
              (provider.authenticated || openKeyId === id) && (
                <ActionButton disabled={busy} onClick={() => openKeyConsole(String(provider.url))}>
                  {provider.authenticated ? `${t('API keys')} ↗` : t('Get API key ↗')}
                </ActionButton>
              )}
            {keyFormOpen && provider.id === 'vertex-ai' && (
              <VertexKeyForm
                provider={provider}
                mode={vertexModeFor(provider)}
                busy={busy}
                run={run}
                onMode={setVertexMode}
                onClose={() => closeKeyForm(id)}
              />
            )}
            {keyFormOpen && provider.id !== 'vertex-ai' && (
              <ApiKeyForm provider={provider} busy={busy} run={run} onClose={() => closeKeyForm(id)} />
            )}
            {/* A gcloud login that stopped working can still be switched off. */}
            {Boolean(
              provider.stored ||
                (!provider.env && provider.authenticated) ||
                (provider.authMode === VERTEX_ADC && provider.enabled === true)
            ) && (
              <ActionButton
                danger
                disabled={busy}
                onClick={() => {
                  confirm({
                    title: t('Forget provider authentication?'),
                    description: t('Remove the saved authentication for {{name}}.', { name: providerLabel(provider) }),
                    confirmLabel: t('Forget'),
                    danger: true,
                    onConfirm: () => void run('forgetProviderAuth', [provider.id]),
                  });
                }}
              >
                {t('Forget')}
              </ActionButton>
            )}
          </>
        }
      />
    );
  };
  const keychainIssue = record(setup.keychain);
  const keychainBlocked = typeof keychainIssue.message === 'string' && keychainIssue.message !== '';
  const liveToolModules = useSection<RecordValue>('toolModules');
  const acpAgentsValue = { ...record(data.toolModules), ...record(liveToolModules) }.acpAgents;
  const hasAcpAgents = acpAgentGroups(acpAgentsValue).length > 0;
  useKeychainRefresh(run);
  // Cold open: one same-size block until the setup and every account roster
  // are in, then the whole page at once — nothing on screen has to move.
  const oauthIds = setup.managedByClient === true ? [] : oauthProviders.map((provider) => String(provider.id));
  const poolsReady = useProviderPoolsReady(api, oauthIds);
  const withoutAccounts = useProvidersWithoutAccounts(api, oauthIds);
  // Once drawn, the page stays while a newly listed provider's roster is read:
  // it never falls back to the placeholder and jumps back again.
  const drawn = useRef(false);
  if (!loading && poolsReady) drawn.current = true;
  if (loading || !drawn.current) {
    return <SettingsPanelPlaceholder label={t('Loading providers…')} />;
  }
  if (setup.managedByClient === true) {
    return (
      <>
        <ClientManagedProviders setup={setup} />
        <QuotaAutoResumeToggle />
      </>
    );
  }
  return (
    <>
      {keychainBlocked && <KeychainAlert issue={keychainIssue} busy={busy} run={run} />}
      <OAuthProvidersCard
        api={api}
        providers={oauthProviders}
        withoutAccounts={withoutAccounts}
        busy={busy}
        run={run}
        confirm={confirm}
      />
      {hasAcpAgents && <AcpProviders api={api} data={data} pending={pending} run={run} confirm={confirm} />}
      <Group className="settings-api-key-providers" title={t('API-key providers')} bodyRef={apiRows.listRef}>
        {otherApiProviders.map(renderApiProvider)}
        {otherApiProviders.length === 0 && <ListEmpty text={t('No API-key providers available.')} />}
      </Group>
      <CustomProvidersSection providers={customProviders} loading={loading} run={run} confirm={confirm} busy={busy} />
      <QuotaAutoResumeToggle />
    </>
  );
}

export function OAuthControl({
  api,
  provider,
  disabled,
  run,
  onComplete,
  addAccount = false,
  accountId,
}: {
  api: PanelContext['api'];
  provider: RecordValue;
  disabled: boolean;
  run: PanelContext['run'];
  onComplete?: () => void;
  addAccount?: boolean;
  accountId?: string;
}) {
  const providerId = String(provider.id || '');
  const isAntigravityAcp = providerId === 'acp-antigravity';
  const {
    flow,
    mergeFlow,
    error,
    pasteError,
    setPasteError,
    remote,
    start: beginFlow,
    close,
  } = useOAuthLoginFlow({
    run,
    keyId: providerId,
    deferredPage: isAntigravityAcp,
    cancelCapability: 'cancelOAuthProviderLogin',
    statusCapability: 'getOAuthProviderLoginStatus',
    // The callback belongs to the daemon handling the capability, not this window's PC.
    remote: isSshConnectionWindow() || undefined,
    statusError:
      providerId === 'cursor-oauth'
        ? t('Cursor OAuth status could not be checked.')
        : t('OAuth status could not be checked.'),
    refresh: async () => {
      invalidateSidebarReferenceForMutation('completeOAuthProviderLogin');
      const next = await run<RecordValue>(
        'getProviderSetup',
        [{ force: true }],
        `oauth-refresh-${providerId}`,
        true,
        true
      );
      return next ? undefined : t('Connected, but provider status could not be refreshed.');
    },
    onDone: () => {
      window.dispatchEvent(new window.Event(PROVIDER_ACCOUNTS_CHANGED));
      onComplete?.();
    },
  });
  const flowId = String(flow?.flowId || '');
  const flowState = String(flow?.state || '');
  useOAuthUsageRefresh(api, flowId, flowState);
  // A remote client signs in on its own machine, so every provider that can
  // take the final redirect (or code) back gets a paste step.
  const manualCodeFlow =
    providerId === 'anthropic-oauth' ||
    providerId === 'mimo-oauth' ||
    providerId === 'command-code-oauth' ||
    isAntigravityAcp ||
    remote;
  const pasteLabels =
    providerId === 'anthropic-oauth' && !remote
      ? {
          title: t('Anthropic authorization code'),
          placeholder: t('Authorization code or code#state'),
        }
      : {
          title: t('Sign-in redirect URL or code'),
          placeholder: t('Paste the final redirect URL or code'),
        };
  const start = () =>
    beginFlow((isRemote) => {
      // The host must not open a browser nobody is sitting at for a remote client.
      const hostBrowser = isRemote ? { openBrowser: false } : {};
      let loginArgs: unknown[] = isRemote ? [providerId, hostBrowser] : [providerId];
      if (addAccount) loginArgs = [providerId, { addAccount: true, ...hostBrowser }];
      else if (accountId) loginArgs = [providerId, { accountId, ...hostBrowser }];
      return run<RecordValue>('beginOAuthProviderLogin', loginArgs, `oauth-begin-${providerId}`, false, false, 'throw');
    });
  // Google can end the sign-in with an account check of its own: a one-time
  // verification link, after which the login has to be started over.
  const verificationUrl = flow ? verificationUrlOf(flow.error) : '';
  return (
    <>
      {addAccount && (
        <button
          type="button"
          className="provider-account-add-button"
          disabled={disabled}
          aria-label={t('Add account')}
          title={t('Add account')}
          onClick={() => void start()}
        >
          <Plus size={16} aria-hidden="true" />
        </button>
      )}
      {!addAccount && (
        <ActionButton disabled={disabled} onClick={() => void start()}>
          {accountId ? t('Reconnect') : t('Connect')}
        </ActionButton>
      )}
      {!flow && error && <ErrorNotice {...screenNoticeProps(error)} />}
      {flow && (
        <OAuthLoginDialog
          closeLabel={t(providerId === 'cursor-oauth' ? 'Close Cursor OAuth' : 'Close OAuth login')}
          flow={flow}
          error={error}
          {...(isAntigravityAcp
            ? {
                startingLabel: t('Starting the agent and waiting for the sign-in page…'),
                waitingLabel: t('Finish signing in in your browser.'),
                settlingLabel: t('Signed in. Reading the models…'),
                showFailureReason: true,
              }
            : {})}
          paste={
            manualCodeFlow && flow.manualCodeSupported
              ? {
                  title: pasteLabels.title,
                  placeholder: pasteLabels.placeholder,
                  error: pasteError,
                  onSubmit: (code, form) => {
                    form.reset();
                    setPasteError('');
                    void run<RecordValue>(
                      'completeOAuthProviderLogin',
                      [flow.flowId, code],
                      `oauth-complete-${providerId}`,
                      false,
                      false,
                      'throw'
                    )
                      .then((next) => {
                        if (next) mergeFlow(record(next));
                        else if (form.isConnected) {
                          setPasteError(t('Sign-in could not be completed with this authorization code.'));
                        }
                      })
                      .catch((reason) => {
                        if (form.isConnected) setPasteError(pasteErrorNotice(reason));
                      });
                  },
                }
              : undefined
          }
          disabled={disabled}
          onClose={close}
        >
          {verificationUrl && (
            <div role="alert">
              <Group>
                <Row
                  title={t('Additional verification required')}
                  description={t(
                    'Google asks for an extra check on this account before Antigravity can be used. Open the verification page, finish the steps there, then sign in again.'
                  )}
                  layout="wide"
                >
                  <Button
                    icon={<ExternalLink size={14} aria-hidden="true" />}
                    onClick={() => openExternalUrl(verificationUrl)}
                  >
                    {t('Open verification page')}
                  </Button>
                  <Button variant="quiet" disabled={disabled} onClick={() => void start()}>
                    {t('Sign in again')}
                  </Button>
                </Row>
              </Group>
            </div>
          )}
        </OAuthLoginDialog>
      )}
    </>
  );
}
