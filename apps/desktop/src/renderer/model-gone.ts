import { useEffect } from 'react';
import type { DesktopApi } from '../shared/contract';
import { agentProvider } from './acp-agent-status';
import { catalogStorageScope } from './catalog-storage-scope';
import { noProviderConnected } from './model-catalog';
import { readProviderSetup } from './model-catalog-cache';
import { record, rows } from './record-utils';
import { routeCatalogRow } from './route-effort';
import { windowSectionStore } from './section-store';
import { afterStartupReads } from './startup-reads';
import { answeredCatalogModels, noProviderToRunOn } from './use-model-catalog';

type CoreApi = Partial<Pick<DesktopApi, 'invokeCapability'>>;

/** The model lists the core holds. */
interface CoreLists {
  /** The providers whose whole list it is: none that failed, is stale or was not asked yet. */
  whole: ReadonlySet<unknown>;
  /** Every model on them by provider, and whether it is a hidden one, which the picker's rows leave out. */
  models: ReadonlyMap<string, ReadonlyMap<string, { hidden: boolean }>>;
}

interface HeldLists {
  api: CoreApi;
  scope: string;
  /** What the core had said of its rows as the lists were asked for (`modelCatalog`). */
  told: unknown;
  answer: Promise<CoreLists | null>;
  /** Unset until the core answered; null for a core that does not name its hidden models, which cannot say that a model
   *  is gone. */
  lists?: CoreLists | null;
}

let held: HeldLists | null = null;

const toldRows = (): unknown => windowSectionStore()?.get('modelCatalog');

async function readCoreLists(api: CoreApi): Promise<CoreLists | null> {
  // Quick: the lists as the core holds them, without waiting for a provider.
  const reply = await api.invokeCapability?.({
    capability: 'listProviderModels',
    args: [{ quick: true, withCatalogState: true }],
  });
  const answer = record(reply?.value);
  if (!Array.isArray(answer.completeProviders) || !answer.hiddenModels) return null;
  const models = new Map<string, Map<string, { hidden: boolean }>>();
  const add = (provider: string, model: unknown, hidden: boolean) => {
    const listed = models.get(provider) ?? new Map<string, { hidden: boolean }>();
    models.set(provider, listed.set(String(model), { hidden }));
  };
  for (const row of rows(answer.models)) add(String(row.provider), row.id, false);
  for (const [provider, ids] of Object.entries(record(answer.hiddenModels))) {
    for (const id of Array.isArray(ids) ? ids : []) add(provider, id, true);
  }
  return { whole: new Set(answer.completeProviders), models };
}

function askCoreLists(api: CoreApi): HeldLists {
  const asked: HeldLists = { api, scope: catalogStorageScope(), told: toldRows(), answer: readCoreLists(api) };
  held = asked;
  asked.answer.then(
    (lists) => {
      asked.lists = lists;
    },
    () => {
      if (held === asked) held = null;
    }
  );
  return asked;
}

/** The lists of this window's connection, still on their way too; null once the core told of other rows. */
function heldLists(): HeldLists | null {
  const current =
    held !== null &&
    held.api === window.mixdogDesktop &&
    held.scope === catalogStorageScope() &&
    held.told === toldRows();
  return current ? held : null;
}

/** Keeps the core's lists at hand, so a send is judged by them without a wait: asked once the start-up reads are over, and
 *  again when the core tells of other rows. */
export function useCoreModelLists(): void {
  useEffect(() => {
    const hold = () => {
      if (window.mixdogDesktop && !heldLists()) askCoreLists(window.mixdogDesktop);
    };
    let stop: (() => void) | undefined;
    const cancel = afterStartupReads(() => {
      hold();
      stop = windowSectionStore()?.subscribe('modelCatalog', hold);
    });
    return () => {
      cancel();
      stop?.();
    };
  }, []);
}

/** An external agent runs its own models. */
const runsOnAgent = (provider: string): boolean => provider.startsWith('acp-') || agentProvider(provider);

/** A custom provider whose listing failed still answers with the models its settings name, as if that were its whole
 *  list: what it lacks may run. */
const listsEveryModel = (provider: string): boolean => !provider.startsWith('custom-');

function windowCatalogLacks(provider: string, model: string): boolean {
  const models = answeredCatalogModels();
  return models !== undefined && !routeCatalogRow(models, provider, model).known;
}

/** Whether a route may be sent on as far as this window knows. No is only a doubt, for `routeModelGone` to settle. */
export function routeModelStands(provider: string, model: string): boolean {
  if (!provider || !model || runsOnAgent(provider)) return true;
  if (noProviderToRunOn()) return false;
  if (!listsEveryModel(provider)) return true;
  const lists = heldLists()?.lists;
  if (!lists) return lists === null;
  const listed = lists.whole.has(provider) ? lists.models.get(provider)?.get(model) : undefined;
  return listed !== undefined && (listed.hidden || !windowCatalogLacks(provider, model));
}

/** Whether a route cannot run: no provider is connected, or the core holds its provider's whole list as of now and the
 *  model is not on it. Anything short of that, a failed read too, is no. */
export async function routeModelGone(provider: string, model: string): Promise<boolean> {
  const api = window.mixdogDesktop;
  if (!api || runsOnAgent(provider)) return false;
  try {
    if (noProviderToRunOn() && noProviderConnected(await readProviderSetup(api))) return true;
    if (!listsEveryModel(provider)) return false;
    const pending = heldLists();
    const lists = await (pending && pending.lists === undefined ? pending : askCoreLists(api)).answer;
    const listed = lists?.whole.has(provider) ? lists.models.get(provider) : undefined;
    return listed !== undefined && !listed.has(model);
  } catch {
    return false;
  }
}
