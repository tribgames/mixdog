import { ChevronDown } from 'lucide-react';
import { type FormEvent, type ReactNode, useEffect, useMemo, useRef, useState } from 'react';

import type { DesktopApi, DesktopModelSelection } from '../../shared/contract';
import { type AcpAgentGroup, type AcpAgentStatus, acpAgentGroups } from '../acp-agent-status';
import { routePreferenceStore } from '../app-route-preference';
import { caughtNotice, type ScreenNotice } from '../ErrorNotice';
import { t } from '../i18n';
import {
  catalogProviderNames,
  connectedProviderEntries,
  customProviderDisplayNames,
  filterConfiguredModels,
} from '../model-catalog';
import { listedModels, orderModelsByRecency } from '../model-visibility';
import { ModelRouteEditor } from '../ModelRouteEditor';
import { agentServiceProvider } from '../provider-display';
import { record, rows } from '../record-utils';
import { useSection } from '../section-store';
import { announceSetupChange } from '../setup-change-refresh';
import { MAIN_SUBSCRIPTIONS } from '../subscription-providers';
import { PasswordField } from '../ui/fields';
import { Row } from '../ui/group';
import { Button } from '../ui/primitives';
import { useProviderModelCatalog } from '../use-model-catalog';
import { withRouteModels } from '../workflows-editors';
import { saveLeadRoute, useLeadMainRoute } from '../workflows-main-route';
import {
  ACP_CONNECT_STEPS,
  acpAgentRunning,
  acpAgentWords,
  acpDisconnectQuestion,
  acpFaultLine,
  useAcpInstall,
  useAcpSignIn,
} from './acp-agents';
import { SlotProgress } from './built-in-install-progress';
import { SettingsConfirmDialog } from './capability-controls';
import { providerLabel, type RecordValue, type SettingsConfirmation } from './capability-data';
import { OAuthControl } from './CapabilitySettings';
import { ClientManagedProviders } from './client-managed-providers';
import { openExternalUrl } from './desktop-bridge';
import type { useOnboardingRun } from './onboarding-wizard-state';

type RunCapability = ReturnType<typeof useOnboardingRun>['run'];

const NAMES_IN_FOLD = 2;

function providerTitle(provider: RecordValue): string {
  return MAIN_SUBSCRIPTIONS.get(String(provider.id)) || providerLabel(provider);
}

/** Connected, or connected once and in need of a new sign-in: it stands in the list, whatever is folded. */
const inUse = (provider: RecordValue) => Boolean(provider.authenticated || provider.usable || provider.reauthRequired);

/** The runtime's raw status words (Set / Not Set / Signed In …) have no catalog entries. */
function subscriptionState(provider: RecordValue): string {
  if (provider.reauthRequired) return t('Reauth required');
  return provider.authenticated ? t('Connected') : t('Not connected');
}

function foldedNames(providers: RecordValue[]): string {
  const names = providers.map(providerTitle);
  if (names.length <= NAMES_IN_FOLD) return names.join(', ');
  return t('{{total}} more, such as {{names}}', {
    total: names.length,
    names: names.slice(0, NAMES_IN_FOLD).join(', '),
  });
}

function ProviderName({
  title,
  state,
  connected,
  notes = [],
  fault,
}: {
  title: string;
  state: string;
  connected?: boolean;
  notes?: string[];
  /** What failed last, under the state it left. */
  fault?: string;
}) {
  return (
    <span className="onboarding-provider-name">
      <b>{title}</b>
      <small className={connected ? 'connected' : undefined}>{state}</small>
      {notes.map((note) => (
        <small key={note}>{note}</small>
      ))}
      {fault && (
        <small className="fault" role="status">
          {fault}
        </small>
      )}
    </span>
  );
}

function FoldRow({ title, hint, children }: { title: string; hint: string; children: ReactNode }) {
  const [open, setOpen] = useState(false);
  return (
    <>
      <button
        type="button"
        className="onboarding-provider-row onboarding-provider-fold"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
      >
        <ProviderName title={title} state={hint} />
        <ChevronDown size={14} aria-hidden="true" />
      </button>
      {open && children}
    </>
  );
}

const needsInstall = (agent: AcpAgentStatus) =>
  agent.canInstall && ['notInstalled', 'versionUnknown', 'versionTooOld'].includes(agent.state);
const needsSignIn = (agent: AcpAgentStatus) => agent.canSignIn && agent.state === 'signedOut';

/** Antigravity as its neighbours stand: one state, and one action, which goes on by itself from whatever state it meets
 *  (switch on, install, sign in). */
function AntigravityRow({
  api,
  group,
  enabled,
  pending,
  run,
}: {
  api: DesktopApi;
  group: AcpAgentGroup;
  /** The core's ACP agents are switched on. */
  enabled: boolean;
  pending: string;
  run: RunCapability;
}) {
  const { agent, telling, members, usable, connected } = group;
  const [connecting, setConnecting] = useState(false);
  const signIn = useAcpSignIn(group, run, () => setConnecting(false));
  const { install, onInstall } = useAcpInstall(api, enabled, (installed) => {
    if (!installed) setConnecting(false);
  });
  const [question, setQuestion] = useState<SettingsConfirmation | null>(null);
  // What this press already did: the report of its end may still be on its way, and no step is done twice.
  const tried = useRef(new Set<string>());
  const installing = install.running || agent.state === 'installing' || agent.state === 'updating';
  const underWay = installing || signIn.signingIn || acpAgentRunning(agent);
  useEffect(() => {
    if (!connecting) return;
    const first = (step: string) => {
      if (tried.current.has(step)) return false;
      tried.current.add(step);
      return true;
    };
    if (enabled) first('on');
    // Switched off again, unlike a switch-on whose report is still to come.
    else if (tried.current.has('on')) setConnecting(false);
    if (!enabled || underWay) return;
    if (needsInstall(agent)) {
      if (first(`install:${telling.id}`)) onInstall();
    } else if (needsSignIn(agent)) {
      // Another provider's sign-in may stand over the list by the time the install ends: this one waits for it to close.
      if (!signIn.covered)
        signIn.signIn(members.filter((member) => needsSignIn(member) && first(`signIn:${member.id}`)));
    } else {
      // A sign-in completes only with models to run: none in the report just after it are still on their way.
      const reporting = agent.state === 'noModels' && tried.current.has(`signIn:${telling.id}`);
      if (agent.state !== 'waiting' && !reporting) setConnecting(false);
    }
  });
  const connect = () => {
    tried.current.clear();
    setConnecting(true);
    if (enabled) return;
    void run('setBuiltinToolEnabled', ['acpAgents', true], 'acp-switch').then((value) => {
      const after = record(value).acpAgents;
      if (value === undefined || (after && record(after).enabled !== true)) setConnecting(false);
    });
  };

  const button = (label: string, onClick: () => void, variant?: 'quiet-danger') => (
    <Button variant={variant} disabled={Boolean(pending)} onClick={onClick}>
      {label}
    </Button>
  );
  const shown = (): { state: string; note?: string; fault?: string; action?: ReactNode } => {
    if (connected) return { state: t('Connected') };
    if (signIn.signingIn) return { state: signIn.waitText };
    const name = { name: agent.label };
    const outdated = agent.state === 'versionTooOld' || agent.state === 'versionUnknown';
    if (installing) {
      return outdated || agent.state === 'updating'
        ? { state: t('Updating…'), action: <SlotProgress percent={null} label={t('Updating {{name}}…', name)} /> }
        : { state: t('Installing…'), action: <SlotProgress percent={null} label={t('Installing {{name}}…', name)} /> };
    }
    if (connecting && (!enabled || underWay)) return { state: t('Connecting…') };
    if (!enabled) return { state: t('Not connected'), action: button(t('Connect'), connect) };
    const { status, description } = acpAgentWords(agent);
    if (underWay || agent.state === 'unsupported') return { state: status };
    // Connected in part, the row names the step still to do.
    const half = usable.some((member) => member.state === 'ready');
    const step = (half && ACP_CONNECT_STEPS[telling.provider]) || ((text: string) => text);
    const fault =
      signIn.stepFault ||
      acpFaultLine(agent) ||
      (install.error && t('Install failed: {{message}}', { message: install.error }));
    if (needsInstall(agent)) {
      const label = outdated ? t('Update') : t('Connect');
      return {
        state: step(outdated ? status : t('Not connected')),
        fault,
        action: button(fault ? t('Retry') : label, connect),
      };
    }
    if (needsSignIn(agent)) {
      const label = signIn.stepFault ? t('Retry') : t('Connect');
      return { state: step(t('Not connected')), fault, action: button(label, connect) };
    }
    if (agent.state === 'failed' && telling.canSignOut) {
      // Refused by the agent, the account is still signed in: leaving it is the way to another.
      const leaving = usable.filter((member) => member.canSignOut);
      const ask = () => setQuestion(acpDisconnectQuestion(agent, leaving, run));
      return { state: step(status), fault: description, action: button(t('Disconnect'), ask, 'quiet-danger') };
    }
    const look = () => void run('setBuiltinToolEnabled', ['acpAgents', true], 'acp-check-again');
    return agent.state === 'failed'
      ? { state: step(status), fault: description, action: button(t('Retry'), look) }
      : { state: step(status), note: description, action: button(t('Check again'), look) };
  };
  const { state, note, fault, action } = shown();
  const notes = note ? [note] : [];
  // Only the official server (Gemini) has a platform it does not run on; the CLI's models stay.
  if (usable.length > 0 && usable.length < members.length)
    notes.push(t('Gemini models do not run on this computer. Antigravity offers its Claude and GPT models here.'));
  return (
    <>
      <div className="onboarding-provider-row" data-acp-agent={agent.id}>
        <ProviderName title={agent.label} state={state} connected={connected} notes={notes} fault={fault} />
        {action && <span className="onboarding-provider-action">{action}</span>}
      </div>
      {signIn.dialog}
      {question && <SettingsConfirmDialog options={question} onClose={() => setQuestion(null)} />}
    </>
  );
}

export function ProviderStep({
  api,
  setup,
  pending,
  run,
  onSaveApiKey,
  onReload,
  onError,
}: {
  api: DesktopApi;
  setup: RecordValue;
  pending: string;
  run: RunCapability;
  onSaveApiKey(event: FormEvent<HTMLFormElement>, provider: string): void;
  onReload(): void;
  onError(notice: ScreenNotice): void;
}) {
  // Credentials still loading: the snapshot cannot say which provider is connected.
  const checking = setup.pendingSecrets === true;
  const acpAgents = record(useSection<RecordValue>('toolModules')).acpAgents;
  const antigravity =
    setup.managedByClient === true
      ? undefined
      : acpAgentGroups(acpAgents).find(({ agent }) => agentServiceProvider(agent.provider) === 'antigravity-oauth');
  // The setup lists no agent: one that runs models says so itself.
  const agentUsable = antigravity?.members.some((member) => member.state === 'ready') === true;
  const usable = !checking && setup.unavailable !== true && (agentUsable || connectedProviderEntries(setup).length > 0);
  const subscriptions = rows(setup.oauth);
  const main = [...MAIN_SUBSCRIPTIONS.keys()].flatMap((id) => subscriptions.filter((provider) => provider.id === id));
  const grok = main.filter((provider) => provider.id === 'grok-oauth');
  const others = subscriptions.filter((provider) => !main.includes(provider));
  const keys = rows(setup.api).filter((provider) => provider.id !== 'vertex-ai');
  const folded = { others: others.filter((entry) => !inUse(entry)), keys: keys.filter((entry) => !inUse(entry)) };

  const subscriptionRow = (provider: RecordValue) => {
    const connected =
      !checking &&
      (provider.usable === true ||
        (provider.usable == null && Boolean(provider.authenticated) && !provider.reauthRequired));
    const title = providerTitle(provider);
    return (
      <div className="onboarding-provider-row" key={String(provider.id)}>
        <ProviderName
          title={title}
          state={checking ? t('Checking…') : subscriptionState(provider)}
          connected={connected}
        />
        {!connected && !checking && (
          <span className="onboarding-provider-action">
            <OAuthControl
              api={api}
              provider={{ ...provider, label: title }}
              disabled={Boolean(pending)}
              run={run}
              onComplete={onReload}
            />
          </span>
        )}
      </div>
    );
  };
  const keyRow = (provider: RecordValue) => {
    const title = providerTitle(provider);
    if (checking) {
      return (
        <div className="onboarding-provider-row" key={String(provider.id)}>
          <ProviderName title={title} state={t('Checking…')} />
        </div>
      );
    }
    const connected = Boolean(provider.authenticated);
    return (
      <form key={String(provider.id)} onSubmit={(event) => onSaveApiKey(event, String(provider.id))}>
        <ProviderName
          title={title}
          state={connected ? t('Connected') : String(provider.detail || provider.status || '') || t('API key required')}
          connected={connected}
        />
        {!connected && typeof provider.url === 'string' && /^https:\/\//.test(provider.url) && (
          <Button variant="quiet" disabled={Boolean(pending)} onClick={() => openExternalUrl(String(provider.url))}>
            {t('Get API key ↗')}
          </Button>
        )}
        <PasswordField
          name="secret"
          label={t('{{value0}} API key', { value0: title })}
          disabled={Boolean(pending)}
          placeholder={connected ? t('Replace API key') : t('API key')}
          required
        />
        <Button type="submit" disabled={Boolean(pending)}>
          {connected ? t('Replace') : t('Connect')}
        </Button>
        {Boolean(provider.stored || (!provider.env && connected)) && (
          <Button
            variant="quiet-danger"
            disabled={Boolean(pending)}
            onClick={() =>
              void run('forgetProviderAuth', [provider.id], `forget-${provider.id}`).then((result) => {
                if (result !== undefined) onReload();
              })
            }
          >
            {t('Forget')}
          </Button>
        )}
      </form>
    );
  };

  return (
    <>
      <div className="onboarding-provider-scroll">
        {setup.managedByClient === true ? (
          <ClientManagedProviders setup={setup} />
        ) : (
          <div className="onboarding-provider-list">
            {main.filter((provider) => !grok.includes(provider)).map(subscriptionRow)}
            {antigravity && (
              <AntigravityRow
                api={api}
                group={antigravity}
                enabled={record(acpAgents).enabled === true}
                pending={pending}
                run={run}
              />
            )}
            {[...grok, ...others.filter(inUse)].map(subscriptionRow)}
            {folded.others.length > 0 && (
              <FoldRow title={t('Other subscriptions')} hint={foldedNames(folded.others)}>
                {folded.others.map(subscriptionRow)}
              </FoldRow>
            )}
            {keys.filter(inUse).map(keyRow)}
            {folded.keys.length > 0 && (
              <FoldRow title={t('API keys')} hint={t('If you have no subscription')}>
                {folded.keys.map(keyRow)}
              </FoldRow>
            )}
          </div>
        )}
      </div>
      {usable && <LeadModelRow api={api} setup={setup} onError={onError} />}
    </>
  );
}

/** The Lead's model. Nothing is filled in by itself: without a pick the composer asks at the first message. */
function LeadModelRow({
  api,
  setup,
  onError,
}: {
  api: DesktopApi;
  setup: RecordValue;
  onError(notice: ScreenNotice): void;
}) {
  const { models: catalog, catalogLoaded, catalogRefreshing, catalogError } = useProviderModelCatalog();
  const [route, setRoute] = useLeadMainRoute(true, api);
  const writes = useRef<Promise<unknown>>(Promise.resolve());
  const models = useMemo(() => {
    const ordered = orderModelsByRecency(catalog);
    const configured = filterConfiguredModels(ordered, setup);
    return withRouteModels(configured, listedModels(configured, ordered, setup), route);
  }, [catalog, setup, route]);
  const providerNames = useMemo(
    () => catalogProviderNames(catalog, customProviderDisplayNames(setup)),
    [catalog, setup]
  );
  const save = async (picked: DesktopModelSelection) => {
    try {
      await saveLeadRoute(api, picked);
    } catch (reason) {
      onError(caughtNotice(reason, t("Couldn't save the route.")));
    }
    // After a failure too: the row goes back to what the host has.
    announceSetupChange('set_route');
  };
  return (
    <div className="onboarding-rows">
      <Row title={t('Model to chat with')} description={t('You can change it later in the composer.')} layout="auto">
        <ModelRouteEditor
          models={models}
          providerNames={providerNames}
          value={{ ...route, provider: String(route.provider || ''), model: String(route.model || '') }}
          catalogLoaded={catalogLoaded}
          catalogRefreshing={catalogRefreshing}
          catalogError={catalogError}
          composerParity
          onChange={(selection) => {
            const picked = routePreferenceStore.remember(selection);
            setRoute(picked as unknown as RecordValue);
            writes.current = writes.current.then(() => save(picked));
          }}
        />
      </Row>
    </div>
  );
}
