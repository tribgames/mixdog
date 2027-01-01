import { ChevronDown } from 'lucide-react';
import { type FormEvent, type ReactNode, useMemo, useRef, useState } from 'react';

import type { DesktopApi, DesktopModelSelection } from '../../shared/contract';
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
import { rows } from '../record-utils';
import { announceSetupChange } from '../setup-change-refresh';
import { MAIN_SUBSCRIPTIONS } from '../subscription-providers';
import { PasswordField } from '../ui/fields';
import { Row } from '../ui/group';
import { Button } from '../ui/primitives';
import { useProviderModelCatalog } from '../use-model-catalog';
import { withRouteModels } from '../workflows-editors';
import { saveLeadRoute, useLeadMainRoute } from '../workflows-main-route';
import { providerLabel, type RecordValue } from './capability-data';
import { OAuthControl } from './CapabilitySettings';
import { ClientManagedProviders } from './client-managed-providers';
import { openExternalUrl } from './desktop-bridge';
import type { useOnboardingRun } from './onboarding-wizard-state';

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

function ProviderName({ title, state, connected }: { title: string; state: string; connected?: boolean }) {
  return (
    <span className="onboarding-provider-name">
      <b>{title}</b>
      <small className={connected ? 'connected' : undefined}>{state}</small>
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
  run: ReturnType<typeof useOnboardingRun>['run'];
  onSaveApiKey(event: FormEvent<HTMLFormElement>, provider: string): void;
  onReload(): void;
  onError(notice: ScreenNotice): void;
}) {
  // Credentials still loading: the snapshot cannot say which provider is connected.
  const checking = setup.pendingSecrets === true;
  const usable = !checking && setup.unavailable !== true && connectedProviderEntries(setup).length > 0;
  const subscriptions = rows(setup.oauth);
  const main = [...MAIN_SUBSCRIPTIONS.keys()].flatMap((id) => subscriptions.filter((provider) => provider.id === id));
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
            {[...main, ...others.filter(inUse)].map(subscriptionRow)}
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
