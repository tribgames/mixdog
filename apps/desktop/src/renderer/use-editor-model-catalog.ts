import { useEffect, useMemo, useState } from 'react';
import type { DesktopApi, DesktopModelOption } from '../shared/contract';
import { requireDesktopProviders } from './desktop-provider-retry';
import { customProviderDisplayNames, filterConfiguredModels } from './model-catalog';
import { fetchProviderModels, partialModelCatalogExpiry } from './model-catalog-cache';
import { listedModels, orderModelsByRecency } from './model-visibility';
import { record } from './record-utils';
import { invokeOrHeld } from './section-capabilities';

type EditorCatalogApi = Partial<Pick<DesktopApi, 'invokeCapability' | 'listProviderModels'>>;

/** How soon a provisional (pendingSecrets) setup is read again. */
const PENDING_SETUP_RETRY_MS = 2_000;

/** A setup that cannot say which providers are connected yet: missing, or the
 *  no-secrets snapshot served while the keychain loads. */
function provisional(setup: unknown): boolean {
  return setup == null || record(setup).pendingSecrets === true;
}

/** The connected providers' ordered models, and the rows of them the /model picker offers. */
function editorCatalog(raw: DesktopModelOption[], providerSetup: unknown) {
  const catalog = orderModelsByRecency(raw);
  const models = filterConfiguredModels(catalog, providerSetup);
  return { models, listed: listedModels(models, catalog, providerSetup) };
}

export function useEditorModelCatalog(
  api: EditorCatalogApi | undefined,
  open: boolean,
  cachedCatalog: DesktopModelOption[],
  cachedSetup: unknown,
  cachedNames: Record<string, string> | undefined
): { models: DesktopModelOption[]; listed: DesktopModelOption[]; providerNames?: Record<string, string> } {
  const [fresh, setFresh] = useState<{ models: DesktopModelOption[]; setup: unknown } | null>(null);
  useEffect(() => {
    if (!open || !api?.listProviderModels) return;
    let live = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const load = async () => {
      try {
        const [models, setup] = await Promise.all([
          fetchProviderModels(api, { quick: false }),
          // A failed setup read keeps the cached setup's connected-provider filter.
          Promise.resolve(invokeOrHeld(api, { capability: 'getProviderSetup', args: [] }))
            .then((result) => requireDesktopProviders(result?.value))
            .catch(() => undefined),
        ]);
        if (!live) return;
        setFresh({ models, setup });
        const retryAt = partialModelCatalogExpiry(models);
        const delays = [
          ...(retryAt === null ? [] : [Math.max(0, retryAt - Date.now())]),
          ...(provisional(setup) ? [PENDING_SETUP_RETRY_MS] : []),
        ];
        if (delays.length) timer = setTimeout(() => void load(), Math.min(...delays));
      } catch {
        // The cached list stays.
      }
    };
    void load();
    return () => {
      live = false;
      clearTimeout(timer);
      setFresh(null);
    };
  }, [api, open]);
  return useMemo(() => {
    const cached = () => ({ ...editorCatalog(cachedCatalog, cachedSetup), providerNames: cachedNames });
    if (!open || !fresh?.models.length) return cached();
    const providerSetup = fresh.setup ?? cachedSetup;
    // A provisional setup (secrets still loading) reads providers as not
    // connected: like Settings, keep the usable list until the real one comes.
    if (provisional(providerSetup)) {
      const usable = cached();
      if (usable.models.length) return usable;
      const models = orderModelsByRecency(fresh.models);
      return { models, listed: listedModels(models, models, providerSetup), providerNames: cachedNames };
    }
    return {
      ...editorCatalog(fresh.models, providerSetup),
      providerNames: customProviderDisplayNames(providerSetup),
    };
  }, [open, fresh, cachedCatalog, cachedSetup, cachedNames]);
}
